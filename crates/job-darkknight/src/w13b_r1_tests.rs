use std::path::Path;
use std::sync::Arc;

use er_ffxiv_core::anim_bridge;
use er_ffxiv_core::avfx::loader::AvfxAssetStore;
use er_ffxiv_core::avfx::sim::AvfxPlayer;
use er_ffxiv_core::combat::geometry::CombatHitEngine;
use er_ffxiv_core::combat::limit_break::LimitBreakGauge;
use er_ffxiv_core::combat::target::TargetHandleKey;
use er_ffxiv_core::combat::world_scan::ScannedTarget;
use er_ffxiv_core::ffxiv_assets::{
    load_hud_atlas_with_color_crops, DEFAULT_FFXIV_ROOT,
};
use er_ffxiv_core::game_state::GameSnapshot;
use er_ffxiv_core::input_mode::ControlMode;
use er_ffxiv_core::plugin::{ActionSource, JobPlugin, JobServices};
use er_ffxiv_core::skeleton::PlayerSkeletonSnapshot;

use super::actions;
use super::gauge;
use super::runtime::{SALTED_EARTH_FIELD_AVFX_PATH, SALTED_EARTH_FIELD_MEDIA_ID};
use super::DarkKnightPlugin;

fn open_cn_store() -> Option<AvfxAssetStore> {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").exists() {
        return None;
    }
    AvfxAssetStore::open(root).ok()
}

fn dummy_enemy(pos: [f32; 3]) -> ScannedTarget {
    ScannedTarget {
        handle: TargetHandleKey {
            selector_raw: 0x1010_0001,
            block_id_raw: 100,
        },
        pos: pos.into(),
        radius: 0.5,
        height: 1.8,
        hp: 50_000,
        is_locked: true,
    }
}

fn with_no_anim_services(
    game: &GameSnapshot,
    vfx: Option<&AvfxAssetStore>,
    f: impl for<'a> FnOnce(&mut JobServices<'a>),
) {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = LOCK.lock().unwrap_or_else(|p| p.into_inner());
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            anim_bridge::set_enabled(self.0);
        }
    }
    let _restore = Restore(anim_bridge::is_enabled());
    anim_bridge::set_enabled(false);

    let target = Default::default();
    let quick_items = Default::default();
    let build = Default::default();
    f(&mut JobServices {
        game,
        target: &target,
        quick_items: &quick_items,
        player_forward: [0.0, 0.0, -1.0].into(),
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
        fallback_cast_id: &mut 2_000_000,
        flash_requested: &mut false,
    });
}

#[test]
fn bloodspiller_7392_and_drk_hits_align_to_real_tmb_slam_frames() {
    let origin = [0.0, 0.0, 0.0].into();
    let fwd = [0.0, 0.0, -1.0].into();
    let targets = [dummy_enemy([0.0, 0.0, -2.0])];

    // Bloodspiller (7392): ws_s09.tmb real slam at f=47 (1.567s); must deal 0 hits while airborne (t < 1.50s).
    let mut engine = CombatHitEngine::new();
    let blood = actions::action(7392).unwrap();
    engine.register_cast(
        101,
        &blood.hit,
        false,
        false,
        1.0,
        133.0,
        origin,
        fwd,
        Some((targets[0].handle, targets[0].pos)),
    );
    let mut hit_frame: Option<usize> = None;
    let mut total_hits = 0usize;
    let mut total_impacts = 0usize;
    for frame in 1..=60 {
        let out = engine.evaluate(1.0 / 30.0, origin, fwd, &targets, |_| None);
        if frame < 45 {
            assert!(
                out.damage_requests.is_empty() && out.hit_impacts.is_empty(),
                "7392 Bloodspiller must not hit while airborne at f={frame} ({:.3}s)",
                frame as f32 / 30.0
            );
        }
        if !out.damage_requests.is_empty() {
            hit_frame.get_or_insert(frame);
            total_hits += out.damage_requests.len();
            total_impacts += out.hit_impacts.len();
        }
    }
    assert_eq!(hit_frame, Some(47), "7392 must connect on f=47 (1.567s)");
    assert_eq!((total_hits, total_impacts), (1, 1));

    // Spot-check all other calibrated DRK attack TMB hit frames (exact single hit at authored frame).
    for (action_id, expected_frame) in [
        (3643, 11usize),
        (3617, 13),
        (3632, 13),
        (36928, 13),
        (3623, 14),
        (36929, 14),
        (16468, 14),
        (16466, 14),
        (16469, 14),
        (16467, 15),
        (16470, 15),
        (3621, 15),
        (7391, 15),
        (36930, 15),
        (25757, 16),
        (3640, 19),
        (3624, 24),
        (36931, 24),
        (3641, 25),
        (36932, 32),
    ] {
        let mut eng = CombatHitEngine::new();
        let act = actions::action(action_id).unwrap();
        eng.register_cast(
            u64::from(action_id),
            &act.hit,
            false,
            false,
            1.0,
            133.0,
            origin,
            fwd,
            Some((targets[0].handle, targets[0].pos)),
        );
        let mut first = None;
        let mut count = 0usize;
        for f in 1..=50 {
            let out = eng.evaluate(1.0 / 30.0, origin, fwd, &targets, |_| None);
            if !out.damage_requests.is_empty() {
                first.get_or_insert(f);
                count += out.damage_requests.len();
            }
        }
        assert_eq!(
            (first, count),
            (Some(expected_frame), 1),
            "action {action_id} expected single hit at f={expected_frame}"
        );
    }
}

