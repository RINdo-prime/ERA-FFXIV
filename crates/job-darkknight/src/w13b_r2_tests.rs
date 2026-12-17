use std::path::Path;

use er_ffxiv_core::anim_bridge;
use er_ffxiv_core::avfx::loader::AvfxAssetStore;
use er_ffxiv_core::avfx::sim::AvfxPlayer;
use er_ffxiv_core::combat::geometry::CombatHitEngine;
use er_ffxiv_core::combat::limit_break::LimitBreakGauge;
use er_ffxiv_core::ffxiv_assets::DEFAULT_FFXIV_ROOT;
use er_ffxiv_core::game_state::GameSnapshot;
use er_ffxiv_core::input_mode::ControlMode;
use er_ffxiv_core::plugin::{ActionSource, JobServices};
use er_ffxiv_core::skeleton::PlayerSkeletonSnapshot;

use super::runtime::{SALTED_EARTH_FIELD_AVFX_PATH, SALTED_EARTH_FIELD_MEDIA_ID};
use super::DarkKnightPlugin;

fn open_cn_store() -> Option<AvfxAssetStore> {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").exists() {
        return None;
    }
    AvfxAssetStore::open(root).ok()
}

fn with_no_anim_services_two(
    game1: &GameSnapshot,
    game2: &GameSnapshot,
    vfx: Option<&AvfxAssetStore>,
    f: impl for<'a> FnOnce(&mut JobServices<'a>, &'a GameSnapshot),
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
    f(
        &mut JobServices {
            game: game1,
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
            fallback_cast_id: &mut 3_000_000,
            flash_requested: &mut false,
        },
        game2,
    );
}

fn with_no_anim_services(
    game: &GameSnapshot,
    vfx: Option<&AvfxAssetStore>,
    f: impl for<'a> FnOnce(&mut JobServices<'a>),
) {
    with_no_anim_services_two(game, game, vfx, |ctx, _| f(ctx));
}

#[test]
fn real_cn_w13b_r2_salt_and_darkness_25756_hand_cast_and_domain_rvs5_explosion() {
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

    let field_center = [0.0f32, 0.0, -5.0];
    let player_pos = [0.0f32, 0.0, 0.0];
    let fwd = [0.0f32, 0.0, -1.0];
    let cam_pos = [0.0f32, 4.0, 6.0].into();
    let cam_len = (16.0f32 + 121.0).sqrt();
    let cam_dir = [0.0f32, -4.0 / cam_len, -11.0 / cam_len].into();
    let cam_right = [-1.0f32, 0.0, 0.0].into();
    let cam_up = [0.0f32, 11.0 / cam_len, -4.0 / cam_len].into();

    let game_at_field = GameSnapshot {
        in_world: true,
        loading_or_cutscene: false,
        player_pos: field_center.into(),
        ..Default::default()
    };
    let game_moved = GameSnapshot {
        in_world: true,
        loading_or_cutscene: false,
        player_pos: player_pos.into(),
        ..Default::default()
    };

    let mut c0x_dist_to_player = f32::MAX;
    let mut t0x_dist_to_field = f32::MAX;
    let mut t0x_p07_max = 0.0f32;
    let mut t0x_p09_max = 0.0f32;
    let mut t0x_p10_max = 0.0f32;
    let mut field_alive_after_detonate = false;

    with_no_anim_services_two(&game_at_field, &game_moved, Some(&store), |ctx, moved| {
        ctx.avfx_player.set_hit_driven_target_vfx(true);
        ctx.avfx_player
            .set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(
                field_center.into(),
                fwd.into(),
            ));
        let mut job = DarkKnightPlugin::default();
        job.use_action(3639, ActionSource::Hotkey, ctx);

        // Step 10 frames then move player 5m away from Salted Earth center and cast 25756 Detonate.
        for _ in 0..10 {
            ctx.avfx_player
                .update(1.0 / 30.0, field_center.into(), fwd.into());
        }
        ctx.game = moved;
        ctx.avfx_player
            .set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(
                player_pos.into(),
                fwd.into(),
            ));
        job.use_action(25756, ActionSource::Hotkey, ctx);

        for frame in 0..=45 {
            ctx.avfx_player
                .update(1.0 / 30.0, player_pos.into(), fwd.into());
            let probes = ctx.avfx_player.probe_frame_particles(
                &store,
                Default::default(),
                cam_right,
                cam_up,
                cam_pos,
                cam_dir,
                player_pos.into(),
                fwd.into(),
            );
            for p in probes {
                let c = p.center;
                if p.effect_path.ends_with("ab_2sw035_c0x.avfx") && p.vert_count > 0 {
                    let dxz = (c[0] - player_pos[0]).hypot(c[2] - player_pos[2]);
                    c0x_dist_to_player = c0x_dist_to_player.min(dxz);
                }
                if p.effect_path.ends_with("ab_2sw035_t0x.avfx") {
                    let dxz = (c[0] - field_center[0]).hypot(c[2] - field_center[2]);
                    t0x_dist_to_field = t0x_dist_to_field.min(dxz);
                    let horiz = p.bbox_size[0].max(p.bbox_size[2]);
                    match p.ptcl_idx {
                        7 => t0x_p07_max = t0x_p07_max.max(horiz),
                        9 => t0x_p09_max = t0x_p09_max.max(horiz),
                        10 => t0x_p10_max = t0x_p10_max.max(horiz),
                        _ => {}
                    }
                }
                if frame >= 35
                    && p.effect_path.ends_with("2sw_dd_field01s.avfx")
                    && (p.vert_count > 0 || p.decal_count > 0)
                {
                    field_alive_after_detonate = true;
                }
            }
        }
    });

    eprintln!(
        "[W13b-R2 #1] 25756: c0x_dist_player={c0x_dist_to_player:.2}m t0x_dist_field={t0x_dist_to_field:.2}m P[10]={t0x_p10_max:.2}m P[07]={t0x_p07_max:.2}m P[09]={t0x_p09_max:.2}m field_alive={field_alive_after_detonate}"
    );
    assert!(
        c0x_dist_to_player < 1.2,
        "25756 c0x hand cast must anchor near player_pos, got dist={c0x_dist_to_player:.2}m"
    );
    assert!(
        t0x_dist_to_field < 1.2,
        "25756 t0x detonation must anchor at field_center, got dist={t0x_dist_to_field:.2}m"
    );
    assert!(
        t0x_p10_max >= 5.5 && t0x_p07_max >= 8.0 && t0x_p09_max >= 10.0,
        "25756 t0x must apply native RvS=5.0 (got P[10]={t0x_p10_max:.2}m, P[07]={t0x_p07_max:.2}m, P[09]={t0x_p09_max:.2}m)"
    );
    assert!(
        field_alive_after_detonate,
        "3639 Salted Earth 10m field must stay alive when 25756 detonates"
    );
}

