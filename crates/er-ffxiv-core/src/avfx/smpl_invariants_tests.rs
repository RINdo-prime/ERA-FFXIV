//! Real CN FFXIV SqPack regression tests for Invariant #15 (`AvfxSimpleParticle`
//! `PvtX/PvtY + BlkN + SC + bSRL` multi-quadrant starburst stitching & zero cross-job regression).

use std::path::Path;

use glam::{Mat4, Vec3};

use crate::avfx::loader::AvfxAssetStore;
use crate::avfx::sim::AvfxPlayer;
use crate::ffxiv_assets::DEFAULT_FFXIV_ROOT;
use crate::skeleton::PlayerSkeletonSnapshot;

fn open_cn_store() -> Option<AvfxAssetStore> {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return None;
    }
    AvfxAssetStore::open(root).ok()
}

#[test]
fn invariant_15_smpl_pivot_block_num_scale_curve_and_link_lb2_prism_fix() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    const LB2_CACHE_ID: u32 = 799_207;
    let skill = store
        .load_direct_avfx(
            LB2_CACHE_ID,
            "vfx/limitbreak/lbk_healer_lv2/eff/lbk_healer_lv2cf.avfx",
            "Healer LB2",
        )
        .expect("load lbk_healer_lv2cf.avfx");
    let doc = &skill.avfx_triggers[0].doc;

    let p8_smpl = doc.particles[8].simple.as_ref().expect("P[8] must have Smpl");
    assert!(
        (p8_smpl.pivot[0] - (-1.0)).abs() < 1e-4 && (p8_smpl.pivot[1] - 1.0).abs() < 1e-4,
        "lb2cf P[8] pivot must be [-1.0, 1.0], got {:?}",
        p8_smpl.pivot
    );
    assert_eq!(p8_smpl.block_num, 4, "lb2cf P[8] BlkN must be 4");
    assert!(
        (p8_smpl.scale_curve - 1.4).abs() < 1e-4,
        "lb2cf P[8] SC must be 1.4, got {}",
        p8_smpl.scale_curve
    );
    assert!(p8_smpl.scale_rand_link, "lb2cf P[8] bSRL must be true");

    let p5_smpl = doc.particles[5].simple.as_ref().expect("P[5] must have Smpl");
    assert!(
        p5_smpl.pivot[0].abs() < 1e-4 && (p5_smpl.pivot[1] - (-1.0)).abs() < 1e-4,
        "lb2cf P[5] pivot must be [0.0, -1.0], got {:?}",
        p5_smpl.pivot
    );
    assert_eq!(p5_smpl.block_num, 1, "lb2cf P[5] BlkN must be 1");
    assert!((p5_smpl.scale_curve - 1.4).abs() < 1e-4);

    let origin = Vec3::ZERO;
    let fwd = Vec3::NEG_Z;
    let cam_right = Vec3::X;
    let cam_up = Vec3::Y;

    let mut player = AvfxPlayer::new();
    player.set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(origin, fwd));
    player.trigger_skill(&skill, origin, fwd);

    let mut verified_f25 = false;
    let mut verified_f35 = false;

    for frame in 0..=35 {
        player.update(1.0 / 30.0, origin, fwd);
        if frame != 25 && frame != 35 {
            continue;
        }
        let sub = player.build_frame_submission(
            &store,
            true,
            true,
            Mat4::IDENTITY,
            cam_right,
            cam_up,
            origin,
            fwd,
            0.00002,
            frame as u64,
        );
        let mut p8_verts = Vec::new();
        for b in &sub.batches {
            if b.tex1_path.as_deref().is_some_and(|p| p.ends_with("flash003f.atex")) {
                let start = b.start_vertex as usize;
                let end = start + b.vertex_count as usize;
                p8_verts.extend_from_slice(&sub.vertices[start..end]);
            }
        }
        let expected_verts = if frame == 25 { 168 } else { 288 };
        assert_eq!(
            p8_verts.len(),
            expected_verts,
            "lb2cf P[8] f={frame} must emit exact 4x multi-quadrant vertices (expected {expected_verts}, got {})",
            p8_verts.len()
        );
        assert_eq!(p8_verts.len() % 24, 0, "4 quadrants * 6 verts = 24 verts/particle");

        let mut max_tip_err = 0.0f32;
        let mut max_aspect_err = 0.0f32;
        let mut max_quad_radius = 0.0f32;
        for group in p8_verts.chunks_exact(24) {
            let mut tips = [Vec3::ZERO; 4];
            for (q, quad) in group.chunks_exact(6).enumerate() {
                // push_billboard_quad emits: v0(0,1), v1(1,1), v2(1,0), v0, v2, v3(0,0)
                let v0 = quad[0];
                let v1 = quad[1];
                let v2 = quad[2];
                let v3 = quad[5];
                assert!(
                    (v1.uv1[0] - 1.0).abs() < 1e-4 && (v1.uv1[1] - 1.0).abs() < 1e-4,
                    "quad v1 must carry UV=(1,1), got {:?}",
                    v1.uv1
                );
                let p0 = Vec3::from(v0.pos);
                let p1 = Vec3::from(v1.pos);
                let p2 = Vec3::from(v2.pos);
                let p3 = Vec3::from(v3.pos);
                let half_x = (p1 - p0).length() * 0.5;
                let half_y = (p2 - p1).length() * 0.5;
                max_aspect_err = max_aspect_err.max((half_x - half_y).abs());
                let quad_center = (p0 + p1 + p2 + p3) * 0.25;
                max_quad_radius = max_quad_radius.max(quad_center.distance(p1));
                tips[q] = p1;
            }
            let centroid = (tips[0] + tips[1] + tips[2] + tips[3]) * 0.25;
            for tip in tips {
                max_tip_err = max_tip_err.max(tip.distance(centroid));
            }
        }
        assert!(
            max_tip_err <= 0.01,
            "lb2cf P[8] f={frame} UV=(1,1) tips must converge at particle center <= 0.01m, got {max_tip_err:.5}m"
        );
        assert!(
            max_aspect_err <= 1e-4,
            "lb2cf P[8] f={frame} bSRL must lock half_x == half_y (<= 1e-4), got {max_aspect_err:.6}"
        );
        assert!(
            max_quad_radius >= 0.25,
            "lb2cf P[8] f={frame} starburst quadrants must expand visibly, got {max_quad_radius:.3}m"
        );
        eprintln!(
            "[W12b-R2 AFTER] lbk_healer_lv2cf.avfx P[8] f={frame}: verts={} (4x), max_tip_err={max_tip_err:.6}m, max_aspect_err={max_aspect_err:.6}, max_quad_radius={max_quad_radius:.3}m",
            p8_verts.len()
        );
        if frame == 25 {
            verified_f25 = true;
        } else {
            verified_f35 = true;
        }
    }
    assert!(verified_f25 && verified_f35);
}

