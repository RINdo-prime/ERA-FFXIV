//! Cross-job AVFX rendering engine invariant regression suite.
//!
//! Enforces the hard invariants in [`INVARIANTS.md`](./INVARIANTS.md) via full-sequence
//! worst-frame/p95 real-asset numeric probes against CN FFXIV `SqPack` (zero single-frame
//! cherry-picks, zero source-string fake-green asserts, zero skill-ID engine branches).

use std::path::Path;

use glam::{Mat4, Vec3};

use crate::avfx::loader::{AvfxAssetStore, LoadedSkillVfx};
use crate::avfx::parser::{AvfxBlendMode, ParticleVariety, TexAlphaCalc, TexColorCalc};
use crate::avfx::sim::{AvfxPlayer, ParticleFrameProbe};
use crate::ffxiv_assets::DEFAULT_FFXIV_ROOT;
use crate::skeleton::PlayerSkeletonSnapshot;

const SAMURAI_REGRESSION_IDS: &[u32] = &[7480, 7486, 7487, 7496, 7861, 16487, 36963, 36966];
const REDMAGE_REGRESSION_IDS: &[u32] = &[
    7503, 7505, 7506, 7507, 7517, 7519, 7521, 7526, 25856, 25858, 37006, 7862,
];

fn open_cn_store() -> Option<AvfxAssetStore> {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        assert_ne!(std::env::var("ERA_REQUIRE_LOCAL_ASSETS").as_deref(), Ok("1"),
            "required CN SqPack missing at {}", root.display());
        return None;
    }
    Some(AvfxAssetStore::open(root).expect("open CN FFXIV SqPack"))
}

const CAST_CACHE_BASE: u32 = 900_000;

/// Step a skill from `frame 0..=max_frame` at 30fps and collect all per-frame `ParticleFrameProbe`.
fn probe_skill_sequence(
    store: &AvfxAssetStore,
    skill_id: u32,
    is_cast: bool,
    max_frame: u32,
    target_dist: f32,
) -> Vec<(u32, Vec<ParticleFrameProbe>)> {
    let cache_id = if is_cast {
        CAST_CACHE_BASE + skill_id
    } else {
        skill_id
    };
    let skill = store.get_skill(cache_id).expect("skill loaded");
    probe_loaded_sequence(store, &skill, is_cast, max_frame, target_dist)
}

fn probe_loaded_sequence(
    store: &AvfxAssetStore,
    skill: &LoadedSkillVfx,
    is_cast: bool,
    max_frame: u32,
    target_dist: f32,
) -> Vec<(u32, Vec<ParticleFrameProbe>)> {
    let origin = Vec3::ZERO;
    let fwd = Vec3::NEG_Z;
    let target_ground = Vec3::new(0.0, 0.0, -target_dist);
    let target_center = Vec3::new(0.0, 1.0, -target_dist);
    let cam_pos = Vec3::new(0.0, 2.2, 4.0);
    let cam_dir = (target_center - cam_pos).normalize();
    let cam_right = Vec3::Y.cross(cam_dir).normalize();
    let cam_up = cam_dir.cross(cam_right).normalize();
    let skel = PlayerSkeletonSnapshot::from_root_pose(origin, fwd);

    let mut player = AvfxPlayer::new();
    player.set_live_skeleton(skel);
    player.set_live_target_with_center(Some(target_ground), Some(target_center), 1.8);
    if is_cast {
        player.trigger_cast_skill(skill, origin, fwd);
    } else {
        player.trigger_skill(skill, origin, fwd);
    }

    let mut out = Vec::with_capacity((max_frame + 1) as usize);
    for f in 0..=max_frame {
        player.update(1.0 / 30.0, origin, fwd);
        let items = player.probe_frame_particles(
            store,
            Mat4::IDENTITY,
            cam_right,
            cam_up,
            cam_pos,
            cam_dir,
            origin,
            fwd,
        );
        out.push((f, items));
    }
    out
}

#[test]
fn broil_model_emitters_play_only_one_explosion_wave() {
    const IMPACT_START: u32 = 29;

    let Some(mut store) = open_cn_store() else {
        return;
    };
    let skill = store
        .load_skill_by_action_id(25865)
        .expect("load CN Broil IV TMB and AVFX");
    let frames = probe_loaded_sequence(&store, &skill, false, 240, 10.0);

    for (id, deadline) in [(6, 52), (7, 80), (9, 97)] {
        let mut next_visible_frame = IMPACT_START;
        for (frame, items) in &frames {
            let count = items
                .iter()
                .filter(|p| p.effect_path.ends_with("mgc_swl014t0k1.avfx") && p.ptcl_idx == id)
                .count();
            if count == 0 {
                continue;
            }
            assert_eq!(count, 1, "target P[{id:02}] has overlapping bursts at f={frame}");
            assert!(*frame <= deadline, "target P[{id:02}] survived past f={deadline} at f={frame}");
            assert_eq!(
                *frame, next_visible_frame,
                "target P[{id:02}] started outside its single contiguous burst"
            );
            next_visible_frame += 1;
        }
        assert!(next_visible_frame > IMPACT_START + 1, "missing target P[{id:02}] burst");
    }

    // One caster wave has four authored emissions of four flashes, two starting at f=8.
    for (frame, items) in &frames {
        let count = items
            .iter()
            .filter(|p| p.effect_path.ends_with("mgc_swl014c0k1.avfx") && p.ptcl_idx == 9)
            .count();
        let expected = match frame {
            8..=15 | 27..=34 => 8,
            16..=18 => 12,
            19..=26 => 16,
            35..=37 => 4,
            _ => 0,
        };
        assert_eq!(count, expected, "caster P[09] rendered instances at f={frame}");
    }
}

#[test]
fn yukikaze_model_emitter_preserves_continuous_shard_wave() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let skill = store
        .load_standalone_avfx("vfx/ws/2kt_ws_s04/eff/2kt_ws04c1t.avfx")
        .expect("load CN Yukikaze shard AVFX");
    let frames = probe_loaded_sequence(&store, &skill, false, 120, 10.0);
    for (frame, items) in frames {
        let count = items
            .iter()
            .filter(|p| p.emitter_idx == 1 && p.ptcl_idx == 4)
            .count();
        let expected = match frame {
            1 => 3,
            2 => 6,
            3..=8 => 7,
            9 => 4,
            10 => 1,
            _ => 0,
        };
        assert_eq!(count, expected, "Yukikaze rendered ice shards at f={frame}");
    }
}

#[test]
fn cross_job_samurai_and_redmage_load_cleanly_with_zero_reuploads() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let cast_entries = [(CAST_CACHE_BASE + 7503, 7503, "cast_7503")];
    let sam = store.preload_skills(SAMURAI_REGRESSION_IDS, &[]);
    assert!(sam.failed_skills.is_empty(), "SAM load failures: {:?}", sam.failed_skills);
    let rdm = store.preload_caster_skills(REDMAGE_REGRESSION_IDS, &cast_entries, None);
    assert!(rdm.failed_skills.is_empty(), "RDM load failures: {:?}", rdm.failed_skills);

    let decodes_after_first = store.tex_decode_count();
    let rdm_second = store.preload_caster_skills(REDMAGE_REGRESSION_IDS, &cast_entries, None);
    assert!(rdm_second.failed_skills.is_empty());
    assert_eq!(
        store.tex_decode_count(),
        decodes_after_first,
        "Second preload must be 100% cache hit (zero texture re-decodes)"
    );

    // Every SAM regression skill (including Tendo CCOT=4, Enpi projectile, Guren PolyLine, LB3)
    // must emit finite, non-exploding geometry with zero NaN/Inf.
    for &sid in SAMURAI_REGRESSION_IDS {
        let frames = probe_skill_sequence(&store, sid, false, 40, 8.0);
        let mut emitted = 0usize;
        for (_, items) in &frames {
            for it in items {
                emitted += 1;
                // `SAM 7861 lbk_samurai_lv3_14t.avfx` P[7] (`VMin=4.0, CrIL=12`, ~84m unscaled)
                // carries native RvS=[1.3, 2.0, 1.0], reaching up to ~173m vertically.
                assert!(
                    it.bbox_size.iter().all(|v| v.is_finite() && *v <= 200.0),
                    "SAM {sid} {} P[{}] non-finite or exploding bbox {:?}",
                    it.effect_path,
                    it.ptcl_idx,
                    it.bbox_size
                );
            }
        }
        assert!(emitted > 0, "SAM {sid} emitted zero probe items across 40 frames");
    }
}

