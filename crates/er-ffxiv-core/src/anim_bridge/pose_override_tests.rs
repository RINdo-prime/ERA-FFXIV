use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::weapon_detect::{
    PredictedJob, RawWeaponSample, WEP_TYPE_KATANA, WEP_TYPE_STRAIGHT_SWORD,
    WEP_TYPE_THRUSTING_SWORD,
};

use super::*;

struct MockMeta {
    ext_by_name: HashMap<String, usize>,
    slot_by_ext: HashMap<usize, usize>,
    slot_names: Vec<String>,
    slot_types: Vec<u8>,
    word_count: usize,
}

struct MockGraph {
    meta: MockMeta,
    words: Vec<u32>,
}

impl MockGraph {
    /// Build a mock Havok graph with the 8 W09d variables remapped to arbitrary non-contiguous slots.
    fn with_remapped_slots(remapped_slots: [usize; POSE_VAR_COUNT]) -> Self {
        let max_slot = remapped_slots.iter().copied().max().unwrap_or(0);
        let len = (max_slot + 16).max(64);
        let mut slot_names = vec![String::new(); len];
        let mut slot_types = vec![0u8; len];
        let mut ext_by_name = HashMap::new();
        let mut slot_by_ext = HashMap::new();

        for (i, spec) in POSE_VAR_SPECS.iter().enumerate() {
            let ext = 642 + i;
            let slot = remapped_slots[i];
            ext_by_name.insert(spec.name.to_owned(), ext);
            slot_by_ext.insert(ext, slot);
            slot_names[slot] = spec.name.to_owned();
            slot_types[slot] = spec.havok_type;
        }

        Self {
            meta: MockMeta {
                ext_by_name,
                slot_by_ext,
                slot_names,
                slot_types,
                word_count: len,
            },
            words: vec![0xDEAD_BEEF; len],
        }
    }

    fn without_w09d_vars() -> Self {
        Self {
            meta: MockMeta {
                ext_by_name: HashMap::from([("IsFastUp".to_owned(), 306)]),
                slot_by_ext: HashMap::from([(306, 78)]),
                slot_names: vec![String::new(); 128],
                slot_types: vec![0u8; 128],
                word_count: 128,
            },
            words: vec![0; 128],
        }
    }
}

impl SymbolResolver for &MockMeta {
    fn lookup_external_id(&self, name: &str) -> Option<usize> {
        self.ext_by_name.get(name).copied()
    }

    fn lookup_instance_slot(&self, external_id: usize) -> Option<usize> {
        self.slot_by_ext.get(&external_id).copied()
    }

    fn word_count(&self) -> usize {
        self.word_count
    }

    fn slot_name(&self, slot: usize) -> Option<String> {
        self.slot_names.get(slot).cloned()
    }

    fn slot_type(&self, slot: usize) -> Option<u8> {
        self.slot_types.get(slot).copied()
    }
}

struct SliceWordStore<'a> {
    words: &'a mut [u32],
    fail_on_slot: Option<usize>,
    corrupt_readback_slot: Option<usize>,
    write_log: Vec<(usize, u32)>,
}

impl<'a> SliceWordStore<'a> {
    fn new(words: &'a mut [u32]) -> Self {
        Self {
            words,
            fail_on_slot: None,
            corrupt_readback_slot: None,
            write_log: Vec::new(),
        }
    }
}

impl WordStore for SliceWordStore<'_> {
    fn read_word(&self, slot: usize) -> Option<u32> {
        let val = self.words.get(slot).copied()?;
        if self.corrupt_readback_slot == Some(slot) {
            Some(val ^ 0x1)
        } else {
            Some(val)
        }
    }

    fn write_word(&mut self, slot: usize, word: u32) -> Result<(), &'static str> {
        if self.fail_on_slot == Some(slot) {
            return Err("injected_write_failure");
        }
        let target = self.words.get_mut(slot).ok_or("slot_out_of_word_bounds")?;
        *target = word;
        self.write_log.push((slot, word));
        Ok(())
    }
}

fn katana_sample(arm_style_raw: u32) -> RawWeaponSample {
    RawWeaponSample {
        valid: true,
        raw_weapon_id: 9_000_000,
        normalized_param_id: 9_000_000,
        wep_type: WEP_TYPE_KATANA,
        weapon_category: 1,
        wepmotion_category: 32,
        is_two_handed: arm_style_raw == 3,
        arm_style_raw,
        active_slot_idx: 1,
        is_mounted: false,
        is_unarmed: false,
        raw_job: PredictedJob::Samurai,
    }
}

fn rapier_sample(arm_style_raw: u32) -> RawWeaponSample {
    RawWeaponSample {
        valid: true,
        raw_weapon_id: 5_020_000,
        normalized_param_id: 5_020_000,
        wep_type: WEP_TYPE_THRUSTING_SWORD,
        weapon_category: 1,
        wepmotion_category: 28,
        is_two_handed: arm_style_raw == 3,
        arm_style_raw,
        active_slot_idx: 0,
        is_mounted: false,
        is_unarmed: false,
        raw_job: PredictedJob::RedMage,
    }
}

