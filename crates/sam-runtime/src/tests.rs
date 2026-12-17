use er_ffxiv_core::avfx::sim::AvfxPlayer;
use er_ffxiv_core::plugin::{JobAssetContext, JobPlugin};
use hudhook::{imgui::TextureId, windows::core::Error, RenderContext};
use job_scholar::ScholarPlugin;

#[derive(Default)]
struct Uploads(u32);

impl RenderContext for Uploads {
    fn load_texture(&mut self, _: &[u8], _: u32, _: u32) -> Result<TextureId, Error> {
        self.0 += 1;
        Ok(TextureId::new(self.0 as usize))
    }

    fn replace_texture(&mut self, _: TextureId, _: &[u8], _: u32, _: u32) -> Result<(), Error> {
        panic!("retry must not replace a resident atlas");
    }
}

#[test]
fn missing_client_reports_both_store_errors_without_uploading_per_frame() {
    let mut job = ScholarPlugin::default();
    let mut uploads = Uploads::default();
    let missing = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("absent-client-fixture");
    assert!(!missing.exists());
    let mut ctx = JobAssetContext {
        ffxiv_root: &missing,
        render_context: &mut uploads,
        avfx_store: &mut None,
        avfx_player: &mut AvfxPlayer::new(),
        audio_store: &mut None,
        audio_engine: &mut None,
        audio_master_volume: 0.4,
    };
    for _ in 0..60 {
        job.ensure_assets_loaded(&mut ctx).unwrap();
    }
    let stats = job.cache_stats();
    assert!(!stats.assets_loaded);
    assert!(!stats.avfx_status.is_empty() && !stats.audio_status.is_empty());
    assert_eq!(stats.hud_uploads, 1);
    assert_eq!(uploads.0, 1);
}

static RUNTIME_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn registered_jobs_hot_switch_clears_dark_knight_field_and_gauges_in_all_five_modes() {
    let _guard = RUNTIME_TEST_LOCK
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    use er_ffxiv_core::anim_bridge;
    use er_ffxiv_core::combat::target::TargetHandleKey;
    use er_ffxiv_core::combat::{
        combat_pacing, geometry::CombatHitEngine, limit_break::LimitBreakGauge,
    };
    use er_ffxiv_core::game_state::GameSnapshot;
    use er_ffxiv_core::hud::HotbarClick;
    use er_ffxiv_core::input_mode::ControlMode;
    use er_ffxiv_core::plugin::{ActionSource, JobId, JobRegistry, JobServices};

    let mut registry = JobRegistry::new();
    for plugin in super::registered_jobs() {
        registry.register(plugin);
    }
    let previous_bridge = anim_bridge::is_enabled();
    anim_bridge::set_enabled(false);
    combat_pacing::sync_runtime_state(true, Default::default());
    let mut services = JobServices {
        game: &GameSnapshot {
            in_world: true,
            loading_or_cutscene: false,
            ..Default::default()
        },
        target: &Default::default(),
        quick_items: &Default::default(),
        player_forward: [0.0, 0.0, 1.0].into(),
        player_moving: false,
        control_mode: ControlMode::Mmo,
        auto_face_target_enabled: false,
        enable_avfx: false,
        avfx_store: None,
        avfx_player: &mut AvfxPlayer::new(),
        audio_store: None,
        audio_engine: None,
        audio_scheduler: &mut Default::default(),
        combat_engine: &mut CombatHitEngine::new(),
        limit_break: &mut LimitBreakGauge::new(),
        recent_dealt_non_dot_damage: 0,
        build: &Default::default(),
        baseline_ar: 133.0,
        fallback_cast_id: &mut 1_000_000,
        flash_requested: &mut false,
    };
    for mode in [
        JobId::Samurai,
        JobId::RedMage,
        JobId::Scholar,
        JobId::VanillaFallback,
    ] {
        registry
            .switch_to(JobId::DarkKnight, &mut services, None)
            .unwrap();
        let drk = registry.active_plugin_mut().unwrap();
        drk.tick(130.0, false, &mut services);
        for id in [3629, 16470, 3639, 16472] {
            drk.handle_hotbar_click(
                ActionSource::Hotkey,
                HotbarClick::SkillSlot {
                    slot_key: id,
                    action_id: id,
                },
                &mut services,
            );
        }
        let gauge = drk.darkknight_hud_snapshot(TargetHandleKey::EMPTY).unwrap();
        assert!(gauge.grit_active);
        assert_eq!(gauge.darkside_remaining_ms, 30_000);
        assert_eq!(gauge.living_shadow_remaining_ms, 20_000);
        assert_eq!(services.combat_engine.active_cast_count(), 2);
        assert_eq!(
            registry.switch_to(mode, &mut services, None).unwrap().to,
            mode
        );
        assert_eq!(services.combat_engine.active_cast_count(), 0);
        let gauge = registry
            .plugin_by_id(JobId::DarkKnight)
            .unwrap()
            .darkknight_hud_snapshot(TargetHandleKey::EMPTY)
            .unwrap();
        assert_eq!(
            (
                gauge.darkside_remaining_ms,
                gauge.living_shadow_remaining_ms,
                gauge.blood
            ),
            (0, 0, 0)
        );
        assert!(!gauge.grit_active && !gauge.dark_arts_active && gauge.player_buffs.is_empty());
    }
    combat_pacing::disarm_runtime();
    anim_bridge::set_enabled(previous_bridge);
}

