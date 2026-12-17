//! AVFX frame submission builder & per-variety geometry emitters (`Model`, `LightModel`,
//! `Powder`, `Windmill`, `Polygon`, `Line`, `Disc`, `Decal`/`DecalRing`; `Polyline` in `sim_polyline`).
//!
//! Pure structural submodule of [`super`] (`sim.rs`); preserves identical vertex/decal math.

use super::*;

impl AvfxPlayer {
    pub fn build_frame_submission(
        &mut self,
        asset_store: &AvfxAssetStore,
        enabled: bool,
        depth_occlusion: bool,
        view_proj: Mat4,
        cam_right: Vec3,
        cam_up: Vec3,
        live_player_pos: Vec3,
        live_player_fwd: Vec3,
        depth_bias: f32,
        frame_index: u64,
    ) -> AvfxFrameSubmission {
        if !enabled {
            return AvfxFrameSubmission {
                enabled: false,
                depth_occlusion,
                decal_debug: self.decal_debug,
                view_proj,
                ray_basis: None,
                player_pos: live_player_pos.to_array(),
                player_torso_pos: (live_player_pos + Vec3::Y * 1.0).to_array(),
                target_capsule: None,
                target_exclusion: None,
                depth_bias,
                frame_index,
                rejected_vertices: 0,
                vertices: Vec::new(),
                batches: Vec::new(),
                decals: Vec::new(),
                pending_textures: Vec::new(),
            };
        }

        let mut pending_textures: Vec<Arc<DecodedAvfxTexture>> = Vec::new();
        let fb = crate::avfx::renderer::drain_tex_cache_feedback();
        self.reconcile_gpu_tex_feedback(
            asset_store,
            fb.reset_all,
            fb.invalidated,
            fb.urgent_reupload,
            Some(&mut pending_textures),
        );
        if !self.prewarm_queue.is_empty() && pending_textures.len() < MAX_PREWARM_UPLOADS_PER_FRAME
        {
            let room = MAX_PREWARM_UPLOADS_PER_FRAME - pending_textures.len();
            let drain_n = self.prewarm_queue.len().min(room);
            pending_textures.extend(self.prewarm_queue.drain(0..drain_n));
        }

        if self.effects.is_empty() {
            return AvfxFrameSubmission {
                enabled: !pending_textures.is_empty(),
                depth_occlusion,
                decal_debug: self.decal_debug,
                view_proj,
                ray_basis: None,
                player_pos: live_player_pos.to_array(),
                player_torso_pos: (live_player_pos + Vec3::Y * 1.0).to_array(),
                target_capsule: None,
                target_exclusion: None,
                depth_bias,
                frame_index,
                rejected_vertices: 0,
                vertices: Vec::new(),
                batches: Vec::new(),
                decals: Vec::new(),
                pending_textures,
            };
        }

        let live_fwd = Vec3::new(live_player_fwd.x, 0.0, live_player_fwd.z).normalize_or_zero();
        let live_fwd = if live_fwd.length_squared() < 1e-4 {
            Vec3::Z
        } else {
            live_fwd
        };
        let live_skel = self
            .live_skeleton
            .filter(|s| s.valid)
            .unwrap_or_else(|| PlayerSkeletonSnapshot::from_root_pose(live_player_pos, live_fwd));

        // Group emitted triangles by material BatchKey to minimize DrawCalls and sort cleanly.
        let mut grouped: Vec<(BatchKey, Vec<AvfxVertex>)> = Vec::new();
        let mut decals: Vec<AvfxDecalDraw> = Vec::new();
        if depth_occlusion && self.live_skeleton.is_some_and(|s| s.valid) {
            if let Some(light) = self.caster_light(&live_skel) {
                decals.push(light);
            }
        }
        let mut total_verts = 0usize;
        let mut rejected_vertices = 0usize;

        let mut push_verts = |key: BatchKey, new_verts: &[AvfxVertex], total_v: &mut usize| {
            if new_verts.is_empty() || new_verts.iter().all(|v| v.color[3] <= 0.004) {
                return;
            }
            if new_verts.len() > MAX_AVFX_VERTICES - *total_v {
                rejected_vertices = rejected_vertices.saturating_add(new_verts.len());
                return;
            }
            *total_v += new_verts.len();
            if let Some((_, buf)) = grouped.iter_mut().find(|(k, _)| *k == key) {
                buf.extend_from_slice(new_verts);
            } else {
                grouped.push((key, new_verts.to_vec()));
            }
        };

        let mut scratch: Vec<AvfxVertex> = Vec::with_capacity(512);
        let gscale = self.global_scale.clamp(0.2, 3.0);
        // Reconstruct exact 3D world camera position from Reverse-Z `view_proj` for true perspective
        // Fresnel (`FrsT=1`) & backface culling (`CulT`); fall back to orthographic `cam_up x cam_right`.
        let fallback_to_cam = {
            let v = cam_up.cross(cam_right).normalize_or_zero();
            if v.length_squared() > 1e-4 { v } else { Vec3::NEG_Z }
        };
        let cam_world_pos: Option<Vec3> = if view_proj.determinant().abs() > 1e-8 {
            let ch = view_proj.inverse() * Vec4::new(0.0, 0.0, 1.0, 0.0);
            if ch.w.abs() > 1e-6 && ch.is_finite() {
                let cp = ch.truncate() / ch.w;
                if cp.is_finite() { Some(cp) } else { None }
            } else {
                None
            }
        } else {
            None
        };

        for eff in &self.effects {
            let fade_alpha = eff.timeline.opacity_alpha();
            if fade_alpha <= 0.002 {
                continue;
            }

            for em in &eff.emitters {
                let em_fade = match em.wind_down {
                    Some((elapsed, dur)) => (1.0 - elapsed / dur.max(1e-4)).clamp(0.0, 1.0),
                    None => 1.0,
                };
                if em_fade <= 0.002 {
                    continue;
                }
                let Some(em_def) = eff.doc.emitters.get(em.emit_idx) else {
                    continue;
                };
                let (binder_world_mat, _, binder_dir) =
                    Self::eval_binder_world_for_emitter(eff, em, &live_skel);
                let binder_scale = Self::binder_scale(eff, em.binder_idx) * gscale;
                let binder_mat = binder_world_mat * Mat4::from_scale(binder_scale);

                let is_spline_rbdt3 = Self::effect_binder(eff, em.binder_idx)
                    .is_some_and(|b| b.variety == BinderVariety::Spline && em_def.rot_dir_base == 3);

                let em_pos_now = em.cached_pos;
                let em_quat_now = em.cached_quat;
                let em_scl_now = em.cached_scl;
                let em_col = em.cached_col;

                for p in &em.particles {
                    let Some(pt) = eff.doc.particles.get(p.ptcl_idx) else {
                        continue;
                    };
                    // Skip ScreenCopy (`bUSC`) distortion/refraction layers that require backbuffer copy.
                    if pt.tc1.use_screen_copy
                        || pt.tc2.use_screen_copy
                        || pt.tc3.use_screen_copy
                        || pt.tc4.use_screen_copy
                    {
                        continue;
                    }
                    let uv_age = p.continuous_age_frames;
                    let tex1_age = if pt.tc1.tex_n.has_cyclic_behavior() {
                        uv_age
                    } else {
                        p.age_frames
                    };
                    let tex1_path = eval_particle_tex1_path(&eff.doc, pt, tex1_age);
                    let tex2_path = eval_particle_tex2_path(&eff.doc, pt);
                    let tex3_path = eval_particle_tex3_path(&eff.doc, pt);
                    let tex4_path = eval_particle_tex4_path(&eff.doc, pt);
                    let td_path = eval_particle_td_path(&eff.doc, pt);

                    // Queue any newly referenced texture ONCE for static GPU upload.
                    for tp in [
                        tex1_path.as_ref(),
                        tex2_path.as_ref(),
                        tex3_path.as_ref(),
                        tex4_path.as_ref(),
                        td_path.as_ref(),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        if !self.queued_tex_paths.contains(tp) {
                            if let Some(decoded) = asset_store.get_texture(tp) {
                                self.queued_tex_paths.insert(tp.clone());
                                pending_textures.push(decoded);
                            }
                        }
                    }

                    let ep = if p.inherit_pos { em_pos_now } else { p.spawn_pos };
                    let eq = if p.inherit_rot { em_quat_now } else { p.spawn_quat };
                    let es = if p.inherit_scl { em_scl_now } else { p.spawn_scl };
                    let em_rbdt = RotDirBase::from_raw(em_def.rot_dir_base);
                    let em_world_mat = match em_rbdt {
                        RotDirBase::BillboardCamera | RotDirBase::BillboardY => {
                            let em_center = binder_mat.transform_point3(ep);
                            let bb_mat = ffxiv_billboard_basis(
                                em_rbdt,
                                em_center,
                                cam_right,
                                cam_up,
                                None,
                            ) * Mat4::from_scale(binder_scale);
                            bb_mat * Mat4::from_scale_rotation_translation(es, eq, Vec3::ZERO)
                        }
                        RotDirBase::BillboardLocalY => {
                            let em_center = binder_mat.transform_point3(ep);
                            let local_y = binder_mat.y_axis.truncate();
                            let bb_mat = ffxiv_billboard_basis(
                                em_rbdt,
                                em_center,
                                cam_right,
                                cam_up,
                                Some(local_y),
                            ) * Mat4::from_scale(binder_scale);
                            bb_mat * Mat4::from_scale_rotation_translation(es, eq, Vec3::ZERO)
                        }
                        RotDirBase::Local(3) => {
                            if is_spline_rbdt3 {
                                let center = binder_mat.transform_point3(ep);
                                // Authentic FFXIV Spline RBDT=3: follow analytic spline tangent B'(t)
                                // directly (outward sunburst B'(0+) during hover, sweeping smoothly
                                // along the Bezier arc into the target during flight).
                                basis_from_pos_dir3d(center, binder_dir)
                                    * Mat4::from_scale_rotation_translation(binder_scale * es, eq, Vec3::ZERO)
                            } else if let Some(dir) = em.move_dir {
                                let em_center = binder_mat.transform_point3(ep);
                                let left_hint = binder_mat.x_axis.truncate().try_normalize();
                                basis_from_pos_dir3d_with_left(em_center, dir, left_hint)
                                    * Mat4::from_scale(binder_scale * es)
                            } else {
                                let em_mat = Mat4::from_scale_rotation_translation(es, eq, ep);
                                binder_mat * em_mat
                            }
                        }
                        RotDirBase::Local(_) => {
                            let em_mat = Mat4::from_scale_rotation_translation(es, eq, ep);
                            binder_mat * em_mat
                        }
                    };

                    let pt_pos = Vec3::from(pt.pos.evaluate_dual_clock_with_rand(
                        p.age_frames,
                        uv_age,
                        [0.0; 3],
                        p.rand_pos,
                    )) + Vec3::new(0.0, p.gravity_disp_y, 0.0);
                    let pt_local_q = avfx_euler_quat(
                        Vec3::from(pt.rot.evaluate_dual_clock_with_rand(
                            p.age_frames,
                            uv_age,
                            [0.0; 3],
                            p.rand_rot,
                        )),
                        pt.rot_order,
                    );
                    let pt_quat = p.injection_quat * pt_local_q;
                    let base_scl = pt.scl.evaluate(p.age_frames, [1.0; 3]);
                    let raw_scl = pt.scl.evaluate_dual_clock_with_rand(
                        p.age_frames,
                        uv_age,
                        [1.0; 3],
                        p.rand_scl,
                    );
                    let pt_scl = Vec3::new(
                        if base_scl[0] >= 0.0 { raw_scl[0].max(0.005) } else { raw_scl[0] },
                        if base_scl[1] >= 0.0 { raw_scl[1].max(0.005) } else { raw_scl[1] },
                        if base_scl[2] >= 0.0 { raw_scl[2].max(0.005) } else { raw_scl[2] },
                    );
                    let pt_mat = avfx_local_ccot_mat(pt_pos, pt_quat, pt_scl, pt.coord_compute_order);

                    let vemt_mat = Mat4::from_rotation_translation(p.emit_rot, p.emit_offset + p.emit_vel_disp);
                    let world_mat = em_world_mat * vemt_mat * pt_mat;

                    let pt_col = pt.color.evaluate(p.age_frames);
                    let base_col = [
                        pt_col[0] * em_col[0],
                        pt_col[1] * em_col[1],
                        pt_col[2] * em_col[2],
                        (pt_col[3] * em_col[3] * fade_alpha * em_fade).clamp(0.0, 8.0),
                    ];
                    if base_col[3] <= 0.002 {
                        continue;
                    }

                    let uv_set1 = pt.uv_sets.get(pt.tc1.uv_set_idx);
                    let uv_set2 = pt.uv_sets.get(pt.tc2.uv_set_idx);
                    let uv_set3 = pt.uv_sets.get(pt.tc3.uv_set_idx);
                    let uv_set4 = pt.uv_sets.get(pt.tc4.uv_set_idx);
                    let uv_set_td = pt.uv_sets.get(pt.td.uv_set_idx);

                    let effective_blend = pt.blend_mode;

                    // Respect all 9 AVFX `TBUT/TBVT` combinations (`Wrap/Clamp/Mirror x Wrap/Clamp/Mirror`)
                    // and full VFXEditor `TCCT` (`0=Mul, 1=Add, 2=Sub, 3=Max, 4=Min, 5=None`) +
                    // `TCAT` (`0=Mul, 1=Max, 2=Min, 3=None`) modes.
                    let uv1_mode = UvAddressMode::from_border(pt.tc1.border_u, pt.tc1.border_v);
                    let uv2_mode = UvAddressMode::from_border(pt.tc2.border_u, pt.tc2.border_v);
                    let uv3_mode = UvAddressMode::from_border(pt.tc3.border_u, pt.tc3.border_v);
                    let uv4_mode = UvAddressMode::from_border(pt.tc4.border_u, pt.tc4.border_v);
                    let td_mode = UvAddressMode::from_border(pt.td.border_u, pt.td.border_v);
                    let tc2_ch_mode = encode_tex_channel_mode(pt.tc2.color_calc, pt.tc2.alpha_calc);
                    let tc3_ch_mode = encode_tex_channel_mode(pt.tc3.color_calc, pt.tc3.alpha_calc);
                    let tc4_ch_mode = encode_tex_channel_mode(pt.tc4.color_calc, pt.tc4.alpha_calc);
                    let td_power = if td_path.is_some() {
                        pt.td.power.evaluate(p.age_frames, 0.0).clamp(-2.0, 2.0)
                    } else {
                        0.0
                    };
                    let td_affect_mask: u8 = if td_path.is_some() && td_power.abs() > 1e-4 {
                        (if pt.td.affect_tc1 { 1 } else { 0 })
                            | (if pt.td.affect_tc2 { 2 } else { 0 })
                            | (if pt.td.affect_tc3 { 4 } else { 0 })
                            | (if pt.td.affect_tc4 { 8 } else { 0 })
                    } else {
                        0
                    };
                    let active_tex2 = if tc2_ch_mode == TEX_CHANNEL_NOOP { None } else { tex2_path.clone() };
                    let active_tex3 = if tc3_ch_mode == TEX_CHANNEL_NOOP { None } else { tex3_path.clone() };
                    let active_tex4 = if tc4_ch_mode == TEX_CHANNEL_NOOP { None } else { tex4_path.clone() };
                    let active_td = if td_affect_mask == 0 { None } else { td_path.clone() };
                    let td_power_q = if active_td.is_some() {
                        ((td_power * 50.0).round() * 20.0).clamp(-1000.0, 1000.0) as i16
                    } else {
                        0
                    };
                    let eval_td_inv_q = |uv_set: Option<&AvfxUvSet>| -> [u16; 2] {
                        if active_td.is_none() {
                            return [1000, 1000];
                        }
                        let scl = uv_set
                            .map(|s| {
                                s.scale.evaluate_dual_clock_with_rand(
                                    p.age_frames,
                                    uv_age,
                                    [1.0, 1.0],
                                    p.rand_uv_scl,
                                )
                            })
                            .unwrap_or([1.0, 1.0]);
                        [
                            (1000.0 / scl[0].abs().max(1.0)).round().clamp(1.0, 1000.0) as u16,
                            (1000.0 / scl[1].abs().max(1.0)).round().clamp(1.0, 1000.0) as u16,
                        ]
                    };
                    let td_uv1_inv_q = eval_td_inv_q(uv_set1);
                    let td_uv2_inv_q = eval_td_inv_q(uv_set2);
                    let is_a8 = |tp: &Option<String>| {
                        tp.as_deref()
                            .and_then(|s| asset_store.get_texture(s))
                            .is_some_and(|d| d.format_code == 0x1131)
                    };
                    // Strict byte-exact BC1 (`0x3420`) luma-to-alpha rule:
                    // - In `TC2..TC4`, ONLY extract luma when `TCAT=Multiply && TCCT=None` on an
                    //   opaque BC1 texture (pure alpha-only mask where RGB is skipped; never override
                    //   `bC2A=0` when `TCCT=Multiply`, preserving `25855` P1 `bh_mask_grd01_p`!).
                    // - In `TC1`, on non-depth-writing (`!DsDw`) `AlphaBlend` shells with no `TC2`
                    //   mask and opaque dark-backed BC1 (e.g. `7507` P1 `aura_u02ah.atex`), extract luma.
                    let bc1_mask_c2a = |tp: &Option<String>, cc: TexColorCalc, ac: TexAlphaCalc| {
                        ac == TexAlphaCalc::Multiply
                            && cc == TexColorCalc::None
                            && tp
                                .as_deref()
                                .and_then(|s| asset_store.get_texture(s))
                                .is_some_and(|d| d.is_opaque_bc1)
                    };
                    let bc1_tc1_shell_c2a = effective_blend == AvfxBlendMode::AlphaBlend
                        && !pt.depth_write
                        && !pt.tc2.enabled
                        && tex1_path
                            .as_deref()
                            .and_then(|s| asset_store.get_texture(s))
                            .is_some_and(|d| d.opaque_bc1_has_dark_bg);

                    let key = BatchKey {
                        sort_order: blend_sort_order(effective_blend),
                        draw_priority: pt.draw_priority,
                        blend_mode: effective_blend,
                        tex1_path: tex1_path.clone(),
                        tex2_path: active_tex2.clone(),
                        tex3_path: active_tex3.clone(),
                        tex4_path: active_tex4.clone(),
                        td_path: active_td.clone(),
                        c2a_1: (pt.tc1.color_to_alpha || bc1_tc1_shell_c2a) && !is_a8(&tex1_path),
                        c2a_2: (pt.tc2.color_to_alpha
                            || bc1_mask_c2a(&active_tex2, pt.tc2.color_calc, pt.tc2.alpha_calc))
                            && !is_a8(&active_tex2),
                        c2a_3: (pt.tc3.color_to_alpha
                            || bc1_mask_c2a(&active_tex3, pt.tc3.color_calc, pt.tc3.alpha_calc))
                            && !is_a8(&active_tex3),
                        c2a_4: (pt.tc4.color_to_alpha
                            || bc1_mask_c2a(&active_tex4, pt.tc4.color_calc, pt.tc4.alpha_calc))
                            && !is_a8(&active_tex4),
                        tc1_color_none: tex1_path.is_some() && pt.tc1.color_calc == TexColorCalc::None,
                        tc1_alpha_none: tex1_path.is_some() && pt.tc1.alpha_calc == TexAlphaCalc::None,
                        uv1_mode,
                        uv2_mode,
                        uv3_mode,
                        uv4_mode,
                        td_mode,
                        tc2_ch_mode,
                        tc3_ch_mode,
                        tc4_ch_mode,
                        td_power_q,
                        td_affect_mask,
                        td_uv1_inv_q,
                        td_uv2_inv_q,
                        soft_particle: pt.soft_particle,
                    };

                    let pt_rbdt = RotDirBase::from_raw(pt.rot_dir_base);
                    scratch.clear();
                    match pt.variety {
                        ParticleVariety::Model | ParticleVariety::LightModel => {
                            emit_model_geometry(
                                eff,
                                p,
                                pt,
                                em_rbdt,
                                pt_rbdt,
                                pt_scl,
                                pt_quat,
                                em_world_mat,
                                world_mat,
                                base_col,
                                cam_right,
                                cam_up,
                                cam_world_pos,
                                fallback_to_cam,
                                uv_age,
                                uv_set1,
                                uv_set2,
                                uv_set3,
                                uv_set4,
                                uv_set_td,
                                &tex1_path,
                                effective_blend,
                                &mut scratch,
                            );
                        }
                        ParticleVariety::Powder => {
                            emit_powder_geometry(
                                p,
                                pt,
                                es,
                                binder_scale,
                                eff.revision_scale.abs() * gscale,
                                pt_scl,
                                pt_quat,
                                em_world_mat,
                                world_mat,
                                base_col,
                                cam_right,
                                cam_up,
                                uv_age,
                                uv_set1,
                                uv_set2,
                                uv_set3,
                                uv_set4,
                                uv_set_td,
                                &tex1_path,
                                &mut scratch,
                            );
                        }
                        ParticleVariety::Windmill => {
                            emit_windmill_geometry(
                                eff,
                                p,
                                pt,
                                es,
                                binder_scale,
                                gscale,
                                pt_rbdt,
                                pt_scl,
                                pt_quat,
                                em_world_mat,
                                world_mat,
                                base_col,
                                cam_right,
                                cam_up,
                                uv_age,
                                uv_set1,
                                uv_set2,
                                uv_set3,
                                uv_set4,
                                uv_set_td,
                                &tex1_path,
                                &mut scratch,
                            );
                        }
                        ParticleVariety::Polygon => {
                            emit_polygon_geometry(
                                eff,
                                p,
                                es,
                                binder_scale,
                                gscale,
                                pt_rbdt,
                                pt_scl,
                                pt_quat,
                                em_world_mat,
                                world_mat,
                                base_col,
                                cam_right,
                                cam_up,
                                uv_age,
                                uv_set1,
                                uv_set2,
                                uv_set3,
                                uv_set4,
                                uv_set_td,
                                &tex1_path,
                                &mut scratch,
                            );
                        }
                        ParticleVariety::Line => {
                            emit_line_geometry(
                                p,
                                pt,
                                gscale,
                                em_world_mat,
                                world_mat,
                                base_col,
                                cam_right,
                                cam_up,
                                &tex1_path,
                                &mut scratch,
                            );
                        }
                        ParticleVariety::Disc => {
                            emit_disc_geometry(
                                p,
                                pt,
                                pt_rbdt,
                                pt_scl,
                                pt_quat,
                                em_world_mat,
                                world_mat,
                                base_col,
                                cam_right,
                                cam_up,
                                uv_age,
                                uv_set1,
                                uv_set2,
                                uv_set3,
                                uv_set4,
                                uv_set_td,
                                &tex1_path,
                                &mut scratch,
                            );
                        }
                        ParticleVariety::Polyline => {
                            super::polyline::emit_polyline_geometry(
                                p,
                                pt,
                                es,
                                binder_scale,
                                base_col,
                                cam_right,
                                cam_up,
                                uv_age,
                                uv_set1,
                                uv_set2,
                                uv_set3,
                                uv_set4,
                                uv_set_td,
                                &tex1_path,
                                &mut scratch,
                            );
                        }
                        ParticleVariety::Decal | ParticleVariety::DecalRing => {
                            emit_decal_draw(
                                eff,
                                p,
                                pt,
                                world_mat,
                                base_col,
                                uv_age,
                                uv_set1,
                                uv_set2,
                                uv_set3,
                                uv_set4,
                                uv_set_td,
                                tex1_path,
                                active_tex2,
                                active_tex3,
                                active_tex4,
                                active_td,
                                effective_blend,
                                uv1_mode,
                                uv2_mode,
                                uv3_mode,
                                uv4_mode,
                                td_mode,
                                tc2_ch_mode,
                                tc3_ch_mode,
                                tc4_ch_mode,
                                td_power,
                                td_affect_mask,
                                live_player_pos,
                                live_fwd,
                                &mut decals,
                            );
                        }
                        // ModelSkin needs the actor's animated surface. Do not
                        // substitute a billboard or an unrelated Modl.
                        ParticleVariety::ModelSkin | ParticleVariety::Unsupported(_) => {}
                    }

                    push_verts(key, &scratch, &mut total_verts);
                }
            }
        }

        // Sort geometry batches and deferred decals by blend order + shader tier (minimizes PSO switches).
        grouped.sort_by_key(|(k, _)| {
            let tier: u8 = if k.tex2_path.is_some()
                || k.tex3_path.is_some()
                || k.tex4_path.is_some()
                || k.td_path.is_some()
            {
                2
            } else if k.tex1_path.is_some() {
                1
            } else {
                0
            };
            (k.sort_order, k.draw_priority, tier)
        });
        decals.sort_by_key(|d| {
            let is_uber: u8 = if d.tex2_path.is_some()
                || d.tex3_path.is_some()
                || d.tex4_path.is_some()
                || d.td_path.is_some()
            {
                1
            } else {
                0
            };
            (d.sort_order, is_uber)
        });

        let mut vertices = Vec::with_capacity(total_verts);
        let mut batches = Vec::with_capacity(grouped.len());
        for (key, verts) in grouped {
            if verts.is_empty() {
                continue;
            }
            let start = vertices.len() as u32;
            let count = verts.len() as u32;
            vertices.extend_from_slice(&verts);
            batches.push(AvfxDrawBatch {
                blend_mode: key.blend_mode,
                tex1_path: key.tex1_path,
                tex2_path: key.tex2_path,
                tex3_path: key.tex3_path,
                tex4_path: key.tex4_path,
                td_path: key.td_path,
                color_to_alpha_1: key.c2a_1,
                color_to_alpha_2: key.c2a_2,
                color_to_alpha_3: key.c2a_3,
                color_to_alpha_4: key.c2a_4,
                tc1_color_none: key.tc1_color_none,
                tc1_alpha_none: key.tc1_alpha_none,
                uv1_mode: key.uv1_mode,
                uv2_mode: key.uv2_mode,
                uv3_mode: key.uv3_mode,
                uv4_mode: key.uv4_mode,
                td_mode: key.td_mode,
                tc2_ch_mode: key.tc2_ch_mode,
                tc3_ch_mode: key.tc3_ch_mode,
                tc4_ch_mode: key.tc4_ch_mode,
                td_power: (key.td_power_q as f32) * 0.001,
                td_affect_mask: key.td_affect_mask,
                td_uv1_scale_inv: [
                    (key.td_uv1_inv_q[0] as f32) * 0.001,
                    (key.td_uv1_inv_q[1] as f32) * 0.001,
                ],
                td_uv2_scale_inv: [
                    (key.td_uv2_inv_q[0] as f32) * 0.001,
                    (key.td_uv2_inv_q[1] as f32) * 0.001,
                ],
                soft_particle: key.soft_particle,
                start_vertex: start,
                vertex_count: count,
            });
        }

        let player_torso_pos = live_skel.anchors[BpidAnchorKind::TorsoCenter.index()].position;
        let player_torso_arr = if player_torso_pos.is_finite() {
            player_torso_pos.to_array()
        } else {
            (live_player_pos + Vec3::Y * 1.0).to_array()
        };
        let target_capsule = self.live_target_pos.map(|tp| {
            let rad = (self.live_target_height * 0.35).clamp(0.55, 1.40);
            [tp.x, tp.y, tp.z, rad]
        });

        AvfxFrameSubmission {
            enabled: true,
            depth_occlusion,
            decal_debug: self.decal_debug,
            view_proj,
            ray_basis: None,
            player_pos: live_player_pos.to_array(),
            player_torso_pos: player_torso_arr,
            target_capsule,
            target_exclusion: None,
            depth_bias,
            frame_index,
            rejected_vertices,
            vertices,
            batches,
            decals,
            pending_textures,
        }
    }
}