#[test]
fn value_table_and_word_encoding_match_w09d_three_mode_contract() {
    let expected: [(&str, u8, i32, i32, i32, i32); POSE_VAR_COUNT] = [
        ("FFXIV_SamuraiGroundPose", HAVOK_TYPE_INT16, 0, 1, 2, 3),
        (
            "FFXIV_SamuraiIdleAnimId",
            HAVOK_TYPE_INT32,
            0,
            701_046,
            702_070,
            703_051,
        ),
        (
            "FFXIV_SamuraiRunFrontLightAnimId",
            HAVOK_TYPE_INT32,
            20_100,
            701_060,
            702_071,
            703_052,
        ),
        (
            "FFXIV_SamuraiRunFrontHeavyAnimId",
            HAVOK_TYPE_INT32,
            20_110,
            701_061,
            702_072,
            703_053,
        ),
        (
            "FFXIV_SamuraiRunFrontOverAnimId",
            HAVOK_TYPE_INT32,
            20_120,
            701_062,
            702_073,
            703_054,
        ),
        (
            "FFXIV_SamuraiDashFrontLightAnimId",
            HAVOK_TYPE_INT32,
            20_200,
            701_050,
            702_074,
            703_055,
        ),
        (
            "FFXIV_SamuraiDashFrontHeavyAnimId",
            HAVOK_TYPE_INT32,
            20_210,
            701_051,
            702_075,
            703_056,
        ),
        (
            "FFXIV_SamuraiDashFrontOverAnimId",
            HAVOK_TYPE_INT32,
            20_220,
            701_052,
            702_076,
            703_057,
        ),
    ];
    for (spec, (name, ty, native, sam, rdm, sch)) in POSE_VAR_SPECS.iter().zip(expected) {
        assert_eq!(spec.name, name);
        assert_eq!(spec.havok_type, ty);
        assert_eq!(spec.native_value, native);
        assert_eq!(spec.samurai_value, sam);
        assert_eq!(spec.redmage_value, rdm);
        assert_eq!(spec.scholar_value, sch);
        assert_eq!(spec.value_for(PoseJobMode::Vanilla), native);
        assert_eq!(spec.value_for(PoseJobMode::Samurai), sam);
        assert_eq!(spec.value_for(PoseJobMode::RedMage), rdm);
        assert_eq!(spec.value_for(PoseJobMode::Scholar), sch);
    }

    assert_eq!(PoseJobMode::Vanilla as u8, 0);
    assert_eq!(PoseJobMode::Samurai as u8, 1);
    assert_eq!(PoseJobMode::RedMage as u8, 2);
    assert_eq!(PoseJobMode::Scholar as u8, 3);

    // INT16 sign-extends cleanly into 32-bit word (matching native 0xc1e6a9 / 0xc1e6b0)
    assert_eq!(encode_variable_word(HAVOK_TYPE_INT16, 0), Some(0x0000_0000));
    assert_eq!(encode_variable_word(HAVOK_TYPE_INT16, 1), Some(0x0000_0001));
    assert_eq!(encode_variable_word(HAVOK_TYPE_INT16, 2), Some(0x0000_0002));
    assert_eq!(encode_variable_word(HAVOK_TYPE_INT16, -1), Some(0xFFFF_FFFF));
    assert_eq!(encode_variable_word(HAVOK_TYPE_INT16, 40_000), None);
    assert_eq!(
        encode_variable_word(HAVOK_TYPE_INT32, 701_060),
        Some(701_060u32)
    );
    assert_eq!(
        encode_variable_word(HAVOK_TYPE_INT32, 702_070),
        Some(702_070u32)
    );
    assert_eq!(
        encode_variable_word(HAVOK_TYPE_INT32, 702_076),
        Some(702_076u32)
    );
    assert_eq!(encode_variable_word(4, 1), None);
}

#[test]
fn remapped_slots_samurai_redmage_vanilla_write_ordering_and_readback() {
    let remapped = [72, 11, 19, 25, 31, 40, 52, 63];
    let mut graph = MockGraph::with_remapped_slots(remapped);
    let slots = match resolve_pose_slots(&(&graph.meta)) {
        ResolveOutcome::Bound(s) => s,
        other => panic!("expected Bound, got {other:?}"),
    };
    for (i, &expected_slot) in remapped.iter().enumerate() {
        assert_eq!(slots[i].instance_slot, expected_slot);
    }

    // 1. Activate Samurai: 7 *AnimId INT32 slots FIRST, GroundPose = 1 LAST
    {
        let mut store = SliceWordStore::new(&mut graph.words);
        write_pose_values(&slots, PoseJobMode::Samurai, &mut store).expect("samurai write");
        assert_eq!(
            store.write_log,
            vec![
                (11, 701_046),
                (19, 701_060),
                (25, 701_061),
                (31, 701_062),
                (40, 701_050),
                (52, 701_051),
                (63, 701_052),
                (72, 1),
            ]
        );
    }
    for (i, spec) in POSE_VAR_SPECS.iter().enumerate() {
        assert_eq!(graph.words[remapped[i]], spec.samurai_value as u32);
    }

    // 2. Hot-swap Samurai -> RedMage: 7 *AnimId INT32 slots FIRST, GroundPose = 2 LAST
    {
        let mut store = SliceWordStore::new(&mut graph.words);
        write_pose_values(&slots, PoseJobMode::RedMage, &mut store).expect("redmage write");
        assert_eq!(
            store.write_log,
            vec![
                (11, 702_070),
                (19, 702_071),
                (25, 702_072),
                (31, 702_073),
                (40, 702_074),
                (52, 702_075),
                (63, 702_076),
                (72, 2),
            ]
        );
    }
    for (i, spec) in POSE_VAR_SPECS.iter().enumerate() {
        assert_eq!(graph.words[remapped[i]], spec.redmage_value as u32);
    }

    // 3. Revert RedMage -> Vanilla: GroundPose = 0 FIRST, then restore 7 native anim IDs
    {
        let mut store = SliceWordStore::new(&mut graph.words);
        write_pose_values(&slots, PoseJobMode::Vanilla, &mut store).expect("native write");
        assert_eq!(
            store.write_log,
            vec![
                (72, 0),
                (11, 0),
                (19, 20_100),
                (25, 20_110),
                (31, 20_120),
                (40, 20_200),
                (52, 20_210),
                (63, 20_220),
            ]
        );
    }
    for (i, spec) in POSE_VAR_SPECS.iter().enumerate() {
        assert_eq!(graph.words[remapped[i]], spec.native_value as u32);
    }

    // 4. Corrupted readback must fail explicitly
    {
        let mut store = SliceWordStore::new(&mut graph.words);
        store.corrupt_readback_slot = Some(remapped[3]);
        assert_eq!(
            write_pose_values(&slots, PoseJobMode::RedMage, &mut store),
            Err("readback_mismatch")
        );
    }

    // 5. Write error must fail explicitly
    {
        let mut store = SliceWordStore::new(&mut graph.words);
        store.fail_on_slot = Some(remapped[0]);
        assert_eq!(
            write_pose_values(&slots, PoseJobMode::Samurai, &mut store),
            Err("injected_write_failure")
        );
    }
}

