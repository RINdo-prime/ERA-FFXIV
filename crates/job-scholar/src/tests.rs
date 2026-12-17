use er_ffxiv_core::avfx::sim::AvfxPlayer;
use er_ffxiv_core::combat::build_stats::PlayerBuildSnapshot;
use er_ffxiv_core::combat::geometry::CombatHitEngine;
use er_ffxiv_core::combat::limit_break::LimitBreakGauge;
use er_ffxiv_core::combat::world_scan::ScannedTarget;
use er_ffxiv_core::game_state::GameSnapshot;
use er_ffxiv_core::input_mode::ControlMode;
use glam::Vec3;

use super::combat::{BIO, BROIL};
use super::*;

#[test]
fn cast_cancels_early_movement_but_releases_during_slidecast() {
    let mut job = ScholarPlugin::default();
    let mut avfx = AvfxPlayer::new();
    let mut audio = Default::default();
    let mut combat = CombatHitEngine::new();
    let mut limit_break = LimitBreakGauge::new();
    let mut next_id = 1_000_000;
    let mut flash = false;
    let mut ctx = JobServices {
        game: &GameSnapshot::default(),
        target: &Default::default(),
        quick_items: &Default::default(),
        player_forward: Vec3::Z,
        player_moving: false,
        control_mode: ControlMode::Mmo,
        auto_face_target_enabled: false,
        enable_avfx: false,
        avfx_store: None,
        avfx_player: &mut avfx,
        audio_store: None,
        audio_engine: None,
        audio_scheduler: &mut audio,
        combat_engine: &mut combat,
        limit_break: &mut limit_break,
        recent_dealt_non_dot_damage: 0,
        build: &PlayerBuildSnapshot::default(),
        baseline_ar: 133.0,
        fallback_cast_id: &mut next_id,
        flash_requested: &mut flash,
    };
    job.dispatch(ActionSource::Hotkey, BROIL.action_id, &mut ctx);
    assert_eq!(job.cast.as_ref().unwrap().elapsed, 0.0);
    ctx.player_moving = true;
    job.tick(0.25, false, &mut ctx);
    assert!(job.cast.is_none());
    assert_eq!(job.state.mp, MAX_MP);
    assert_eq!(ctx.combat_engine.active_cast_count(), 0);

    ctx.player_moving = false;
    job.dispatch(ActionSource::Hotkey, BROIL.action_id, &mut ctx);
    assert_eq!(job.cast.as_ref().unwrap().elapsed, 0.0);
    for _ in 0..4 {
        job.tick(0.25, false, &mut ctx);
    }
    ctx.player_moving = true;
    for _ in 0..2 {
        job.tick(0.25, false, &mut ctx);
    }
    assert!(job.cast.is_none());
    assert_eq!(job.state.mp, MAX_MP - 400);
    assert_eq!(ctx.combat_engine.active_cast_count(), 1);
    job.on_deactivate(&mut ctx);
    assert_eq!(ctx.combat_engine.active_cast_count(), 0);

    assert!(job.state.cooldown(actions::skill(BROIL.action_id).unwrap()) > 0.0);
    job.tick_dormant(2.5);
    job.dispatch(ActionSource::Hotkey, BIO.action_id, &mut ctx);
    assert!(job.cast.is_none());
    assert_eq!(job.state.mp, MAX_MP - 800);
    assert_eq!(ctx.combat_engine.active_cast_count(), 1);

    job.tick(1.0, false, &mut ctx);
    job.dispatch(ActionSource::Hotkey, 166, &mut ctx);
    assert_eq!(job.state.stacks, 3);
    job.on_deactivate(&mut ctx);
    job.tick_dormant(12.5);
    job.on_activate(&mut ctx);
    let flow = actions::skill(166).unwrap();
    assert_eq!(job.state.cooldown(flow), 47.5);
    job.dispatch(ActionSource::Hotkey, 166, &mut ctx);
    assert_eq!(job.state.stacks, 0);
    job.on_deactivate(&mut ctx);
    job.tick_dormant(47.5);
    assert!(job.state.prepare(flow).is_some());
    job.on_world_exit();
    assert_eq!(job.state.cooldown(flow), 0.0);
}

