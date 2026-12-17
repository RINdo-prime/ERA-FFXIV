use std::path::Path;

use er_ffxiv_core::audio::cache::ScdAudioStore;
use er_ffxiv_core::avfx::loader::AvfxAssetStore;
use er_ffxiv_core::combat::geometry::CombatHitEngine;
use er_ffxiv_core::combat::target::TargetHandleKey;
use er_ffxiv_core::combat::world_scan::ScannedTarget;
use er_ffxiv_core::companion::{CompanionModel, CompanionVfxAnchor, CompanionVfxEvent, Vec3};
use er_ffxiv_core::ffxiv_assets::DEFAULT_FFXIV_ROOT;

use super::{
    depop_alpha, FrayCompanion, FrayTarget, FRAY_AMBIENT_AVFX, FRAY_COMBO, FRAY_DEPOP_AVFX,
    FRAY_DEPOP_SCD, FRAY_DEPOP_TMB_KEY, FRAY_POP_AVFX, FRAY_POP_SCD, FRAY_POP_TMB_KEY,
};

#[test]
fn fray_20s_summon_executes_all_8_pet17_skills_dashes_hits_and_despawns() {
    let mut fray = FrayCompanion::default();
    let mut combat = CombatHitEngine::new();
    let mut next_cast = 90_000u64;

    let player_pos = Vec3::new(0.0, 0.0, 0.0);
    let player_fwd = Vec3::Z;
    let enemy_handle = TargetHandleKey {
        selector_raw: 0xDEAD,
        block_id_raw: 0xBEEF,
    };
    let enemy_pos = Vec3::new(0.0, 0.0, 10.0);
    let target = FrayTarget {
        handle: enemy_handle,
        world_pos: enemy_pos,
        center_pos: enemy_pos + Vec3::Y * 1.0,
        capsule_radius: 0.6,
    };
    let scanned = [ScannedTarget {
        handle: enemy_handle,
        pos: enemy_pos,
        radius: 0.6,
        height: 2.0,
        hp: 100_000,
        is_locked: true,
    }];

    fray.summon(player_pos, player_fwd, Some(target));
    let spawn = fray.render_state().expect("Fray tracked right after summon");
    assert_eq!(spawn.model, CompanionModel::Fray);
    assert_eq!(spawn.alpha, 0.0, "Fray starts hidden during 0.60s abl031 C011 delay");
    assert_eq!(spawn.ambient_avfx, None);

    let dt = 1.0 / 30.0;
    let mut fired_ids = Vec::new();
    let mut vfx_ids = Vec::new();
    let mut hit_action_ids = Vec::new();
    let mut post_dash_dist = None;
    let mut saw_pop_vfx = false;
    let mut saw_depop_vfx = false;
    let mut a3_samples: Vec<(f32, f32)> = Vec::new();
    let mut depop_anim_samples: Vec<f32> = Vec::new();

    for frame in 1..=750 {
        let t_cast = frame as f32 * dt;
        // Player rolls mid-summon to verify Fray casts are 100% immune to player roll cancellation.
        if frame == 240 || frame == 450 {
            combat.notify_player_roll();
        }
        let dispatches = fray.tick(dt, player_pos, player_fwd, Some(target));
        for d in dispatches {
            fired_ids.push(d.step.action_id);
            if d.step.hit_profile.base_potency > 0 {
                next_cast += 1;
                combat.register_cast(
                    next_cast,
                    d.step.hit_profile,
                    false,
                    false,
                    1.10,
                    600.0,
                    d.origin,
                    d.forward,
                    d.target.map(|t| (t.handle, t.center_pos)),
                );
                combat.bind_companion_origin(next_cast, d.origin, d.forward);
            }
        }
        for ev in fray.drain_events() {
            if let CompanionVfxEvent::Cast(c) = ev {
                assert!(matches!(c.source, CompanionVfxAnchor::Companion(_)));
                assert!(!c.release_tmb.is_empty());
                assert!(!c.avfx_paths.is_empty());
                if c.release_tmb == FRAY_POP_TMB_KEY {
                    saw_pop_vfx = true;
                    assert_eq!(c.avfx_paths, FRAY_POP_AVFX);
                    assert_eq!(c.scd_paths, FRAY_POP_SCD);
                } else if c.release_tmb == FRAY_DEPOP_TMB_KEY {
                    saw_depop_vfx = true;
                    assert_eq!(c.avfx_paths, FRAY_DEPOP_AVFX);
                    assert_eq!(c.scd_paths, FRAY_DEPOP_SCD);
                } else {
                    assert!(!c.scd_paths.is_empty());
                    vfx_ids.push(c.action_id);
                }
            }
        }
        // Record C094 alpha samples at exact 30fps checkpoints:
        // pop: t_cast=0.30s(f=9), 0.70s(f=21), 0.933s(f=28), 1.10s(f=33)
        // depop (original.pap cbbm_ded): t_depop=3.667s(f=710, 110f), 3.967s(f=719, 119f),
        // 4.267s(f=728, 128f, still hidden-alpha active until 141f=f741)
        if matches!(frame, 9 | 21 | 28 | 33 | 710 | 719 | 728) {
            let a = fray.render_state().map(|s| s.alpha).unwrap_or(-1.0);
            a3_samples.push((t_cast, a));
        }
        if matches!(frame, 610 | 640 | 680 | 710 | 727) {
            let st = fray.render_state().expect("Fray active during native cbbm_ded depop");
            assert_eq!(
                st.animation.pap_path,
                "chara/human/c0101/animation/a0034/bt_common/resident/original.pap",
                "depop must play native original.pap cbbm_ded sword-plant kneel"
            );
            assert_eq!(st.animation.clip_index, 0);
            assert_eq!(st.animation.clip_name, "cbbm_ded");
            depop_anim_samples.push(st.anim_time);
        }
        if frame == 230 {
            // Right after 38512 Shadowstride (t = 7.10 + 0.42 = 7.52s, frame ~226)
            let st = fray.render_state().expect("Fray active after Shadowstride");
            post_dash_dist = Some(st.position.distance(enemy_pos));
        }
        let out = combat.evaluate(dt, player_pos, player_fwd, &scanned, |_| None);
        for req in out.damage_requests {
            assert_eq!(req.target_handle, enemy_handle);
            assert!(req.phys_damage > 0.0);
            hit_action_ids.push(req.action_id);
        }
    }

    assert!(saw_pop_vfx, "specialpop ab_2sw031pop0t + FreyPOP_c must trigger at 0.60s");
    assert!(saw_depop_vfx, "original.pap depop ab_2sw031depop0t + FreyDEPOP_c must trigger on dismiss");
    assert_eq!(depop_anim_samples.len(), 5);
    assert!(
        depop_anim_samples[0] < depop_anim_samples[1]
            && depop_anim_samples[1] < depop_anim_samples[2]
            && depop_anim_samples[2] < depop_anim_samples[3]
            && depop_anim_samples[3] < depop_anim_samples[4],
        "depop must forward-play original.pap cbbm_ded smoothly: {depop_anim_samples:.3?}"
    );
    assert!((depop_alpha(0.0) - 1.0).abs() < 1e-4);
    assert!((depop_alpha(110.0 / 30.0) - 1.0).abs() < 1e-4);
    assert!((depop_alpha(118.5 / 30.0) - 0.5).abs() < 1e-4);
    assert!((depop_alpha(127.0 / 30.0) - 0.0).abs() < 1e-4);
    eprintln!("A3 C094 ALPHA SAMPLES: {a3_samples:.3?}");
    assert_eq!(a3_samples.len(), 7);
    assert!((a3_samples[0].1 - 0.0).abs() < 1e-3, "t_cast=0.30s alpha={}", a3_samples[0].1);
    assert!((a3_samples[1].1 - 0.0).abs() < 1e-3, "t_cast=0.70s alpha={}", a3_samples[1].1);
    assert!((a3_samples[2].1 - 0.5).abs() < 0.05, "t_cast=0.933s alpha={}", a3_samples[2].1);
    assert!((a3_samples[3].1 - 1.0).abs() < 1e-3, "t_cast=1.10s alpha={}", a3_samples[3].1);
    assert!((a3_samples[4].1 - 1.0).abs() < 1e-3, "t_depop=110f alpha={}", a3_samples[4].1);
    assert!((a3_samples[5].1 - 0.47).abs() < 0.08, "t_depop=119f alpha={}", a3_samples[5].1);
    assert!((a3_samples[6].1 - 0.0).abs() < 1e-3, "t_depop=128f alpha={}", a3_samples[6].1);

    let expected = vec![17904, 38512, 17906, 17907, 17908, 17909, 25881, 36933];
    assert_eq!(fired_ids, expected, "all 8 Pet[17] skills must fire in exact FFXIV 7.0 order");
    assert_eq!(vfx_ids, expected, "all 8 Pet[17] skills must emit CompanionVfxEvent::Cast");
    let expected_hits = vec![17904, 17906, 17907, 17908, 17909, 25881, 36933];
    assert_eq!(
        hit_action_ids, expected_hits,
        "all 7 damaging Pet[17] skills must land hits on the enemy at their TMB frames"
    );
    let dash_d = post_dash_dist.expect("measured post-dash distance");
    assert!(
        dash_d <= 3.0,
        "38512 Shadowstride must close 10m gap into melee range, got {dash_d:.2}m"
    );
    assert!(
        fray.render_state().is_none() && !fray.is_active(),
        "Fray must cleanly despawn once original.pap cbbm_ded 141f finishes"
    );
}

