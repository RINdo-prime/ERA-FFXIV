//! AVFX `ParticleVariety::Polyline` (`PrVT=6`) ribbon strip geometry builder:
//! weapon-span blade trails, fold-back jitter filtering, Catmull-Rom smoothing,
//! parallel-transport side vectors, and `bEdg=1` 4-column edge feathering.
//!
//! Pure structural submodule of [`super`] (`sim.rs`); preserves identical geometry math.

use super::*;

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_polyline_geometry(
    p: &ActiveParticleInstance,
    pt: &AvfxParticle,
    es: Vec3,
    binder_scale: Vec3,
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
    // `PrVT=6` Polyline: true multi-segment ribbon strip built from chronological
    // `trail_samples` history (oldest -> newest) with optional Catmull-Rom smoothing.
    if let Some(ref poly) = pt.polyline {
        if p.trail_samples.len() >= 2 {
            // Build spine points with smooth Catmull-Rom subdivision.
            // Always smooth `bind_weapon` sword trails (3 subdivisions per 30fps segment)
            // so rapid katana swings never break into jagged polygonal chords!
            let use_weapon_span = poly.bind_weapon
                && p.trail_samples.iter().all(|s| s.weapon_span.is_some());
            // Filter micro fold-back jitter points on non-weapon trails (e.g. near-stationary
            // launch oscillation in `7507 P[15]`) before Catmull-Rom so 180 deg cusps never form.
            let filtered_samples: Vec<TrailSample> = if use_weapon_span {
                p.trail_samples.clone()
            } else {
                let mut out: Vec<TrailSample> = Vec::with_capacity(p.trail_samples.len());
                for &s in &p.trail_samples {
                    if out.len() >= 2 {
                        let prev = out[out.len() - 1].pos;
                        let prev2 = out[out.len() - 2].pos;
                        let d_cur = s.pos - prev;
                        let d_prev = prev - prev2;
                        let l_cur = d_cur.length();
                        let l_prev = d_prev.length();
                        if l_cur < 0.04
                            && l_prev > 1e-4
                            && l_cur > 1e-5
                            && (d_cur / l_cur).dot(d_prev / l_prev) < -0.5
                        {
                            continue;
                        }
                    }
                    out.push(s);
                }
                out
            };
            let n_raw = filtered_samples.len();
            // Curvature-adaptive Catmull-Rom smoothing capped to <= 64 spine points
            // (eliminates 1,944-vertex straight-line & long-trail bloat while keeping curves smooth).
            let mut max_turn_cos = 1.0f32;
            if n_raw >= 3 {
                for idx in 1..(n_raw - 1) {
                    let d0 = (filtered_samples[idx].pos
                        - filtered_samples[idx - 1].pos)
                        .normalize_or_zero();
                    let d1 = (filtered_samples[idx + 1].pos
                        - filtered_samples[idx].pos)
                        .normalize_or_zero();
                    if d0.length_squared() > 0.5 && d1.length_squared() > 0.5 {
                        max_turn_cos = max_turn_cos.min(d0.dot(d1));
                    }
                }
            }
            let is_curved = max_turn_cos < 0.9962;
            let raw_sub: usize = if n_raw >= 3 {
                if use_weapon_span {
                    3
                } else if is_curved && poly.use_spline {
                    if max_turn_cos < 0.90 { 4 } else { 3 }
                } else if is_curved {
                    2
                } else {
                    1
                }
            } else {
                1
            };
            let max_sub_for_budget = if is_curved && poly.use_spline {
                (96 / n_raw.max(1)).clamp(2, 4)
            } else {
                (64 / n_raw.max(1)).clamp(1, 4)
            };
            let sub_steps = raw_sub.min(max_sub_for_budget);
            let mut spine_pos: Vec<Vec3> = Vec::with_capacity(n_raw * sub_steps);
            let mut spine_hint: Vec<Vec3> = Vec::with_capacity(n_raw * sub_steps);
            let mut spine_hilt: Vec<Vec3> = Vec::with_capacity(n_raw * sub_steps);
            for i in 0..n_raw {
                spine_pos.push(filtered_samples[i].pos);
                spine_hint.push(filtered_samples[i].side_hint);
                if let Some((hilt, _)) = filtered_samples[i].weapon_span {
                    spine_hilt.push(hilt);
                }
                if sub_steps > 1 && i + 1 < n_raw {
                    let p0 = filtered_samples[i.saturating_sub(1)].pos;
                    let p1 = filtered_samples[i].pos;
                    let p2 = filtered_samples[i + 1].pos;
                    let p3 = filtered_samples[(i + 2).min(n_raw - 1)].pos;
                    for k in 1..sub_steps {
                        let u = (k as f32) / (sub_steps as f32);
                        let u2 = u * u;
                        let u3 = u2 * u;
                        let mid = 0.5
                            * (2.0 * p1
                                + (-p0 + p2) * u
                                + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * u2
                                + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * u3);
                        spine_pos.push(mid);
                        spine_hint.push(
                            filtered_samples[i]
                                .side_hint
                                .lerp(filtered_samples[i + 1].side_hint, u)
                                .normalize_or_zero(),
                        );
                        if use_weapon_span {
                            let h0 = filtered_samples[i.saturating_sub(1)].weapon_span.unwrap().0;
                            let h1 = filtered_samples[i].weapon_span.unwrap().0;
                            let h2 = filtered_samples[i + 1].weapon_span.unwrap().0;
                            let h3 = filtered_samples[(i + 2).min(n_raw - 1)].weapon_span.unwrap().0;
                            let hmid = 0.5
                                * (2.0 * h1
                                    + (-h0 + h2) * u
                                    + (2.0 * h0 - 5.0 * h1 + 4.0 * h2 - h3) * u2
                                    + (-h0 + 3.0 * h1 - 3.0 * h2 + h3) * u3);
                            spine_hilt.push(hmid);
                        }
                    }
                }
            }

            let m = spine_pos.len();
            if m >= 2 {
                let mut arc = vec![0.0f32; m];
                for i in 1..m {
                    arc[i] = arc[i - 1] + (spine_pos[i] - spine_pos[i - 1]).length();
                }
                let total_len = arc[m - 1];
                if total_len > 1e-3 {
                    // FFXIV `AvfxParticleDataPolyline.Wd` is the FULL ribbon width in meters
                    // (half_w = 0.5 * Wd * w_mul * scale), honoring emitter scale (`es`) when `ICbS=1`
                    // (e.g. `7507 E[4].Scl=0.2, ICbS=1` -> `P[15]` slim 0.10m wind wisp, `7506 P[0]` 0.75m tether).
                    let b_scl = binder_scale.x.abs().clamp(0.2, 3.0);
                    let e_scl = if use_weapon_span {
                        1.0
                    } else {
                        es.x.abs().min(es.y.abs()).clamp(0.05, 1.0)
                    };
                    let raw_wd = poly.width.evaluate(p.age_frames, 0.15).abs().clamp(0.02, 2.0);
                    let base_half_w = 0.5 * raw_wd * b_scl * e_scl;
                    let wb = poly.width_begin.evaluate(p.age_frames, 1.0).abs();
                    let wc = poly.width_center.evaluate(p.age_frames, 1.0).abs();
                    let we = poly.width_end.evaluate(p.age_frames, 0.25).abs();
                    let center_t = (poly.point_count_center as f32
                        / poly.point_count.max(2) as f32)
                        .clamp(0.1, 0.9);
                    let cb = poly.color_begin.evaluate(p.age_frames);
                    let ce = poly.color_end.evaluate(p.age_frames);
                    // Only interpolate `ColC` from `ColB..ColE` when `ColC` is completely empty
                    // (e.g. Tendo `36966`/`36968` blade trails). When `ColC` has authored RGB (or
                    // alpha) keys and omits `A`, FFXIV defaults `ColC.A = 1.0` so center-bright
                    // lightning bolts (`7505 P[07]`) preserve full core opacity!
                    let cc_eval = poly.color_center.evaluate(p.age_frames);
                    let has_cc_rgb = !poly.color_center.rgb.keys.is_empty();
                    let has_cc_a = !poly.color_center.alpha.keys.is_empty()
                        || !poly.color_center.scale_a.keys.is_empty();
                    let cc_authored = has_cc_rgb || has_cc_a;
                    let cc = [
                        if has_cc_rgb { cc_eval[0] } else { cb[0] + (ce[0] - cb[0]) * center_t },
                        if has_cc_rgb { cc_eval[1] } else { cb[1] + (ce[1] - cb[1]) * center_t },
                        if has_cc_rgb { cc_eval[2] } else { cb[2] + (ce[2] - cb[2]) * center_t },
                        if cc_authored { cc_eval[3] } else { cb[3] + (ce[3] - cb[3]) * center_t },
                    ];
                    let untextured_blade = use_weapon_span && tex1_path.is_none();
                    let cam_fwd = cam_right.cross(cam_up).normalize_or_zero();
                    let cam_fwd = if cam_fwd.length_squared() < 1e-4 {
                        Vec3::Z
                    } else {
                        cam_fwd
                    };

                    let use_edge_mesh = poly.use_edge && !use_weapon_span;
                    let (ceb, cec, cee) = if use_edge_mesh {
                        let eb = poly.color_edge_begin.evaluate(p.age_frames);
                        let ee = poly.color_edge_end.evaluate(p.age_frames);
                        let ec_eval = poly.color_edge_center.evaluate(p.age_frames);
                        let has_ec_rgb = !poly.color_edge_center.rgb.keys.is_empty();
                        let has_ec_a = !poly.color_edge_center.alpha.keys.is_empty()
                            || !poly.color_edge_center.scale_a.keys.is_empty();
                        let ec = [
                            if has_ec_rgb { ec_eval[0] } else { eb[0] + (ee[0] - eb[0]) * center_t },
                            if has_ec_rgb { ec_eval[1] } else { eb[1] + (ee[1] - eb[1]) * center_t },
                            if has_ec_rgb { ec_eval[2] } else { eb[2] + (ee[2] - eb[2]) * center_t },
                            if has_ec_a { ec_eval[3] } else { eb[3] + (ee[3] - eb[3]) * center_t },
                        ];
                        (eb, ec, ee)
                    } else {
                        ([1.0; 4], [1.0; 4], [1.0; 4])
                    };

                    let mut left_pts: Vec<Vec3> = Vec::with_capacity(m);
                    let mut mid_l_pts: Vec<Vec3> = Vec::with_capacity(if use_edge_mesh { m } else { 0 });
                    let mut mid_r_pts: Vec<Vec3> = Vec::with_capacity(if use_edge_mesh { m } else { 0 });
                    let mut right_pts: Vec<Vec3> = Vec::with_capacity(m);
                    let mut cols_left: Vec<[f32; 4]> = Vec::with_capacity(m);
                    let mut cols_right: Vec<[f32; 4]> = Vec::with_capacity(m);
                    let mut cols_edge: Vec<[f32; 4]> = Vec::with_capacity(if use_edge_mesh { m } else { 0 });
                    let mut u_coords: Vec<f32> = Vec::with_capacity(m);
                    let mut prev_side: Option<Vec3> = None;

                    for i in 0..m {
                        // t_head_to_tail: 0.0 at newest (head), 1.0 at oldest (tail)
                        let s_frac = (arc[i] / total_len).clamp(0.0, 1.0);
                        let t_ht = 1.0 - s_frac;
                        let (w_mul, c_seg, ce_seg) = if t_ht <= center_t {
                            let u = (t_ht / center_t).clamp(0.0, 1.0);
                            let w = wb + (wc - wb) * u;
                            let c = [
                                cb[0] + (cc[0] - cb[0]) * u,
                                cb[1] + (cc[1] - cb[1]) * u,
                                cb[2] + (cc[2] - cb[2]) * u,
                                cb[3] + (cc[3] - cb[3]) * u,
                            ];
                            let ce = [
                                ceb[0] + (cec[0] - ceb[0]) * u,
                                ceb[1] + (cec[1] - ceb[1]) * u,
                                ceb[2] + (cec[2] - ceb[2]) * u,
                                ceb[3] + (cec[3] - ceb[3]) * u,
                            ];
                            (w, c, ce)
                        } else {
                            let u = ((t_ht - center_t) / (1.0 - center_t)).clamp(0.0, 1.0);
                            let w = wc + (we - wc) * u;
                            let c = [
                                cc[0] + (ce[0] - cc[0]) * u,
                                cc[1] + (ce[1] - cc[1]) * u,
                                cc[2] + (ce[2] - cc[2]) * u,
                                cc[3] + (ce[3] - cc[3]) * u,
                            ];
                            let ce = [
                                cec[0] + (cee[0] - cec[0]) * u,
                                cec[1] + (cee[1] - cec[1]) * u,
                                cec[2] + (cee[2] - cec[2]) * u,
                                cec[3] + (cee[3] - cec[3]) * u,
                            ];
                            (w, c, ce)
                        };
                        // Only feather untextured blade trails; textured PolyLines honor
                        // authentic `ColB/ColC/ColE` alpha curves directly without artificial cutoff.
                        let tail_fade = if untextured_blade && t_ht > 0.78 {
                            let f = ((1.0 - t_ht) / 0.22).clamp(0.0, 1.0);
                            f * f
                        } else {
                            1.0
                        };
                        let head_fade = if untextured_blade && t_ht < 0.08 {
                            (t_ht / 0.08).clamp(0.15, 1.0)
                        } else {
                            1.0
                        };
                        let alpha_base = (base_col[3] * c_seg[3] * tail_fade * head_fade).clamp(0.0, 8.0);
                        let vc_r = [
                            base_col[0] * c_seg[0],
                            base_col[1] * c_seg[1],
                            base_col[2] * c_seg[2],
                            if untextured_blade { alpha_base * 0.75 } else { alpha_base },
                        ];
                        // Untextured blade trails (`36966`/`36968` `Ptcl[0]`) feather smoothly to
                        // 0 alpha toward the inner hilt edge instead of rendering as a solid band!
                        let vc_l = if untextured_blade {
                            [vc_r[0], vc_r[1], vc_r[2], 0.0]
                        } else {
                            vc_r
                        };
                        if use_weapon_span && i < spine_hilt.len() {
                            let tip_p = spine_pos[i];
                            let hilt_p = spine_hilt[i];
                            let blade_base = hilt_p.lerp(tip_p, 0.32);
                            let raw_w = raw_wd.min(0.55);
                            let span_frac = if untextured_blade {
                                ((0.20 + raw_w * 0.70) * w_mul * (1.0 - 0.35 * t_ht)).clamp(0.12, 0.60)
                            } else {
                                ((0.30 + raw_w * 0.95) * w_mul).clamp(0.18, 0.95)
                            };
                            left_pts.push(tip_p.lerp(blade_base, span_frac));
                            right_pts.push(tip_p);
                        } else {
                            let tang = if i == 0 {
                                (spine_pos[1] - spine_pos[0]).normalize_or_zero()
                            } else if i + 1 == m {
                                (spine_pos[m - 1] - spine_pos[m - 2]).normalize_or_zero()
                            } else {
                                (spine_pos[i + 1] - spine_pos[i - 1]).normalize_or_zero()
                            };
                            let mut side = if poly.not_billboard {
                                let h = spine_hint[i];
                                (h - tang * h.dot(tang)).normalize_or_zero()
                            } else {
                                tang.cross(cam_fwd).normalize_or_zero()
                            };
                            if side.length_squared() < 1e-4 {
                                side = prev_side.unwrap_or(cam_up);
                            }
                            // Parallel transport continuity: prevent 180-deg cross-section flips
                            // (`side . prev_side < 0`) that twist ribbons into jagged bow-tie shards!
                            if let Some(ps) = prev_side {
                                if side.dot(ps) < 0.0 {
                                    side = -side;
                                }
                            }
                            prev_side = Some(side);
                            let half_w = (base_half_w * w_mul).clamp(0.004, 1.2);
                            left_pts.push(spine_pos[i] - side * half_w);
                            right_pts.push(spine_pos[i] + side * half_w);
                            if use_edge_mesh {
                                mid_l_pts.push(spine_pos[i] - side * (half_w * 0.5));
                                mid_r_pts.push(spine_pos[i] + side * (half_w * 0.5));
                                cols_edge.push([
                                    base_col[0] * ce_seg[0],
                                    base_col[1] * ce_seg[1],
                                    base_col[2] * ce_seg[2],
                                    (base_col[3] * ce_seg[3] * tail_fade * head_fade).clamp(0.0, 8.0),
                                ]);
                            }
                        }
                        cols_left.push(vc_l);
                        cols_right.push(vc_r);
                        u_coords.push(t_ht);
                    }

                    // FFXIV native PolyLine UV coordinate system (verified across SAM + RDM):
                    // `raw_u (X) in [-0.5, +0.5]` = across ribbon width (left -> right),
                    // `raw_v (Y) in [-0.5, +0.5]` = along trail length (`u_coords[i] - 0.5`).
                    let make_poly_vtx = |pos: Vec3, col: [f32; 4], raw_u: f32, raw_v: f32| AvfxVertex {
                        pos: pos.to_array(),
                        color: col,
                        uv1: transform_uv([raw_u, raw_v], uv_set1, uv_age),
                        uv2: transform_uv([raw_u, raw_v], uv_set2, uv_age),
                        uv3: transform_uv([raw_u, raw_v], uv_set3, uv_age),
                        uv4: transform_uv([raw_u, raw_v], uv_set4, uv_age),
                        uv_td: transform_uv([raw_u, raw_v], uv_set_td, uv_age),
                    };

                    for i in 0..(m - 1) {
                        let v0 = u_coords[i] - 0.5;
                        let v1 = u_coords[i + 1] - 0.5;
                        if use_edge_mesh {
                            // 4-column bilateral zero-alpha feathered mesh (`bEdg=1`):
                            // left outer [-0.5, CoE] -> left inner [-0.25, Col] ->
                            // right inner [+0.25, Col] -> right outer [+0.5, CoE].
                            let r0 = [
                                make_poly_vtx(left_pts[i], cols_edge[i], -0.5, v0),
                                make_poly_vtx(mid_l_pts[i], cols_left[i], -0.25, v0),
                                make_poly_vtx(mid_r_pts[i], cols_right[i], 0.25, v0),
                                make_poly_vtx(right_pts[i], cols_edge[i], 0.5, v0),
                            ];
                            let r1 = [
                                make_poly_vtx(left_pts[i + 1], cols_edge[i + 1], -0.5, v1),
                                make_poly_vtx(mid_l_pts[i + 1], cols_left[i + 1], -0.25, v1),
                                make_poly_vtx(mid_r_pts[i + 1], cols_right[i + 1], 0.25, v1),
                                make_poly_vtx(right_pts[i + 1], cols_edge[i + 1], 0.5, v1),
                            ];
                            for strip in 0..3 {
                                scratch.push(r0[strip]);
                                scratch.push(r0[strip + 1]);
                                scratch.push(r1[strip + 1]);
                                scratch.push(r0[strip]);
                                scratch.push(r1[strip + 1]);
                                scratch.push(r1[strip]);
                            }
                        } else {
                            let l0 = make_poly_vtx(left_pts[i], cols_left[i], -0.5, v0);
                            let r0 = make_poly_vtx(right_pts[i], cols_right[i], 0.5, v0);
                            let l1 = make_poly_vtx(left_pts[i + 1], cols_left[i + 1], -0.5, v1);
                            let r1 = make_poly_vtx(right_pts[i + 1], cols_right[i + 1], 0.5, v1);
                            scratch.push(l0);
                            scratch.push(r0);
                            scratch.push(r1);
                            scratch.push(l0);
                            scratch.push(r1);
                            scratch.push(l1);
                        }
                    }
                }
            }
        }
    }
}
