//! W09c quantitative progression, poise-tier, and training-dummy DPS calibration tests.

use er_ffxiv_core::audio::mixer::SkillAudioScheduler;
use er_ffxiv_core::avfx::sim::AvfxPlayer;
use er_ffxiv_core::combat::build_stats::PlayerBuildSnapshot;
use er_ffxiv_core::combat::geometry::CombatHitEngine;
use er_ffxiv_core::combat::limit_break::LimitBreakGauge;
use er_ffxiv_core::combat::profile::compute_scaled_damage;
use er_ffxiv_core::combat::target::{LockedTargetSnapshot, TargetHandleKey};
use er_ffxiv_core::combat::world_scan::ScannedTarget;
use er_ffxiv_core::game_state::GameSnapshot;
use er_ffxiv_core::hud::HotbarClick;
use er_ffxiv_core::input_mode::ControlMode;
use er_ffxiv_core::native_items::QuickBarSnapshot;
use er_ffxiv_core::plugin::{ActionSource, JobPlugin, JobServices};
use er_ffxiv_core::timeline::{ActionTimeline, TIMELINE_FPS};
use glam::Vec3;

use crate::combat::{effective_potency_for_level, lookup_hit_profile};
use crate::plugin::RedMagePlugin;
use crate::state::{CastOutcome, RdmSkill, RdmUnlockCaps, RedMageState, RejectReason};