#[test]
fn eligibility_gate_covers_samurai_rdm_vanilla_unarmed_mounted_and_toggle() {
    let sam_1h = katana_sample(1);
    let sam_2h_r = katana_sample(3);
    let sam_2h_l = katana_sample(2);
    let rdm_1h = rapier_sample(1);
    let rdm_2h_r = rapier_sample(3);
    let rdm_2h_l = rapier_sample(2);
    let mut rdm_weapon_mounted = rapier_sample(1);
    rdm_weapon_mounted.is_mounted = true;
    let mut sam_invalid = katana_sample(1);
    sam_invalid.valid = false;
    let unarmed = RawWeaponSample {
        valid: true,
        is_unarmed: true,
        arm_style_raw: 0,
        raw_job: PredictedJob::VanillaFallback,
        ..Default::default()
    };
    let straight_sword = RawWeaponSample {
        valid: true,
        raw_weapon_id: 2_000_000,
        normalized_param_id: 2_000_000,
        wep_type: WEP_TYPE_STRAIGHT_SWORD,
        arm_style_raw: 1,
        is_unarmed: false,
        raw_job: PredictedJob::VanillaFallback,
        ..Default::default()
    };

    // Samurai 1H & 2H-R
    assert_eq!(
        desired_pose_mode(true, &sam_1h, Some(false)),
        PoseJobMode::Samurai
    );
    assert_eq!(
        desired_pose_mode(true, &sam_2h_r, Some(false)),
        PoseJobMode::Samurai
    );
    // Red Mage rapier 1H & 2H-R
    assert_eq!(
        desired_pose_mode(true, &rdm_1h, Some(false)),
        PoseJobMode::RedMage
    );
    assert_eq!(
        desired_pose_mode(true, &rdm_2h_r, Some(false)),
        PoseJobMode::RedMage
    );

    // F10 toggle off
    assert_eq!(
        desired_pose_mode(false, &sam_1h, Some(false)),
        PoseJobMode::Vanilla
    );
    assert_eq!(
        desired_pose_mode(false, &rdm_1h, Some(false)),
        PoseJobMode::Vanilla
    );
    // Left-hand 2H
    assert_eq!(
        desired_pose_mode(true, &sam_2h_l, Some(false)),
        PoseJobMode::Vanilla
    );
    assert_eq!(
        desired_pose_mode(true, &rdm_2h_l, Some(false)),
        PoseJobMode::Vanilla
    );
    // Mounted or unreadable ride state
    assert_eq!(
        desired_pose_mode(true, &sam_1h, Some(true)),
        PoseJobMode::Vanilla
    );
    assert_eq!(desired_pose_mode(true, &sam_1h, None), PoseJobMode::Vanilla);
    assert_eq!(
        desired_pose_mode(true, &rdm_1h, Some(true)),
        PoseJobMode::Vanilla
    );
    assert_eq!(desired_pose_mode(true, &rdm_1h, None), PoseJobMode::Vanilla);
    assert_eq!(
        desired_pose_mode(true, &rdm_weapon_mounted, Some(false)),
        PoseJobMode::Vanilla
    );
    // Invalid sample, vanilla weapon & bare hands
    assert_eq!(
        desired_pose_mode(true, &sam_invalid, Some(false)),
        PoseJobMode::Vanilla
    );
    assert_eq!(
        desired_pose_mode(true, &straight_sword, Some(false)),
        PoseJobMode::Vanilla
    );
    assert_eq!(
        desired_pose_mode(true, &unarmed, Some(false)),
        PoseJobMode::Vanilla
    );
}

#[test]
fn anti_mid_run_gate_defers_while_busy_commits_on_settle_or_300ms_timeout() {
    let t0 = Instant::now();
    let mut pending = None;

    // Initial epoch bind always commits immediately
    assert_eq!(
        decide_transition(None, PoseJobMode::Samurai, &mut pending, t0, || true),
        TransitionDecision::Commit {
            deferred_ms: 0,
            reason: "epoch_bind"
        }
    );

    // Same mode is NoOp
    assert_eq!(
        decide_transition(
            Some(PoseJobMode::Samurai),
            PoseJobMode::Samurai,
            &mut pending,
            t0,
            || true
        ),
        TransitionDecision::NoOp
    );

    // Idle / walk (locomotion not busy) commits immediately across Samurai -> RedMage
    assert_eq!(
        decide_transition(
            Some(PoseJobMode::Samurai),
            PoseJobMode::RedMage,
            &mut pending,
            t0,
            || false
        ),
        TransitionDecision::Commit {
            deferred_ms: 0,
            reason: "immediate"
        }
    );
    assert!(pending.is_none());

    // Busy run CMSG on Samurai -> RedMage: defers at t0 and t0 + 150ms, then settles at t0 + 200ms
    assert_eq!(
        decide_transition(
            Some(PoseJobMode::Samurai),
            PoseJobMode::RedMage,
            &mut pending,
            t0,
            || true
        ),
        TransitionDecision::Defer
    );
    assert_eq!(pending, Some(t0));
    assert_eq!(
        decide_transition(
            Some(PoseJobMode::Samurai),
            PoseJobMode::RedMage,
            &mut pending,
            t0 + Duration::from_millis(150),
            || true
        ),
        TransitionDecision::Defer
    );
    assert_eq!(
        decide_transition(
            Some(PoseJobMode::Samurai),
            PoseJobMode::RedMage,
            &mut pending,
            t0 + Duration::from_millis(200),
            || false
        ),
        TransitionDecision::Commit {
            deferred_ms: 200,
            reason: "settled"
        }
    );
    assert!(pending.is_none());

    // Busy continuously past 300ms on Samurai -> RedMage -> forces commit so switching never sticks
    let t1 = t0 + Duration::from_secs(1);
    assert_eq!(
        decide_transition(
            Some(PoseJobMode::Samurai),
            PoseJobMode::RedMage,
            &mut pending,
            t1,
            || true
        ),
        TransitionDecision::Defer
    );
    assert_eq!(
        decide_transition(
            Some(PoseJobMode::Samurai),
            PoseJobMode::RedMage,
            &mut pending,
            t1 + Duration::from_millis(300),
            || true
        ),
        TransitionDecision::Commit {
            deferred_ms: 300,
            reason: "timeout_300ms"
        }
    );
    assert!(pending.is_none());

    // Busy continuously past 300ms on RedMage -> Vanilla -> forces commit
    let t2 = t1 + Duration::from_secs(1);
    assert_eq!(
        decide_transition(
            Some(PoseJobMode::RedMage),
            PoseJobMode::Vanilla,
            &mut pending,
            t2,
            || true
        ),
        TransitionDecision::Defer
    );
    assert_eq!(
        decide_transition(
            Some(PoseJobMode::RedMage),
            PoseJobMode::Vanilla,
            &mut pending,
            t2 + Duration::from_millis(300),
            || true
        ),
        TransitionDecision::Commit {
            deferred_ms: 300,
            reason: "timeout_300ms"
        }
    );
    assert!(pending.is_none());

    // All 12 RunFront/DashFront names (including DashFrontHeavy without _CMSG) recognized;
    // Idle_CMSG and WalkFront are NOT blocked.
    assert!(is_target_locomotion_cmsg_name("RunFrontLight_CMSG"));
    assert!(is_target_locomotion_cmsg_name("DashFrontHeavy"));
    assert!(is_target_locomotion_cmsg_name("DashFrontOver_Upper_CMSG"));
    assert!(!is_target_locomotion_cmsg_name("Idle_CMSG"));
    assert!(!is_target_locomotion_cmsg_name("WalkFront_CMSG"));
}