#[test]
fn invariant_15_scholar_smpl_skills_and_sam_rdm_zero_regression() {
    let Some(mut store) = open_cn_store() else {
        return;
    };

    // Verify Scholar LB3 (4247 Angel Feathers) resolves data-driven AVFX containing BlkN == 4 Smpl
    let lb3_skill = store
        .load_skill_by_action_id(4247)
        .expect("resolve Scholar LB3 4247");
    let has_lb3_blk4 = lb3_skill.avfx_triggers.iter().any(|t| {
        t.doc
            .particles
            .iter()
            .filter_map(|p| p.simple.as_ref())
            .any(|s| s.block_num == 4)
    });
    assert!(has_lb3_blk4, "4247 Angel Feathers LB3 must include a BlkN=4 Smpl particle");

    // Verify Scholar Smpl skills + Samurai Yukikaze (7480) + Red Mage Jolt (7505) emit valid geometry
    let action_ids: &[(u32, &str)] = &[
        (4247, "Angel Feathers LB3"),
        (25868, "Expedient"),
        (3583, "Indomitability"),
        (185, "Adloquium"),
        (37013, "Concitation"),
        (25865, "Broil IV"),
        (7480, "Yukikaze SAM"),
        (7505, "Jolt RDM"),
    ];
    let origin = Vec3::ZERO;
    let fwd = Vec3::NEG_Z;
    let target_pos = Vec3::new(0.0, 0.0, -5.0);
    let cam_right = Vec3::X;
    let cam_up = Vec3::Y;

    for &(action_id, label) in action_ids {
        let skill = store
            .load_skill_by_action_id(action_id)
            .unwrap_or_else(|e| panic!("failed to load action {action_id} ({label}): {e}"));
        let mut player = AvfxPlayer::new();
        player.set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(origin, fwd));
        player.set_live_target(Some(target_pos), 1.8);
        player.trigger_skill(&skill, origin, fwd);

        let mut total_verts = 0usize;
        for f in 1..=45 {
            player.update(1.0 / 30.0, origin, fwd);
            if f % 5 != 0 {
                continue;
            }
            let sub = player.build_frame_submission(
                &store,
                true,
                true,
                Mat4::IDENTITY,
                cam_right,
                cam_up,
                origin,
                fwd,
                0.00002,
                f as u64,
            );
            for v in &sub.vertices {
                assert!(
                    v.pos.iter().all(|c| c.is_finite()) && v.color.iter().all(|c| c.is_finite()),
                    "non-finite vertex in action {action_id} ({label}) at f={f}"
                );
            }
            total_verts += sub.vertices.len();
        }
        assert!(
            total_verts > 0,
            "action {action_id} ({label}) emitted zero vertices across f=5..45"
        );
    }
}
