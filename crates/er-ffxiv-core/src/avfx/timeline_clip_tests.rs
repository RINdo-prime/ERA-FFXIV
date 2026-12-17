//! Real CN FFXIV asset regression tests for generic `TmLn.Clip` (`ULLP`/`KILL`/`END`/`TRG`)
//! execution, preserved native emitter lifetimes during cast loops, and per-axis `UvSt`
//! dual-clock evaluation (Invariant #22).

use std::path::Path;

use glam::{Mat4, Vec3};

use super::*;
use crate::ffxiv_assets::DEFAULT_FFXIV_ROOT;

fn open_cn_store() -> Option<AvfxAssetStore> {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        if std::env::var("ERA_REQUIRE_LOCAL_ASSETS").as_deref() == Ok("1") {
            panic!("ERA_REQUIRE_LOCAL_ASSETS=1 but CN FFXIV SqPack missing at {DEFAULT_FFXIV_ROOT}");
        }
        return None;
    }
    Some(AvfxAssetStore::open(root).expect("open CN FFXIV SqPack"))
}

#[derive(Debug, Clone, Copy, Default)]
struct SwordSnapshot {
    alive: bool,
    age_frames: f32,
    continuous_age_frames: f32,
    mask_scroll_y: f32,
    emitted_uv2_y_mean: f32,
    verts: usize,
}

fn measure_sword_pair(
    player: &AvfxPlayer,
    store: &AvfxAssetStore,
    ptcl_indices: [usize; 2],
) -> SwordSnapshot {
    let probes = player.probe_frame_particles(
        store,
        Mat4::IDENTITY,
        Vec3::X,
        Vec3::Y,
        Vec3::new(0.0, 2.0, 4.0),
        Vec3::NEG_Z,
        Vec3::ZERO,
        Vec3::NEG_Z,
    );
    let verts: usize = probes
        .iter()
        .filter(|pr| ptcl_indices.contains(&pr.ptcl_idx))
        .map(|pr| pr.vert_count)
        .sum();

    let mut alive = false;
    let mut age_frames = 0.0f32;
    let mut continuous_age_frames = 0.0f32;
    let mut mask_scroll_y = f32::NAN;
    let mut uv2_sum = 0.0f32;
    let mut uv2_cnt = 0usize;

    for eff in &player.effects {
        for em in &eff.emitters {
            for p in &em.particles {
                if !ptcl_indices.contains(&p.ptcl_idx) {
                    continue;
                }
                alive = true;
                age_frames = p.age_frames;
                continuous_age_frames = p.continuous_age_frames;
                if let Some(pt) = eff.doc.particles.get(p.ptcl_idx) {
                    if let Some(uv2) = pt.uv_sets.get(pt.tc2.uv_set_idx) {
                        let scr = uv2.scroll.evaluate_dual_clock_with_rand(
                            p.age_frames,
                            p.continuous_age_frames,
                            [0.0, 0.0],
                            p.rand_uv_scr,
                        );
                        mask_scroll_y = scr[1];
                        // Sample representative centered UV `[0.0, 0.0]` through exact production UV transform.
                        let transformed = transform_uv_dual_clock_with_rand(
                            [0.0, 0.0],
                            Some(uv2),
                            p.age_frames,
                            p.continuous_age_frames,
                            p.rand_uv_scl,
                            p.rand_uv_scr,
                        );
                        uv2_sum += transformed[1];
                        uv2_cnt += 1;
                    }
                }
            }
        }
    }
    SwordSnapshot {
        alive,
        age_frames,
        continuous_age_frames,
        mask_scroll_y,
        emitted_uv2_y_mean: if uv2_cnt > 0 { uv2_sum / uv2_cnt as f32 } else { 0.0 },
        verts,
    }
}

