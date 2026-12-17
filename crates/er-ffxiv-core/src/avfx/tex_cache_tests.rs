//! Regression tests for Invariant #16:
//! 1. Real CN SqPack 3-job (Scholar + Samurai + Red Mage) `.atex` union reconciliation (`>2044` vs `8188`).
//! 2. Frame-safe LRU slot recycling (`last_used_frame + 8 < current_frame`) & deferred resource retirement,
//!    plus `AvfxPlayer` feedback reconciliation (zero permanent-blindness deadlock).
//! 3. Geometry & Decal material slot resolution: native `None` -> `Untex`, declared `Some(unloaded)` -> skip draw.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::avfx::loader::AvfxAssetStore;
use crate::avfx::renderer::{
    resolve_geom_batch_routing, resolve_geom_batch_routing_with_td, resolve_material_slots,
    GeomShaderTier, MaterialSlotResolution, UvAddressMode,
};
use crate::avfx::sim::AvfxPlayer;
use crate::avfx::tex_cache::{
    SlotAcquireDecision, SrvSlotPool, AVFX_TEX_SLOT_CAPACITY, AVFX_TEX_SLOT_END, DEPTH_SRV_SLOT,
    FIRST_AVFX_TEX_SLOT, GPU_RETIRE_FRAME_LAG, MAX_SRV_SLOTS, WHITE_SRV_SLOT,
};
use crate::ffxiv_assets::DEFAULT_FFXIV_ROOT;

const LEGACY_AVFX_TEX_CAPACITY: usize = 2044;

/// Complete 36 enabled W12b Scholar Action IDs (including Healer LB1/2/3: 206, 207, 4247).
const SCHOLAR_ACTION_IDS: [u32; 36] = [
    17869, 3584, 7435, 16541, 25865, 17870, 17864, 17865, 16540, 16539, 25866, 7436, 37012, 166,
    167, 189, 3583, 188, 7434, 190, 185, 186, 37013, 16542, 3585, 3586, 25867, 25868, 3587, 7561,
    7562, 7559, 7568, 206, 207, 4247,
];

/// Scholar skills with `cast_ms > 0` (`cast_media(id) = 700_000 + id`).
const SCHOLAR_CAST_IDS: [u32; 12] = [
    17869, 3584, 7435, 16541, 25865, 190, 185, 186, 37013, 206, 207, 4247,
];

/// Complete 46 Samurai Action IDs (including Melee LB1/2/3: 200, 201, 7861).
const SAMURAI_ACTION_IDS: [u32; 46] = [
    7477, 7478, 7481, 7479, 7482, 7480, 7483, 7484, 7485, 7489, 7488, 7487, 16484, 16485, 16486,
    7486, 7490, 7491, 7492, 7493, 7496, 16481, 16487, 7499, 16482, 7498, 7494, 25780, 25781, 25782,
    36962, 36963, 36964, 36965, 36966, 36967, 36968, 200, 201, 7861, 7541, 7542, 7546, 7548, 7549,
    7863,
];

const SAMURAI_CAST_ENTRIES: [(u32, u32, &str); 6] = [
    (7867, 7487, "居合术·雪月花蓄力"),
    (7868, 7488, "居合术·纳刀蓄力"),
    (7869, 7861, "极限技·生者必灭蓄力"),
    (7870, 25781, "奥义斩浪蓄力"),
    (7871, 36966, "天道雪月花蓄力"),
    (7872, 200, "近战极限技蓄力"),
];

/// Complete 54 Red Mage Action IDs (including 7527 魔回刺 & Caster LB1/2/3: 203, 204, 7862).
const REDMAGE_ACTION_IDS: [u32; 54] = [
    203, 204, 7503, 7504, 7505, 7506, 7507, 7509, 7510, 7511, 7512, 7513, 7514, 7515, 7516, 7517,
    7518, 7519, 7520, 7521, 7523, 7524, 7525, 7526, 7527, 7528, 7529, 7530, 7559, 7560, 7561, 7562,
    7862, 16524, 16525, 16526, 16527, 16528, 16529, 16530, 25855, 25856, 25857, 25858, 25880,
    37002, 37003, 37004, 37005, 37006, 37007, 45960, 45961, 45962,
];