#[test]
fn plunge_3640_manifest_uses_icon_3061_with_placeholder_override() {
    let plunge = actions::action(3640).unwrap();
    assert_eq!(plunge.icon, 3061);
    let manifest = actions::manifest();
    let entry = manifest
        .actions
        .iter()
        .find(|e| e.action_id == 3640)
        .expect("3640 catalog entry");
    assert_eq!(entry.fallback_icon_id, 3061);
    assert!(entry.prefer_fallback_on_placeholder);
}

#[test]
fn real_cn_w13b_r1_tank_lb_and_missionary_actor_type_2_vfx_before_after() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let loaded = store.preload_caster_skills(&[197, 198, 4241, 16471], &[], Some(32));
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    let origin = [0.0, 0.0, 0.0].into();
    let fwd = [0.0, 0.0, -1.0].into();
    let cam_pos = [0.0, 2.2, 4.5].into();
    let cam_dir = [0.0f32, -1.2 / 4.657_252, -4.5 / 4.657_252].into();
    let cam_right = [-1.0, 0.0, 0.0].into();
    let cam_up = [0.0, 4.5 / 4.657_252, -1.2 / 4.657_252].into();

    let probe_peak = |player: &mut AvfxPlayer, max_frame: usize, suffix: &str| -> (usize, [f32; 3]) {
        let mut peak_verts = 0usize;
        let mut peak_bbox = [0.0f32; 3];
        for _ in 0..=max_frame {
            player.update(1.0 / 30.0, origin, fwd);
            let items = player.probe_frame_particles(
                &store,
                Default::default(),
                cam_right,
                cam_up,
                cam_pos,
                cam_dir,
                origin,
                fwd,
            );
            for it in items {
                if it.effect_path.ends_with(suffix) && it.vert_count > peak_verts {
                    peak_verts = it.vert_count;
                    peak_bbox = it.bbox_size;
                }
            }
        }
        (peak_verts, peak_bbox)
    };

    for (action_id, tier_opt, suffix, min_verts, max_frame) in [
        (197u32, Some(1u8), "lbk_tank_lv1t2t.avfx", 1900usize, 45usize),
        (198, Some(2), "lbk_tank_lv2t1t.avfx", 1707, 45),
        (4241, Some(3), "lbk_2sw_lv3_t0s.avfx", 100, 105),
        (16471, None, "ab_2sw030t0t.avfx", 1920, 40),
    ] {
        // BEFORE: hit-driven trigger_skill (timed_target = false) drops actor_type=2 effects!
        let mut before_player = AvfxPlayer::new();
        before_player.set_hit_driven_target_vfx(true);
        before_player.set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(origin, fwd));
        let skill = store.get_skill(action_id).unwrap();
        before_player.trigger_skill(&skill, origin, fwd);
        let (before_v, before_sz) = probe_peak(&mut before_player, max_frame, suffix);

        // AFTER: real DarkKnightPlugin::use_action routes via trigger_skill_at_point (timed_target = true)
        let game = GameSnapshot {
            in_world: true,
            loading_or_cutscene: false,
            player_pos: origin,
            ..Default::default()
        };
        let mut after_v = 0usize;
        let mut after_sz = [0.0f32; 3];
        with_no_anim_services(&game, Some(&store), |ctx| {
            ctx.avfx_player.set_hit_driven_target_vfx(true);
            ctx.avfx_player
                .set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(origin, fwd));
            if let Some(tier) = tier_opt {
                ctx.limit_break.debug_set_tier(tier);
            }
            let mut job = DarkKnightPlugin::default();
            job.use_action(action_id, ActionSource::Hotkey, ctx);
            if tier_opt.is_some() {
                assert_eq!(ctx.limit_break.tier(), 0, "LB {action_id} must release at 0.0s");
            }
            let (v, sz) = probe_peak(ctx.avfx_player, max_frame, suffix);
            after_v = v;
            after_sz = sz;
        });

        eprintln!(
            "[W13b-R1 Fix2] action={action_id} {suffix}: BEFORE verts={before_v} sz={before_sz:?} -> AFTER verts={after_v} sz={after_sz:?}"
        );
        assert_eq!(before_v, 0, "BEFORE must reproduce dropped actor_type=2 for {action_id}");
        assert!(
            after_v >= min_verts,
            "AFTER must restore {suffix} verts >= {min_verts}, got {after_v}"
        );
    }
}