#[test]
fn w12d_r2_tendo_cast_three_swords_follow_native_ullp_kill_end_and_dual_clock_uv() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    const CAST_CACHE_ID: u32 = 907_871;
    let skill = store
        .load_direct_avfx(CAST_CACHE_ID, "vfx/common/eff/mgc_2kt011c0x.avfx", "Tendo Cast")
        .expect("load vfx/common/eff/mgc_2kt011c0x.avfx");
    let doc = &skill.avfx_triggers[0].doc;

    // 1. Verify binary TmLn.Clip & Item.ClNo parsing against real CN bytes.
    assert_eq!(
        doc.timelines[1].clips,
        vec![
            AvfxTimelineClip::UnlockLoop,
            AvfxTimelineClip::Kill { fade_frames: 8.0 },
            AvfxTimelineClip::End,
        ],
        "mgc_2kt011c0x TmLn[1] must parse ULLP, KILL(8f), END"
    );
    assert_eq!(
        doc.timelines[2].clips,
        vec![
            AvfxTimelineClip::UnlockLoop,
            AvfxTimelineClip::Kill { fade_frames: 10.0 },
            AvfxTimelineClip::End,
        ],
        "mgc_2kt011c0x TmLn[2] must parse ULLP, KILL(10f), END"
    );
    assert!(doc.timelines[1].has_unlock_loop());
    assert!(doc.timelines[1].immediate_kill_fade_frames().is_none());
    assert_eq!(doc.timelines[2].immediate_kill_fade_frames(), Some(10.0));

    // 2. Run 39-frame cast hold -> complete_skill_casts -> step +75 frames.
    let mut player = AvfxPlayer::new();
    let skel = PlayerSkeletonSnapshot::from_root_pose(Vec3::ZERO, Vec3::NEG_Z);
    player.set_live_skeleton(skel);
    player.trigger_cast_skill(&skill, Vec3::ZERO, Vec3::NEG_Z);
    for _ in 0..39 {
        player.update(1.0 / 30.0, Vec3::ZERO, Vec3::NEG_Z);
    }

    // Verify Emit[8/9/10] preserved their exact native life_frames (31/41/51) through cast looping!
    let mut em_lives: Vec<(usize, f32)> = player.effects[0]
        .emitters
        .iter()
        .filter(|em| matches!(em.emit_idx, 8 | 9 | 10))
        .map(|em| (em.emit_idx, em.life_frames))
        .collect();
    em_lives.sort_by_key(|&(idx, _)| idx);
    assert_eq!(
        em_lives,
        vec![(8, 31.0), (9, 41.0), (10, 51.0)],
        "looping cast emitters Emit[8/9/10] must preserve native life_frames 31/41/51 (never overwritten to age+30)"
    );

    player.complete_skill_casts(CAST_CACHE_ID);
    let sword_pairs = [[20usize, 23], [21, 24], [22, 25]];
    let mut snaps: Vec<(usize, [SwordSnapshot; 3], AvfxSimStats)> = Vec::new();
    let sample_offsets = [0usize, 8, 18, 28, 70, 75];

    for offset in 0..=75usize {
        if offset > 0 {
            player.update(1.0 / 30.0, Vec3::ZERO, Vec3::NEG_Z);
        }
        if sample_offsets.contains(&offset) {
            let s = [
                measure_sword_pair(&player, &store, sword_pairs[0]),
                measure_sword_pair(&player, &store, sword_pairs[1]),
                measure_sword_pair(&player, &store, sword_pairs[2]),
            ];
            let st = player.stats();
            println!(
                "TENDO_AFTER +{offset:02}f | S1(alive={} age={:.1}/{:.1} scrY={:.3} uv2y={:.3} v={}) | S2(alive={} age={:.1}/{:.1} scrY={:.3} uv2y={:.3} v={}) | S3(alive={} age={:.1}/{:.1} scrY={:.3} uv2y={:.3} v={}) | eff={} ptcl={}",
                s[0].alive, s[0].age_frames, s[0].continuous_age_frames, s[0].mask_scroll_y, s[0].emitted_uv2_y_mean, s[0].verts,
                s[1].alive, s[1].age_frames, s[1].continuous_age_frames, s[1].mask_scroll_y, s[1].emitted_uv2_y_mean, s[1].verts,
                s[2].alive, s[2].age_frames, s[2].continuous_age_frames, s[2].mask_scroll_y, s[2].emitted_uv2_y_mean, s[2].verts,
                st.active_effects, st.active_particles
            );
            snaps.push((offset, s, st));
        }
    }

    let get_snap = |off: usize| snaps.iter().find(|x| x.0 == off).unwrap();

    // +0f: all 3 swords alive, full mask visibility (scrY > 0.90, uv2.y > 0.90), full vertex counts!
    let (_, s0, _) = get_snap(0);
    for (si, sw) in s0.iter().enumerate() {
        assert!(sw.alive, "Sword {} must be alive at +0f", si + 1);
        assert!(
            sw.mask_scroll_y > 0.90 && sw.emitted_uv2_y_mean > 0.90,
            "Sword {} must be fully revealed at +0f (scrY={:.3}, uv2y={:.3})",
            si + 1, sw.mask_scroll_y, sw.emitted_uv2_y_mean
        );
        assert!(
            sw.verts >= 2700,
            "Sword {} must emit full LightModel+Model vertices at +0f, got {}",
            si + 1, sw.verts
        );
    }

    // +8f: all 3 swords STILL alive with full geometry (NOT killed at +5f like old 140ms wind_down!).
    let (_, s8, _) = get_snap(8);
    for (si, sw) in s8.iter().enumerate() {
        assert!(sw.alive && sw.verts >= 2700, "Sword {} must stay alive at +8f, got {sw:?}", si + 1);
    }
    assert!(s8[1].mask_scroll_y > 0.90 && s8[2].mask_scroll_y > 0.90, "Swords 2 & 3 stay full at +8f");

    // +18f: Sword 1 erased by mask (scrY < -0.35), Swords 2 & 3 still clearly visible!
    let (_, s18, _) = get_snap(18);
    assert!(
        !s18[0].alive || s18[0].mask_scroll_y < -0.35,
        "Sword 1 must be wiped out by +18f, got {:?}", s18[0]
    );
    assert!(
        s18[1].alive && s18[1].mask_scroll_y > 0.0 && s18[1].verts >= 2700,
        "Sword 2 must remain visible at +18f, got {:?}", s18[1]
    );
    assert!(
        s18[2].alive && s18[2].mask_scroll_y > 0.90 && s18[2].verts >= 2700,
        "Sword 3 must remain full at +18f, got {:?}", s18[2]
    );

    // +28f: Swords 1 & 2 wiped out, ONLY Sword 3 remains visible!
    let (_, s28, _) = get_snap(28);
    assert!(!s28[0].alive || s28[0].mask_scroll_y < -0.35, "Sword 1 erased at +28f");
    assert!(!s28[1].alive || s28[1].mask_scroll_y < -0.35, "Sword 2 erased at +28f");
    assert!(
        s28[2].alive && s28[2].mask_scroll_y > 0.0 && s28[2].verts >= 2700,
        "Sword 3 must remain visible at +28f, got {:?}", s28[2]
    );

    // +70f: KILL(8f)@60f + END@70f completely clears ALL emitters & particles (including Life=-1 Ptcl[11])!
    let (_, _, st70) = get_snap(70);
    assert_eq!(
        st70.active_effects, 0,
        "all effects (including Life=-1 Emit[1]/Ptcl[11]) must clear by +70f, got {st70:?}"
    );
    assert_eq!(st70.active_particles, 0);

    // 3. Cancel test (`cancel_skill_casts`): Trgr[1] -> TmLn[2] (`KILL(10f)@0`, `END@15`) clears within +15f!
    let mut p_cancel = AvfxPlayer::new();
    p_cancel.set_live_skeleton(skel);
    p_cancel.trigger_cast_skill(&skill, Vec3::ZERO, Vec3::NEG_Z);
    for _ in 0..39 {
        p_cancel.update(1.0 / 30.0, Vec3::ZERO, Vec3::NEG_Z);
    }
    p_cancel.cancel_skill_casts(CAST_CACHE_ID);
    for _ in 0..15 {
        p_cancel.update(1.0 / 30.0, Vec3::ZERO, Vec3::NEG_Z);
    }
    assert_eq!(
        p_cancel.stats().active_effects,
        0,
        "cancel_skill_casts on mgc_2kt011c0x must clear cleanly via Trgr[1] within +15f"
    );
}