#[test]
fn rl_progression_curve_is_monotonic_gates_lb_tiers_and_falls_back_upgrades() {
    // 1. Strict monotonicity across RL 1..=150 for effective_level, unlocked skills, LB tiers, and kit balance.
    let mut prev_lv = 0u32;
    let mut prev_count = 0usize;
    let mut prev_lb = 0u8;
    let mut prev_mult = f32::INFINITY;
    for rl in 1..=150 {
        let caps = RdmUnlockCaps::from_rune_level(rl);
        let cnt = caps.unlocked_skill_count();
        let mult = caps.kit_balance_mult();
        assert!(
            caps.effective_level >= prev_lv,
            "effective_level must be monotonic at RL {rl}: {} < {prev_lv}",
            caps.effective_level
        );
        assert!(
            cnt >= prev_count,
            "unlocked skill count must be monotonic at RL {rl}: {cnt} < {prev_count}"
        );
        assert!(
            caps.max_lb_tier >= prev_lb,
            "max_lb_tier must be monotonic at RL {rl}: {} < {prev_lb}",
            caps.max_lb_tier
        );
        assert!(
            mult <= prev_mult + 1e-6,
            "kit_balance_mult must be non-increasing at RL {rl}: {mult} > {prev_mult}"
        );
        prev_lv = caps.effective_level;
        prev_count = cnt;
        prev_lb = caps.max_lb_tier;
        prev_mult = mult;
    }

    // RL 120, RL 150, max_level(), and [F10] unlock_all_skills all resolve to full Lv.100 Dawntrail kit.
    let c120 = RdmUnlockCaps::from_rune_level(120);
    let c150 = RdmUnlockCaps::from_rune_level(150);
    let all_unlocked = RdmUnlockCaps::from_build(&PlayerBuildSnapshot {
        unlock_all_skills: true,
        rune_level: 1,
        valid: true,
        ..Default::default()
    });
    assert_eq!(c120, RdmUnlockCaps::max_level());
    assert_eq!(c150, c120);
    assert_eq!(all_unlocked, c120);
    assert_eq!(c120.effective_level, 100);
    assert_eq!(c120.max_lb_tier, 3);
    assert_eq!(c120.unlocked_skill_count(), RdmSkill::HOTBAR.len());

    // 2. Exact required_rune_level boundary check for every single one of the 29 hotbar skills.
    for &(_, skill) in &RdmSkill::HOTBAR {
        let req = RdmUnlockCaps::required_rune_level(skill);
        assert!(
            (1..=120).contains(&req),
            "{skill:?} required RL out of bounds: {req}"
        );
        assert!(
            RdmUnlockCaps::from_rune_level(req).is_skill_unlocked(skill),
            "{skill:?} must be unlocked at its required RL {req}"
        );
        if req > 1 {
            assert!(
                !RdmUnlockCaps::from_rune_level(req - 1).is_skill_unlocked(skill),
                "{skill:?} must still be locked at RL {}",
                req - 1
            );
        }
    }

    // 3. RL 1 playable starter core: Jolt, Verthunder, Veraero, Riposte/Enchanted Riposte, Corps, Addle unlocked.
    let mut st = RedMageState::new();
    st.set_caps(RdmUnlockCaps::from_rune_level(1));
    assert_eq!(st.caps().effective_level, 10);
    assert_eq!(st.caps().max_lb_tier, 0);
    for starter in [
        RdmSkill::Jolt,
        RdmSkill::Verthunder,
        RdmSkill::Veraero,
        RdmSkill::Riposte,
        RdmSkill::CorpsACorps,
        RdmSkill::Addle,
    ] {
        assert!(
            st.caps().is_skill_unlocked(starter),
            "RL 1 starter {starter:?} must be unlocked"
        );
    }
    for locked in [
        RdmSkill::Verfire,
        RdmSkill::Verstone,
        RdmSkill::Zwerchhau,
        RdmSkill::Redoublement,
        RdmSkill::Fleche,
        RdmSkill::ContreSixte,
        RdmSkill::Manafication,
        RdmSkill::ViceOfThorns,
        RdmSkill::LimitBreak,
    ] {
        assert!(
            !st.caps().is_skill_unlocked(locked),
            "RL 1 skill {locked:?} must be locked"
        );
        assert_eq!(
            st.try_cast(locked),
            CastOutcome::Rejected(RejectReason::Locked),
            "RL 1 cast of locked {locked:?} must return Rejected(Locked)"
        );
    }
    // Base spell fallbacks at RL 1 (no Lv.62/82/84 upgrades) & no phantom Verfire/Verstone procs.
    assert_eq!(st.resolve(RdmSkill::Jolt).action_id, 7503);
    assert_eq!(st.resolve(RdmSkill::Verthunder).action_id, 7505);
    assert_eq!(st.resolve(RdmSkill::Veraero).action_id, 7507);
    assert!(matches!(st.try_cast(RdmSkill::Jolt), CastOutcome::CastStarted(_)));
    for _ in 0..26 {
        st.tick(0.1, None, true);
    }
    assert!(st.has_dualcast());
    assert!(matches!(
        st.try_cast(RdmSkill::Verthunder),
        CastOutcome::Executed(e) if e.spell.action_id == 7505 && e.spell.potency == 300 && !e.procced_verfire_ready
    ));
    assert_eq!(st.verfire_ready_remaining(), 0.0);

    // 4. LB tier gating aligned 1:1 with Samurai W07c: RL 34=0, RL 35=LB1(203), RL 70=LB2(204), RL 82=LB3(7862).
    st.reset_resources_for_debug();
    st.set_limit_break_tier(3);
    st.set_caps(RdmUnlockCaps::from_rune_level(34));
    assert_eq!(st.effective_lb_tier(), 0);
    assert_eq!(
        st.try_cast(RdmSkill::LimitBreak),
        CastOutcome::Rejected(RejectReason::Locked)
    );
    for (rl, expected_tier, expected_id) in [(35u32, 1u8, 203u32), (70, 2, 204), (82, 3, 7862)] {
        st.reset_resources_for_debug();
        st.set_caps(RdmUnlockCaps::from_rune_level(rl));
        assert_eq!(st.effective_lb_tier(), expected_tier, "RL {rl}");
        assert!(
            matches!(
                st.try_cast(RdmSkill::LimitBreak),
                CastOutcome::CastStarted(s) if s.spell.action_id == expected_id
            ),
            "RL {rl} expected LB action {expected_id}"
        );
    }

    // 5. Snapshot exposes locked + exact required_rl cleanly.
    st.reset_resources_for_debug();
    st.set_caps(RdmUnlockCaps::from_rune_level(50));
    let snap50 = st.snapshot(QuickBarSnapshot::default());
    let fleche = snap50.slots.iter().find(|s| s.skill == RdmSkill::Fleche).unwrap();
    let lb = snap50.slots.iter().find(|s| s.skill == RdmSkill::LimitBreak).unwrap();
    let thorns = snap50
        .slots
        .iter()
        .find(|s| s.skill == RdmSkill::ViceOfThorns)
        .unwrap();
    assert!(!fleche.locked);
    assert!(!lb.locked);
    assert_eq!(lb.required_rl, 35);
    assert!(thorns.locked);
    assert_eq!(thorns.required_rl, 110);
}

