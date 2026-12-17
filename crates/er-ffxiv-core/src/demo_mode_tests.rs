use std::collections::HashMap;
use std::fs;
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;

fn low_level_vitals() -> VitalsState {
    VitalsState {
        hp: 414,
        max_hp: 414,
        max_uncapped_hp: 414,
        base_hp: 414,
        fp: 78,
        max_fp: 78,
        base_fp: 78,
        stamina: 96,
        max_stamina: 96,
        base_stamina: 96,
    }
}

fn high_level_vitals() -> VitalsState {
    VitalsState {
        hp: 2500,
        max_hp: 2500,
        max_uncapped_hp: 2500,
        base_hp: 2500,
        fp: 320,
        max_fp: 320,
        base_fp: 320,
        stamina: 185,
        max_stamina: 185,
        base_stamina: 185,
    }
}

#[test]
fn progression_controller_snapshots_once_and_restores_on_off() {
    let mut ctrl = DemoProgressionController::default();
    let mut unlock = false;
    let mut sim_rl = 25;

    // Off -> RL60 saves (false, 25) and applies (false, 60)
    assert_eq!(ctrl.select(DemoPreset::MidGameRl60, &mut unlock, &mut sim_rl), (true, true));
    assert!(!unlock);
    assert_eq!(sim_rl, 60);

    // User manually overrides during RL60, then switches RL60 -> RL150: original snapshot stays intact
    unlock = true;
    sim_rl = 77;
    assert_eq!(ctrl.select(DemoPreset::EndgameRl150, &mut unlock, &mut sim_rl), (true, true));
    assert!(unlock);
    assert_eq!(sim_rl, 120);

    // RL150 -> ImmortalRL150 keeps original snapshot
    assert_eq!(ctrl.select(DemoPreset::ImmortalRl150, &mut unlock, &mut sim_rl), (true, true));
    assert!(unlock);
    assert_eq!(sim_rl, 120);

    // Re-selecting same preset is a no-op
    assert_eq!(ctrl.select(DemoPreset::ImmortalRl150, &mut unlock, &mut sim_rl), (false, false));

    // Returning to Off restores the original pre-demo snapshot (false, 25)
    assert_eq!(ctrl.select(DemoPreset::Off, &mut unlock, &mut sim_rl), (true, false));
    assert!(!unlock);
    assert_eq!(sim_rl, 25);

    // Selecting Off again is idempotent
    assert_eq!(ctrl.select(DemoPreset::Off, &mut unlock, &mut sim_rl), (false, false));
    assert!(!unlock);
    assert_eq!(sim_rl, 25);
}

#[test]
fn vitals_tracker_switches_all_presets_and_restores_native_idempotently() {
    let mut tracker = DemoVitalsTracker::default();
    let mut v = low_level_vitals();
    let addr = 0x1000_2000;

    // Off -> RL60 with refill
    v.hp = 120;
    v.fp = 10;
    v.stamina = 30;
    assert!(tracker.step(addr, &mut v, DemoPreset::MidGameRl60, None, true));
    assert_eq!((v.hp, v.max_hp, v.max_uncapped_hp, v.base_hp), (1400, 1400, 1400, 1400));
    assert_eq!((v.fp, v.max_fp, v.base_fp), (180, 180, 180));
    assert_eq!((v.stamina, v.max_stamina, v.base_stamina), (120, 120, 120));

    // Steady tick with damage taken does NOT refill or drift
    v.hp = 900;
    assert!(!tracker.step(addr, &mut v, DemoPreset::MidGameRl60, None, false));
    assert_eq!((v.hp, v.max_hp), (900, 1400));

    // RL60 -> RL150 refills to 2200/260/150
    assert!(tracker.step(addr, &mut v, DemoPreset::EndgameRl150, None, true));
    assert_eq!((v.hp, v.max_hp, v.max_fp, v.max_stamina), (2200, 2200, 260, 150));

    // RL150 -> RL60 steps down cleanly to 1400/180/120 without treating 2200 as native
    assert!(tracker.step(addr, &mut v, DemoPreset::MidGameRl60, None, true));
    assert_eq!((v.hp, v.max_hp, v.max_fp, v.max_stamina), (1400, 1400, 180, 120));

    // RL60 -> Off restores original 414/78/96 and clamps current vitals
    assert!(!tracker.step(addr, &mut v, DemoPreset::Off, None, false));
    assert_eq!(v, low_level_vitals());

    // Repeated Off ticks stay strictly idempotent
    assert!(!tracker.step(addr, &mut v, DemoPreset::Off, None, false));
    assert_eq!(v, low_level_vitals());
    assert!(!tracker.has_applied_override());
}

