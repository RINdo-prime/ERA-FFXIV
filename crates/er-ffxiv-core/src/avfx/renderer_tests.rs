use super::*;
use crate::game_state::{build_view_proj_and_ray_basis, CameraSnapshot};
use glam::Quat;

#[test]
fn round6_hlsl_shaders_compile_cleanly_offline_via_fxc() {
    unsafe {
        for tier in [
            GeomShaderTier::Untex,
            GeomShaderTier::Fast1Plain,
            GeomShaderTier::Fast1,
            GeomShaderTier::Fast1Td,
            GeomShaderTier::Fast2,
            GeomShaderTier::Fast2TdTc1PlainMul,
            GeomShaderTier::Fast2TdTc1Mask,
            GeomShaderTier::Fast2TdTc1Only,
            GeomShaderTier::Fast2TdTc2PlainMul,
            GeomShaderTier::Fast2TdTc2Only,
            GeomShaderTier::Fast2TdPlainMul,
            GeomShaderTier::Fast2Td,
            GeomShaderTier::Uber,
        ] {
            compile_hlsl(build_geom_vs_src(tier), s!("vs_5_0")).expect("GEOM_VS");
        }
        compile_hlsl(DECAL_VS_SRC, s!("vs_5_0")).expect("DECAL_VS_SRC");
        for mode in [
            AvfxBlendMode::AlphaBlend,
            AvfxBlendMode::Additive,
            AvfxBlendMode::Screen,
            AvfxBlendMode::Multiply,
            AvfxBlendMode::Subtract,
        ] {
            let b_untex = compile_hlsl(&build_geom_ps_untex(mode), s!("ps_5_0")).expect("geom untex PS");
            let b_fast1_plain =
                compile_hlsl(&build_geom_ps_fast1_plain(mode), s!("ps_5_0")).expect("geom fast1_plain PS");
            let b_fast1 = compile_hlsl(&build_geom_ps_fast1(mode), s!("ps_5_0")).expect("geom fast1 PS");
            let b_fast1_td = compile_hlsl(&build_geom_ps_fast1_td(mode), s!("ps_5_0")).expect("geom fast1_td PS");
            let b_fast2 = compile_hlsl(&build_geom_ps_fast2(mode), s!("ps_5_0")).expect("geom fast2 PS");
            let b_fast2_td_tc1_plain =
                compile_hlsl(&build_geom_ps_fast2_td_tc1_variant(mode, 1), s!("ps_5_0"))
                    .expect("geom fast2_td_tc1_plain PS");
            let b_fast2_td_tc1_mask =
                compile_hlsl(&build_geom_ps_fast2_td_tc1_variant(mode, 2), s!("ps_5_0"))
                    .expect("geom fast2_td_tc1_mask PS");
            let b_fast2_td_tc1 = compile_hlsl(&build_geom_ps_fast2_td_tc1(mode), s!("ps_5_0"))
                .expect("geom fast2_td_tc1 PS");
            let b_fast2_td_tc2_plain =
                compile_hlsl(&build_geom_ps_fast2_td_tc2_variant(mode, true), s!("ps_5_0"))
                    .expect("geom fast2_td_tc2_plain PS");
            let b_fast2_td_tc2 = compile_hlsl(&build_geom_ps_fast2_td_tc2(mode), s!("ps_5_0"))
                .expect("geom fast2_td_tc2 PS");
            let b_fast2_td_plain =
                compile_hlsl(&build_geom_ps_fast2_td_variant(mode, true), s!("ps_5_0"))
                    .expect("geom fast2_td_plain PS");
            let b_fast2_td = compile_hlsl(&build_geom_ps_fast2_td(mode), s!("ps_5_0")).expect("geom fast2_td PS");
            let b_uber = compile_hlsl(&build_geom_ps_uber(mode), s!("ps_5_0")).expect("geom uber PS");
            assert!(
                b_untex.GetBufferSize() < b_fast1_plain.GetBufferSize()
                    && b_fast1_plain.GetBufferSize() < b_fast1.GetBufferSize()
                    && b_fast1.GetBufferSize() < b_fast1_td.GetBufferSize()
                    && b_fast1_td.GetBufferSize() < b_uber.GetBufferSize()
                    && b_fast1.GetBufferSize() < b_fast2.GetBufferSize()
                    && b_fast2.GetBufferSize() < b_fast2_td.GetBufferSize()
                    && b_fast2_td_tc1_plain.GetBufferSize() < b_fast2_td_tc1.GetBufferSize()
                    && b_fast2_td_tc1_mask.GetBufferSize() < b_fast2_td_tc1.GetBufferSize()
                    && b_fast2_td_tc1.GetBufferSize() < b_uber.GetBufferSize()
                    && b_fast2_td_tc2_plain.GetBufferSize() < b_fast2_td_tc2.GetBufferSize()
                    && b_fast2_td_tc2.GetBufferSize() < b_uber.GetBufferSize()
                    && b_fast2_td_plain.GetBufferSize() < b_fast2_td.GetBufferSize()
                    && b_fast2_td.GetBufferSize() < b_uber.GetBufferSize(),
                "{mode:?} shader tiers must strictly shrink bytecode: untex={} fast1_plain={} fast1={} fast1_td={} fast2={} fast2_td_tc1_plain={} fast2_td_tc1_mask={} fast2_td_tc1={} fast2_td_tc2_plain={} fast2_td_tc2={} fast2_td_plain={} fast2_td={} uber={}",
                b_untex.GetBufferSize(),
                b_fast1_plain.GetBufferSize(),
                b_fast1.GetBufferSize(),
                b_fast1_td.GetBufferSize(),
                b_fast2.GetBufferSize(),
                b_fast2_td_tc1_plain.GetBufferSize(),
                b_fast2_td_tc1_mask.GetBufferSize(),
                b_fast2_td_tc1.GetBufferSize(),
                b_fast2_td_tc2_plain.GetBufferSize(),
                b_fast2_td_tc2.GetBufferSize(),
                b_fast2_td_plain.GetBufferSize(),
                b_fast2_td.GetBufferSize(),
                b_uber.GetBufferSize()
            );
            let d_fast1 = compile_hlsl(&build_decal_ps(mode, true), s!("ps_5_0")).expect("decal fast1 PS");
            let d_uber = compile_hlsl(&build_decal_ps(mode, false), s!("ps_5_0")).expect("decal uber PS");
            assert!(
                d_fast1.GetBufferSize() < d_uber.GetBufferSize(),
                "{mode:?} decal fast1 ({}) must be smaller than decal uber ({})",
                d_fast1.GetBufferSize(),
                d_uber.GetBufferSize()
            );
        }
    }
}