#[test]
fn potency_scaling_and_poise_tiers_align_with_samurai_w07c_conventions() {
    // 1. Level-scaled base vs combo/trait potencies in hit profiles (no hardcoded Lv.100 base values).
    assert_eq!(lookup_hit_profile(7505).unwrap().base_potency, 300);
    assert_eq!(lookup_hit_profile(7505).unwrap().combo_potency, 360);
    assert_eq!(lookup_hit_profile(7507).unwrap().base_potency, 300);
    assert_eq!(lookup_hit_profile(7507).unwrap().combo_potency, 360);
    assert_eq!(lookup_hit_profile(25855).unwrap().base_potency, 380);
    assert_eq!(lookup_hit_profile(25855).unwrap().combo_potency, 440);
    assert_eq!(lookup_hit_profile(25856).unwrap().base_potency, 380);
    assert_eq!(lookup_hit_profile(25856).unwrap().combo_potency, 440);
    assert_eq!(lookup_hit_profile(7510).unwrap().base_potency, 260);
    assert_eq!(lookup_hit_profile(7510).unwrap().combo_potency, 380);
    assert_eq!(lookup_hit_profile(7511).unwrap().base_potency, 260);
    assert_eq!(lookup_hit_profile(7511).unwrap().combo_potency, 380);
    assert_eq!(effective_potency_for_level(7510, 30, false), 260);
    assert_eq!(effective_potency_for_level(7510, 62, false), 300);
    assert_eq!(effective_potency_for_level(7510, 84, false), 340);
    assert_eq!(effective_potency_for_level(7510, 94, false), 380);

    // 2. Strict poise hierarchy across all Red Mage tiers (filler < dualcast < enchanted melee < finishers < LB1..LB3).
    let p = |id: u32| lookup_hit_profile(id).unwrap().poise_damage;
    assert!((p(7504) - 5.0).abs() < 1e-4); // Riposte
    assert!((p(7503) - 5.5).abs() < 1e-4); // Jolt (matches Samurai Hakaze 5.5)
    assert!((p(7524) - 6.5).abs() < 1e-4); // Jolt II
    assert!((p(37004) - 7.5).abs() < 1e-4); // Jolt III
    assert!((p(7510) - 7.5).abs() < 1e-4); // Verfire
    assert!((p(7511) - 7.5).abs() < 1e-4); // Verstone
    assert!((p(7505) - 9.0).abs() < 1e-4); // Verthunder
    assert!((p(7507) - 9.0).abs() < 1e-4); // Veraero
    assert!((p(25855) - 10.5).abs() < 1e-4); // Verthunder III
    assert!((p(25856) - 10.5).abs() < 1e-4); // Veraero III
    assert!((p(7527) - 9.5).abs() < 1e-4); // Enchanted Riposte
    assert!((p(7528) - 11.5).abs() < 1e-4); // Enchanted Zwerchhau
    assert!((p(7529) - 15.0).abs() < 1e-4); // Enchanted Redoublement
    assert!((p(7525) - 18.0).abs() < 1e-4); // Verflare
    assert!((p(7526) - 18.0).abs() < 1e-4); // Verholy
    assert!((p(16530) - 20.0).abs() < 1e-4); // Scorch (matches Midare 20.0)
    assert!((p(25858) - 22.0).abs() < 1e-4); // Resolution (matches Ogi Namikiri 22.0)
    assert!((p(37007) - 25.0).abs() < 1e-4); // Prefulgence (matches Tendo 24.0)
    assert!((p(203) - 45.0).abs() < 1e-4); // LB1 Skyshard (exact match to Samurai LB1 45.0)
    assert!((p(204) - 65.0).abs() < 1e-4); // LB2 Starstorm (exact match to Samurai LB2 65.0)
    assert!((p(7862) - 95.0).abs() < 1e-4); // LB3 Vermilion Scourge (exact match to Samurai LB3 95.0)

    assert!(p(7503) < p(7505) && p(7505) < p(7529) && p(7529) < p(7525));
    assert!(p(7525) < p(16530) && p(16530) < p(25858) && p(25858) < p(37007));
    assert!(p(37007) < p(203) && p(203) < p(204) && p(204) < p(7862));

    // 3. Verify live RedMagePlugin -> CombatHitEngine dispatch scales damage with effective_level & kit_balance_mult.
    let measure_jolt_damage = |rl: u32, ar: f32| -> (u32, f32, f32) {
        let mut rdm = RedMagePlugin::new();
        let build = PlayerBuildSnapshot {
            valid: true,
            rune_level: rl,
            effective_ar: ar,
            ..Default::default()
        };
        let game = GameSnapshot {
            in_world: true,
            ..Default::default()
        };
        let handle = TargetHandleKey {
            selector_raw: 99,
            block_id_raw: 1,
        };
        let target = LockedTargetSnapshot {
            locked_on: true,
            handle,
            world_pos: Vec3::Z * 10.0,
            center_pos: Vec3::new(0.0, 0.9, 10.0),
            capsule_height: 1.8,
            is_alive: true,
            ..Default::default()
        };
        let qb = QuickBarSnapshot::default();
        let mut avfx = AvfxPlayer::new();
        let mut audio = SkillAudioScheduler::new();
        let mut combat = CombatHitEngine::new();
        let mut lb = LimitBreakGauge::new();
        let mut fallback_cid = 100u64;
        let mut flash = false;
        let mut services = JobServices {
            game: &game,
            target: &target,
            quick_items: &qb,
            player_forward: Vec3::Z,
            player_moving: false,
            control_mode: ControlMode::Mmo,
            auto_face_target_enabled: true,
            enable_avfx: false,
            avfx_store: None,
            avfx_player: &mut avfx,
            audio_store: None,
            audio_engine: None,
            audio_scheduler: &mut audio,
            combat_engine: &mut combat,
            limit_break: &mut lb,
            recent_dealt_non_dot_damage: 0,
            build: &build,
            baseline_ar: ar,
            fallback_cast_id: &mut fallback_cid,
            flash_requested: &mut flash,
        };
        rdm.on_activate(&mut services);
        rdm.handle_hotbar_click(
            ActionSource::Hotkey,
            HotbarClick::SkillSlot {
                slot_key: 7503,
                action_id: 7503,
            },
            &mut services,
        );
        for _ in 0..25 {
            rdm.tick(0.1, false, &mut services);
        }
        let cid = *services.fallback_cast_id;
        let action_id = rdm.state().resolve(RdmSkill::Jolt).action_id;
        let enemy = ScannedTarget {
            handle,
            pos: Vec3::Z * 10.0,
            radius: 0.6,
            height: 1.8,
            hp: 10_000,
            is_locked: true,
        };
        let mut timeline = ActionTimeline::new(cid, action_id, 2.0, false);
        let dt = 1.0 / TIMELINE_FPS;
        for _ in 0..30 {
            let out = services
                .combat_engine
                .evaluate(dt, Vec3::ZERO, Vec3::Z, &[enemy], |_| Some(&timeline));
            if let Some(req) = out.damage_requests.first() {
                return (
                    action_id,
                    req.phys_damage * req.post_defense_weight,
                    req.poise_damage,
                );
            }
            timeline.step(dt);
        }
        panic!("Jolt hit never fired for RL {rl}");
    };

    let (id15, dmg15, poise15) = measure_jolt_damage(15, 160.0);
    let (id120, dmg120, poise120) = measure_jolt_damage(120, 160.0);
    assert_eq!(id15, 7503);
    assert_eq!(id120, 37004);
    assert!((poise15 - 5.5).abs() < 1e-3);
    assert!((poise120 - 7.5).abs() < 1e-3);
    let expected15 = compute_scaled_damage(170, 160.0, RdmUnlockCaps::from_rune_level(15).kit_balance_mult());
    let expected120 = compute_scaled_damage(360, 160.0, RdmUnlockCaps::from_rune_level(120).kit_balance_mult());
    assert!(
        (dmg15 - expected15).abs() < 1.0,
        "RL 15 Jolt scaled damage mismatch: got {dmg15}, expected {expected15}"
    );
    assert!(
        (dmg120 - expected120).abs() < 1.0,
        "RL 120 Jolt III scaled damage mismatch: got {dmg120}, expected {expected120}"
    );
}