#[test]
fn fray_open_ground_showcase_completes_8_skills_without_nan_or_drift() {
    let mut fray = FrayCompanion::default();
    let player_pos = Vec3::new(10.0, 2.0, -5.0);
    let player_fwd = Vec3::new(0.6, 0.0, 0.8).normalize();
    fray.summon(player_pos, player_fwd, None);

    let mut fired = Vec::new();
    for _ in 0..750 {
        for d in fray.tick(1.0 / 30.0, player_pos, player_fwd, None) {
            fired.push(d.step.action_id);
        }
        if let Some(st) = fray.render_state() {
            assert!(st.position.is_finite() && st.orientation.is_finite());
            assert!(st.position.distance(player_pos) < 16.0);
        }
    }
    assert_eq!(fired.len(), 8);
    assert!(!fray.is_active());
}

#[test]
fn plugin_living_shadow_summons_fray_and_clears_on_weapon_swap_death_and_world_exit() {
    use er_ffxiv_core::audio::mixer::SkillAudioScheduler;
    use er_ffxiv_core::avfx::sim::AvfxPlayer;
    use er_ffxiv_core::combat::build_stats::PlayerBuildSnapshot;
    use er_ffxiv_core::combat::limit_break::LimitBreakGauge;
    use er_ffxiv_core::combat::target::LockedTargetSnapshot;
    use er_ffxiv_core::game_state::GameSnapshot;
    use er_ffxiv_core::input_mode::ControlMode;
    use er_ffxiv_core::native_items::QuickBarSnapshot;
    use er_ffxiv_core::plugin::{ActionSource, JobPlugin, JobServices};

    use crate::DarkKnightPlugin;

    let mut game = GameSnapshot::default();
    game.in_world = true;
    game.loading_or_cutscene = false;
    let target = LockedTargetSnapshot::default();
    let quick = QuickBarSnapshot::default();
    let build = PlayerBuildSnapshot::default();

    let run_with_services = |plugin: &mut DarkKnightPlugin,
                             game: &GameSnapshot,
                             f: &mut dyn FnMut(&mut DarkKnightPlugin, &mut JobServices<'_>)| {
        let mut avfx = AvfxPlayer::new();
        let mut audio = SkillAudioScheduler::new();
        let mut combat = CombatHitEngine::new();
        let mut lb = LimitBreakGauge::new();
        let mut fallback = 1u64;
        let mut flash = false;
        let mut ctx = JobServices {
            game,
            target: &target,
            quick_items: &quick,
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
            baseline_ar: 500.0,
            fallback_cast_id: &mut fallback,
            flash_requested: &mut flash,
        };
        f(plugin, &mut ctx);
    };

    // 1. Summon 16472 -> Fray active -> weapon swap (on_deactivate) clears immediately
    crate::tests::with_no_anim(|| {
        let mut drk = DarkKnightPlugin::default();
        run_with_services(&mut drk, &game, &mut |p, ctx| {
            p.use_action(16472, ActionSource::Hotkey, ctx);
            assert_eq!(
                p.companion_render_state().map(|r| r.model),
                Some(CompanionModel::Fray)
            );
            p.on_deactivate(ctx);
            assert!(p.companion_render_state().is_none());
        });

        // 2. Summon 16472 -> player death clears immediately
        let mut drk = DarkKnightPlugin::default();
        run_with_services(&mut drk, &game, &mut |p, ctx| {
            p.use_action(16472, ActionSource::Hotkey, ctx);
            assert!(p.companion_render_state().is_some());
        });
        let mut dead_game = game.clone();
        dead_game.music.player_dead = true;
        run_with_services(&mut drk, &dead_game, &mut |p, ctx| {
            p.tick(1.0 / 30.0, false, ctx);
            assert!(p.companion_render_state().is_none());
        });

        // 3. Summon 16472 -> on_world_exit clears immediately
        let mut drk = DarkKnightPlugin::default();
        run_with_services(&mut drk, &game, &mut |p, ctx| {
            p.use_action(16472, ActionSource::Hotkey, ctx);
            assert!(p.companion_render_state().is_some());
        });
        drk.on_world_exit();
        assert!(drk.companion_render_state().is_none());
    });
}

