//! Read-only offline/diagnostic per-particle numerical probe for `AvfxPlayer`.
//!
//! Invokes the exact production geometry emitters (`sim_mesh`, `sim_polyline`) into
//! per-particle scratch buffers without mutating simulation state, computing world
//! bounding boxes, effective alpha/RGB, PolyLine visible ribbon width after `TBUT`/`Uv0`
//! and real `tex1` alpha sampling, and Model/Spline sword forward alignment metrics.

use super::*;

/// Per-active-particle numerical snapshot for a single simulated frame.
#[derive(Debug, Clone)]
pub struct ParticleFrameProbe {
    pub effect_path: String,
    pub effect_is_target: bool,
    pub effect_frame: f32,
    pub emitter_idx: usize,
    pub binder_idx: i32,
    pub ptcl_idx: usize,
    pub variety: ParticleVariety,
    pub blend_mode: AvfxBlendMode,
    pub c2a_1: bool,
    pub tex1_path: Option<String>,
    pub tb_u: i32,
    pub tb_v: i32,
    pub vert_count: usize,
    pub decal_count: usize,
    pub sub_particle_count: usize,
    pub bbox_min: [f32; 3],
    pub bbox_max: [f32; 3],
    pub bbox_size: [f32; 3],
    pub center: [f32; 3],
    pub mean_alpha: f32,
    pub max_alpha: f32,
    pub max_rgb: f32,
    pub uv1_u_range: [f32; 2],
    pub uv1_v_range: [f32; 2],
    pub polyline_raw_width: f32,
    pub polyline_eff_visible_width: f32,
    pub polyline_span_len: f32,
    pub polyline_samples: usize,
    pub polyline_cam_sightline_dist: f32,
    pub polyline_min_cam_dist: f32,
    pub model_z_dir: Option<[f32; 3]>,
    pub model_mesh_dir: Option<[f32; 3]>,
    pub binder_variety: Option<BinderVariety>,
    pub binder_cof: Option<f32>,
}

fn address_coord(v: f32, mode: i32) -> f32 {
    match mode {
        // 0 = Repeat / Wrap
        0 => v.rem_euclid(1.0),
        // 1 = Clamp
        1 => v.clamp(0.0, 1.0),
        // 2 = Mirror
        2 => {
            let p = v.rem_euclid(2.0);
            if p <= 1.0 { p } else { 2.0 - p }
        }
        _ => v.clamp(0.0, 1.0),
    }
}

fn sample_tex1_alpha(
    tex: &DecodedAvfxTexture,
    uv: [f32; 2],
    tb_u: i32,
    tb_v: i32,
    c2a_1: bool,
) -> f32 {
    let Some((w, h, rgba)) = tex.mips.first() else {
        return 1.0;
    };
    if *w == 0 || *h == 0 || rgba.len() < (*w as usize) * (*h as usize) * 4 {
        return 1.0;
    }
    let u = address_coord(uv[0], tb_u);
    let v = address_coord(uv[1], tb_v);
    let x = ((u * (*w as f32 - 1.0)).round() as u32).min(*w - 1) as usize;
    let y = ((v * (*h as f32 - 1.0)).round() as u32).min(*h - 1) as usize;
    let idx = (y * (*w as usize) + x) * 4;
    let r = rgba[idx] as f32 / 255.0;
    let g = rgba[idx + 1] as f32 / 255.0;
    let b = rgba[idx + 2] as f32 / 255.0;
    let a = rgba[idx + 3] as f32 / 255.0;
    if c2a_1 {
        r.max(g).max(b).clamp(0.0, 1.0)
    } else {
        a
    }
}

fn sample_td_rg(
    tex: &DecodedAvfxTexture,
    uv: [f32; 2],
    tb_u: i32,
    tb_v: i32,
) -> [f32; 2] {
    let Some((w, h, rgba)) = tex.mips.first() else {
        return [0.5, 0.5];
    };
    if *w == 0 || *h == 0 || rgba.len() < (*w as usize) * (*h as usize) * 4 {
        return [0.5, 0.5];
    }
    let u = address_coord(uv[0], tb_u);
    let v = address_coord(uv[1], tb_v);
    let x = ((u * (*w as f32 - 1.0)).round() as u32).min(*w - 1) as usize;
    let y = ((v * (*h as f32 - 1.0)).round() as u32).min(*h - 1) as usize;
    let idx = (y * (*w as usize) + x) * 4;
    [rgba[idx] as f32 / 255.0, rgba[idx + 1] as f32 / 255.0]
}