#[test]
fn bio_confirms_single_target_without_an_initial_damage_request() {
    let mut engine = CombatHitEngine::new();
    let mut job = ScholarPlugin::default();
    let target = ScannedTarget {
        handle: TargetHandleKey {
            selector_raw: 0x1010_0001,
            block_id_raw: 100,
        },
        pos: Vec3::Z * 10.0,
        radius: 0.5,
        height: 1.8,
        hp: 100,
        is_locked: true,
    };
    assert!(engine.register_cast(
        123,
        &BIO,
        false,
        false,
        1.0,
        300.0,
        Vec3::ZERO,
        Vec3::Z,
        Some((target.handle, target.pos)),
    ));
    let mut applied = 0;
    for _ in 0..30 {
        let out = engine.evaluate(1.0 / 30.0, Vec3::ZERO, Vec3::Z, &[target], |_| None);
        assert!(out.damage_requests.is_empty());
        for (handle, ar, mult, action_id) in out.dot_applications {
            assert_eq!(handle, target.handle);
            job.dots.apply(handle, ar, mult, action_id);
            applied += 1;
        }
    }
    assert_eq!(applied, 1);
    assert_eq!(job.dots.remaining(target.handle), 30.0);
    job.on_world_exit();
    assert_eq!(job.dots.remaining(target.handle), 0.0);
}

#[test]
fn audited_release_slots_preserve_frozen_actions_and_all_45_new_slots() {
    let audit = include_str!("../../../tests/data/W12a-scholar-source.tsv");
    for skill in actions::SKILLS {
        let columns = audit
            .lines()
            .map(|line| line.split('\t').collect::<Vec<_>>())
            .find(|row| row[0].parse::<u32>() == Ok(skill.id))
            .unwrap();
        assert_eq!(
            skill.mp,
            columns[11].parse::<u32>().unwrap(),
            "Action {}",
            skill.id
        );
        assert_eq!(
            skill.icon_id,
            columns[5].parse::<u32>().unwrap(),
            "Action {}",
            skill.id
        );
    }
    let entries = audit.lines().filter_map(|line| {
        let mut row = line.split('\t');
        let slot: i32 = row.next()?.strip_prefix("a000_")?.parse().ok()?;
        if row.next()? != "release" {
            return None;
        }
        Some((slot, row.next()?, row.next()?.parse::<u32>().ok()?))
    });
    for ((slot, timeline, action_id), mapped) in entries.zip(slots::RELEASE_SLOTS) {
        assert_eq!(
            (mapped.slot, mapped.timeline, mapped.representative_action),
            (slot, timeline, action_id)
        );
    }
    let new_slots: Vec<_> = slots::RELEASE_SLOTS
        .iter()
        .map(|s| s.slot)
        .filter(|&s| s >= 703005)
        .collect();
    assert_eq!(new_slots, (703005..=703049).collect::<Vec<_>>());
    assert_eq!(slots::release_slot(17869), Some(703005));
    assert_eq!(slots::release_slot(17870), Some(703009));
    assert_eq!(slots::release_slot(17864), Some(703006));
    assert_eq!(slots::release_slot(17865), Some(703011));
    assert_eq!(slots::release_slot(25865), Some(703001));
    assert_eq!(slots::release_slot(16540), Some(703002));
    assert_eq!(
        slots::LIMIT_BREAK_SLOTS.map(|s| (s.start_slot, s.loop_slot, s.release_slot)),
        [
            (703058, 703059, 703018),
            (703058, 703059, 703019),
            (703060, 703061, 703025)
        ]
    );
}

#[test]
fn w12c_player_command_slots_match_the_packed_scholar_actions() {
    for (action, slot) in [
        (16537, 703029), (16538, 703029), (16543, 703029),
        (17215, 703041), (17216, 703041), (37037, 703023),
    ] {
        assert_eq!(crate::slots::release_slot(action), Some(slot), "{action}");
    }
    assert_eq!(crate::slots::release_slot(7869), None);
}

#[test]
fn default_layout_has_fairy_commands_and_contextual_base_actions() {
    let bar = actions::hotbar().map(|s| s.map(|s| s.id));
    assert_eq!(
        &bar[12..16],
        &[Some(25865), Some(16540), Some(17870), Some(25866)]
    );
    let state = ScholarState::default();
    for id in [16537, 16538, 16543, 16545, 7437, 37014] {
        let slot = bar.into_iter().flatten().find(|&slot| slot == id).unwrap();
        assert!(state.prepare(state.action(slot).unwrap()).is_none());
    }
    assert_eq!(state.prepare(state.action(17215).unwrap()).unwrap().cast_secs, 1.5);
    for id in [16546, 7869, 37015, 37016, 37037] {
        assert!(!bar.contains(&Some(id)));
        assert!(state.prepare(actions::skill(id).unwrap()).is_none());
    }
}