#[test]
fn round6_camera_relative_ray_decal_reconstruction_is_exact_in_open_world() {
    // Large Elden Ring open-world coordinates where f32 inv_view_proj suffers cancellation.
    let cam_pos = Vec3::new(-500.0, 95.5, -482.0);
    let target = Vec3::new(-504.2, 92.0, -474.5);
    let fwd = (target - cam_pos).normalize();
    let right = Vec3::Y.cross(fwd).normalize();
    let up = fwd.cross(right).normalize();
    let cam = CameraSnapshot {
        right,
        up,
        forward: fwd,
        pos: cam_pos,
        fov: 0.7853982,
        aspect: 16.0 / 9.0,
        near: 0.1,
        far: 25_000.0,
        camera_mask: 0,
        det: 1.0,
        player_fwd_dot: 6.0,
    };
    let box_world = Mat4::from_scale_rotation_translation(
        Vec3::new(6.0, 4.0, 8.0),
        Quat::from_rotation_y(0.65),
        target,
    );
    let inv_box_rel = compute_inv_box_rel_f64(box_world, cam_pos).expect("inv_box_rel");

    for infinite_far in [false, true] {
        let (vp, rb) = build_view_proj_and_ray_basis(&cam, false, infinite_far);
        for local_expected in [
            Vec3::ZERO,
            Vec3::new(0.35, -0.25, 0.4),
            Vec3::new(-0.42, 0.15, -0.3),
        ] {
            let world_pt = box_world.transform_point3(local_expected);
            let clip = vp * world_pt.extend(1.0);
            assert!(clip.w > 0.1, "test point must be in front of camera");
            let ndc_x = clip.x / clip.w;
            let ndc_y = clip.y / clip.w;
            let scene_depth = clip.z / clip.w;

            // Mirror exact DECAL_VS_SRC + PS_DECAL arithmetic:
            let ray = rb.view_fwd + rb.right_tan_x * ndc_x + rb.up_tan_y * ndc_y;
            let view_z = rb.depth_params[0] / (scene_depth + rb.depth_params[2]).max(1e-7);
            let pos_rel = ray * view_z;
            let world_err = (pos_rel - (world_pt - cam_pos)).length();
            assert!(
                world_err < 1e-4,
                "infinite_far={infinite_far} ray posRel error {world_err}m exceeds 0.1mm"
            );
            let local_got = inv_box_rel.transform_point3(pos_rel);
            let local_err = (local_got - local_expected).length();
            assert!(
                local_err < 1e-4,
                "infinite_far={infinite_far} localPos error {local_err} exceeds 1e-4 (got {local_got:?}, exp {local_expected:?})"
            );
        }
    }
}

