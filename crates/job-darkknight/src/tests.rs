use super::{actions, state::State, DarkKnightPlugin, ANIMATION};
use er_ffxiv_core::anim_bridge;
use er_ffxiv_core::avfx::sim::AvfxPlayer;
use er_ffxiv_core::combat::geometry::CombatHitEngine;
use er_ffxiv_core::combat::limit_break::LimitBreakGauge;
use er_ffxiv_core::game_state::GameSnapshot;
use er_ffxiv_core::hud::HotbarClick;
use er_ffxiv_core::input_mode::ControlMode;
use er_ffxiv_core::keybinds::{KeyChord, KeybindProfile};
use er_ffxiv_core::plugin::{ActionSource, JobPlugin, JobServices};

#[test]
fn hkb_probe_includes_each_skill_binding_and_idle() {
    for event in ANIMATION
        .bindings
        .iter()
        .map(|binding| binding.hkb_event)
        .chain(["W_Idle"])
    {
        assert!(
            ANIMATION
                .candidate_hkb_events
                .iter()
                .any(|&(name, _)| name == event),
            "missing HKB probe candidate {event}"
        );
    }
}

#[test]
fn default_profile_routes_unmodified_one_and_two() {
    let profile = KeybindProfile::defaults(&DarkKnightPlugin::default().hotbar_catalog());
    for (key, action) in [(b'1', 3617), (b'2', 16470)] {
        let chord = KeyChord::new(u16::from(key), 0).expect("valid digit key");
        assert_eq!(profile.action_for_key(chord), Some(action));
    }
}