#[test]
fn w12b_saved_layout_keeps_custom_keys_when_contextual_actions_are_reassigned() {
    use er_ffxiv_core::keybinds::{KeybindProfile, KeybindStore};
    let job = ScholarPlugin::default();
    let catalog = job.hotbar_catalog();
    let mut old = KeybindProfile::defaults(&catalog);
    old.actions[0] = Some(37015);
    old.actions[10] = Some(16546);
    old.actions[33] = Some(7561);
    old.actions[34] = Some(37016);
    let mut store = KeybindStore::default();
    store.set(JobId::Scholar as u8, old.clone());
    let migrated = store.for_job_with_replacements(JobId::Scholar as u8, &catalog, job.hotbar_action_replacements());
    assert_eq!(migrated.keys, old.keys);
    assert_eq!(migrated.actions[0], Some(16538));
    assert_eq!(migrated.actions[10], Some(16537));
    assert_eq!(migrated.actions[33], Some(7561));
    assert_eq!(migrated.actions[34], Some(16543));
}

#[test]
fn summon_via_hotbar_can_be_cancelled_and_f10_appearance_updates_live_scene() {
    let mut job = ScholarPlugin::default();
    let mut avfx = AvfxPlayer::new();
    let mut audio = Default::default();
    let mut combat = CombatHitEngine::new();
    let mut limit_break = LimitBreakGauge::new();
    let game = GameSnapshot::default();
    let mut dead = game;
    dead.music.player_dead = true;
    let mut next_id = 0;
    let mut flash = false;
    let mut ctx = JobServices {
        game: &game,
        target: &Default::default(),
        quick_items: &Default::default(),
        player_forward: Vec3::Z,
        player_moving: false,
        control_mode: ControlMode::Mmo,
        auto_face_target_enabled: false,
        enable_avfx: false,
        avfx_store: None,
        avfx_player: &mut avfx,
        audio_store: None,
        audio_engine: None,
        audio_scheduler: &mut audio,
        combat_engine: &mut combat,
        limit_break: &mut limit_break,
        recent_dealt_non_dot_damage: 0,
        build: &Default::default(),
        baseline_ar: 133.0,
        fallback_cast_id: &mut next_id,
        flash_requested: &mut flash,
    };
    let summon = HotbarClick::SkillSlot { slot_key: 17215, action_id: 17215 };
    job.handle_hotbar_click(ActionSource::Hotkey, summon, &mut ctx);
    job.tick(0.75, false, &mut ctx);
    assert!(job.companion_render_state().is_none());
    job.on_player_roll(&mut ctx);
    assert_eq!(job.state.mp, MAX_MP);
    job.handle_hotbar_click(ActionSource::MmoHotbar, summon, &mut ctx);
    job.tick(0.75, false, &mut ctx);
    assert!(job.companion_render_state().is_none());
    job.tick(0.75, false, &mut ctx);
    assert_eq!(job.state.mp, MAX_MP - 200);
    assert_eq!(job.companion_render_state().unwrap().model, er_ffxiv_core::companion::CompanionModel::Eos);
    assert!(matches!(&job.drain_companion_vfx_events()[..], [CompanionVfxEvent::Cast(c)] if c.action_id == 17215));
    job.settings.lock().unwrap().fairy_appearance = FairyForm::Selene;
    job.tick(0.01, false, &mut ctx);
    let render = job.companion_render_state().unwrap();
    assert_eq!(render.model, er_ffxiv_core::companion::CompanionModel::Selene);
    assert!(render.ambient_avfx.unwrap().ends_with("/b0002/vfx/eff/vm0001.avfx"));
    ctx.game = &dead;
    job.tick(0.01, false, &mut ctx);
    assert!(job.companion_render_state().is_none());
    ctx.game = &game;
    job.tick(1.0, false, &mut ctx);
    job.handle_hotbar_click(ActionSource::Hotkey, summon, &mut ctx);
    job.tick(1.5, false, &mut ctx);
    assert!(job.companion_render_state().is_some());
    job.on_deactivate(&mut ctx);
    assert!(job.companion_render_state().is_none());
}