impl AvfxPlayer {
    fn caster_light(&self, pose: &PlayerSkeletonSnapshot) -> Option<AvfxDecalDraw> {
        let cast = self.casts.iter().rev().find(|c| {
            c.local_transition.is_some() && !c.awaiting_external_anim && !c.timeline.cancelled_by_roll
        })?;
        let color = cast.local_transition.as_ref()?.light(cast.timeline.frame_30fps)?;
        let pos = |kind| pose.anchor(kind).position;
        let shoulder_span = pos(BpidAnchorKind::RightShoulder).distance(pos(BpidAnchorKind::LeftShoulder));
        let center = pos(BpidAnchorKind::TorsoCenter);
        let low = pos(BpidAnchorKind::LeftFoot).y.min(pos(BpidAnchorKind::RightFoot).y)
            .max(pos(BpidAnchorKind::CharacterRoot).y + 0.06);
        let high = pos(BpidAnchorKind::ChestHead).y + shoulder_span * 0.5;
        // Reject invalid skeleton samples rather than lighting a large section of terrain.
        if !center.is_finite() || !(0.2..=0.65).contains(&shoulder_span)
            || !(0.5..=2.4).contains(&(high - low)) {
            return None;
        }
        let diameter = 2.0 * shoulder_span;
        let world = Mat4::from_scale_rotation_translation(
            Vec3::new(diameter, high - low, diameter), Quat::IDENTITY,
            Vec3::new(center.x, (low + high) * 0.5, center.z),
        );
        Some(AvfxDecalDraw::caster_light(world, color, blend_sort_order(AvfxBlendMode::Additive)))
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_model_geometry(
    eff: &ActiveAvfxEffect,
    p: &ActiveParticleInstance,
    pt: &AvfxParticle,
    em_rbdt: RotDirBase,
    pt_rbdt: RotDirBase,
    pt_scl: Vec3,
    pt_quat: Quat,
    em_world_mat: Mat4,
    world_mat: Mat4,
    base_col: [f32; 4],
    cam_right: Vec3,
    cam_up: Vec3,
    cam_world_pos: Option<Vec3>,
    fallback_to_cam: Vec3,
    uv_age: f32,
    uv_set1: Option<&AvfxUvSet>,
    uv_set2: Option<&AvfxUvSet>,
    uv_set3: Option<&AvfxUvSet>,
    uv_set4: Option<&AvfxUvSet>,
    uv_set_td: Option<&AvfxUvSet>,
    tex1_path: &Option<String>,
    effective_blend: AvfxBlendMode,
    scratch: &mut Vec<AvfxVertex>,
) {
    let transform_uv = |raw_uv: [f32; 2], uv_set: Option<&AvfxUvSet>, frame: f32| {
        transform_uv_dual_clock_with_rand(
            raw_uv,
            uv_set,
            p.age_frames,
            frame,
            p.rand_uv_scl,
            p.rand_uv_scr,
        )
    };
    // Untextured LightModel (`PrVT=13`) layers in FFXIV are deferred point lights /
    // refraction volumes; drawing them with solid white creates opaque glow shells.
    if pt.variety == ParticleVariety::LightModel && tex1_path.is_none() {
        return;
    }
    let model_world_mat = match pt_rbdt {
        RotDirBase::BillboardCamera | RotDirBase::BillboardY => {
            let wpos = world_mat.transform_point3(Vec3::ZERO);
            let sx = em_world_mat.x_axis.truncate().length() * pt_scl.x;
            let sy = em_world_mat.y_axis.truncate().length() * pt_scl.y;
            let sz = em_world_mat.z_axis.truncate().length() * pt_scl.z;
            let bb = ffxiv_billboard_basis(
                pt_rbdt,
                wpos,
                cam_right,
                cam_up,
                None,
            );
            let model_rotation = if pt.rot_dir_base == 6 {
                camera_billboard_roll_screen(
                    em_world_mat * Mat4::from_quat(p.emit_rot),
                    cam_right,
                    cam_up,
                    em_rbdt == RotDirBase::BillboardCamera,
                ) * pt_quat
            } else {
                pt_quat
            };
            bb * Mat4::from_scale_rotation_translation(
                Vec3::new(sx, sy, sz),
                model_rotation,
                Vec3::ZERO,
            )
        }
        RotDirBase::BillboardLocalY => {
            // FFXIV `RBDT=9` (`BillboardLocalY`, e.g. Ikishoten `Ptcl[10/17]`):
            // tilt the local Y axis by `pt_quat` FIRST, then spin the cylindrical
            // billboard around that tilted axis so the strip ALWAYS faces the camera!
            let wpos = world_mat.transform_point3(Vec3::ZERO);
            let sx = em_world_mat.x_axis.truncate().length() * pt_scl.x;
            let sy = em_world_mat.y_axis.truncate().length() * pt_scl.y;
            let sz = em_world_mat.z_axis.truncate().length() * pt_scl.z;
            let tilted_y = (em_world_mat * Mat4::from_quat(pt_quat))
                .y_axis
                .truncate();
            let bb = ffxiv_billboard_basis(
                RotDirBase::BillboardLocalY,
                wpos,
                cam_right,
                cam_up,
                Some(tilted_y),
            );
            bb * Mat4::from_scale(Vec3::new(sx, sy, sz))
        }
        RotDirBase::Local(_) => world_mat,
    };
    // Per VFXEditor `AvfxParticleUvSet.cs`, `CUvT` is `TextureCalculateUV`
    // (ByParameter vs ByPixelPosition), NOT the vertex UV channel index; the
    // vertex UV channel for each texture slot follows its `UvSN` (`uv_set_idx`,
    // falling back cleanly to `uv1` when a higher model UV channel is zeroed).
    let uv1_ch = pt.tc1.uv_set_idx.min(3) as u8;
    let uv2_ch = pt.tc2.uv_set_idx.min(3) as u8;
    let uv3_ch = pt.tc3.uv_set_idx.min(3) as u8;
    let uv4_ch = pt.tc4.uv_set_idx.min(3) as u8;
    let uvtd_ch = pt.td.uv_set_idx.min(3) as u8;
    let use_fresnel = pt.variety == ParticleVariety::Model && pt.fresnel_type == 1;
    let lin3 = Mat3::from_mat4(model_world_mat);
    let det3 = lin3.determinant();
    let det_sign = if det3 < 0.0 { -1.0 } else { 1.0 };
    let normal_mat = if use_fresnel && det3.abs() > 1e-8 {
        lin3.inverse().transpose()
    } else {
        lin3
    };
    let (fr_pow, fr_rot_q, fr_col_b, fr_col_e) = if use_fresnel {
        let fr_rot = Vec3::from(pt.fresnel_rot.evaluate(p.age_frames, [0.0; 3]));
        (
            pt.fresnel_curve.evaluate(p.age_frames, 1.0).clamp(0.15, 8.0),
            avfx_euler_quat(fr_rot, pt.rot_order),
            pt.fresnel_col_begin.evaluate(p.age_frames),
            pt.fresnel_col_end.evaluate(p.age_frames),
        )
    } else {
        (1.0, Quat::IDENTITY, [1.0; 4], [1.0; 4])
    };
    let cull_mode = pt.cull_type;
    let model_idx = if pt.model_indices.len() > 1 && !pt.model_morph.keys.is_empty() {
        let moph = pt.model_morph.evaluate(p.age_frames, 0.0).clamp(0.0, 1.0);
        let slot = ((moph * (pt.model_indices.len() - 1) as f32).round() as usize)
            .min(pt.model_indices.len() - 1);
        pt.model_indices[slot] as usize
    } else {
        pt.model_indices.first().copied().unwrap_or(0) as usize
    };
    if let Some(model) = eff.doc.models.get(model_idx) {
        for tri in model.indices.chunks_exact(3) {
            let (Some(v0), Some(v1), Some(v2)) = (
                model.vertices.get(tri[0] as usize),
                model.vertices.get(tri[1] as usize),
                model.vertices.get(tri[2] as usize),
            ) else {
                continue;
            };
            let wp0 = model_world_mat.transform_point3(Vec3::from(v0.pos));
            let wp1 = model_world_mat.transform_point3(Vec3::from(v1.pos));
            let wp2 = model_world_mat.transform_point3(Vec3::from(v2.pos));
            if cull_mode == 1 || cull_mode == 2 {
                let tri_center = (wp0 + wp1 + wp2) * (1.0 / 3.0);
                let to_cam_tri = cam_world_pos
                    .map(|cp| (cp - tri_center).normalize_or_zero())
                    .filter(|v| v.length_squared() > 1e-4)
                    .unwrap_or(fallback_to_cam);
                let face_n = (wp1 - wp0).cross(wp2 - wp0) * det_sign;
                let facing = face_n.dot(to_cam_tri);
                if (cull_mode == 1 && facing < 0.0)
                    || (cull_mode == 2 && facing > 0.0)
                {
                    continue;
                }
            }
            let wps = [wp0, wp1, wp2];
            let vs = [v0, v1, v2];
            let face_fallback_n = if use_fresnel {
                (wp1 - wp0).cross(wp2 - wp0).normalize_or_zero()
            } else {
                Vec3::Y
            };
            for k in 0..3 {
                let v = vs[k];
                let wp = wps[k];
                let mut vc = [
                    v.color[0] * base_col[0],
                    v.color[1] * base_col[1],
                    v.color[2] * base_col[2],
                    (v.color[3] * base_col[3]).clamp(0.0, 8.0),
                ];
                if use_fresnel {
                    let local_n = fr_rot_q * Vec3::from(v.normal);
                    let mut wn = (normal_mat * local_n).normalize_or_zero();
                    if wn.length_squared() < 1e-4 {
                        wn = face_fallback_n;
                    }
                    let to_cam = cam_world_pos
                        .map(|cp| (cp - wp).normalize_or_zero())
                        .filter(|d| d.length_squared() > 1e-4)
                        .unwrap_or(fallback_to_cam);
                    let ndotv = wn.dot(to_cam).abs().clamp(0.0, 1.0);
                    let fr_t = ndotv.powf(fr_pow);
                    let fr_r = fr_col_b[0] + (fr_col_e[0] - fr_col_b[0]) * fr_t;
                    let fr_g = fr_col_b[1] + (fr_col_e[1] - fr_col_b[1]) * fr_t;
                    let fr_b = fr_col_b[2] + (fr_col_e[2] - fr_col_b[2]) * fr_t;
                    let fr_a = (fr_col_b[3] + (fr_col_e[3] - fr_col_b[3]) * fr_t).clamp(0.0, 1.0);
                    let (rgb_cap, alpha_cap) = if effective_blend == AvfxBlendMode::AlphaBlend {
                        (2.5, 1.0)
                    } else {
                        (8.0, 8.0)
                    };
                    vc = [
                        (vc[0] * fr_r).clamp(0.0, rgb_cap),
                        (vc[1] * fr_g).clamp(0.0, rgb_cap),
                        (vc[2] * fr_b).clamp(0.0, rgb_cap),
                        (vc[3] * fr_a).clamp(0.0, alpha_cap),
                    ];
                }
                scratch.push(AvfxVertex {
                    pos: wp.to_array(),
                    color: vc,
                    uv1: transform_uv(v.uv_for_channel(uv1_ch), uv_set1, uv_age),
                    uv2: transform_uv(v.uv_for_channel(uv2_ch), uv_set2, uv_age),
                    uv3: transform_uv(v.uv_for_channel(uv3_ch), uv_set3, uv_age),
                    uv4: transform_uv(v.uv_for_channel(uv4_ch), uv_set4, uv_age),
                    uv_td: transform_uv(v.uv_for_channel(uvtd_ch), uv_set_td, uv_age),
                });
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_powder_geometry(
    p: &ActiveParticleInstance,
    pt: &AvfxParticle,
    es: Vec3,
    binder_scale: Vec3,
    sprite_scale: Vec3,
    pt_scl: Vec3,
    pt_quat: Quat,
    em_world_mat: Mat4,
    world_mat: Mat4,
    base_col: [f32; 4],
    cam_right: Vec3,
    cam_up: Vec3,
    uv_age: f32,
    uv_set1: Option<&AvfxUvSet>,
    uv_set2: Option<&AvfxUvSet>,
    uv_set3: Option<&AvfxUvSet>,
    uv_set4: Option<&AvfxUvSet>,
    uv_set_td: Option<&AvfxUvSet>,
    tex1_path: &Option<String>,
    scratch: &mut Vec<AvfxVertex>,
) {
    let transform_uv = |raw_uv: [f32; 2], uv_set: Option<&AvfxUvSet>, frame: f32| {
        transform_uv_dual_clock_with_rand(
            raw_uv,
            uv_set,
            p.age_frames,
            frame,
            p.rand_uv_scl,
            p.rand_uv_scr,
        )
    };
    if let Some(ref smpl) = pt.simple {
        let cu = smpl.uv_cell_u.max(1);
        let cv = smpl.uv_cell_v.max(1);
        let total_cells = cu * cv;
        let inv_u = 1.0 / (cu as f32);
        let inv_v = 1.0 / (cv as f32);

        for sp in &p.sub_particles {
            let t = (sp.age_frames / sp.life_frames.max(1.0)).clamp(0.0, 1.0);
            let sc = eval_simple_color(smpl, sp.age_frames, sp.life_frames);
            let col = [
                sc[0] * base_col[0],
                sc[1] * base_col[1],
                sc[2] * base_col[2],
                (sc[3] * base_col[3]).clamp(0.0, 1.0),
            ];
            if col[3] <= 0.002 {
                continue;
            }
            let t_s = t.powf(smpl.scale_curve.clamp(0.05, 16.0));
            let sx = (smpl.scale_begin[0]
                + (smpl.scale_end[0] - smpl.scale_begin[0]) * t_s)
                * sp.scale_rand[0]
                * sprite_scale.x;
            let sy = (smpl.scale_begin[1]
                + (smpl.scale_end[1] - smpl.scale_begin[1]) * t_s)
                * sp.scale_rand[1]
                * sprite_scale.y;
            let half_x = (sx * 0.5).clamp(0.02, 2.5);
            let half_y = (sy * 0.5).clamp(0.02, 2.5);

            let center = em_world_mat.transform_point3(sp.local_pos);
            let cell = if total_cells > 1 {
                (sp.uv_seed
                    + (sp.age_frames as u32 / smpl.uv_interval.max(1)))
                    % total_cells
            } else {
                0
            };
            let u0 = (cell % cu) as f32 * inv_u;
            let v0 = (cell / cu) as f32 * inv_v;
            let u1 = u0 + inv_u;
            let v1 = v0 + inv_v;

            let blk_n = smpl.block_num.clamp(1, 8);
            let blk_step = std::f32::consts::TAU / (blk_n as f32);
            for k in 0..blk_n {
                let ang = sp.rot_z + (k as f32) * blk_step;
                let (s, c) = ang.sin_cos();
                let rx = (cam_right * c + cam_up * s) * half_x;
                let ry = (-cam_right * s + cam_up * c) * half_y;
                let quad_center = center + rx * smpl.pivot[0] + ry * smpl.pivot[1];

                push_billboard_quad(
                    scratch,
                    quad_center,
                    rx,
                    ry,
                    col,
                    [u0, v0],
                    [u1, v1],
                );
            }
        }
    } else if tex1_path.is_some() {
        // A single Powder sprite is a unit quad before scaling. Preserve its authored Z roll.
        let center = world_mat.transform_point3(Vec3::ZERO);
        let half_x = (pt_scl.x.abs() * es.x.abs() * binder_scale.x.abs() * 0.5)
            .clamp(0.005, 2.5);
        let half_y = (pt_scl.y.abs() * es.y.abs() * binder_scale.y.abs() * 0.5)
            .clamp(0.005, 2.5);
        let rot_z = pt_quat.to_euler(glam::EulerRot::YXZ).2;
        let (s, c) = rot_z.sin_cos();
        let rx = (cam_right * c + cam_up * s) * half_x;
        let ry = (-cam_right * s + cam_up * c) * half_y;
        let p_bl = (center - rx - ry).to_array();
        let p_br = (center + rx - ry).to_array();
        let p_tr = (center + rx + ry).to_array();
        let p_tl = (center - rx + ry).to_array();
        let t0 = transform_uv([-0.5, 0.5], uv_set1, uv_age);
        let t1 = transform_uv([0.5, 0.5], uv_set1, uv_age);
        let t2 = transform_uv([0.5, -0.5], uv_set1, uv_age);
        let t3 = transform_uv([-0.5, -0.5], uv_set1, uv_age);
        let m0 = transform_uv([-0.5, 0.5], uv_set2, uv_age);
        let m1 = transform_uv([0.5, 0.5], uv_set2, uv_age);
        let m2 = transform_uv([0.5, -0.5], uv_set2, uv_age);
        let m3 = transform_uv([-0.5, -0.5], uv_set2, uv_age);
        let n0 = transform_uv([-0.5, 0.5], uv_set3, uv_age);
        let n1 = transform_uv([0.5, 0.5], uv_set3, uv_age);
        let n2 = transform_uv([0.5, -0.5], uv_set3, uv_age);
        let n3 = transform_uv([-0.5, -0.5], uv_set3, uv_age);
        let q0 = transform_uv([-0.5, 0.5], uv_set4, uv_age);
        let q1 = transform_uv([0.5, 0.5], uv_set4, uv_age);
        let q2 = transform_uv([0.5, -0.5], uv_set4, uv_age);
        let q3 = transform_uv([-0.5, -0.5], uv_set4, uv_age);
        let d0 = transform_uv([-0.5, 0.5], uv_set_td, uv_age);
        let d1 = transform_uv([0.5, 0.5], uv_set_td, uv_age);
        let d2 = transform_uv([0.5, -0.5], uv_set_td, uv_age);
        let d3 = transform_uv([-0.5, -0.5], uv_set_td, uv_age);
        scratch.push(AvfxVertex { pos: p_bl, color: base_col, uv1: t0, uv2: m0, uv3: n0, uv4: q0, uv_td: d0 });
        scratch.push(AvfxVertex { pos: p_br, color: base_col, uv1: t1, uv2: m1, uv3: n1, uv4: q1, uv_td: d1 });
        scratch.push(AvfxVertex { pos: p_tr, color: base_col, uv1: t2, uv2: m2, uv3: n2, uv4: q2, uv_td: d2 });
        scratch.push(AvfxVertex { pos: p_bl, color: base_col, uv1: t0, uv2: m0, uv3: n0, uv4: q0, uv_td: d0 });
        scratch.push(AvfxVertex { pos: p_tr, color: base_col, uv1: t2, uv2: m2, uv3: n2, uv4: q2, uv_td: d2 });
        scratch.push(AvfxVertex { pos: p_tl, color: base_col, uv1: t3, uv2: m3, uv3: n3, uv4: q3, uv_td: d3 });
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_windmill_geometry(
    eff: &ActiveAvfxEffect,
    p: &ActiveParticleInstance,
    pt: &AvfxParticle,
    es: Vec3,
    binder_scale: Vec3,
    gscale: f32,
    pt_rbdt: RotDirBase,
    pt_scl: Vec3,
    pt_quat: Quat,
    em_world_mat: Mat4,
    world_mat: Mat4,
    base_col: [f32; 4],
    cam_right: Vec3,
    cam_up: Vec3,
    uv_age: f32,
    uv_set1: Option<&AvfxUvSet>,
    uv_set2: Option<&AvfxUvSet>,
    uv_set3: Option<&AvfxUvSet>,
    uv_set4: Option<&AvfxUvSet>,
    uv_set_td: Option<&AvfxUvSet>,
    tex1_path: &Option<String>,
    scratch: &mut Vec<AvfxVertex>,
) {
    let transform_uv = |raw_uv: [f32; 2], uv_set: Option<&AvfxUvSet>, frame: f32| {
        transform_uv_dual_clock_with_rand(
            raw_uv,
            uv_set,
            p.age_frames,
            frame,
            p.rand_uv_scl,
            p.rand_uv_scr,
        )
    };
    // FFXIV `PrVT=2` (`風車` Windmill / 4-quadrant pinwheel):
    // Tiles a single-quadrant radial texture whose focal center is at `UV=(1.0, 1.0)`
    // (`raw_uv = [+0.5, +0.5]`) and outer corner at `UV=(0.0, 0.0)` (`[-0.5, -0.5]`)
    // across 4 symmetric quadrants meeting at local `(0, 0, 0)`.
    // - `WUvT = 0` (Pinwheel / 90° rotational symmetry, default)
    // - `WUvT != 0` (4-way mirror symmetry)
    if tex1_path.is_some() {
        let uv_type = pt.windmill.map(|w| w.uv_type).unwrap_or(0);
        // Verified in `ffxiv_dx11.exe` (`0x1403A8583`) and CN SqPack (`cmws_shoot1c`,
        // `2kt_ws13c0x`, `2kt_ws13t0x`): `PrVT=2` Windmill defaults `RBDT=-1 -> 10 (None)`
        // because Windmill is inherently a camera-facing radial pinwheel billboard
        // (paired with `RBDT=6` `closs03bf` cross flash in `2kt_ws13c0x`/`2kt_ws13t0x`),
        // unless an explicit `0..=2` local axis or `4/8/9` axis billboard is specified.
        let effective_rbdt = match pt_rbdt {
            RotDirBase::Local(10) => RotDirBase::BillboardCamera,
            other => other,
        };
        let xform = match effective_rbdt {
            RotDirBase::BillboardCamera
            | RotDirBase::BillboardY
            | RotDirBase::BillboardLocalY => {
                let center = world_mat.transform_point3(Vec3::ZERO);
                let ex = es.x.abs().max(es.z.abs());
                let ey = if (es.x - es.z).abs() < 1e-3 && (es.y - 1.0).abs() < 1e-3 {
                    ex
                } else {
                    es.y.abs()
                };
                let (sx, sy) = if eff.native_spell {
                    (
                        (pt_scl.x * ex * binder_scale.x).abs().clamp(0.05, 8.0),
                        (pt_scl.y * ey * binder_scale.y).abs().clamp(0.05, 8.0),
                    )
                } else {
                    (
                        ((pt_scl.x * ex * eff.revision_scale.x).abs() * gscale).clamp(0.05, 8.0),
                        ((pt_scl.y * ey * eff.revision_scale.y).abs() * gscale).clamp(0.05, 8.0),
                    )
                };
                ffxiv_billboard_basis(
                    effective_rbdt,
                    center,
                    cam_right,
                    cam_up,
                    Some(em_world_mat.y_axis.truncate()),
                ) * Mat4::from_scale_rotation_translation(
                    Vec3::new(sx, sy, 1.0),
                    pt_quat,
                    Vec3::ZERO,
                )
            }
            RotDirBase::Local(_) => {
                // Clamp extreme local Windmill diameters safely like Polygon while
                // preserving exact emitter/particle billboard or 3D orientation.
                let ax_x = world_mat.x_axis.truncate();
                let ax_y = world_mat.y_axis.truncate();
                let lx = ax_x.length();
                let ly = ax_y.length();
                let max_d = 8.0 * gscale;
                let ux = if lx > max_d && lx > 1e-4 {
                    ax_x * (max_d / lx)
                } else {
                    ax_x
                };
                let uy = if ly > max_d && ly > 1e-4 {
                    ax_y * (max_d / ly)
                } else {
                    ax_y
                };
                let center = world_mat.transform_point3(Vec3::ZERO);
                Mat4::from_cols(
                    ux.extend(0.0),
                    uy.extend(0.0),
                    world_mat.z_axis,
                    center.extend(1.0),
                )
            }
        };

        // Each quadrant is `[p_bl, p_br, p_tr, p_tl]` in `[-0.25..+0.25]^2` (native
        // FFXIV `PrVT=2` half-radius `0.25`, total width `0.5 * Scl`) with raw UVs
        // `[uv_bl, uv_br, uv_tr, uv_tl]` in `[-0.5..+0.5]^2` (`[+0.5, +0.5]` = UV `(1,1)` at `(0,0)`).
        let quads: [([f32; 2], [f32; 2], [[f32; 2]; 4]); 4] = if uv_type == 0 {
            // Rotational pinwheel (`0°`, `90°`, `180°`, `270°` around center `(0,0)`)
            [
                // Top-Left `[-0.25..0, 0..+0.25]`: BR corner is `(0,0)` -> `[+0.5, +0.5]`
                (
                    [-0.25, 0.0],
                    [0.0, 0.25],
                    [[-0.5, 0.5], [0.5, 0.5], [0.5, -0.5], [-0.5, -0.5]],
                ),
                // Top-Right `[0..+0.25, 0..+0.25]`: BL corner is `(0,0)` -> `[+0.5, +0.5]`
                (
                    [0.0, 0.0],
                    [0.25, 0.25],
                    [[0.5, 0.5], [0.5, -0.5], [-0.5, -0.5], [-0.5, 0.5]],
                ),
                // Bottom-Right `[0..+0.25, -0.25..0]`: TL corner is `(0,0)` -> `[+0.5, +0.5]`
                (
                    [0.0, -0.25],
                    [0.25, 0.0],
                    [[0.5, -0.5], [-0.5, -0.5], [-0.5, 0.5], [0.5, 0.5]],
                ),
                // Bottom-Left `[-0.25..0, -0.25..0]`: TR corner is `(0,0)` -> `[+0.5, +0.5]`
                (
                    [-0.25, -0.25],
                    [0.0, 0.0],
                    [[-0.5, -0.5], [-0.5, 0.5], [0.5, 0.5], [0.5, -0.5]],
                ),
            ]
        } else {
            // 4-way mirror (`u = 1 - |4x|`, `v = 1 - |4y|`)
            [
                (
                    [-0.25, 0.0],
                    [0.0, 0.25],
                    [[-0.5, 0.5], [0.5, 0.5], [0.5, -0.5], [-0.5, -0.5]],
                ),
                (
                    [0.0, 0.0],
                    [0.25, 0.25],
                    [[0.5, 0.5], [-0.5, 0.5], [-0.5, -0.5], [0.5, -0.5]],
                ),
                (
                    [0.0, -0.25],
                    [0.25, 0.0],
                    [[0.5, -0.5], [-0.5, -0.5], [-0.5, 0.5], [0.5, 0.5]],
                ),
                (
                    [-0.25, -0.25],
                    [0.0, 0.0],
                    [[-0.5, -0.5], [0.5, -0.5], [0.5, 0.5], [-0.5, 0.5]],
                ),
            ]
        };

        for (xy_min, xy_max, ruv) in quads {
            let corners_pos = [
                xform.transform_point3(Vec3::new(xy_min[0], xy_min[1], 0.0)).to_array(),
                xform.transform_point3(Vec3::new(xy_max[0], xy_min[1], 0.0)).to_array(),
                xform.transform_point3(Vec3::new(xy_max[0], xy_max[1], 0.0)).to_array(),
                xform.transform_point3(Vec3::new(xy_min[0], xy_max[1], 0.0)).to_array(),
            ];
            let mut vtx = [AvfxVertex {
                pos: [0.0; 3],
                color: base_col,
                uv1: [0.0; 2],
                uv2: [0.0; 2],
                uv3: [0.0; 2],
                uv4: [0.0; 2],
                uv_td: [0.0; 2],
            }; 4];
            for ci in 0..4 {
                vtx[ci].pos = corners_pos[ci];
                vtx[ci].uv1 = transform_uv(ruv[ci], uv_set1, uv_age);
                vtx[ci].uv2 = transform_uv(ruv[ci], uv_set2, uv_age);
                vtx[ci].uv3 = transform_uv(ruv[ci], uv_set3, uv_age);
                vtx[ci].uv4 = transform_uv(ruv[ci], uv_set4, uv_age);
                vtx[ci].uv_td = transform_uv(ruv[ci], uv_set_td, uv_age);
            }
            scratch.push(vtx[0]);
            scratch.push(vtx[1]);
            scratch.push(vtx[2]);
            scratch.push(vtx[0]);
            scratch.push(vtx[2]);
            scratch.push(vtx[3]);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_polygon_geometry(
    eff: &ActiveAvfxEffect,
    p: &ActiveParticleInstance,
    es: Vec3,
    binder_scale: Vec3,
    gscale: f32,
    pt_rbdt: RotDirBase,
    pt_scl: Vec3,
    pt_quat: Quat,
    em_world_mat: Mat4,
    world_mat: Mat4,
    base_col: [f32; 4],
    cam_right: Vec3,
    cam_up: Vec3,
    uv_age: f32,
    uv_set1: Option<&AvfxUvSet>,
    uv_set2: Option<&AvfxUvSet>,
    uv_set3: Option<&AvfxUvSet>,
    uv_set4: Option<&AvfxUvSet>,
    uv_set_td: Option<&AvfxUvSet>,
    tex1_path: &Option<String>,
    scratch: &mut Vec<AvfxVertex>,
) {
    let transform_uv = |raw_uv: [f32; 2], uv_set: Option<&AvfxUvSet>, frame: f32| {
        transform_uv_dual_clock_with_rand(
            raw_uv,
            uv_set,
            p.age_frames,
            frame,
            p.rand_uv_scl,
            p.rand_uv_scr,
        )
    };
    // Only draw textured quads/polygons; untextured polygons would be solid opaque squares.
    if tex1_path.is_some() {
        // Transform all 4 corners individually so rotated UvSt (`Rot != 0`)
        // rotates cleanly around `(0.5, 0.5)` instead of collapsing into a band!
        let t0 = transform_uv([-0.5, 0.5], uv_set1, uv_age);
        let t1 = transform_uv([0.5, 0.5], uv_set1, uv_age);
        let t2 = transform_uv([0.5, -0.5], uv_set1, uv_age);
        let t3 = transform_uv([-0.5, -0.5], uv_set1, uv_age);
        let m0 = transform_uv([-0.5, 0.5], uv_set2, uv_age);
        let m1 = transform_uv([0.5, 0.5], uv_set2, uv_age);
        let m2 = transform_uv([0.5, -0.5], uv_set2, uv_age);
        let m3 = transform_uv([-0.5, -0.5], uv_set2, uv_age);
        let n0 = transform_uv([-0.5, 0.5], uv_set3, uv_age);
        let n1 = transform_uv([0.5, 0.5], uv_set3, uv_age);
        let n2 = transform_uv([0.5, -0.5], uv_set3, uv_age);
        let n3 = transform_uv([-0.5, -0.5], uv_set3, uv_age);
        let q0 = transform_uv([-0.5, 0.5], uv_set4, uv_age);
        let q1 = transform_uv([0.5, 0.5], uv_set4, uv_age);
        let q2 = transform_uv([0.5, -0.5], uv_set4, uv_age);
        let q3 = transform_uv([-0.5, -0.5], uv_set4, uv_age);
        let d0 = transform_uv([-0.5, 0.5], uv_set_td, uv_age);
        let d1 = transform_uv([0.5, 0.5], uv_set_td, uv_age);
        let d2 = transform_uv([0.5, -0.5], uv_set_td, uv_age);
        let d3 = transform_uv([-0.5, -0.5], uv_set_td, uv_age);
        let (p0, p1, p2, p3) = match pt_rbdt {
            RotDirBase::BillboardCamera
            | RotDirBase::BillboardY
            | RotDirBase::BillboardLocalY => {
                let center = world_mat.transform_point3(Vec3::ZERO);
                let (sx, sy) = if eff.native_spell {
                    ((pt_scl.x * es.x * binder_scale.x).abs(), (pt_scl.y * es.y * binder_scale.y).abs())
                } else {
                    (
                        ((pt_scl.x * es.x * eff.revision_scale.x).abs() * gscale).clamp(0.1, 8.0),
                        ((pt_scl.y * es.y * eff.revision_scale.y).abs() * gscale).clamp(0.1, 8.0),
                    )
                };
                let bb = ffxiv_billboard_basis(
                    pt_rbdt,
                    center,
                    cam_right,
                    cam_up,
                    Some(em_world_mat.y_axis.truncate()),
                ) * Mat4::from_scale_rotation_translation(
                    Vec3::new(sx, sy, 1.0),
                    pt_quat,
                    Vec3::ZERO,
                );
                (
                    bb.transform_point3(Vec3::new(-0.5, -0.5, 0.0)).to_array(),
                    bb.transform_point3(Vec3::new(0.5, -0.5, 0.0)).to_array(),
                    bb.transform_point3(Vec3::new(0.5, 0.5, 0.0)).to_array(),
                    bb.transform_point3(Vec3::new(-0.5, 0.5, 0.0)).to_array(),
                )
            }
            // Local 3D oriented quad (automatically camera-facing when parent Emit has RBDT=5/6!)
            RotDirBase::Local(_) => (
                world_mat.transform_point3(Vec3::new(-0.5, -0.5, 0.0)).to_array(),
                world_mat.transform_point3(Vec3::new(0.5, -0.5, 0.0)).to_array(),
                world_mat.transform_point3(Vec3::new(0.5, 0.5, 0.0)).to_array(),
                world_mat.transform_point3(Vec3::new(-0.5, 0.5, 0.0)).to_array(),
            ),
        };
        scratch.push(AvfxVertex { pos: p0, color: base_col, uv1: t0, uv2: m0, uv3: n0, uv4: q0, uv_td: d0 });
        scratch.push(AvfxVertex { pos: p1, color: base_col, uv1: t1, uv2: m1, uv3: n1, uv4: q1, uv_td: d1 });
        scratch.push(AvfxVertex { pos: p2, color: base_col, uv1: t2, uv2: m2, uv3: n2, uv4: q2, uv_td: d2 });
        scratch.push(AvfxVertex { pos: p0, color: base_col, uv1: t0, uv2: m0, uv3: n0, uv4: q0, uv_td: d0 });
        scratch.push(AvfxVertex { pos: p2, color: base_col, uv1: t2, uv2: m2, uv3: n2, uv4: q2, uv_td: d2 });
        scratch.push(AvfxVertex { pos: p3, color: base_col, uv1: t3, uv2: m3, uv3: n3, uv4: q3, uv_td: d3 });
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_line_geometry(
    p: &ActiveParticleInstance,
    pt: &AvfxParticle,
    gscale: f32,
    em_world_mat: Mat4,
    world_mat: Mat4,
    base_col: [f32; 4],
    cam_right: Vec3,
    cam_up: Vec3,
    tex1_path: &Option<String>,
    scratch: &mut Vec<AvfxVertex>,
) {
    // `PrVT=3` Line: when driven by `Smpl` (e.g. `cmws_shoot1c`, `2kt_ws02t0t`,
    // `2kt_ws10t0t`, `ab_2kt023t0x`), honor authentic FFXIV `LLin`/`LLax` lengths
    // (e.g. 0.02m fine glints on `cmws_shoot1c`) instead of oversized white needles!
    let cam_fwd = cam_right.cross(cam_up).normalize_or_zero();
    let cam_fwd = if cam_fwd.length_squared() < 1e-4 { Vec3::Z } else { cam_fwd };
    if let Some(ref smpl) = pt.simple {
        for sp in &p.sub_particles {
            let t = (sp.age_frames / sp.life_frames.max(1.0)).clamp(0.0, 1.0);
            let sc = eval_simple_color(smpl, sp.age_frames, sp.life_frames);
            let col = [
                sc[0] * base_col[0],
                sc[1] * base_col[1],
                sc[2] * base_col[2],
                (sc[3] * base_col[3]).clamp(0.0, 1.0),
            ];
            if col[3] <= 0.002 {
                continue;
            }
            let sx = (smpl.scale_begin[0]
                + (smpl.scale_end[0] - smpl.scale_begin[0]) * t)
                * sp.scale_rand[0]
                * gscale;
            let half_w = (sx.abs() * 0.14).clamp(0.003, 0.014);
            let head = em_world_mat.transform_point3(sp.local_pos);
            let world_vel = em_world_mat.transform_vector3(sp.vel);
            let spd = world_vel.length();
            let axis = if spd > 1e-4 { world_vel / spd } else { cam_up };
            let len = sp.line_len.clamp(0.012, 0.45) * gscale;
            let mut side = axis.cross(cam_fwd).normalize_or_zero();
            if side.length_squared() < 1e-4 {
                side = cam_right;
            }
            let side = side * half_w;
            let tail_col = [col[0], col[1], col[2], 0.0];
            let p_tail = head - axis * len;
            let p_mid = head - axis * (len * 0.35);
            let u_tail = [0.5, 0.0];
            let u_ml = [0.0, 0.5];
            let u_mr = [1.0, 0.5];
            let u_head = [0.5, 1.0];
            scratch.push(AvfxVertex { pos: p_tail.to_array(), color: tail_col, uv1: u_tail, uv2: u_tail, uv3: u_tail, uv4: u_tail, uv_td: u_tail });
            scratch.push(AvfxVertex { pos: (p_mid - side).to_array(), color: col, uv1: u_ml, uv2: u_ml, uv3: u_ml, uv4: u_ml, uv_td: u_ml });
            scratch.push(AvfxVertex { pos: (p_mid + side).to_array(), color: col, uv1: u_mr, uv2: u_mr, uv3: u_mr, uv4: u_mr, uv_td: u_mr });
            scratch.push(AvfxVertex { pos: (p_mid - side).to_array(), color: col, uv1: u_ml, uv2: u_ml, uv3: u_ml, uv4: u_ml, uv_td: u_ml });
            scratch.push(AvfxVertex { pos: head.to_array(), color: tail_col, uv1: u_head, uv2: u_head, uv3: u_head, uv4: u_head, uv_td: u_head });
            scratch.push(AvfxVertex { pos: (p_mid + side).to_array(), color: col, uv1: u_mr, uv2: u_mr, uv3: u_mr, uv4: u_mr, uv_td: u_mr });
        }
    } else if tex1_path.is_some() {
        let center = world_mat.transform_point3(Vec3::ZERO);
        let len = pt
            .line_length
            .as_ref()
            .map(|c| c.evaluate(p.age_frames, 0.6).abs().clamp(0.15, 2.5))
            .unwrap_or(0.6)
            * gscale;
        let half_w = (0.025 * gscale).clamp(0.01, 0.045);
        let axis = world_mat.transform_vector3(Vec3::Z).normalize_or_zero();
        let axis = if axis.length_squared() < 1e-4 { cam_up } else { axis };
        let mut side = axis.cross(cam_fwd).normalize_or_zero();
        if side.length_squared() < 1e-4 {
            side = cam_right;
        }
        let side = side * half_w;
        let tip_col = [base_col[0], base_col[1], base_col[2], 0.0];
        let p_tail = center;
        let p_mid = center + axis * (len * 0.35);
        let p_tip = center + axis * len;
        let u_tail = [0.5, 0.0];
        let u_ml = [0.0, 0.5];
        let u_mr = [1.0, 0.5];
        let u_head = [0.5, 1.0];
        scratch.push(AvfxVertex { pos: p_tail.to_array(), color: tip_col, uv1: u_tail, uv2: u_tail, uv3: u_tail, uv4: u_tail, uv_td: u_tail });
        scratch.push(AvfxVertex { pos: (p_mid - side).to_array(), color: base_col, uv1: u_ml, uv2: u_ml, uv3: u_ml, uv4: u_ml, uv_td: u_ml });
        scratch.push(AvfxVertex { pos: (p_mid + side).to_array(), color: base_col, uv1: u_mr, uv2: u_mr, uv3: u_mr, uv4: u_mr, uv_td: u_mr });
        scratch.push(AvfxVertex { pos: (p_mid - side).to_array(), color: base_col, uv1: u_ml, uv2: u_ml, uv3: u_ml, uv4: u_ml, uv_td: u_ml });
        scratch.push(AvfxVertex { pos: p_tip.to_array(), color: tip_col, uv1: u_head, uv2: u_head, uv3: u_head, uv4: u_head, uv_td: u_head });
        scratch.push(AvfxVertex { pos: (p_mid + side).to_array(), color: base_col, uv1: u_mr, uv2: u_mr, uv3: u_mr, uv4: u_mr, uv_td: u_mr });
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_disc_geometry(
    p: &ActiveParticleInstance,
    pt: &AvfxParticle,
    pt_rbdt: RotDirBase,
    pt_scl: Vec3,
    pt_quat: Quat,
    em_world_mat: Mat4,
    world_mat: Mat4,
    base_col: [f32; 4],
    cam_right: Vec3,
    cam_up: Vec3,
    uv_age: f32,
    uv_set1: Option<&AvfxUvSet>,
    uv_set2: Option<&AvfxUvSet>,
    uv_set3: Option<&AvfxUvSet>,
    uv_set4: Option<&AvfxUvSet>,
    uv_set_td: Option<&AvfxUvSet>,
    tex1_path: &Option<String>,
    scratch: &mut Vec<AvfxVertex>,
) {
    let transform_uv = |raw_uv: [f32; 2], uv_set: Option<&AvfxUvSet>, frame: f32| {
        transform_uv_dual_clock_with_rand(
            raw_uv,
            uv_set,
            p.age_frames,
            frame,
            p.rand_uv_scl,
            p.rand_uv_scr,
        )
    };
    if let Some(ref disc) = pt.disc {
        let segs = disc.part_count_v.clamp(12, 32);
        let raw_ang = disc
            .angle
            .evaluate(p.age_frames, std::f32::consts::TAU)
            .abs();
        if raw_ang >= 0.02 {
            // Sweep `[0, raw_ang]` up to 1 full revolution; when `raw_ang > TAU`
            // (e.g. Gekko Ptcl[6] sweeping 0 -> 3*PI), advance tail to `(raw_ang - TAU)`.
            let start_ang = (raw_ang - std::f32::consts::TAU).max(0.0);
            let span_ang = (raw_ang - start_ang).clamp(0.02, std::f32::consts::TAU);
            let rb = disc.radius_begin.evaluate(p.age_frames, 0.3).abs();
            let re = disc.radius_end.evaluate(p.age_frames, rb).abs();
            let wb = disc.width_begin.evaluate(p.age_frames, 0.5).abs().max(0.02);
            let we = disc.width_end.evaluate(p.age_frames, wb).abs().max(0.02);
            let cei = disc.color_edge_inner.evaluate(p.age_frames);
            let ceo = disc.color_edge_outer.evaluate(p.age_frames);

            // For untextured Discs (`tex1_path.is_none()`), there is no texture alpha to multiply
            // later, so clamp `base_col[3]` to `[0, 1]` before radial `cei -> ceo` falloff so
            // `SclA > 1.0` (e.g. `25855 t0p P[08]` `SclA=1.8`) never creates a solid opaque core.
            let untextured = tex1_path.is_none();
            let eff_base_a = if untextured {
                base_col[3].clamp(0.0, 1.0)
            } else {
                base_col[3]
            };
            let radial_steps = disc.part_count_u.clamp(2, 6) as usize;
            let partial_arc = span_ang < std::f32::consts::TAU - 0.05;
            let arc_fade = |f: f32| -> f32 {
                if !partial_arc {
                    1.0
                } else {
                    let edge = f.min(1.0 - f);
                    (edge / 0.08).clamp(0.0, 1.0)
                }
            };

            // Honor particle-level camera billboard (`RBDT=5/6/7`, e.g. Enpi hit
            // `2kt_ws10t0t Ptcl[1/5]` and Jinpu hit `2kt_ws02t0t Ptcl[8]`) using unified
            // `ffxiv_billboard_basis` (`det == -1.0`) + full quaternion `pt_quat`.
            let is_cam_bb = matches!(pt_rbdt, RotDirBase::BillboardCamera);
            let bb_mat = if is_cam_bb {
                let wpos = world_mat.transform_point3(Vec3::ZERO);
                let sx = (em_world_mat.x_axis.truncate().length() * pt_scl.x).abs();
                let sy = (em_world_mat.y_axis.truncate().length() * pt_scl.y).abs();
                let sz = (em_world_mat.z_axis.truncate().length() * pt_scl.z).abs();
                ffxiv_billboard_basis(
                    RotDirBase::BillboardCamera,
                    wpos,
                    cam_right,
                    cam_up,
                    None,
                ) * Mat4::from_scale_rotation_translation(
                    Vec3::new(sx, sy, sz),
                    pt_quat,
                    Vec3::ZERO,
                )
            } else {
                world_mat
            };

            // Authentic FFXIV `PrVT=12` Disc geometry ALWAYS lives in the native
            // local XZ plane `(cos*r, 0, sin*r)` so artists' `Rot.X = ±90°` on
            // camera billboards cleanly tips the disc upright into the camera XY plane.
            let disc_mat = if is_cam_bb { bb_mat } else { world_mat };
            let disc_pt = |c: f32, s: f32, r: f32| -> Vec3 {
                disc_mat.transform_point3(Vec3::new(c * r, 0.0, s * r))
            };

            for i in 0..segs {
                let f0 = (i as f32) / (segs as f32);
                let f1 = ((i + 1) as f32) / (segs as f32);
                let a0 = start_ang + f0 * span_ang;
                let a1 = start_ang + f1 * span_ang;
                // Authentic FFXIV `PrVT=12` Disc radii:
                // - Annular rings (`W < R`, e.g. Gekko `RB=0.95, WB=0.50` / `RB=1.34, WB=0.10`,
                //   Jinpu `RB=1.0, WB=0.4`): centerline `R` ± half-width `W` (`[R - W, R + W]`).
                // - Solid-center orbs (`W >= R`, e.g. `RB=1.0, WB=1.0` in `cmrd_sbwep0h P[01]` &
                //   `mgc2rp023t0p P[05/08/10/12]`): `r_in = 0.0`, `r_out = R` (prevents 2x
                //   diameter / 4x area blow-up on solid orbs!).
                let raw_r0 = rb + (re - rb) * f0;
                let w0 = wb + (we - wb) * f0;
                let solid0 = w0 >= raw_r0 - 1e-3;
                let r_in0 = if solid0 { 0.0 } else { (raw_r0 - w0).max(0.0) };
                let r_out0 = if solid0 { raw_r0.max(0.01) } else { (raw_r0 + w0).max(r_in0 + 0.01) };
                let raw_r1 = rb + (re - rb) * f1;
                let w1 = wb + (we - wb) * f1;
                let solid1 = w1 >= raw_r1 - 1e-3;
                let r_in1 = if solid1 { 0.0 } else { (raw_r1 - w1).max(0.0) };
                let r_out1 = if solid1 { raw_r1.max(0.01) } else { (raw_r1 + w1).max(r_in1 + 0.01) };
                let soft_orb = untextured && solid0 && cei[3] > 0.5 && ceo[3] < 0.05;

                let (s0, c0) = a0.sin_cos();
                let (s1, c1) = a1.sin_cos();
                let k0 = arc_fade(f0);
                let k1 = arc_fade(f1);

                let ring_col = |t_rad: f32, k: f32| -> [f32; 4] {
                    let a_blend = if soft_orb {
                        // Smooth radial bell falloff `(1 - r)^2` across `PCnU` rings for untextured
                        // solid-center glow/shadow orbs (`25855 P[08]`, `cmrd_sbwep0h P[01]`).
                        1.0 - (1.0 - t_rad) * (1.0 - t_rad)
                    } else {
                        t_rad
                    };
                    let cr = cei[0] + (ceo[0] - cei[0]) * t_rad;
                    let cg = cei[1] + (ceo[1] - cei[1]) * t_rad;
                    let cb = cei[2] + (ceo[2] - cei[2]) * t_rad;
                    let ca = cei[3] + (ceo[3] - cei[3]) * a_blend;
                    [
                        base_col[0] * cr,
                        base_col[1] * cg,
                        base_col[2] * cb,
                        (eff_base_a * ca * k).clamp(0.0, 1.0),
                    ]
                };

                for u_idx in 0..radial_steps {
                    let t0 = (u_idx as f32) / (radial_steps as f32);
                    let t1 = ((u_idx + 1) as f32) / (radial_steps as f32);
                    let ra0 = r_in0 + (r_out0 - r_in0) * t0;
                    let rb0 = r_in0 + (r_out0 - r_in0) * t1;
                    let ra1 = r_in1 + (r_out1 - r_in1) * t0;
                    let rb1 = r_in1 + (r_out1 - r_in1) * t1;

                    let pa0 = disc_pt(c0, s0, ra0).to_array();
                    let pb0 = disc_pt(c0, s0, rb0).to_array();
                    let pa1 = disc_pt(c1, s1, ra1).to_array();
                    let pb1 = disc_pt(c1, s1, rb1).to_array();

                    let ca0 = ring_col(t0, k0);
                    let cb0 = ring_col(t1, k0);
                    let ca1 = ring_col(t0, k1);
                    let cb1 = ring_col(t1, k1);

                    let ru0 = t0 - 0.5;
                    let ru1 = t1 - 0.5;
                    let v0 = AvfxVertex {
                        pos: pa0,
                        color: ca0,
                        uv1: transform_uv([ru0, f0 - 0.5], uv_set1, uv_age),
                        uv2: transform_uv([ru0, f0 - 0.5], uv_set2, uv_age),
                        uv3: transform_uv([ru0, f0 - 0.5], uv_set3, uv_age),
                        uv4: transform_uv([ru0, f0 - 0.5], uv_set4, uv_age),
                        uv_td: transform_uv([ru0, f0 - 0.5], uv_set_td, uv_age),
                    };
                    let v1 = AvfxVertex {
                        pos: pb0,
                        color: cb0,
                        uv1: transform_uv([ru1, f0 - 0.5], uv_set1, uv_age),
                        uv2: transform_uv([ru1, f0 - 0.5], uv_set2, uv_age),
                        uv3: transform_uv([ru1, f0 - 0.5], uv_set3, uv_age),
                        uv4: transform_uv([ru1, f0 - 0.5], uv_set4, uv_age),
                        uv_td: transform_uv([ru1, f0 - 0.5], uv_set_td, uv_age),
                    };
                    let v2 = AvfxVertex {
                        pos: pb1,
                        color: cb1,
                        uv1: transform_uv([ru1, f1 - 0.5], uv_set1, uv_age),
                        uv2: transform_uv([ru1, f1 - 0.5], uv_set2, uv_age),
                        uv3: transform_uv([ru1, f1 - 0.5], uv_set3, uv_age),
                        uv4: transform_uv([ru1, f1 - 0.5], uv_set4, uv_age),
                        uv_td: transform_uv([ru1, f1 - 0.5], uv_set_td, uv_age),
                    };
                    let v3 = AvfxVertex {
                        pos: pa1,
                        color: ca1,
                        uv1: transform_uv([ru0, f1 - 0.5], uv_set1, uv_age),
                        uv2: transform_uv([ru0, f1 - 0.5], uv_set2, uv_age),
                        uv3: transform_uv([ru0, f1 - 0.5], uv_set3, uv_age),
                        uv4: transform_uv([ru0, f1 - 0.5], uv_set4, uv_age),
                        uv_td: transform_uv([ru0, f1 - 0.5], uv_set_td, uv_age),
                    };
                    scratch.push(v0);
                    scratch.push(v1);
                    scratch.push(v2);
                    scratch.push(v0);
                    scratch.push(v2);
                    scratch.push(v3);
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_decal_draw(
    eff: &ActiveAvfxEffect,
    p: &ActiveParticleInstance,
    pt: &AvfxParticle,
    world_mat: Mat4,
    base_col: [f32; 4],
    uv_age: f32,
    uv_set1: Option<&AvfxUvSet>,
    uv_set2: Option<&AvfxUvSet>,
    uv_set3: Option<&AvfxUvSet>,
    uv_set4: Option<&AvfxUvSet>,
    uv_set_td: Option<&AvfxUvSet>,
    tex1_path: Option<String>,
    active_tex2: Option<String>,
    active_tex3: Option<String>,
    active_tex4: Option<String>,
    active_td: Option<String>,
    effective_blend: AvfxBlendMode,
    uv1_mode: UvAddressMode,
    uv2_mode: UvAddressMode,
    uv3_mode: UvAddressMode,
    uv4_mode: UvAddressMode,
    td_mode: UvAddressMode,
    tc2_ch_mode: u8,
    tc3_ch_mode: u8,
    tc4_ch_mode: u8,
    td_power: f32,
    td_affect_mask: u8,
    live_player_pos: Vec3,
    live_fwd: Vec3,
    decals: &mut Vec<AvfxDecalDraw>,
) {
    // `PrVT=10` Decal & `PrVT=11` DecalRing: true 3D Deferred Screen-Space Box Decals!
    // Reconstructs terrain surface from Reverse-Z `gDepthTex` so Shoha ground fissures,
    // Midare frost rings (`TC1..TC4 + TD`), and Kaeshi moon ripples drape seamlessly
    // across uneven Elden Ring slopes/rocks without projecting onto characters.
    if tex1_path.is_some() {
        let is_ring = pt.variety == ParticleVariety::DecalRing;
        let (ss, ring_width, ring_fan) = if is_ring {
            let ring = pt.decal_ring.as_ref();
            let ss = ring.map(|r| r.scaling_scale.abs().max(0.05)).unwrap_or(1.0);
            // FFXIV `DecalRing` `Data.WID` is authored in local-box half-width space (`[0.0..0.5]`,
            // where `WID = 0.5` is a full solid disc `r_in = 0.0`). `decal_ps.hlsl` normalizes
            // `r = length(localPos.xz) * 2.0` into `[0..1]`, so scale `WID` by `2.0`.
            let wid = (ring
                .map(|r| r.width.evaluate(p.age_frames, 0.25))
                .unwrap_or(0.25)
                * 2.0)
                .clamp(0.05, 1.0);
            let fan = ring.map(|r| r.ring_fan.clamp(0.05, 1.0)).unwrap_or(1.0);
            (ss, wid, fan)
        } else {
            let ss = pt.decal.map(|d| d.scaling_scale.abs().max(0.05)).unwrap_or(1.0);
            (ss, 1.0, 1.0)
        };

        let center_w = world_mat.transform_point3(Vec3::ZERO);
        let ground_y = if eff.is_target_effect || eff.world_locked_field {
            eff.launch_origin.y
        } else {
            live_player_pos.y
        };
        let center = Vec3::new(center_w.x, ground_y, center_w.z);

        let raw_x = world_mat.transform_vector3(Vec3::X);
        let raw_y = world_mat.transform_vector3(Vec3::Y);
        let raw_z = world_mat.transform_vector3(Vec3::Z);
        // Persistent fields may span the full ground-preview diameter (20 m radius).
        // Preserve the authored footprint and leave transient decal budgets unchanged.
        let max_span = if eff.world_locked_field { 40.0 } else { 16.0 };
        let sx = (raw_x.length() * ss).clamp(0.25, max_span);
        // Ground-hugging skill decal slab thickness (`±0.50..±0.75m` terrain drape):
        // conforms cleanly over Limgrave slopes/stairs without reaching enemy chests/heads
        // AND cuts screen-space decal pixel overdraw for GPU p95 < 1.00ms!
        let sy = (raw_y.length() * 0.55).clamp(1.0, 1.5);
        let sz = (raw_z.length() * ss).clamp(0.25, max_span);

        let mut az = Vec3::new(raw_z.x, 0.0, raw_z.z).normalize_or_zero();
        if az.length_squared() < 1e-4 {
            az = if eff.world_locked_field {
                eff.launch_forward
            } else {
                live_fwd
            };
        }
        let ax = az.cross(Vec3::Y).normalize();
        let box_world = Mat4::from_cols(
            (ax * sx).extend(0.0),
            (Vec3::Y * sy).extend(0.0),
            (az * sz).extend(0.0),
            center.extend(1.0),
        );
        let inv_box_world = box_world.inverse();

        decals.push(AvfxDecalDraw {
            sort_order: blend_sort_order(effective_blend),
            blend_mode: effective_blend,
            box_world,
            inv_box_world,
            color: base_col,
            is_ring,
            is_telegraph: false,
            telegraph_shape_code: 0.0,
            telegraph_params: [0.0; 4],
            telegraph_colors: [[0.0; 4]; 3],
            telegraph_time_secs: 0.0,
            enemy_exclusion: None,
            is_target_ring: false,
            is_caster_light: false,
            ring_width,
            ring_fan,
            tex1_path,
            tex2_path: active_tex2,
            tex3_path: active_tex3,
            tex4_path: active_tex4,
            td_path: active_td,
            color_to_alpha_1: pt.tc1.color_to_alpha,
            color_to_alpha_2: pt.tc2.color_to_alpha,
            color_to_alpha_3: pt.tc3.color_to_alpha,
            color_to_alpha_4: pt.tc4.color_to_alpha,
            uv1_mode,
            uv2_mode,
            uv3_mode,
            uv4_mode,
            td_mode,
            tc2_ch_mode,
            tc3_ch_mode,
            tc4_ch_mode,
            td_power,
            td_affect_mask,
            uv1_xform: eval_decal_uv_xform_dual_clock(uv_set1, p.age_frames, uv_age),
            uv2_xform: eval_decal_uv_xform_dual_clock(uv_set2, p.age_frames, uv_age),
            uv3_xform: eval_decal_uv_xform_dual_clock(uv_set3, p.age_frames, uv_age),
            uv4_xform: eval_decal_uv_xform_dual_clock(uv_set4, p.age_frames, uv_age),
            uv_td_xform: eval_decal_uv_xform_dual_clock(uv_set_td, p.age_frames, uv_age),
        });
    }
}

fn push_billboard_quad(
    out: &mut Vec<AvfxVertex>,
    center: Vec3,
    rx: Vec3,
    ry: Vec3,
    color: [f32; 4],
    uv0: [f32; 2],
    uv1: [f32; 2],
) {
    let p0 = (center - rx - ry).to_array();
    let p1 = (center + rx - ry).to_array();
    let p2 = (center + rx + ry).to_array();
    let p3 = (center - rx + ry).to_array();
    let t0 = [uv0[0], uv1[1]];
    let t1 = [uv1[0], uv1[1]];
    let t2 = [uv1[0], uv0[1]];
    let t3 = [uv0[0], uv0[1]];
    out.push(AvfxVertex { pos: p0, color, uv1: t0, uv2: t0, uv3: t0, uv4: t0, uv_td: t0 });
    out.push(AvfxVertex { pos: p1, color, uv1: t1, uv2: t1, uv3: t1, uv4: t1, uv_td: t1 });
    out.push(AvfxVertex { pos: p2, color, uv1: t2, uv2: t2, uv3: t2, uv4: t2, uv_td: t2 });
    out.push(AvfxVertex { pos: p0, color, uv1: t0, uv2: t0, uv3: t0, uv4: t0, uv_td: t0 });
    out.push(AvfxVertex { pos: p2, color, uv1: t2, uv2: t2, uv3: t2, uv4: t2, uv_td: t2 });
    out.push(AvfxVertex { pos: p3, color, uv1: t3, uv2: t3, uv3: t3, uv4: t3, uv_td: t3 });
}
