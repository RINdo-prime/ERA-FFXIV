//! W13d RL 1–120 progression, `[F10]` Solo/MainTank preset calibration, 30s rotation bounds,
//! and greatsword AR/TBN/Living Dead/enmity/poise verification tests.

use std::time::{Duration, Instant};

use er_ffxiv_core::combat::build_stats::{
    compute_effective_build_ar, parse_weapon_upgrade_info, PlayerBuildSnapshot,
};
use er_ffxiv_core::combat::party::PartyTarget;
use er_ffxiv_core::combat::profile::{compute_canonical_hit_params, compute_scaled_damage};
use er_ffxiv_core::combat::shield_pool::{ShieldKind, ShieldPool};
use er_ffxiv_core::combat::tank::{self, DarkKnightPreset, LivingDeadPhase};
use er_ffxiv_core::combat::target::TargetHandleKey;
use er_ffxiv_core::companion::Vec3;
use er_ffxiv_core::plugin::JobPlugin;

use super::actions;
use super::fray::{FrayCompanion, FrayTarget, FRAY_COMBO};
use super::state::{kit_balance_mult, level_for_build, State};
use super::DarkKnightPlugin;

/// Platform-calibrated 1.00x vanilla weapon benchmark in effective PPS (`W07c`/`W09c`).
const VANILLA_GREATSWORD_EFF_PPS: f32 = 160.0;

#[test]
fn rl_1_to_120_level_mapping_upgrade_chains_and_greatsword_ar_are_monotonic() {
    let mut prev_level = 0u8;
    let mut prev_unlocked = 0usize;
    let mut prev_mult = f32::INFINITY;
    let mut prev_fallback_ar = 0.0f32;
    let mut prev_edge_potency = 0u32;
    let mut prev_flood_potency = 0u32;

    for rl in 1..=120u32 {
        let live = PlayerBuildSnapshot {
            valid: true,
            rune_level: rl,
            ..Default::default()
        };
        let sim = PlayerBuildSnapshot {
            sim_rl_override: rl,
            ..Default::default()
        };
        let lv = level_for_build(&live);
        assert_eq!(lv, level_for_build(&sim), "RL {rl} live vs sim_rl mismatch");
        assert_eq!(lv, rl.min(100) as u8);
        assert!(lv >= prev_level);

        let unlocked = actions::ACTIONS.iter().filter(|a| a.level <= lv).count();
        assert!(unlocked >= prev_unlocked, "unlocked count regressed at RL {rl}");

        let mult = kit_balance_mult(lv);
        assert!(mult <= prev_mult + 1e-6, "kit_balance_mult rose at RL {rl}");

        let fallback_ar = compute_effective_build_ar(0, rl, 1.0);
        assert!(fallback_ar >= prev_fallback_ar, "fallback AR regressed at RL {rl}");

        let mut st = State::default();
        st.level = lv;
        let edge = st.resolve(16470).unwrap();
        let flood = st.resolve(16469).unwrap();
        assert!(edge.hit.base_potency >= prev_edge_potency);
        assert!(flood.hit.base_potency >= prev_flood_potency);

        // Verify authentic CN Action.exd replacement boundaries.
        assert_eq!(edge.hit.action_id, if lv >= 74 { 16470 } else { 16467 });
        assert_eq!(flood.hit.action_id, if lv >= 74 { 16469 } else { 16466 });
        assert_eq!(
            st.resolve(7390).unwrap().hit.action_id,
            if lv >= 68 { 7390 } else { 3625 }
        );
        assert_eq!(
            st.resolve(36927).unwrap().hit.action_id,
            if lv >= 92 { 36927 } else { 3636 }
        );

        prev_level = lv;
        prev_unlocked = unlocked;
        prev_mult = mult;
        prev_fallback_ar = fallback_ar;
        prev_edge_potency = edge.hit.base_potency;
        prev_flood_potency = flood.hit.base_potency;
    }

    // Unlock-all override maps any RL to Lv.100 full Dawntrail kit.
    let unlock_all = PlayerBuildSnapshot {
        valid: true,
        rune_level: 1,
        unlock_all_skills: true,
        ..Default::default()
    };
    assert_eq!(level_for_build(&unlock_all), 100);

    // Greatsword (+0..+25 Smithing & +0..+10 Somber) upgrade ratio monotonicity & no Scadutree double-count.
    for (base_id, cap) in [(3_000_000i32, 25u8), (3_050_000, 10)] {
        let mut prev_ratio = -1.0f32;
        for plus in 0..=cap {
            let (lv, somber, ratio) = parse_weapon_upgrade_info(base_id + i32::from(plus), cap);
            assert_eq!(lv, plus);
            assert_eq!(somber, cap == 10);
            assert!(ratio > prev_ratio);
            prev_ratio = ratio;
        }
        assert_eq!(prev_ratio, 1.0);
    }
    assert_eq!(compute_effective_build_ar(640, 120, 2.05), 640.0);

    // Verify Fray Pet[17] combo gates Lv.90 Shadowbringer (25881) and Lv.100 Disesteem (36933).
    let run_fray = |level: u8| -> Vec<u32> {
        let mut fray = FrayCompanion::default();
        let target = FrayTarget {
            handle: TargetHandleKey {
                selector_raw: 0x1010_0001,
                block_id_raw: 100,
            },
            world_pos: Vec3::Z * 4.0,
            center_pos: Vec3::new(0.0, 1.0, 4.0),
            capsule_radius: 0.5,
        };
        fray.summon_at_level(Vec3::ZERO, Vec3::Z, Some(target), level);
        let mut ids = Vec::new();
        for _ in 0..750 {
            for d in fray.tick(1.0 / 30.0, Vec3::ZERO, Vec3::Z, Some(target)) {
                ids.push(d.step.action_id);
            }
        }
        assert!(!fray.is_active(), "Fray must despawn cleanly at Lv.{level}");
        ids
    };
    assert_eq!(run_fray(80), vec![17904, 38512, 17906, 17907, 17908, 17909]);
    assert_eq!(
        run_fray(90),
        vec![17904, 38512, 17906, 17907, 17908, 17909, 25881]
    );
    assert_eq!(
        run_fray(100),
        FRAY_COMBO.iter().map(|s| s.action_id).collect::<Vec<_>>()
    );
}

