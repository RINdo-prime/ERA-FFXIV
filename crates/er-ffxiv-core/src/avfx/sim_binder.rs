//! AVFX binder kinematics (`Point`, `Linear`, `Spline`, `Camera`) and anchor evaluation.
//!
//! Pure structural submodule of [`super`] (`sim.rs`); preserves identical binder math.

use super::*;

impl AvfxPlayer {
    pub(super) fn effect_binder(eff: &ActiveAvfxEffect, binder_idx: i32) -> Option<&AvfxBinder> {
        if binder_idx >= 0 {
            eff.doc.binders.get(binder_idx as usize)
        } else if eff.is_target_effect {
            None
        } else {
            eff.doc.binders.first()
        }
    }

    pub(super) fn eval_binder_world(
        eff: &ActiveAvfxEffect,
        binder_idx: i32,
        live_skel: &PlayerSkeletonSnapshot,
    ) -> (Mat4, Vec3, Vec3) {
        Self::eval_binder_world_at_frame(eff, binder_idx, live_skel, eff.timeline.frame_30fps)
    }

    pub(super) fn eval_binder_world_for_emitter(
        eff: &ActiveAvfxEffect,
        em: &ActiveEmitterInstance,
        live_skel: &PlayerSkeletonSnapshot,
    ) -> (Mat4, Vec3, Vec3) {
        let local_f = (eff.timeline.frame_30fps - em.binder_start_frame).max(0.0);
        Self::eval_binder_world_at_frame(eff, em.binder_idx, live_skel, local_f)
    }

    pub(super) fn eval_binder_world_at_frame(
        eff: &ActiveAvfxEffect,
        binder_idx: i32,
        live_skel: &PlayerSkeletonSnapshot,
        frame_30fps: f32,
    ) -> (Mat4, Vec3, Vec3) {
        let (base, _, direction) =
            Self::eval_binder_anchor_at_frame(eff, binder_idx, live_skel, frame_30fps);
        let mat = base * Mat4::from_rotation_translation(eff.tmb_rot, eff.tmb_pos);
        (mat, mat.w_axis.truncate(), direction)
    }