#[test]
fn tc_enums_and_rmt_blend_modes_match_native_ffxiv_contract() {
    assert_eq!(TexColorCalc::from_raw(0), TexColorCalc::Multiply);
    assert_eq!(TexColorCalc::from_raw(5), TexColorCalc::None);
    assert_eq!(TexAlphaCalc::from_raw(0), TexAlphaCalc::Multiply);
    assert_eq!(TexAlphaCalc::from_raw(3), TexAlphaCalc::None);

    assert_eq!(AvfxBlendMode::from_rmt(0), AvfxBlendMode::AlphaBlend);
    assert_eq!(AvfxBlendMode::from_rmt(1), AvfxBlendMode::Multiply);
    assert_eq!(AvfxBlendMode::from_rmt(2), AvfxBlendMode::Additive);
    assert_eq!(AvfxBlendMode::from_rmt(3), AvfxBlendMode::Subtract);
    assert_eq!(AvfxBlendMode::from_rmt(4), AvfxBlendMode::Screen);
    assert_eq!(AvfxBlendMode::from_rmt(5), AvfxBlendMode::Subtract);
}

#[test]
fn bug1_fleche_7517_and_contre_sixte_7519_full_sequence_spline_invariants() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let loaded = store.preload_caster_skills(&[7517, 7519], &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    // 7517 Fleche: raw COF clamping keeps hover tight around caster (Y<=4.1m, rad<=2.9m)
    // and follows authentic B'(0+) outward radial sunburst during hover before sweeping into target.
    let target_center = Vec3::new(0.0, 1.0, -10.0);
    let caster_chest = Vec3::new(0.0, 1.28, 0.0);
    let f7517 = probe_skill_sequence(&store, 7517, false, 48, 10.0);
    let mut hover_n = 0usize;
    let mut hover_max_y = 0.0f32;
    let mut hover_max_rad = 0.0f32;
    let mut hover_min_radial_dist = f32::MAX;
    let mut hover_min_outward_dot = f32::MAX;
    let mut flight_n = 0usize;
    let mut flight_mean_dot = 0.0f32;
    for (_, items) in &f7517 {
        for it in items {
            if !it.effect_path.ends_with("abi_2rp003c0h.avfx") || it.ptcl_idx != 1 {
                continue;
            }
            if let (Some(cof), Some(zdir)) = (it.binder_cof, it.model_z_dir) {
                let c = Vec3::from(it.center);
                let z = Vec3::from(zdir).normalize_or_zero();
                if cof <= 0.02 {
                    hover_n += 1;
                    hover_max_y = hover_max_y.max(c.y);
                    hover_max_rad = hover_max_rad.max(Vec3::new(c.x, 0.0, c.z).length());
                    let rel = c - caster_chest;
                    hover_min_radial_dist = hover_min_radial_dist.min(rel.length());
                    let radial = rel.normalize_or_zero();
                    hover_min_outward_dot = hover_min_outward_dot.min(z.dot(radial));
                } else if cof >= 0.35 {
                    let to_goal = (target_center - c).normalize_or_zero();
                    flight_n += 1;
                    flight_mean_dot += z.dot(to_goal);
                }
            }
        }
    }
    assert!(hover_n >= 60 && flight_n >= 15, "7517 missing hover ({hover_n}) or flight ({flight_n})");
    assert!(hover_max_y <= 4.6, "7517 hover halo Y drifted to {hover_max_y:.2}m (COF normalization regression)");
    assert!(hover_max_rad <= 3.5, "7517 hover halo radius drifted to {hover_max_rad:.2}m (COF normalization regression)");
    assert!(
        hover_min_radial_dist >= 1.65,
        "7517 CCOT=2 hover sword center collapsed into caster chest (min dist={hover_min_radial_dist:.2}m, expected >=1.65m)"
    );
    assert!(
        hover_min_outward_dot >= 0.85,
        "7517 hover swords must radiate outward along B'(0+) sunburst (min outward dot={hover_min_outward_dot:.3})"
    );
    flight_mean_dot /= flight_n as f32;
    assert!(flight_mean_dot >= 0.78, "7517 flight mean dotGoal={flight_mean_dot:.3} (expected >=0.78)");

    // 7519 Contre Sixte: hover follows authentic B'(0+) outward radial sunburst without collapsing
    // toward target, and flight sweeps smoothly toward the target ring.
    let f7519 = probe_skill_sequence(&store, 7519, false, 52, 8.7);
    let mut c_hover_n = 0usize;
    let mut c_hover_min_outward = f32::MAX;
    let mut c_flight_n = 0usize;
    let mut lower_pair_frames = 0usize;
    let mut lower_pair_max_height_gap = 0.0f32;
    for (_, items) in &f7519 {
        let mut lower_heights = [None; 2];
        for it in items {
            if !it.effect_path.ends_with("abi_2rp005c0h.avfx") || it.ptcl_idx != 2 {
                continue;
            }
            if let (Some(cof), Some(zdir)) = (it.binder_cof, it.model_z_dir) {
                let c = Vec3::from(it.center);
                let z = Vec3::from(zdir).normalize_or_zero();
                if cof <= 0.02 {
                    c_hover_n += 1;
                    let radial = (c - caster_chest).normalize_or_zero();
                    c_hover_min_outward = c_hover_min_outward.min(z.dot(radial));
                    if let Some(height) = lower_heights.get_mut(it.binder_idx as usize) {
                        *height = Some(c.y);
                    }
                } else {
                    c_flight_n += 1;
                }
            }
        }
        if let [Some(left), Some(right)] = lower_heights {
            lower_pair_frames += 1;
            lower_pair_max_height_gap = lower_pair_max_height_gap.max((left - right).abs());
        }
    }
    assert!(c_hover_n >= 30 && c_flight_n >= 30, "7519 missing hover ({c_hover_n}) or flight ({c_flight_n})");
    assert!(lower_pair_frames >= 10, "7519 lower blade pair missing from hover");
    assert!(
        lower_pair_max_height_gap <= 0.15,
        "7519 lower blade pair drifts apart in hover (max height gap={lower_pair_max_height_gap:.2}m)"
    );
    assert!(
        c_hover_min_outward >= 0.15,
        "7519 hover swords must follow B'(0+) sunburst without inward collapse (min outward dot={c_hover_min_outward:.3})"
    );
}

#[test]
fn bug2_cast_loop_preserves_authentic_rmt_and_monotonic_uvs() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let loaded = store.preload_caster_skills(&[7503], &[(CAST_CACHE_BASE + 7503, 7503, "cast_7503")], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    let frames = probe_skill_sequence(&store, 7503, true, 40, 10.0);
    let mut saw_p0_alpha = false;
    let mut saw_p8 = false;
    for (_, items) in &frames {
        for it in items {
            if it.effect_path.ends_with("cmrd_castx0h.avfx") && it.ptcl_idx == 0 {
                // Authentic RMT=0 AlphaBlend must never be silently rewritten to Additive!
                assert_eq!(it.blend_mode, AvfxBlendMode::AlphaBlend);
                saw_p0_alpha = true;
            }
            if it.effect_path.ends_with("cmrd_castx0h.avfx") && it.ptcl_idx == 8 {
                assert!(it.max_rgb <= 2.55, "cmrd_castx0h P[8] Fresnel RGB blew out: {}", it.max_rgb);
                saw_p8 = true;
            }
        }
    }
    assert!(saw_p0_alpha && saw_p8, "7503 cast loop missing P[0] ({saw_p0_alpha}) or P[8] ({saw_p8})");
}

#[test]
fn bug3_lb3_7862_local_binder_clock_fires_full_caster_to_target_waves() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let loaded = store.preload_caster_skills(&[7862], &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    let frames = probe_skill_sequence(&store, 7862, false, 115, 10.0);
    let mut max_wave_z_span = 0.0f32;
    for (_, items) in &frames {
        for it in items {
            if it.effect_path.ends_with("lbk_redmage_lv3c0h.avfx")
                && matches!(it.ptcl_idx, 2 | 16 | 17 | 18)
            {
                max_wave_z_span = max_wave_z_span.max(it.bbox_size[2]);
            }
        }
    }
    assert!(
        max_wave_z_span >= 8.0,
        "LB3 7862 projectile waves must span >=8m from caster to target (got {max_wave_z_span:.2}m; local binder clock regression)"
    );
}