#[test]
fn round7_decal_3d_box_backface_winding_and_character_exclusion() {
    // Exact 36 vertices from DECAL_VS_SRC (12 inward-facing triangles on [-0.5, +0.5]^3).
    const CUBE_VERTS: [[f32; 3]; 36] = [
        // +Z face (inward normal -Z)
        [-0.5, -0.5,  0.5], [-0.5,  0.5,  0.5], [ 0.5,  0.5,  0.5],
        [-0.5, -0.5,  0.5], [ 0.5,  0.5,  0.5], [ 0.5, -0.5,  0.5],
        // -Z face (inward normal +Z)
        [-0.5, -0.5, -0.5], [ 0.5, -0.5, -0.5], [ 0.5,  0.5, -0.5],
        [-0.5, -0.5, -0.5], [ 0.5,  0.5, -0.5], [-0.5,  0.5, -0.5],
        // +X face (inward normal -X)
        [ 0.5, -0.5, -0.5], [ 0.5, -0.5,  0.5], [ 0.5,  0.5,  0.5],
        [ 0.5, -0.5, -0.5], [ 0.5,  0.5,  0.5], [ 0.5,  0.5, -0.5],
        // -X face (inward normal +X)
        [-0.5, -0.5, -0.5], [-0.5,  0.5, -0.5], [-0.5,  0.5,  0.5],
        [-0.5, -0.5, -0.5], [-0.5,  0.5,  0.5], [-0.5, -0.5,  0.5],
        // +Y face (inward normal -Y)
        [-0.5,  0.5, -0.5], [ 0.5,  0.5, -0.5], [ 0.5,  0.5,  0.5],
        [-0.5,  0.5, -0.5], [ 0.5,  0.5,  0.5], [-0.5,  0.5,  0.5],
        // -Y face (inward normal +Y)
        [-0.5, -0.5, -0.5], [-0.5, -0.5,  0.5], [ 0.5, -0.5,  0.5],
        [-0.5, -0.5, -0.5], [ 0.5, -0.5,  0.5], [ 0.5, -0.5, -0.5],
    ];

    // 1. Test both sim.rs negative-det box (ax = az.cross(Y)) AND positive-det box,
    //    under both normal and flip_x cameras, both OUTSIDE and INSIDE the decal box.
    let cam_outside = CameraSnapshot {
        right: Vec3::X,
        up: Vec3::Y,
        forward: Vec3::Z,
        pos: Vec3::new(0.0, 2.5, 0.0),
        fov: 0.85,
        aspect: 16.0 / 9.0,
        near: 0.05,
        far: 10_000.0,
        camera_mask: 0,
        det: 1.0,
        player_fwd_dot: 5.0,
    };
    let cam_inside = CameraSnapshot {
        pos: Vec3::new(0.0, 0.2, 5.0),
        ..cam_outside
    };
    let az = Vec3::Z;
    let ax_neg = az.cross(Vec3::Y); // det = -1 (exact sim.rs Decal box!)
    let box_neg = Mat4::from_cols(
        (ax_neg * 6.0).extend(0.0),
        (Vec3::Y * 2.0).extend(0.0),
        (az * 6.0).extend(0.0),
        Vec4::new(0.0, 0.0, 5.0, 1.0),
    );
    let box_pos = Mat4::from_scale_rotation_translation(
        Vec3::new(6.0, 2.0, 6.0),
        Quat::IDENTITY,
        Vec3::new(0.0, 0.0, 5.0),
    );
    assert!(box_neg.determinant() < 0.0);
    assert!(box_pos.determinant() > 0.0);

    for (label, box_w) in [("sim_neg_det", box_neg), ("pos_det", box_pos)] {
        for flip_x in [false, true] {
            let (vp, rb) = build_view_proj_and_ray_basis(&cam_outside, flip_x, false);
            let mvp = build_decal_box_mvp(box_w, vp, &rb);
            // Face 0 (+Z far wall, tris 0..2) must PASS CULL_MODE_BACK (screen-CW => ndc_cross < 0).
            // Face 1 (-Z near wall, tris 2..4) must be CULLED (screen-CCW => ndc_cross > 0).
            let ndc_cross = |tri_idx: usize| -> f32 {
                let p = |k: usize| {
                    let c = mvp * Vec3::from_array(CUBE_VERTS[tri_idx * 3 + k]).extend(1.0);
                    assert!(c.w > 0.1);
                    Vec3::new(c.x / c.w, c.y / c.w, c.z / c.w)
                };
                let (a, b, c) = (p(0), p(1), p(2));
                let e1 = b - a;
                let e2 = c - a;
                e1.x * e2.y - e1.y * e2.x
            };
            assert!(
                ndc_cross(0) < -1e-4 && ndc_cross(1) < -1e-4,
                "{label} flip_x={flip_x}: +Z back face must be screen-CW (<0) to pass CULL_MODE_BACK"
            );
            assert!(
                ndc_cross(2) > 1e-4 && ndc_cross(3) > 1e-4,
                "{label} flip_x={flip_x}: -Z front face must be screen-CCW (>0) so CULL_MODE_BACK culls it"
            );
            // Camera above box (+2.5m vs box top +1.0m): -Y bottom face (tris 10..12) is a back face -> passes!
            assert!(
                ndc_cross(10) < -1e-4 && ndc_cross(11) < -1e-4,
                "{label} flip_x={flip_x}: -Y bottom back face must pass CULL_MODE_BACK"
            );
            // +Y top face (tris 8..10) faces the camera -> culled!
            assert!(
                ndc_cross(8) > 1e-4 && ndc_cross(9) > 1e-4,
                "{label} flip_x={flip_x}: +Y top front face must be culled"
            );

            // Camera INSIDE the box: +Z wall ahead MUST still pass CULL_MODE_BACK!
            let (vp_in, rb_in) = build_view_proj_and_ray_basis(&cam_inside, flip_x, false);
            let mvp_in = build_decal_box_mvp(box_w, vp_in, &rb_in);
            let p_in = |k: usize| {
                let c = mvp_in * Vec3::from_array(CUBE_VERTS[k]).extend(1.0);
                assert!(c.w > 0.1);
                Vec3::new(c.x / c.w, c.y / c.w, c.z / c.w)
            };
            let (a, b, c) = (p_in(0), p_in(1), p_in(2));
            let cross_in = (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x);
            assert!(
                cross_in < -1e-4,
                "{label} flip_x={flip_x}: camera-inside +Z wall must pass CULL_MODE_BACK (got {cross_in})"
            );
        }
    }

    // 2. Character & target body capsule exclusion math.
    let p_root = Vec4::new(0.0, 0.0, 5.0, 1.0);
    // Simulate Kaeshi Setsugekka forward lunge: torso shifted +0.45m in X, +0.95m in Y
    let p_torso = Vec4::new(0.45, 0.95, 5.0, 0.0);
    let target = Vec4::new(0.0, 0.0, 8.5, 0.80);

    // Ground right beneath player's boots (+0.02m) -> MUST NOT be excluded!
    assert!(!is_pixel_excluded_by_character_capsules(
        Vec3::new(0.0, 0.02, 5.0),
        p_root,
        p_torso,
        target
    ));
    // Player legs (+0.45m) & helmet (+1.85m) -> EXCLUDED!
    assert!(is_pixel_excluded_by_character_capsules(
        Vec3::new(0.15, 0.45, 5.10),
        p_root,
        p_torso,
        target
    ));
    assert!(is_pixel_excluded_by_character_capsules(
        Vec3::new(0.05, 1.85, 5.05),
        p_root,
        p_torso,
        target
    ));
    // Lunging samurai cape/outstretched arm (+1.10m, 0.70m from lunged torso) -> EXCLUDED!
    assert!(is_pixel_excluded_by_character_capsules(
        Vec3::new(1.10, 1.10, 5.15),
        p_root,
        p_torso,
        target
    ));
    // Terrain 1.5m away from player -> MUST NOT be excluded!
    assert!(!is_pixel_excluded_by_character_capsules(
        Vec3::new(1.5, 0.05, 5.0),
        p_root,
        p_torso,
        target
    ));
    // Locked enemy torso -> EXCLUDED; ground under enemy feet -> NOT excluded!
    assert!(is_pixel_excluded_by_character_capsules(
        Vec3::new(0.2, 1.1, 8.6),
        p_root,
        p_torso,
        target
    ));
    assert!(!is_pixel_excluded_by_character_capsules(
        Vec3::new(0.0, 0.03, 8.5),
        p_root,
        p_torso,
        target
    ));
}