/// Drive a real `RedMageState` state machine through a 120-second single-target dummy rotation
/// (Jolt/Verfire/Verstone -> Dualcast Verthunder/Veraero -> Enchanted melee combo ->
/// Verflare/Verholy -> Scorch -> Resolution + Fleche/Contre Sixte/Corps/Engagement/Embolden/
/// Manafication/Acceleration/Vice of Thorns/Grand Impact/Prefulgence).
fn simulate_rdm_dummy_120s(rl: u32, baseline_ar: f32) -> (f32, f32, f32) {
    let mut st = RedMageState::new();
    let caps = RdmUnlockCaps::from_rune_level(rl);
    st.set_caps(caps);
    let mult = caps.kit_balance_mult();

    let mut total_eff_potency = 0.0f32;
    let mut total_scaled_dmg = 0.0f32;
    let mut total_poise = 0.0f32;

    let mut record = |exec: crate::state::ExecutedSpell, st: &mut RedMageState| {
        let id = exec.spell.action_id;
        st.confirm_hit(id);
        if let Some(profile) = lookup_hit_profile(id) {
            let eff_mult = exec.damage_multiplier * mult;
            total_eff_potency += exec.spell.potency as f32 * eff_mult;
            total_scaled_dmg += compute_scaled_damage(exec.spell.potency, baseline_ar, eff_mult);
            total_poise += profile.poise_damage;
        }
    };

    let dt = 0.05f32;
    let total_secs = 120.0f32;
    let steps = (total_secs / dt).round() as usize;
    let mut mana_threshold = 50u8;
    if caps.effective_level < 35 {
        mana_threshold = 20;
    } else if caps.effective_level < 50 {
        mana_threshold = 35;
    }

    for _ in 0..steps {
        let ev = st.tick(dt, None, true);
        if let Some(exec) = ev.completed_cast {
            record(exec, &mut st);
        }
        if let Some(exec) = ev.dequeued_execution {
            record(exec, &mut st);
        }
        if st.is_casting() {
            continue;
        }

        // Weave oGCDs off cooldown whenever unlocked and ready.
        for ogcd in [
            RdmSkill::LucidDreaming,
            RdmSkill::Embolden,
            RdmSkill::Manafication,
            RdmSkill::ViceOfThorns,
            RdmSkill::Fleche,
            RdmSkill::ContreSixte,
            RdmSkill::CorpsACorps,
            RdmSkill::Engagement,
        ] {
            if ogcd == RdmSkill::LucidDreaming && st.mp() > 7_000 {
                continue;
            }
            if let CastOutcome::Executed(exec) = st.try_cast(ogcd) {
                record(exec, &mut st);
            }
        }
        if !st.has_dualcast() {
            if let CastOutcome::Executed(exec) = st.try_cast(RdmSkill::Acceleration) {
                record(exec, &mut st);
            }
        }

        if st.gcd_remaining() > 0.0 {
            continue;
        }

        // Choose optimal single-target GCD from live snapshot state.
        let snap = st.snapshot(QuickBarSnapshot::default());
        let jolt_id = st.resolve(RdmSkill::Jolt).action_id;
        let vt_id = st.resolve(RdmSkill::Verthunder).action_id;
        let va_id = st.resolve(RdmSkill::Veraero).action_id;
        let zw_combo = snap
            .slots
            .iter()
            .find(|s| s.skill == RdmSkill::Zwerchhau)
            .is_some_and(|s| s.combo && s.usable);
        let rd_combo = snap
            .slots
            .iter()
            .find(|s| s.skill == RdmSkill::Redoublement)
            .is_some_and(|s| s.combo && s.usable);

        let next_gcd = if matches!(jolt_id, 16530 | 25858) {
            RdmSkill::Jolt // Scorch / Resolution
        } else if vt_id == 7525 || va_id == 7526 {
            // Verflare / Verholy: prefer lower mana for guaranteed proc
            if va_id == 7526 && snap.black_mana > snap.white_mana {
                RdmSkill::Veraero
            } else {
                RdmSkill::Verthunder
            }
        } else if rd_combo {
            RdmSkill::Redoublement
        } else if zw_combo {
            RdmSkill::Zwerchhau
        } else if !st.has_dualcast()
            && (snap.magicked_swordplay
                || snap.black_mana.min(snap.white_mana) >= mana_threshold)
        {
            RdmSkill::Riposte
        } else if st.has_dualcast() {
            if snap.black_mana <= snap.white_mana {
                RdmSkill::Verthunder
            } else {
                RdmSkill::Veraero
            }
        } else if jolt_id == 37006 {
            RdmSkill::Jolt // Grand Impact
        } else if snap.verfire_ready_remaining > 0.0
            && (snap.verstone_ready_remaining <= 0.0 || snap.black_mana <= snap.white_mana)
        {
            RdmSkill::Verfire
        } else if snap.verstone_ready_remaining > 0.0 {
            RdmSkill::Verstone
        } else {
            RdmSkill::Jolt
        };

        if let CastOutcome::Executed(exec) = st.try_cast(next_gcd) {
            record(exec, &mut st);
        }
    }

    (
        total_eff_potency / total_secs,
        total_scaled_dmg / total_secs,
        total_poise / total_secs,
    )
}