#[test]
fn live_job_limit_break_dispatch_consumes_only_after_two_second_release() {
    let mut job = ScholarPlugin::default();
    let mut avfx = AvfxPlayer::new();
    let mut audio = Default::default();
    let mut combat = CombatHitEngine::new();
    let mut limit_break = LimitBreakGauge::new();
    let mut next_id = 1_000_000;
    let mut flash = false;
    let mut ctx = JobServices {
        game: &GameSnapshot::default(),
        target: &Default::default(),
        quick_items: &Default::default(),
        player_forward: Vec3::Z,
        player_moving: false,
        control_mode: ControlMode::Souls,
        auto_face_target_enabled: false,
        enable_avfx: false,
        avfx_store: None,
        avfx_player: &mut avfx,
        audio_store: None,
        audio_engine: None,
        audio_scheduler: &mut audio,
        combat_engine: &mut combat,
        limit_break: &mut limit_break,
        recent_dealt_non_dot_damage: 0,
        build: &PlayerBuildSnapshot::default(),
        baseline_ar: 133.0,
        fallback_cast_id: &mut next_id,
        flash_requested: &mut flash,
    };
    for (tier, id) in [(1, 206), (2, 207), (3, 4247)] {
        ctx.limit_break.debug_set_tier(tier);
        job.dispatch(ActionSource::Hotkey, id, &mut ctx);
        assert_eq!(job.cast.as_ref().unwrap().prepared.cast_secs, 2.0);
        job.tick(1.9, false, &mut ctx);
        assert_eq!(ctx.limit_break.tier(), tier);
        job.on_player_roll(&mut ctx);
        assert_eq!(ctx.limit_break.tier(), tier);
        job.dispatch(ActionSource::Hotkey, id, &mut ctx);
        job.tick(2.0, false, &mut ctx);
        assert_eq!(ctx.limit_break.tier(), 0);
        assert_eq!(ctx.limit_break.total_consumed_casts(), u64::from(tier));
    }
}

#[test]
fn baneful_applies_to_primary_and_secondary_inside_five_metres() {
    let profile = combat::profile(37012).unwrap();
    let enemy = |idx: u64, pos: Vec3| ScannedTarget {
        handle: TargetHandleKey {
            selector_raw: (0x1010_0000 + idx) as _,
            block_id_raw: 100,
        },
        pos,
        radius: 0.5,
        height: 1.8,
        hp: 100,
        is_locked: idx == 1,
    };
    let primary = enemy(1, Vec3::Z * 10.0);
    let nearby = enemy(2, primary.pos + Vec3::X * 4.5);
    let outside = enemy(3, primary.pos + Vec3::X * 6.0);
    let mut engine = CombatHitEngine::new();
    assert!(engine.register_cast(
        10,
        profile,
        false,
        false,
        1.05,
        300.0,
        Vec3::ZERO,
        Vec3::Z,
        Some((primary.handle, primary.pos))
    ));
    let mut targets = Vec::new();
    for _ in 0..30 {
        let output = engine.evaluate(
            1.0 / 30.0,
            Vec3::ZERO,
            Vec3::Z,
            &[primary, nearby, outside],
            |_| None,
        );
        assert!(output.damage_requests.is_empty());
        targets.extend(
            output
                .dot_applications
                .into_iter()
                .map(|(target, _, _, id)| (target, id)),
        );
    }
    assert_eq!(targets, [(primary.handle, 37012), (nearby.handle, 37012)]);
}