/// Measure mean geometric width & texture/UV-clamped visible width of an emitted PolyLine ribbon,
/// applying native `TD` UV distortion `(td.rg - 0.5) * DPow` identically to GPU HLSL.
#[allow(clippy::too_many_arguments)]
fn measure_polyline_widths(
    verts: &[AvfxVertex],
    use_edge: bool,
    tex: Option<&DecodedAvfxTexture>,
    tb_u: i32,
    tb_v: i32,
    c2a_1: bool,
    td_tex: Option<&DecodedAvfxTexture>,
    td_tb_u: i32,
    td_tb_v: i32,
    td_power: f32,
    td_affect_tc1: bool,
    td_uv1_scale_inv: [f32; 2],
) -> (f32, f32) {
    if verts.len() < 6 {
        return (0.0, 0.0);
    }
    // Each segment emits either 6 verts (2-col quad: l0, r0, r1, l0, r1, l1)
    // or 18 verts (4-col bEdg=1: 3 strips of 6 verts: [outer_l..inner_l], [inner_l..inner_r], [inner_r..outer_r]).
    let seg_stride = if use_edge && verts.len() % 18 == 0 { 18 } else { 6 };
    let seg_count = verts.len() / seg_stride;
    if seg_count == 0 {
        return (0.0, 0.0);
    }
    let mut sum_raw = 0.0f32;
    let mut sum_vis = 0.0f32;
    let mut valid_segs = 0usize;
    const SAMPLES: usize = 24;
    for s in 0..seg_count {
        let base = s * seg_stride;
        let (v_left, v_right) = if seg_stride == 18 {
            // Outer-left is verts[base + 0], outer-right is verts[base + 12 + 1]
            (&verts[base], &verts[base + 13])
        } else {
            (&verts[base], &verts[base + 1])
        };
        let p_l = Vec3::from(v_left.pos);
        let p_r = Vec3::from(v_right.pos);
        let raw_w = (p_r - p_l).length();
        if !raw_w.is_finite() || raw_w <= 1e-5 {
            continue;
        }
        valid_segs += 1;
        sum_raw += raw_w;

        // Sample across the cross-section from outer-left (t=0) to outer-right (t=1).
        let mut vis_count = 0usize;
        for k in 0..SAMPLES {
            let frac = (k as f32 + 0.5) / (SAMPLES as f32);
            let (mut uv, uv_td, vert_a) = if seg_stride == 18 {
                let (va, vb, local_t) = if frac < 0.25 {
                    (&verts[base], &verts[base + 1], frac / 0.25)
                } else if frac < 0.75 {
                    (&verts[base + 6], &verts[base + 7], (frac - 0.25) / 0.5)
                } else {
                    (&verts[base + 12], &verts[base + 13], (frac - 0.75) / 0.25)
                };
                (
                    [
                        va.uv1[0] + (vb.uv1[0] - va.uv1[0]) * local_t,
                        va.uv1[1] + (vb.uv1[1] - va.uv1[1]) * local_t,
                    ],
                    [
                        va.uv_td[0] + (vb.uv_td[0] - va.uv_td[0]) * local_t,
                        va.uv_td[1] + (vb.uv_td[1] - va.uv_td[1]) * local_t,
                    ],
                    va.color[3] + (vb.color[3] - va.color[3]) * local_t,
                )
            } else {
                (
                    [
                        v_left.uv1[0] + (v_right.uv1[0] - v_left.uv1[0]) * frac,
                        v_left.uv1[1] + (v_right.uv1[1] - v_left.uv1[1]) * frac,
                    ],
                    [
                        v_left.uv_td[0] + (v_right.uv_td[0] - v_left.uv_td[0]) * frac,
                        v_left.uv_td[1] + (v_right.uv_td[1] - v_left.uv_td[1]) * frac,
                    ],
                    v_left.color[3] + (v_right.color[3] - v_left.color[3]) * frac,
                )
            };
            if td_affect_tc1 && td_power.abs() > 1e-4 {
                if let Some(td_t) = td_tex {
                    let rg = sample_td_rg(td_t, uv_td, td_tb_u, td_tb_v);
                    uv[0] += (rg[0] - 0.5) * td_power * td_uv1_scale_inv[0];
                    uv[1] += (rg[1] - 0.5) * td_power * td_uv1_scale_inv[1];
                }
            }
            let tex_a = match tex {
                Some(t) => sample_tex1_alpha(t, uv, tb_u, tb_v, c2a_1),
                None => 1.0,
            };
            let eff_a = (vert_a * tex_a).clamp(0.0, 1.0);
            if eff_a >= 0.05 {
                vis_count += 1;
            }
        }
        sum_vis += raw_w * (vis_count as f32 / SAMPLES as f32);
    }
    if valid_segs == 0 {
        (0.0, 0.0)
    } else {
        (sum_raw / valid_segs as f32, sum_vis / valid_segs as f32)
    }
}