#[test]
fn real_cn_w13b_r1_salted_earth_persistent_field_10m_and_zero_drift() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let loaded = store.preload_caster_skills(&[3639, 25756], &[], Some(32));
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);
    store
        .load_direct_avfx(
            SALTED_EARTH_FIELD_MEDIA_ID,
            SALTED_EARTH_FIELD_AVFX_PATH,
            "腐秽大地领域",
        )
        .expect("load 2sw_dd_field01s.avfx");

    let placed = [4.0, 0.0, -3.0].into();
    let fwd = [0.0, 0.0, -1.0].into();
    let cam_pos = [4.0, 6.0, 9.0].into();
    let cam_dir = [0.0f32, -5.0 / 13.0, -12.0 / 13.0].into();
    let cam_right = [-1.0, 0.0, 0.0].into();
    let cam_up = [0.0, 12.0 / 13.0, -5.0 / 13.0].into();

    // BEFORE: bare 2sw_dd_field01s.avfx at scale_multiplier = 1.0 (~2.00m diameter)
    let field_vfx = store.get_skill(SALTED_EARTH_FIELD_MEDIA_ID).unwrap();
    let mut bare_player = AvfxPlayer::new();
    bare_player.set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(placed, fwd));
    bare_player.trigger_ground_field_skill(&field_vfx, placed, fwd, 15.0, 1.0);
    let mut bare_diam = 0.0f32;
    for frame in 0..=90 {
        bare_player.update(1.0 / 30.0, placed, fwd);
        if frame == 90 {
            for it in bare_player.probe_frame_particles(
                &store,
                Default::default(),
                cam_right,
                cam_up,
                cam_pos,
                cam_dir,
                placed,
                fwd,
            ) {
                if it.effect_path.ends_with("2sw_dd_field01s.avfx") && it.vert_count > 0 {
                    bare_diam = bare_diam.max(it.bbox_size[0].max(it.bbox_size[2]));
                }
            }
        }
    }

    // AFTER: real DarkKnightPlugin::use_action(3639) + movement + roll + 25756 detonation mid-field
    let game = GameSnapshot {
        in_world: true,
        loading_or_cutscene: false,
        player_pos: placed,
        ..Default::default()
    };
    let mut after_diams = [0.0f32; 3];
    let mut max_drift = 0.0f32;
    with_no_anim_services(&game, Some(&store), |ctx| {
        ctx.avfx_player
            .set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(placed, fwd));
        let mut job = DarkKnightPlugin::default();
        job.use_action(3639, ActionSource::Hotkey, ctx);

        for frame in 1..=420usize {
            let moved_pos = [4.0 + frame as f32 * 0.05, 0.0, 7.0].into();
            let moved_fwd = [1.0, 0.0, 0.0].into();
            if frame == 60 {
                ctx.avfx_player.notify_player_roll();
            }
            if frame == 120 {
                // Cast Salt and Darkness (25755 -> 25756) while moving: must NOT cancel the 15s field!
                job.use_action(3639, ActionSource::Hotkey, ctx);
            }
            ctx.avfx_player
                .set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(moved_pos, moved_fwd));
            ctx.avfx_player.update(1.0 / 30.0, moved_pos, moved_fwd);
            job.tick(1.0 / 30.0, false, ctx);

            if let Some(slot) = match frame {
                90 => Some(0),  // t = 3.0s
                240 => Some(1), // t = 8.0s (after Salt and Darkness!)
                420 => Some(2), // t = 14.0s
                _ => None,
            } {
                for p in ctx.avfx_player.world_locked_field_positions() {
                    // Binder[0] carries a constant 0.08m ground-clearance Y offset; verify 0.000m XZ drift
                    // and exact pinned Y clearance across >20m player travel and dodge rolls.
                    let xz_drift = ((p.x - placed.x).powi(2) + (p.z - placed.z).powi(2)).sqrt();
                    max_drift = max_drift.max(xz_drift);
                    assert!(
                        (p.y - placed.y).abs() <= 0.10,
                        "world-locked field Y offset unexpected: got {:.4}m vs placed {:.4}m",
                        p.y,
                        placed.y
                    );
                }
                for it in ctx.avfx_player.probe_frame_particles(
                    &store,
                    Default::default(),
                    cam_right,
                    cam_up,
                    cam_pos,
                    cam_dir,
                    moved_pos,
                    moved_fwd,
                ) {
                    if it.effect_path.ends_with("2sw_dd_field01s.avfx") && it.vert_count > 0 {
                        after_diams[slot] =
                            after_diams[slot].max(it.bbox_size[0].max(it.bbox_size[2]));
                    }
                }
            }
        }
    });

    eprintln!(
        "[W13b-R1 Fix3] 2sw_dd_field01s: BEFORE bare={bare_diam:.2}m (in-game 0.00m) -> AFTER t=3s/8s/14s={after_diams:?}m drift={max_drift:.4}m"
    );
    assert!((bare_diam - 2.0).abs() < 0.15, "bare 2sw_dd_field01s must be ~2.0m, got {bare_diam}");
    for (idx, d) in after_diams.iter().enumerate() {
        assert!(
            (9.5..=10.5).contains(d),
            "AFTER Salted Earth diameter at sample {idx} must be ~10.0m, got {d:.2}m"
        );
    }
    assert_eq!(max_drift, 0.0, "world-locked Salted Earth must have 0.000m drift");
}