#[test]
fn drk_poise_hierarchy_scales_cleanly_from_ogcds_to_disesteem() {
    let p = |id: u32| actions::action(id).unwrap().hit.poise_damage;
    assert_eq!(p(3639), 0.0); // periodic ground field
    assert_eq!(p(3629), 0.0); // stance toggle
    assert!(p(16470) < p(3617));
    assert!(p(3617) < p(3623));
    assert!(p(3623) < p(3632));
    assert!(p(3632) < p(7392));
    assert!(p(7392) <= p(36928));
    assert!(p(36928) < p(36929));
    assert!(p(36929) < p(36930));
    assert!(p(36930) < p(36932));
}

/// Drive the real `State` + `FrayCompanion` state machines through an authentic 30-second
/// single-target dummy rotation at any RL `1..=120` and `[F10]` preset.
fn simulate_drk_30s_dummy(rl: u32, preset: DarkKnightPreset, baseline_ar: f32) -> (f32, f32) {
    let mut st = State::default();
    st.level = rl.clamp(1, 100) as u8;
    st.preset = preset;
    let mut fray = FrayCompanion::default();
    let target = FrayTarget {
        handle: TargetHandleKey {
            selector_raw: 0x1010_0001,
            block_id_raw: 100,
        },
        world_pos: Vec3::Z * 2.5,
        center_pos: Vec3::new(0.0, 1.0, 2.5),
        capsule_radius: 0.5,
    };

    let mut total_eff_potency = 0.0f32;
    let mut total_scaled_dmg = 0.0f32;
    let mut field_ticks_left = 0u8;
    let mut field_next_tick = 0.0f32;
    let mut field_mult = 1.0f32;

    let mut record = |potency: u32, mult: f32| {
        if potency > 0 {
            total_eff_potency += potency as f32 * mult;
            total_scaled_dmg += compute_scaled_damage(potency, baseline_ar, mult);
        }
    };

    let try_cast = |st: &mut State,
                    fray: &mut FrayCompanion,
                    slot: u32,
                    t_now: f32,
                    field_ticks: &mut u8,
                    field_next: &mut f32,
                    field_m: &mut f32,
                    record: &mut dyn FnMut(u32, f32)|
     -> bool {
        let Some(act) = st.resolve(slot) else {
            return false;
        };
        let Some(prep) = st.prepare(act, false) else {
            return false;
        };
        let reward = st.hit_reward(prep);
        st.commit(prep, false);
        if let Some(r) = reward {
            st.confirm_hit(r);
        }
        match act.hit.action_id {
            3639 => {
                *field_ticks = 5;
                *field_next = t_now + 3.0;
                *field_m = prep.damage_mult;
            }
            25755 => {
                let carrier = actions::action(25756).unwrap();
                record(carrier.hit.base_potency, prep.damage_mult);
            }
            16472 => {
                fray.summon_at_level(Vec3::ZERO, Vec3::Z, Some(target), st.level);
            }
            _ => {
                let pot = act.hit.effective_potency(prep.combo, false);
                record(pot, prep.damage_mult);
            }
        }
        true
    };

    let dt = 0.05f32;
    let total_secs = 30.0f32;
    let steps = (total_secs / dt).round() as usize;

    for step in 0..steps {
        let t_now = step as f32 * dt;

        // Tick Salted Earth periodic 50-potency pulses.
        if field_ticks_left > 0 && t_now + 1e-4 >= field_next_tick {
            field_ticks_left -= 1;
            field_next_tick += 3.0;
            record(50, field_mult);
        }

        // Tick Fray companion dispatches.
        if fray.is_active() {
            let fray_mult = st.fray_damage_mult();
            for dispatch in fray.tick(dt, Vec3::ZERO, Vec3::Z, Some(target)) {
                record(dispatch.step.hit_profile.base_potency, fray_mult);
            }
        }

        // Weave offensive oGCDs whenever ready (maintain Darkside first, then burst cooldowns).
        if st.darkside_remaining() == 0 {
            if !try_cast(
                &mut st,
                &mut fray,
                16470,
                t_now,
                &mut field_ticks_left,
                &mut field_next_tick,
                &mut field_mult,
                &mut record,
            ) {
                try_cast(
                    &mut st,
                    &mut fray,
                    16469,
                    t_now,
                    &mut field_ticks_left,
                    &mut field_next_tick,
                    &mut field_mult,
                    &mut record,
                );
            }
        }
        for ogcd in [16472, 7390, 3639, 3643, 3641, 25757, 16470] {
            // Avoid wasting MP on Flood when Edge of Darkness/Shadow is unlocked (Lv>=40).
            if ogcd == 16470 && st.level < 40 {
                continue;
            }
            // Only cast Abyssal Drain on single-target if Carve and Spit is not yet unlocked.
            if ogcd == 3641 && st.level >= 60 {
                continue;
            }
            // Detonate Salted Earth via 3639 -> 25755 once active.
            try_cast(
                &mut st,
                &mut fray,
                ogcd,
                t_now,
                &mut field_ticks_left,
                &mut field_next_tick,
                &mut field_mult,
                &mut record,
            );
        }
        if st.level >= 30 && st.level < 40 {
            try_cast(
                &mut st,
                &mut fray,
                16469,
                t_now,
                &mut field_ticks_left,
                &mut field_next_tick,
                &mut field_mult,
                &mut record,
            );
        }

        // Execute optimal single-target GCD when ready.
        if st.gcd_remaining() == 0 {
            let chosen = if st.disesteem_remaining() > 0 && st.level >= 100 {
                36932
            } else if st.delirium().0 > 0 && st.level >= 68 {
                7392
            } else if st.blood >= 50 && st.level >= 62 {
                7392
            } else if st.combo_for(actions::action(3632).unwrap()) && st.level >= 26 {
                3632
            } else if st.combo_for(actions::action(3623).unwrap()) && st.level >= 2 {
                3623
            } else {
                3617
            };
            try_cast(
                &mut st,
                &mut fray,
                chosen,
                t_now,
                &mut field_ticks_left,
                &mut field_next_tick,
                &mut field_mult,
                &mut record,
            );
        }

        st.advance(dt);
    }

    (total_eff_potency / total_secs, total_scaled_dmg / total_secs)
}