#[test]
fn epoch_invalidation_multijob_transitions_and_absent_variables_behave_safely() {
    let t0 = Instant::now();

    // 1. Absent variables (e.g. W09b stable profile) -> silent Unsupported, zero writes
    let mut unsupported_graph = MockGraph::without_w09d_vars();
    let mut ctrl = PoseController::<u64>::default();
    let ev1 = ctrl.step_with(
        Ok(100),
        PoseJobMode::RedMage,
        t0,
        |_| Some(&unsupported_graph.meta),
        |_| false,
        |_| true,
        |_| SliceWordStore::new(&mut unsupported_graph.words),
    );
    assert_eq!(ev1, StepEvent::UnsupportedSilent);
    assert_eq!(ctrl.state, EpochState::Unsupported(100));
    assert!(unsupported_graph.words.iter().all(|&w| w == 0));

    // 2. Valid graph epoch binds Samurai, hot-swaps to RedMage (deferred while running, commits at
    //    300ms), reverts to Vanilla, then loses identity -> clears cached state without stale write
    let slots = [395, 396, 397, 398, 399, 400, 401, 402];
    let mut g1 = MockGraph::with_remapped_slots(slots);
    let mut ctrl = PoseController::<u64>::default();
    let bind_ev = ctrl.step_with(
        Ok(200),
        PoseJobMode::Samurai,
        t0,
        |_| Some(&g1.meta),
        |_| false,
        |_| true,
        |_| SliceWordStore::new(&mut g1.words),
    );
    assert!(matches!(
        bind_ev,
        StepEvent::BoundAndApplied {
            epoch: 1,
            mode: PoseJobMode::Samurai,
            ..
        }
    ));
    assert_eq!(g1.words[395], 1);
    assert_eq!(g1.words[396], 701_046);

    // Mid-run Samurai -> RedMage defers first
    let defer_ev = ctrl.step_with(
        Ok(200),
        PoseJobMode::RedMage,
        t0 + Duration::from_millis(16),
        |_| Some(&g1.meta),
        |_| true,
        |_| true,
        |_| SliceWordStore::new(&mut g1.words),
    );
    assert_eq!(defer_ev, StepEvent::Deferred { epoch: 1 });
    assert_eq!(g1.words[395], 1);

    // After 300ms timeout, commits RedMage
    let rdm_ev = ctrl.step_with(
        Ok(200),
        PoseJobMode::RedMage,
        t0 + Duration::from_millis(316),
        |_| Some(&g1.meta),
        |_| true,
        |_| true,
        |_| SliceWordStore::new(&mut g1.words),
    );
    assert_eq!(
        rdm_ev,
        StepEvent::TransitionApplied {
            epoch: 1,
            mode: PoseJobMode::RedMage,
            deferred_ms: 300,
            reason: "timeout_300ms",
        }
    );
    assert_eq!(g1.words[395], 2);
    assert_eq!(g1.words[396], 702_070);
    assert_eq!(g1.words[402], 702_076);

    // Immediate revert RedMage -> Vanilla on idle
    let vanilla_ev = ctrl.step_with(
        Ok(200),
        PoseJobMode::Vanilla,
        t0 + Duration::from_millis(332),
        |_| Some(&g1.meta),
        |_| false,
        |_| true,
        |_| SliceWordStore::new(&mut g1.words),
    );
    assert_eq!(
        vanilla_ev,
        StepEvent::TransitionApplied {
            epoch: 1,
            mode: PoseJobMode::Vanilla,
            deferred_ms: 0,
            reason: "immediate",
        }
    );
    assert_eq!(g1.words[395], 0);
    assert_eq!(g1.words[396], 0);
    assert_eq!(g1.words[402], 20_220);

    // Identity lost (e.g. return to title) -> clears state without writing to old buffer
    g1.words[395] = 0x1234;
    let inv_ev = ctrl.step_with(
        Err("local_identity_unresolved"),
        PoseJobMode::Vanilla,
        t0 + Duration::from_millis(348),
        |_| Some(&g1.meta),
        |_| false,
        |_| true,
        |_| SliceWordStore::new(&mut g1.words),
    );
    assert_eq!(
        inv_ev,
        StepEvent::Invalidated {
            epoch: 1,
            reason: "local_identity_unresolved"
        }
    );
    assert_eq!(ctrl.state, EpochState::None);
    assert_eq!(
        g1.words[395], 0x1234,
        "must never write through stale pointer"
    );

    // 3. Reverify failure right before write aborts write & invalidates epoch
    let mut g2 = MockGraph::with_remapped_slots(slots);
    let bind2 = ctrl.step_with(
        Ok(300),
        PoseJobMode::Vanilla,
        t0 + Duration::from_millis(364),
        |_| Some(&g2.meta),
        |_| false,
        |_| true,
        |_| SliceWordStore::new(&mut g2.words),
    );
    assert!(matches!(
        bind2,
        StepEvent::BoundAndApplied {
            epoch: 2,
            mode: PoseJobMode::Vanilla,
            ..
        }
    ));
    let aborted = ctrl.step_with(
        Ok(300),
        PoseJobMode::RedMage,
        t0 + Duration::from_millis(380),
        |_| Some(&g2.meta),
        |_| false,
        |_| false, // Identity disappeared right before write!
        |_| SliceWordStore::new(&mut g2.words),
    );
    assert_eq!(
        aborted,
        StepEvent::Invalidated {
            epoch: 2,
            reason: "identity_changed_before_write"
        }
    );
    assert_eq!(g2.words[395], 0, "aborted write must not mutate word buffer");
}