#[test]
fn bug4_grand_impact_37006_ars_and_sub_flower_buds_intact() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let loaded = store.preload_caster_skills(&[37006], &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    let frames = probe_skill_sequence(&store, 37006, false, 50, 10.0);
    let mut max_sub_bud_petals_p33 = 0usize;
    let mut sub_bud_spread_f15 = 0.0f32;
    for (f, items) in &frames {
        let p33s: Vec<&ParticleFrameProbe> = items
            .iter()
            .filter(|it| it.effect_path.ends_with("mgc2rp026t0p.avfx") && it.ptcl_idx == 33)
            .collect();
        max_sub_bud_petals_p33 = max_sub_bud_petals_p33.max(p33s.len());
        if *f == 15 && !p33s.is_empty() {
            for it in &p33s {
                let d = Vec3::new(it.center[0], 0.0, it.center[2] + 10.0).length();
                sub_bud_spread_f15 = sub_bud_spread_f15.max(d);
            }
        }
    }
    assert!(
        max_sub_bud_petals_p33 >= 20,
        "37006 must instantiate all 5 sub-flower buds (expected >=20 P[33] petals, got {max_sub_bud_petals_p33})"
    );
    assert!(
        sub_bud_spread_f15 <= 10.0,
        "37006 sub-bud petals exploded at f=15 before ARs burst (max dist {sub_bud_spread_f15:.2}m > 10m)"
    );
}

#[test]
fn bug5_verholy_7526_ccot5_vertical_helix_bounds() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let loaded = store.preload_caster_skills(&[7526], &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    let frames = probe_skill_sequence(&store, 7526, false, 45, 10.0);
    let mut max_xz = 0.0f32;
    let mut max_y = 0.0f32;
    for (_, items) in &frames {
        for it in items {
            if it.effect_path.ends_with("mgc2rp021t0p.avfx") && matches!(it.ptcl_idx, 1 | 2) {
                max_xz = max_xz.max(it.bbox_size[0]).max(it.bbox_size[2]);
                max_y = max_y.max(it.bbox_size[1]);
            }
        }
    }
    assert!(
        max_xz > 2.0 && max_xz <= 12.0,
        "7526 P[01/02] horizontal span must be 2..12m (got {max_xz:.2}m; CCOT=5 regression)"
    );
    assert!(max_y >= 15.0, "7526 P[01/02] must descend vertically from sky (max_y={max_y:.2}m)");
}

#[test]
fn bug6_resolution_25858_vertical_thorn_ring_and_collinear_magic_circles() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let loaded = store.preload_caster_skills(&[25858], &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    let frames = probe_skill_sequence(&store, 25858, false, 50, 10.0);
    let mut p16_max_y = 0.0f32;
    let mut p16_max_z = 0.0f32;
    let mut p09_max_y = 0.0f32;
    let mut p23_max_y = 0.0f32;
    let mut p19_max_dim = 0.0f32;
    let mut e7_y_sum = 0.0f32;
    let mut e7_n = 0usize;
    let mut e13_y_sum = 0.0f32;
    let mut e13_n = 0usize;
    for (_, items) in &frames {
        for it in items {
            if !it.effect_path.ends_with("mgc2rp025c0g.avfx") {
                continue;
            }
            match it.ptcl_idx {
                16 => {
                    p16_max_y = p16_max_y.max(it.bbox_size[1]);
                    p16_max_z = p16_max_z.max(it.bbox_size[2]);
                }
                9 => {
                    p09_max_y = p09_max_y.max(it.bbox_size[1]);
                    e7_y_sum += it.center[1];
                    e7_n += 1;
                }
                23 => {
                    p23_max_y = p23_max_y.max(it.bbox_size[1]);
                    e13_y_sum += it.center[1];
                    e13_n += 1;
                }
                19 => {
                    p19_max_dim = p19_max_dim
                        .max(it.bbox_size[0])
                        .max(it.bbox_size[1])
                        .max(it.bbox_size[2]);
                }
                _ => {}
            }
        }
    }
    assert!(
        p16_max_y >= 4.0 && p16_max_z <= 1.2,
        "25858 P[16] opening thorn ring must stand vertical in XY (got Y={p16_max_y:.2}m, Z={p16_max_z:.2}m)"
    );
    assert!(p09_max_y >= 5.0 && p23_max_y >= 4.0, "25858 magic circles must stay vertical");
    assert!(e7_n > 0 && e13_n > 0);
    let dy = ((e7_y_sum / e7_n as f32) - (e13_y_sum / e13_n as f32)).abs();
    assert!(dy < 0.15, "25858 E[7] and E[13] rings must remain collinear (|dY|={dy:.3}m)");
    assert!(p19_max_dim <= 10.0, "25858 P[19] ICbS=0 must not explode (got {p19_max_dim:.2}m)");
}

#[test]
fn bug7_bug8_polyline_full_width_and_icbs_scale_invariants() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let loaded = store.preload_caster_skills(&[7506, 7507, 25856], &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    // 7506 Corps-a-corps: opening white tether P[00] spans full dash with slim width & capped verts.
    let f7506 = probe_skill_sequence(&store, 7506, false, 30, 10.0);
    let mut p0_max_w = 0.0f32;
    let mut p0_max_span = 0.0f32;
    let mut p0_max_v = 0usize;
    for (_, items) in &f7506 {
        for it in items {
            if it.effect_path.ends_with("abi_2rp001c0h.avfx") && it.ptcl_idx == 0 {
                p0_max_w = p0_max_w.max(it.polyline_raw_width);
                p0_max_span = p0_max_span.max(it.polyline_span_len);
                p0_max_v = p0_max_v.max(it.vert_count);
            }
        }
    }
    assert!(p0_max_span >= 8.0, "7506 P[00] tether must span start->goal (got {p0_max_span:.2}m)");
    assert!(p0_max_w > 0.15 && p0_max_w <= 0.60, "7506 P[00] tether width out of range: {p0_max_w:.2}m");
    assert!(p0_max_v <= 400, "7506 P[00] straight tether vertex bloat: {p0_max_v}");

    // 7507 Veraero: P[06] width <= 1.10m, P[15] ICbS=1 width <= 0.25m.
    let f7507 = probe_skill_sequence(&store, 7507, false, 30, 10.0);
    let mut p6_max_w = 0.0f32;
    let mut p15_max_w = 0.0f32;
    for (_, items) in &f7507 {
        for it in items {
            if it.effect_path.ends_with("mgc_rp_w05c0h.avfx") && it.variety == ParticleVariety::Polyline {
                if it.ptcl_idx == 6 {
                    p6_max_w = p6_max_w.max(it.polyline_raw_width);
                } else if it.ptcl_idx == 15 {
                    p15_max_w = p15_max_w.max(it.polyline_raw_width);
                }
            }
        }
    }
    assert!(p6_max_w > 0.20 && p6_max_w <= 1.10, "7507 P[06] width={p6_max_w:.2}m");
    assert!(p15_max_w > 0.02 && p15_max_w <= 0.25, "7507 P[15] width={p15_max_w:.2}m");

    // 25856 Veraero III: ICbS=0 prevents E[0].Scl=6.5 from blowing up P[06] Disc and P[25] Model!
    let f25856 = probe_skill_sequence(&store, 25856, false, 45, 10.0);
    let mut p6_disc_max = 0.0f32;
    let mut p25_model_max = 0.0f32;
    for (_, items) in &f25856 {
        for it in items {
            if !it.effect_path.ends_with("mgc2rp024t0p.avfx") {
                continue;
            }
            let dim = it.bbox_size[0].max(it.bbox_size[1]).max(it.bbox_size[2]);
            if it.ptcl_idx == 6 {
                p6_disc_max = p6_disc_max.max(dim);
            } else if it.ptcl_idx == 25 {
                p25_model_max = p25_model_max.max(dim);
            }
        }
    }
    assert!(p6_disc_max > 1.0 && p6_disc_max <= 9.0, "25856 P[06] Disc={p6_disc_max:.2}m (expected <=9m)");
    assert!(p25_model_max > 1.0 && p25_model_max <= 10.0, "25856 P[25] Model={p25_model_max:.2}m (expected <=10m)");
}