#[test]
fn f10_solo_and_maintank_30s_dummy_dps_stay_strictly_inside_target_bands_across_rl_1_to_120() {
    let checkpoints = [
        (1u32, 135.0f32),
        (15, 162.5),
        (30, 200.0),
        (45, 237.5),
        (60, 275.0),
        (70, 300.0),
        (74, 310.0),
        (80, 325.0),
        (90, 350.0),
        (96, 365.0),
        (100, 580.0),
        (120, 640.0),
    ];

    let mut prev_solo_dps = 0.0f32;
    let mut prev_mt_dps = 0.0f32;

    for (rl, ar) in checkpoints {
        let (solo_pps, solo_dps) = simulate_drk_30s_dummy(rl, DarkKnightPreset::Solo, ar);
        let (mt_pps, mt_dps) = simulate_drk_30s_dummy(rl, DarkKnightPreset::MainTank, ar);
        let solo_ratio = solo_pps / VANILLA_GREATSWORD_EFF_PPS;
        let mt_ratio = mt_pps / VANILLA_GREATSWORD_EFF_PPS;
        eprintln!(
            "[W13d 30s] RL {rl:3} (AR {ar:5.1}): Solo={solo_pps:5.1} PPS ({solo_ratio:.3}x, {solo_dps:6.1} DPS) | MainTank={mt_pps:5.1} PPS ({mt_ratio:.3}x, {mt_dps:6.1} DPS)"
        );
        assert!(
            (1.05..=1.20).contains(&solo_ratio),
            "RL {rl} Solo 30s ratio {solo_ratio:.3}x out of [1.05, 1.20] (eff_pps={solo_pps:.1})"
        );
        assert!(
            (0.85..=0.95).contains(&mt_ratio),
            "RL {rl} MainTank 30s ratio {mt_ratio:.3}x out of [0.85, 0.95] (eff_pps={mt_pps:.1})"
        );
        assert!(
            solo_dps > prev_solo_dps,
            "Solo scaled DPS must grow monotonically with RL+AR at RL {rl}: {solo_dps:.1} <= {prev_solo_dps:.1}"
        );
        assert!(
            mt_dps > prev_mt_dps,
            "MainTank scaled DPS must grow monotonically with RL+AR at RL {rl}: {mt_dps:.1} <= {prev_mt_dps:.1}"
        );
        prev_solo_dps = solo_dps;
        prev_mt_dps = mt_dps;
    }

    // Verify canonical pre-defense swing stays identical between Solo and MainTank (post-defense scaling only).
    let (swing_solo, weight_solo) = compute_canonical_hit_params(
        600,
        580.0,
        kit_balance_mult(100) * DarkKnightPreset::Solo.damage_multiplier(),
        1.0,
    );
    let (swing_mt, weight_mt) = compute_canonical_hit_params(
        600,
        580.0,
        kit_balance_mult(100) * DarkKnightPreset::MainTank.damage_multiplier(),
        1.0,
    );
    assert_eq!(swing_solo, swing_mt);
    assert!((weight_mt / weight_solo - 0.80).abs() < 1e-4);
}