#[test]
fn status_labels_and_mode_metadata_match_f10_contract() {
    assert_eq!(PoseJobMode::Samurai.status_code(), 1);
    assert_eq!(PoseJobMode::Vanilla.status_code(), 2);
    assert_eq!(PoseJobMode::RedMage.status_code(), 6);
    assert_eq!(PoseJobMode::Scholar.status_code(), 7);
    assert_eq!(PoseJobMode::Samurai.log_name(), "samurai");
    assert_eq!(PoseJobMode::RedMage.log_name(), "redmage");
    assert_eq!(PoseJobMode::Scholar.log_name(), "scholar");
    assert_eq!(PoseJobMode::Vanilla.log_name(), "native");

    assert_eq!(status_label_for_code(0), "等待进入世界");
    assert_eq!(status_label_for_code(1), "武士姿势已生效");
    assert_eq!(status_label_for_code(6), "赤魔姿势已生效");
    assert_eq!(status_label_for_code(7), "学者持书姿势已生效");
    assert_eq!(status_label_for_code(2), "原生姿势");
    assert_eq!(status_label_for_code(3), "姿势切换等待落步");
    assert_eq!(status_label_for_code(4), "当前配置未挂载姿势图");
    assert_eq!(status_label_for_code(5), "姿势写入校验失败");
    assert_eq!(status_label_for_code(99), "等待进入世界");
}