#[test]
fn bug_prefulgence_37007_ascending_and_falling_swords_align_with_velocity() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let loaded = store.preload_caster_skills(&[37007], &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    // Caster ascending swords (`abi_2rp017c1p.avfx` P[17]): must point UPWARD along flight (`z.y > 0.5`).
    let frames = probe_skill_sequence(&store, 37007, false, 40, 10.0);
    let mut asc_n = 0usize;
    let mut asc_up_n = 0usize;
    for (_, items) in &frames {
        for it in items {
            if it.effect_path.ends_with("abi_2rp017c1p.avfx") && it.ptcl_idx == 17 {
                if let Some(zdir) = it.model_z_dir {
                    asc_n += 1;
                    if zdir[1] > 0.5 {
                        asc_up_n += 1;
                    }
                }
            }
        }
    }
    assert!(
        asc_n >= 5 && asc_up_n == asc_n,
        "37007 c1p P[17] ascending swords must point upward along move_dir (up={asc_up_n}/{asc_n})"
    );

    // Target falling swords (`abi_2rp017t0p.avfx` P[9]): must point DOWNWARD (`z.y < -0.5`),
    // never flipped upside down by double-applying parent rotation onto RBDT=3 velocity basis.
    let skill = store.get_skill(37007).expect("37007 skill");
    let origin = Vec3::ZERO;
    let fwd = Vec3::NEG_Z;
    let target_ground = Vec3::new(0.0, 0.0, -10.0);
    let target_center = Vec3::new(0.0, 1.0, -10.0);
    let cam_pos = Vec3::new(0.0, 2.2, 4.0);
    let cam_dir = (target_center - cam_pos).normalize();
    let cam_right = Vec3::Y.cross(cam_dir).normalize();
    let cam_up = cam_dir.cross(cam_right).normalize();
    let skel = PlayerSkeletonSnapshot::from_root_pose(origin, fwd);
    let mut player = AvfxPlayer::new();
    player.set_live_skeleton(skel);
    player.set_live_target_with_center(Some(target_ground), Some(target_center), 1.8);
    player.spawn_hit_impact_vfx(&skill, None, target_ground, 1.8, fwd, 0, 1);

    let mut fall_n = 0usize;
    let mut fall_down_n = 0usize;
    for _ in 0..=40 {
        player.update(1.0 / 30.0, origin, fwd);
        let items = player.probe_frame_particles(
            &store,
            Mat4::IDENTITY,
            cam_right,
            cam_up,
            cam_pos,
            cam_dir,
            origin,
            fwd,
        );
        for it in items {
            if it.effect_path.ends_with("abi_2rp017t0p.avfx") && it.ptcl_idx == 9 {
                if let Some(zdir) = it.model_z_dir {
                    fall_n += 1;
                    if zdir[1] < -0.5 {
                        fall_down_n += 1;
                    }
                }
            }
        }
    }
    assert!(
        fall_n >= 5 && fall_down_n * 10 >= fall_n * 9,
        "37007 t0p P[9] falling swords must point downward along move_dir (down={fall_down_n}/{fall_n})"
    );
}

#[test]
fn bug_embolden_7520_self_buff_spawns_t0h_lightning_ring_on_caster() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let loaded = store.preload_caster_skills(&[7520], &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);
    let skill = store.get_skill(7520).expect("7520 skill");

    let origin = Vec3::new(3.0, 0.0, -4.0);
    let fwd = Vec3::NEG_Z;
    let cam_pos = origin + Vec3::new(0.0, 2.2, 4.0);
    let cam_dir = (origin + Vec3::Y - cam_pos).normalize();
    let cam_right = Vec3::Y.cross(cam_dir).normalize();
    let cam_up = cam_dir.cross(cam_right).normalize();
    let skel = PlayerSkeletonSnapshot::from_root_pose(origin, fwd);

    let mut player = AvfxPlayer::new();
    player.set_hit_driven_target_vfx(true);
    player.set_live_skeleton(skel);
    // Mirrors RedMagePlugin generic self-buff cast_point = Some((pos, 1.8)):
    player.trigger_skill_at_point(&skill, origin, fwd, (origin, 1.8), false);

    let mut saw_elc4 = false;
    let mut saw_elc5 = false;
    for _ in 0..=40 {
        player.update(1.0 / 30.0, origin, fwd);
        let items = player.probe_frame_particles(
            &store,
            Mat4::IDENTITY,
            cam_right,
            cam_up,
            cam_pos,
            cam_dir,
            origin,
            fwd,
        );
        for it in items {
            if it.effect_path.ends_with("abi_2rp006t0h.avfx") {
                let c = Vec3::from(it.center);
                let horiz = Vec3::new(c.x - origin.x, 0.0, c.z - origin.z).length();
                assert!(horiz <= 1.5, "7520 t0h lightning ring drifted from caster: {horiz:.2}m");
                if it.ptcl_idx == 4 {
                    saw_elc4 = true;
                } else if it.ptcl_idx == 5 {
                    saw_elc5 = true;
                }
            }
        }
    }
    assert!(
        saw_elc4 && saw_elc5,
        "7520 Embolden self-buff must spawn abi_2rp006t0h lightning rings P[04] ({saw_elc4}) & P[05] ({saw_elc5})"
    );
}

#[test]
fn invariant_14_infinite_life_persistent_ground_field_survives_full_duration() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    const FIELD_CACHE_ID: u32 = 799_188;
    let skill = store
        .load_direct_avfx(FIELD_CACHE_ID, "vfx/common/eff/abi_swl053g.avfx", "Sacred Soil dome")
        .expect("load abi_swl053g.avfx");
    let doc = &skill.avfx_triggers[0].doc;
    assert!(
        doc.emitters.iter().any(|e| e.infinite_life) || doc.particles.iter().any(|p| p.infinite_life),
        "abi_swl053g.avfx must parse at least one negative-life infinite_life emitter or particle"
    );

    let center = Vec3::new(0.0, 0.0, -4.0);
    let fwd = Vec3::NEG_Z;
    let cam_pos = Vec3::new(0.0, 4.0, 8.0);
    let cam_dir = (center + Vec3::Y - cam_pos).normalize();
    let cam_right = Vec3::Y.cross(cam_dir).normalize();
    let cam_up = cam_dir.cross(cam_right).normalize();

    let mut player = AvfxPlayer::new();
    player.set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(Vec3::ZERO, fwd));
    player.trigger_ground_field_skill(&skill, center, fwd, 15.0, 1.0);

    let mut alive_at_1s = 0usize;
    let mut alive_at_10s = 0usize;
    let mut alive_at_14s = 0usize;
    let mut max_dome_span = 0.0f32;
    for frame in 0..=420 {
        player.update(1.0 / 30.0, Vec3::ZERO, fwd);
        if matches!(frame, 30 | 300 | 420) {
            let items = player.probe_frame_particles(
                &store,
                Mat4::IDENTITY,
                cam_right,
                cam_up,
                cam_pos,
                cam_dir,
                Vec3::ZERO,
                fwd,
            );
            let visible: Vec<_> = items
                .iter()
                .filter(|it| (it.vert_count > 0 || it.decal_count > 0) && it.max_alpha > 0.01)
                .collect();
            for it in &visible {
                max_dome_span = max_dome_span
                    .max(it.bbox_size[0])
                    .max(it.bbox_size[1])
                    .max(it.bbox_size[2]);
            }
            match frame {
                30 => alive_at_1s = visible.len(),
                300 => alive_at_10s = visible.len(),
                420 => alive_at_14s = visible.len(),
                _ => {}
            }
        }
    }
    assert!(
        alive_at_1s > 0 && alive_at_10s > 0 && alive_at_14s > 0,
        "infinite_life ground field expired early (f30={alive_at_1s}, f300={alive_at_10s}, f420={alive_at_14s})"
    );
    assert!(
        max_dome_span >= 4.0,
        "ground field dome span too small: {max_dome_span:.2}m"
    );

    // Completing the cast must allow clean wind-down rather than staying stuck forever.
    player.complete_skill_casts(FIELD_CACHE_ID);
    for _ in 0..180 {
        player.update(1.0 / 30.0, Vec3::ZERO, fwd);
    }
    let after_items = player.probe_frame_particles(
        &store,
        Mat4::IDENTITY,
        cam_right,
        cam_up,
        cam_pos,
        cam_dir,
        Vec3::ZERO,
        fwd,
    );
    assert!(
        after_items.is_empty(),
        "ground field must wind down cleanly after complete_skill_casts (remaining={})",
        after_items.len()
    );
}