#[test]
fn dummy_meter_dps_target_and_maintank_defense_tbn_enmity_poise_match_f10_preset() {
    let job = DarkKnightPlugin::default();
    let solo = job.dps_target();
    assert_eq!((solo.label, solo.low, solo.high), ("孤高暗骑", 1.05, 1.20));

    job.set_combat_settings(DarkKnightPreset::MainTank, false);
    let mt = job.dps_target();
    assert_eq!((mt.label, mt.low, mt.high), ("铁壁主坦", 0.85, 0.95));

    // Preset mitigation, TBN shield thickness, enmity, and poise invariants.
    assert_eq!(DarkKnightPreset::Solo.incoming_damage_multiplier(), 1.0);
    assert_eq!(DarkKnightPreset::MainTank.incoming_damage_multiplier(), 0.85);
    assert_eq!(DarkKnightPreset::Solo.tbn_hp_fraction(), 0.25);
    assert_eq!(DarkKnightPreset::MainTank.tbn_hp_fraction(), 0.35);
    assert_eq!(DarkKnightPreset::Solo.enmity_multiplier(), 1.0);
    assert_eq!(DarkKnightPreset::MainTank.enmity_multiplier(), 1.5);
    assert_eq!(DarkKnightPreset::Solo.poise_damage_multiplier(false), 1.0);
    assert_eq!(DarkKnightPreset::Solo.poise_damage_multiplier(true), 0.50);
    assert_eq!(DarkKnightPreset::MainTank.poise_damage_multiplier(false), 0.75);
    assert_eq!(DarkKnightPreset::MainTank.poise_damage_multiplier(true), 0.35);

    // TBN shield pool absorbs 25% MaxHP in Solo and 35% MaxHP in MainTank across RL HP pools.
    let now = Instant::now();
    for max_hp in [600i32, 1200, 1900, 2100] {
        let solo_shield = ((i64::from(max_hp) * 25) / 100) as i32;
        let mt_shield = ((i64::from(max_hp) * 35) / 100) as i32;
        assert!(mt_shield > solo_shield);
        let mut pool_solo = ShieldPool::default();
        pool_solo.grant(ShieldKind::BlackestNight, solo_shield, Duration::from_secs(7), now);
        assert_eq!(
            pool_solo.absorb(solo_shield, now + Duration::from_secs(3)),
            solo_shield
        );
        assert_eq!(
            pool_solo.snapshot(max_hp, now + Duration::from_secs(3)).total_shield,
            0
        );

        let mut pool_mt = ShieldPool::default();
        pool_mt.grant(ShieldKind::BlackestNight, mt_shield, Duration::from_secs(7), now);
        // Same strike that empties Solo's 25% TBN leaves MainTank's 35% TBN with 10% MaxHP remaining!
        assert_eq!(
            pool_mt.absorb(solo_shield, now + Duration::from_secs(3)),
            solo_shield
        );
        assert_eq!(
            pool_mt.snapshot(max_hp, now + Duration::from_secs(3)).total_shield,
            mt_shield - solo_shield
        );
    }

    // Living Dead (Lv.50) + Grit/Provoke preset bridge self-check.
    tank::activate(&[3617, 3623, 3632]);
    tank::set_preset(DarkKnightPreset::MainTank);
    let target_key = TargetHandleKey {
        selector_raw: 0x1010_0007,
        block_id_raw: 100,
    };
    let player = PartyTarget::new(TargetHandleKey::EMPTY, 1);
    tank::set_grit_with_enmity(true, DarkKnightPreset::MainTank.enmity_multiplier());
    tank::provoke(target_key, DarkKnightPreset::MainTank.enmity_multiplier(), now);
    tank::start_living_dead(player, now);
    assert_eq!(tank::living_dead_status(now).map(|(p, _)| p), Some(LivingDeadPhase::LivingDead));
    tank::clear();
}