    fn eval_binder_anchor_at_frame(
        eff: &ActiveAvfxEffect,
        binder_idx: i32,
        live_skel: &PlayerSkeletonSnapshot,
        frame_30fps: f32,
    ) -> (Mat4, Vec3, Vec3) {
        let skel = if eff.world_locked_field {
            &eff.launch_skeleton
        } else if let Some(ref ov) = eff.override_source_skeleton {
            ov
        } else {
            live_skel
        };
        let binder = Self::effect_binder(eff, binder_idx);
        let bptp = binder.map(|b| b.source_bind_point_type).unwrap_or(3);
        let bpid = binder.map(|b| b.source_bind_point_id).unwrap_or(29);
        let pos_off = binder
            .map(|b| Vec3::from(b.source_pos_offset))
            .unwrap_or(Vec3::ZERO);

        if let Some(b) = binder {
            if b.variety == BinderVariety::Camera {
                let anchor = if eff.is_target_effect {
                    eff.target_ground
                        .or(eff.projectile_goal_pos)
                        .unwrap_or(eff.launch_origin + eff.launch_forward * eff.projectile_range)
                } else {
                    skel.anchor(crate::skeleton::BpidAnchorKind::CharacterRoot).position
                };
                let world_p = anchor + Vec3::Y * 1.4 + pos_off;
                return (basis_from_pos_fwd(world_p, eff.launch_forward), world_p, eff.launch_forward);
            }
            if b.variety == BinderVariety::LinearAdjust {
                let source = skel.resolve_bpid_matrix(
                    if matches!(bptp, 0 | 1) { 0 } else { bpid },
                    pos_off,
                ).1;
                let fallback_goal = eff
                    .projectile_goal_pos
                    .unwrap_or_else(|| source + eff.launch_forward * eff.projectile_range);
                let goal = Self::binder_goal(eff, b, fallback_goal, frame_30fps);
                let delta = goal - source;
                let forward = Vec3::new(delta.x, 0.0, delta.z).try_normalize().unwrap_or(eff.launch_forward);
                let t = b.carry_over_factor.evaluate(frame_30fps, 0.0).clamp(0.0, 1.0);
                let world_p = source.lerp(goal, t);
                return (basis_from_pos_fwd(world_p, forward), world_p, forward);
            }
            if is_true_projectile_binder(b) {
                let is_spline = b.variety == BinderVariety::Spline;
                let proj_bpid = if bptp == 0 || bptp == 1 { 0 } else { bpid };
                let cof_now = b.carry_over_factor.evaluate(frame_30fps, 0.0);
                let anchor_skel = if is_spline && bptp == 3 && cof_now <= 0.015 {
                    skel
                } else if is_spline {
                    eff.spline_launch_skeleton.as_ref().unwrap_or(&eff.launch_skeleton)
                } else if eff.dynamic_endpoints {
                    skel
                } else {
                    &eff.launch_skeleton
                };
                let bone_pos = anchor_skel.resolve_bpid_matrix(proj_bpid, Vec3::ZERO).1;
                let start = if is_spline {
                    // Native spline evaluation uses the source bind point before PrpS.Pos.
                    bone_pos
                } else {
                    // Linear launch offsets use upright yaw so pitch cannot skew them.
                    let root = anchor_skel.anchor(crate::skeleton::BpidAnchorKind::CharacterRoot);
                    let yaw = Vec3::new(root.forward.x, 0.0, root.forward.z)
                        .try_normalize()
                        .unwrap_or(eff.launch_forward);
                    basis_from_pos_fwd(bone_pos, yaw).transform_point3(pos_off)
                };
                let fallback_goal = eff
                    .projectile_goal_pos
                    .unwrap_or_else(|| start + eff.launch_forward * eff.projectile_range);
                let goal = Self::binder_goal(eff, b, fallback_goal, frame_30fps);
                if is_spline {
                    let (world_p, tangent) =
                        Self::sample_spline_at_frame(eff, binder_idx, b, start, goal, frame_30fps);
                    let direction = tangent.try_normalize().unwrap_or(eff.launch_forward);
                    let basis = if b.rot_type == 0 {
                        basis_from_pos_fwd(world_p, goal - start)
                    } else {
                        basis_from_pos_dir3d(world_p, direction)
                    };
                    return (basis, world_p, direction);
                }
                let t = cof_now.clamp(0.0, 1.0);
                let world_p = start.lerp(goal, t);
                let dir3 = (goal - start).normalize_or_zero();
                let dir3 = if dir3.length_squared() < 1e-4 {
                    eff.launch_forward
                } else {
                    dir3
                };
                let mat = basis_from_pos_dir3d(world_p, dir3);
                return (mat, world_p, dir3);
            }
        }

        if eff.is_target_effect || (eff.native_spell && binder.is_some_and(|b| b.source_bind_type == 1)) {
            // Honor FFXIV `TmLn.Item.BdNo == -1` on target effects: unbound target items
            // (e.g. Bloodspiller `2sw_ws09_t0t`, Quietus `2sw_ws08_t0t`, Abyssal Drain `ab_2sw017t1s`,
            // Flood/Edge/Shadowbringer) anchor at target ground origin (`base_h = 0.05`), while
            // explicit `BdNo >= 0` items (`2kt_ws02t0t`, `2sw_ws11_t0x`) honor `PrpS.BPTP`:
            // - 0/1 = Ground Origin (feet level)
            // - 2   = ByName (`"null"` target center, e.g. Jinpu `2kt_ws02t0t` radiating burst -> torso center!)
            // - 3   = ById (use explicit `BPID` anatomical height)
            let base_h = if eff.is_target_effect && binder_idx < 0 {
                0.05
            } else {
                match bptp {
                    // PrpS.Name="null" with BPTP=2 maps to the target center. BPID is unused in this mode.
                    2 if eff.native_spell => 1.8 * 0.55,
                    0 | 1 => 0.08,
                    2 if bpid <= 0 => 1.15,
                    _ => bind_point_height_offset(bpid),
                }
            };
            let height = base_h * eff.target_height_scale;
            let target_origin = if eff.native_spell {
                eff.target_ground
                    .or_else(|| {
                        eff.projectile_goal_pos
                            .map(|g| Vec3::new(g.x, eff.launch_origin.y, g.z))
                    })
                    .unwrap_or_else(|| eff.launch_origin + eff.launch_forward * eff.projectile_range)
            } else {
                eff.launch_origin
            };
            // In FFXIV, target-bound (`t0t` / `PrpS.BPT == 1`) impact effects orient their local `+Z`
            // from target TOWARD the caster (`-eff.launch_forward`) when target and caster are
            // horizontally separated (> 0.2m), matching incoming slash direction. Coincident
            // self-casts (<= 0.2m, e.g. Tank LB1/LB2 frontal shields) keep `+eff.launch_forward`.
            let sep_x = target_origin.x - eff.caster_origin.x;
            let sep_z = target_origin.z - eff.caster_origin.z;
            let target_fwd = if sep_x * sep_x + sep_z * sep_z > 0.04 {
                -eff.launch_forward
            } else {
                eff.launch_forward
            };
            let base = basis_from_pos_fwd(target_origin + Vec3::Y * height, target_fwd);
            let local_scale = if eff.native_spell && binder.is_some_and(|b| b.inherit_transform_scale) {
                eff.target_height_scale
            } else {
                1.0
            };
            let world_p = base.transform_point3(pos_off * local_scale);
            let mut mat = base;
            mat.w_axis = Vec4::new(world_p.x, world_p.y, world_p.z, 1.0);
            return (mat, world_p, target_fwd);
        }

        // Attached caster effect: branch on `PrpS.BPTP` FIRST so `BPTP=0/1` (Ground Origin, e.g.
        // Shoha `ab_2kt023c3x` & Midare `mgc_2kt001c2t`) ignore stale editor `BPID=30` and stay
        // anchored upright on character ground root with horizontal yaw only (never weapon wrist pitch/roll!).
        if !eff.world_locked_field
            && eff.native_spell
            && bptp == 3
            && (eff.weapon_bind_point == 0x201
                || ((3..=5).contains(&bpid) && skel.has_subweapon_point(bpid)))
        {
            return skel.resolve_subweapon_bpid(bpid, pos_off);
        }
        let effective_bpid = if eff.world_locked_field {
            0
        } else {
            match (eff.native_spell, eff.weapon_bind_point, bptp) {
                (true, 0x101, 3) => 77, // Main weapon slot (right-hand rapier).
                (_, _, 0 | 1) => 0,
                _ => bpid,
            }
        };
        skel.resolve_bpid_matrix(effective_bpid, pos_off)
    }

pub(super) fn binder_goal(
        eff: &ActiveAvfxEffect,
        binder: &AvfxBinder,
        fallback: Vec3,
        frame_30fps: f32,
    ) -> Vec3 {
        let Some(goal) = &binder.goal else { return fallback };
        // Spline endpoints use the bind points directly. Prp1/Prp2 still shape the path.
        let pos_offset = if binder.variety == BinderVariety::Spline {
            Vec3::ZERO
        } else {
            Vec3::from(goal.pos_offset.evaluate(frame_30fps, [0.0; 3]))
        };
        let (pos, forward) = if goal.bind_type == 1 {
            let target = match goal.point_type {
                // For projectile binders (`Linear` / `Spline`) targeting an enemy (`BPT=1`),
                // `BPTP=0|1` aims at the enemy's target center (`projectile_goal_pos`, torso
                // height) rather than floor level so converging blades hit the target's torso
                // (`7517`) and angled plunge rings stand cleanly above ground (`7519`).
                0 | 1 if is_true_projectile_binder(binder) => {
                    eff.projectile_goal_pos.or(eff.target_ground)
                }
                0 | 1 => eff.target_ground,
                3 => eff.target_ground.map(|pos| {
                    pos + Vec3::Y * bind_point_height_offset(goal.point_id) * eff.target_height_scale
                }),
                _ => eff.projectile_goal_pos,
            };
            (target.unwrap_or(fallback), -eff.launch_forward)
        } else {
            let id = if matches!(goal.point_type, 0 | 1) { 0 } else { goal.point_id };
            let src_skel = if eff.dynamic_endpoints {
                eff.override_source_skeleton.as_ref().unwrap_or(&eff.launch_skeleton)
            } else {
                &eff.launch_skeleton
            };
            return src_skel.resolve_bpid_matrix(id, pos_offset).1;
        };
        basis_from_pos_fwd(pos, forward).transform_point3(pos_offset)
    }