#[test]
fn authentic_target_ring_decals_align_rear_gap_front_arrow_and_positional_highlights() {
    let assets = TargetRingAssets {
        ring_glow_tex: "vfx/common/texture/uitgl01_o.atex".to_string(),
        ring_shadow_tex: "vfx/common/texture/uitgl02_o.atex".to_string(),
        front_arrow_glow_tex: "vfx/common/texture/uitgl05_o.atex".to_string(),
        front_arrow_shadow_tex: "vfx/common/texture/uitgl06_o.atex".to_string(),
        flank_arrow_glow_tex: "vfx/common/texture/uitgl10_o.atex".to_string(),
        flank_arrow_shadow_tex: "vfx/common/texture/uitgl11_o.atex".to_string(),
        ring_width: 0.25,
    };
    let center = Vec3::new(10.0, 2.0, -5.0);
    let fwd = Vec3::new(0.0, 0.0, -1.0); // ER standard forward (-Z)
    let base_ring = TargetRingDraw {
        center,
        forward: fwd,
        radius: 1.5,
        positional: TargetPositional::Front,
        show_positional_sectors: true,
        is_hard_locked: true,
        is_boss: false,
        in_combat: true,
        is_friendly: false,
        time_secs: 0.5,
    };

    // 0. Out-of-combat target renders authentic FFXIV luminous yellow-gold (G > 1.0)
    let mut decals_ooc = Vec::new();
    let ooc_ring = TargetRingDraw {
        in_combat: false,
        ..base_ring
    };
    AvfxDecalDraw::append_authentic_target_ring(&mut decals_ooc, &assets, &ooc_ring);
    assert_eq!(decals_ooc.len(), 8);
    assert!(
        decals_ooc[4].color[0] > 1.2 && decals_ooc[4].color[1] > 1.1 && decals_ooc[4].color[2] < 0.45,
        "out-of-combat target ring must be yellow-gold, got {:?}",
        decals_ooc[4].color
    );

    // 1. In-combat Front positional: 4 shadow + 4 glow = 8 crimson decals (rear gap remains strictly open!)
    let mut decals = Vec::new();
    AvfxDecalDraw::append_authentic_target_ring(&mut decals, &assets, &base_ring);
    assert_eq!(decals.len(), 8);
    for d in &decals {
        assert!(d.is_target_ring, "authentic target ring decals must enable grass-immune mode");
        assert!(d.box_world.determinant() > 0.0, "decal box det must be positive");
        assert!(d.inv_box_world.is_finite());
    }
    // Verify ring_box maps enemy Rear (-fwd) -> local +X (ang_f = 0, open rear gap) and Front (+fwd) -> local -X (ang_f = 0.5)
    let ring_glow = &decals[4];
    assert!(ring_glow.is_ring);
    let rear_local = ring_glow.inv_box_world.transform_point3(center - fwd * 1.5);
    assert!(rear_local.x > 0.3 && rear_local.z.abs() < 1e-4, "rear must map to +X (gap): {rear_local:?}");
    let front_local = ring_glow.inv_box_world.transform_point3(center + fwd * 1.5);
    assert!(front_local.x < -0.3 && front_local.z.abs() < 1e-4, "front must map to -X (V=0.5): {front_local:?}");

    // Verify front arrow -z_axis points along +fwd
    let front_arrow = &decals[5];
    let arrow_fwd = (-front_arrow.box_world.z_axis.truncate()).normalize();
    assert!((arrow_fwd - fwd).length() < 1e-4);

    // 2. FlankLeft positional highlights ONLY left flank chevron in warm gold-amber
    let mut decals_flank = Vec::new();
    let flank_ring = TargetRingDraw {
        positional: TargetPositional::FlankLeft,
        ..base_ring
    };
    AvfxDecalDraw::append_authentic_target_ring(&mut decals_flank, &assets, &flank_ring);
    assert_eq!(decals_flank.len(), 8);
    assert!(decals_flank[6].color[1] > 0.75, "left flank chevron must highlight warm gold");
    assert!(decals_flank[7].color[1] < 0.40, "right flank chevron must stay crimson");

    // 3. Rear positional adds the 9th emerald-cyan guide arc strictly inside the 90° rear gap
    let mut decals_rear = Vec::new();
    let rear_ring = TargetRingDraw {
        positional: TargetPositional::Rear,
        ..base_ring
    };
    AvfxDecalDraw::append_authentic_target_ring(&mut decals_rear, &assets, &rear_ring);
    assert_eq!(decals_rear.len(), 9);
    let rear_arc = &decals_rear[8];
    assert!(rear_arc.is_ring);
    assert!(rear_arc.ring_fan < 0.25 && rear_arc.ring_fan > 0.20);
    // Verify Rear center point (-fwd) lies strictly inside [0, ring_fan]
    let rear_pt_local = rear_arc.inv_box_world.transform_point3(center - fwd * 1.5);
    let mut ang = rear_pt_local.z.atan2(rear_pt_local.x);
    if ang < 0.0 {
        ang += std::f32::consts::TAU;
    }
    let ang_f = ang / std::f32::consts::TAU;
    assert!(
        ang_f > 0.05 && ang_f < rear_arc.ring_fan - 0.05,
        "rear center ang_f={ang_f} must sit centered inside rear guide arc [0, {}]",
        rear_arc.ring_fan
    );

    // 4. Friendly party ally ring: cyan-green closed 360° ring + front arrow ONLY (4 decals, zero flank/rear gaps)
    let mut decals_ally = Vec::new();
    let ally_ring = TargetRingDraw {
        is_friendly: true,
        show_positional_sectors: true,
        positional: TargetPositional::Rear,
        in_combat: true,
        ..base_ring
    };
    AvfxDecalDraw::append_authentic_target_ring(&mut decals_ally, &assets, &ally_ring);
    assert_eq!(decals_ally.len(), 4, "friendly ring must emit only ring+front shadow/glow (no flanks/rear arc)");
    assert_eq!(decals_ally[0].color, [0.01, 0.10, 0.08, 0.86]);
    assert_eq!(decals_ally[2].color, [0.28, 1.38, 1.12, 1.0]);
    assert!(decals_ally[2].is_ring && (decals_ally[2].ring_fan - 1.0).abs() < 1e-5);
    assert!(
        (decals_ally[2].uv1_xform.scale[1] - 0.20).abs() < 1e-5,
        "friendly ring must map 360° onto solid mid-band without 90° rear gap"
    );
}