#[test]
fn w12d_r2_cross_job_cast_clips_bvpo2_scroll_and_self_trigger_trg() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let skel = PlayerSkeletonSnapshot::from_root_pose(Vec3::ZERO, Vec3::NEG_Z);

    // 1. Red Mage cast (`cmrd_castx0h.avfx`): KILL(10f)@0 immediate exit + BvPo=2 monotonic UV scroll.
    const RDM_CAST_ID: u32 = 907_503;
    let rdm = store
        .load_direct_avfx(RDM_CAST_ID, "vfx/common/eff/cmrd_castx0h.avfx", "RDM Cast")
        .expect("load cmrd_castx0h.avfx");
    assert_eq!(
        rdm.avfx_triggers[0].doc.timelines[1].immediate_kill_fade_frames(),
        Some(10.0)
    );
    let mut p_rdm = AvfxPlayer::new();
    p_rdm.set_live_skeleton(skel);
    p_rdm.trigger_cast_skill(&rdm, Vec3::ZERO, Vec3::NEG_Z);
    let mut prev_scroll_y: Option<f32> = None;
    let mut mono_checks = 0usize;
    for f in 1..=60 {
        p_rdm.update(1.0 / 30.0, Vec3::ZERO, Vec3::NEG_Z);
        if f >= 25 {
            if let Some(p8) = p_rdm.effects.iter()
                .flat_map(|e| e.emitters.iter())
                .flat_map(|em| em.particles.iter())
                .find(|p| p.ptcl_idx == 8)
            {
                let uv0 = &rdm.avfx_triggers[0].doc.particles[8].uv_sets[0];
                let scr = uv0.scroll.evaluate_dual_clock(p8.age_frames, p8.continuous_age_frames, [0.0, 0.0]);
                if let Some(prev) = prev_scroll_y {
                    assert!(
                        scr[1] < prev,
                        "cmrd_castx0h Ptcl[8] BvPo=2 scroll Y must decrease monotonically across Lp=[20,30] wrap (f={f}: {prev} -> {})",
                        scr[1]
                    );
                    mono_checks += 1;
                }
                prev_scroll_y = Some(scr[1]);
            }
        }
    }
    assert!(mono_checks >= 20, "must observe >= 20 monotonic BvPo=2 scroll frames, got {mono_checks}");
    p_rdm.complete_skill_casts(RDM_CAST_ID);
    for _ in 0..12 {
        p_rdm.update(1.0 / 30.0, Vec3::ZERO, Vec3::NEG_Z);
    }
    assert_eq!(
        p_rdm.stats().active_effects,
        0,
        "cmrd_castx0h KILL(10f)@0 must completely exit within 12 frames"
    );

    // 2. Scholar cast (`cmcs_castx1m.avfx`): dual-clock UvSt preserves BvPo=2 flow & BvPo=0 clamp,
    //    complete_skill_casts exits cleanly and cancel_skill_casts clears rapidly.
    const SCH_CAST_ID: u32 = 907_504;
    let sch = store
        .load_direct_avfx(SCH_CAST_ID, "vfx/common/eff/cmcs_castx1m.avfx", "SCH Cast")
        .expect("load cmcs_castx1m.avfx");
    assert!(sch.avfx_triggers[0].doc.timelines[1].has_unlock_loop());
    let mut p_sch = AvfxPlayer::new();
    p_sch.set_live_skeleton(skel);
    p_sch.trigger_cast_skill(&sch, Vec3::ZERO, Vec3::NEG_Z);
    for _ in 0..45 {
        p_sch.update(1.0 / 30.0, Vec3::ZERO, Vec3::NEG_Z);
    }
    // Check Ptcl[2]: UvSt[0].Scr.Y has BvPo=2 (continuous > 1.0), UvSt[1].Scr.Y has BvPo=0 (pinned to age < 30 -> < 0.65).
    let p2 = p_sch.effects.iter()
        .flat_map(|e| e.emitters.iter())
        .flat_map(|em| em.particles.iter())
        .find(|p| p.ptcl_idx == 2)
        .expect("cmcs_castx1m Ptcl[2] active at f=45");
    let pt2_def = &sch.avfx_triggers[0].doc.particles[2];
    let flow_scr = pt2_def.uv_sets[0].scroll.evaluate_dual_clock(p2.age_frames, p2.continuous_age_frames, [0.0, 0.0]);
    let mask_scr = pt2_def.uv_sets[1].scroll.evaluate_dual_clock(p2.age_frames, p2.continuous_age_frames, [0.0, 0.0]);
    assert!(flow_scr[1] > 1.2, "cmcs_castx1m Ptcl[2] BvPo=2 flow must advance monotonically, got {}", flow_scr[1]);
    assert!(mask_scr[1] < 0.70, "cmcs_castx1m Ptcl[2] BvPo=0 clamp must stay pinned to envelope age, got {}", mask_scr[1]);
    p_sch.complete_skill_casts(SCH_CAST_ID);
    for _ in 0..75 {
        p_sch.update(1.0 / 30.0, Vec3::ZERO, Vec3::NEG_Z);
    }
    assert_eq!(p_sch.stats().active_effects, 0, "cmcs_castx1m must clear cleanly after ULLP + KILL@70f");

    // 3. Tendo Kaeshi (`mgc_2kt013c4x.avfx`): self-triggering `TRG(0)@18f` fires `TmLn[1]` & spawns `Emit[4]`,
    //    then `KILL(8f)@60f` + `END@70f` clears completely without recursion.
    const KAESHI_ID: u32 = 936_968;
    let kaeshi = store
        .load_direct_avfx(
            KAESHI_ID,
            "vfx/action/mgc_2kt_013/eff/mgc_2kt013c4x.avfx",
            "Tendo Kaeshi",
        )
        .expect("load vfx/action/mgc_2kt_013/eff/mgc_2kt013c4x.avfx");
    assert_eq!(
        kaeshi.avfx_triggers[0].doc.timelines[0].clips,
        vec![AvfxTimelineClip::Trigger { trigger_idx: 0 }]
    );
    let mut p_kaeshi = AvfxPlayer::new();
    p_kaeshi.set_live_skeleton(skel);
    p_kaeshi.trigger_skill(&kaeshi, Vec3::ZERO, Vec3::NEG_Z);
    for _ in 0..17 {
        p_kaeshi.update(1.0 / 30.0, Vec3::ZERO, Vec3::NEG_Z);
    }
    assert!(
        p_kaeshi.effects.iter().all(|e| e.extra_triggered_timelines.is_empty()),
        "mgc_2kt013c4x must not fire TRG(0) before f=18"
    );
    let mut saw_emit4 = false;
    for _ in 17..=25 {
        p_kaeshi.update(1.0 / 30.0, Vec3::ZERO, Vec3::NEG_Z);
        if p_kaeshi.effects.iter().any(|e| e.emitters.iter().any(|em| em.emit_idx == 4)) {
            saw_emit4 = true;
        }
    }
    assert!(
        p_kaeshi.effects.iter().any(|e| e.extra_triggered_timelines.iter().any(|&(tl, _)| tl == 1)),
        "mgc_2kt013c4x TRG(0)@18f must trigger TmLn[1]"
    );
    assert!(saw_emit4, "mgc_2kt013c4x TmLn[1] must spawn Emit[4] after TRG(0)@18f");
    for _ in 26..=95 {
        p_kaeshi.update(1.0 / 30.0, Vec3::ZERO, Vec3::NEG_Z);
    }
    assert_eq!(
        p_kaeshi.stats().active_effects,
        0,
        "mgc_2kt013c4x must terminate cleanly via TmLn[1] KILL@60f + END@70f"
    );
}