#[test]
fn sacred_soil_locks_logical_field_and_avfx_dome_to_same_world_point_in_both_modes() {
    use er_ffxiv_core::avfx::loader::AvfxAssetStore;
    use er_ffxiv_core::skeleton::PlayerSkeletonSnapshot;
    let root = er_ffxiv_core::ffxiv_assets::resolve_ffxiv_root();
    let mut store = root.join("game/sqpack").is_dir().then(|| {
        AvfxAssetStore::open(&root).expect("local SqPack was found but could not be opened")
    });
    if std::env::var_os("ERA_REQUIRE_LOCAL_ASSETS").is_some() {
        assert!(store.is_some(), "strict asset run requires a local client");
    }
    if let Some(s) = store.as_mut() {
        let _ = s.load_direct_avfx(
            cast_runtime::SOIL_DOME_MEDIA_ID,
            cast_runtime::SOIL_DOME_AVFX_PATH,
            "Sacred Soil dome",
        );
    }

    let mut job = ScholarPlugin::default();
    let mut avfx = AvfxPlayer::new();
    let mut audio = Default::default();
    let mut combat = CombatHitEngine::new();
    let mut limit_break = LimitBreakGauge::new();
    let mut next_id = 1_000_000;
    let mut flash = false;
    let initial_pos = Vec3::new(2.0, 0.0, -3.0);
    let moved_pos = Vec3::new(14.0, 0.0, 7.0);
    let aimed_pos = Vec3::new(8.0, 0.0, -11.0);
    let mut game = GameSnapshot::default();
    game.player_pos = initial_pos;

    // 1. Instant mode (`ground_aim = false`): places both logical field and AVFX dome at player/target snapshot.
    job.state.stacks = 3;
    avfx.set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(initial_pos, Vec3::NEG_Z));
    {
        let mut ctx = JobServices {
            game: &game,
            target: &Default::default(),
            quick_items: &Default::default(),
            player_forward: Vec3::NEG_Z,
            player_moving: false,
            control_mode: ControlMode::Mmo,
            auto_face_target_enabled: false,
            enable_avfx: store.is_some(),
            avfx_store: store.as_ref(),
            avfx_player: &mut avfx,
            audio_store: None,
            audio_engine: None,
            audio_scheduler: &mut audio,
            combat_engine: &mut combat,
            limit_break: &mut limit_break,
            recent_dealt_non_dot_damage: 0,
            build: &PlayerBuildSnapshot::default(),
            baseline_ar: 133.0,
            fallback_cast_id: &mut next_id,
            flash_requested: &mut flash,
        };
        job.handle_ground_or_skill(ActionSource::Hotkey, 188, &mut ctx);
    }
    avfx.set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(moved_pos, Vec3::X));
    avfx.update(1.0 / 30.0, moved_pos, Vec3::X);
    if let Some(assets) = store.as_ref() {
        let particles = avfx.probe_frame_particles(
            assets, glam::Mat4::IDENTITY, Vec3::X, Vec3::Y, initial_pos + Vec3::Z * 4.5,
            Vec3::NEG_Z, moved_pos, Vec3::X,
        );
        let decal = particles.iter().find(|p| {
            p.effect_path.ends_with("abi_swl053g.avfx") && p.ptcl_idx == 8 && p.decal_count > 0
        }).expect("first-frame field decal");
        eprintln!("decal span={:?} alpha={} rgb={}", decal.bbox_size, decal.max_alpha, decal.max_rgb);
        assert!(decal.max_alpha > 0.6 && decal.max_rgb > 2.0);
        for axis in [0, 2] {
            assert!(decal.bbox_size[axis] >= 2.0 * support::SOIL_RADIUS - 0.05);
        }
    }
    avfx.notify_player_roll();
    avfx.update(0.25, moved_pos, Vec3::X);

    let instant_field = job.field_snapshot().expect("instant Sacred Soil logical field active");
    assert_eq!(instant_field.radius, 15.0);
    for (distance, inside) in [(8.1, true), (15.0, true), (15.01, false)] {
        assert_eq!(party::in_field(initial_pos + Vec3::X * distance, instant_field.position, instant_field.radius), inside);
    }
    assert!((instant_field.position - initial_pos).length() <= 1e-4);
    if let Some(assets) = store.as_ref() {
        // Per-triangle culling hides the near side from outside the dome. Measure the
        // complete shell from inside, and verify the lateral span from outside too.
        for (distance, axes) in [(4.5, &[0_usize, 2][..]), (25.0, &[0][..])] {
            let camera = initial_pos + Vec3::Z * distance;
            let vp = glam::Mat4::perspective_infinite_reverse_rh(1.0, 16.0 / 9.0, 0.1)
                * glam::Mat4::look_at_rh(camera, initial_pos, Vec3::Y);
            let particles = avfx.probe_frame_particles(
                assets, vp, Vec3::X, Vec3::Y, camera, Vec3::NEG_Z, moved_pos, Vec3::X,
            );
            let dome = particles.iter().find(|p| {
                p.effect_path.ends_with("abi_swl053g.avfx") && p.ptcl_idx == 6 && p.vert_count > 0
            }).expect("real dome geometry after movement and roll");
            eprintln!("dome distance={distance} span={:?} vertices={}", dome.bbox_size, dome.vert_count);
            for &axis in axes {
                assert!((dome.bbox_size[axis] * 0.5 - instant_field.radius).abs() <= 0.05,
                    "dome span {:?}, logical radius {}", dome.bbox_size, instant_field.radius);
            }
        }
        let dome_positions = avfx.world_locked_field_positions();
        assert_eq!(dome_positions.len(), 1, "instant Sacred Soil dome must survive roll");
        let delta = dome_positions[0] - instant_field.position;
        assert!(
            delta.x.hypot(delta.z) <= 0.01 && delta.y.abs() <= 0.10,
            "instant AVFX dome {:?} must match logical field {:?}",
            dome_positions[0],
            instant_field.position
        );
    }

    // 2. Ground-aim mode (`ground_aim = true`): places both logical field and AVFX dome at remote aimed point.
    job.settings.lock().unwrap().ground_aim = true;
    job.state = ScholarState::default();
    job.state.stacks = 3;
    game.player_pos = initial_pos;
    avfx.set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(initial_pos, Vec3::NEG_Z));
    {
        let mut ctx = JobServices {
            game: &game,
            target: &Default::default(),
            quick_items: &Default::default(),
            player_forward: Vec3::NEG_Z,
            player_moving: false,
            control_mode: ControlMode::Mmo,
            auto_face_target_enabled: false,
            enable_avfx: store.is_some(),
            avfx_store: store.as_ref(),
            avfx_player: &mut avfx,
            audio_store: None,
            audio_engine: None,
            audio_scheduler: &mut audio,
            combat_engine: &mut combat,
            limit_break: &mut limit_break,
            recent_dealt_non_dot_damage: 0,
            build: &PlayerBuildSnapshot::default(),
            baseline_ar: 133.0,
            fallback_cast_id: &mut next_id,
            flash_requested: &mut flash,
        };
        job.handle_ground_or_skill(ActionSource::Hotkey, 188, &mut ctx);
        assert_eq!(job.ground_target_preview(initial_pos).unwrap().radius, 15.0);
        job.update_ground_target(true, Some(aimed_pos), &mut ctx);
        job.handle_ground_or_skill(ActionSource::Hotkey, 188, &mut ctx);
    }
    avfx.set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(moved_pos, Vec3::X));
    for _ in 0..10 {
        avfx.update(1.0 / 30.0, moved_pos, Vec3::X);
    }
    avfx.notify_player_roll();
    avfx.update(0.25, moved_pos, Vec3::X);

    let aimed_field = job.field_snapshot().expect("ground-aim Sacred Soil logical field active");
    assert_eq!(aimed_field.radius, 15.0);
    assert!((aimed_field.position - aimed_pos).length() <= 1e-4);
    if store.is_some() {
        let dome_positions = avfx.world_locked_field_positions();
        assert_eq!(dome_positions.len(), 1, "ground-aim Sacred Soil dome must replace prior dome and survive roll");
        let delta = dome_positions[0] - aimed_field.position;
        assert!(
            delta.x.hypot(delta.z) <= 0.01 && delta.y.abs() <= 0.10,
            "ground-aim AVFX dome {:?} must match logical field {:?}",
            dome_positions[0],
            aimed_field.position
        );
    }

    job.on_world_exit();
}