#[test]
fn w06b_oriented_capsule_and_slope_height_band_exclude_mount_and_preserve_slopes() {
    // Tree Sentinel mounted warhorse at `(0, 0, 10)` facing `-Z` (ER forward):
    // total length ~3.4m (`half_length = 1.55m`), lateral radius `1.12m`, height `3.9m`.
    let tgt = Vec4::new(0.0, 0.0, 10.0, 1.12);
    let axis = Vec4::new(0.0, 0.0, -1.0, 1.55);
    let bounds = Vec4::new(3.9, 0.0, 0.62, 0.0);

    // 1. Horse head (+1.60m forward along -Z, y=1.65m) -> MUST BE EXCLUDED!
    assert!(is_pixel_excluded_by_mount_and_height_band(
        Vec3::new(0.15, 1.65, 10.0 - 1.60),
        tgt,
        axis,
        bounds,
        true
    ));
    // 2. Horse rump (-1.60m rear along +Z, y=1.35m) -> MUST BE EXCLUDED!
    assert!(is_pixel_excluded_by_mount_and_height_band(
        Vec3::new(-0.20, 1.35, 10.0 + 1.60),
        tgt,
        axis,
        bounds,
        true
    ));
    // 3. Rider torso / helmet (y=2.85m) -> MUST BE EXCLUDED!
    assert!(is_pixel_excluded_by_mount_and_height_band(
        Vec3::new(0.0, 2.85, 10.0),
        tgt,
        axis,
        bounds,
        true
    ));
    // 4. Flat ground directly beneath warhorse hooves (y=0.04m) -> MUST NOT BE EXCLUDED!
    assert!(!is_pixel_excluded_by_mount_and_height_band(
        Vec3::new(0.0, 0.04, 10.0),
        tgt,
        axis,
        bounds,
        true
    ));
    assert!(!is_pixel_excluded_by_mount_and_height_band(
        Vec3::new(0.0, 0.12, 10.0 - 1.50),
        tgt,
        axis,
        bounds,
        true
    ));
    // 5. 25-degree uphill & downhill Limgrave slope 5.0m away (`dy = ±2.33m`) -> MUST NOT BE EXCLUDED!
    assert!(!is_pixel_excluded_by_mount_and_height_band(
        Vec3::new(5.0, 2.33, 10.0),
        tgt,
        axis,
        bounds,
        true
    ));
    assert!(!is_pixel_excluded_by_mount_and_height_band(
        Vec3::new(-5.0, -2.33, 10.0),
        tgt,
        axis,
        bounds,
        true
    ));
    // 6. High horizontal wall/ledge 1.2m away at y=1.9m -> EXCLUDED by slope height band!
    assert!(is_pixel_excluded_by_mount_and_height_band(
        Vec3::new(1.2, 1.9, 10.0),
        tgt,
        axis,
        bounds,
        true
    ));
}