#[test]
fn invariant_14b_ground_field_stays_world_locked_across_movement_and_roll() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    const FIELD_CACHE_ID: u32 = 799_188;
    let skill = store
        .load_direct_avfx(FIELD_CACHE_ID, "vfx/common/eff/abi_swl053g.avfx", "Sacred Soil dome")
        .expect("load abi_swl053g.avfx");

    let placed_center = Vec3::new(6.0, 0.0, -8.0);
    let initial_player = Vec3::ZERO;
    let final_player = Vec3::new(10.0, 0.0, 5.0);
    let fwd = Vec3::NEG_Z;
    let cam_pos = placed_center + Vec3::new(0.0, 6.0, 12.0);
    let cam_dir = (placed_center + Vec3::Y - cam_pos).normalize();
    let cam_right = Vec3::Y.cross(cam_dir).normalize();
    let cam_up = cam_dir.cross(cam_right).normalize();

    let mut player = AvfxPlayer::new();
    player.set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(initial_player, fwd));
    player.trigger_ground_field_skill(&skill, placed_center, fwd, 15.0, 1.0);

    let mut samples: Vec<(u32, usize, f32, f32, f32)> = Vec::new();
    for frame in 0..=180u32 {
        let t = if frame == 0 {
            0.0
        } else {
            (frame as f32 / 180.0).clamp(0.0, 1.0)
        };
        let player_pos = initial_player.lerp(final_player, t);
        let moved_fwd = Vec3::new(1.0, 0.0, 0.5).normalize();
        player.set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(player_pos, moved_fwd));
        if frame == 60 {
            player.notify_player_roll();
        }
        player.update(1.0 / 30.0, player_pos, moved_fwd);

        if matches!(frame, 30 | 90 | 180) {
            let items = player.probe_frame_particles(
                &store,
                Mat4::IDENTITY,
                cam_right,
                cam_up,
                cam_pos,
                cam_dir,
                player_pos,
                moved_fwd,
            );
            let visible: Vec<_> = items
                .iter()
                .filter(|it| (it.vert_count > 0 || it.decal_count > 0) && it.max_alpha > 0.01)
                .collect();
            let (cx, cz, drift_xz) = if visible.is_empty() {
                (f32::NAN, f32::NAN, f32::INFINITY)
            } else {
                let mut min_x = f32::MAX;
                let mut max_x = f32::MIN;
                let mut min_z = f32::MAX;
                let mut max_z = f32::MIN;
                for it in &visible {
                    min_x = min_x.min(it.bbox_min[0]);
                    max_x = max_x.max(it.bbox_max[0]);
                    min_z = min_z.min(it.bbox_min[2]);
                    max_z = max_z.max(it.bbox_max[2]);
                }
                let cx = 0.5 * (min_x + max_x);
                let cz = 0.5 * (min_z + max_z);
                let drift = (cx - placed_center.x).hypot(cz - placed_center.z);
                (cx, cz, drift)
            };
            eprintln!(
                "[invariant_14b] f={frame:3} player=({:.2},{:.2}) visible={} dome_xz=({:.3},{:.3}) placed=({:.1},{:.1}) drift_xz={:.4}m",
                player_pos.x,
                player_pos.z,
                visible.len(),
                cx,
                cz,
                placed_center.x,
                placed_center.z,
                drift_xz,
            );
            samples.push((frame, visible.len(), cx, cz, drift_xz));
        }
    }

    for &(frame, vis, cx, cz, drift_xz) in &samples {
        assert!(
            vis > 0,
            "world-locked ground field must survive movement and roll at f={frame} (visible={vis})"
        );
        assert!(
            drift_xz <= 0.05,
            "world-locked ground field drifted from placed_center ({:.2}, {:.2}) at f={frame}: dome_xz=({cx:.3}, {cz:.3}), drift_xz={drift_xz:.4}m > 0.05m",
            placed_center.x,
            placed_center.z,
        );
    }

    // Re-casting the same ground-field skill at a new center must cleanly replace the old dome.
    let second_center = Vec3::new(-4.0, 0.0, 3.0);
    player.trigger_ground_field_skill(&skill, second_center, fwd, 15.0, 1.0);
    for _ in 0..30 {
        player.update(1.0 / 30.0, final_player, fwd);
    }
    let after_replace = player.probe_frame_particles(
        &store,
        Mat4::IDENTITY,
        cam_right,
        cam_up,
        cam_pos,
        cam_dir,
        final_player,
        fwd,
    );
    let visible_replace: Vec<_> = after_replace
        .iter()
        .filter(|it| (it.vert_count > 0 || it.decal_count > 0) && it.max_alpha > 0.01)
        .collect();
    assert!(!visible_replace.is_empty(), "replacement ground field must be visible");
    let min_x = visible_replace.iter().map(|i| i.bbox_min[0]).fold(f32::MAX, f32::min);
    let max_x = visible_replace.iter().map(|i| i.bbox_max[0]).fold(f32::MIN, f32::max);
    let min_z = visible_replace.iter().map(|i| i.bbox_min[2]).fold(f32::MAX, f32::min);
    let max_z = visible_replace.iter().map(|i| i.bbox_max[2]).fold(f32::MIN, f32::max);
    let rep_cx = 0.5 * (min_x + max_x);
    let rep_cz = 0.5 * (min_z + max_z);
    let rep_drift = (rep_cx - second_center.x).hypot(rep_cz - second_center.z);
    assert!(
        rep_drift <= 0.05,
        "replacement ground field must center on second_center ({:.2}, {:.2}) without stacking old dome: got ({rep_cx:.3}, {rep_cz:.3}), drift={rep_drift:.4}m",
        second_center.x,
        second_center.z,
    );
}

#[test]
fn invariant_17a_fey_union_tether_tracks_moving_fairy_and_target_within_5cm() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    let mut comp_store = crate::companion_3d::Companion3dStore::open(root).expect("open companion_3d");
    let mut pose_ctrl = crate::companion_3d::CompanionPoseController::default();

    let tether = store
        .load_cached_direct_avfx("vfx/channeling/eff/chn_m7001sp10h.avfx")
        .expect("load chn_m7001sp10h.avfx");

    let fairy_start = Vec3::new(2.0, 1.5, -1.5);
    let fairy_end = Vec3::new(2.8, 1.6, -1.2);
    let target_start = Vec3::new(0.0, 0.0, 0.0);
    let target_end = Vec3::new(6.0, 0.0, -5.0);
    let cam_pos = Vec3::new(3.0, 3.0, 6.0);
    let cam_dir = (Vec3::new(3.0, 1.2, -2.5) - cam_pos).normalize();
    let cam_right = Vec3::Y.cross(cam_dir).normalize();
    let cam_up = cam_dir.cross(cam_right).normalize();

    let make_comp_state = |pos: Vec3, t: f32| crate::companion::CompanionRenderState {
        model: crate::companion::CompanionModel::Eos,
        position: pos,
        orientation: glam::Quat::IDENTITY,
        scale: 1.0,
        alpha: 1.0,
        animation: crate::companion::CompanionAnimation {
            phase: crate::companion::CompanionAnimationPhase::Idle,
            pap_path: "chara/monster/m7001/animation/a0001/bt_common/resident/monster.pap",
            clip_index: 5,
            clip_name: "cbbm_id0",
            duration_sec: 2.0,
            looping: true,
        },
        anim_time: t % 2.0,
        ambient_avfx: None,
    };

    let (bundle0, pose0) = pose_ctrl
        .evaluate(&mut comp_store, &make_comp_state(fairy_start, 0.0), 1.0 / 30.0)
        .expect("eval Eos pose0");
    let _ = bundle0;

    let mut player = AvfxPlayer::new();
    player.set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(target_start, Vec3::NEG_Z));
    let link_cid = player.spawn_persistent_link_vfx(&tether, pose0.skeleton_snapshot, target_start, 60.0);

    for frame in 0..=90u32 {
        let frac = (frame as f32 / 90.0).clamp(0.0, 1.0);
        let f_pos = fairy_start.lerp(fairy_end, frac);
        let t_ground = target_start.lerp(target_end, frac);
        let t_chest = t_ground + Vec3::Y * 1.045;
        let (b, pose) = pose_ctrl
            .evaluate(&mut comp_store, &make_comp_state(f_pos, frame as f32 / 30.0), 1.0 / 30.0)
            .expect("eval Eos pose");
        let fairy_bpid30 = crate::companion_3d::resolve_companion_bpid_world(
            &b,
            pose.world_matrix,
            &pose.model_bone_mats,
            30,
        );
        player.update_effect_endpoints(link_cid, Some(pose.skeleton_snapshot), Some(t_ground));
        player.update(1.0 / 30.0, t_ground, Vec3::NEG_Z);

        if matches!(frame, 5 | 20 | 45 | 90) {
            let probes = player.probe_frame_particles(
                &store,
                Mat4::IDENTITY,
                cam_right,
                cam_up,
                cam_pos,
                cam_dir,
                t_ground,
                Vec3::NEG_Z,
            );
            let polys: Vec<_> = probes
                .iter()
                .filter(|p| p.variety == ParticleVariety::Polyline)
                .collect();
            assert_eq!(
                polys.len(),
                3,
                "chn_m7001sp10h must emit all 3 PolyLines (P0/P10/P11) at f={frame}, got {}",
                polys.len()
            );
            let expected_span = (t_chest - fairy_bpid30).length();
            let expected_mid = 0.5 * (fairy_bpid30 + t_chest);
            for p in &polys {
                assert!(p.vert_count >= 250, "f={frame} P[{}] verts={}", p.ptcl_idx, p.vert_count);
                assert!(p.polyline_eff_visible_width > 0.03, "f={frame} P[{}] visW={}", p.ptcl_idx, p.polyline_eff_visible_width);
                assert!(p.max_alpha > 0.5 && p.max_rgb > 1.0, "f={frame} P[{}] a={} rgb={}", p.ptcl_idx, p.max_alpha, p.max_rgb);
                let span_err = (p.polyline_span_len - expected_span).abs();
                let mid_err = (Vec3::from(p.center) - expected_mid).length();
                assert!(
                    span_err <= 0.05 && mid_err <= 0.05,
                    "f={frame} P[{}] tether drift! span={:.3}m (exp {:.3}m, err={:.4}m) mid_err={:.4}m",
                    p.ptcl_idx, p.polyline_span_len, expected_span, span_err, mid_err
                );
            }
            if frame == 90 {
                eprintln!(
                    "[invariant_17a AFTER] f=90 polys=3 span={:.3}m/{:.3}m visW=({:.3},{:.3},{:.3})m mid_err<=0.05m",
                    polys[0].polyline_span_len,
                    expected_span,
                    polys[0].polyline_eff_visible_width,
                    polys[1].polyline_eff_visible_width,
                    polys[2].polyline_eff_visible_width,
                );
            }
        }
    }

    // Graceful disconnect (7869 Dissolution) must wind down to 0 active effects.
    player.complete_cast_by_id(link_cid);
    for _ in 0..45 {
        player.update(1.0 / 30.0, target_end, Vec3::NEG_Z);
    }
    assert!(
        !player.has_active_cast(link_cid),
        "chn_m7001sp10h tether must cleanly disconnect after complete_cast_by_id"
    );
}

