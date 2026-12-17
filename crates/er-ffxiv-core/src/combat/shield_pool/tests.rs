use super::*;

fn layer(hp: i32, catalyze: i32, now: Instant) -> ShieldPool {
    let mut pool = ShieldPool::default();
    pool.grant(ShieldKind::Galvanize, hp, Duration::from_secs(30), now);
    pool.grant(ShieldKind::Catalyze, catalyze, Duration::from_secs(30), now);
    pool
}

#[test]
fn no_shield_uses_native_damage() {
    let now = Instant::now();
    let hit = ShieldHit::new(1000, 0);
    assert_eq!(hit.ratio(), 1.0);
    assert_eq!(
        hit.settle(400, &mut ShieldPool::default(), now),
        ShieldSettlement {
            hp: 600,
            hp_damage: 400,
            absorbed: 0,
            broke_blackest_night: false,
        }
    );
}

#[test]
fn seraphic_barrier_adds_real_capacity_and_keeps_galvanize_deployable() {
    let now = Instant::now();
    let mut pool = layer(220, 0, now);
    pool.grant(ShieldKind::Seraphic, 250, Duration::from_secs(30), now);
    pool.grant(ShieldKind::Seraphic, 180, Duration::from_secs(30), now);
    assert_eq!(pool.galvanize(now).unwrap().0, 220);
    assert_eq!(pool.snapshot(1000, now).total_shield, 470);
    let hit = ShieldHit::new(1000, 470);
    let settlement = hit.settle_mitigated(300, &mut pool, now);
    assert_eq!((settlement.hp, settlement.absorbed), (1000, 300));
    assert_eq!(pool.snapshot(1000, now).total_shield, 170);
    assert_eq!(
        pool.snapshot(1000, now + Duration::from_secs(30))
            .total_shield,
        0
    );
}

#[test]
fn half_shield_absorption_and_order_are_exact_at_binary_ratio() {
    let now = Instant::now();
    let mut pool = layer(250, 750, now);
    let hit = ShieldHit::new(1000, 1000);
    assert_eq!(hit.ratio(), 0.5);
    let result = hit.settle(250, &mut pool, now);
    assert_eq!(
        result,
        ShieldSettlement {
            hp: 1000,
            hp_damage: 0,
            absorbed: 500,
            broke_blackest_night: false,
        }
    );
    assert_eq!(
        pool.snapshot(1000, now),
        ShieldSnapshot {
            base_shield: 0,
            catalyze_shield: 500,
            total_shield: 500,
            max_hp: 1000,
        }
    );
}

#[test]
fn a_full_hp_one_shot_inside_shield_capacity_reaches_native_alive() {
    let now = Instant::now();
    let mut pool = layer(750, 250, now);
    let hit = ShieldHit::new(1000, 1000);
    let final_damage = (1800.0 * hit.ratio()).round() as i32;
    assert!(final_damage < hit.native_hp());
    assert_eq!(
        hit.settle(final_damage, &mut pool, now),
        ShieldSettlement {
            hp: 200,
            hp_damage: 800,
            absorbed: 1000,
            broke_blackest_night: false,
        }
    );
}

#[test]
fn equal_capacity_and_overkill_reach_native_death_with_no_remaining_shield() {
    let now = Instant::now();
    for raw in [2000.0, 2200.0] {
        let mut pool = layer(750, 250, now);
        let hit = ShieldHit::new(1000, 1000);
        let final_damage = (raw * hit.ratio()).round() as i32;
        assert!(final_damage >= hit.native_hp());
        assert_eq!(
            hit.settle(final_damage, &mut pool, now),
            ShieldSettlement {
                hp: 0,
                hp_damage: 1000,
                absorbed: 1000,
                broke_blackest_night: false,
            }
        );
        assert_eq!(pool.snapshot(1000, now).total_shield, 0);
    }
}

#[test]
fn ratio_floor_uses_scaled_native_death_threshold_instead_of_one_hp() {
    let now = Instant::now();
    let hit = ShieldHit::new(1, 999);
    assert_eq!(hit.ratio(), 0.05);
    assert_eq!(hit.native_hp(), 50);
    let mut pool = layer(999, 0, now);
    assert_eq!(hit.settle(49, &mut pool, now).hp, 1);
    let mut pool = layer(999, 0, now);
    assert_eq!(hit.settle(50, &mut pool, now).hp, 0);
}

#[test]
fn weaker_group_layer_does_not_reduce_an_existing_shield_and_expiry_is_independent() {
    let now = Instant::now();
    let mut pool = layer(400, 300, now);
    let later = now + Duration::from_secs(10);
    pool.grant(ShieldKind::Galvanize, 200, Duration::from_secs(30), later);
    pool.grant(ShieldKind::Catalyze, 350, Duration::from_secs(30), later);
    assert_eq!(
        pool.galvanize(later),
        Some((400, now + Duration::from_secs(30)))
    );
    let expired = pool.snapshot(1500, now + Duration::from_secs(30));
    assert_eq!((expired.base_shield, expired.catalyze_shield), (0, 350));
    assert_eq!(
        pool.snapshot(1500, now + Duration::from_secs(40))
            .total_shield,
        0
    );
}

#[test]
fn blackest_night_absorbs_before_all_scholar_layers_and_reports_exact_break_once() {
    let now = Instant::now();
    let mut pool = layer(250, 500, now);
    pool.grant(ShieldKind::Seraphic, 100, Duration::from_secs(30), now);
    pool.grant(ShieldKind::BlackestNight, 250, Duration::from_secs(7), now);
    let before_expiry = now + Duration::from_millis(6999);
    let chip = ShieldHit::new(1000, 1100).settle_mitigated(200, &mut pool, before_expiry);
    assert_eq!(
        (chip.hp, chip.absorbed, chip.broke_blackest_night),
        (1000, 200, false)
    );
    assert_eq!(pool.galvanize(before_expiry).unwrap().0, 250);
    let exact = ShieldHit::new(1000, 900).settle_mitigated(50, &mut pool, before_expiry);
    assert_eq!((exact.absorbed, exact.broke_blackest_night), (50, true));
    assert_eq!(pool.snapshot(1000, before_expiry).total_shield, 850);
    let later = ShieldHit::new(1000, 850).settle_mitigated(300, &mut pool, before_expiry);
    assert!(!later.broke_blackest_night);
}

#[test]
fn blackest_night_expiry_never_reports_a_break() {
    let now = Instant::now();
    let expires = now + Duration::from_secs(7);
    let mut pool = layer(200, 0, now);
    pool.grant(ShieldKind::BlackestNight, 250, Duration::from_secs(7), now);
    assert_eq!(pool.snapshot(1000, expires).total_shield, 200);
    let result = ShieldHit::new(1000, 200).settle_mitigated(250, &mut pool, expires);
    assert_eq!(
        (result.hp, result.absorbed, result.broke_blackest_night),
        (950, 200, false)
    );
}