#[test]
fn w12a_disk_layout_upgrades_to_all_scholar_slots_and_keeps_custom_keys() {
    use er_ffxiv_core::keybinds::{KeybindStore, SLOT_COUNT};

    let path = std::env::temp_dir().join(format!(
        "era-w12a-scholar-keybinds-{}.toml",
        std::process::id()
    ));
    let legacy = concat!(
        "version = 1\n[job_3]\n",
        "actions = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 25865, 16540, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]\n",
        "keys = [561, 562, 563, 564, 565, 566, 567, 568, 569, 560, 0, 0, 305, 306, 307, 308, 309, 310, 311, 312, 313, 304, 445, 443, 49, 50, 51, 52, 53, 54, 55, 56, 57, 48, 0, 5]\n"
    );
    std::fs::write(&path, legacy).unwrap();
    let mut store = KeybindStore::load(&path);
    let saved_keys = store.for_job(3, &[None; SLOT_COUNT]).keys;
    let catalog = actions::hotbar();
    let mut profile = store.for_job(3, &catalog);
    assert_eq!(profile.actions.iter().flatten().count(), 35);
    assert_eq!(profile.actions, catalog.map(|slot| slot.map(|action| action.id)));
    assert_eq!(profile.keys, saved_keys);

    profile.swap_actions(0, 25);
    store.set(3, profile.clone());
    store.save(&path).unwrap();
    assert_eq!(KeybindStore::load(&path).for_job(3, &catalog), profile);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn dummy_meter_follows_the_selected_scholar_preset() {
    let job = ScholarPlugin::default();
    let solo = job.dps_target();
    assert_eq!((solo.low, solo.high), (1.0, 1.1));
    job.settings.lock().unwrap().preset = ScholarPreset::AshCommander;
    let ash = job.dps_target();
    assert_eq!((ash.low, ash.high), (0.75, 0.85));
    assert_ne!(solo.label, ash.label);
}