    fn sample_spline_at_frame(
        eff: &ActiveAvfxEffect,
        binder_idx: i32,
        binder: &AvfxBinder,
        start: Vec3,
        goal: Vec3,
        frame: f32,
    ) -> (Vec3, Vec3) {
        // Pure raw FFXIV COF clamping (never min-max normalize negative hover COF like -0.10):
        // negative hover COF docks at `t = 0.0` (`start`) while preserving outward `B'(0+)` tangent!
        let t = binder.carry_over_factor.evaluate(frame, 0.0).clamp(0.0, 1.0);
        let u = 1.0 - t;
        let delta = goal - start;
        let facing = Vec3::new(delta.x, 0.0, delta.z).try_normalize().unwrap_or(eff.launch_forward);
        let chord_basis = basis_from_pos_fwd(Vec3::ZERO, facing);
        let mut controls = binder
            .spline_controls
            .iter()
            .enumerate()
            .filter_map(|(ctrl_idx, opt)| opt.as_ref().map(|c| (ctrl_idx, c)))
            .filter_map(|(ctrl_idx, control)| {
                let offset = Vec3::from(control.pos_offset.evaluate(frame, [0.0; 3]));
                if let Some([x, y, z]) = control.ring_center {
                    // Per-(cast_id, binder_idx, ctrl_idx) deterministic seed so sibling binders
                    // with `bRng=1` never collapse onto the same ring angle!
                    let mut h = (eff.timeline.cast_id as u32)
                        .wrapping_mul(0x9E37_79B1)
                        ^ ((binder_idx.max(0) as u32).wrapping_add(1).wrapping_mul(0x85EB_CA77))
                        ^ ((ctrl_idx as u32).wrapping_add(1).wrapping_mul(0xC2B2_AE3D));
                    h ^= h >> 15;
                    h = h.wrapping_mul(0x2C1B_3C6D);
                    h ^= h >> 12;
                    let phase = std::f32::consts::TAU * ((h % 1024) as f32 / 1024.0);
                    let (sin, cos) = phase.sin_cos();
                    let lateral = Vec3::new(x + cos * control.ring_radius, y + sin * control.ring_radius, 0.0);
                    Some(start.lerp(goal, z) + chord_basis.transform_vector3(lateral + offset))
                } else if offset != Vec3::ZERO {
                    Some(chord_basis.transform_vector3(offset) + if control.bind_type == 1 { goal } else { start })
                } else {
                    None
                }
            });
        match (controls.next(), controls.next()) {
            (Some(a), Some(b)) => (
                start * u.powi(3) + a * (3.0 * u * u * t) + b * (3.0 * u * t * t) + goal * t.powi(3),
                (a - start) * (3.0 * u * u) + (b - a) * (6.0 * u * t) + (goal - b) * (3.0 * t * t),
            ),
            (Some(a), None) => (
                start * (u * u) + a * (2.0 * u * t) + goal * (t * t),
                (a - start) * (2.0 * u) + (goal - a) * (2.0 * t),
            ),
            _ => (start.lerp(goal, t), delta),
        }
    }

    pub(super) fn binder_scale(eff: &ActiveAvfxEffect, binder_idx: i32) -> Vec3 {
        // Apply the file's revision once below the live anchor. Scaling the anchor
        // itself would move attached effects towards the world origin.
        let local_scale = eff.tmb_scale * eff.revision_scale;
        if eff.native_spell && Self::effect_binder(eff, binder_idx).is_some_and(|binder| {
            binder.inherit_transform_scale && (eff.is_target_effect || binder.source_bind_type == 1)
        })
        {
            return local_scale * eff.target_height_scale;
        }
        local_scale
    }

}