#[test]
fn real_cn_w13b_r1_rampart_7531_revision_scale_5x_and_torso_height() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let loaded = store.preload_caster_skills(&[7531], &[], Some(32));
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);
    let skill = store.get_skill(7531).unwrap();

    // Unit-scale control (old omitted RvS) vs real pc_rol001c0c.avfx (RvS = 5.0)
    let mut legacy = (*skill).clone();
    let mut found_rvs = false;
    for t in &mut legacy.avfx_triggers {
        if t.trigger.path.ends_with("pc_rol001c0c.avfx") {
            assert_eq!(t.doc.revision_scale, [Some(5.0); 3]);
            Arc::make_mut(&mut t.doc).revision_scale = [None; 3];
            found_rvs = true;
        }
    }
    assert!(found_rvs, "pc_rol001c0c.avfx must be present in 7531");

    let origin = [0.0, 0.0, 0.0].into();
    let fwd = [0.0, 0.0, -1.0].into();
    let cam_pos = [0.0, 2.2, 4.5].into();
    let cam_dir = [0.0f32, -1.2 / 4.657_252, -4.5 / 4.657_252].into();
    let cam_right = [-1.0, 0.0, 0.0].into();
    let cam_up = [0.0, 4.5 / 4.657_252, -1.2 / 4.657_252].into();

    let run = |sk: &er_ffxiv_core::avfx::loader::LoadedSkillVfx| -> ([f32; 3], f32) {
        let mut player = AvfxPlayer::new();
        player.set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(origin, fwd));
        player.trigger_skill(sk, origin, fwd);
        let mut peaks = [0.0f32; 3]; // P[01], P[02], P[05]
        let mut mid_y = 0.0f32;
        for _ in 0..=40 {
            player.update(1.0 / 30.0, origin, fwd);
            for it in player.probe_frame_particles(
                &store,
                Default::default(),
                cam_right,
                cam_up,
                cam_pos,
                cam_dir,
                origin,
                fwd,
            ) {
                if !it.effect_path.ends_with("pc_rol001c0c.avfx") {
                    continue;
                }
                let d = it.bbox_size[0].max(it.bbox_size[2]);
                match it.ptcl_idx {
                    1 => peaks[0] = peaks[0].max(d),
                    2 => {
                        if d > peaks[1] {
                            peaks[1] = d;
                            mid_y = 0.5 * (it.bbox_min[1] + it.bbox_max[1]);
                        }
                    }
                    5 => peaks[2] = peaks[2].max(d),
                    _ => {}
                }
            }
        }
        (peaks, mid_y)
    };

    let (before_d, _) = run(&legacy);
    let (after_d, after_mid_y) = run(&skill);
    eprintln!(
        "[W13b-R1 Fix4] 7531 Rampart P[01/02/05] diam: BEFORE={before_d:?}m -> AFTER={after_d:?}m (torso mid_y={after_mid_y:.3}m)"
    );
    for idx in 0..3 {
        assert!((before_d[idx] - 0.52).abs() < 0.05, "BEFORE P[{idx}]={}", before_d[idx]);
        assert!(
            (2.45..=2.75).contains(&after_d[idx]),
            "AFTER P[{idx}] must be ~2.59m, got {:.3}m",
            after_d[idx]
        );
    }
    assert!(
        (0.75..=1.35).contains(&after_mid_y),
        "7531 Rampart ring must wrap torso (y≈1.05m), got mid_y={after_mid_y:.3}m"
    );
}