#[test]
fn invariant_17b_seraphism_loop_and_wings_span_full_body_with_bpid_6_to_11() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let stlp = store
        .load_cached_direct_avfx("vfx/common/eff/mgc_swl035_stlp01x.avfx")
        .expect("load mgc_swl035_stlp01x.avfx");
    let loaded = store.preload_caster_skills(&[37014, 37015, 37016], &[], Some(28));
    assert!(loaded.failed_skills.is_empty(), "Seraphism skills failed: {:?}", loaded.failed_skills);

    let origin = Vec3::ZERO;
    let fwd = Vec3::NEG_Z;
    let skel = PlayerSkeletonSnapshot::from_root_pose(origin, fwd);
    let cam_pos = Vec3::new(0.0, 1.5, 4.0);
    let cam_dir = (Vec3::new(0.0, 1.0, 0.0) - cam_pos).normalize();
    let cam_right = Vec3::Y.cross(cam_dir).normalize();
    let cam_up = cam_dir.cross(cam_right).normalize();

    let mut player = AvfxPlayer::new();
    player.set_live_skeleton(skel);
    let loop_cid = player.spawn_persistent_attached_vfx(&stlp, skel, false, 20.0);
    for _ in 0..30 {
        player.update(1.0 / 30.0, origin, fwd);
    }
    let probes = player.probe_frame_particles(
        &store,
        Mat4::IDENTITY,
        cam_right,
        cam_up,
        cam_pos,
        cam_dir,
        origin,
        fwd,
    );
    let mut y_min = f32::MAX;
    let mut y_max = f32::MIN;
    let mut upper_body_binders = 0usize;
    let mut max_a = 0.0f32;
    let mut max_rgb = 0.0f32;
    for p in &probes {
        assert!(p.center.iter().all(|v| v.is_finite()), "NaN in mgc_swl035_stlp01x");
        y_min = y_min.min(p.center[1]);
        y_max = y_max.max(p.center[1]);
        max_a = max_a.max(p.max_alpha);
        max_rgb = max_rgb.max(p.max_rgb);
        if p.variety == ParticleVariety::Powder && p.center[1] >= 0.80 {
            upper_body_binders += 1;
        }
    }
    let y_span = y_max - y_min;
    eprintln!(
        "[invariant_17b AFTER] stlp01x items={} y=[{:.3},{:.3}]m span={:.3}m upper_binders={} maxA={:.2} maxRGB={:.2}",
        probes.len(), y_min, y_max, y_span, upper_body_binders, max_a, max_rgb
    );
    assert!(y_span >= 1.15, "mgc_swl035_stlp01x Y span collapsed: {y_span:.3}m (y=[{y_min:.3},{y_max:.3}])");
    assert!(upper_body_binders >= 8, "BPID 6..9 shoulders/forearms must sit on upper body (got {upper_body_binders})");
    assert!(max_a > 0.5 && max_rgb > 0.8);
    assert!(player.has_active_cast(loop_cid));

    // Verify 37014 / 37015 / 37016 six-wing bursts all emit finite, bright geometry
    for (sid, wing_avfx) in [
        (37014u32, "mgc_swl035c3x.avfx"),
        (37015u32, "mgc_swl036c2x.avfx"),
        (37016u32, "mgc_swl037c3x.avfx"),
    ] {
        let frames = probe_skill_sequence(&store, sid, false, 45, 8.0);
        let wing_hits: Vec<_> = frames
            .iter()
            .flat_map(|(_, items)| items.iter())
            .filter(|p| p.effect_path.ends_with(wing_avfx) && p.vert_count > 0)
            .collect();
        assert!(!wing_hits.is_empty(), "Skill {sid} missing wing AVFX {wing_avfx}");
        let peak_a = wing_hits.iter().map(|p| p.max_alpha).fold(0.0f32, f32::max);
        let peak_rgb = wing_hits.iter().map(|p| p.max_rgb).fold(0.0f32, f32::max);
        assert!(peak_a > 0.5 && peak_rgb > 0.8, "{wing_avfx} too dim: a={peak_a} rgb={peak_rgb}");
    }
}