#[test]
fn vitals_tracker_never_downgrades_high_level_character() {
    let mut tracker = DemoVitalsTracker::default();
    let mut v = high_level_vitals();
    let addr = 0x2000_3000;

    v.hp = 1800;
    assert!(tracker.step(addr, &mut v, DemoPreset::MidGameRl60, None, true));
    assert_eq!((v.hp, v.max_hp, v.max_fp, v.max_stamina), (2500, 2500, 320, 185));

    assert!(tracker.step(addr, &mut v, DemoPreset::EndgameRl150, None, true));
    assert_eq!((v.hp, v.max_hp, v.max_fp, v.max_stamina), (2500, 2500, 320, 185));

    // Engine lowers native HP (e.g. player unequips HP talisman: 2500 -> 2300)
    v.max_hp = 2300;
    v.max_uncapped_hp = 2300;
    v.base_hp = 2300;
    assert!(!tracker.step(addr, &mut v, DemoPreset::EndgameRl150, None, false));
    assert_eq!((v.hp, v.max_hp), (2300, 2300));

    // Turning Off preserves the updated native 2300 rather than stale 2500
    assert!(!tracker.step(addr, &mut v, DemoPreset::Off, None, false));
    assert_eq!((v.hp, v.max_hp, v.max_fp, v.max_stamina), (2300, 2300, 320, 185));
}

#[test]
fn vitals_tracker_coordinates_with_fortify_with_zero_drift() {
    let mut tracker = DemoVitalsTracker::default();
    let mut v = low_level_vitals();
    let addr = 0x3000_4000;
    let mut fortify_pair: Option<(i32, i32)> = None;

    // Helper mirroring `party::update_fortify`
    let step_fortify = |v: &mut VitalsState, pair: &mut Option<(i32, i32)>, active: bool| {
        if active && v.hp > 0 {
            if pair.is_none_or(|(_, boosted)| v.max_hp != boosted) {
                let pre = v.max_hp;
                let boosted = pre + (f64::from(pre) * 0.10).round() as i32;
                *pair = Some((pre, boosted));
                v.max_hp = boosted;
            }
        } else if let Some((pre, boosted)) = pair.take() {
            if v.max_hp == boosted {
                v.max_hp = pre;
                v.hp = v.hp.min(pre);
            }
        }
    };

    // Frame 1: RL60 + Fortify turns ON -> 1400 -> 1540
    tracker.step(addr, &mut v, DemoPreset::MidGameRl60, fortify_pair, true);
    step_fortify(&mut v, &mut fortify_pair, true);
    assert_eq!(v.max_hp, 1540);
    assert_eq!(fortify_pair, Some((1400, 1540)));

    // Frames 2..20: repeated ticks MUST NOT treat 1540 as native and compound +10%
    for _ in 0..20 {
        tracker.step(addr, &mut v, DemoPreset::MidGameRl60, fortify_pair, false);
        step_fortify(&mut v, &mut fortify_pair, true);
        assert_eq!(v.max_hp, 1540);
    }

    // Switch RL60 -> RL150 while Fortify is STILL active -> 2200 -> 2420
    tracker.step(addr, &mut v, DemoPreset::EndgameRl150, fortify_pair, true);
    step_fortify(&mut v, &mut fortify_pair, true);
    assert_eq!(v.max_hp, 2420);
    assert_eq!(fortify_pair, Some((2200, 2420)));

    // Switch RL150 -> Off while Fortify is STILL active -> restores 414 -> fortified 455
    tracker.step(addr, &mut v, DemoPreset::Off, fortify_pair, false);
    step_fortify(&mut v, &mut fortify_pair, true);
    assert_eq!(v.max_hp, 455);
    assert_eq!(fortify_pair, Some((414, 455)));

    // Fortify expires -> exact native 414 restored with zero drift
    tracker.step(addr, &mut v, DemoPreset::Off, fortify_pair, false);
    step_fortify(&mut v, &mut fortify_pair, false);
    assert_eq!(v.max_hp, 414);
    assert_eq!(fortify_pair, None);
    assert!(v.hp <= 414);
}