fn dist_point_to_ray(p: Vec3, ray_origin: Vec3, ray_dir_unit: Vec3) -> (f32, f32) {
    let rel = p - ray_origin;
    let proj = rel.dot(ray_dir_unit);
    let perp = (rel - ray_dir_unit * proj).length();
    (perp, rel.length())
}

impl AvfxPlayer {
    /// Inspect every currently active particle with production-identical geometry emission,
    /// returning per-particle world bboxes, alpha/RGB stats, PolyLine widths, and Model/Spline
    /// sword forward vectors. Purely read-only; never mutates player state.
    #[allow(clippy::too_many_arguments)]
    pub fn probe_frame_particles(
        &self,
        asset_store: &AvfxAssetStore,
        view_proj: Mat4,
        cam_right: Vec3,
        cam_up: Vec3,
        cam_pos: Vec3,
        cam_look_dir: Vec3,
        live_player_pos: Vec3,
        live_player_fwd: Vec3,
    ) -> Vec<ParticleFrameProbe> {
        let mut out = Vec::new();
        if self.effects.is_empty() {
            return out;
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
        let gscale = self.global_scale.clamp(0.2, 3.0);
        let fallback_to_cam = {
            let v = cam_up.cross(cam_right).normalize_or_zero();
            if v.length_squared() > 1e-4 { v } else { Vec3::NEG_Z }
        };
        let cam_world_pos = Some(cam_pos);
        let ray_dir = cam_look_dir.normalize_or_zero();
        let ray_dir = if ray_dir.length_squared() > 1e-4 { ray_dir } else { Vec3::NEG_Z };

        let mut scratch: Vec<AvfxVertex> = Vec::with_capacity(512);
        let mut decals: Vec<AvfxDecalDraw> = Vec::new();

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
                let binder_ref = Self::effect_binder(eff, em.binder_idx);
                let binder_variety = binder_ref.map(|b| b.variety);
                let local_bf = (eff.timeline.frame_30fps - em.binder_start_frame).max(0.0);
                let binder_cof = binder_ref.map(|b| {
                    b.carry_over_factor.evaluate(local_bf, 0.0)
                });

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
                        if base_scl[0] >= 0.0 { raw_scl[0].max(0.05) } else { raw_scl[0] },
                        if base_scl[1] >= 0.0 { raw_scl[1].max(0.05) } else { raw_scl[1] },
                        if base_scl[2] >= 0.0 { raw_scl[2].max(0.05) } else { raw_scl[2] },
                    );
                    let pt_mat = avfx_local_ccot_mat(pt_pos, pt_quat, pt_scl, pt.coord_compute_order);
                    let vemt_mat =
                        Mat4::from_rotation_translation(p.emit_rot, p.emit_offset + p.emit_vel_disp);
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
                    let active_tex2 = if tc2_ch_mode == TEX_CHANNEL_NOOP { None } else { tex2_path };
                    let active_tex3 = if tc3_ch_mode == TEX_CHANNEL_NOOP { None } else { tex3_path };
                    let active_tex4 = if tc4_ch_mode == TEX_CHANNEL_NOOP { None } else { tex4_path };
                    let active_td = if td_affect_mask == 0 { None } else { td_path };
                    let is_a8 = tex1_path
                        .as_deref()
                        .and_then(|s| asset_store.get_texture(s))
                        .is_some_and(|d| d.format_code == 0x1131);
                    let bc1_tc1_shell_c2a = effective_blend == AvfxBlendMode::AlphaBlend
                        && !pt.depth_write
                        && !pt.tc2.enabled
                        && tex1_path
                            .as_deref()
                            .and_then(|s| asset_store.get_texture(s))
                            .is_some_and(|d| d.opaque_bc1_has_dark_bg);
                    let c2a_1 = (pt.tc1.color_to_alpha || bc1_tc1_shell_c2a) && !is_a8;

                    let pt_rbdt = RotDirBase::from_raw(pt.rot_dir_base);
                    scratch.clear();
                    decals.clear();

                    match pt.variety {
                        ParticleVariety::Model | ParticleVariety::LightModel => {
                            super::mesh::emit_model_geometry(
                                eff, p, pt, em_rbdt, pt_rbdt, pt_scl, pt_quat, em_world_mat,
                                world_mat, base_col, cam_right, cam_up, cam_world_pos,
                                fallback_to_cam, uv_age, uv_set1, uv_set2, uv_set3, uv_set4,
                                uv_set_td, &tex1_path, effective_blend, &mut scratch,
                            );
                        }
                        ParticleVariety::Powder => {
                            super::mesh::emit_powder_geometry(
                                p, pt, es, binder_scale, eff.revision_scale.abs() * gscale, pt_scl, pt_quat, em_world_mat,
                                world_mat, base_col, cam_right, cam_up, uv_age, uv_set1, uv_set2,
                                uv_set3, uv_set4, uv_set_td, &tex1_path, &mut scratch,
                            );
                        }
                        ParticleVariety::Windmill => {
                            super::mesh::emit_windmill_geometry(
                                eff, p, pt, es, binder_scale, gscale, pt_rbdt, pt_scl, pt_quat,
                                em_world_mat, world_mat, base_col, cam_right, cam_up, uv_age,
                                uv_set1, uv_set2, uv_set3, uv_set4, uv_set_td, &tex1_path,
                                &mut scratch,
                            );
                        }
                        ParticleVariety::Polygon => {
                            super::mesh::emit_polygon_geometry(
                                eff, p, es, binder_scale, gscale, pt_rbdt, pt_scl, pt_quat,
                                em_world_mat, world_mat, base_col, cam_right, cam_up, uv_age,
                                uv_set1, uv_set2, uv_set3, uv_set4, uv_set_td, &tex1_path,
                                &mut scratch,
                            );
                        }
                        ParticleVariety::Line => {
                            super::mesh::emit_line_geometry(
                                p, pt, gscale, em_world_mat, world_mat, base_col, cam_right,
                                cam_up, &tex1_path, &mut scratch,
                            );
                        }
                        ParticleVariety::Disc => {
                            super::mesh::emit_disc_geometry(
                                p, pt, pt_rbdt, pt_scl, pt_quat, em_world_mat, world_mat,
                                base_col, cam_right, cam_up, uv_age, uv_set1, uv_set2, uv_set3,
                                uv_set4, uv_set_td, &tex1_path, &mut scratch,
                            );
                        }
                        ParticleVariety::Polyline => {
                            super::polyline::emit_polyline_geometry(
                                p, pt, es, binder_scale, base_col, cam_right, cam_up, uv_age, uv_set1,
                                uv_set2, uv_set3, uv_set4, uv_set_td, &tex1_path, &mut scratch,
                            );
                        }
                        ParticleVariety::Decal | ParticleVariety::DecalRing => {
                            super::mesh::emit_decal_draw(
                                eff, p, pt, world_mat, base_col, uv_age, uv_set1, uv_set2,
                                uv_set3, uv_set4, uv_set_td, tex1_path.clone(), active_tex2,
                                active_tex3, active_tex4, active_td.clone(), effective_blend,
                                uv1_mode, uv2_mode, uv3_mode, uv4_mode, td_mode, tc2_ch_mode,
                                tc3_ch_mode, tc4_ch_mode, td_power, td_affect_mask,
                                live_player_pos, live_fwd, &mut decals,
                            );
                        }
                        // ModelSkin needs the actor's animated surface. Do not
                        // substitute a billboard or an unrelated Modl.
                        ParticleVariety::ModelSkin | ParticleVariety::Unsupported(_) => {}
                    }

                    // Keep unused view_proj explicitly acknowledged (for symmetry with build_frame_submission).
                    let _ = view_proj;

                    if scratch.is_empty() && decals.is_empty() {
                        continue;
                    }

                    let (bbox_min, bbox_max, center, mean_alpha, max_alpha, max_rgb, uv1_u_range, uv1_v_range) =
                        if !scratch.is_empty() {
                            let mut bmin = Vec3::splat(f32::MAX);
                            let mut bmax = Vec3::splat(f32::MIN);
                            let mut sum_a = 0.0f32;
                            let mut max_a = 0.0f32;
                            let mut max_c = 0.0f32;
                            let mut u_min = f32::MAX;
                            let mut u_max = f32::MIN;
                            let mut v_min = f32::MAX;
                            let mut v_max = f32::MIN;
                            for v in &scratch {
                                let vp = Vec3::from(v.pos);
                                bmin = bmin.min(vp);
                                bmax = bmax.max(vp);
                                sum_a += v.color[3];
                                max_a = max_a.max(v.color[3]);
                                max_c = max_c.max(v.color[0].max(v.color[1]).max(v.color[2]));
                                u_min = u_min.min(v.uv1[0]);
                                u_max = u_max.max(v.uv1[0]);
                                v_min = v_min.min(v.uv1[1]);
                                v_max = v_max.max(v.uv1[1]);
                            }
                            (
                                bmin.to_array(),
                                bmax.to_array(),
                                ((bmin + bmax) * 0.5).to_array(),
                                sum_a / scratch.len() as f32,
                                max_a,
                                max_c,
                                [u_min, u_max],
                                [v_min, v_max],
                            )
                        } else {
                            let d = &decals[0];
                            let c = d.box_world.w_axis.truncate();
                            let half = Vec3::new(
                                d.box_world.x_axis.truncate().length() * 0.5,
                                d.box_world.y_axis.truncate().length() * 0.5,
                                d.box_world.z_axis.truncate().length() * 0.5,
                            );
                            (
                                (c - half).to_array(),
                                (c + half).to_array(),
                                c.to_array(),
                                d.color[3],
                                d.color[3],
                                d.color[0].max(d.color[1]).max(d.color[2]),
                                [0.0, 1.0],
                                [0.0, 1.0],
                            )
                        };
                    let bbox_size = [
                        bbox_max[0] - bbox_min[0],
                        bbox_max[1] - bbox_min[1],
                        bbox_max[2] - bbox_min[2],
                    ];

                    let (
                        polyline_raw_width,
                        polyline_eff_visible_width,
                        polyline_span_len,
                        polyline_samples,
                        polyline_cam_sightline_dist,
                        polyline_min_cam_dist,
                    ) = if pt.variety == ParticleVariety::Polyline {
                        let tex_ref = tex1_path
                            .as_deref()
                            .and_then(|s| asset_store.get_texture(s));
                        let td_ref = active_td
                            .as_deref()
                            .and_then(|s| asset_store.get_texture(s));
                        let use_edge = pt.polyline.as_ref().is_some_and(|pl| pl.use_edge);
                        let td_uv1_scale_inv = if active_td.is_some() {
                            let scl = uv_set1
                                .map(|s| {
                                    s.scale.evaluate_dual_clock_with_rand(
                                        p.age_frames,
                                        uv_age,
                                        [1.0, 1.0],
                                        p.rand_uv_scl,
                                    )
                                })
                                .unwrap_or([1.0, 1.0]);
                            [1.0 / scl[0].abs().max(1.0), 1.0 / scl[1].abs().max(1.0)]
                        } else {
                            [1.0, 1.0]
                        };
                        let (rw, vw) = measure_polyline_widths(
                            &scratch,
                            use_edge,
                            tex_ref.as_deref(),
                            pt.tc1.border_u,
                            pt.tc1.border_v,
                            c2a_1,
                            td_ref.as_deref(),
                            pt.td.border_u,
                            pt.td.border_v,
                            td_power,
                            (td_affect_mask & 1) != 0,
                            td_uv1_scale_inv,
                        );
                        let span = if p.trail_samples.len() >= 2 {
                            (p.trail_samples.last().unwrap().pos
                                - p.trail_samples.first().unwrap().pos)
                                .length()
                        } else {
                            0.0
                        };
                        let mut min_perp = f32::MAX;
                        let mut min_cam = f32::MAX;
                        for s in &p.trail_samples {
                            let (perp, cdist) = dist_point_to_ray(s.pos, cam_pos, ray_dir);
                            min_perp = min_perp.min(perp);
                            min_cam = min_cam.min(cdist);
                        }
                        if !min_perp.is_finite() {
                            min_perp = 0.0;
                            min_cam = 0.0;
                        }
                        (rw, vw, span, p.trail_samples.len(), min_perp, min_cam)
                    } else {
                        (0.0, 0.0, 0.0, 0, 0.0, 0.0)
                    };

                    let (model_z_dir, model_mesh_dir) =
                        if matches!(pt.variety, ParticleVariety::Model | ParticleVariety::LightModel) {
                            let z_axis = world_mat.z_axis.truncate().normalize_or_zero();
                            let z_opt = (z_axis.length_squared() > 1e-4).then(|| z_axis.to_array());
                            // Dominant mesh axis from embedded model's local vertex span
                            let m_opt = pt
                                .model_indices
                                .first()
                                .and_then(|&mi| eff.doc.models.get(mi as usize))
                                .and_then(|m| {
                                    if m.vertices.is_empty() {
                                        return None;
                                    }
                                    let mut lmin = Vec3::splat(f32::MAX);
                                    let mut lmax = Vec3::splat(f32::MIN);
                                    for v in &m.vertices {
                                        let p = Vec3::from(v.pos);
                                        lmin = lmin.min(p);
                                        lmax = lmax.max(p);
                                    }
                                    let ext = lmax - lmin;
                                    // Determine dominant elongated axis and pick the TAPERED (narrower)
                                    // end as the true tip direction (e.g. FFXIV sword models whose origin
                                    // `(0,0,0)` sits at the pointed blade tip while the wider hilt/crossguard
                                    // extends into `-Z` -> true tip points along `+Z`, not `-Z`!).
                                    let (axis_idx, pos_dir, neg_dir) = if ext.z >= ext.x && ext.z >= ext.y {
                                        (2usize, Vec3::Z, Vec3::NEG_Z)
                                    } else if ext.y >= ext.x {
                                        (1usize, Vec3::Y, Vec3::NEG_Y)
                                    } else {
                                        (0usize, Vec3::X, Vec3::NEG_X)
                                    };
                                    let lo = lmin[axis_idx];
                                    let hi = lmax[axis_idx];
                                    let span = (hi - lo).max(1e-4);
                                    let lo_cut = lo + span * 0.35;
                                    let hi_cut = hi - span * 0.35;
                                    let mut lo_rad = 0.0f32;
                                    let mut hi_rad = 0.0f32;
                                    for v in &m.vertices {
                                        let coord = v.pos[axis_idx];
                                        let r = match axis_idx {
                                            2 => v.pos[0].hypot(v.pos[1]),
                                            1 => v.pos[0].hypot(v.pos[2]),
                                            _ => v.pos[1].hypot(v.pos[2]),
                                        };
                                        if coord <= lo_cut {
                                            lo_rad = lo_rad.max(r);
                                        }
                                        if coord >= hi_cut {
                                            hi_rad = hi_rad.max(r);
                                        }
                                    }
                                    let local_axis = if hi_rad <= lo_rad * 1.05 {
                                        pos_dir
                                    } else {
                                        neg_dir
                                    };
                                    let wdir = world_mat.transform_vector3(local_axis).normalize_or_zero();
                                    (wdir.length_squared() > 1e-4).then(|| wdir.to_array())
                                });
                            (z_opt, m_opt)
                        } else {
                            (None, None)
                        };

                    out.push(ParticleFrameProbe {
                        effect_path: eff.effect_path.clone(),
                        effect_is_target: eff.is_target_effect,
                        effect_frame: eff.timeline.frame_30fps,
                        emitter_idx: em.emit_idx,
                        binder_idx: em.binder_idx,
                        ptcl_idx: p.ptcl_idx,
                        variety: pt.variety,
                        blend_mode: effective_blend,
                        c2a_1,
                        tex1_path,
                        tb_u: pt.tc1.border_u,
                        tb_v: pt.tc1.border_v,
                        vert_count: scratch.len(),
                        decal_count: decals.len(),
                        sub_particle_count: p.sub_particles.len(),
                        bbox_min,
                        bbox_max,
                        bbox_size,
                        center,
                        mean_alpha,
                        max_alpha,
                        max_rgb,
                        uv1_u_range,
                        uv1_v_range,
                        polyline_raw_width,
                        polyline_eff_visible_width,
                        polyline_span_len,
                        polyline_samples,
                        polyline_cam_sightline_dist,
                        polyline_min_cam_dist,
                        model_z_dir,
                        model_mesh_dir,
                        binder_variety,
                        binder_cof,
                    });
                }
            }
        }
        out
    }
}