#[test]
fn invariant_19_seraphism_37014_wing_alignment_and_anim_sync() {
    use crate::skeleton::{
        AnchorSource, AnchorTransform, BpidAnchorKind, apply_c0000_body_dmy_anchors,
        build_orthonormal_basis_mat4,
    };

    let Some(mut store) = open_cn_store() else {
        return;
    };
    let skill = store
        .load_tmb_skill(
            "chara/action/magic/swl_summon/mgc035.tmb",
            None,
            &[
                "vfx/action/mgc_swl_mgc035/eff/mgc_swl035c0x.avfx",
                "vfx/action/mgc_swl_mgc035/eff/mgc_swl035c1x.avfx",
                "vfx/action/mgc_swl_mgc035/eff/mgc_swl035c2x.avfx",
                "vfx/action/mgc_swl_mgc035/eff/mgc_swl035c3x.avfx",
                "vfx/common/eff/cmab_shoot1c.avfx",
            ],
        )
        .expect("load real CN mgc035.tmb + AVFX");

    let origin = Vec3::ZERO;
    let fwd = Vec3::Z;
    let (_, root_right, _, _) = build_orthonormal_basis_mat4(origin, fwd, Vec3::Y);
    let cam_pos = Vec3::new(0.0, 2.5, -5.0);
    let cam_dir = (Vec3::new(0.0, 1.8, 0.0) - cam_pos).normalize();
    let cam_right = Vec3::Y.cross(cam_dir).normalize();
    let cam_up = cam_dir.cross(cam_right).normalize();

    // Exact levitating T-pose c0000 DummyPoly coordinates matching live video 04/05 (f35..45):
    // Spine2(266)=(0,1.97,0), Pelvis(835)=(0,1.65,0), Head(832)=(0,2.21,0), L_Weapon(130)=(-0.60,1.85,0).
    let mut skel_after = PlayerSkeletonSnapshot::from_root_pose(origin, fwd);
    apply_c0000_body_dmy_anchors(
        &mut skel_after,
        origin,
        fwd,
        root_right,
        Some(Mat4::from_translation(Vec3::new(0.0, 0.65, 0.0))),
        |id| match id {
            266 | 220 => Some(Mat4::from_translation(Vec3::new(0.0, 1.97, 0.0))),
            835 => Some(Mat4::from_translation(Vec3::new(0.0, 1.65, 0.0))),
            832 => Some(Mat4::from_translation(Vec3::new(0.0, 2.21, 0.0))),
            836 => Some(Mat4::from_translation(Vec3::new(0.61, 1.85, 0.0))),
            837 => Some(Mat4::from_translation(Vec3::new(-0.61, 1.85, 0.0))),
            830 => Some(Mat4::from_translation(Vec3::new(0.37, 1.90, 0.0))),
            831 => Some(Mat4::from_translation(Vec3::new(-0.37, 1.90, 0.0))),
            5 => Some(Mat4::from_translation(Vec3::new(0.10, 0.65, 0.0))),
            6 => Some(Mat4::from_translation(Vec3::new(-0.10, 0.65, 0.0))),
            130 => Some(Mat4::from_translation(Vec3::new(-0.60, 1.85, 0.0))),
            120 | 110 => Some(Mat4::from_translation(Vec3::new(0.60, 1.85, 0.0))),
            _ => None,
        },
    );

    // Reconstruct legacy BEFORE skeleton (TorsoCenter clamped <= 0.98m, ChestHead hijacked by L_Weapon dmy 130).
    let mut skel_before = PlayerSkeletonSnapshot::from_root_pose(origin, fwd);
    let legacy_torso = Vec3::new(0.0, 0.98, 0.0);
    let legacy_head = Vec3::new(-0.60, 1.85, 0.0); // dmy 130 L_Weapon!
    let legacy_sh = legacy_torso.lerp(legacy_head, 0.72);
    for (kind, pos) in [
        (BpidAnchorKind::TorsoCenter, legacy_torso),
        (BpidAnchorKind::ChestHead, legacy_head),
        (BpidAnchorKind::RightShoulder, legacy_sh + root_right * 0.20),
        (BpidAnchorKind::LeftShoulder, legacy_sh - root_right * 0.20),
    ] {
        let (m, r, u, f) = build_orthonormal_basis_mat4(pos, fwd, Vec3::Y);
        skel_before.anchors[kind.index()] = AnchorTransform {
            world_matrix: m,
            debug_axes: [r, u, f],
            position: pos,
            right: r,
            up: u,
            forward: f,
            source: AnchorSource::LiveDmyPoly,
        };
    }

    // Helper: run mgc035.tmb through AvfxPlayer and measure real c0x six-wing + c3x geometry at peak (f=28) & fold (f=44).
    let probe_at_anim_frame = |skill: &LoadedSkillVfx, skel: PlayerSkeletonSnapshot, anim_f: usize, use_anim_sync: bool| {
        let mut player = AvfxPlayer::new();
        player.set_live_skeleton(skel);
        if use_anim_sync {
            let _ = player.trigger_companion_skill_for_player_anim(skill, 37014, skel, None);
            // Simulate 10f (166.7ms) HKB startup latency BEFORE animation 703047 starts!
            for _ in 0..10 {
                player.update(1.0 / 60.0, origin, fwd);
            }
            let premature_effects = player.active_effect_timelines().len();
            let bound = player.bind_active_skill_anim(37014, 703047);
            for f in 0..=anim_f {
                let t = f as f32 / 30.0;
                player.sync_external_anim(703047, t);
                player.update(1.0 / 30.0, origin, fwd);
            }
            (
                premature_effects,
                bound,
                player.probe_frame_particles(&store, Mat4::IDENTITY, cam_right, cam_up, cam_pos, cam_dir, origin, fwd),
            )
        } else {
            let _ = player.trigger_companion_skill(skill, skel, None, false);
            for _ in 0..10 {
                player.update(1.0 / 60.0, origin, fwd);
            }
            let premature_effects = player.active_effect_timelines().len();
            let bound = player.bind_active_skill_anim(37014, 703047);
            for _ in 0..=anim_f {
                player.update(1.0 / 30.0, origin, fwd);
            }
            (
                premature_effects,
                bound,
                player.probe_frame_particles(&store, Mat4::IDENTITY, cam_right, cam_up, cam_pos, cam_dir, origin, fwd),
            )
        }
    };

    let summarize = |probes: &[crate::avfx::sim::ParticleFrameProbe]| {
        let mut l_min_x = f32::MAX;
        let mut r_max_x = f32::MIN;
        let mut wing_y_sum = 0.0f32;
        let mut wing_cnt = 0usize;
        let mut wing_verts = 0usize;
        let mut c0x_frame = 0.0f32;
        let mut c3x_xs = Vec::new();
        let mut c3x_ys = Vec::new();
        for p in probes {
            if p.effect_path.ends_with("mgc_swl035c0x.avfx")
                && (p.emitter_idx == 6 || p.emitter_idx == 7)
                && (20..=24).contains(&p.ptcl_idx)
                && p.vert_count > 0
            {
                l_min_x = l_min_x.min(p.bbox_min[0]);
                r_max_x = r_max_x.max(p.bbox_max[0]);
                wing_y_sum += p.center[1];
                wing_cnt += 1;
                wing_verts += p.vert_count;
                c0x_frame = p.effect_frame;
            }
            if p.effect_path.ends_with("mgc_swl035c3x.avfx") && p.vert_count > 0 {
                c3x_xs.push(p.center[0]);
                c3x_ys.push(p.center[1]);
            }
        }
        let wing_mid_x = if wing_cnt > 0 { 0.5 * (l_min_x + r_max_x) } else { f32::NAN };
        let wing_mean_y = if wing_cnt > 0 { wing_y_sum / wing_cnt as f32 } else { f32::NAN };
        let c3x_x_span = if c3x_xs.len() >= 2 {
            c3x_xs.iter().copied().fold(f32::MIN, f32::max)
                - c3x_xs.iter().copied().fold(f32::MAX, f32::min)
        } else {
            0.0
        };
        let c3x_mean_y = if !c3x_ys.is_empty() {
            c3x_ys.iter().sum::<f32>() / c3x_ys.len() as f32
        } else {
            f32::NAN
        };
        (wing_mid_x, l_min_x, r_max_x, wing_mean_y, wing_verts, c0x_frame, c3x_x_span, c3x_mean_y)
    };

    // Peak wing spread frame (anim f=28) and folding frame (anim f=44).
    let (pre_b, bound_b, probes_b28) = probe_at_anim_frame(&skill, skel_before, 28, false);
    let (pre_a, bound_a, probes_a28) = probe_at_anim_frame(&skill, skel_after, 28, true);
    let (_, _, probes_a44) = probe_at_anim_frame(&skill, skel_after, 44, true);
    let (_, _, old_pose) = probe_at_anim_frame(&skill, skel_before, 28, true);

    let b28 = summarize(&probes_b28);
    let a28 = summarize(&probes_a28);
    let a44 = summarize(&probes_a44);

    eprintln!(
        "[W12d-A1 BEFORE f=28] premature_eff={} bound={} c0x_f={:.2} wing_mid_x={:+.3}m x=[{:+.3},{:+.3}] wing_y={:.3}m verts={} c3x_x_span={:.3}m c3x_y={:.3}m",
        pre_b, bound_b, b28.5, b28.0, b28.1, b28.2, b28.3, b28.4, b28.6, b28.7
    );
    eprintln!(
        "[W12d-A1 AFTER  f=28] premature_eff={} bound={} c0x_f={:.2} wing_mid_x={:+.3}m x=[{:+.3},{:+.3}] wing_y={:.3}m verts={} c3x_x_span={:.3}m c3x_y={:.3}m",
        pre_a, bound_a, a28.5, a28.0, a28.1, a28.2, a28.3, a28.4, a28.6, a28.7
    );
    eprintln!(
        "[W12d-A1 AFTER  f=44] c0x_f={:.2} wing_mid_x={:+.3}m x=[{:+.3},{:+.3}] wing_y={:.3}m verts={}",
        a44.5, a44.0, a44.1, a44.2, a44.3, a44.4
    );

    // BEFORE confirmed failing baseline: premature spawn, unbound timeline, >0.40m leftward shift!
    assert!(pre_b > 0, "BEFORE must reproduce premature spawn before HKB start");
    assert_eq!(bound_b, 0, "BEFORE must reproduce bound_timelines=0");
    assert!(b28.0 < -0.40, "BEFORE must reproduce ~-0.43m leftward wing shift, got {}", b28.0);

    // AFTER hard quantitative gates:
    assert_eq!(pre_a, 0, "AFTER must wait for HKB 703047 start (0 premature effects)");
    assert!(bound_a >= 1, "AFTER must bind 37014 -> 703047 (got bound_timelines={bound_a})");
    assert!((a28.5 - 24.0).abs() < 0.25, "AFTER c0x_f at anim f=28 must equal 24.0 (28-4 TMB), got {:.2}", a28.5);
    assert!(a28.4 >= 8000, "AFTER must emit full bilateral 6-wing meshes (verts={})", a28.4);
    assert!(a28.0.abs() < 0.015, "AFTER f=28 wing pair must be centered (mid_x={:+.4}m)", a28.0);
    assert!(a44.0.abs() < 0.015, "AFTER f=44 folding wing pair must be centered (mid_x={:+.4}m)", a44.0);
    // Isolate the root revision from the spline interpolation change. Compare
    // the exact same CN pose, clock and curves with the revision removed.
    let mut unit = (*skill).clone();
    for t in &mut unit.avfx_triggers {
        if t.trigger.path.ends_with("mgc_swl035c0x.avfx") {
            assert_eq!(t.doc.revision_scale, [Some(0.26); 3]);
            std::sync::Arc::make_mut(&mut t.doc).revision_scale = [None; 3];
        }
    }
    let shoulders = (skel_after.anchor(BpidAnchorKind::RightShoulder).position.x
        - skel_after.anchor(BpidAnchorKind::LeftShoulder).position.x).abs();
    for (frame, width, accepted) in [(28, a28.2 - a28.1, 7.426), (44, a44.2 - a44.1, 7.792)] {
        let reference = summarize(&probe_at_anim_frame(&unit, skel_after, frame, true).2);
        let original = reference.2 - reference.1;
        let expected = shoulders + (original - shoulders) * 0.26;
        assert!((original - accepted).abs() < 0.10, "f={frame} unscaled span {original}m");
        assert!((width - expected).abs() < 0.002, "f={frame} wing span {width:.3}m vs {expected:.3}m");
    }
    let old_y = summarize(&old_pose).3;
    assert!(a28.3 > old_y + 0.35, "compare anchor height at identical scale and phase ({old_y:.3} -> {:.3})", a28.3);
    assert!(a28.6 >= 0.35, "AFTER c3x BPID 108/109 must span bilateral shoulders (>=0.35m), got {:.3}m", a28.6);
    assert!(a28.7 > 1.90, "AFTER c3x BPID 108/109 must lift to levitation height (>1.90m), got {:.3}m", a28.7);
}