#[test]
fn sustained_dummy_rotation_pps_and_dps_match_samurai_w07c_at_limgrave_and_endgame() {
    // Reference Samurai W07c sustained effective PPS benchmarks (from job-samurai hit_profiles.rs & actions.rs):
    // - Limgrave (RL 15-30, Fuka 2.17s GCD, Fugetsu 1.13x, Higanbana DoT, kit_balance_mult 1.000): ~190 eff PPS
    // - Endgame  (RL 120-150, full 7.0 + Kaiten kit, kit_balance_mult 0.465): ~196 eff PPS
    const SAM_LIMGRAVE_EFF_PPS: f32 = 190.0;
    const SAM_ENDGAME_EFF_PPS: f32 = 196.0;

    // Limgrave (+0 AR 133): RL 15 & RL 30
    for rl in [15u32, 30] {
        let (eff_pps, scaled_dps, poise_ps) = simulate_rdm_dummy_120s(rl, 133.0);
        let ratio = eff_pps / SAM_LIMGRAVE_EFF_PPS;
        println!("W09c RL {rl:3} (AR 133): eff_pps={eff_pps:.2}, scaled_dps={scaled_dps:.1}, poise/s={poise_ps:.2}, vs_sam={ratio:.3}x");
        assert!(
            (172.0..=208.0).contains(&eff_pps),
            "Limgrave RL {rl} Red Mage eff PPS out of calibrated band: {eff_pps:.2}"
        );
        assert!(
            (0.90..=1.10).contains(&ratio),
            "Limgrave RL {rl} RDM/SAM parity ratio out of band: {ratio:.3} (eff_pps={eff_pps:.2})"
        );
        assert!(
            scaled_dps > 195.0 && scaled_dps < 245.0,
            "Limgrave RL {rl} unmitigated scaled DPS out of band: {scaled_dps:.1}"
        );
        assert!(
            (2.8..=4.5).contains(&poise_ps),
            "Limgrave RL {rl} poise/s out of caster band: {poise_ps:.2}"
        );
    }

    // Mid-game (RL 55 & RL 70, +12 AR 320)
    for rl in [55u32, 70] {
        let (eff_pps, scaled_dps, poise_ps) = simulate_rdm_dummy_120s(rl, 320.0);
        println!("W09c RL {rl:3} (AR 320): eff_pps={eff_pps:.2}, scaled_dps={scaled_dps:.1}, poise/s={poise_ps:.2}");
        assert!(
            (172.0..=208.0).contains(&eff_pps),
            "Mid-game RL {rl} Red Mage eff PPS out of calibrated band: {eff_pps:.2}"
        );
        assert!(
            (3.2..=6.2).contains(&poise_ps),
            "Mid-game RL {rl} poise/s out of band: {poise_ps:.2}"
        );
    }

    // Endgame (+25 AR 580): RL 120 & RL 150
    for rl in [120u32, 150] {
        let (eff_pps, scaled_dps, poise_ps) = simulate_rdm_dummy_120s(rl, 580.0);
        let ratio = eff_pps / SAM_ENDGAME_EFF_PPS;
        println!("W09c RL {rl:3} (AR 580): eff_pps={eff_pps:.2}, scaled_dps={scaled_dps:.1}, poise/s={poise_ps:.2}, vs_sam={ratio:.3}x");
        assert!(
            (175.0..=212.0).contains(&eff_pps),
            "Endgame RL {rl} Red Mage eff PPS out of calibrated band: {eff_pps:.2}"
        );
        assert!(
            (0.89..=1.08).contains(&ratio),
            "Endgame RL {rl} RDM/SAM parity ratio out of band: {ratio:.3} (eff_pps={eff_pps:.2})"
        );
        assert!(
            scaled_dps > 875.0 && scaled_dps < 1070.0,
            "Endgame RL {rl} unmitigated scaled DPS out of band: {scaled_dps:.1}"
        );
        assert!(
            (4.5..=7.2).contains(&poise_ps),
            "Endgame RL {rl} poise/s out of caster/hybrid band: {poise_ps:.2}"
        );
    }
}