#[test]
fn w06b_authentic_omen_multishape_decal_boxes_bind_expected_textures_and_transforms() {
    let omen = OmenAssets {
        radial_mask_tex: "vfx/omen/texture/msk_grd1bf.atex".to_string(),
        wave_mask_tex: "vfx/omen/texture/msk_grd0f.atex".to_string(),
        rect_border_tex: "vfx/omen/texture/squa_s001bf.atex".to_string(),
        rect_body_tex: "vfx/omen/texture/squa_s001df.atex".to_string(),
        body_color: [1.2, 0.514, 0.134, 0.635],
        rim_color: [1.2, 1.107, 0.522, 0.502],
        wave_color: [1.2, 0.574, 0.330, 0.600],
        rect_body_color: [2.1, 0.071, 0.070, 0.455],
        rect_rim_color: [2.16, 1.969, 1.048, 0.549],
    };
    let base = EnemyTelegraphRing {
        center: Vec3::new(0.0, 1.0, 0.0),
        forward: Vec3::NEG_Z,
        radius: 4.5,
        shape: TelegraphShape::Circle { radius: 4.5 },
        danger: crate::combat::boss_telegraph_table::TelegraphDangerTier::Normal,
        exclusion: EnemyExclusionVolume::default(),
        progress: 0.6,
        is_active_hit: false,
        fade_alpha: 1.0,
    };

    let d_circle = AvfxDecalDraw::authentic_enemy_telegraph(&base, Some(&omen), 1.0);
    assert_eq!(d_circle.telegraph_shape_code, 2.0);
    assert_eq!(d_circle.tex1_path.as_deref(), Some("vfx/omen/texture/msk_grd1bf.atex"));
    assert_eq!(d_circle.tex2_path.as_deref(), Some("vfx/omen/texture/msk_grd0f.atex"));

    let d_donut = AvfxDecalDraw::authentic_enemy_telegraph(
        &EnemyTelegraphRing {
            shape: TelegraphShape::Donut {
                inner_radius: 1.8,
                outer_radius: 5.0,
            },
            ..base
        },
        Some(&omen),
        1.0,
    );
    assert_eq!(d_donut.telegraph_shape_code, 3.0);
    assert!((d_donut.telegraph_params[0] - 0.36).abs() < 1e-4);

    let d_fan = AvfxDecalDraw::authentic_enemy_telegraph(
        &EnemyTelegraphRing {
            shape: TelegraphShape::ConeFan {
                inner_radius: 1.2,
                radius: 4.8,
                half_angle_rad: 60.0f32.to_radians(),
            },
            ..base
        },
        Some(&omen),
        1.0,
    );
    assert_eq!(d_fan.telegraph_shape_code, 4.0);
    assert!((d_fan.telegraph_params[0] - 0.25).abs() < 1e-4);
    // Verify point directly ahead along -Z maps to local +Z (`atan2(0, +z) == 0`)
    let ahead_local = d_fan.inv_box_world.transform_point3(base.center + Vec3::NEG_Z * 3.0);
    assert!(ahead_local.z > 0.25 && ahead_local.x.abs() < 1e-4);

    let d_rect = AvfxDecalDraw::authentic_enemy_telegraph(
        &EnemyTelegraphRing {
            shape: TelegraphShape::LineRect {
                half_width: 2.0,
                length: 10.0,
            },
            ..base
        },
        Some(&omen),
        1.0,
    );
    assert_eq!(d_rect.telegraph_shape_code, 5.0);
    assert!((d_rect.telegraph_params[0] - 2.5).abs() < 1e-4);
    assert_eq!(d_rect.tex1_path.as_deref(), Some("vfx/omen/texture/squa_s001df.atex"));
    assert_eq!(d_rect.tex2_path.as_deref(), Some("vfx/omen/texture/squa_s001bf.atex"));
    assert_eq!(d_rect.tex3_path.as_deref(), Some("vfx/omen/texture/msk_grd0f.atex"));

    // W06d Gate c: Eccentric Circle & asymmetric rotated hollow ConeFan keep exclusion pinned to real enemy root
    let real_root = Vec3::new(12.0, 2.0, -8.0);
    let real_fwd = Vec3::NEG_Z;
    let eccentric_center = real_root + Vec3::new(-1.1, 0.0, -2.4);
    let asym_fwd = crate::combat::telegraph_probe::rotate_forward_toward_right(
        real_fwd,
        40.0f32.to_radians(),
    );
    let excl = EnemyExclusionVolume {
        root_pos: real_root,
        forward: real_fwd,
        radius: 1.25,
        half_length: 1.65,
        fwd_shift: 0.0,
        height_max: 3.9,
    };
    let d_ecc = AvfxDecalDraw::authentic_enemy_telegraph(
        &EnemyTelegraphRing {
            center: eccentric_center,
            forward: asym_fwd,
            radius: 4.5,
            shape: TelegraphShape::ConeFan {
                inner_radius: 1.35,
                radius: 4.5,
                half_angle_rad: 50.0f32.to_radians(),
            },
            exclusion: excl,
            ..base
        },
        Some(&omen),
        2.0,
    );
    assert_eq!(d_ecc.telegraph_shape_code, 4.0);
    assert!((d_ecc.telegraph_params[0] - 0.30).abs() < 1e-4);
    let ex_out = d_ecc.enemy_exclusion.expect("exclusion preserved");
    assert!((ex_out.root_pos - real_root).length() < 1e-5);
    assert!((ex_out.forward - real_fwd).length() < 1e-5);
    // Point along asymmetric rotated `asym_fwd` maps to local +Z (`atan2(0, +z) == 0`)
    let asym_local = d_ecc.inv_box_world.transform_point3(eccentric_center + asym_fwd * 2.5);
    assert!(asym_local.z > 0.25 && asym_local.x.abs() < 1e-4);
    // Point along ER left-handed `+right = Y x asym_fwd` maps to local +X (and det > 0)
    let asym_right = Vec3::Y.cross(asym_fwd).normalize();
    let right_local = d_ecc.inv_box_world.transform_point3(eccentric_center + asym_right * 2.25);
    assert!(
        right_local.x > 0.20 && right_local.z.abs() < 1e-4,
        "ER left-handed +right must map to local +X, got {right_local:?}"
    );
    assert!(
        d_ecc.box_world.determinant() > 0.0,
        "authentic_enemy_telegraph box_world must have positive det in ER LH world"
    );
}