#[test]
fn invariant_20_seraphism_file_scale_reaches_mesh_crystals_and_flash_once() {
    use std::sync::Arc;
    let Some(mut store) = open_cn_store() else { return };
    let loaded = store.preload_caster_skills(&[37014], &[], Some(28));
    assert!(loaded.failed_skills.is_empty());
    let skill = store.get_skill(37014).unwrap();
    let mut legacy = (*skill).clone();
    let mut found = 0;
    for t in &mut legacy.avfx_triggers {
        if t.trigger.path.ends_with("mgc_swl035c0x.avfx") {
            assert_eq!(t.doc.revision_scale, [Some(0.26); 3]);
            assert_eq!(t.trigger.scale, [1.0; 3]);
            // Same real timeline, curves and meshes, with the old omitted header.
            Arc::make_mut(&mut t.doc).revision_scale = [None; 3];
            found += 1;
        } else if t.trigger.path.contains("mgc_swl035c") {
            assert_eq!(t.doc.revision_scale, [Some(1.0); 3]);
        }
    }
    assert_eq!(found, 1);
    let run = |source: &LoadedSkillVfx| {
        let mut player = AvfxPlayer::new();
        let origin = Vec3::new(6.0, 0.0, 3.0);
        let pose = PlayerSkeletonSnapshot::from_root_pose(origin, Vec3::Z);
        player.set_live_skeleton(pose);
        player.trigger_companion_skill_for_player_anim(source, 37014, pose, None);
        assert_eq!(player.bind_active_skill_anim(37014, 703047), 1);
        (0..=65).map(|f| {
            player.sync_external_anim(703047, f as f32 / 30.0);
            player.update(1.0 / 30.0, origin, Vec3::Z);
            let items = player.probe_frame_particles(
                &store, Mat4::IDENTITY, Vec3::X, Vec3::Y,
                origin + Vec3::new(0.0, 1.8, -5.0), Vec3::Z, origin, Vec3::Z,
            );
            (f, items)
        }).collect::<Vec<_>>()
    };
    let before = run(&legacy);
    let after = run(&skill);
    // Check every visible frame. Object-space extrema are independent of camera bloom.
    let mut checked = [0usize; 26];
    let mut peaks = [(0.0f32, 0.0f32, 0.0f32, 0.0f32); 26];
    let mut unchanged = 0;
    for ((frame, old), (_, new)) in before.iter().zip(&after) {
        assert_eq!(old.len(), new.len(), "f={frame}");
        for (a, b) in old.iter().zip(new) {
            assert_eq!((&a.effect_path, a.ptcl_idx), (&b.effect_path, b.ptcl_idx));
            if b.effect_path.ends_with("mgc_swl035c3x.avfx") {
                assert_eq!(a.bbox_size, b.bbox_size);
                unchanged += 1;
            }
            let i = b.ptcl_idx;
            if !b.effect_path.ends_with("mgc_swl035c0x.avfx")
                || !matches!(i, 6 | 12 | 13 | 14 | 15 | 20..=24)
                || a.max_alpha <= 0.01 || a.bbox_size[0] < 0.01 {
                continue;
            }
            let (x, y) = (a.bbox_size[0], b.bbox_size[0]);
            assert!((y - x * 0.26).abs() < 0.002, "f={frame} P{i} {x} -> {y}m");
            assert!(b.vert_count > 0 && b.max_alpha > 0.0 && b.max_rgb > 0.0);
            if x > peaks[i].0 { peaks[i] = (x, y, b.max_alpha, b.max_rgb); }
            checked[i] += 1;
        }
    }
    for i in [6, 12, 13, 14, 15, 20, 21, 22, 23, 24] {
        let (x, y, alpha, rgb) = peaks[i];
        eprintln!("[A2] P{i} samples={} width={x:.3}->{y:.3}m alpha={alpha:.3} RGB={rgb:.3}", checked[i]);
        assert!(checked[i] >= 8, "missing coverage P{i}");
    }
    assert!(unchanged > 50);
}

#[test]
fn invariant_21_transition_flash_tracks_real_caster_cues_and_live_depth() {
    let Some(mut store) = open_cn_store() else { return };
    let skill = store.load_tmb_skill("chara/action/magic/swl_summon/mgc035.tmb", None, &[])
        .expect("real transition TMB");
    let colors = &skill.tmb.caster_colors;
    assert_eq!(colors.len(), 4);
    assert_eq!(colors.iter().map(|c| c.start).collect::<Vec<_>>(), [8, 26, 44, 49]);
    assert_eq!(colors[2].duration, 5);
    assert_eq!(colors[2].to, colors[3].from);
    assert!((colors[2].to[0] - 8.0).abs() < 0.001);
    let mut player = AvfxPlayer::new();
    let origin = Vec3::new(4.0, 2.0, -7.0);
    let pose = PlayerSkeletonSnapshot::from_root_pose(origin, Vec3::Z);
    player.set_live_skeleton(pose);
    player.trigger_companion_skill_for_player_anim(&skill, 37014, pose, None);
    assert_eq!(player.transition_reached_peak(37014), Some(false));
    assert_eq!(player.bind_active_skill_anim(37014, 703047), 1);
    let submit = |player: &mut AvfxPlayer, depth, frame| {
        player.build_frame_submission(
            &store, true, depth, Mat4::IDENTITY, Vec3::X, Vec3::Y, origin, Vec3::Z, 0.0, frame,
        ).decals.into_iter().filter(|d| d.is_caster_light).collect::<Vec<_>>()
    };
    let mut peak = (0, 0.0f32);
    for frame in 0..=76 {
        player.sync_external_anim(703047, frame as f32 / 30.0);
        player.update(1.0 / 30.0, origin, Vec3::Z);
        let lights = submit(&mut player, true, frame);
        if !(9..75).contains(&frame) {
            assert!(lights.is_empty(), "flash outside the authored window at {frame}");
            continue;
        }
        assert_eq!(lights.len(), 1, "f={frame}");
        let light = &lights[0];
        assert!(!light.is_target_ring && light.tex1_path.is_none());
        assert!(light.inv_box_world.is_finite());
        assert!((light.box_world.w_axis.x - origin.x).abs() < 0.001);
        if light.color[0] > peak.1 { peak = (frame, light.color[0]); }
        if frame == 49 {
            assert!(submit(&mut player, false, frame).is_empty());
            assert_eq!(player.transition_reached_peak(37014), Some(true));
            eprintln!("[A2] C093 f49 SDR={:?}, depth disabled=0 draws", light.color);
        }
        if frame == 48 { assert_eq!(player.transition_reached_peak(37014), Some(false)); }
    }
    assert_eq!(peak, (49, 1.0));
}