#[test]
fn edge_of_shadow_spends_mp_and_extends_darkside_while_mp_regenerates() {
    let _lock = ANIM_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    // The standalone job test has no native Havok runtime.
    struct RestoreAnimBridge(bool);
    impl Drop for RestoreAnimBridge {
        fn drop(&mut self) {
            anim_bridge::set_enabled(self.0);
        }
    }
    let _restore = RestoreAnimBridge(anim_bridge::is_enabled());
    anim_bridge::set_enabled(false);

    let mut job = DarkKnightPlugin::default();
    let mut ctx = JobServices {
        game: &GameSnapshot {
            in_world: true,
            loading_or_cutscene: false,
            ..GameSnapshot::default()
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
    let edge = HotbarClick::SkillSlot {
        slot_key: 16470,
        action_id: 16470,
    };

    job.handle_hotbar_click(ActionSource::Hotkey, edge, &mut ctx);
    assert_eq!(
        (job.state.mp, job.state.darkside_remaining()),
        (7_000, 30_000)
    );
    job.tick(1.0, false, &mut ctx);
    job.handle_hotbar_click(ActionSource::Hotkey, edge, &mut ctx);
    assert_eq!(
        (job.state.mp, job.state.darkside_remaining()),
        (4_000, 59_000)
    );
    job.tick(1.0, false, &mut ctx);
    job.handle_hotbar_click(ActionSource::Hotkey, edge, &mut ctx);
    assert_eq!(
        (job.state.mp, job.state.darkside_remaining()),
        (1_000, 60_000)
    );

    job.tick(0.5, false, &mut ctx);
    assert_eq!(job.state.mp, 1_000);
    job.tick(0.5, false, &mut ctx);
    assert_eq!(
        (job.state.mp, job.state.darkside_remaining()),
        (1_200, 59_000)
    );
    job.tick(135.0, false, &mut ctx);
    assert_eq!((job.state.mp, job.state.darkside_remaining()), (10_000, 0));
}

fn cast(state: &mut State, slot: u32, dark_arts: bool) -> u32 {
    let action = state.resolve(slot).expect("hotbar slot resolves");
    let prepared = state.prepare(action, dark_arts).expect("action ready");
    state.commit(prepared, dark_arts);
    action.hit.action_id
}

#[test]
fn every_audited_player_row_gets_a_dispatch_path_and_every_slot_is_accounted_for() {
    use std::collections::BTreeSet;

    let tsv = include_str!("../../../tests/data/W13a-darkknight-source.tsv");
    let mut native_ids = BTreeSet::new();
    let mut audited_slots = BTreeSet::new();
    for line in tsv.lines() {
        let cells: Vec<_> = line.split('\t').collect();
        if let [id, label, "drk" | "role" | "lb", _, icon, level, _, recast, ..] = cells.as_slice()
        {
            let id: u32 = id.parse().unwrap();
            let action = actions::action(id).expect("audited player action exists");
            assert_eq!(action.hit.label, *label);
            if !matches!(id, 25756 | 3640) {
                assert_eq!(action.icon, icon.parse::<u32>().unwrap());
            }
            assert_eq!(action.level, level.parse::<u8>().unwrap());
            assert_eq!(action.recast_ms, recast.parse::<u32>().unwrap() * 100);
            native_ids.insert(id);
        }
        if let [slot, "planned" | "probe", id] = cells.as_slice() {
            let slot: i32 = slot.parse().unwrap();
            let id: u32 = id.parse().unwrap();
            let binding = ANIMATION
                .bindings
                .iter()
                .find(|b| b.action_id == id)
                .unwrap();
            assert_eq!(binding.expected_anim_id, slot);
            audited_slots.insert(slot);
        }
    }
    assert_eq!(actions::ACTIONS.len(), 46);
    assert_eq!(
        actions::ACTIONS
            .iter()
            .map(|skill| skill.hit.action_id)
            .collect::<BTreeSet<_>>(),
        native_ids
    );
    assert_eq!(audited_slots, (704001..=704044).collect());
    let mut slots: Vec<_> = ANIMATION
        .bindings
        .iter()
        .map(|b| b.expected_anim_id)
        .chain(super::POSE_BINDINGS.iter().map(|&(slot, _)| slot))
        .chain(super::RESERVED_SLOTS.iter().copied())
        .collect();
    slots.sort_unstable();
    assert_eq!(slots, (704001..=704070).collect::<Vec<_>>());

    // Set the necessary proc, gauge or stance for each effect through the same state machine
    // that powers the keyboard and mouse hotbars. Select a lower level for the base actions.
    for entry in actions::ACTIONS {
        let id = entry.hit.action_id;
        let mut state = State::default();
        state.level = match id {
            16466 | 16467 => 70,
            3625 => 67,
            3636 => 91,
            _ => 100,
        };
        state.blood = 100;
        match id {
            3640 => state.plunge = true,
            25755 | 25756 => {
                cast(&mut state, 3639, false);
            }
            36932 => {
                cast(&mut state, 16472, false);
            }
            25757 => {
                cast(&mut state, 16470, false);
            }
            32067 => {
                cast(&mut state, 3629, false);
                state.advance(2.0);
            }
            36928..=36931 => {
                cast(&mut state, 7390, false);
                for _ in 36928..id.min(36930) {
                    cast(&mut state, 7392, false);
                    state.advance(2.5);
                }
            }
            _ => {}
        }
        assert_eq!(
            cast(&mut state, id, false),
            if id == 25756 { 25755 } else { id }
        );
    }
}

#[test]
fn combo_routes_share_gcd_and_blood_stays_bounded() {
    let mut state = State::default();
    state.mp = 3_000;
    state.blood = 85;
    cast(&mut state, 3617, false);
    assert!(state
        .prepare(actions::action(3623).unwrap(), false)
        .is_none());
    state.advance(2.5);
    let before = state.mp;
    cast(&mut state, 3623, false);
    assert_eq!(state.mp, before + 600);
    state.advance(2.5);
    let souleater = state
        .prepare(actions::action(3632).unwrap(), false)
        .unwrap();
    assert!(souleater.combo);
    assert_eq!(state.hit_reward(souleater).unwrap().heal_fraction, 0.05);
    state.commit(souleater, false);
    assert_eq!(state.blood, 100);
    state.advance(2.5);
    cast(&mut state, 7392, false);
    assert_eq!(state.blood, 50);
    state.advance(2.5);
    cast(&mut state, 7391, false);
    assert_eq!(state.blood, 0);
    state.advance(2.5);
    assert!(state
        .prepare(actions::action(7392).unwrap(), false)
        .is_none());
    cast(&mut state, 3621, false);
    state.advance(2.5);
    let before = state.mp;
    cast(&mut state, 16468, false);
    assert_eq!((state.blood, state.mp), (20, before + 600));
}

#[test]
fn blood_weapon_and_delirium_replace_the_hotbar_and_only_confirmed_hits_recover_mp() {
    let mut state = State::default();
    state.mp = 3_000;
    cast(&mut state, 3625, false);
    assert_eq!(state.resolve(7391).unwrap().hit.action_id, 36931);
    for (i, id) in [36928, 36929, 36930].into_iter().enumerate() {
        let effective = state.resolve(7392).unwrap();
        assert_eq!(effective.hit.action_id, id);
        let prepared = state.prepare(effective, false).unwrap();
        assert_eq!(prepared.blood_cost, 0);
        let before = state.mp;
        let reward = state.hit_reward(prepared).unwrap();
        state.commit(prepared, false);
        assert_eq!(state.mp, before);
        state.confirm_hit(reward);
        assert_eq!(state.mp, before + 800);
        assert_eq!(state.delirium().0, (2 - i) as u8);
        state.advance(2.5);
    }
    assert_eq!(state.resolve(7392).unwrap().hit.action_id, 7392);
    assert_eq!(state.resolve(7391).unwrap().hit.action_id, 7391);
    assert_eq!(state.blood, 30);

    let mut low = State::default();
    low.level = 85;
    cast(&mut low, 7390, false);
    assert_eq!(cast(&mut low, 7391, false), 7391);
    assert_eq!(low.blood, 0);
    assert_eq!(low.delirium().0, 2);
    low.advance(15.0);
    assert!(low.prepare(actions::action(7391).unwrap(), false).is_none());
}

#[test]
fn dark_arts_beats_mp_but_never_waives_blackest_night_cost() {
    let mut state = State::default();
    state.mp = 3_000;
    cast(&mut state, 16470, true);
    assert_eq!((state.mp, state.darkside_remaining()), (3_000, 30_000));
    assert!(state
        .prepare(state.resolve(16469).unwrap(), false)
        .is_none());
    state.advance(1.0);
    cast(&mut state, 16469, false);
    assert_eq!((state.mp, state.darkside_remaining()), (0, 59_000));
    assert!(state.prepare(state.resolve(7393).unwrap(), true).is_none());
    state.advance(1.0);
    cast(&mut state, 16470, true);
    assert_eq!((state.mp, state.darkside_remaining()), (0, 60_000));
}

#[test]
fn shared_recasts_charge_progress_and_disesteem_gate_use_the_effective_actions() {
    let mut state = State::default();
    cast(&mut state, 3643, false);
    assert!(state.prepare(state.resolve(3641).unwrap(), false).is_none());
    assert!(state
        .prepare(state.resolve(25757).unwrap(), false)
        .is_none());
    cast(&mut state, 16470, false);
    cast(&mut state, 25757, false);
    cast(&mut state, 25757, false);
    assert!(state
        .prepare(state.resolve(25757).unwrap(), false)
        .is_none());
    cast(&mut state, 36926, false);
    state.plunge = true;
    assert_eq!(cast(&mut state, 36926, false), 3640);
    assert!(state
        .prepare(state.resolve(36926).unwrap(), false)
        .is_none());
    let ranged = state.prepare(state.resolve(3624).unwrap(), false).unwrap();
    let reward = state.hit_reward(ranged).unwrap();
    state.commit(ranged, false);
    let delay = state
        .availability(state.resolve(36926).unwrap(), false)
        .remaining_ms;
    assert_eq!(delay, 30_000);
    state.confirm_hit(reward);
    assert_eq!(
        state
            .availability(state.resolve(36926).unwrap(), false)
            .remaining_ms,
        25_000
    );
    state.advance(25.0);
    assert_eq!(
        state
            .availability(state.resolve(36926).unwrap(), false)
            .charges,
        1
    );
    assert!(state
        .prepare(state.resolve(36932).unwrap(), false)
        .is_none());
    cast(&mut state, 16472, false);
    assert_eq!(
        (state.shadow_remaining(), state.disesteem_remaining()),
        (20_000, 30_000)
    );
    cast(&mut state, 36932, false);
    assert_eq!(state.disesteem_remaining(), 0);
}

fn with_services(
    game: &GameSnapshot,
    alternate: &GameSnapshot,
    vfx: Option<&er_ffxiv_core::avfx::loader::AvfxAssetStore>,
    test: impl for<'a> FnOnce(&mut JobServices<'a>, &'a GameSnapshot),
) {
    let target = Default::default();
    let quick_items = Default::default();
    let build = Default::default();
    test(
        &mut JobServices {
            game,
            target: &target,
            quick_items: &quick_items,
            player_forward: [0.0, 0.0, 1.0].into(),
            player_moving: false,
            control_mode: ControlMode::Mmo,
            auto_face_target_enabled: false,
            enable_avfx: vfx.is_some(),
            avfx_store: vfx,
            avfx_player: &mut AvfxPlayer::new(),
            audio_store: None,
            audio_engine: None,
            audio_scheduler: &mut Default::default(),
            combat_engine: &mut CombatHitEngine::new(),
            limit_break: &mut LimitBreakGauge::new(),
            recent_dealt_non_dot_damage: 0,
            build: &build,
            baseline_ar: 133.0,
            fallback_cast_id: &mut 1_000_000,
            flash_requested: &mut false,
        },
        alternate,
    );
}

static ANIM_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn with_no_anim(f: impl FnOnce()) {
    let _lock = ANIM_TEST_LOCK
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    struct RestoreAnimBridge(bool);
    impl Drop for RestoreAnimBridge {
        fn drop(&mut self) {
            anim_bridge::set_enabled(self.0);
        }
    }
    let _restore = RestoreAnimBridge(anim_bridge::is_enabled());
    anim_bridge::set_enabled(false);
    f();
}

fn enemy(id: u32, pos: [f32; 3]) -> er_ffxiv_core::combat::world_scan::ScannedTarget {
    use er_ffxiv_core::combat::target::TargetHandleKey;
    er_ffxiv_core::combat::world_scan::ScannedTarget {
        handle: TargetHandleKey {
            selector_raw: 0x1010_0000 | id,
            block_id_raw: 100,
        },
        pos: pos.into(),
        radius: 0.5,
        height: 1.8,
        hp: 1000,
        is_locked: false,
    }
}

#[test]
fn salted_earth_ticks_at_the_original_position_and_detonates_with_the_real_carrier() {
    with_no_anim(|| {
        let origin = [4.0, 0.0, -3.0];
        let game = GameSnapshot {
            in_world: true,
            loading_or_cutscene: false,
            player_pos: origin.into(),
            ..Default::default()
        };
        let moved = GameSnapshot {
            player_pos: [14.0, 0.0, 8.0].into(),
            ..game.clone()
        };
        let enemies = [enemy(1, origin), enemy(2, moved.player_pos.to_array())];
        let mut job = DarkKnightPlugin::default();
        with_services(&game, &moved, None, |ctx, moved| {
            job.use_action(3639, ActionSource::Hotkey, ctx);
            let field = job.salted_earth_placement().unwrap();
            ctx.game = moved;
            ctx.combat_engine.notify_player_roll();
            let mut ticks = 0;
            for _ in 0..31 {
                let out = ctx.combat_engine.evaluate(
                    0.1,
                    moved.player_pos,
                    ctx.player_forward,
                    &enemies,
                    |_| None,
                );
                for request in out.damage_requests {
                    assert_eq!(
                        (request.action_id, request.target_handle, request.is_dot),
                        (3639, enemies[0].handle, true)
                    );
                    ticks += 1;
                }
            }
            assert_eq!(ticks, 1);
            assert_eq!(job.salted_earth_placement().unwrap().center, origin);
            assert_eq!(job.state.resolve(3639).unwrap().hit.action_id, 25755);
            job.use_action(3639, ActionSource::Hotkey, ctx);
            let mut detonate_hits = Vec::new();
            for step in 0..8 {
                let out = ctx.combat_engine.evaluate(
                    0.1,
                    moved.player_pos,
                    ctx.player_forward,
                    &enemies,
                    |_| None,
                );
                if step < 5 {
                    assert!(
                        out.damage_requests.is_empty(),
                        "25756 must wait until f=18 (0.600s), got early hit at step {step}"
                    );
                }
                detonate_hits.extend(out.damage_requests);
            }
            assert_eq!(detonate_hits.len(), 1);
            assert_eq!(
                (
                    detonate_hits[0].action_id,
                    detonate_hits[0].target_handle
                ),
                (25756, enemies[0].handle)
            );
            assert_eq!(job.salted_earth_placement().unwrap(), field);
            assert_eq!(job.state.resolve(3639).unwrap().hit.action_id, 3639);
            job.on_deactivate(ctx);
            assert!(job.salted_earth_placement().is_none());
            assert_eq!(ctx.combat_engine.active_cast_count(), 0);
        });
    });
}

#[test]
fn tank_limit_break_releases_all_three_tiers_instantly_even_while_moving() {
    with_no_anim(|| {
        let game = GameSnapshot {
            in_world: true,
            loading_or_cutscene: false,
            ..Default::default()
        };
        with_services(&game, &game, None, |ctx, _| {
            let mut job = DarkKnightPlugin::default();
            for (tier, action) in [(1, 197), (2, 198), (3, 4241)] {
                ctx.limit_break.debug_set_tier(tier);
                ctx.player_moving = true;
                job.use_action(action, ActionSource::Hotkey, ctx);
                assert_eq!(ctx.limit_break.take_cast_activate_event(), Some(tier));
                assert_eq!(ctx.limit_break.tier(), 0);
                assert_eq!(job.lb_released_tier, Some(tier));
            }
            job.on_world_exit();
            assert_eq!(job.lb_released_tier, None);
        });
    });
}

#[test]
#[ignore = "requires the audited local CN SqPack; run explicitly with --ignored"]
fn real_salted_earth_avfx_stays_at_cast_point_across_move_and_roll() {
    with_no_anim(|| {
        use er_ffxiv_core::avfx::loader::AvfxAssetStore;
        use er_ffxiv_core::ffxiv_assets::DEFAULT_FFXIV_ROOT;
        let mut store = AvfxAssetStore::open(std::path::Path::new(DEFAULT_FFXIV_ROOT)).unwrap();
        let loaded = store.preload_caster_skills(&[3639, 25756], &[], Some(32));
        assert_eq!(loaded.skills_loaded, 2, "{:?}", loaded.failed_skills);
        let origin = [4.0, 0.0, -3.0];
        let game = GameSnapshot {
            in_world: true,
            loading_or_cutscene: false,
            player_pos: origin.into(),
            ..Default::default()
        };
        with_services(&game, &game, Some(&store), |ctx, _| {
            use er_ffxiv_core::skeleton::PlayerSkeletonSnapshot;
            let mut job = DarkKnightPlugin::default();
            job.use_action(3639, ActionSource::Hotkey, ctx);
            let mut stationary = AvfxPlayer::new();
            stationary.trigger_ground_field_skill(
                &store.get_skill(3639).unwrap(),
                game.player_pos,
                ctx.player_forward,
                15.0,
                1.0,
            );
            for frame in 0..210 {
                if frame == 60 {
                    ctx.avfx_player.notify_player_roll();
                }
                let pos = [frame as f32 / 15.0, 0.0, 12.0].into();
                let turned = [1.0, 0.0, 0.0].into();
                ctx.avfx_player
                    .set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(pos, turned));
                ctx.avfx_player.update(1.0 / 30.0, pos, turned);
                stationary.update(1.0 / 30.0, game.player_pos, ctx.player_forward);
                if matches!(frame, 45 | 90 | 180) {
                    let fields = ctx.avfx_player.world_locked_field_positions();
                    let stationary_fields = stationary.world_locked_field_positions();
                    assert!(!fields.is_empty());
                    assert_eq!(fields.len(), stationary_fields.len());
                    for (after, before) in fields.iter().zip(stationary_fields) {
                        assert_eq!((*after - before).length(), 0.0, "frame {frame}");
                    }
                }
            }
        });
    });
}
