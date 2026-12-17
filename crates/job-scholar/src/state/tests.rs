use super::*;

fn use_action(state: &mut ScholarState, id: u32) -> ResolvedUse {
    let prepared = state.prepare(state.action(id).unwrap()).unwrap();
    state.start(prepared);
    state.release(prepared)
}

#[test]
fn all_level_upgrade_boundaries_fetch_audited_actions() {
    for ((slot, level), expected) in [
        ((25865, 1), 17869),
        ((25865, 53), 17869),
        ((25865, 54), 3584),
        ((25865, 64), 7435),
        ((25865, 72), 16541),
        ((25865, 82), 25865),
        ((16540, 25), 17864),
        ((16540, 26), 17865),
        ((16540, 72), 16540),
        ((25866, 81), 16539),
        ((25866, 82), 25866),
        ((37013, 95), 186),
        ((37013, 96), 37013),
    ] {
        assert_eq!(actions::resolve_action(slot, level), expected);
    }
    let state = ScholarState {
        level: 1,
        ..ScholarState::default()
    };
    assert_eq!(
        state.prepare(state.action(25865).unwrap()).unwrap().mp_cost,
        300
    );
    assert!(state.prepare(state.action(16540).unwrap()).is_none());
}

#[test]
fn aetherflow_refills_three_and_caps_faerie_gauge_after_repeated_spenders() {
    let mut st = ScholarState {
        mp: 5000,
        ..ScholarState::default()
    };
    assert!(st.prepare(st.action(189).unwrap()).is_none());
    use_action(&mut st, 166);
    assert_eq!((st.stacks, st.mp), (3, 7000));
    assert_eq!(st.cooldown(st.action(166).unwrap()), 60.0);
    for id in [189, 188, 7434] {
        use_action(&mut st, id);
    }
    assert_eq!((st.stacks, st.gauge), (0, 30));
    for _ in 0..4 {
        st.advance(60.0, true);
        use_action(&mut st, 166);
        for id in [167, 189, 3583] {
            use_action(&mut st, id);
        }
    }
    assert_eq!(st.gauge(ScholarPreset::SoloTactician).faerie_gauge, 100);
}

#[test]
fn chain_unlocks_one_baneful_cast_at_92_and_preparation_expires() {
    let mut st = ScholarState {
        level: 91,
        ..ScholarState::default()
    };
    use_action(&mut st, 7436);
    assert!(!st.active(st.timers.impact_ready));
    st.level = 92;
    st.advance(120.0, true);
    use_action(&mut st, 7436);
    assert_eq!(st.remaining(st.timers.impact_ready), 30.0);
    use_action(&mut st, 37012);
    st.advance(1.0, true);
    assert!(st.prepare(st.action(37012).unwrap()).is_none());
    st.advance(119.0, true);
    use_action(&mut st, 7436);
    st.advance(30.0, true);
    assert!(st.prepare(st.action(37012).unwrap()).is_none());
}

#[test]
fn recitation_is_consumed_by_eligible_action_only_and_waives_mp_and_stack() {
    let mut st = ScholarState::default();
    use_action(&mut st, 16542);
    use_action(&mut st, 3586);
    assert!(st.active(st.timers.recitation));
    st.mp = 0;
    let res = use_action(&mut st, 185);
    assert!(res.guaranteed_crit && res.emergency);
    assert_eq!(st.mp, 0);
    assert!(!st.active(st.timers.recitation));
    st.advance(90.0, true);
    use_action(&mut st, 16542);
    let res = use_action(&mut st, 7434);
    assert!(res.guaranteed_crit);
    assert_eq!((st.stacks, st.gauge), (0, 10));
    assert!(!st.active(st.timers.recitation));
}

#[test]
fn swiftcast_is_reserved_for_a_spell_and_lucid_has_seven_550_mp_ticks() {
    let mut st = ScholarState {
        mp: 0,
        ..ScholarState::default()
    };
    use_action(&mut st, 7562);
    st.advance(21.0, true);
    assert_eq!(st.mp, 3850 + 7 * 200);
    st.advance(3.0, true);
    assert_eq!(st.mp, 3850 + 8 * 200);
    use_action(&mut st, 7561);
    use_action(&mut st, 17870);
    assert!(st.active(st.timers.swift));
    st.advance(2.5, true);
    let instant = st.prepare(st.action(185).unwrap()).unwrap();
    assert_eq!(instant.cast_secs, 0.0);
    st.start(instant);
    st.release(instant);
    st.advance(2.5, true);
    assert_eq!(st.prepare(st.action(185).unwrap()).unwrap().cast_secs, 2.0);
}

#[test]
fn dissipation_and_surecast_have_independent_timers() {
    let mut st = ScholarState::default();
    st.fairy.lifecycle = Lifecycle::Active(FairyForm::Eos);
    use_action(&mut st, 3587);
    st.fairy.lifecycle = Lifecycle::Dissipated { until: 30.0, return_form: FairyForm::Eos };
    use_action(&mut st, 7559);
    assert_eq!(
        st.gauge(ScholarPreset::AshCommander).dissipate_remaining_ms,
        30_000
    );
    assert_eq!(st.stacks, 3);
    assert_eq!(st.remaining(st.timers.surecast), 6.0);
    assert_eq!(use_action(&mut st, 190).healing_magic_multiplier, 1.2);
    st.advance(6.0, true);
    assert!(!st.active(st.timers.surecast));
    assert!(st.gauge(ScholarPreset::AshCommander).faerie_suppressed);
    st.advance(24.0, true);
    assert!(!st.gauge(ScholarPreset::AshCommander).faerie_suppressed);
    st.fairy.lifecycle = Lifecycle::Active(FairyForm::Eos);
    assert_eq!(use_action(&mut st, 190).healing_magic_multiplier, 1.0);
}