#[test]
fn real_cn_w13b_r2_tank_lb1_197_golden_shield_faces_front_and_distinct_target_keeps_neg_fwd() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let loaded = store.preload_caster_skills(&[197], &[], Some(32));
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    let origin = [0.0f32, 0.0, 0.0];
    let fwd = [0.0f32, 0.0, -1.0];
    let cam_pos = [0.0f32, 2.2, 4.5].into();
    let cam_dir = [0.0f32, -1.2 / 4.657_252, -4.5 / 4.657_252].into();
    let cam_right = [-1.0f32, 0.0, 0.0].into();
    let cam_up = [0.0f32, 4.5 / 4.657_252, -1.2 / 4.657_252].into();

    let game = GameSnapshot {
        in_world: true,
        loading_or_cutscene: false,
        player_pos: origin.into(),
        ..Default::default()
    };

    let front_cam_pos = [0.0f32, 2.2, -4.5].into();
    let front_cam_dir = [0.0f32, -1.2 / 4.657_252, 4.5 / 4.657_252].into();
    let front_cam_right = [1.0f32, 0.0, 0.0].into();
    let front_cam_up = [0.0f32, 4.5 / 4.657_252, 1.2 / 4.657_252].into();

    let mut shield_dot = f32::NEG_INFINITY;
    let mut shield_verts_rear = 0usize;
    let mut shield_verts_front = 0usize;
    with_no_anim_services(&game, Some(&store), |ctx| {
        ctx.avfx_player.set_hit_driven_target_vfx(true);
        ctx.avfx_player
            .set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(
                origin.into(),
                fwd.into(),
            ));
        ctx.limit_break.debug_set_tier(1);
        let mut job = DarkKnightPlugin::default();
        job.use_action(197, ActionSource::Hotkey, ctx);

        for _ in 0..=40 {
            ctx.avfx_player
                .update(1.0 / 30.0, origin.into(), fwd.into());
            for p in ctx.avfx_player.probe_frame_particles(
                &store,
                Default::default(),
                cam_right,
                cam_up,
                cam_pos,
                cam_dir,
                origin.into(),
                fwd.into(),
            ) {
                if p.effect_path.ends_with("lbk_tank_lv1t2t.avfx")
                    && p.ptcl_idx == 0
                    && p.vert_count >= 1500
                {
                    let dot = (p.center[0] - origin[0]) * fwd[0]
                        + (p.center[1] - origin[1]) * fwd[1]
                        + (p.center[2] - origin[2]) * fwd[2];
                    if p.vert_count >= shield_verts_rear {
                        shield_verts_rear = p.vert_count;
                        shield_dot = dot;
                    }
                }
            }
            for p in ctx.avfx_player.probe_frame_particles(
                &store,
                Default::default(),
                front_cam_right,
                front_cam_up,
                front_cam_pos,
                front_cam_dir,
                origin.into(),
                fwd.into(),
            ) {
                if p.effect_path.ends_with("lbk_tank_lv1t2t.avfx")
                    && p.ptcl_idx == 0
                    && p.vert_count > shield_verts_front
                {
                    shield_verts_front = p.vert_count;
                }
            }
        }
    });

    // Control check: casting the same target-bound shield at a distinct target 5m away MUST still orient -fwd!
    let remote = [0.0f32, 0.0, -5.0];
    let mut remote_dot = f32::INFINITY;
    let skill_197 = store.get_skill(197).unwrap();
    let mut remote_player = AvfxPlayer::new();
    remote_player.set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(
        origin.into(),
        fwd.into(),
    ));
    remote_player.trigger_skill_at_point(
        &skill_197,
        origin.into(),
        fwd.into(),
        (remote.into(), 1.8),
        false,
    );
    for _ in 0..=20 {
        remote_player.update(1.0 / 30.0, origin.into(), fwd.into());
        for p in remote_player.probe_frame_particles(
            &store,
            Default::default(),
            cam_right,
            cam_up,
            cam_pos,
            cam_dir,
            origin.into(),
            fwd.into(),
        ) {
            if p.effect_path.ends_with("lbk_tank_lv1t2t.avfx")
                && p.ptcl_idx == 0
                && p.vert_count >= 2000
            {
                remote_dot = (p.center[0] - remote[0]) * fwd[0]
                    + (p.center[1] - remote[1]) * fwd[1]
                    + (p.center[2] - remote[2]) * fwd[2];
            }
        }
    }

    eprintln!(
        "[W13b-R2 #2] 197 lbk_tank_lv1t2t P[00] verts(front={shield_verts_front}, rear={shield_verts_rear}): self_cast dot={shield_dot:+.3}m (expected > +1.0m), remote_5m dot={remote_dot:+.3}m (expected < -1.0m)"
    );
    assert!(
        shield_verts_front >= 2052 && shield_verts_rear >= 1900,
        "expected front>=2052 & rear>=1900 shield verts, got front={shield_verts_front} rear={shield_verts_rear}"
    );
    assert!(
        shield_dot > 1.0,
        "197 golden shield must stand in front of player (dot > +1.0m), got {shield_dot:+.3}m"
    );
    assert!(
        remote_dot < -1.0,
        "remote target effect must preserve -fwd orientation (dot < -1.0m), got {remote_dot:+.3}m"
    );
}