#[test]
fn five_state_three_round_hot_switch_verifies_uploads_companions_fields_dormant_cd_and_world_exit() {
    let _guard = RUNTIME_TEST_LOCK
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    use er_ffxiv_core::anim_bridge;
    use er_ffxiv_core::combat::target::TargetHandleKey;
    use er_ffxiv_core::combat::{
        combat_pacing, geometry::CombatHitEngine, limit_break::LimitBreakGauge, party, tank,
    };
    use er_ffxiv_core::companion::CompanionModel;
    use er_ffxiv_core::game_state::GameSnapshot;
    use er_ffxiv_core::hud::HotbarClick;
    use er_ffxiv_core::input_mode::ControlMode;
    use er_ffxiv_core::plugin::{ActionSource, JobId, JobRegistry, JobServices};
    use er_ffxiv_core::weapon_detect::{
        PredictedJob, WeaponHotSnapshot, WEP_TYPE_COLOSSAL_SWORD, WEP_TYPE_GREATSWORD,
        WEP_TYPE_KATANA, WEP_TYPE_SEAL, WEP_TYPE_THRUSTING_SWORD,
    };

    let mut registry = JobRegistry::new();
    for plugin in super::registered_jobs() {
        registry.register(plugin);
    }

    // 1. Verify exact 5-state weapon routing (Colossal Sword & 2H-L Greatsword -> VanillaFallback).
    let snap = |wep_type, arm_style_raw, predicted_job| WeaponHotSnapshot {
        valid: true,
        wep_type,
        arm_style_raw,
        is_unarmed: false,
        is_mounted: false,
        is_two_handed: arm_style_raw >= 2,
        predicted_job,
        ..WeaponHotSnapshot::default()
    };
    assert_eq!(
        registry.evaluate_weapon_snapshot(&snap(WEP_TYPE_COLOSSAL_SWORD, 1, PredictedJob::VanillaFallback)),
        JobId::VanillaFallback
    );
    assert_eq!(
        registry.evaluate_weapon_snapshot(&snap(WEP_TYPE_GREATSWORD, 2, PredictedJob::VanillaFallback)),
        JobId::VanillaFallback
    );
    assert_eq!(
        registry.evaluate_weapon_snapshot(&snap(WEP_TYPE_GREATSWORD, 1, PredictedJob::DarkKnight)),
        JobId::DarkKnight
    );
    assert_eq!(
        registry.evaluate_weapon_snapshot(&snap(WEP_TYPE_GREATSWORD, 3, PredictedJob::DarkKnight)),
        JobId::DarkKnight
    );
    assert_eq!(
        registry.evaluate_weapon_snapshot(&snap(WEP_TYPE_KATANA, 1, PredictedJob::Samurai)),
        JobId::Samurai
    );
    assert_eq!(
        registry.evaluate_weapon_snapshot(&snap(WEP_TYPE_THRUSTING_SWORD, 1, PredictedJob::RedMage)),
        JobId::RedMage
    );
    assert_eq!(
        registry.evaluate_weapon_snapshot(&snap(WEP_TYPE_SEAL, 1, PredictedJob::Scholar)),
        JobId::Scholar
    );

    let previous_bridge = anim_bridge::is_enabled();
    anim_bridge::set_enabled(false);
    combat_pacing::sync_runtime_state(true, Default::default());

    let missing = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("absent-client-fixture");
    let mut uploads = Uploads::default();
    let mut avfx_player = AvfxPlayer::new();
    let mut audio_scheduler = Default::default();
    let mut combat_engine = CombatHitEngine::new();
    let mut limit_break = LimitBreakGauge::new();
    let mut fallback_cid = 2_000_000u64;
    let mut flash = false;
    let game = GameSnapshot {
        in_world: true,
        loading_or_cutscene: false,
        ..Default::default()
    };
    let target = Default::default();
    let quick_items = Default::default();
    let build = Default::default();

    let mut services = JobServices {
        game: &game,
        target: &target,
        quick_items: &quick_items,
        player_forward: [0.0, 0.0, 1.0].into(),
        player_moving: false,
        control_mode: ControlMode::Mmo,
        auto_face_target_enabled: false,
        enable_avfx: false,
        avfx_store: None,
        avfx_player: &mut avfx_player,
        audio_store: None,
        audio_engine: None,
        audio_scheduler: &mut audio_scheduler,
        combat_engine: &mut combat_engine,
        limit_break: &mut limit_break,
        recent_dealt_non_dot_damage: 0,
        build: &build,
        baseline_ar: 580.0,
        fallback_cast_id: &mut fallback_cid,
        flash_requested: &mut flash,
    };

    // 2. Run 3 full 5-state cycles (18 switches: Vanilla -> DRK -> SAM -> RDM -> SCH -> Vanilla x 3).
    let mut total_switches = 0usize;
    let mut round1_uploads = 0u32;
    let click = |id| HotbarClick::SkillSlot {
        slot_key: id,
        action_id: id,
    };

    for round in 0..3usize {
        // -> DarkKnight (via 1H or 2H-R Greatsword)
        let mut actx = JobAssetContext {
            ffxiv_root: &missing,
            render_context: &mut uploads,
            avfx_store: &mut None,
            avfx_player: &mut AvfxPlayer::new(),
            audio_store: &mut None,
            audio_engine: &mut None,
            audio_master_volume: 0.4,
        };
        assert!(registry.switch_to(JobId::DarkKnight, &mut services, Some(&mut actx)).is_some());
        total_switches += 1;
        {
            let drk = registry.active_plugin_mut().unwrap();
            // Advance enough time on round > 0 to confirm dormant cooldown deduction worked!
            drk.tick(0.1, false, &mut services);
            for id in [3629, 16470, 3639, 16472] {
                drk.handle_hotbar_click(ActionSource::Hotkey, click(id), &mut services);
            }
            assert_eq!(
                drk.companion_render_state().map(|c| c.model),
                Some(CompanionModel::Fray),
                "round {round}: Fray must summon"
            );
            let snap = drk.darkknight_hud_snapshot(TargetHandleKey::EMPTY).unwrap();
            assert!(snap.grit_active && snap.living_shadow_remaining_ms == 20_000);
            assert!(services.combat_engine.active_cast_count() >= 2);
            assert!(tank::is_active());
        }

        // -> Samurai (clears DRK companion/field/tank state; DRK cooldown ticks dormant!)
        let mut actx = JobAssetContext {
            ffxiv_root: &missing,
            render_context: &mut uploads,
            avfx_store: &mut None,
            avfx_player: &mut AvfxPlayer::new(),
            audio_store: &mut None,
            audio_engine: &mut None,
            audio_master_volume: 0.4,
        };
        assert!(registry.switch_to(JobId::Samurai, &mut services, Some(&mut actx)).is_some());
        total_switches += 1;
        assert_eq!(services.combat_engine.active_cast_count(), 0);
        assert!(!tank::is_active());
        assert!(registry.plugin_by_id(JobId::DarkKnight).unwrap().companion_render_state().is_none());
        registry.tick_dormant(40.0);

        // -> RedMage
        let mut actx = JobAssetContext {
            ffxiv_root: &missing,
            render_context: &mut uploads,
            avfx_store: &mut None,
            avfx_player: &mut AvfxPlayer::new(),
            audio_store: &mut None,
            audio_engine: &mut None,
            audio_master_volume: 0.4,
        };
        assert!(registry.switch_to(JobId::RedMage, &mut services, Some(&mut actx)).is_some());
        total_switches += 1;
        registry.tick_dormant(40.0);

        // -> Scholar (summon Eos -> Seraph + Aetherflow + Sacred Soil field)
        let mut actx = JobAssetContext {
            ffxiv_root: &missing,
            render_context: &mut uploads,
            avfx_store: &mut None,
            avfx_player: &mut AvfxPlayer::new(),
            audio_store: &mut None,
            audio_engine: &mut None,
            audio_master_volume: 0.4,
        };
        assert!(registry.switch_to(JobId::Scholar, &mut services, Some(&mut actx)).is_some());
        total_switches += 1;
        {
            let sch = registry.active_plugin_mut().unwrap();
            sch.handle_hotbar_click(ActionSource::Hotkey, click(17215), &mut services);
            sch.tick(1.5, false, &mut services);
            assert_eq!(
                sch.companion_render_state().map(|c| c.model),
                Some(CompanionModel::Eos),
                "round {round}: Eos must summon"
            );
            sch.handle_hotbar_click(ActionSource::Hotkey, click(166), &mut services);
            sch.handle_hotbar_click(ActionSource::Hotkey, click(188), &mut services);
            assert!(party::field_snapshot().is_some(), "round {round}: Sacred Soil active");
            sch.handle_hotbar_click(ActionSource::Hotkey, click(16545), &mut services);
            assert_eq!(
                sch.companion_render_state().map(|c| c.model),
                Some(CompanionModel::Seraph),
                "round {round}: Seraph must summon"
            );
        }
        registry.tick_dormant(40.0);

        // -> VanillaFallback (Colossal Sword / 2H-L Greatsword: clears Scholar companion & field)
        assert!(registry.switch_to(JobId::VanillaFallback, &mut services, None).is_some());
        total_switches += 1;
        assert_eq!(services.combat_engine.active_cast_count(), 0);
        assert!(party::field_snapshot().is_none());
        assert!(registry.plugin_by_id(JobId::Scholar).unwrap().companion_render_state().is_none());
        // Dormant ticking across Vanilla completes the 120s Living Shadow & 60s Aetherflow CDs!
        registry.tick_dormant(60.0);

        // Check static HUD upload cap: every job uploads AT MOST ONCE across all rounds!
        for plugin in registry.all_plugins() {
            assert_eq!(
                plugin.cache_stats().hud_uploads,
                1,
                "round {round}: job {:?} must upload HUD atlas exactly once",
                plugin.id()
            );
        }
        if round == 0 {
            round1_uploads = uploads.0;
            assert_eq!(round1_uploads, 4);
        } else {
            assert_eq!(
                uploads.0, round1_uploads,
                "round {round}: hot-switching must never re-upload any HUD atlas"
            );
        }
    }
    assert!(total_switches >= 15, "expected >= 15 hot-switches, ran {total_switches}");

    // 3. Verify world exit clears 100% of transient states AND long cooldowns (zero residue).
    assert!(registry.switch_to(JobId::DarkKnight, &mut services, None).is_some());
    {
        let drk = registry.active_plugin_mut().unwrap();
        drk.tick(0.1, false, &mut services);
        drk.handle_hotbar_click(ActionSource::Hotkey, click(16472), &mut services);
        assert_eq!(
            drk.companion_render_state().map(|c| c.model),
            Some(CompanionModel::Fray)
        );
    }
    registry.on_world_exit_all();
    for plugin in registry.all_plugins() {
        assert!(
            plugin.companion_render_state().is_none(),
            "world exit must clear companion for {:?}",
            plugin.id()
        );
    }
    assert!(party::field_snapshot().is_none());
    assert!(!tank::is_active());
    // Re-entering world immediately allows Living Shadow (120s CD cleared by on_world_exit_all)!
    {
        let drk = registry.active_plugin_mut().unwrap();
        drk.tick(0.1, false, &mut services);
        drk.handle_hotbar_click(ActionSource::Hotkey, click(16472), &mut services);
        assert_eq!(
            drk.companion_render_state().map(|c| c.model),
            Some(CompanionModel::Fray),
            "world exit must reset 120s Living Shadow cooldown cleanly"
        );
    }
    registry.on_world_exit_all();

    combat_pacing::disarm_runtime();
    anim_bridge::set_enabled(previous_bridge);
}