#[test]
fn real_cn_w13b_r1_plunge_3640_icon_3061_decodes_clean_in_hud_atlas() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").exists() {
        return;
    }
    let atlas = load_hud_atlas_with_color_crops(root, &actions::manifest(), gauge::COLOR_CROPS)
        .expect("load DRK HUD atlas");
    let uv = atlas.action_uv(3640);
    let x0 = (uv.uv0[0] * atlas.width as f32).round() as usize;
    let y0 = (uv.uv0[1] * atlas.height as f32).round() as usize;
    let x1 = (uv.uv1[0] * atlas.width as f32).round() as usize;
    let y1 = (uv.uv1[1] * atlas.height as f32).round() as usize;
    assert!(x1 > x0 + 32 && y1 > y0 + 32, "3640 HD icon must be >32x32, got {}x{}", x1 - x0, y1 - y0);

    // Verify 3640 icon has rich purple/blue Plunge pixels and NOT the red-slash placeholder 786.
    let mut opaque = 0usize;
    let mut pure_red_slash = 0usize;
    let mut cool_drk_pixels = 0usize;
    for y in y0..y1 {
        for x in x0..x1 {
            let idx = (y * atlas.width as usize + x) * 4;
            let [r, g, b, a] = [
                atlas.rgba[idx],
                atlas.rgba[idx + 1],
                atlas.rgba[idx + 2],
                atlas.rgba[idx + 3],
            ];
            if a > 128 {
                opaque += 1;
                if r > 200 && g < 60 && b < 60 {
                    pure_red_slash += 1;
                }
                if b > g.saturating_add(15) {
                    cool_drk_pixels += 1;
                }
            }
        }
    }
    eprintln!(
        "[W13b-R1 Fix5] 3640 Plunge icon 3061 ({}x{}): opaque={opaque} cool_drk={cool_drk_pixels} pure_red={pure_red_slash}",
        x1 - x0,
        y1 - y0
    );
    assert!(opaque > 2000, "3640 icon 3061 must decode opaque pixels");
    assert!(cool_drk_pixels > 500, "3640 icon 3061 must contain Plunge purple/blue tones");
    assert!(pure_red_slash < 100, "3640 icon must not be red-slash placeholder 786 (got {pure_red_slash})");
}