const REDMAGE_CAST_ENTRIES: [(u32, u32, &str); 16] = [
    (7910, 7503, "摇荡系咏唱"),
    (7911, 7505, "赤闪雷系咏唱"),
    (40203, 203, "苍穹破碎蓄力"),
    (40204, 204, "星体风暴蓄力"),
    (47862, 7862, "赤红灾变蓄力"),
    (47507, 7507, "赤疾风"),
    (47509, 7509, "散碎"),
    (47510, 7510, "赤火炎"),
    (47511, 7511, "赤飞石"),
    (47514, 7514, "赤治疗"),
    (47523, 7523, "赤复活"),
    (56524, 16524, "赤震雷"),
    (56525, 16525, "赤烈风"),
    (56526, 16526, "冲击"),
    (65856, 25856, "赤暴风"),
    (65880, 25880, "催眠"),
];

#[test]
fn srv_slot_constants_align_cleanly_to_8192_heap() {
    assert_eq!(DEPTH_SRV_SLOT, 0);
    assert_eq!(WHITE_SRV_SLOT, 1);
    assert_eq!(FIRST_AVFX_TEX_SLOT, 2);
    assert_eq!(AVFX_TEX_SLOT_END, 8190);
    assert_eq!(MAX_SRV_SLOTS, 8192);
    assert_eq!(AVFX_TEX_SLOT_CAPACITY, 8188);
    assert_eq!(GPU_RETIRE_FRAME_LAG, 8);
    assert!(FIRST_AVFX_TEX_SLOT > WHITE_SRV_SLOT);
    assert!(AVFX_TEX_SLOT_END < MAX_SRV_SLOTS);
}