#[test]
fn real_cn_w13b_r2_tank_lb2_198_ice_wall_faces_front_grounds_properly_and_lives_past_2_1s() {
    let Some(mut store) = open_cn_store() else {
        return;
    };
    let loaded = store.preload_caster_skills(&[198], &[], Some(32));
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    let origin = [0.0f32, 0.0, 0.0];
    let fwd = [0.0f32, 0.0, -1.0];
    let cam_pos = [0.0f32, 2.2, 4.5].into();
    let cam_dir = [0.0f32, -1.2 / 4.657_252, -4.5 / 4.657_252].into();
    let cam_right = [-1.0f32, 0.0, 0.0].into();
    let cam_up = [0.0f32, 4.5 / 4.657_252, -1.2 / 4.657_252].into();

    let game = GameSnapshot {
        in_world: true,
        loading_or_cutscene: false,
        player_pos: origin.into(),
        ..Default::default()
    };

    let mut lv2t1t_panel_dot_sum = 0.0f32;
    let mut lv2t1t_panel_samples = 0usize;
    let mut lv2t0t_panel_dot_sum = 0.0f32;
    let mut lv2t0t_panel_samples = 0usize;
    let mut lv2t1t_y_min = f32::INFINITY;
    let mut lv2t1t_y_max = f32::NEG_INFINITY;
    let mut lv2t0t_y_min = f32::INFINITY;
    let mut lv2t0t_y_max = f32::NEG_INFINITY;
    let mut lv2t1t_last_frame = 0usize;
    let mut lv2t0t_last_frame = 0usize;

    with_no_anim_services(&game, Some(&store), |ctx| {
        ctx.avfx_player.set_hit_driven_target_vfx(true);
        ctx.avfx_player
            .set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(
                origin.into(),
                fwd.into(),
            ));
        ctx.limit_break.debug_set_tier(2);
        let mut job = DarkKnightPlugin::default();
        job.use_action(198, ActionSource::Hotkey, ctx);

        for frame in 0..=75 {
            ctx.avfx_player
                .update(1.0 / 30.0, origin.into(), fwd.into());
            for p in ctx.avfx_player.probe_frame_particles(
                &store,
                Default::default(),
                cam_right,
                cam_up,
                cam_pos,
                cam_dir,
                origin.into(),
                fwd.into(),
            ) {
                if p.vert_count == 0 {
                    continue;
                }
                let dot = (p.center[0] - origin[0]) * fwd[0]
                    + (p.center[1] - origin[1]) * fwd[1]
                    + (p.center[2] - origin[2]) * fwd[2];
                if p.effect_path.ends_with("lbk_tank_lv2t1t.avfx") {
                    lv2t1t_last_frame = lv2t1t_last_frame.max(frame);
                    if (1..=12).contains(&p.ptcl_idx) {
                        lv2t1t_panel_dot_sum += dot;
                        lv2t1t_panel_samples += 1;
                        lv2t1t_y_min = lv2t1t_y_min.min(p.bbox_min[1]);
                        lv2t1t_y_max = lv2t1t_y_max.max(p.bbox_max[1]);
                    }
                } else if p.effect_path.ends_with("lbk_tank_lv2t0t.avfx") {
                    lv2t0t_last_frame = lv2t0t_last_frame.max(frame);
                    if (1..=12).contains(&p.ptcl_idx) {
                        lv2t0t_panel_dot_sum += dot;
                        lv2t0t_panel_samples += 1;
                        lv2t0t_y_min = lv2t0t_y_min.min(p.bbox_min[1]);
                        lv2t0t_y_max = lv2t0t_y_max.max(p.bbox_max[1]);
                    }
                }
            }
        }
    });

    assert!(lv2t1t_panel_samples > 0 && lv2t0t_panel_samples > 0);
    let lv2t1t_mean_dot = lv2t1t_panel_dot_sum / lv2t1t_panel_samples as f32;
    let lv2t0t_mean_dot = lv2t0t_panel_dot_sum / lv2t0t_panel_samples as f32;
    let lv2t1t_dur_sec = lv2t1t_last_frame as f32 / 30.0;
    let lv2t0t_dur_sec = lv2t0t_last_frame as f32 / 30.0;

    eprintln!(
        "[W13b-R2 #3] 198 ice walls: lv2t1t mean_dot={lv2t1t_mean_dot:+.3}m y=[{lv2t1t_y_min:+.2},{lv2t1t_y_max:+.2}] last_f={lv2t1t_last_frame} ({lv2t1t_dur_sec:.2}s) | lv2t0t mean_dot={lv2t0t_mean_dot:+.3}m y=[{lv2t0t_y_min:+.2},{lv2t0t_y_max:+.2}] last_f={lv2t0t_last_frame} ({lv2t0t_dur_sec:.2}s)"
    );
    assert!(
        lv2t1t_mean_dot > 0.0,
        "198 lv2t1t 12 ice wall panels must stand in front of player (mean dot > 0), got {lv2t1t_mean_dot:+.3}m"
    );
    assert!(
        lv2t0t_mean_dot > 0.0,
        "198 lv2t0t 12 ice wall panels must stand in front of player (mean dot > 0), got {lv2t0t_mean_dot:+.3}m"
    );
    assert!(
        lv2t1t_y_min <= 0.35 && lv2t1t_y_max >= 1.80,
        "198 lv2t1t ice wall Y must ground cleanly without floating/burying: [{lv2t1t_y_min:+.2}, {lv2t1t_y_max:+.2}]"
    );
    assert!(
        lv2t0t_y_min <= 0.35 && lv2t0t_y_max >= 1.80,
        "198 lv2t0t ice wall Y must ground cleanly without floating/burying: [{lv2t0t_y_min:+.2}, {lv2t0t_y_max:+.2}]"
    );
    assert!(
        lv2t1t_dur_sec >= 2.1,
        "198 lv2t1t must remain alive >= 2.1s (got {lv2t1t_dur_sec:.2}s / f={lv2t1t_last_frame})"
    );
}