#[test]
fn vitals_tracker_handles_map_reload_and_never_revives_dead_player() {
    let mut tracker = DemoVitalsTracker::default();
    let mut v = low_level_vitals();

    // Dead player does not get revived by a preset refill
    v.hp = 0;
    assert!(!tracker.step(0x4000, &mut v, DemoPreset::MidGameRl60, None, true));
    assert_eq!(v.hp, 0);
    assert_eq!(v.max_hp, 1400);

    // New CSChrDataModule address after map reload resets native snapshot cleanly
    let mut reloaded = VitalsState {
        hp: 650,
        max_hp: 650,
        max_uncapped_hp: 650,
        base_hp: 650,
        fp: 100,
        max_fp: 100,
        base_fp: 100,
        stamina: 110,
        max_stamina: 110,
        base_stamina: 110,
    };
    tracker.step(0x5000, &mut reloaded, DemoPreset::MidGameRl60, None, false);
    assert_eq!(reloaded.max_hp, 1400);
    tracker.step(0x5000, &mut reloaded, DemoPreset::Off, None, false);
    assert_eq!(reloaded.max_hp, 650);
}

#[test]
fn preset_damage_multipliers_ar_floors_and_1hp_lock_preserve_living_dead() {
    assert_eq!(DemoPreset::Off.incoming_damage_mult(), 1.0);
    assert_eq!(DemoPreset::MidGameRl60.incoming_damage_mult(), 0.60);
    assert_eq!(DemoPreset::EndgameRl150.incoming_damage_mult(), 0.45);
    assert_eq!(DemoPreset::ImmortalRl150.incoming_damage_mult(), 0.35);

    assert!(!DemoPreset::Off.immortal_1hp());
    assert!(!DemoPreset::MidGameRl60.immortal_1hp());
    assert!(!DemoPreset::EndgameRl150.immortal_1hp());
    assert!(DemoPreset::ImmortalRl150.immortal_1hp());

    assert_eq!(DemoPreset::MidGameRl60.min_ar(), 320.0);
    assert_eq!(DemoPreset::EndgameRl150.min_ar(), 620.0);
    assert_eq!(DemoPreset::ImmortalRl150.min_ar(), 620.0);

    // Non-party immortal 1 HP floor
    assert_eq!(settle_demo_immortal_hp(2200, 900), 1300);
    assert_eq!(settle_demo_immortal_hp(2200, 5000), 1);
    assert_eq!(settle_demo_immortal_hp(1, 5000), 1);
    assert_eq!(settle_demo_immortal_hp(0, 500), 0);

    // Party hit with BOTH LivingDead (tank_protected) and ImmortalRl150:
    // tank_clamp MUST run first so LivingDead transitions into WalkingDead!
    let mut walking_dead_triggered = false;
    let settled = settle_protected_hp(-800, true, true, |hp| {
        if hp <= 0 {
            walking_dead_triggered = true;
            1
        } else {
            hp
        }
    });
    assert_eq!(settled, 1);
    assert!(walking_dead_triggered);

    // Party hit with ONLY ImmortalRl150 (no LivingDead)
    let mut called = false;
    let settled_immortal_only = settle_protected_hp(-1200, false, true, |hp| {
        called = true;
        hp
    });
    assert_eq!(settled_immortal_only, 1);
    assert!(!called);

    // Party hit with ONLY LivingDead (non-lethal hit does not clamp)
    let settled_nonlethal = settle_protected_hp(450, true, false, |hp| hp);
    assert_eq!(settled_nonlethal, 450);
}