#[test]
fn cn_sqpack_three_job_tex_union_overflows_legacy_2044_and_fits_8188_with_zero_overflow() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }

    let mut store = AvfxAssetStore::open(root).expect("open CN FFXIV SqPack");
    let _ = store
        .preload_target_ring_assets()
        .expect("preload TargetRing assets");
    let _ = store.preload_omen_assets().expect("preload Omen assets");

    // 1. Scholar (same sequence as live hot-switch: SCH -> SAM -> RDM)
    let sch_casts: Vec<(u32, u32, &str)> = SCHOLAR_CAST_IDS
        .iter()
        .map(|&id| (700_000 + id, id, "sch_cast"))
        .collect();
    let sch_summary = store.preload_caster_skills(&SCHOLAR_ACTION_IDS, &sch_casts, Some(28));
    let _ = store.load_direct_avfx(799_188, "vfx/common/eff/abi_swl053g.avfx", "野战治疗阵穹顶");
    let sch_tex_count = store.cached_texture_count();

    // 2. Samurai
    let sam_summary = store.preload_skills(&SAMURAI_ACTION_IDS, &SAMURAI_CAST_ENTRIES);
    let sch_sam_tex_count = store.cached_texture_count();

    // 3. Red Mage
    let rdm_summary =
        store.preload_caster_skills(&REDMAGE_ACTION_IDS, &REDMAGE_CAST_ENTRIES, Some(35));
    let union_count = store.cached_texture_count();

    // Reproduce exact prewarm upload order (lexicographic per job hot-switch, matching `prewarm_store_textures`).
    let mut sch_paths: Vec<String> = Vec::new();
    let mut sam_paths: Vec<String> = Vec::new();
    let mut rdm_paths: Vec<String> = Vec::new();
    let mut all_paths_sorted: Vec<String> = store.all_textures().map(|(p, _)| p.clone()).collect();
    all_paths_sorted.sort();

    // Verify 7527 魔回刺 triggers (`2rp_ws05c0h/c1h/t0h.avfx`) and all its referenced `.atex` paths.
    let riposte = store
        .get_skill(7527)
        .expect("Red Mage 7527 魔回刺 must be loaded");
    let trigger_paths: Vec<&str> = riposte
        .avfx_triggers
        .iter()
        .map(|t| t.trigger.path.as_str())
        .collect();
    for expected in ["2rp_ws05c0h.avfx", "2rp_ws05c1h.avfx", "2rp_ws05t0h.avfx"] {
        assert!(
            trigger_paths.iter().any(|p| p.ends_with(expected)),
            "7527 魔回刺 must include {expected}, got: {trigger_paths:?}"
        );
    }
    let mut riposte_tex_set: HashSet<String> = HashSet::new();
    for trig in &riposte.avfx_triggers {
        for tp in &trig.doc.textures {
            assert!(
                store.get_texture(tp).is_some(),
                "7527 魔回刺 texture '{tp}' must be decoded in store"
            );
            riposte_tex_set.insert(tp.clone());
        }
    }
    assert!(
        riposte_tex_set.len() >= 20,
        "7527 魔回刺 should reference >= 20 unique .atex textures, got {}",
        riposte_tex_set.len()
    );

    // Simulate sequential SCH -> SAM -> RDM prewarm against legacy 2044 vs new 8188 slot pool!
    let mut seen = HashSet::new();
    let collect_job_tex = |store: &AvfxAssetStore, ids: &[u32], out: &mut Vec<String>| {
        let mut local: Vec<String> = Vec::new();
        for &id in ids {
            if let Some(sk) = store.get_skill(id) {
                for trig in &sk.avfx_triggers {
                    for tp in &trig.doc.textures {
                        if store.get_texture(tp).is_some() {
                            local.push(tp.clone());
                        }
                    }
                }
            }
        }
        local.sort();
        local.dedup();
        out.extend(local);
    };
    collect_job_tex(&store, &SCHOLAR_ACTION_IDS, &mut sch_paths);
    collect_job_tex(&store, &SAMURAI_ACTION_IDS, &mut sam_paths);
    collect_job_tex(&store, &REDMAGE_ACTION_IDS, &mut rdm_paths);

    let mut legacy_pool: SrvSlotPool<u32> = SrvSlotPool::new(2, 2 + LEGACY_AVFX_TEX_CAPACITY as u32);
    let mut new_pool: SrvSlotPool<u32> = SrvSlotPool::new(FIRST_AVFX_TEX_SLOT, AVFX_TEX_SLOT_END);
    let mut legacy_overflow = 0usize;
    let mut new_overflow = 0usize;

    let mut feed = |path: &str, idx: u32| {
        if !seen.insert(path.to_string()) {
            return;
        }
        match legacy_pool.plan_slot(path, 1) {
            SlotAcquireDecision::AllocateFresh(sl) => {
                legacy_pool.commit_fresh(path.to_string(), sl, idx, idx, 1);
            }
            SlotAcquireDecision::AlreadyCached(_) => {}
            SlotAcquireDecision::AllSlotsInFlight | SlotAcquireDecision::Evict { .. } => {
                legacy_overflow += 1;
            }
        }
        match new_pool.plan_slot(path, 1) {
            SlotAcquireDecision::AllocateFresh(sl) => {
                new_pool.commit_fresh(path.to_string(), sl, idx, idx, 1);
            }
            SlotAcquireDecision::AlreadyCached(_) => {}
            SlotAcquireDecision::AllSlotsInFlight | SlotAcquireDecision::Evict { .. } => {
                new_overflow += 1;
            }
        }
    };
    for (i, p) in sch_paths
        .iter()
        .chain(sam_paths.iter())
        .chain(rdm_paths.iter())
        .chain(all_paths_sorted.iter())
        .enumerate()
    {
        feed(p, i as u32);
    }

    let legacy_riposte_hits = riposte_tex_set
        .iter()
        .filter(|p| legacy_pool.lookup_slot(p, 2).is_some())
        .count();
    let new_riposte_hits = riposte_tex_set
        .iter()
        .filter(|p| new_pool.lookup_slot(p, 2).is_some())
        .count();
    let headroom = AVFX_TEX_SLOT_CAPACITY - union_count;

    println!(
        "[W12b-R4 3-Job SRV Audit] SCH={sch_tex_count} (+SAM={sch_sam_tex_count}) (+RDM union={union_count}) | \
         skills_loaded=({}/{}/{}) | BEFORE(2044): overflow={legacy_overflow}, 7527_hits={legacy_riposte_hits}/{} | \
         AFTER({AVFX_TEX_SLOT_CAPACITY}): overflow={new_overflow}, 7527_hits={new_riposte_hits}/{}, headroom={headroom}",
        sch_summary.skills_loaded,
        sam_summary.skills_loaded,
        rdm_summary.skills_loaded,
        riposte_tex_set.len(),
        riposte_tex_set.len()
    );

    assert!(
        union_count > LEGACY_AVFX_TEX_CAPACITY,
        "3-job union ({union_count}) must exceed legacy 2044 slot cap to reproduce live overflow"
    );
    assert!(
        legacy_overflow > 0,
        "legacy 2044 slot pool must overflow on 3-job union (got legacy_overflow={legacy_overflow})"
    );
    assert!(
        union_count + 16 <= AVFX_TEX_SLOT_CAPACITY,
        "new AVFX_TEX_SLOT_CAPACITY ({AVFX_TEX_SLOT_CAPACITY}) must fit union ({union_count}) + >=16 margin"
    );
    assert!(
        headroom > 5000,
        "new 8188 slot pool must retain > 5000 headroom slots after 3 jobs, got {headroom}"
    );
    assert_eq!(new_overflow, 0, "new 8188 slot pool must have 0 overflow");
    assert_eq!(
        new_riposte_hits,
        riposte_tex_set.len(),
        "7527 魔回刺 must have 100% SRV hit rate in 8188-slot pool"
    );
    assert_eq!(
        new_pool.total_evictions(),
        0,
        "3-job union must require zero LRU evictions inside 8188-slot pool"
    );
}