#[test]
fn real_cn_sqpack_loads_all_8_pet17_tmbs_avfx_scd_and_fray_ve0001() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return;
    }
    let mut avfx = AvfxAssetStore::open(root).expect("open AvfxAssetStore");
    let mut audio = ScdAudioStore::open(root).expect("open ScdAudioStore");

    let ambient = avfx
        .load_cached_direct_avfx(FRAY_AMBIENT_AVFX)
        .expect("load Fray ambient ve0001.avfx");
    assert!(!ambient.avfx_triggers.is_empty());
    let pop_vfx = avfx
        .load_tmb_skill(FRAY_POP_TMB_KEY, None, FRAY_POP_AVFX)
        .expect("load Fray specialpop ab_2sw031pop0t.avfx");
    assert!(!pop_vfx.avfx_triggers.is_empty());
    let depop_vfx = avfx
        .load_tmb_skill(FRAY_DEPOP_TMB_KEY, None, FRAY_DEPOP_AVFX)
        .expect("load Fray specialdepop ab_2sw031depop0t.avfx");
    assert!(!depop_vfx.avfx_triggers.is_empty());
    let pop_snd = audio
        .load_tmb_audio(FRAY_POP_TMB_KEY, None, FRAY_POP_SCD)
        .expect("load Fray specialpop SE_VFX_Abi_Drk_FreyPOP_c.scd");
    assert!(!pop_snd.sound_events.is_empty());
    let depop_snd = audio
        .load_tmb_audio(FRAY_DEPOP_TMB_KEY, None, FRAY_DEPOP_SCD)
        .expect("load Fray depop SE_VFX_Abi_Drk_FreyDEPOP_c.scd");
    assert!(!depop_snd.sound_events.is_empty());

    for step in &FRAY_COMBO {
        let vfx = avfx
            .load_tmb_skill(step.release_tmb, step.hit_tmb, step.avfx_paths)
            .unwrap_or_else(|e| panic!("Pet[17] {} TMB/AVFX failed: {e}", step.action_id));
        assert!(
            !vfx.avfx_triggers.is_empty(),
            "Pet[17] {} ({}) loaded 0 AVFX triggers",
            step.action_id,
            step.label
        );
        let snd = audio
            .load_tmb_audio(step.release_tmb, step.hit_tmb, step.scd_paths)
            .unwrap_or_else(|e| panic!("Pet[17] {} TMB/SCD failed: {e}", step.action_id));
        assert!(
            !snd.sound_events.is_empty(),
            "Pet[17] {} ({}) loaded 0 SCD cues",
            step.action_id,
            step.label
        );
    }
}
