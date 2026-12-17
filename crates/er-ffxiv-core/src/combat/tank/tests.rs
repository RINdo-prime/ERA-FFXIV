use super::*;
use crate::combat::shield_pool::{ShieldHit, ShieldKind, ShieldPool};

fn armed(now: Instant) -> LivingDead {
    LivingDead {
        target: PartyTarget::new(TargetHandleKey::EMPTY, 1),
        phase: LivingDeadPhase::LivingDead,
        until: now + LIVING_DEAD_DURATION,
        healing_quarters: 0,
    }
}

#[test]
fn living_dead_checks_lethality_after_shields_and_sets_a_fresh_walking_dead_window() {
    let now = Instant::now();
    let mut dead = armed(now);
    let mut pool = ShieldPool::default();
    pool.grant(ShieldKind::BlackestNight, 100, Duration::from_secs(7), now);
    let strike = now + Duration::from_secs(6);
    let saved = ShieldHit::new(150, 100).settle_mitigated(249, &mut pool, strike);
    assert_eq!((saved.hp, saved.broke_blackest_night), (1, true));
    assert_eq!(dead.clamp_hit(saved.hp, strike), 1);
    assert_eq!(dead.phase, LivingDeadPhase::LivingDead);
    let lethal = ShieldHit::new(1, 0).settle_mitigated(1, &mut pool, strike);
    assert_eq!(dead.clamp_hit(lethal.hp, strike), 1);
    assert_eq!(dead.phase, LivingDeadPhase::WalkingDead);
    assert_eq!(dead.until, strike + Duration::from_secs(10));
    assert_eq!(dead.clamp_hit(0, strike + Duration::from_secs(5)), 1);
}

#[test]
fn four_quarters_cleanse_even_an_indivisible_hp_pool_and_keep_the_original_expiry() {
    let now = Instant::now();
    let mut dead = armed(now);
    assert_eq!(dead.heal_on_hit(1399, now), 0);
    assert_eq!(dead.clamp_hit(0, now), 1);
    let expiry = dead.until;
    let mut healed = 0;
    for second in 1..=4 {
        healed += dead.heal_on_hit(1399, now + Duration::from_secs(second));
    }
    assert_eq!(healed, 1399);
    assert_eq!(dead.phase, LivingDeadPhase::UndeadRebirth);
    assert_eq!(dead.until, expiry);
    assert_eq!(dead.heal_on_hit(1399, now + Duration::from_secs(5)), 0);
    assert_eq!(dead.clamp_hit(0, now + Duration::from_secs(5)), 0);
    assert!(!dead.expired_lethally(expiry));
}

#[test]
fn only_unhealed_walking_dead_expires_lethally() {
    let now = Instant::now();
    let mut dead = armed(now);
    assert!(!dead.expired_lethally(dead.until));
    assert!(!dead.protects(dead.until));
    dead.clamp_hit(0, now);
    for _ in 0..3 {
        dead.heal_on_hit(1000, now);
    }
    assert!(dead.protects(dead.until - Duration::from_millis(1)));
    assert!(dead.expired_lethally(dead.until));
    assert_eq!(dead.heal_on_hit(1000, dead.until), 0);
}

#[test]
fn native_resource_bridge_awards_dark_arts_once_and_teardown_cannot_kill() {
    let _lock = super::super::party::lock_hit();
    let now = Instant::now();
    let target = PartyTarget::new(TargetHandleKey::EMPTY, 8);
    activate(&[3617]);
    start_living_dead(target, now);
    assert_eq!(clamp_hit(target, 0, now), 1);
    assert_eq!(heal_on_confirmed_hit(16470, target, 1600, now), 0);
    assert_eq!(heal_on_confirmed_hit(3617, target, 1600, now), 400);
    on_blackest_night_broken();
    assert!(dark_arts_active());
    assert!(consume_dark_arts());
    assert!(!consume_dark_arts());
    let other = PartyTarget::new(target.handle, 9);
    assert!(!take_death_at_safe_tick(other, now + LIVING_DEAD_DURATION));
    assert!(living_dead_status(now).is_none());
    start_living_dead(target, now);
    assert_eq!(clamp_hit(target, 0, now), 1);
    assert!(take_death_at_safe_tick(target, now + LIVING_DEAD_DURATION));
    assert!(!take_death_at_safe_tick(target, now + LIVING_DEAD_DURATION));
    start_living_dead(target, now);
    assert_eq!(clamp_hit(target, 0, now), 1);
    arm_hit_reward(123, TankHitReward { mp: 600, ..Default::default() }, now);
    assert!(take_hit_reward(124, now).is_none());
    assert_eq!(take_hit_reward(123, now).unwrap().mp, 600);
    assert!(take_hit_reward(123, now).is_none());
    clear();
    assert!(!take_death_at_safe_tick(target, now + LIVING_DEAD_DURATION));
    assert!(!protects(target, now));
}

#[test]
fn maintank_preset_updates_passive_mitigation_poise_and_enmity_and_clears_on_deactivate() {
    let _lock = super::super::party::lock_hit();
    let now = Instant::now();
    clear();
    assert_eq!(incoming_damage_multiplier(), 1.0);
    assert_eq!(incoming_poise_multiplier(now), 1.0);

    activate(&[3617]);
    assert_eq!(incoming_damage_multiplier(), 1.0);
    assert_eq!(incoming_poise_multiplier(now), 1.0);

    // Solo + Grit -> 0.50x poise, 1.0x passive mitigation
    set_grit_with_enmity(true, DarkKnightPreset::Solo.enmity_multiplier());
    assert_eq!(incoming_damage_multiplier(), 1.0);
    assert_eq!(incoming_poise_multiplier(now), 0.50);

    // Switch live to MainTank -> 0.85x passive mitigation, 0.35x poise with Grit, 1.5x enmity
    set_preset(DarkKnightPreset::MainTank);
    assert_eq!(incoming_damage_multiplier(), 0.85);
    assert_eq!(incoming_poise_multiplier(now), 0.35);
    assert_eq!(TANK.lock().enmity, 1.5);

    // Release Grit in MainTank -> still 0.75x passive poise resilience
    set_grit_with_enmity(false, DarkKnightPreset::MainTank.enmity_multiplier());
    assert_eq!(incoming_poise_multiplier(now), 0.75);

    // Provoke extends guard window (4.5s at 1.5x enmity) and restores 0.35x poise resilience
    let enemy = TargetHandleKey {
        selector_raw: 0x1010_0042,
        block_id_raw: 100,
    };
    provoke(enemy, DarkKnightPreset::MainTank.enmity_multiplier(), now);
    assert_eq!(incoming_poise_multiplier(now + Duration::from_secs(4)), 0.35);
    assert_eq!(incoming_poise_multiplier(now + Duration::from_secs(5)), 0.75);

    // Clear resets everything to neutral 1.0
    clear();
    assert_eq!(incoming_damage_multiplier(), 1.0);
    assert_eq!(incoming_poise_multiplier(now), 1.0);
}