#[test]
fn lru_slot_pool_protects_in_flight_slots_and_retires_evicted_resources_after_8_frames() {
    // 3-slot dynamic pool `[2, 5)` -> slots 2, 3, 4; reserved slots 0, 1, 5+ are structurally excluded.
    let mut pool: SrvSlotPool<u32> = SrvSlotPool::new(2, 5);
    assert_eq!(pool.capacity(), 3);

    // Fill slots 2, 3, 4 at frames 1, 2, 3.
    for (i, (path, frame)) in [("tex_a", 1u64), ("tex_b", 2), ("tex_c", 3)]
        .into_iter()
        .enumerate()
    {
        let expected_slot = 2 + i as u32;
        assert_eq!(
            pool.plan_slot(path, frame),
            SlotAcquireDecision::AllocateFresh(expected_slot)
        );
        pool.commit_fresh(
            path.to_string(),
            expected_slot,
            100 + i as u32,
            200 + i as u32,
            frame,
        );
    }
    assert_eq!(pool.len(), 3);
    assert_eq!(pool.pending_retire_len(), 3);

    // Touch `tex_a` (slot 2) at frame 10 so `tex_b` (last_used=2, slot 3) becomes the oldest LRU entry.
    assert_eq!(pool.lookup_slot("tex_a", 10), Some(2));

    // At frame 10: oldest entry is `tex_b` (`last_used = 2`). `2 + 8 = 10` is NOT `< 10` -> MUST protect!
    assert_eq!(
        pool.plan_slot("tex_d", 10),
        SlotAcquireDecision::AllSlotsInFlight,
        "slot with last_used_frame + 8 == current_frame must stay protected from eviction"
    );

    // At frame 11: `tex_b` has `2 + 8 = 10 < 11` (eligible), `tex_c` has `3 + 8 = 11` (not eligible),
    // `tex_a` has `10 + 8 = 18` (recently touched -> protected). Must evict `tex_b` at slot 3!
    assert_eq!(
        pool.plan_slot("tex_d", 11),
        SlotAcquireDecision::Evict {
            victim_path: "tex_b".to_string(),
            slot: 3,
        }
    );
    // Clear initial staging buffers already retired at frame 11 (`1+8=9, 2+8=10, 3+8=11` -> all `<= 11`).
    pool.retire_old(11);
    assert_eq!(pool.pending_retire_len(), 0);

    // Commit eviction of `tex_b` -> `tex_d` at slot 3 on frame 11: both old GPU resource (101)
    // and new staging buffer (203) must enter the deferred retirement queue at `11 + 8 = 19`.
    pool.commit_evict("tex_b", "tex_d".to_string(), 3, 103, 203, 11);
    assert_eq!(pool.total_evictions(), 1);
    assert_eq!(pool.lookup_slot("tex_b", 11), None);
    assert_eq!(pool.lookup_slot("tex_d", 11), Some(3));
    assert_eq!(pool.pending_retire_len(), 2);

    // At frame 18 (`< 19`), retired texture + staging MUST remain alive on GPU!
    pool.retire_old(18);
    assert_eq!(
        pool.pending_retire_len(),
        2,
        "evicted GPU texture and staging buffer must remain alive until current_frame >= retire_frame"
    );
    // At frame 19 (`== 19`), both retire cleanly without fence stalls.
    pool.retire_old(19);
    assert_eq!(pool.pending_retire_len(), 0);

    // Verify `AvfxPlayer::reconcile_gpu_tex_feedback` prevents permanent-blindness deadlock
    // when a texture is evicted or missed during an active draw!
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).expect("open SqPack");
    let _ = store.load_skill_by_action_id(7480).expect("load Yukikaze");
    let sample_path = store
        .all_textures()
        .next()
        .expect("at least one decoded texture")
        .0
        .clone();

    let mut player = AvfxPlayer::new();
    player.prewarm_store_textures(&store);
    // Drain initial prewarm completely.
    for f in 1..=5u64 {
        let _ = player.build_frame_submission(
            &store,
            true,
            true,
            glam::Mat4::IDENTITY,
            glam::Vec3::X,
            glam::Vec3::Y,
            glam::Vec3::ZERO,
            glam::Vec3::Z,
            0.00002,
            f,
        );
    }
    // Simulate LRU eviction of `sample_path`: removing from `queued_tex_paths` must allow re-prewarm.
    player.reconcile_gpu_tex_feedback(&store, false, vec![sample_path.clone()], Vec::new(), None);
    player.prewarm_store_textures(&store);
    let sub_after_evict = player.build_frame_submission(
        &store,
        true,
        true,
        glam::Mat4::IDENTITY,
        glam::Vec3::X,
        glam::Vec3::Y,
        glam::Vec3::ZERO,
        glam::Vec3::Z,
        0.00002,
        10,
    );
    assert!(
        sub_after_evict
            .pending_textures
            .iter()
            .any(|t| t.path == sample_path),
        "evicted texture must be re-queued on demand instead of staying permanently blind"
    );

    // Simulate active draw miss (`urgent_reupload`): must immediately promote into `pending_out`.
    let mut urgent_pending = Vec::new();
    player.reconcile_gpu_tex_feedback(
        &store,
        false,
        Vec::new(),
        vec![sample_path.clone()],
        Some(&mut urgent_pending),
    );
    assert!(
        urgent_pending.iter().any(|t| t.path == sample_path),
        "urgent missing-draw texture must be immediately promoted into pending_textures"
    );
}

