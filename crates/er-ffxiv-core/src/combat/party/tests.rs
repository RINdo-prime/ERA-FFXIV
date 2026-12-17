use super::*;

#[test]
fn tank_support_uses_explicit_mmo_targets_and_hurt_bone_ash_before_self_in_souls() {
    let mut roster = [
        Some(test_member(0, 100, 1000)),
        Some(test_member(1, 80, 100)),
        Some(test_member(2, 500, 1000)),
        Some(test_member(3, 0, 80)),
        Some(test_member(4, 2000, 2000)),
    ];
    assert_eq!(choose_tank_support_target(&roster, roster[4].map(|m| m.target), false).unwrap().hp, 2000);
    assert_eq!(choose_tank_support_target(&roster, None, true).unwrap().target, roster[2].unwrap().target);
    assert!(choose_tank_support_target(&roster, roster[3].map(|m| m.target), false).unwrap().is_player);
    roster[1].as_mut().unwrap().hp = 100;
    roster[2].as_mut().unwrap().hp = 1000;
    assert!(choose_tank_support_target(&roster, None, true).unwrap().is_player);
}

#[test]
fn smart_heal_uses_lowest_fraction_and_strict_85_percent_cutoff() {
    let mut roster = [
        Some(test_member(0, 950, 1000)),
        Some(test_member(1, 90, 100)),
        Some(test_member(2, 600, 1000)),
        Some(test_member(3, 0, 100)),
        Some(test_member(4, 1600, 2000)),
    ];
    assert_eq!(
        choose_heal_target(&roster, None).unwrap().target,
        roster[2].unwrap().target
    );
    roster[2].as_mut().unwrap().hp = 850;
    roster[4].as_mut().unwrap().hp = 1700;
    assert!(choose_heal_target(&roster, None).unwrap().is_player);
    assert_eq!(
        choose_heal_target(&roster, roster[1].map(|m| m.target))
            .unwrap()
            .hp,
        90
    );
}

#[test]
fn stale_identity_and_dead_selected_ally_fall_back() {
    let low = test_member(1, 40, 100);
    let mut replacement = low;
    replacement.target.generation += 1;
    replacement.hp = 95;
    let roster = [
        Some(test_member(0, 100, 100)),
        Some(replacement),
        None,
        None,
        None,
    ];
    assert!(
        choose_heal_target(&roster, Some(low.target))
            .unwrap()
            .is_player
    );
}

#[test]
fn party_healing_clamps_to_max_and_does_not_revive() {
    assert_eq!(healed_hp(700, 1100, 100, 0.0, 1.10), 810);
    assert_eq!(healed_hp(400, 1000, 0, 0.25, 1.0), 650);
    assert_eq!(healed_hp(400, 1000, 0, 0.60, 1.0), 1000);
    assert_eq!(healed_hp(10, 1000, 0, 1.0, 1.0), 1000);
    assert_eq!(healed_hp(0, 1000, 800, 0.0, 1.0), 0);
}

#[test]
fn excog_triggers_at_half_hp_or_deadline_only_for_living_characters() {
    let now = Instant::now();
    let end = now + Duration::from_secs(45);
    assert!(!excog_due(501, 1000, end, now));
    assert!(excog_due(500, 1000, end, now));
    assert!(excog_due(999, 1000, end, end));
    assert!(!excog_due(0, 1000, end, end));
}

#[test]
fn field_tick_schedule_has_five_pulses_and_does_not_extend_past_fifteen_seconds() {
    let now = Instant::now();
    let mut field = Field {
        position: Vec3::ZERO,
        radius: 8.0,
        expires: now + Duration::from_secs(15),
        next_tick: now + HOT_INTERVAL,
        hot_hp: [100, 150],
    };
    assert_eq!(field.take_ticks(now + Duration::from_secs(2)), 0);
    assert_eq!(field.take_ticks(now + Duration::from_secs(3)), 1);
    assert_eq!(field.take_ticks(now + Duration::from_secs(14)), 3);
    assert_eq!(field.take_ticks(now + Duration::from_secs(15)), 1);
    assert_eq!(field.take_ticks(now + Duration::from_secs(18)), 0);
    let zone = Some((field.position, field.radius));
    assert_eq!(incoming_multiplier(zone, Vec3::X * 8.0, false), 0.9);
    assert_eq!(incoming_multiplier(zone, Vec3::X * 8.1, false), 1.0);
    assert_eq!(incoming_multiplier(zone, Vec3::ZERO, true), 0.9 * 0.9);
    assert_eq!(incoming_multiplier(zone, Vec3::Y * 5.0, true), 0.9);
}

#[test]
fn movement_boost_is_limited_to_native_and_w12a_locomotion() {
    for id in [20_100, 20_120, 20_210, 703_051, 703_057] {
        assert!(receives_movement_boost(id));
    }
    for id in [-1, 60_000, 70_355, 703_003, 703_060] {
        assert!(!receives_movement_boost(id));
    }
}