#[test]
fn boss_intro_whitelist_resets_only_undefeated_and_seen_flags() {
    assert_eq!(BOSS_INTRO_WHITELIST.len(), 12);

    // Build mock event flag state covering all 4 (defeated, seen) truth-table combinations
    let mut flags: HashMap<u32, bool> = HashMap::new();
    // 1. Godrick: defeated=false, seen=true -> MUST reset
    flags.insert(10000800, false);
    flags.insert(10000801, true);
    // 2. Margit: defeated=true, seen=true -> MUST NOT reset (already defeated)
    flags.insert(10000850, true);
    flags.insert(10000851, true);
    // 3. Morgott: defeated=false, seen=false -> MUST NOT reset (not seen yet)
    flags.insert(11000800, false);
    flags.insert(11000801, false);
    // 4. Radagon: defeated=false, seen=true -> MUST reset (non-consecutive seen flag 19002500)
    flags.insert(19000800, false);
    flags.insert(19002500, true);
    // 5. Midra: defeated=false, seen=true -> MUST reset (non-consecutive seen flag 28003811)
    flags.insert(28000800, false);
    flags.insert(28003811, true);
    // 6. Messmer: defeated=true, seen=false -> MUST NOT reset
    flags.insert(21010800, true);
    flags.insert(21010801, false);

    let mut reset_flags = Vec::new();
    let count = scan_boss_intro_flags(
        |id| flags.get(&id).copied().unwrap_or(false),
        |entry| {
            reset_flags.push(entry.seen_intro_flag);
        },
    );
    for flag in &reset_flags {
        flags.insert(*flag, false);
    }

    assert_eq!(count, 3);
    assert_eq!(reset_flags, vec![10000801, 19002500, 28003811]);
    assert_eq!(flags.get(&10000801), Some(&false));
    assert_eq!(flags.get(&10000851), Some(&true));
    assert_eq!(flags.get(&19002500), Some(&false));
    assert_eq!(flags.get(&28003811), Some(&false));

    // Second scan is a clean no-op
    let mut second_resets = Vec::new();
    assert_eq!(
        scan_boss_intro_flags(
            |id| flags.get(&id).copied().unwrap_or(false),
            |entry| second_resets.push(entry.seen_intro_flag),
        ),
        0
    );
    assert!(second_resets.is_empty());
}

#[test]
fn isolated_save_backup_creates_w14p_bak_once_without_overwriting() {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("era_ffxiv_w14p_bak_test_{stamp}"));
    let profile = root.join("76561198000000001");
    fs::create_dir_all(&profile).unwrap();

    let save = profile.join(ISOLATED_SAVE_NAME);
    let bak = profile.join(format!("{ISOLATED_SAVE_NAME}{BACKUP_SUFFIX}"));
    fs::write(&save, b"original-sl2-bytes").unwrap();

    assert_eq!(backup_isolated_saves_in_root(&root), 1);
    assert_eq!(fs::read(&bak).unwrap(), b"original-sl2-bytes");

    // Mutate save and re-run: existing `.w14p.bak` MUST NOT be overwritten
    fs::write(&save, b"later-sl2-bytes").unwrap();
    assert_eq!(backup_isolated_saves_in_root(&root), 0);
    assert_eq!(fs::read(&bak).unwrap(), b"original-sl2-bytes");

    let _ = fs::remove_dir_all(&root);
}