#[test]
fn subtract_pso_uses_rev_subtract_and_b_c2a_converges_rgb_linearly() {
    let sub_blend = blend_desc_for_mode(AvfxBlendMode::Subtract);
    assert_eq!(sub_blend.BlendOp, D3D12_BLEND_OP_REV_SUBTRACT);
    assert_eq!(sub_blend.SrcBlend, D3D12_BLEND_SRC_ALPHA);
    assert_eq!(sub_blend.DestBlend, D3D12_BLEND_ONE);

    let fast1_ps = build_geom_ps_fast1(AvfxBlendMode::AlphaBlend);
    assert!(
        fast1_ps.contains("t1.a = saturate(max(t1.r, max(t1.g, t1.b)))")
            && !fast1_ps.contains("t1.rgb / m1"),
        "Fast1 bC2A must derive alpha from max channel without unpremultiplying dark RGB fringes to white"
    );
    assert!(
        fast1_ps.contains("!(all(col == col))") && fast1_ps.contains("clamp(col.rgb, 0.0f, 60000.0f)"),
        "Fast1 output must guard NaN/Inf and clamp RGB below R16F overflow limit"
    );
    let uber_ps = build_geom_ps_uber(AvfxBlendMode::AlphaBlend);
    assert!(
        uber_ps.contains("t1.a = saturate(max(t1.r, max(t1.g, t1.b)))")
            && !uber_ps.contains("t1.rgb / m1")
            && !uber_ps.contains("t2.rgb / m2"),
        "Uber eval_avfx_layers bC2A must derive alpha without unpremultiplying dark RGB to white"
    );
}