#[test]
fn missing_declared_textures_skip_draw_and_never_fallback_to_untex_or_strip_masks() {
    let mut resident: HashMap<&str, u32> = HashMap::new();
    resident.insert("vfx/common/texture/loaded_tc1.atex", 12);
    resident.insert("vfx/common/texture/loaded_tc2.atex", 13);

    // 1. Native untextured (`None` on all channels) -> legally routes to `GeomShaderTier::Untex`.
    let untex = resolve_geom_batch_routing(
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        |p| resident.get(p).copied(),
    )
    .expect("native untextured batch must remain valid");
    assert_eq!(untex.1, GeomShaderTier::Untex);
    assert_eq!(untex.0.slot1, WHITE_SRV_SLOT);
    assert_eq!(untex.0.mode1, 0.0);

    // 2. Loaded TC1 only -> `GeomShaderTier::Fast1`.
    let fast1 = resolve_geom_batch_routing(
        &Some("vfx/common/texture/loaded_tc1.atex".to_string()),
        UvAddressMode::Wrap,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        |p| resident.get(p).copied(),
    )
    .expect("loaded TC1 batch must route to Fast1");
    assert_eq!(fast1.1, GeomShaderTier::Fast1);
    assert_eq!(fast1.0.slot1, 12);
    assert!(fast1.0.mode1 > 0.5);

    // 3. Loaded TC1 + TC2 -> `GeomShaderTier::Fast2` (lean 2-texture tier), TC1 + TD -> `Fast1Td`,
    //    TC1 + TC2 + TD -> `Fast2Td`, TC1 + TC2 + TC3 -> `Uber`, and no-op TD -> `Fast1`.
    let fast2 = resolve_geom_batch_routing(
        &Some("vfx/common/texture/loaded_tc1.atex".to_string()),
        UvAddressMode::Wrap,
        &Some("vfx/common/texture/loaded_tc2.atex".to_string()),
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        |p| resident.get(p).copied(),
    )
    .expect("loaded TC1+TC2 batch must route to Fast2");
    assert_eq!(fast2.1, GeomShaderTier::Fast2);
    assert_eq!(fast2.0.slot2, 13);

    let fast1_td = resolve_geom_batch_routing_with_td(
        &Some("vfx/common/texture/loaded_tc1.atex".to_string()),
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &Some("vfx/common/texture/loaded_tc2.atex".to_string()),
        UvAddressMode::Wrap,
        0.10,
        1,
        |p| resident.get(p).copied(),
    )
    .expect("loaded TC1+TD batch must route to Fast1Td");
    assert_eq!(fast1_td.1, GeomShaderTier::Fast1Td);

    let noop_td = resolve_geom_batch_routing_with_td(
        &Some("vfx/common/texture/loaded_tc1.atex".to_string()),
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &Some("vfx/common/texture/loaded_tc2.atex".to_string()),
        UvAddressMode::Wrap,
        0.10,
        2, // affects TC2 only, which is unbound -> mathematically identical to Fast1
        |p| resident.get(p).copied(),
    )
    .expect("no-op TD on TC1-only batch must route to Fast1");
    assert_eq!(noop_td.1, GeomShaderTier::Fast1);

    let fast2_td_tc1 = resolve_geom_batch_routing_with_td(
        &Some("vfx/common/texture/loaded_tc1.atex".to_string()),
        UvAddressMode::Clamp,
        &Some("vfx/common/texture/loaded_tc2.atex".to_string()),
        UvAddressMode::Wrap,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &Some("vfx/common/texture/loaded_tc2.atex".to_string()),
        UvAddressMode::Wrap,
        0.12,
        1,
        |p| resident.get(p).copied(),
    )
    .expect("loaded TC1+TC2+TD(mask=1) batch must route to Fast2TdTc1Only");
    assert_eq!(fast2_td_tc1.1, GeomShaderTier::Fast2TdTc1Only);

    let fast2_td_tc2 = resolve_geom_batch_routing_with_td(
        &Some("vfx/common/texture/loaded_tc1.atex".to_string()),
        UvAddressMode::Clamp,
        &Some("vfx/common/texture/loaded_tc2.atex".to_string()),
        UvAddressMode::Wrap,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &Some("vfx/common/texture/loaded_tc2.atex".to_string()),
        UvAddressMode::Wrap,
        0.12,
        2,
        |p| resident.get(p).copied(),
    )
    .expect("loaded TC1+TC2+TD(mask=2) batch must route to Fast2TdTc2Only");
    assert_eq!(fast2_td_tc2.1, GeomShaderTier::Fast2TdTc2Only);

    let fast2_td = resolve_geom_batch_routing_with_td(
        &Some("vfx/common/texture/loaded_tc1.atex".to_string()),
        UvAddressMode::Clamp,
        &Some("vfx/common/texture/loaded_tc2.atex".to_string()),
        UvAddressMode::Wrap,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &Some("vfx/common/texture/loaded_tc2.atex".to_string()),
        UvAddressMode::Wrap,
        0.12,
        3,
        |p| resident.get(p).copied(),
    )
    .expect("loaded TC1+TC2+TD(mask=3) batch must route to Fast2Td");
    assert_eq!(fast2_td.1, GeomShaderTier::Fast2Td);

    let uber = resolve_geom_batch_routing(
        &Some("vfx/common/texture/loaded_tc1.atex".to_string()),
        UvAddressMode::Wrap,
        &Some("vfx/common/texture/loaded_tc2.atex".to_string()),
        UvAddressMode::Clamp,
        &Some("vfx/common/texture/loaded_tc2.atex".to_string()),
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        |p| resident.get(p).copied(),
    )
    .expect("loaded TC1+TC2+TC3 batch must route to Uber");
    assert_eq!(uber.1, GeomShaderTier::Uber);

    // 4. Declared TC1 missing -> MUST skip draw (`Err`), NEVER degrade to `Untex` solid rectangle!
    let missing_tc1 = resolve_geom_batch_routing(
        &Some("vfx/common/texture/unloaded.atex".to_string()),
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        |p| resident.get(p).copied(),
    );
    assert_eq!(
        missing_tc1,
        Err(vec!["vfx/common/texture/unloaded.atex".to_string()]),
        "unloaded TC1 must skip batch draw instead of falling back to Untex"
    );

    // 5. Loaded TC1 + missing TC2 alpha mask -> MUST skip draw (`Err`), NEVER strip TC2 to `Fast1`!
    let missing_tc2 = resolve_geom_batch_routing(
        &Some("vfx/common/texture/loaded_tc1.atex".to_string()),
        UvAddressMode::Clamp,
        &Some("vfx/common/texture/unloaded_mask.atex".to_string()),
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        |p| resident.get(p).copied(),
    );
    assert_eq!(
        missing_tc2,
        Err(vec!["vfx/common/texture/unloaded_mask.atex".to_string()]),
        "unloaded TC2 mask must skip batch draw instead of stripping alpha mask"
    );

    // 6. Multiple missing channels (TC3 + TD) -> reports every missing path in one pass and skips.
    let missing_multi = resolve_material_slots(
        &Some("vfx/common/texture/loaded_tc1.atex".to_string()),
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &Some("vfx/common/texture/unloaded_tc3.atex".to_string()),
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &Some("vfx/common/texture/unloaded_td.atex".to_string()),
        UvAddressMode::Clamp,
        |p| resident.get(p).copied(),
    );
    assert_eq!(
        missing_multi,
        MaterialSlotResolution::MissingTextures(vec![
            "vfx/common/texture/unloaded_tc3.atex".to_string(),
            "vfx/common/texture/unloaded_td.atex".to_string(),
        ])
    );

    // 7. Decal path: analytical `None` decal is Ready, while unloaded decal texture returns MissingTextures.
    let analytical_decal = resolve_material_slots(
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        |p| resident.get(p).copied(),
    );
    assert!(matches!(analytical_decal, MaterialSlotResolution::Ready(_)));

    let unloaded_decal = resolve_material_slots(
        &Some("vfx/common/texture/unloaded_decal.atex".to_string()),
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        &None,
        UvAddressMode::Clamp,
        |p| resident.get(p).copied(),
    );
    assert_eq!(
        unloaded_decal,
        MaterialSlotResolution::MissingTextures(vec![
            "vfx/common/texture/unloaded_decal.atex".to_string(),
        ])
    );
}