#[test]
fn real_process_memory_write_and_readback_roundtrip() {
    let mut buf = [0u32; 4];
    let addr = buf.as_mut_ptr() as usize + 8;
    write_u32_checked(addr, 701_060).expect("write SAM anim id into local process memory");
    assert_eq!(read::<u32>(addr, 0), Some(701_060));
    assert_eq!(buf[2], 701_060);

    write_u32_checked(addr, 702_070).expect("write RDM anim id into local process memory");
    assert_eq!(read::<u32>(addr, 0), Some(702_070));
    assert_eq!(buf[2], 702_070);

    let mode_addr = buf.as_mut_ptr() as usize;
    write_u32_checked(mode_addr, 2).expect("write RDM ground pose mode into local process memory");
    assert_eq!(read::<u32>(mode_addr, 0), Some(2));
    assert_eq!(buf[0], 2);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MockAbsorpRow {
    right_1: i16,
    left_1: i16,
    both_1: i16,
    disp_pos_type_right_1: u8,
    disp_pos_type_left_1: u8,
    disp_pos_type_right_both_1: u8,
}

impl MockAbsorpRow {
    fn crystal_fields(&self) -> CrystalParamFields {
        CrystalParamFields {
            right_1: self.right_1,
            disp_pos_type_right_1: self.disp_pos_type_right_1,
            both_1: self.both_1,
            disp_pos_type_right_both_1: self.disp_pos_type_right_both_1,
        }
    }

    fn apply_crystal_fields(&mut self, fields: CrystalParamFields) {
        self.right_1 = fields.right_1;
        self.disp_pos_type_right_1 = fields.disp_pos_type_right_1;
        self.both_1 = fields.both_1;
        self.disp_pos_type_right_both_1 = fields.disp_pos_type_right_both_1;
    }
}

struct MockAbsorpTable {
    rows: HashMap<u32, MockAbsorpRow>,
    write_log: Vec<(u32, CrystalParamFields)>,
}

impl MockAbsorpTable {
    fn vanilla_default() -> Self {
        let mut rows = HashMap::new();
        // Row 27: Thrusting Sword (Red Mage rapier + focus crystal sub-model 1)
        rows.insert(
            27,
            MockAbsorpRow {
                right_1: 2030,
                left_1: 2030,
                both_1: 2030,
                disp_pos_type_right_1: 0,
                disp_pos_type_left_1: 0,
                disp_pos_type_right_both_1: 0,
            },
        );
        // Row 28: Alternate Thrusting Sword with distinct non-zero disp types
        rows.insert(
            28,
            MockAbsorpRow {
                right_1: 2045,
                left_1: 2046,
                both_1: 2047,
                disp_pos_type_right_1: 2,
                disp_pos_type_left_1: 3,
                disp_pos_type_right_both_1: 4,
            },
        );
        // Row 29: Katana (Samurai scabbard stays on left waist)
        rows.insert(
            29,
            MockAbsorpRow {
                right_1: 2010,
                left_1: 2010,
                both_1: 2010,
                disp_pos_type_right_1: 0,
                disp_pos_type_left_1: 0,
                disp_pos_type_right_both_1: 0,
            },
        );
        Self {
            rows,
            write_log: Vec::new(),
        }
    }

    fn sync(&mut self, state: &mut RdmCrystalAttachState, target_row: Option<u32>) -> CrystalSyncEvent {
        state.sync_with(target_row, |row_id, write_fields| {
            let row = self.rows.get_mut(&row_id)?;
            if let Some(fields) = write_fields {
                row.apply_crystal_fields(fields);
                self.write_log.push((row_id, fields));
                Some(fields)
            } else {
                Some(row.crystal_fields())
            }
        })
    }
}

#[test]
fn rdm_crystal_attach_patches_preserves_left1_and_restores_bit_exact() {
    let mut table = MockAbsorpTable::vanilla_default();
    let orig_27 = table.rows[&27];
    let orig_29 = table.rows[&29];
    let mut state = RdmCrystalAttachState::new();

    // Enter RedMage on row 27 -> patches right_1/both_1 + disp types to left hand (21 / 1)
    let ev = table.sync(&mut state, Some(27));
    assert_eq!(
        ev,
        CrystalSyncEvent::Patched {
            row_id: 27,
            original: orig_27.crystal_fields(),
        }
    );
    assert_eq!(
        state.active_snapshot(),
        Some(CrystalParamSnapshot {
            row_id: 27,
            original: orig_27.crystal_fields(),
        })
    );
    assert_eq!(table.rows[&27].crystal_fields(), CrystalParamFields::LEFT_HAND_ATTACH);
    assert_eq!(table.rows[&27].right_1, 21);
    assert_eq!(table.rows[&27].disp_pos_type_right_1, 1);
    assert_eq!(table.rows[&27].both_1, 21);
    assert_eq!(table.rows[&27].disp_pos_type_right_both_1, 1);
    // left_1 / disp_pos_type_left_1 completely untouched!
    assert_eq!(table.rows[&27].left_1, orig_27.left_1);
    assert_eq!(table.rows[&27].disp_pos_type_left_1, orig_27.disp_pos_type_left_1);
    // Katana row 29 untouched!
    assert_eq!(table.rows[&29], orig_29);

    // Steady-state ticks are zero-write NoOps (no log spam)
    let writes_before = table.write_log.len();
    assert_eq!(table.sync(&mut state, Some(27)), CrystalSyncEvent::NoOp);
    assert_eq!(table.write_log.len(), writes_before);

    // Simulate concurrent sync_left_hand_scabbard_param patching left_1 on row 27 during cast
    table.rows.get_mut(&27).unwrap().left_1 = 21;
    table.rows.get_mut(&27).unwrap().disp_pos_type_left_1 = 1;

    // Exit RedMage -> restores EXACT original right_1/both_1 fields while leaving left_1 intact
    let restore_ev = table.sync(&mut state, None);
    assert_eq!(
        restore_ev,
        CrystalSyncEvent::Restored {
            row_id: 27,
            restored: orig_27.crystal_fields(),
        }
    );
    assert_eq!(state.active_snapshot(), None);
    assert_eq!(table.rows[&27].crystal_fields(), orig_27.crystal_fields());
    assert_eq!(table.rows[&27].left_1, 21);
    assert_eq!(table.rows[&27].disp_pos_type_left_1, 1);
    assert_eq!(table.rows[&29], orig_29);

    // Repeat inactive ticks are zero-write NoOps
    let writes_after_restore = table.write_log.len();
    assert_eq!(table.sync(&mut state, None), CrystalSyncEvent::NoOp);
    assert_eq!(table.write_log.len(), writes_after_restore);
}

#[test]
fn rdm_crystal_attach_switching_two_rapiers_restores_old_row_before_patching_new_row() {
    let mut table = MockAbsorpTable::vanilla_default();
    let orig_27 = table.rows[&27];
    let orig_28 = table.rows[&28];
    let mut state = RdmCrystalAttachState::new();

    assert!(matches!(
        table.sync(&mut state, Some(27)),
        CrystalSyncEvent::Patched { row_id: 27, .. }
    ));
    table.write_log.clear();

    // Switch from rapier row 27 -> rapier row 28
    let switch_ev = table.sync(&mut state, Some(28));
    assert_eq!(
        switch_ev,
        CrystalSyncEvent::Switched {
            restored_row_id: 27,
            restored: orig_27.crystal_fields(),
            patched_row_id: 28,
            original: orig_28.crystal_fields(),
        }
    );
    // Ordering check: row 27 restored STRICTLY BEFORE row 28 patched!
    assert_eq!(
        table.write_log,
        vec![
            (27, orig_27.crystal_fields()),
            (28, CrystalParamFields::LEFT_HAND_ATTACH),
        ]
    );
    assert_eq!(table.rows[&27], orig_27);
    assert_eq!(table.rows[&28].crystal_fields(), CrystalParamFields::LEFT_HAND_ATTACH);
    assert_eq!(table.rows[&28].left_1, orig_28.left_1);
    assert_eq!(table.rows[&28].disp_pos_type_left_1, orig_28.disp_pos_type_left_1);

    // Unreadable absorp_param_id (None) while active immediately restores row 28 bit-for-bit
    let unreadable_ev = table.sync(&mut state, None);
    assert_eq!(
        unreadable_ev,
        CrystalSyncEvent::Restored {
            row_id: 28,
            restored: orig_28.crystal_fields(),
        }
    );
    assert_eq!(table.rows[&28], orig_28);
    assert_eq!(state.active_snapshot(), None);
}

#[test]
fn rdm_crystal_attach_integrated_with_pose_controller_covers_all_exit_paths_and_samurai_isolation() {
    let t0 = Instant::now();
    let slots = [395, 396, 397, 398, 399, 400, 401, 402];
    let mut graph = MockGraph::with_remapped_slots(slots);
    let mut ctrl = PoseController::<u64>::default();
    let mut table = MockAbsorpTable::vanilla_default();
    let orig_27 = table.rows[&27];
    let orig_29 = table.rows[&29];
    let mut crystal = RdmCrystalAttachState::new();

    // Helper: step PoseController and drive RdmCrystalAttachState exactly like live runtime.
    #[allow(clippy::too_many_arguments)]
    fn step_all(
        graph: &mut MockGraph,
        ctrl: &mut PoseController<u64>,
        table: &mut MockAbsorpTable,
        crystal: &mut RdmCrystalAttachState,
        live_id: Result<u64, &'static str>,
        toggle: bool,
        weapon: &RawWeaponSample,
        ride_mounted: Option<bool>,
        busy: bool,
        absorp_row: Option<u32>,
        now: Instant,
    ) -> CrystalSyncEvent {
        let desired = if live_id.is_ok() {
            desired_pose_mode(toggle, weapon, ride_mounted)
        } else {
            PoseJobMode::Vanilla
        };
        let _ = ctrl.step_with(
            live_id,
            desired,
            now,
            |_| Some(&graph.meta),
            |_| busy,
            |_| true,
            |_| SliceWordStore::new(&mut graph.words),
        );
        let active = ctrl.is_red_mage_active(desired);
        table.sync(crystal, if active { absorp_row } else { None })
    }

    let sam = katana_sample(1);
    let rdm = rapier_sample(1);
    let rdm_2h = rapier_sample(3);
    let vanilla = RawWeaponSample {
        valid: true,
        raw_weapon_id: 2_000_000,
        normalized_param_id: 2_000_000,
        wep_type: WEP_TYPE_STRAIGHT_SWORD,
        arm_style_raw: 1,
        is_unarmed: false,
        raw_job: PredictedJob::VanillaFallback,
        ..Default::default()
    };

    // 1. Samurai mode NEVER touches WepAbsorpPosParam (row 29 completely untouched!)
    assert_eq!(
        step_all(
            &mut graph,
            &mut ctrl,
            &mut table,
            &mut crystal,
            Ok(1),
            true,
            &sam,
            Some(false),
            false,
            Some(29),
            t0,
        ),
        CrystalSyncEvent::NoOp
    );
    assert!(table.write_log.is_empty());
    assert_eq!(table.rows[&29], orig_29);

    // 2. Mid-run Samurai -> RedMage defers HKB transition: does NOT patch before RedMage commits
    assert_eq!(
        step_all(
            &mut graph,
            &mut ctrl,
            &mut table,
            &mut crystal,
            Ok(1),
            true,
            &rdm,
            Some(false),
            true,
            Some(27),
            t0 + Duration::from_millis(16),
        ),
        CrystalSyncEvent::NoOp
    );
    assert_eq!(table.rows[&27], orig_27);

    // 3. RedMage settles -> patches row 27 to left hand (21 / 1)
    assert_eq!(
        step_all(
            &mut graph,
            &mut ctrl,
            &mut table,
            &mut crystal,
            Ok(1),
            true,
            &rdm,
            Some(false),
            false,
            Some(27),
            t0 + Duration::from_millis(48),
        ),
        CrystalSyncEvent::Patched {
            row_id: 27,
            original: orig_27.crystal_fields(),
        }
    );
    assert_eq!(table.rows[&27].crystal_fields(), CrystalParamFields::LEFT_HAND_ATTACH);

    // 4. RedMage -> Samurai (even mid-run while HKB defers!) restores row 27 immediately & never touches row 29
    assert_eq!(
        step_all(
            &mut graph,
            &mut ctrl,
            &mut table,
            &mut crystal,
            Ok(1),
            true,
            &sam,
            Some(false),
            true,
            Some(29),
            t0 + Duration::from_millis(64),
        ),
        CrystalSyncEvent::Restored {
            row_id: 27,
            restored: orig_27.crystal_fields(),
        }
    );
    assert_eq!(table.rows[&27], orig_27);
    assert_eq!(table.rows[&29], orig_29);

    // Settle into Samurai, then re-enter RedMage (2H right hand)
    let _ = step_all(
        &mut graph,
        &mut ctrl,
        &mut table,
        &mut crystal,
        Ok(1),
        true,
        &sam,
        Some(false),
        false,
        Some(29),
        t0 + Duration::from_millis(80),
    );
    assert_eq!(table.rows[&29], orig_29);
    assert!(matches!(
        step_all(
            &mut graph,
            &mut ctrl,
            &mut table,
            &mut crystal,
            Ok(1),
            true,
            &rdm_2h,
            Some(false),
            false,
            Some(27),
            t0 + Duration::from_millis(96),
        ),
        CrystalSyncEvent::Patched { row_id: 27, .. }
    ));

    // 5. RedMage -> Vanilla restores bit-exact
    assert_eq!(
        step_all(
            &mut graph,
            &mut ctrl,
            &mut table,
            &mut crystal,
            Ok(1),
            true,
            &vanilla,
            Some(false),
            false,
            Some(27),
            t0 + Duration::from_millis(112),
        ),
        CrystalSyncEvent::Restored {
            row_id: 27,
            restored: orig_27.crystal_fields(),
        }
    );
    assert_eq!(table.rows[&27], orig_27);

    // 6. Re-enter RedMage -> ToggleOff restores bit-exact
    assert!(matches!(
        step_all(
            &mut graph,
            &mut ctrl,
            &mut table,
            &mut crystal,
            Ok(1),
            true,
            &rdm,
            Some(false),
            false,
            Some(27),
            t0 + Duration::from_millis(128),
        ),
        CrystalSyncEvent::Patched { row_id: 27, .. }
    ));
    assert_eq!(
        step_all(
            &mut graph,
            &mut ctrl,
            &mut table,
            &mut crystal,
            Ok(1),
            false,
            &rdm,
            Some(false),
            false,
            Some(27),
            t0 + Duration::from_millis(144),
        ),
        CrystalSyncEvent::Restored {
            row_id: 27,
            restored: orig_27.crystal_fields(),
        }
    );
    assert_eq!(table.rows[&27], orig_27);

    // 7. Re-enter RedMage -> Mounted restores bit-exact
    assert!(matches!(
        step_all(
            &mut graph,
            &mut ctrl,
            &mut table,
            &mut crystal,
            Ok(1),
            true,
            &rdm,
            Some(false),
            false,
            Some(27),
            t0 + Duration::from_millis(160),
        ),
        CrystalSyncEvent::Patched { row_id: 27, .. }
    ));
    assert_eq!(
        step_all(
            &mut graph,
            &mut ctrl,
            &mut table,
            &mut crystal,
            Ok(1),
            true,
            &rdm,
            Some(true),
            false,
            Some(27),
            t0 + Duration::from_millis(176),
        ),
        CrystalSyncEvent::Restored {
            row_id: 27,
            restored: orig_27.crystal_fields(),
        }
    );
    assert_eq!(table.rows[&27], orig_27);

    // 8. Re-enter RedMage -> Graph Invalidated / Fault restores bit-exact
    assert!(matches!(
        step_all(
            &mut graph,
            &mut ctrl,
            &mut table,
            &mut crystal,
            Ok(1),
            true,
            &rdm,
            Some(false),
            false,
            Some(27),
            t0 + Duration::from_millis(192),
        ),
        CrystalSyncEvent::Patched { row_id: 27, .. }
    ));
    assert_eq!(
        step_all(
            &mut graph,
            &mut ctrl,
            &mut table,
            &mut crystal,
            Err("local_identity_unresolved"),
            true,
            &rdm,
            Some(false),
            false,
            Some(27),
            t0 + Duration::from_millis(208),
        ),
        CrystalSyncEvent::Restored {
            row_id: 27,
            restored: orig_27.crystal_fields(),
        }
    );
    assert_eq!(table.rows[&27], orig_27);

    // 9. Unsupported graph (e.g. W09b profile) NEVER patches crystal hand attach
    let mut unsupported_graph = MockGraph::without_w09d_vars();
    let mut unsupported_ctrl = PoseController::<u64>::default();
    let _ = unsupported_ctrl.step_with(
        Ok(99),
        PoseJobMode::RedMage,
        t0,
        |_| Some(&unsupported_graph.meta),
        |_| false,
        |_| true,
        |_| SliceWordStore::new(&mut unsupported_graph.words),
    );
    assert!(!unsupported_ctrl.is_red_mage_active(PoseJobMode::RedMage));
    assert_eq!(table.rows[&27], orig_27);
    assert_eq!(table.rows[&29], orig_29);
}

#[test]
fn scholar_pose_mode_and_dual_state_book_attach_patch_flip_and_restore_bit_exact() {
    let seal_1h = RawWeaponSample {
        valid: true,
        raw_weapon_id: 34_000_000,
        wep_type: crate::weapon_detect::WEP_TYPE_SEAL,
        is_unarmed: false,
        is_two_handed: false,
        arm_style_raw: 1,
        is_mounted: false,
        raw_job: PredictedJob::Scholar,
        ..RawWeaponSample::default()
    };
    let seal_2hr = RawWeaponSample {
        is_two_handed: true,
        arm_style_raw: 3,
        ..seal_1h
    };
    assert_eq!(
        desired_pose_mode(true, &seal_1h, Some(false)),
        PoseJobMode::Scholar
    );
    assert_eq!(
        desired_pose_mode(true, &seal_2hr, Some(false)),
        PoseJobMode::Vanilla
    );
    assert_eq!(
        desired_scholar_book_mode(true, &seal_1h, Some(false), false),
        Some(ScholarBookMode::Open)
    );
    assert_eq!(
        desired_scholar_book_mode(true, &seal_2hr, Some(false), false),
        Some(ScholarBookMode::ClosedWaist)
    );
    assert_eq!(
        desired_scholar_book_mode(true, &seal_2hr, Some(false), true),
        Some(ScholarBookMode::Open)
    );
    assert_eq!(
        desired_scholar_book_mode(false, &seal_1h, Some(false), false),
        Some(ScholarBookMode::ClosedWaist)
    );
    assert_eq!(
        desired_scholar_book_mode(true, &katana_sample(1), Some(false), false),
        None
    );

    // Exact vanilla WepAbsorpPosParam[41] (Sacred Seals) values audited from regulation.bin
    let orig_41 = ScholarBookParamFields {
        right_0: 20,
        disp_pos_type_right_0: 0,
        both_0: 24,
        disp_pos_type_right_both_0: 0,
        right_hang_0: 2050,
        disp_pos_type_right_hang_0: 3,
        right_1: 30,
        disp_pos_type_right_1: 3,
        both_1: 30,
        disp_pos_type_right_both_1: 3,
        right_hang_1: 30,
        disp_pos_type_right_hang_1: 3,
    };
    let mut row_41 = orig_41;
    let mut state = ScholarBookAttachState::new();

    // 1. Open book in hand (Model 0 @ 20, Model 1 hidden @ -1, native hang -> Model 1 @ 2030)
    assert_eq!(
        state.sync_with(Some((41, ScholarBookMode::Open)), |id, w| {
            assert_eq!(id, 41);
            if let Some(f) = w {
                row_41 = f;
            }
            Some(row_41)
        }),
        ScholarBookSyncEvent::Patched {
            row_id: 41,
            mode: ScholarBookMode::Open,
        }
    );
    assert_eq!(row_41, ScholarBookParamFields::OPEN_IN_HAND);
    assert_eq!(row_41.right_0, 20);
    assert_eq!(row_41.right_1, -1);
    assert_eq!(row_41.right_hang_0, -1);
    assert_eq!(row_41.right_hang_1, 2030);

    // 2. Flip to ClosedWaist (Model 0 hidden @ -1, Model 1 @ left waist 2030)
    assert_eq!(
        state.sync_with(Some((41, ScholarBookMode::ClosedWaist)), |id, w| {
            assert_eq!(id, 41);
            if let Some(f) = w {
                row_41 = f;
            }
            Some(row_41)
        }),
        ScholarBookSyncEvent::ModeChanged {
            row_id: 41,
            from: ScholarBookMode::Open,
            to: ScholarBookMode::ClosedWaist,
        }
    );
    assert_eq!(row_41, ScholarBookParamFields::CLOSED_ON_WAIST);
    assert_eq!(row_41.right_0, -1);
    assert_eq!(row_41.right_1, 2030);

    // 3. Exit Scholar -> 100% bit-exact restore to original vanilla WepAbsorpPosParam[41]
    assert_eq!(
        state.sync_with(None, |id, w| {
            assert_eq!(id, 41);
            if let Some(f) = w {
                row_41 = f;
            }
            Some(row_41)
        }),
        ScholarBookSyncEvent::Restored { row_id: 41 }
    );
    assert_eq!(row_41, orig_41);
    assert!(state.active_snapshot().is_none());
}
