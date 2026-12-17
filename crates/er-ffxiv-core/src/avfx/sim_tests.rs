use std::path::Path;

use crate::ffxiv_assets::DEFAULT_FFXIV_ROOT;

use super::*;

const ACTION_YUKIKAZE: u32 = 7480;
const ACTION_ENPI: u32 = 7486;
const ACTION_IAIJUTSU_CAST: u32 = 7867;
const ACTION_IAIJUTSU_CAST_COMMON: u32 = 7868;
const SAMPLE_ACTION_IDS: [u32; 26] = [
    7477, 7478, 7481, 7479, 7482, 7480, 7483, 7484, 7485, 7489, 7488, 7487, 16484, 16485,
    16486, 7486, 7490, 7491, 7492, 7493, 7496, 16481, 16487, 7499, 16482, 7498,
];
const SAMPLE_CAST_ENTRIES: [(u32, u32, &str); 2] = [
    (ACTION_IAIJUTSU_CAST, 7487, "cast_frost"),
    (ACTION_IAIJUTSU_CAST_COMMON, 7488, "cast_common"),
];

fn preload_sample_skills(store: &mut AvfxAssetStore) {
    let _ = store.preload_skills(&SAMPLE_ACTION_IDS, &SAMPLE_CAST_ENTRIES);
}

#[test]
fn caster_lbs_keep_a_fixed_ground_goal_at_native_scale() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let loaded = store.preload_caster_skills(&[203, 204, 7862], &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);
    let point = Vec3::new(17.0, 4.0, 2.0);
    for action in [203, 204, 7862] {
        let skill = store.get_skill(action).unwrap();
        let mut player = AvfxPlayer::new();
        player.set_live_target(Some(Vec3::Z * 12.0), 3.6);
        player.trigger_skill_at_ground_point(&skill, Vec3::ZERO, Vec3::X, point, true);
        player.set_live_target(Some(Vec3::Z * 5.0), 3.6);
        let cast = &player.casts[0];
        assert!(cast.timed_target);
        assert!(!cast.pending_triggers.is_empty());
        for pending in &cast.pending_triggers {
            assert_eq!(pending.target_world_pos, Some(point));
            assert_eq!(pending.projectile_goal_pos, Some(point));
            assert_eq!(pending.target_height_scale, 1.0);
            assert_eq!(pending.launch_forward, Vec3::X);
        }
    }
}

#[test]
fn native_red_mage_cast_and_hit_binders_follow_their_own_actors() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let loaded = store.preload_caster_skills(&[7503, 7505], &[(7910, 7503, "Jolt cast")], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    let cast = store.get_skill(7910).unwrap();
    let mut player = AvfxPlayer::new();
    let skel = PlayerSkeletonSnapshot::from_root_pose(Vec3::ZERO, Vec3::Z);
    player.trigger_cast_skill(&cast, Vec3::ZERO, Vec3::Z);
    for _ in 0..12 {
        player.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    let crystal = player.effects.iter().find(|e| e.weapon_bind_point == 0x201).unwrap();
    assert_eq!(crystal.timeline_time_bias, 0.0);
    let (_, crystal_pos, _) = AvfxPlayer::eval_binder_world(crystal, 0, &skel);
    assert_eq!(crystal_pos, skel.resolve_bpid_matrix(78, Vec3::ZERO).1);

    let thunder = store.get_skill(7505).unwrap();
    let mut player = AvfxPlayer::new();
    let target = Vec3::new(0.0, 2.0, 23.0);
    let target_height = 3.6;
    player.set_live_target(Some(target), target_height);
    player.set_hit_driven_target_vfx(true);
    player.trigger_skill(&thunder, Vec3::ZERO, Vec3::Z);
    assert_eq!(player.casts[0].pending_triggers.len(), 3);
    for _ in 0..19 {
        player.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    let mixed = player.effects.iter().find(|e| e.doc.binders.len() == 4).unwrap();
    assert!(!mixed.is_target_effect);
    let (_, caster_pos, _) = AvfxPlayer::eval_binder_world(mixed, 0, &skel);
    let (_, target_pos, _) = AvfxPlayer::eval_binder_world(mixed, 2, &skel);
    assert_eq!(caster_pos, skel.resolve_bpid_matrix(16, Vec3::ZERO).1);
    assert!((target_pos - (target + Vec3::Y * 1.98)).length() < 1e-5);
    assert_eq!(mixed.projectile_goal_pos, Some(target_pos));
    assert_eq!(AvfxPlayer::binder_scale(mixed, 0), Vec3::ONE);
    assert_eq!(AvfxPlayer::binder_scale(mixed, 2), Vec3::ONE);
    let count = player.effects.len();
    player.spawn_hit_impact_vfx(&thunder, None, target, target_height, Vec3::Z, 0, 1);
    assert_eq!(player.effects.len(), count);

    let jolt = store.get_skill(7503).unwrap();
    player.spawn_hit_impact_vfx(&jolt, None, target, target_height, Vec3::Z, 0, 1);
    assert_eq!(player.effects.len(), count + 1);
    let jolt_hit = player.effects.last().unwrap();
    assert_eq!(jolt_hit.doc.binders[0].source_bind_point_id, 19);
    assert_eq!(AvfxPlayer::eval_binder_world(jolt_hit, 0, &skel).1, target_pos);
    assert_eq!(AvfxPlayer::binder_scale(jolt_hit, 0), Vec3::splat(2.0));
}

#[test]
fn native_spline_tracks_split_in_world_space_and_survive_a_roll() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let ids = [7510, 7517, 7519];
    let loaded = store.preload_caster_skills(&ids, &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);
    let goal = Vec3::new(3.0, 2.0, 20.0);
    let skel = PlayerSkeletonSnapshot::from_root_pose(Vec3::ZERO, Vec3::Z);
    for action in ids {
        let skill = store.get_skill(action).unwrap();
        let trigger = skill.avfx_triggers.iter().find(|trigger| {
            trigger.doc.binders.iter().any(|b| b.variety == BinderVariety::Spline)
        }).unwrap();
        let mut effect = AvfxPlayer::spawn_effect(
            1, action, trigger, Vec3::ZERO, Vec3::Z, skel, true, 25.0,
            Some(goal + Vec3::Y), Some(goal), 1.0, None, 0.0, true, false,
        );
        let mut centers = Vec::new();
        for (index, binder) in effect.doc.binders.iter().enumerate() {
            if binder.variety != BinderVariety::Spline {
                continue;
            }
            let last_frame = binder.carry_over_factor.keys.last().unwrap().time;
            let destination = if matches!(binder.goal.as_ref().unwrap().point_type, 0 | 1 | 2) {
                goal + Vec3::Y
            } else {
                goal
            };
            effect.timeline.frame_30fps = last_frame * 0.88;
            let (world, pos, tangent) = AvfxPlayer::eval_binder_world(&effect, index as i32, &skel);
            effect.timeline.frame_30fps += 0.01;
            let (_, next, _) = AvfxPlayer::eval_binder_world(&effect, index as i32, &skel);
            assert!((next - pos).normalize().dot(tangent) > 0.999);
            let emitter_idx = effect.doc.timelines.iter().flat_map(|t| &t.items)
                .find(|item| item.enabled && item.binder_idx == index as i32 && item.emitter_idx >= 0)
                .unwrap().emitter_idx as usize;
            // Two Six-sided Star binders share a path. Their native emitters
            // supply the distinct +/-X offsets for the two visible swords.
            let offset = effect.doc.emitters[emitter_idx].pos.evaluate(last_frame * 0.88, [0.0; 3]);
            centers.push(world.transform_point3(Vec3::from(offset)));
            effect.timeline.frame_30fps = last_frame;
            assert!((AvfxPlayer::eval_binder_world(&effect, index as i32, &skel).1 - destination).length() < 1e-4);
        }
        assert_eq!(centers.len(), if action == 7510 { 1 } else { 6 });
        for (index, center) in centers.iter().enumerate() {
            for other in &centers[..index] {
                assert!(center.distance(*other) > 0.02, "action {action}: {center:?} / {other:?}");
            }
        }
        let mut player = AvfxPlayer::new();
        player.effects.push(effect);
        player.notify_player_roll();
        assert!(!player.effects[0].timeline.cancelled_by_roll);
    }
}

#[test]
fn native_models_preserve_billboard_roll_and_distribute_child_emitters() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let ids = [7516, 7528, 7529, 45961, 45962];
    let loaded = store.preload_caster_skills(&ids, &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);
    let origin = Vec3::new(3.0, 1.0, 4.0);
    let skel = PlayerSkeletonSnapshot::from_root_pose(origin, Vec3::Z);
    for action in [7528, 45961] {
        let skill = store.get_skill(action).unwrap();
        let doc = &skill.avfx_triggers.iter().find(|t| t.trigger.path.ends_with("t0h.avfx")).unwrap().doc;
        let tangent = |em: &crate::avfx::parser::AvfxEmitter, cr: Vec3, cu: Vec3| {
            let parent = avfx_euler_quat(Vec3::from(em.rot.evaluate(4.0, [0.0; 3])), em.rot_order);
            let camera = ffxiv_billboard_basis(RotDirBase::BillboardCamera, origin, cr, cu, None);
            let em_world = camera * Mat4::from_quat(parent);
            let roll = camera_billboard_roll_screen(em_world, cr, cu, true);
            camera.transform_vector3(roll * Vec3::X)
        };
        for yaw_deg in [0.0f32, 90.0, 180.0, 270.0] {
            let (s, c) = yaw_deg.to_radians().sin_cos();
            let cr = Vec3::new(c, 0.0, -s);
            let cu = Vec3::Y;
            let [a, b, c_bar] = [0, 1, 2].map(|i| tangent(&doc.emitters[i], cr, cu));
            assert!(a.angle_between(c_bar) < 1e-4, "action {action} yaw {yaw_deg}");
            assert!(
                (a.angle_between(b) - std::f32::consts::FRAC_PI_4).abs() < 1e-4,
                "action {action} yaw {yaw_deg}"
            );
            // Positive Z diagonal (`/` bottom-left <-> top-right): screen-right & screen-up signs MUST match!
            let br = b.dot(cr);
            let bu = b.dot(cu);
            assert!(
                br * bu > 0.45,
                "action {action} yaw {yaw_deg}: expected `/` positive Z slash, got (r={br:.3}, u={bu:.3})"
            );
        }
    }
    for action in [7516, 7529, 45962] {
        let skill = store.get_skill(action).unwrap();
        let trigger = skill.avfx_triggers.iter().find(|t| t.trigger.path.ends_with("c0h.avfx")
            && t.doc.models.get(7).is_some_and(|model| model.emit_points.len() == 15)).unwrap();
        let effect = AvfxPlayer::spawn_effect(
            1, action, trigger, origin, Vec3::Z, skel, false, 25.0, None, None, 1.0, None, 0.0, true, false,
        );
        let mut player = AvfxPlayer::new();
        player.effects.push(effect);
        let mut world_starts = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for _ in 0..45 {
            player.update(1.0 / 30.0, origin, Vec3::Z);
            let effect = &player.effects[0];
            for emitter in &effect.emitters {
                if emitter.model_emit_offset != Vec3::ZERO && seen.insert(emitter.uid) {
                    let (basis, _, _) = AvfxPlayer::eval_binder_world(effect, emitter.binder_idx, &skel);
                    world_starts.push(basis.transform_point3(emitter.cached_pos));
                }
            }
        }
        assert!(world_starts.len() >= 5, "action {action}: {world_starts:?}");
        for (index, pos) in world_starts[..5].iter().enumerate() {
            assert!(world_starts[..index].iter().all(|other| pos.distance(*other) > 0.01));
        }
    }
}

#[test]
fn native_target_shape_scale_linear_adjust_and_tmb_rotation_match_the_source() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let ids = [16526, 37006, 25858, 204];
    let loaded = store.preload_caster_skills(&ids, &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);
    let skel = PlayerSkeletonSnapshot::from_root_pose(Vec3::ZERO, Vec3::Z);
    for (action, suffix) in [
        (16526, "mgc_rp_r03t0h.avfx"), (37006, "mgc2rp026t0p.avfx"),
        (25858, "mgc2rp025c0g.avfx"), (204, "lbk_caster_lv2_2tm.avfx"),
    ] {
        let skill = store.get_skill(action).unwrap();
        let trigger = skill.avfx_triggers.iter().find(|t| t.trigger.path.ends_with(suffix)).unwrap();
        for goal in [Vec3::X * 20.0, Vec3::NEG_Z * 15.0] {
            let effect = AvfxPlayer::spawn_effect(
                1, action, trigger, Vec3::ZERO, Vec3::Z, skel, false, 25.0, None,
                Some(goal), (4.0f32 / 1.8).min(2.2), None, 0.0, true, false,
            );
            let (world, pos, forward) = AvfxPlayer::eval_binder_world(&effect, 0, &skel);
            match action {
                16526 | 37006 => {
                    assert_eq!(AvfxPlayer::binder_scale(&effect, 0), Vec3::ONE);
                    let axis = (world * Mat4::from_scale(AvfxPlayer::binder_scale(&effect, 0)))
                        .transform_vector3(Vec3::X);
                    assert!((axis.length() - 1.0).abs() < 1e-5);
                }
                25858 => {
                    assert!(pos.x.hypot(pos.z) < 0.001);
                    assert!((forward - goal.normalize()).length() < 1e-5);
                }
                204 => {
                    assert_eq!(trigger.trigger.time, 104);
                    assert!(world.transform_vector3(Vec3::Z).normalize().dot(forward) < -0.9999);
                }
                _ => unreachable!(),
            }
        }
    }
}

#[test]
fn yukikaze_sim_generates_textured_batches_and_fades_out_cleanly_on_roll() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let yuki = store.load_skill_by_action_id(ACTION_YUKIKAZE).unwrap();

    let mut player = AvfxPlayer::new();
    player.trigger_skill(&yuki, Vec3::new(10.0, 0.0, 5.0), Vec3::Z);

    // Advance 3 frames (~100 ms): main Yukikaze slash meshes & snowflakes must be active!
    for f in 0..3 {
        player.update(1.0 / 30.0, Vec3::new(10.0, 0.0, 5.0), Vec3::Z);
        let sub = player.build_frame_submission(
            &store,
            true,
            true,
            Mat4::IDENTITY,
            Vec3::X,
            Vec3::Y,
            Vec3::new(10.0, 0.0, 5.0),
            Vec3::Z,
            0.00002,
            f,
        );
        if f == 2 {
            assert!(!sub.batches.is_empty(), "Yukikaze must produce AVFX draw batches");
            assert!(sub.vertices.len() >= 100, "Yukikaze must emit slash mesh + snowflake verts");
            assert!(
                sub.batches.iter().any(|b| b.tex1_path.is_some()),
                "Yukikaze batches must bind real FFXIV textures"
            );
        }
    }

    // Now trigger roll interrupt -> attached Yukikaze must fade smoothly over 140 ms and vanish!
    player.notify_player_roll();
    assert_eq!(player.stats().roll_interrupts, 1);
    // Halfway through fade (~70ms): still visible (smooth fade, not instant hard cut)
    player.update(0.07, Vec3::new(11.0, 0.0, 6.0), Vec3::X);
    assert!(
        player.stats().active_effects > 0,
        "should still be fading smoothly at 70ms"
    );
    // After full 140ms fade (+ margin): zero lingering effects!
    player.update(0.10, Vec3::new(12.0, 0.0, 7.0), Vec3::X);
    assert_eq!(
        player.stats().active_effects,
        0,
        "all attached Yukikaze effects must vanish cleanly after roll fade-out"
    );
}

#[test]
fn enpi_detached_projectile_flies_straight_even_when_player_turns_and_rolls() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let enpi = store.load_skill_by_action_id(ACTION_ENPI).unwrap();

    let mut player = AvfxPlayer::new();
    let launch_pos = Vec3::new(0.0, 0.0, 0.0);
    let launch_fwd = Vec3::Z;
    player.trigger_skill(&enpi, launch_pos, launch_fwd);

    // Step 1 frame to spawn Enpi projectile
    player.update(1.0 / 30.0, launch_pos, launch_fwd);
    let p0 = *player
        .detached_projectile_positions()
        .first()
        .expect("Enpi must spawn a detached Linear Binder projectile");

    // Player immediately turns 180 degrees (-Z), moves sideways (+5 X), and ROLLS!
    player.notify_player_roll();
    for f in 1..=6 {
        player.update(1.0 / 30.0, Vec3::new(5.0, 0.0, -3.0), Vec3::NEG_Z);
        let _ = player.build_frame_submission(
            &store,
            true,
            true,
            Mat4::IDENTITY,
            Vec3::X,
            Vec3::Y,
            Vec3::new(5.0, 0.0, -3.0),
            Vec3::NEG_Z,
            0.00002,
            f,
        );
    }

    let p1 = *player
        .detached_projectile_positions()
        .first()
        .expect("detached Enpi projectile must survive player roll!");
    // Must have flown far forward along original +Z trajectory, with X still near 0!
    assert!(
        p1.z > p0.z + 8.0,
        "Enpi projectile must fly forward along launch +Z (p0={p0:?}, p1={p1:?})"
    );
    assert!(
        (p1.x - p0.x).abs() < 0.05,
        "Enpi projectile X must stay on original straight line despite player turning/moving (p0={p0:?}, p1={p1:?})"
    );
}

#[test]
fn repeated_30_casts_queue_each_texture_for_gpu_upload_at_most_once() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let yuki = store.load_skill_by_action_id(ACTION_YUKIKAZE).unwrap();
    let enpi = store.load_skill_by_action_id(ACTION_ENPI).unwrap();

    let mut player = AvfxPlayer::new();
    let mut first_cast_uploads = 0usize;
    let mut later_cast_uploads = 0usize;

    // First cast of each skill warms up all textures
    player.trigger_skill(&yuki, Vec3::ZERO, Vec3::Z);
    player.trigger_skill(&enpi, Vec3::ZERO, Vec3::Z);
    for f in 0..45u64 {
        player.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        let sub = player.build_frame_submission(
            &store,
            true,
            true,
            Mat4::IDENTITY,
            Vec3::X,
            Vec3::Y,
            Vec3::ZERO,
            Vec3::Z,
            0.00002,
            f,
        );
        first_cast_uploads += sub.pending_textures.len();
    }
    assert!(first_cast_uploads > 0);

    // Next 30 casts must queue ZERO additional GPU texture uploads!
    for cast_i in 0..30u64 {
        player.trigger_skill(if cast_i % 2 == 0 { &yuki } else { &enpi }, Vec3::ZERO, Vec3::Z);
        for step in 0..10u64 {
            player.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
            let sub = player.build_frame_submission(
                &store,
                true,
                true,
                Mat4::IDENTITY,
                Vec3::X,
                Vec3::Y,
                Vec3::ZERO,
                Vec3::Z,
                0.00002,
                100 + cast_i * 10 + step,
            );
            later_cast_uploads += sub.pending_textures.len();
        }
        player.clear_all();
    }
    assert_eq!(
        later_cast_uploads, 0,
        "30 repeated casts must trigger ZERO additional GPU texture uploads"
    );
}

#[test]
fn attached_yukikaze_tracks_live_skeleton_bpid_rotation_on_turn() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let yuki = store.load_skill_by_action_id(ACTION_YUKIKAZE).unwrap();

    let mut player_fwd_z = AvfxPlayer::new();
    let skel_z = PlayerSkeletonSnapshot::from_root_pose(Vec3::ZERO, Vec3::Z);
    player_fwd_z.set_live_skeleton(skel_z);
    player_fwd_z.trigger_skill(&yuki, Vec3::ZERO, Vec3::Z);
    for _ in 0..3 {
        player_fwd_z.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    let sub_z = player_fwd_z.build_frame_submission(
        &store,
        true,
        true,
        Mat4::IDENTITY,
        Vec3::X,
        Vec3::Y,
        Vec3::ZERO,
        Vec3::Z,
        0.00002,
        3,
    );

    // Now simulate turning the live c0000 skeleton +90 degrees toward +X mid-cast!
    let mut player_turned_x = AvfxPlayer::new();
    player_turned_x.set_live_skeleton(skel_z);
    player_turned_x.trigger_skill(&yuki, Vec3::ZERO, Vec3::Z);
    player_turned_x.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    let skel_x = PlayerSkeletonSnapshot::from_root_pose(Vec3::ZERO, Vec3::X);
    player_turned_x.set_live_skeleton(skel_x);
    for _ in 0..2 {
        player_turned_x.update(1.0 / 30.0, Vec3::ZERO, Vec3::X);
    }
    let sub_x = player_turned_x.build_frame_submission(
        &store,
        true,
        true,
        Mat4::IDENTITY,
        Vec3::X,
        Vec3::Y,
        Vec3::ZERO,
        Vec3::X,
        0.00002,
        3,
    );

    assert!(!sub_z.vertices.is_empty());
    assert_eq!(sub_z.vertices.len(), sub_x.vertices.len());
    // The first Model vertex of the attached Yukikaze slash must rotate 90 deg from +Z into +X
    let v_z = Vec3::from(sub_z.vertices[0].pos);
    let v_x = Vec3::from(sub_x.vertices[0].pos);
    assert!(
        (v_z - v_x).length() > 0.25,
        "attached BPID slash vertices must rotate with live skeleton (v_z={v_z:?}, v_x={v_x:?})"
    );
}

#[test]
fn ffxiv_basis_maps_rh_plus_x_left_to_er_screen_left_not_right() {
    // Player facing +Z in Elden Ring (screen-right = up.cross(+Z) = +X, screen-left = -X).
    // FFXIV local +X is character LEFT, so transforming (+1, 0, 0) must land on -X (screen-left)!
    let m = basis_from_pos_fwd(Vec3::ZERO, Vec3::Z);
    let mapped_left = m.transform_point3(Vec3::new(1.0, 0.0, 0.0));
    assert!(
        (mapped_left - Vec3::NEG_X).length() < 1e-5,
        "FFXIV +X (character LEFT) must map to ER -X (screen LEFT), got {mapped_left:?}"
    );
}

#[test]
fn all_26_m2_samurai_skills_simulate_bounded_and_expire_cleanly() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    preload_sample_skills(&mut store);

    let mut offenders = Vec::new();
    for &aid in &SAMPLE_ACTION_IDS {
        let skill = store.get_skill(aid).unwrap();
        let mut player = AvfxPlayer::new();
        player.trigger_skill(&skill, Vec3::ZERO, Vec3::Z);
        let mut peak_ptcl = 0usize;
        let mut peak_verts = 0usize;
        for f in 0..240u64 {
            player.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
            let sub = player.build_frame_submission(
                &store,
                true,
                true,
                Mat4::IDENTITY,
                Vec3::X,
                Vec3::Y,
                Vec3::ZERO,
                Vec3::Z,
                0.00002,
                f,
            );
            let st = player.stats();
            peak_ptcl = peak_ptcl.max(st.active_particles);
            peak_verts = peak_verts.max(sub.vertices.len());
        }
        let leftover = player.stats().active_effects;
        if leftover > 0 || peak_ptcl > 1500 || peak_verts >= MAX_AVFX_VERTICES {
            offenders.push(format!(
                "Action {} ('{}'): leftover_eff={leftover}, peak_ptcl={peak_ptcl}, peak_verts={peak_verts}",
                aid, skill.action_name
            ));
        }
    }
    assert!(
        offenders.is_empty(),
        "Some skills leaked/stuck or blew up particle budget:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn trigger_skill_bound_propagates_anim_id_and_syncs_without_double_stepping() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let yukikaze = store.load_skill_by_action_id(7480).unwrap();

    let mut player = AvfxPlayer::new();
    let bound_id = 29_033_000;
    player.trigger_skill_bound(&yukikaze, Vec3::ZERO, Vec3::Z, Some(bound_id));

    // Initial tick fires frame-0 trigger(s) and propagates bound_anim_id to spawned effects
    player.update(1.0 / 60.0, Vec3::ZERO, Vec3::Z);
    assert!(
        !player.active_effect_timelines().is_empty(),
        "Yukikaze should spawn at least one effect immediately"
    );
    for tl in player.active_effect_timelines() {
        assert_eq!(tl.bound_anim_id, Some(bound_id));
    }

    // Mismatched anim_id must NOT increment timeline_sync_hits
    assert_eq!(player.sync_external_anim(10_000, 0.25), 0);
    assert_eq!(player.stats().timeline_sync_hits, 0);

    // Matching anim_id aligns effect timeline to 0.40s (minus each effect's TMB spawn_offset_sec)
    // and update(dt) must NOT double-step past 0.40s on the synced frame!
    let synced = player.sync_external_anim(bound_id, 0.40);
    assert!(synced > 0);
    player.update(1.0 / 60.0, Vec3::ZERO, Vec3::Z);
    let st = player.stats();
    assert_eq!(st.timeline_sync_hits, 1);
    assert_eq!(st.last_synced_anim_id, bound_id);
    assert!((st.last_synced_anim_time - 0.40).abs() < 1e-5);
    let mut saw_frame0_exact_040 = false;
    for tl in player.active_effect_timelines() {
        assert!(
            tl.last_synced_anim_time.is_some(),
            "every active effect (including newly spawned ones) must be synced to external clock"
        );
        assert!(
            tl.elapsed_sec <= 0.40 + 1e-4,
            "synced effect timeline must not double-step past 0.40s, got {}",
            tl.elapsed_sec
        );
        if (tl.elapsed_sec - 0.40).abs() < 1e-4 {
            saw_frame0_exact_040 = true;
        }
    }
    assert!(
        saw_frame0_exact_040,
        "at least one frame-0 Yukikaze effect must sit exactly at 0.40s without double-stepping"
    );
}

#[test]
fn gekko_moon_emitter_always_faces_camera_from_orthogonal_angles() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let gekko = store.load_skill_by_action_id(7481).unwrap();

    let mut player = AvfxPlayer::new();
    player.trigger_skill(&gekko, Vec3::ZERO, Vec3::Z);
    // Advance until Ptcl[8] (moon_obj01at) becomes active and visible.
    let mut found_frame = None;
    for f in 1..=120 {
        player.update(1.0 / 60.0, Vec3::ZERO, Vec3::Z);
        let probe = player.build_frame_submission(
            &store,
            true,
            false,
            Mat4::IDENTITY,
            Vec3::X,
            Vec3::Y,
            Vec3::ZERO,
            Vec3::Z,
            0.0,
            f,
        );
        if probe.batches.iter().any(|b| {
            b.tex1_path
                .as_deref()
                .map(|p| p.contains("moon_obj01at"))
                .unwrap_or(false)
        }) {
            found_frame = Some(f);
            break;
        }
    }
    assert!(
        found_frame.is_some(),
        "Gekko moon_obj01at never became visible within 2.0s"
    );

    let check_camera = |player: &mut AvfxPlayer, cam_right: Vec3, cam_up: Vec3, label: &str| {
        let sub = player.build_frame_submission(
            &store,
            true,
            false,
            Mat4::IDENTITY,
            cam_right,
            cam_up,
            Vec3::ZERO,
            Vec3::Z,
            0.0,
            1,
        );
        let moon_batch = sub
            .batches
            .iter()
            .find(|b| {
                b.tex1_path
                    .as_deref()
                    .map(|p| p.contains("moon_obj01at"))
                    .unwrap_or(false)
            })
            .unwrap_or_else(|| panic!("{label}: missing moon_obj01at batch"));
        assert_eq!(moon_batch.vertex_count, 6, "{label}: moon quad should have 6 vertices");
        let s = moon_batch.start_vertex as usize;
        let p0 = Vec3::from(sub.vertices[s].pos);
        let p1 = Vec3::from(sub.vertices[s + 1].pos);
        let p2 = Vec3::from(sub.vertices[s + 2].pos);
        let e1 = p1 - p0;
        let e2 = p2 - p1;
        let width = e1.length();
        let height = e2.length();
        assert!(
            (width - height).abs() < 0.05 && width > 2.5,
            "{label}: moon must be ~2.85m 1:1 circle, got {width:.3}x{height:.3}"
        );
        let normal = e1.cross(e2).normalize();
        let view_axis = cam_right.cross(cam_up).normalize();
        assert!(
            normal.dot(view_axis).abs() > 0.999,
            "{label}: moon normal {normal:?} must align with camera axis {view_axis:?}"
        );
    };

    check_camera(&mut player, Vec3::X, Vec3::Y, "Camera-Front (0 deg)");
    check_camera(&mut player, Vec3::Z, Vec3::Y, "Camera-Side (90 deg)");
    let diag_r = Vec3::new(0.6, 0.0, 0.8).normalize();
    let diag_u = Vec3::new(-0.24, 0.95, 0.18).normalize();
    let diag_u = (diag_u - diag_r * diag_u.dot(diag_r)).normalize();
    check_camera(&mut player, diag_r, diag_u, "Camera-Oblique (pitch+yaw)");
}

#[test]
fn yukikaze_c1t_ice_spear_points_forward_via_vemt_normal() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let yukikaze = store.load_skill_by_action_id(7480).unwrap();
    let c1_trig = yukikaze
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.ends_with("2kt_ws04c1t.avfx"))
        .expect("missing 2kt_ws04c1t.avfx")
        .clone();
    let single_spear_verts = c1_trig.doc.models[1].indices.len() as u32;
    // Isolate `2kt_ws04c1t.avfx` alone so we inspect `Ptcl[4]` (`Modl[1]`) without `c0t` slash mesh!
    let mut isolated = (*yukikaze).clone();
    isolated.avfx_triggers = vec![c1_trig];

    let mut player = AvfxPlayer::new();
    player.trigger_skill(&isolated, Vec3::ZERO, Vec3::Z);
    for _ in 0..12 {
        player.update(1.0 / 60.0, Vec3::ZERO, Vec3::Z);
    }
    let sub = player.build_frame_submission(
        &store,
        true,
        false,
        Mat4::IDENTITY,
        Vec3::X,
        Vec3::Y,
        Vec3::ZERO,
        Vec3::Z,
        0.0,
        12,
    );
    // `2kt_ws04c1t` Emit[1] CrC (3+3+1) must spawn all 7 symmetric VEmt ice shards!
    let spawned_shards: usize = player
        .effects
        .iter()
        .flat_map(|e| e.emitters.iter())
        .filter(|em| em.emit_idx == 1)
        .map(|em| em.particles.len())
        .sum();
    assert_eq!(
        spawned_shards, 7,
        "Yukikaze Emit[1] CrC (3+3+1) must spawn all 7 symmetric VEmt ice shards"
    );
    // `2kt_ws04c1t` Ptcl[4] (`Modl[1]`, `CulT=1` backface culling) emits ~half of `186*7 = 1302`
    // front-facing vertices while cleanly culling backfaces!
    let spear_batch = sub
        .batches
        .iter()
        .max_by_key(|b| b.vertex_count)
        .expect("should render Yukikaze 2nd-hit ice spear mesh batch");
    assert!(
        spear_batch.vertex_count > single_spear_verts * 2
            && spear_batch.vertex_count <= single_spear_verts * 7,
        "Yukikaze Ptcl[4] (CulT=1) must emit front-facing shard vertices, got {}",
        spear_batch.vertex_count
    );
    let s = spear_batch.start_vertex as usize;
    let verts = &sub.vertices[s..s + spear_batch.vertex_count as usize];
    let min_z = verts.iter().map(|v| v.pos[2]).fold(f32::MAX, f32::min);
    let max_z = verts.iter().map(|v| v.pos[2]).fold(f32::MIN, f32::max);
    let cx: f32 = verts.iter().map(|v| v.pos[0]).sum::<f32>() / verts.len() as f32;
    let cy: f32 = verts.iter().map(|v| v.pos[1]).sum::<f32>() / verts.len() as f32;
    let cz: f32 = verts.iter().map(|v| v.pos[2]).sum::<f32>() / verts.len() as f32;
    // Parent Emit[2] rot=PI rotates child Emit[1] pos=(0,0,+0.7) -> (0,0,-0.7), placing emitter at 2.2-0.7=1.5m
    // and the forward-pointing 7-shard ice cluster centered on the blade axis (cx ~ 0, cy ~ EID 29 torso 1.045m, cz ~ 2.0m)!
    assert!(
        cx.abs() < 0.08 && (cy - 1.045).abs() < 0.08 && cz > 1.5 && cz < 2.4,
        "7-shard ice cluster must align symmetrically along katana blade axis, got center=({cx:.3}, {cy:.3}, {cz:.3})"
    );
    // Check the center tip shard (VEmt[6], aligned along `(cx, cy)` near the blade axis) points cleanly forward (+Z).
    // With authentic per-shard random `Rot.ZR` & `Scl.XR/ZR` under `CulT=1`, isolate the central shard's vertices
    // near `(cx, cy)` rather than assuming equal culled vertex counts across all 7 shards.
    let tip_verts: Vec<&AvfxVertex> = verts
        .iter()
        .filter(|v| ((v.pos[0] - cx).powi(2) + (v.pos[1] - cy).powi(2)).sqrt() < 0.22)
        .collect();
    assert!(tip_verts.len() >= 12, "center tip shard should have >=12 verts, got {}", tip_verts.len());
    let t_min_z = tip_verts.iter().map(|v| v.pos[2]).fold(f32::MAX, f32::min);
    let t_max_z = tip_verts.iter().map(|v| v.pos[2]).fold(f32::MIN, f32::max);
    let t_mid_z = 0.5 * (t_min_z + t_max_z);
    let t_span = t_max_z - t_min_z;
    assert!(t_span > 0.2, "center spear should span along Z, got {t_span:.3}");
    let mut tip_r = 0.0f32;
    let mut base_r = 0.0f32;
    let tcx: f32 = tip_verts.iter().map(|v| v.pos[0]).sum::<f32>() / tip_verts.len() as f32;
    let tcy: f32 = tip_verts.iter().map(|v| v.pos[1]).sum::<f32>() / tip_verts.len() as f32;
    for v in &tip_verts {
        let r = ((v.pos[0] - tcx).powi(2) + (v.pos[1] - tcy).powi(2)).sqrt();
        if v.pos[2] > t_mid_z + 0.35 * t_span {
            tip_r = tip_r.max(r);
        } else if v.pos[2] < t_mid_z - 0.35 * t_span {
            base_r = base_r.max(r);
        }
    }
    assert!(
        tip_r < base_r,
        "Yukikaze ice spear sharp tip must point FORWARD (+Z): tip_r={tip_r:.4} should be < base_r={base_r:.4} (z=[{min_z:.3}, {max_z:.3}])"
    );
}

#[test]
fn t0t_target_effect_binds_to_real_target_pos_and_falls_back_when_unlocked() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let yukikaze = store.load_skill_by_action_id(7480).unwrap();

    // 1. With locked-on target at (6.0, 2.0, 4.0) (distinct from player origin (0,0,0) + fwd*2):
    let target_ground = Vec3::new(6.0, 2.0, 4.0);
    let mut player = AvfxPlayer::new();
    player.set_live_target(Some(target_ground), 1.8);
    let cast_id = player.trigger_skill(&yukikaze, Vec3::ZERO, Vec3::Z);
    assert!(cast_id >= 1);
    for _ in 0..30 {
        player.update(1.0 / 60.0, Vec3::ZERO, Vec3::Z);
    }
    let target_positions = player.target_effect_positions();
    assert!(
        !target_positions.is_empty(),
        "Yukikaze must spawn at least one target-bound t0t effect"
    );
    for p in &target_positions {
        let horiz_err = Vec3::new(p.x - target_ground.x, 0.0, p.z - target_ground.z).length();
        assert!(
            horiz_err < 1.2 && p.y >= target_ground.y,
            "t0t effect must land at real locked target {target_ground:?}, got {p:?}"
        );
    }

    // 2. Without locked-on target -> graceful fallback to player_pos + fwd * 2.0:
    let mut player_fb = AvfxPlayer::new();
    player_fb.set_live_target(None, 1.8);
    player_fb.trigger_skill(&yukikaze, Vec3::ZERO, Vec3::Z);
    for _ in 0..30 {
        player_fb.update(1.0 / 60.0, Vec3::ZERO, Vec3::Z);
    }
    let fb_positions = player_fb.target_effect_positions();
    assert!(!fb_positions.is_empty());
    for p in &fb_positions {
        let horiz_err = Vec3::new(p.x, 0.0, p.z - 2.0).length();
        assert!(
            horiz_err < 1.2,
            "unlocked t0t effect must fall back near fwd*2.0 (0,*,2), got {p:?}"
        );
    }
}

#[test]
fn t0t_multi_hit_burst_clusters_partition_cleanly_across_segments() {
    let mut store = match AvfxAssetStore::open(std::path::Path::new(
        crate::ffxiv_assets::DEFAULT_FFXIV_ROOT,
    )) {
        Ok(s) => s,
        Err(_) => return,
    };
    // Verify all 4 direct-converted 2-hit skills have 2 distinct t0t clusters
    for (aid, label) in [(7480u32, "雪风"), (7481, "月光"), (7482, "花车"), (7487, "雪月花")] {
        let skill = store.load_skill_by_action_id(aid).expect(label);
        let t0t = skill
            .avfx_triggers
            .iter()
            .find(|t| t.doc.binders.iter().any(|b| b.source_bind_type == 1))
            .expect("skill must have t0t trigger");
        let clusters = AvfxPlayer::extract_t0t_burst_clusters(&t0t.doc);
        assert_eq!(
            clusters.len(),
            2,
            "{label} ({aid}) t0t must partition into 2 burst clusters, got {clusters:?}"
        );
        // Spawn segment 0 and segment 1 separately and verify each sets a distinct start window
        let mut player = AvfxPlayer::new();
        player.spawn_hit_impact_vfx(&skill, None, Vec3::new(0.0, 0.0, 3.0), 1.8, Vec3::Z, 0, 2);
        player.spawn_hit_impact_vfx(&skill, None, Vec3::new(0.0, 0.0, 3.0), 1.8, Vec3::Z, 1, 2);
        assert_eq!(player.effects.len(), 2);
        let w0 = player.effects[0].timeline_start_window.expect("seg0 window");
        let w1 = player.effects[1].timeline_start_window.expect("seg1 window");
        assert!(w1.0 > w0.1, "{label} seg1 cluster ({w1:?}) must strictly follow seg0 ({w0:?})");
    }
}

#[test]
fn polyline_decal_and_decal_ring_emit_bounded_ground_and_ribbon_geometry() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();

    // 1. Guren (`7496`): Polyline `Ptcl[5]` (`line_1f_010c_128_d5_m.atex`) via `Emit[7] -> Emit[6]`
    let guren = store.load_skill_by_action_id(7496).unwrap();
    let mut p_guren = AvfxPlayer::new();
    p_guren.trigger_skill(&guren, Vec3::ZERO, Vec3::Z);
    let mut guren_poly_verts = 0u32;
    for f in 1..=60u64 {
        p_guren.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        let sub = p_guren.build_frame_submission(
            &store,
            true,
            true,
            Mat4::IDENTITY,
            Vec3::X,
            Vec3::Y,
            Vec3::ZERO,
            Vec3::Z,
            0.00002,
            f,
        );
        for b in &sub.batches {
            if b.tex1_path
                .as_deref()
                .map(|s| s.contains("line_1f_010c"))
                .unwrap_or(false)
            {
                guren_poly_verts = guren_poly_verts.max(b.vertex_count);
            }
        }
    }
    assert!(
        guren_poly_verts >= 12,
        "Guren Polyline must emit multi-segment ribbon geometry, got max {guren_poly_verts} verts"
    );

    // 2. Ikishoten (`16482`): Polyline `Ptcl[12]` (`line_kiseki1t.atex`) follows moving player/katana
    let iki = store.load_skill_by_action_id(16482).unwrap();
    let mut p_iki = AvfxPlayer::new();
    p_iki.trigger_skill(&iki, Vec3::ZERO, Vec3::Z);
    let mut iki_poly_verts = 0u32;
    for f in 1..=30u64 {
        let pos = Vec3::new((f as f32 * 0.12).sin() * 0.6, 0.0, f as f32 * 0.08);
        p_iki.update(1.0 / 30.0, pos, Vec3::Z);
        let sub = p_iki.build_frame_submission(
            &store,
            true,
            true,
            Mat4::IDENTITY,
            Vec3::X,
            Vec3::Y,
            pos,
            Vec3::Z,
            0.00002,
            f,
        );
        for b in &sub.batches {
            if b.tex1_path
                .as_deref()
                .map(|s| s.contains("line_kiseki1t"))
                .unwrap_or(false)
            {
                iki_poly_verts = iki_poly_verts.max(b.vertex_count);
            }
        }
    }
    assert!(
        iki_poly_verts >= 12,
        "Ikishoten katana Polyline must emit multi-segment ribbon geometry when moving, got {iki_poly_verts}"
    );

    // 3. Kaeshi Setsugekka (`16486`): Deferred Box Decal (`moon_obj02at`) + DecalRing (`uv_kemf` + `grd_01t`)
    //    centered at `ground_y` with `TD` ripple distortion enabled!
    let kaeshi = store.load_skill_by_action_id(16486).unwrap();
    let mut p_kaeshi = AvfxPlayer::new();
    let ground_y = 2.5f32;
    let player_pos = Vec3::new(0.0, ground_y, 0.0);
    p_kaeshi.trigger_skill(&kaeshi, player_pos, Vec3::Z);
    let mut saw_moon_decal = false;
    let mut saw_ring_decal = false;
    for f in 1..=45u64 {
        p_kaeshi.update(1.0 / 30.0, player_pos, Vec3::Z);
        let sub = p_kaeshi.build_frame_submission(
            &store,
            true,
            true,
            Mat4::IDENTITY,
            Vec3::X,
            Vec3::Y,
            player_pos,
            Vec3::Z,
            0.00002,
            f,
        );
        for d in &sub.decals {
            let c = d.box_world.w_axis;
            if !d.is_ring
                && d.tex1_path
                    .as_deref()
                    .map(|p| p.contains("moon_obj02at"))
                    .unwrap_or(false)
            {
                saw_moon_decal = true;
                assert!(
                    (c.y - ground_y).abs() < 0.05,
                    "Moon deferred decal box Y must center at ground_y={ground_y}, got {}",
                    c.y
                );
                assert!(d.td_path.is_some(), "Kaeshi moon decal must bind TD distortion texture");
            }
            if d.is_ring
                && d.tex1_path
                    .as_deref()
                    .map(|p| p.contains("uv_kemf"))
                    .unwrap_or(false)
                && d.tex2_path
                    .as_deref()
                    .map(|p| p.contains("grd_01t"))
                    .unwrap_or(false)
            {
                saw_ring_decal = true;
                assert!(
                    (c.y - ground_y).abs() < 0.05,
                    "DecalRing deferred box Y must center at ground_y={ground_y}, got {}",
                    c.y
                );
            }
        }
    }
    assert!(saw_moon_decal, "Kaeshi Setsugekka must emit deferred moon_obj02at Decal");
    assert!(saw_ring_decal, "Kaeshi Setsugekka must emit deferred DecalRing");

    // 4. Shoha (`16487`): empty-COF Linear binder stays ground-anchored (NOT detached flying projectile!)
    let shoha = store.load_skill_by_action_id(16487).unwrap();
    let mut p_shoha = AvfxPlayer::new();
    p_shoha.trigger_skill(&shoha, Vec3::ZERO, Vec3::Z);
    for _ in 0..10 {
        p_shoha.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    assert_eq!(
        p_shoha.stats().detached_projectiles,
        0,
        "Shoha empty-COF Linear beam must stay anchored, not detach as a flying projectile"
    );
}

#[test]
fn enpi_c1t_spawns_two_symmetric_x_crossed_crescent_blades() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let enpi = store.load_skill_by_action_id(ACTION_ENPI).unwrap();
    let c1_trig = enpi
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.ends_with("2kt_ws10c1t.avfx"))
        .expect("missing 2kt_ws10c1t.avfx")
        .clone();
    let single_blade_verts = c1_trig.doc.models[1].indices.len();
    let mut isolated = (*enpi).clone();
    isolated.avfx_triggers = vec![c1_trig];

    let mut player = AvfxPlayer::new();
    player.trigger_skill(&isolated, Vec3::ZERO, Vec3::Z);
    // Step 3 frames into flight (well inside Ptcl[1]'s 14-frame lifetime)
    for _ in 0..3 {
        player.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    let sub = player.build_frame_submission(
        &store,
        true,
        true,
        Mat4::IDENTITY,
        Vec3::X,
        Vec3::Y,
        Vec3::ZERO,
        Vec3::Z,
        0.00002,
        3,
    );
    // Ptcl[1] uses Modl[1] (`cut_grd1bt` crescent wing) spawned twice simultaneously via CrTm=1, CrCn=2, BIAZ=+30 deg.
    let blade_batch = sub
        .batches
        .iter()
        .find(|b| b.vertex_count as usize == single_blade_verts * 2)
        .expect("Enpi c1t must render EXACTLY 2 twin crescent blades simultaneously (CrCn=2)");
    let s = blade_batch.start_vertex as usize;
    let b0 = &sub.vertices[s..s + single_blade_verts];
    let b1 = &sub.vertices[s + single_blade_verts..s + single_blade_verts * 2];

    // Compute average upper-half X of each blade relative to its center:
    // Blade 0 (-15 deg) and Blade 1 (+15 deg) must tilt in opposite X directions symmetrically!
    let upper_tilt_x = |verts: &[AvfxVertex]| -> f32 {
        let cy = verts.iter().map(|v| v.pos[1]).sum::<f32>() / verts.len() as f32;
        let cx = verts.iter().map(|v| v.pos[0]).sum::<f32>() / verts.len() as f32;
        let mut sum = 0.0f32;
        let mut cnt = 0usize;
        for v in verts {
            if v.pos[1] > cy + 0.15 {
                sum += v.pos[0] - cx;
                cnt += 1;
            }
        }
        if cnt > 0 { sum / cnt as f32 } else { 0.0 }
    };
    let tilt0 = upper_tilt_x(b0);
    let tilt1 = upper_tilt_x(b1);
    assert!(
        tilt0 * tilt1 < -0.005,
        "Enpi twin blades must cross in opposite symmetric X angles, got tilt0={tilt0:.4}, tilt1={tilt1:.4}"
    );
    assert!(
        (tilt0 + tilt1).abs() < 0.03,
        "Enpi twin blades must be symmetric around flight axis (tilt0={tilt0:.4}, tilt1={tilt1:.4})"
    );

    // Also verify 3D pitched uphill target flight & t0t detonation handoff
    let mut p_uphill = AvfxPlayer::new();
    let target_ground = Vec3::new(0.0, 2.5, 8.0);
    let target_torso = Vec3::new(0.0, 3.6, 8.0);
    p_uphill.set_live_target_with_center(Some(target_ground), Some(target_torso), 1.8);
    let cid = p_uphill.trigger_skill(&enpi, Vec3::ZERO, Vec3::Z);
    for _ in 0..8 {
        p_uphill.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    let pos_mid = *p_uphill
        .detached_projectile_positions()
        .first()
        .expect("uphill Enpi projectile must be active");
    assert!(
        pos_mid.y > 1.8,
        "Enpi projectile must pitch upward toward elevated target, got y={:.3}",
        pos_mid.y
    );
    p_uphill.detonate_projectile_at(cid, target_ground, 1.8);
    assert_eq!(p_uphill.stats().detached_projectiles, 0);
    assert!(
        !p_uphill.target_effect_positions().is_empty(),
        "Enpi detonation must trigger t0t impact at target position"
    );
}

#[test]
fn gekko_opening_moon_arc_is_coplanar_with_camera_moon_and_first_slash_aligns_forward() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let gekko = store.load_skill_by_action_id(7481).unwrap();
    let c0_trig = gekko
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.ends_with("2kt_ws05c0t.avfx"))
        .expect("missing 2kt_ws05c0t.avfx")
        .clone();
    let mut isolated = (*gekko).clone();
    isolated.avfx_triggers = vec![c0_trig];

    let mut player = AvfxPlayer::new();
    player.trigger_skill(&isolated, Vec3::ZERO, Vec3::Z);

    // Step through 2kt_ws05c0t where Emit[0] (first slash) & Emit[2] (full moon + 64-seg Disc rings) sweep!
    let mut saw_coplanar_mirror_disc = false;
    let mut peak_disc_dx = 0.0f32;
    let mut peak_disc_dy = 0.0f32;
    let mut saw_aligned_first_slash = false;
    for f in 1..=25u64 {
        player.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        // Camera looking along -Z (cam_right = +X, cam_up = +Y -> view plane is XY, depth axis is Z)
        let sub = player.build_frame_submission(
            &store,
            true,
            false,
            Mat4::IDENTITY,
            Vec3::X,
            Vec3::Y,
            Vec3::ZERO,
            Vec3::Z,
            0.0,
            f,
        );
        // 1. Check Mirror-sampled 32-segment Disc moon arcs (`Ptcl[5/6/9]`, >= 384 verts) stay coplanar with camera XY plane!
        for b in &sub.batches {
            if b.uv1_mode == UvAddressMode::Mirror && b.vertex_count >= 32 * 12 {
                let s = b.start_vertex as usize;
                let verts = &sub.vertices[s..s + b.vertex_count as usize];
                let min_z = verts.iter().map(|v| v.pos[2]).fold(f32::MAX, f32::min);
                let max_z = verts.iter().map(|v| v.pos[2]).fold(f32::MIN, f32::max);
                let min_x = verts.iter().map(|v| v.pos[0]).fold(f32::MAX, f32::min);
                let max_x = verts.iter().map(|v| v.pos[0]).fold(f32::MIN, f32::max);
                let min_y = verts.iter().map(|v| v.pos[1]).fold(f32::MAX, f32::min);
                let max_y = verts.iter().map(|v| v.pos[1]).fold(f32::MIN, f32::max);
                assert!(
                    (max_z - min_z) < 0.08,
                    "Gekko moon arc Disc must stay coplanar with camera XY plane (not tilted edge-on!), z_span={:.4}",
                    max_z - min_z
                );
                peak_disc_dx = peak_disc_dx.max(max_x - min_x);
                peak_disc_dy = peak_disc_dy.max(max_y - min_y);
                saw_coplanar_mirror_disc = true;
            }
        }
        // 2. Check Emit[0] first slash mesh (Item[0] StTm=18, inspect frames 20..=24) aligns forward cleanly!
        if (20..=24).contains(&f) {
            let first_slash_vcount = isolated.avfx_triggers[0].doc.models[0].indices.len() as u32;
            if let Some(sb) = sub.batches.iter().find(|b| {
                first_slash_vcount > 0
                    && b.vertex_count >= first_slash_vcount
                    && b.vertex_count % first_slash_vcount == 0
                    && b.uv1_mode != UvAddressMode::Mirror
            }) {
                let s = sb.start_vertex as usize;
                let verts = &sub.vertices[s..s + sb.vertex_count as usize];
                let cx = verts.iter().map(|v| v.pos[0]).sum::<f32>() / verts.len() as f32;
                let cz = verts.iter().map(|v| v.pos[2]).sum::<f32>() / verts.len() as f32;
                assert!(
                    cx.abs() < 1.1 && cz > 0.5,
                    "Gekko first slash must align forward across katana path, got center=({cx:.3}, *, {cz:.3})"
                );
                saw_aligned_first_slash = true;
            }
        }
    }
    assert!(
        saw_coplanar_mirror_disc,
        "Gekko must render coplanar 64-segment Mirror Disc opening moon arcs"
    );
    assert!(
        peak_disc_dx > 2.5 && peak_disc_dy > 2.5,
        "Gekko moon arc Disc must sweep out a full ~2.95m circular halo in XY, got peak dx={peak_disc_dx:.3}, dy={peak_disc_dy:.3}"
    );
    assert!(
        saw_aligned_first_slash,
        "Gekko must render forward-aligned first slash mesh"
    );
}

#[test]
fn iaijutsu_cast_honors_schedule_meikyo_orbits_three_sen_and_t0t_faces_caster() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    preload_sample_skills(&mut store);

    // 1. Iaijutsu Cast (`7867`, `mgc_2kt001c1t.avfx`) must obey `Schd[0]` -> emit `glss001at` frost rings
    //    and NEVER emit the unscheduled `TmLn[1]` `moon_obj02at.atex` giant moon decal!
    let iai_cast = store.get_skill(ACTION_IAIJUTSU_CAST).unwrap();
    let mut player = AvfxPlayer::new();
    player.trigger_skill(&iai_cast, Vec3::ZERO, Vec3::Z);
    let mut saw_frost_ring = false;
    let mut saw_unscheduled_moon = false;
    for f in 1..=25u64 {
        player.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        let sub = player.build_frame_submission(
            &store,
            true,
            true,
            Mat4::IDENTITY,
            Vec3::X,
            Vec3::Y,
            Vec3::ZERO,
            Vec3::Z,
            0.00002,
            f,
        );
        for d in &sub.decals {
            if let Some(ref p) = d.tex1_path {
                if p.ends_with("glss001at.atex") {
                    saw_frost_ring = true;
                    assert!(
                        d.td_path.is_some() && d.td_affect_mask != 0,
                        "7867 Midare frost ring must bind TD distortion"
                    );
                }
                if p.ends_with("moon_obj02at.atex") {
                    saw_unscheduled_moon = true;
                }
            }
        }
    }
    assert!(saw_frost_ring, "7867 Iaijutsu cast must render scheduled TmLn[0] glss001at deferred DecalRing");
    assert!(
        !saw_unscheduled_moon,
        "7867 Iaijutsu cast must NOT render unscheduled TmLn[1] moon_obj02at giant moon decal"
    );

    // 2. Meikyo Shisui (`7499`, `ab_2kt010c0t.avfx`) must spawn 3 child emitters from `EVT=4` Cylinder
    //    (`DivX=3, Rad=1.3m`) and continuously orbit them around the player as parent `Rot.Y` turns!
    let meikyo = store.get_skill(7499).unwrap();
    let mut mp = AvfxPlayer::new();
    mp.trigger_skill(&meikyo, Vec3::ZERO, Vec3::Z);
    let mut early_orbits: Vec<Vec3> = Vec::new();
    for _ in 0..45 {
        mp.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        let cur: Vec<Vec3> = mp
            .effects
            .iter()
            .flat_map(|e| e.emitters.iter())
            .filter(|em| em.orbit_angle.is_some() && em.orbit_local_offset.length() > 0.5)
            .map(|em| em.cached_pos)
            .collect();
        if cur.len() >= 3 {
            early_orbits = cur;
            break;
        }
    }
    assert!(
        early_orbits.len() >= 3,
        "Meikyo Shisui must spawn 3 orbiting Sen child emitters at radius > 0.5m, got {}",
        early_orbits.len()
    );
    for _ in 0..8 {
        mp.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    let later_orbits: Vec<Vec3> = mp
        .effects
        .iter()
        .flat_map(|e| e.emitters.iter())
        .filter(|em| em.orbit_angle.is_some() && em.orbit_local_offset.length() > 0.5)
        .map(|em| em.cached_pos)
        .collect();
    assert!(later_orbits.len() >= 3);
    let moved_dist = (later_orbits[0] - early_orbits[0]).length();
    assert!(
        moved_dist > 0.25,
        "Meikyo 3-Sen child emitters must orbit continuously around player (moved={moved_dist:.3}m)"
    );

    // 3. Target-bound (`t0t`) impact effects must orient their local `+Z` back toward caster (`-attack_fwd`).
    let hakaze = store.get_skill(7477).unwrap();
    let t0t_trig = hakaze
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.actor_type == 2 || t.doc.binders.iter().any(|b| b.source_bind_type == 1))
        .expect("Hakaze t0t");
    let skel = PlayerSkeletonSnapshot::from_root_pose(Vec3::ZERO, Vec3::Z);
    let eff = AvfxPlayer::spawn_effect(
        1,
        7477,
        t0t_trig,
        Vec3::ZERO,
        Vec3::Z,
        skel,
        false,
        2.0,
        None,
        Some(Vec3::new(0.0, 0.0, 2.5)),
        1.0,
        None,
        0.0,
        true,
        false,
    );
    let (_, _, resolved_fwd) = AvfxPlayer::eval_binder_world(&eff, 0, &skel);
    assert!(
        resolved_fwd.dot(Vec3::NEG_Z) > 0.99,
        "t0t target hit effect must orient +Z toward caster (-attack_fwd), got {resolved_fwd:?}"
    );
}

#[test]
fn round3_higanbana_six_slashes_tenka_five_pillars_ikishoten_blade_lightning_and_cast_split() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    preload_sample_skills(&mut store);

    // 1. Common Iaijutsu Cast (`7868` for Higanbana & Tenka Goken) uses `cmsa_castx0t.avfx` (ZERO frost rings!).
    let common_cast = store
        .get_skill(ACTION_IAIJUTSU_CAST_COMMON)
        .expect("7868 common Iaijutsu cast must be preloaded");
    assert!(
        common_cast
            .avfx_triggers
            .iter()
            .any(|t| t.trigger.path.ends_with("cmsa_castx0t.avfx")),
        "7868 must load cmsa_castx0t.avfx"
    );
    let mut p_cast = AvfxPlayer::new();
    p_cast.trigger_skill(&common_cast, Vec3::ZERO, Vec3::Z);
    for f in 1..=20u64 {
        p_cast.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        let sub = p_cast.build_frame_submission(
            &store,
            true,
            true,
            Mat4::IDENTITY,
            Vec3::X,
            Vec3::Y,
            Vec3::ZERO,
            Vec3::Z,
            0.00002,
            f,
        );
        assert!(
            !sub.decals.iter().any(|d| d
                .tex1_path
                .as_deref()
                .map(|p| p.contains("glss001at"))
                .unwrap_or(false)),
            "7868 Tenka/Higanbana cast must NOT emit Midare glss001at frost rings"
        );
    }

    // 2. Higanbana (`7489`, `mgc_2kt003c0t`): Emit[1] spawns 6 rotated Emit[0] slashes via `ItEm BIAZ=130 deg`!
    let higa = store.get_skill(7489).unwrap();
    let mut p_higa = AvfxPlayer::new();
    p_higa.trigger_skill(&higa, Vec3::ZERO, Vec3::Z);
    let mut distinct_quats: Vec<Quat> = Vec::new();
    for _ in 0..20 {
        p_higa.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        for eff in &p_higa.effects {
            for em in &eff.emitters {
                if em.emit_idx == 0 && em.depth == 1 {
                    let q = em.child_injection_quat;
                    if !distinct_quats.iter().any(|&v| v.dot(q).abs() > 0.995) {
                        distinct_quats.push(q);
                    }
                }
            }
        }
    }
    assert_eq!(
        distinct_quats.len(),
        6,
        "Higanbana must spawn 6 distinct BIAZ-rotated slash emitters, got {}",
        distinct_quats.len()
    );

    // 3. Tenka Goken (`7488`, `mgc_2kt010c1w`): Emit[0] spawns 5+5 radial emitters (`BIAY=72 deg`)
    //    which in turn spawn nested distance emitters at 2.6m/5.2m/7.8m/5.0m (total >= 25 emitters)!
    let tenka = store.get_skill(7488).unwrap();
    let mut p_tenka = AvfxPlayer::new();
    p_tenka.trigger_skill(&tenka, Vec3::ZERO, Vec3::Z);
    let mut max_tenka_emitters = 0usize;
    let mut radial_angles = Vec::new();
    for _ in 0..20 {
        p_tenka.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        for eff in &p_tenka.effects {
            if eff.doc.emitters.len() == 7 {
                max_tenka_emitters = max_tenka_emitters.max(eff.emitters.len());
                for em in &eff.emitters {
                    if em.emit_idx == 2 {
                        let pos = em.cached_pos;
                        let r = (pos.x * pos.x + pos.z * pos.z).sqrt();
                        assert!(
                            r > 1.8 && r < 3.2,
                            "Tenka Goken Emit[2] must sit at radial distance ~2.34m, got pos={pos:?} (r={r:.3})"
                        );
                        let ang = pos.z.atan2(pos.x);
                        if !radial_angles.iter().any(|&a: &f32| (a - ang).abs() < 0.2) {
                            radial_angles.push(ang);
                        }
                    }
                }
            }
        }
    }
    assert!(
        max_tenka_emitters >= 25,
        "Tenka Goken mgc_2kt010c1w must expand all 5+5 radial pillar rows (>=25 emitters), got {max_tenka_emitters}"
    );
    assert_eq!(
        radial_angles.len(),
        5,
        "Tenka Goken must place 5 distinct 72-deg radial slash pillar rows around caster, got {radial_angles:?}"
    );

    // 4. Ikishoten (`16482`): `elc_line_01s` (`Ptcl[10/17]`, `RBDT=9` blade-axis billboard) emits vertices!
    let iki = store.get_skill(16482).unwrap();
    let mut p_iki = AvfxPlayer::new();
    p_iki.trigger_skill(&iki, Vec3::ZERO, Vec3::Z);
    let mut saw_blade_lightning = false;
    for f in 1..=70u64 {
        p_iki.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        let sub = p_iki.build_frame_submission(
            &store,
            true,
            true,
            Mat4::IDENTITY,
            Vec3::X,
            Vec3::Y,
            Vec3::ZERO,
            Vec3::Z,
            0.00002,
            f,
        );
        if sub.batches.iter().any(|b| {
            b.tex1_path
                .as_deref()
                .map(|p| p.contains("elc_line_01s"))
                .unwrap_or(false)
                && b.vertex_count > 0
        }) {
            saw_blade_lightning = true;
            break;
        }
    }
    assert!(
        saw_blade_lightning,
        "Ikishoten must render elc_line_01s weapon-wrapped lightning via RBDT=9 blade-axis billboard"
    );

    // 5. Shoha (`16487`): ground fissures emit Deferred Box Decals (NOT flat air quads) & cmws_shoot1c parses LLin=0.02!
    let shoha = store.get_skill(16487).unwrap();
    let mut p_shoha = AvfxPlayer::new();
    p_shoha.trigger_skill(&shoha, Vec3::ZERO, Vec3::Z);
    let mut saw_shoha_decals = 0usize;
    for f in 1..=35u64 {
        p_shoha.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        let sub = p_shoha.build_frame_submission(
            &store,
            true,
            true,
            Mat4::IDENTITY,
            Vec3::X,
            Vec3::Y,
            Vec3::ZERO,
            Vec3::Z,
            0.00002,
            f,
        );
        saw_shoha_decals = saw_shoha_decals.max(sub.decals.len());
    }
    assert!(
        saw_shoha_decals >= 2,
        "Shoha must emit terrain-conformed deferred Box Decals for ground fissures, got {saw_shoha_decals}"
    );
    let shoot = higa
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.ends_with("cmws_shoot1c.avfx"))
        .expect("cmws_shoot1c");
    let smpl = shoot.doc.particles[1].simple.as_ref().expect("Smpl");
    assert!(
        (smpl.line_len_min - 0.02).abs() < 0.005 && (smpl.line_len_max - 0.02).abs() < 0.005,
        "cmws_shoot1c Ptcl[1] must parse authentic LLin/LLax = 0.02m, got ({}, {})",
        smpl.line_len_min,
        smpl.line_len_max
    );
}

#[test]
fn round4_math_invariants_handedness_uv_order_samplers_and_decal_calib() {
    use crate::avfx::parser::{AvfxCurve1D, AvfxCurve2Axis, CurveKey1D};
    use crate::avfx::renderer::build_decal_calib_probes;
    use crate::game_state::{build_view_proj_reverse_z, CameraSnapshot};

    // 1. Unified det == -1.0 reflection across ALL FFXIV->ER basis builders (normal + all billboards).
    let base = basis_from_pos_fwd(Vec3::ZERO, Vec3::Z);
    let base3d = basis_from_pos_dir3d(Vec3::ZERO, Vec3::new(0.2, 0.3, 0.9).normalize());
    let bb_cam = ffxiv_billboard_basis(RotDirBase::BillboardCamera, Vec3::ZERO, Vec3::X, Vec3::Y, None);
    let bb_y = ffxiv_billboard_basis(RotDirBase::BillboardY, Vec3::ZERO, Vec3::X, Vec3::Y, None);
    let bb_ly = ffxiv_billboard_basis(
        RotDirBase::BillboardLocalY,
        Vec3::ZERO,
        Vec3::X,
        Vec3::Y,
        Some(Vec3::new(0.4, 0.9, 0.1).normalize()),
    );
    for (name, m) in [
        ("basis_from_pos_fwd", base),
        ("basis_from_pos_dir3d", base3d),
        ("BillboardCamera", bb_cam),
        ("BillboardY", bb_y),
        ("BillboardLocalY", bb_ly),
    ] {
        let det = m.determinant();
        assert!(
            (det + 1.0).abs() < 1e-4,
            "{name} must preserve FFXIV->ER handedness reflection det == -1.0, got {det}"
        );
    }
    // Camera billboard local +Z must point TOWARD viewer (-cam_fwd = -Z when cam_right=+X, cam_up=+Y).
    assert!(bb_cam.z_axis.z < -0.99, "BillboardCamera +Z must face viewer (-Z), got {:?}", bb_cam.z_axis);

    // 2. Quaternion composition differs strictly from naive Euler addition on multi-axis tilts (Midare case).
    let parent_e = Vec3::new(-6.0f32.to_radians(), -20.0f32.to_radians(), 0.0);
    let child_e = Vec3::new(-15.0f32.to_radians(), 0.0, -45.0f32.to_radians());
    let q_composed = avfx_euler_quat(parent_e, 0) * avfx_euler_quat(child_e, 0);
    let q_naive_sum = avfx_euler_quat(parent_e + child_e, 0);
    let ang_diff_deg = q_composed.angle_between(q_naive_sum).to_degrees();
    assert!(
        ang_diff_deg > 5.0,
        "Multi-axis quaternion composition must differ meaningfully from naive Euler addition (diff={ang_diff_deg:.2} deg)"
    );

    // 3. FFXIV UvSt order: Rotate FIRST, then Scale, then Scroll + 0.5.
    // With raw_uv = [radial = +0.5, angular = +0.25], Rot = +90 deg, Scl = (5.0, 1.0):
    // Rotate -> rx = -0.25 (angular), ry = +0.5 (radial)
    // Scale  -> u = -0.25 * 5.0 + 0.5 = -0.75 (5x tiled angular!), v = +0.5 * 1.0 + 0.5 = 1.0 (unscaled radial!).
    let uv_set = AvfxUvSet {
        uv_channel: 0,
        scale: AvfxCurve2Axis {
            x: AvfxCurve1D {
                keys: vec![CurveKey1D { time: 0.0, key_type: 1, weights: [0; 2], value: 5.0 }],
                ..AvfxCurve1D::default()
            },
            y: AvfxCurve1D {
                keys: vec![CurveKey1D { time: 0.0, key_type: 1, weights: [0; 2], value: 1.0 }],
                ..AvfxCurve1D::default()
            },
            axis_connect: 0,
            ..AvfxCurve2Axis::default()
        },
        scroll: AvfxCurve2Axis::default(),
        rot: AvfxCurve1D {
            keys: vec![CurveKey1D {
                time: 0.0,
                key_type: 1,
                weights: [0; 2],
                value: std::f32::consts::FRAC_PI_2,
            }],
            ..AvfxCurve1D::default()
        },
    };
    let out_uv = transform_uv([0.5, 0.25], Some(&uv_set), 0.0);
    assert!((out_uv[0] - (-0.75)).abs() < 1e-4, "Expected angular U=-0.75, got {}", out_uv[0]);
    assert!((out_uv[1] - 1.0).abs() < 1e-4, "Expected radial V=1.0, got {}", out_uv[1]);

    // 4. All 9 (TBUT, TBVT) border address combinations map to 9 distinct hardware sampler codes (1..=9).
    let mut codes = std::collections::HashSet::new();
    for bu in 0..=2 {
        for bv in 0..=2 {
            let m = UvAddressMode::from_border(bu, bv);
            codes.insert(m.shader_code() as i32);
        }
    }
    assert_eq!(codes.len(), 9, "All 9 (U,V) border modes must map to distinct samplers, got {codes:?}");
    assert_eq!(UvAddressMode::from_border(2, 1), UvAddressMode::MirrorUClampV);
    assert_eq!(UvAddressMode::from_border(1, 2), UvAddressMode::ClampUMirrorV);

    // 5. VFXEditor-aligned TCCT (0=Mul,1=Add,2=Sub,3=Max,4=Min,5=None) & TCAT (0=Mul,1=Max,2=Min,3=None) encoding.
    assert_eq!(encode_tex_channel_mode(TexColorCalc::Multiply, TexAlphaCalc::Multiply), 0);
    assert_eq!(encode_tex_channel_mode(TexColorCalc::None, TexAlphaCalc::Multiply), 20);
    assert_eq!(encode_tex_channel_mode(TexColorCalc::Multiply, TexAlphaCalc::None), 3);
    assert_eq!(encode_tex_channel_mode(TexColorCalc::Add, TexAlphaCalc::Multiply), 4);
    assert_eq!(encode_tex_channel_mode(TexColorCalc::Subtract, TexAlphaCalc::Multiply), 8);
    assert_eq!(encode_tex_channel_mode(TexColorCalc::Max, TexAlphaCalc::Multiply), 12);
    assert_eq!(encode_tex_channel_mode(TexColorCalc::Min, TexAlphaCalc::Multiply), 16);
    assert_eq!(encode_tex_channel_mode(TexColorCalc::Multiply, TexAlphaCalc::Min), 2);
    assert_eq!(encode_tex_channel_mode(TexColorCalc::None, TexAlphaCalc::None), TEX_CHANNEL_NOOP);

    // 6. Reverse-Z Decal GPU depth calibration round-trip: even if real depth is 2.5x our near plane,
    //    dividing realDepth by calibrated depthScale recovers the exact ground world point (< 1e-3m)!
    let cam_pos = Vec3::new(0.0, 2.2, -4.5);
    let cam_fwd = (Vec3::new(0.0, 0.9, 0.0) - cam_pos).normalize();
    let cam_right = Vec3::Y.cross(cam_fwd).normalize();
    let cam_up = cam_fwd.cross(cam_right).normalize();
    let cam = CameraSnapshot {
        right: cam_right,
        up: cam_up,
        forward: cam_fwd,
        pos: cam_pos,
        fov: 0.84,
        aspect: 16.0 / 9.0,
        near: 0.05,
        far: 10000.0,
        camera_mask: 0,
        det: 1.0,
        player_fwd_dot: 4.5,
    };
    let vp = build_view_proj_reverse_z(&cam, false, true);
    let inv_vp = vp.inverse();
    let probes = build_decal_calib_probes([0.0, 0.0, 0.0], vp);
    let valid_probes: Vec<[f32; 4]> = probes.into_iter().filter(|p| p[3] > 0.5).collect();
    assert!(valid_probes.len() >= 3, "At least 3 ground calibration probes must land onscreen");
    let simulated_near_factor = 2.5f32;
    let ground_pt = Vec3::new(0.4, 0.0, 0.7);
    let clip = vp * ground_pt.extend(1.0);
    let uv_x = (clip.x / clip.w) * 0.5 + 0.5;
    let uv_y = 0.5 - (clip.y / clip.w) * 0.5;
    let simulated_gpu_depth = (clip.z / clip.w) * simulated_near_factor;
    let calib_scale = (valid_probes[0][2] * simulated_near_factor) / valid_probes[0][2];
    let ndc = Vec4::new(uv_x * 2.0 - 1.0, 1.0 - uv_y * 2.0, simulated_gpu_depth / calib_scale, 1.0);
    let wh = inv_vp * ndc;
    let recon = wh.truncate() / wh.w;
    assert!(
        (recon - ground_pt).length() < 1e-3,
        "Calibrated Reverse-Z reconstruction must recover ground_pt within 1mm, got {recon:?} vs {ground_pt:?}"
    );
}

#[test]
fn round4_real_cn_ffxiv_enpi_disc_solid_center_and_ikishoten_bdwp_weapon_tip() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    preload_sample_skills(&mut store);

    // 1. Enpi hit (`2kt_ws10t0t` Ptcl[1/5]): Disc `rb=1, wb=1` must now fill down to `r_in = 0.0`
    //    (solid soft radial glow instead of a 1.0m hollow black ring!).
    let enpi = store.get_skill(7486).unwrap();
    let mut p_enpi = AvfxPlayer::new();
    p_enpi.set_live_target(Some(Vec3::new(0.0, 0.0, 5.0)), 1.8);
    p_enpi.trigger_skill(&enpi, Vec3::ZERO, Vec3::Z);
    let mut min_r_to_center = f32::MAX;
    for f in 1..=40u64 {
        p_enpi.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        let sub = p_enpi.build_frame_submission(
            &store,
            true,
            true,
            Mat4::IDENTITY,
            Vec3::X,
            Vec3::Y,
            Vec3::ZERO,
            Vec3::Z,
            0.00002,
            f,
        );
        for b in &sub.batches {
            if b.tex1_path.as_deref().map(|p| p.contains("2kt_")).unwrap_or(false)
                || b.blend_mode == AvfxBlendMode::AlphaBlend
            {
                let slice = &sub.vertices[b.start_vertex as usize..(b.start_vertex + b.vertex_count) as usize];
                for v in slice {
                    let d = (Vec3::from(v.pos) - Vec3::new(0.0, 1.15, 5.0)).length();
                    min_r_to_center = min_r_to_center.min(d);
                }
            }
        }
    }
    assert!(
        min_r_to_center < 0.25,
        "Enpi hit Disc (rb=1, wb=1) must fill smoothly to center (r_in=0) with zero hollow ring, got min_r={min_r_to_center:.3}"
    );

    // 2. Ikishoten (`16482`, `ab_2kt018c0t Ptcl[12]`) parses `BdWp=1` (`bind_weapon=true`)
    //    and sweeps its Polyline ribbon right to the live katana `RightWeaponTip`!
    let iki = store.get_skill(16482).unwrap();
    let iki_avfx = iki
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.contains("ab_2kt018c0t"))
        .expect("ab_2kt018c0t");
    let poly_pt = iki_avfx
        .doc
        .particles
        .iter()
        .find(|p| p.variety == ParticleVariety::Polyline)
        .expect("Ikishoten Polyline");
    assert!(
        poly_pt.polyline.as_ref().unwrap().bind_weapon,
        "Ikishoten ab_2kt018c0t Polyline must parse BdWp == true"
    );

    let guren = store.get_skill(7496).unwrap();
    let guren_poly = guren
        .avfx_triggers
        .iter()
        .flat_map(|t| t.doc.particles.iter())
        .find(|p| p.variety == ParticleVariety::Polyline)
        .expect("Guren Polyline");
    assert!(
        !guren_poly.polyline.as_ref().unwrap().bind_weapon,
        "Guren Polyline must parse BdWp == false"
    );

    let mut p_iki = AvfxPlayer::new();
    p_iki.trigger_skill(&iki, Vec3::ZERO, Vec3::Z);
    let mut saw_tip_ribbon = false;
    for f in 1..=60u64 {
        let mut skel = PlayerSkeletonSnapshot::from_root_pose(Vec3::ZERO, Vec3::Z);
        skel.valid = true;
        let ang = (f as f32) * 0.14;
        let hilt = Vec3::new(0.3, 1.2, 0.3);
        let tip = hilt + Vec3::new(ang.cos() * 1.1, 0.25, ang.sin() * 1.1);
        skel.anchors[BpidAnchorKind::RightWeaponHilt.index()].position = hilt;
        skel.anchors[BpidAnchorKind::RightWeaponTip.index()].position = tip;
        p_iki.set_live_skeleton(skel);
        p_iki.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        let sub = p_iki.build_frame_submission(
            &store,
            true,
            true,
            Mat4::IDENTITY,
            Vec3::X,
            Vec3::Y,
            Vec3::ZERO,
            Vec3::Z,
            0.00002,
            f,
        );
        for b in &sub.batches {
            if b.tex1_path
                .as_deref()
                .map(|p| p.contains("kiseki") || p.contains("trail") || p.contains("line"))
                .unwrap_or(false)
            {
                let slice = &sub.vertices[b.start_vertex as usize..(b.start_vertex + b.vertex_count) as usize];
                if slice.iter().any(|v| (Vec3::from(v.pos) - tip).length() < 0.05) {
                    saw_tip_ribbon = true;
                }
            }
        }
    }
    assert!(
        saw_tip_ribbon,
        "Ikishoten BdWp=1 Polyline ribbon must sweep directly through the live RightWeaponTip position"
    );
}

#[test]
fn round5_bgd_stagger_enpi_long_range_senei_dedup_midare_trgr_and_decal_bounds() {
    use crate::avfx::renderer::{invert_mat4_f64, project_decal_ndc_bounds};
    use crate::game_state::{build_view_proj_reverse_z, CameraSnapshot};

    // 1. f64 Reverse-Z inverse precision at real Elden Ring open-world coords + edge-clipped decal bounds.
    let cam_pos = Vec3::new(-8.5, 92.8, -58.6);
    let cam_fwd = (Vec3::new(-8.5, 91.2, -52.0) - cam_pos).normalize();
    let cam_right = Vec3::Y.cross(cam_fwd).normalize();
    let cam_up = cam_fwd.cross(cam_right).normalize();
    let cam = CameraSnapshot {
        right: cam_right,
        up: cam_up,
        forward: cam_fwd,
        pos: cam_pos,
        fov: 0.84,
        aspect: 16.0 / 9.0,
        near: 0.05,
        far: 25000.0,
        camera_mask: 0,
        det: 1.0,
        player_fwd_dot: 4.5,
    };
    let vp = build_view_proj_reverse_z(&cam, false, false);
    let inv_vp = invert_mat4_f64(vp).expect("f64 inverse");
    let ground_pt = Vec3::new(-7.9, 90.62, -49.5);
    let clip = vp * ground_pt.extend(1.0);
    let ndc = Vec4::new(clip.x / clip.w, clip.y / clip.w, clip.z / clip.w, 1.0);
    let wh = inv_vp * ndc;
    let recon = wh.truncate() / wh.w;
    assert!(
        (recon - ground_pt).length() < 1e-3,
        "f64 Reverse-Z reconstruction must recover open-world ground point within 1mm, got {recon:?}"
    );

    // Edge-clipped Shoha-sized 4x5x10m box in front of player (camera outside box) must NOT fall back to [-1,-1,1,1].
    let box_world = Mat4::from_scale_rotation_translation(
        Vec3::new(4.0, 5.0, 10.0),
        Quat::IDENTITY,
        Vec3::new(-8.5, 90.62, -48.0),
    );
    let bounds = project_decal_ndc_bounds(box_world, box_world.inverse(), vp, Some(cam_pos))
        .expect("visible decal bounds");
    let area = (bounds[2] - bounds[0]) * (bounds[3] - bounds[1]);
    assert!(
        area < 3.6,
        "Edge-clipped decal quad should be strictly tighter than full-screen (4.0), got area={area:.3}, bounds={bounds:?}"
    );

    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    preload_sample_skills(&mut store);

    // 2. Higanbana (`7489`, `mgc_2kt003c0t.avfx`) parses `bGD=1` and releases its 6 child slash
    //    emitters sequentially (1 at frame 0, 2 at frame 1, ..., 6 at frame 5) instead of all at once!
    let higa = store.get_skill(7489).unwrap();
    let higa_c0t = higa
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.contains("mgc_2kt003c0t"))
        .expect("mgc_2kt003c0t");
    assert!(
        higa_c0t.doc.emitters[1].child_emitters[0].generate_delay_by_one,
        "Higanbana mgc_2kt003c0t Emit[1].ItEm[0] must parse bGD == true"
    );
    let mut p_higa = AvfxPlayer::new();
    p_higa.trigger_skill(&higa, Vec3::ZERO, Vec3::Z);
    let mut child_counts_over_time = Vec::new();
    for _ in 0..10 {
        p_higa.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        let children: usize = p_higa
            .effects
            .iter()
            .filter(|e| !e.is_target_effect)
            .flat_map(|e| e.emitters.iter())
            .filter(|em| em.depth >= 1)
            .count();
        child_counts_over_time.push(children);
    }
    assert!(
        child_counts_over_time.iter().any(|&c| c >= 1 && c < 6),
        "Higanbana bGD=1 must stagger child slash emitters progressively (not 0 -> 6 in 1 frame): {child_counts_over_time:?}"
    );
    assert!(
        child_counts_over_time.iter().copied().max().unwrap_or(0) == 6,
        "Higanbana must still reach all 6 sequential slashes: {child_counts_over_time:?}"
    );

    // 3. Enpi (`7486`) long-range (~14.5m, ~29 frames) with `hit_driven_target_vfx = true`:
    //    `update()` must NOT prematurely swallow `pt.fired`, so `detonate_projectile_at` fires `t0t`!
    let enpi = store.get_skill(7486).unwrap();
    let mut p_enpi = AvfxPlayer::new();
    p_enpi.set_hit_driven_target_vfx(true);
    let far_target = Vec3::new(0.0, 0.0, 14.5);
    p_enpi.set_live_target(Some(far_target), 1.8);
    let cid = p_enpi.trigger_skill(&enpi, Vec3::ZERO, Vec3::Z);
    for _ in 0..30 {
        p_enpi.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    assert!(
        p_enpi.target_effect_positions().is_empty(),
        "Enpi must not blindly spawn t0t before collision in hit-driven mode"
    );
    p_enpi.detonate_projectile_at(cid, far_target, 1.8);
    assert!(
        !p_enpi.target_effect_positions().is_empty(),
        "Enpi long-range detonate_projectile_at (after frame 30) MUST still spawn t0t impact VFX!"
    );

    // 4. Senei (`16481`, `ab_2kt017t1t` + `ab_2kt017t0t`): verify 2-segment hit dedup!
    let senei = store.get_skill(16481).unwrap();
    let senei_t0t_count = senei
        .avfx_triggers
        .iter()
        .filter(|t| {
            t.trigger.actor_type == 2
                || t.doc.binders.iter().any(|b| b.source_bind_type == 1)
        })
        .count();
    let mut p_senei = AvfxPlayer::new();
    p_senei.spawn_hit_impact_vfx(&senei, None, Vec3::new(0.0, 0.0, 3.0), 1.8, Vec3::Z, 0, 2);
    let after_seg0 = p_senei.effects.len();
    p_senei.spawn_hit_impact_vfx(&senei, None, Vec3::new(0.0, 0.0, 3.0), 1.8, Vec3::Z, 1, 2);
    let after_seg1 = p_senei.effects.len();
    assert_eq!(after_seg0, senei_t0t_count, "Senei seg 0 spawns its target triggers once");
    assert_eq!(after_seg1, after_seg0, "Senei seg 1 must NOT double-stack a second full impact!");

    // 5. Midare cast AVFX (`7867`, `mgc_2kt001c1t.avfx`) parses `Schd.Trgr[0] -> TmLn[1]`
    //    and `complete_skill_casts(7867)` activates `TmLn[1]` expanding frost/moon decals!
    let cast_vfx = store.get_skill(ACTION_IAIJUTSU_CAST).unwrap();
    let c1t_doc = &cast_vfx.avfx_triggers[0].doc;
    assert!(
        c1t_doc.schedulers[0].triggers.iter().any(|t| t.enabled && t.timeline_idx == 1),
        "mgc_2kt001c1t Schd must parse Trgr[0] -> TmLn[1] completion timeline"
    );
    let mut p_cast = AvfxPlayer::new();
    p_cast.trigger_skill(&cast_vfx, Vec3::ZERO, Vec3::Z);
    for _ in 0..10 {
        p_cast.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    p_cast.complete_skill_casts(ACTION_IAIJUTSU_CAST);
    assert!(
        p_cast.effects.iter().any(|e| !e.extra_triggered_timelines.is_empty()),
        "complete_skill_casts(7867) must activate mgc_2kt001c1t TmLn[1] instead of cancelling"
    );
    p_cast.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    let sub = p_cast.build_frame_submission(
        &store,
        true,
        true,
        vp,
        cam_right,
        cam_up,
        Vec3::ZERO,
        Vec3::Z,
        0.00002,
        1,
    );
    assert!(
        sub.decals.len() >= 2,
        "Midare cast completion must emit ground Decal/DecalRing expanding frost & moon rings, got {}",
        sub.decals.len()
    );
}

#[test]
fn round6_bptp_cast_clip_stop_gekko_disc_and_jinpu_height() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    preload_sample_skills(&mut store);

    // 1. Verify Bind.PrpS.BPTP parsing across real FFXIV assets:
    //    Shoha ab_2kt023c3x (BPTP=0 Origin), Midare mgc_2kt001c2t (BPTP=1 Ground),
    //    Jinpu 2kt_ws02t0t (BPTP=2 ByName target center), Midare mgc_2kt001c0t (BPTP=3 ById).
    let shoha = store.get_skill(16487).unwrap();
    let shoha_c3x = shoha
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.contains("ab_2kt023c3x"))
        .expect("ab_2kt023c3x");
    assert_eq!(shoha_c3x.doc.binders[0].source_bind_point_type, 0);

    let midare = store.get_skill(7487).unwrap();
    let midare_c2t = midare
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.contains("mgc_2kt001c2t"))
        .expect("mgc_2kt001c2t");
    assert_eq!(midare_c2t.doc.binders[0].source_bind_point_type, 1);
    let midare_c0t = midare
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.contains("mgc_2kt001c0t"))
        .expect("mgc_2kt001c0t");
    assert_eq!(midare_c0t.doc.binders[0].source_bind_point_type, 3);

    let jinpu = store.get_skill(7478).unwrap();
    let jinpu_t0t = jinpu
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.contains("2kt_ws02t0t"))
        .expect("2kt_ws02t0t");
    assert_eq!(jinpu_t0t.doc.binders[0].source_bind_point_type, 2);

    // 2. Jinpu (`7478`, `2kt_ws02t0t`, BPT=1 BPTP=2 BPID=0) must spawn radiating slashes
    //    at enemy torso height (~1.15m), NOT buried at ground root 0.08m!
    let mut p_jinpu = AvfxPlayer::new();
    let target_pos = Vec3::new(0.0, 0.0, 3.0);
    p_jinpu.spawn_hit_impact_vfx(&jinpu, None, target_pos, 1.8, Vec3::Z, 0, 1);
    for _ in 0..8 {
        p_jinpu.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    let sub_jinpu = p_jinpu.build_frame_submission(
        &store,
        true,
        true,
        Mat4::IDENTITY,
        Vec3::X,
        Vec3::Y,
        Vec3::ZERO,
        Vec3::Z,
        0.00002,
        1,
    );
    assert!(
        !sub_jinpu.vertices.is_empty(),
        "Jinpu 2kt_ws02t0t should emit active radiating slash vertices at frame 8"
    );
    let avg_y = sub_jinpu.vertices.iter().map(|v| v.pos[1]).sum::<f32>()
        / (sub_jinpu.vertices.len() as f32);
    assert!(
        avg_y > 0.75,
        "Jinpu BPTP=2 target burst must center around chest height (~1.15m), not ground 0.08m; got avg_y={avg_y:.3}m"
    );

    // 3. Higanbana/Tenka common cast (`7868`, `cmsa_castx0t`) has native `Trgr[0] -> TmLn[1]`
    //    (`ULLP@0`, `KILL(5f)@15`, `END@20`): `complete_skill_casts(7868)` must activate `TmLn[1]`,
    //    suppress `TmLn[0]`, and clear completely by +21f (0.7s, NO 2.5s hand-glow linger!).
    let common_cast = store.get_skill(ACTION_IAIJUTSU_CAST_COMMON).unwrap();
    let mut p_common = AvfxPlayer::new();
    p_common.trigger_skill(&common_cast, Vec3::ZERO, Vec3::Z);
    for _ in 0..10 {
        p_common.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    assert!(!p_common.effects.is_empty());
    p_common.complete_skill_casts(ACTION_IAIJUTSU_CAST_COMMON);
    assert!(
        p_common
            .effects
            .iter()
            .all(|e| e.suppress_scheduled_timelines && !e.extra_triggered_timelines.is_empty()),
        "cmsa_castx0t Trgr[0] (ULLP@0, KILL@15f, END@20f) must activate natively and suppress TmLn[0]"
    );
    for _ in 0..21 {
        p_common.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    assert!(
        p_common.effects.is_empty(),
        "Common Iaijutsu cast hand-glow must completely fade out by native END@20f after draw, got {} remaining",
        p_common.effects.len()
    );

    // 4. Midare cast (`7867`, `mgc_2kt001c1t`): `Trgr[0] -> TmLn[1]` has native `ULLP@2`,
    //    `Emit[3]@2..32`, `KILL(30f)@30`, `END@60`. `complete_skill_casts(7867)` suppresses `TmLn[0]`,
    //    unlocks the loop so existing cast emitters conclude naturally without 140ms hard-kill,
    //    spawns `TmLn[1]` `Emit[3]` expanding frost/moon decals, and clears everything by END@60f!
    let midare_cast = store.get_skill(ACTION_IAIJUTSU_CAST).unwrap();
    let mut p_mcast = AvfxPlayer::new();
    p_mcast.trigger_skill(&midare_cast, Vec3::ZERO, Vec3::Z);
    // Complete at frame 25 (after Emit[4] hand glow & Powder sub-particles have spawned)
    for _ in 0..25 {
        p_mcast.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    let pre_emitters: usize = p_mcast.effects.iter().map(|e| e.emitters.len()).sum();
    assert!(pre_emitters >= 4, "TmLn[0] cast emitters including Emit[4] hand glow must be active");
    p_mcast.complete_skill_casts(ACTION_IAIJUTSU_CAST);
    assert!(
        p_mcast.effects.iter().all(|e| {
            if !e.extra_triggered_timelines.is_empty() {
                e.suppress_scheduled_timelines && !e.hold_cast_loop
            } else {
                e.timeline.cancelled_by_roll
            }
        }),
        "Midare cast completion must suppress TmLn[0] and unlock loop via native TmLn[1] ULLP"
    );
    // Advance 6 frames (200ms): TmLn[1] completion emitter (emit_idx == 3) must be alive emitting ground decals!
    for _ in 0..6 {
        p_mcast.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    let live_t1 = p_mcast
        .effects
        .iter()
        .flat_map(|e| e.emitters.iter())
        .filter(|em| em.emit_idx == 3)
        .count();
    assert!(
        live_t1 >= 1,
        "TmLn[1] Emit[3] frost/moon completion emitter must be alive after cast completion"
    );
    // Advance past native KILL(30f)@30f + END@60f: all cast & completion emitters must clear cleanly!
    for _ in 0..56 {
        p_mcast.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    assert!(
        p_mcast.effects.is_empty(),
        "All Midare cast emitters must clear cleanly after native KILL@30f + END@60f, got {} remaining",
        p_mcast.effects.len()
    );

    // 5. Round 7 authoritative 4-asset `PrVT=12` Disc regression (`r_out = R, r_in = max(0, R-W)`
    //    + native local XZ plane so `Rot.X=+90°` billboard Discs stand upright facing the camera!):
    //    (a) `cmws_shoot1c Ptcl[7]` (RB=1, WB=1, RBDT=5, Rot.X=+90°): solid upright camera-facing orb!
    let hakaze = store.get_skill(7477).unwrap();
    let mut p_shoot = AvfxPlayer::new();
    let shoot_trig = hakaze
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.contains("cmws_shoot1c"))
        .expect("cmws_shoot1c");
    let shoot_eff = AvfxPlayer::spawn_effect(
        1,
        7477,
        shoot_trig,
        Vec3::ZERO,
        Vec3::Z,
        PlayerSkeletonSnapshot::from_root_pose(Vec3::ZERO, Vec3::Z),
        false,
        0.0,
        None,
        None,
        1.0,
        None,
        0.0,
        false,
        false,
    );
    p_shoot.effects.push(shoot_eff);
    for _ in 0..8 {
        p_shoot.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    let sub_shoot = p_shoot.build_frame_submission(
        &store,
        true,
        true,
        Mat4::IDENTITY,
        Vec3::X,
        Vec3::Y,
        Vec3::ZERO,
        Vec3::Z,
        0.00002,
        1,
    );
    // Untextured Screen Disc batch (`cmws_shoot1c Ptcl[7]`, RMT=4 Screen, tex1=None)
    let shoot_disc_batch = sub_shoot
        .batches
        .iter()
        .find(|b| b.blend_mode == AvfxBlendMode::Screen && b.tex1_path.is_none())
        .expect("cmws_shoot1c Ptcl[7] untextured Screen Disc batch");
    let sd_verts = &sub_shoot.vertices[shoot_disc_batch.start_vertex as usize
        ..(shoot_disc_batch.start_vertex + shoot_disc_batch.vertex_count) as usize];
    let cx = sd_verts.iter().map(|v| v.pos[0]).sum::<f32>() / (sd_verts.len() as f32);
    let cy = sd_verts.iter().map(|v| v.pos[1]).sum::<f32>() / (sd_verts.len() as f32);
    let min_r_shoot = sd_verts
        .iter()
        .map(|v| ((v.pos[0] - cx).powi(2) + (v.pos[1] - cy).powi(2)).sqrt())
        .fold(f32::MAX, f32::min);
    let y_span_shoot = sd_verts.iter().map(|v| v.pos[1]).fold(f32::MIN, f32::max)
        - sd_verts.iter().map(|v| v.pos[1]).fold(f32::MAX, f32::min);
    let z_span_shoot = sd_verts.iter().map(|v| v.pos[2]).fold(f32::MIN, f32::max)
        - sd_verts.iter().map(|v| v.pos[2]).fold(f32::MAX, f32::min);
    assert!(
        min_r_shoot < 0.01,
        "cmws_shoot1c Ptcl[7] (RB=1, WB=1) must be a solid orb (r_in=0, zero center hole), got min_r={min_r_shoot:.3}"
    );
    assert!(
        y_span_shoot > 0.6 && z_span_shoot < 0.05,
        "cmws_shoot1c Ptcl[7] (RBDT=5, Rot.X=+90°) must stand UPRIGHT in camera XY plane (y_span={y_span_shoot:.3}, z_span={z_span_shoot:.3}), NOT flat on floor!"
    );

    //    (b) `2kt_ws05c0t Ptcl[5/6/9]` (Gekko) + `2kt_ws02t0t Ptcl[8]` (Jinpu) centerline+half-width radii
    let gekko = store.get_skill(7481).unwrap();
    let gekko_c0t = gekko
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.contains("2kt_ws05c0t"))
        .expect("2kt_ws05c0t");
    let disc5 = gekko_c0t.doc.particles[5].disc.as_ref().expect("Ptcl[5] Disc");
    let disc6 = gekko_c0t.doc.particles[6].disc.as_ref().expect("Ptcl[6] Disc");
    let r5_c = disc5.radius_begin.evaluate(0.0, 0.3).abs();
    let w5 = disc5.width_begin.evaluate(0.0, 0.5).abs();
    let r5_in = (r5_c - w5).max(0.0);
    let r5_out = r5_c + w5;
    let r6_c = disc6.radius_begin.evaluate(0.0, 0.3).abs();
    let w6 = disc6.width_begin.evaluate(0.0, 0.5).abs();
    let r6_in = (r6_c - w6).max(0.0);
    let r6_out = r6_c + w6;
    assert!(
        (r5_in - 0.45).abs() < 0.02 && (r5_out - 1.45).abs() < 0.02,
        "Gekko Ptcl[5] Disc (R=0.95, W=0.50) must span r_in=0.45..r_out=1.45, got {r5_in:.2}..{r5_out:.2}"
    );
    assert!(
        (r6_in - 1.24).abs() < 0.02 && (r6_out - 1.44).abs() < 0.02 && (r5_out - r6_out).abs() < 0.02,
        "Gekko Ptcl[6] Disc (R=1.34, W=0.10 -> 1.24..1.44) must align outer rim with Ptcl[5] (1.45) & Ptcl[8] (1.425)"
    );

    //    (c) Jinpu `2kt_ws02t0t` `Ptcl[8]` Disc (`RB=1.0, WB=0.4 -> 0.60..1.40`) & `Modl[4/6]` VDrw UV2
    let disc8 = jinpu_t0t.doc.particles[8].disc.as_ref().expect("Jinpu Ptcl[8] Disc");
    let r8_c = disc8.radius_begin.evaluate(0.0, 0.3).abs();
    let w8 = disc8.width_begin.evaluate(0.0, 0.5).abs();
    let r8_in = (r8_c - w8).max(0.0);
    let r8_out = r8_c + w8;
    assert!(
        (r8_in - 0.60).abs() < 0.02 && (r8_out - 1.40).abs() < 0.02,
        "Jinpu Ptcl[8] Disc must span 0.60..1.40, got {r8_in:.2}..{r8_out:.2}"
    );
    assert!(
        jinpu_t0t.doc.models[4].vertices.iter().any(|v| (v.uv2[0] - v.uv1[0]).abs() > 1e-3 || (v.uv2[1] - v.uv1[1]).abs() > 1e-3)
            || jinpu_t0t.doc.models[4].vertices.iter().any(|v| v.uv2[0].abs() > 1e-3 || v.uv2[1].abs() > 1e-3),
        "Jinpu Modl[4] must decode non-zero VDrw UV2 from bytes 24..28 per VFXEditor AvfxVertexes.cs"
    );
}

#[test]
fn gate_b_yaten_gyoten_crtm0_honors_zero_crc_and_xr_yr_zr_random_rotation() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    preload_sample_skills(&mut store);
    let yaten = store.get_skill(7493).expect("Yaten 7493");
    let yaten_t0t = yaten
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.contains("ab_2kt004t0t"))
        .expect("ab_2kt004t0t");

    // 1. Parser must decode XR/YR/ZR random rotation curves on Ptcl[3] and Ptcl[7].
    assert!(
        !yaten_t0t.doc.particles[3].rot.z_rand.keys.is_empty(),
        "Yaten t0t Ptcl[3] must decode Rot.ZR random curve"
    );
    assert!(
        !yaten_t0t.doc.particles[7].rot.x_rand.keys.is_empty()
            && !yaten_t0t.doc.particles[7].rot.z_rand.keys.is_empty(),
        "Yaten t0t Ptcl[7] must decode Rot.XR and Rot.ZR random curves"
    );

    // 2. CrTm=0 must honor Emitter CrC==0.0 pauses/stops:
    //    - Emit[0] ItPr[5] (Ptcl[3], CrC=[(0,0),(2,1),(5,0)], life=6) must NOT linger at f=25!
    //    - Emit[1] ItPr[1] (Ptcl[7], CrC=[(0,0),(2,0),(3,1),(16,0)]) must spawn distinct random rotations!
    let mut p = AvfxPlayer::new();
    p.set_live_target(Some(Vec3::new(0.0, 0.0, 3.0)), 1.5);
    p.trigger_skill(&yaten, Vec3::ZERO, Vec3::Z);
    let mut pt7_rots: Vec<[f32; 3]> = Vec::new();
    for f in 1..=26 {
        p.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        for eff in &p.effects {
            if !eff.is_target_effect {
                continue;
            }
            for em in &eff.emitters {
                for pt in &em.particles {
                    if pt.ptcl_idx == 7 && !pt7_rots.contains(&pt.rand_rot) {
                        pt7_rots.push(pt.rand_rot);
                    }
                }
            }
        }
        if f == 25 {
            let sub = p.build_frame_submission(
                &store,
                true,
                true,
                Mat4::IDENTITY,
                Vec3::X,
                Vec3::Y,
                Vec3::ZERO,
                Vec3::Z,
                0.00002,
                f as u64,
            );
            assert!(
                !sub.batches.iter().any(|b| {
                    b.tex1_path.as_deref().unwrap_or("").ends_with("hit_line.atex")
                }),
                "Yaten t0t Ptcl[3] (CrC=[(0,0),(2,1),(5,0)], life=6) must expire long before f=25 instead of endlessly respawning!"
            );
        }
    }
    assert!(
        pt7_rots.len() >= 2,
        "Yaten t0t Ptcl[7] must spawn multiple instances with distinct random Rot.XR/ZR, got {}",
        pt7_rots.len()
    );
}

#[test]
fn w04b_gate0_enpi_projectile_launches_centered_without_right_hand_bias_and_snapshots_release_pose() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let enpi = store.load_skill_by_action_id(ACTION_ENPI).unwrap();
    let c1_trig = enpi
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.ends_with("2kt_ws10c1t.avfx"))
        .expect("missing 2kt_ws10c1t.avfx")
        .clone();
    let mut isolated = (*enpi).clone();
    isolated.avfx_triggers = vec![c1_trig];

    // 1. Even when live katana hilt (`RightWeaponHilt`) sits +0.45m to the character's RIGHT,
    //    BPID 16 (`n_root + (0, 1.28, 0.75)`) must launch Enpi centered on the player's axis!
    let mut skel = PlayerSkeletonSnapshot::from_root_pose(Vec3::ZERO, Vec3::Z);
    skel.anchors[BpidAnchorKind::RightWeaponHilt.index()].position = Vec3::new(0.45, 1.05, 0.25);

    let mut player = AvfxPlayer::new();
    player.set_live_skeleton(skel);
    player.trigger_skill(&isolated, Vec3::ZERO, Vec3::Z);
    player.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);

    let p0 = *player
        .detached_projectile_positions()
        .first()
        .expect("Enpi projectile must spawn");
    assert!(
        p0.x.abs() < 0.02,
        "Enpi launch origin must be laterally centered (|x| < 0.02, no rightward hilt bias), got {p0:?}"
    );
    assert!(
        (p0.y - 1.28).abs() < 0.05 && p0.z > 0.5,
        "Enpi launch origin must match FFXIV BPID 16 chest-front (0, 1.28, 0.75), got {p0:?}"
    );

    let sub = player.build_frame_submission(
        &store,
        true,
        true,
        Mat4::IDENTITY,
        Vec3::X,
        Vec3::Y,
        Vec3::ZERO,
        Vec3::Z,
        0.00002,
        1,
    );
    assert!(!sub.vertices.is_empty());
    let avg_x = sub.vertices.iter().map(|v| v.pos[0]).sum::<f32>() / (sub.vertices.len() as f32);
    assert!(
        avg_x.abs() < 0.03,
        "Enpi projectile rendered mesh centroid must stay centered on flight axis, got avg_x={avg_x:.4}"
    );

    // 2. Delayed anim-locked launch (`fire_at_frame = 15`) must snapshot the player's pose
    //    at release frame 15 (not stale frame-0 idle pose), then remain detached after release.
    let mut anim_player = AvfxPlayer::new();
    let idle_skel = PlayerSkeletonSnapshot::from_root_pose(Vec3::ZERO, Vec3::Z);
    anim_player.set_live_skeleton(idle_skel);
    let _cid = anim_player.trigger_skill_for_anim(&isolated, Vec3::ZERO, Vec3::Z);
    anim_player.bind_active_skill_anim(ACTION_ENPI, 29030610);

    // During frames 0..14 wind-up, player steps slightly left (-0.30, 0, 0.40) while still facing +Z.
    let release_pos = Vec3::new(-0.30, 0.0, 0.40);
    let release_skel = PlayerSkeletonSnapshot::from_root_pose(release_pos, Vec3::Z);
    anim_player.set_live_skeleton(release_skel);
    for _ in 0..16 {
        anim_player.update(1.0 / 30.0, release_pos, Vec3::Z);
    }

    let p_rel = *anim_player
        .detached_projectile_positions()
        .first()
        .expect("delayed Enpi projectile must spawn at frame 15");
    assert!(
        (p_rel.x - release_pos.x).abs() < 0.03,
        "delayed Enpi launch must snapshot release-frame X ({}), got {:?}",
        release_pos.x,
        p_rel
    );

    // After release, turning away and rolling must NOT pull the flying projectile off course!
    anim_player.notify_player_roll();
    anim_player.set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(
        Vec3::new(3.0, 0.0, -2.0),
        Vec3::NEG_Z,
    ));
    for _ in 0..4 {
        anim_player.update(1.0 / 30.0, Vec3::new(3.0, 0.0, -2.0), Vec3::NEG_Z);
    }
    let p_after = *anim_player
        .detached_projectile_positions()
        .first()
        .expect("detached projectile must survive post-release roll");
    assert!(
        (p_after.x - p_rel.x).abs() < 0.03 && p_after.z > p_rel.z + 4.0,
        "detached projectile must remain locked to release-frame trajectory (p_rel={p_rel:?}, p_after={p_after:?})"
    );
}

#[test]
fn w07b_lb123_cast_vfx_loops_continuously_across_full_cast_bar_and_fades_on_completion() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).expect("open CN FFXIV SqPack");
    let lb3_cast = store
        .load_cast_vfx_for_action(7869, 7861, "LB3 Cast")
        .expect("load cmkt_castx0t");
    let lb12_cast = store
        .load_cast_vfx_for_action(7872, 200, "Melee LB1/2 Cast")
        .expect("load cmml_castx1f");

    // Verify parser captured authentic FFXIV LpSt/LpEd loop windows!
    assert!(
        lb3_cast.avfx_triggers[0]
            .doc
            .emitters
            .iter()
            .any(|e| e.loop_end > e.loop_start),
        "cmkt_castx0t must parse LpEd > LpSt on looping cast emitters"
    );
    assert!(
        lb12_cast.avfx_triggers[0]
            .doc
            .emitters
            .iter()
            .any(|e| e.loop_end > e.loop_start),
        "cmml_castx1f must parse LpEd > LpSt on looping cast emitters"
    );

    // 1. LB3 cast (`7869`, 4.0s = 120f): must stay alive & emitting geometry across ALL 4.0 seconds!
    let mut p3 = AvfxPlayer::new();
    p3.trigger_cast_skill(&lb3_cast, Vec3::ZERO, Vec3::Z);
    for f in 1..=120 {
        p3.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        if matches!(f, 15 | 45 | 75 | 105 | 120) {
            let st = p3.stats();
            assert!(
                st.active_effects >= 1 && st.active_particles >= 3,
                "LB3 cast VFX must stay active at frame {f}/120 ({:.1}s), got {st:?}",
                f as f32 / 30.0
            );
            let sub = p3.build_frame_submission(
                &store,
                true,
                true,
                Mat4::IDENTITY,
                Vec3::X,
                Vec3::Y,
                Vec3::ZERO,
                Vec3::Z,
                0.00002,
                f as u64,
            );
            assert!(
                !sub.vertices.is_empty() || !sub.decals.is_empty(),
                "LB3 cast VFX must render visible geometry at frame {f}/120"
            );
        }
    }
    // Completing the cast must follow native `cmkt_castx0t` `TmLn[1]` (`ULLP@0`, `KILL(30f)@30`, `END@60`).
    p3.complete_skill_casts(7869);
    for _ in 0..62 {
        p3.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    assert_eq!(
        p3.stats().active_effects,
        0,
        "LB3 cast VFX must wind down cleanly after complete_skill_casts"
    );

    // 2. LB1/LB2 cast (`7872`, 3.0s = 90f): must stay alive & emitting geometry across ALL 3.0 seconds!
    let mut p12 = AvfxPlayer::new();
    p12.trigger_cast_skill(&lb12_cast, Vec3::ZERO, Vec3::Z);
    for f in 1..=90 {
        p12.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        if matches!(f, 15 | 45 | 75 | 90) {
            let st = p12.stats();
            assert!(
                st.active_effects >= 1 && st.active_particles >= 3,
                "LB1/2 cast VFX must stay active at frame {f}/90 ({:.1}s), got {st:?}",
                f as f32 / 30.0
            );
            let sub = p12.build_frame_submission(
                &store,
                true,
                true,
                Mat4::IDENTITY,
                Vec3::X,
                Vec3::Y,
                Vec3::ZERO,
                Vec3::Z,
                0.00002,
                f as u64,
            );
            assert!(
                !sub.vertices.is_empty() || !sub.decals.is_empty(),
                "LB1/2 cast VFX must render visible geometry at frame {f}/90"
            );
        }
    }
    p12.cancel_skill_casts(7872);
    for _ in 0..12 {
        p12.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    assert_eq!(
        p12.stats().active_effects,
        0,
        "LB1/2 cast VFX must wind down cleanly after cancel_skill_casts"
    );
}

#[test]
fn w07c_tendo_goken_blades_spread_radially_via_child_injection_angle() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).expect("open CN FFXIV SqPack");
    store.preload_skills(&[36965], &[]);
    let tg = store.get_skill(36965).expect("load Tendo Goken 36965");

    let mut player = AvfxPlayer::new();
    player.trigger_skill(&tg, Vec3::ZERO, Vec3::Z);
    // Step ~18 frames so `mgc_2kt012c1x` Emit[7] has spawned all 3 concentric 5-blade rings (Emit[8..10])
    for _ in 0..18 {
        player.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    // Inspect the 5 instances of Emit[8] (`Pos.z = 4.0m`, `BIA = -72°`): they MUST sit on 5 distinct
    // radial positions around the circle (pairwise distance > 4.0m), NEVER stacked at a single spot!
    let mut emit8_positions: Vec<Vec3> = Vec::new();
    for eff in &player.effects {
        for em in &eff.emitters {
            if em.emit_idx == 8 && eff.doc.emitters.len() == 11 {
                emit8_positions.push(em.cached_pos);
            }
        }
    }
    assert_eq!(
        emit8_positions.len(),
        5,
        "Tendo Goken mgc_2kt012c1x Emit[8] must spawn 5 radial blades, got {:?}",
        emit8_positions
    );
    for (i, a) in emit8_positions.iter().enumerate() {
        let r = Vec3::new(a.x, 0.0, a.z).length();
        assert!(
            (r - 4.0).abs() < 0.35,
            "Emit[8] blade #{i} must sit on r~=4.0m ring, got r={r:.2} pos={a:?}"
        );
        for (j, b) in emit8_positions.iter().enumerate().skip(i + 1) {
            let d = a.distance(*b);
            assert!(
                d > 4.0,
                "Emit[8] blades #{i} and #{j} must spread 72° apart (not stacked!), dist={d:.2} ({a:?} vs {b:?})"
            );
        }
    }
}

#[test]
fn w08b_gyofu_36963_windmill_flash_stays_centered_on_target_without_ground_corner_rays() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game").join("sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).expect("open CN FFXIV SqPack");
    store.preload_skills(&[36963], &[]);
    let gyofu = store.get_skill(36963).expect("load Gyofu 36963");
    let t0x = &gyofu.avfx_triggers[2].doc;
    assert_eq!(t0x.particles[7].variety, ParticleVariety::Windmill);
    assert_eq!(t0x.particles[7].windmill.map(|w| w.uv_type), Some(0));

    let mut player = AvfxPlayer::new();
    player.set_hit_driven_target_vfx(true);
    let target_pos = Vec3::new(0.0, 0.0, 3.2);
    player.spawn_hit_impact_vfx(&gyofu, None, target_pos, 2.35, Vec3::Z, 0, 2);
    for f in 1..=16 {
        player.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        if f == 10 {
            player.spawn_hit_impact_vfx(&gyofu, None, target_pos, 2.35, Vec3::Z, 1, 2);
        }
    }

    let cam_eye = Vec3::new(0.2, 3.2, -3.6);
    let cam_at = Vec3::new(0.0, 1.4, 3.2);
    let cam_f = (cam_at - cam_eye).normalize();
    let cam_r = Vec3::Y.cross(cam_f).normalize();
    let cam_u = cam_f.cross(cam_r).normalize();
    let vp = Mat4::perspective_lh(50.0f32.to_radians(), 1.0, 0.1, 100.0)
        * Mat4::look_at_lh(cam_eye, cam_at, Vec3::Y);
    let sub = player.build_frame_submission(
        &store, true, true, vp, cam_r, cam_u, Vec3::ZERO, Vec3::Z, 0.00002, 16,
    );

    let flash_batch = sub
        .batches
        .iter()
        .find(|b| b.tex1_path.as_deref() == Some("vfx/ws/2kt_ws_s13/texture/nj_flash0f.atex"))
        .expect("nj_flash0f Windmill batch must be emitted on Hit 2");
    assert_eq!(
        flash_batch.vertex_count, 24,
        "4-quadrant Windmill pinwheel must emit 4 * 6 = 24 vertices"
    );
    let verts = &sub.vertices[flash_batch.start_vertex as usize
        ..(flash_batch.start_vertex + flash_batch.vertex_count) as usize];

    let mut sum = Vec3::ZERO;
    for v in verts {
        sum += Vec3::from(v.pos);
    }
    let centroid = sum / (verts.len() as f32);
    assert!(
        centroid.x.abs() < 0.05 && (centroid.z - 3.2).abs() < 0.05 && centroid.y > 1.2 && centroid.y < 2.8,
        "Windmill flash centroid must sit on target chest (0, ~2.0, 3.2), got {centroid:?}"
    );

    // Every vertex carrying the bright starburst apex UV `(1.0, 1.0)` MUST lie at `centroid`,
    // NEVER at an outer corner in the grass!
    let mut center_apex_count = 0usize;
    for v in verts {
        let p = Vec3::from(v.pos);
        let is_apex_uv = (v.uv1[0] - 1.0).abs() < 1e-3 && (v.uv1[1] - 1.0).abs() < 1e-3;
        if is_apex_uv {
            center_apex_count += 1;
            assert!(
                p.distance(centroid) < 0.02,
                "Starburst apex UV=(1,1) must meet at center {centroid:?}, got corner {p:?}"
            );
        }
    }
    assert!(
        center_apex_count >= 4,
        "All 4 Windmill quadrants must share UV=(1,1) at center, got {center_apex_count}"
    );
}

#[test]
fn cast_sheet_orbs_keep_their_character_bpid_with_a_raised_subweapon() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let origin = Vec3::new(1.0, 0.0, 2.0);
    let mut skel = PlayerSkeletonSnapshot::from_root_pose(origin, Vec3::Z);
    let raised_crystal = Vec3::new(1.25, 1.72, 2.35);
    skel.set_subweapon_point_for_test(5, Mat4::from_translation(raised_crystal));
    assert!(skel.has_subweapon_point(5));
    // Fallback ChestHead default must always stay above chest/head (>= 1.20m), never left calf (0.35m).
    assert!(skel.anchor(BpidAnchorKind::ChestHead).position.y >= 1.20);

    for (action_id, expected_vfx) in [
        (7505u32, "cmbl_castx0c.avfx"),
        (7503u32, "cmrd_castx0h.avfx"),
        (7507u32, "cmwh_castx0c.avfx"),
    ] {
        let loaded = store
            .load_caster_cast_vfx_for_action(action_id + 100_000, action_id, expected_vfx)
            .expect("load caster cast VFX");
        let trig = loaded
            .avfx_triggers
            .iter()
            .find(|t| t.trigger.path.ends_with(expected_vfx))
            .unwrap_or_else(|| panic!("missing {expected_vfx} in action {action_id}"));
        assert_eq!(trig.trigger.bind_point_1, -1);
        let eff = AvfxPlayer::spawn_effect(
            1, action_id, trig, origin, Vec3::Z, skel, false, 25.0, None, None, 1.0, None, 0.0, true, false,
        );
        let (_, orb_pos, _) = AvfxPlayer::eval_binder_world(&eff, 0, &skel);
        let binder = &trig.doc.binders[0];
        if (3..=5).contains(&binder.source_bind_point_id) {
            // When the job carries a live subweapon crystal focus (e.g. Red Mage BPID 5),
            // cast glow anchors directly onto the crystal rather than falling back to ChestHead.
            assert!(
                orb_pos.distance(raised_crystal) < 0.05,
                "{expected_vfx} BPID {} should anchor on live subweapon crystal {raised_crystal:?}, got {orb_pos:?}",
                binder.source_bind_point_id
            );
            // Jobs without a subweapon point (e.g. Samurai) still fall back cleanly to ChestHead.
            let no_sub_skel = PlayerSkeletonSnapshot::from_root_pose(origin, Vec3::Z);
            let (_, fallback_pos, _) = AvfxPlayer::eval_binder_world(&eff, 0, &no_sub_skel);
            let expected = no_sub_skel
                .resolve_bpid_matrix(binder.source_bind_point_id, Vec3::from(binder.source_pos_offset))
                .1;
            assert!(
                (fallback_pos - expected).length() < 0.05,
                "{expected_vfx} without subweapon should fallback to {expected:?}, got {fallback_pos:?}"
            );
        } else {
            let expected = skel
                .resolve_bpid_matrix(binder.source_bind_point_id, Vec3::from(binder.source_pos_offset))
                .1;
            assert!(
                (orb_pos - expected).length() < 0.05 && orb_pos.distance(raised_crystal) > 0.1,
                "{expected_vfx} orb should follow character bind point {expected:?}, got {orb_pos:?}"
            );
        }

    }
}

#[test]
fn contre_sixte_spline_uses_the_live_source_bind_point() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let loaded = store.preload_caster_skills(&[7519, 7517, 7510], &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    let origin = Vec3::Y * 1.5;
    let skel = PlayerSkeletonSnapshot::from_root_pose(origin, Vec3::Z);
    let target = Vec3::Z * 12.0;
    let skill = store.get_skill(7519).unwrap();
    let trigger = skill.avfx_triggers.iter()
        .find(|t| t.trigger.path.ends_with("abi_2rp005c0h.avfx"))
        .unwrap();
    let effect = AvfxPlayer::spawn_effect(
        1, 7519, trigger, origin, Vec3::Z, skel, false, 25.0,
        Some(target + Vec3::Y), Some(target), 1.0, None, 0.0, true, false,
    );
    for (index, binder) in trigger.doc.binders.iter().take(6).enumerate() {
        assert_eq!(binder.variety, BinderVariety::Spline);
        assert_eq!(binder.rot_type, 0);
        let expected = skel.resolve_bpid_matrix(
            binder.source_bind_point_id, Vec3::ZERO,
        ).1;
        let (matrix, start, _) = AvfxPlayer::eval_binder_world(&effect, index as i32, &skel);
        assert!(start.distance(expected) < 1e-4, "B{index}: actual {start:?}, expected {expected:?}");
        assert!(matrix.y_axis.truncate().distance(Vec3::Y) < 1e-4);
    }
}

#[test]
fn w09b_step2_starstorm_meteor_dispersion_and_no_white_smoke_pillar() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let loaded = store.preload_caster_skills(&[204], &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);
    let skill = store.get_skill(204).unwrap();
    let origin = Vec3::new(0.0, 0.0, 0.0);
    let target_ground = Vec3::new(0.0, 0.0, 10.0);
    let skel = PlayerSkeletonSnapshot::from_root_pose(origin, Vec3::Z);

    // 1. Meteorite dispersion (`lbk_caster_lv2_0tm`): child Emit[0] instances MUST scatter non-collinearly!
    let trig0 = skill
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.ends_with("lbk_caster_lv2_0tm.avfx"))
        .unwrap();
    let eff0 = AvfxPlayer::spawn_effect(
        1, 204, trig0, origin, Vec3::Z, skel, true, 25.0,
        Some(target_ground + Vec3::Y), Some(target_ground), 1.0, None, 0.0, true, false,
    );
    let mut player = AvfxPlayer::new();
    player.effects.push(eff0);
    let mut meteor_positions = Vec::new();
    for _ in 0..25 {
        player.update(1.0 / 30.0, origin, Vec3::Z);
        if let Some(eff) = player.effects.first() {
            for em in &eff.emitters {
                if em.emit_idx == 0 && em.age_frames >= 10.0 {
                    let (bmat, _, _) = AvfxPlayer::eval_binder_world(eff, em.binder_idx, &skel);
                    meteor_positions.push(bmat.transform_point3(em.cached_pos));
                }
            }
        }
    }
    assert!(meteor_positions.len() >= 3, "Expected >= 3 meteorites, got {}", meteor_positions.len());
    let mut max_lat_sep = 0.0f32;
    for i in 0..meteor_positions.len() {
        for j in (i + 1)..meteor_positions.len() {
            let d = Vec3::new(
                meteor_positions[i].x - meteor_positions[j].x,
                0.0,
                meteor_positions[i].z - meteor_positions[j].z,
            )
            .length();
            max_lat_sep = max_lat_sep.max(d);
        }
    }
    assert!(
        max_lat_sep > 1.0,
        "LB2 meteorites must disperse laterally (> 1.0m), got collinear spread {max_lat_sep:.3}m"
    );

    // 2. Smoke plumes (`lbk_caster_lv2_2tm` Ptcl[5/7], PrVT=13 LightModel, RMT=0, c2a=0) MUST stay AlphaBlend!
    let trig2 = skill
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.ends_with("lbk_caster_lv2_2tm.avfx"))
        .unwrap();
    let eff2 = AvfxPlayer::spawn_effect(
        2, 204, trig2, origin, Vec3::Z, skel, true, 25.0,
        Some(target_ground + Vec3::Y), Some(target_ground), 1.0, None, 0.0, true, false,
    );
    let mut p2 = AvfxPlayer::new();
    p2.effects.push(eff2);
    let mut saw_smoke_alpha_blend = false;
    for frame in 0..35u64 {
        p2.update(1.0 / 30.0, origin, Vec3::Z);
        let sub = p2.build_frame_submission(
            &store, true, false, Mat4::IDENTITY, Vec3::X, Vec3::Y, origin, Vec3::Z, 0.0, frame,
        );
        for b in &sub.batches {
            if b.tex1_path.as_deref().is_some_and(|p| p.contains("smoke045am") || p.contains("smoke001am")) {
                assert_eq!(
                    b.blend_mode,
                    AvfxBlendMode::AlphaBlend,
                    "Starstorm smoke LightModel ({:?}) must stay AlphaBlend, never Additive white pillar!",
                    b.tex1_path
                );
                saw_smoke_alpha_blend = true;
            }
        }
    }
    assert!(saw_smoke_alpha_blend, "Expected to observe Starstorm smoke LightModel batches");
}

#[test]
fn w09b_step2_resolution_vertical_spaced_circles_and_bc1_sakura_alpha() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let loaded = store.preload_caster_skills(&[25858], &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    let origin = Vec3::new(0.0, 0.0, 0.0);
    let target_ground = Vec3::new(0.0, 0.0, 18.0);
    let skel = PlayerSkeletonSnapshot::from_root_pose(origin, Vec3::Z);
    let skill = store.get_skill(25858).unwrap();
    let trig = skill
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.ends_with("mgc2rp025c0g.avfx"))
        .unwrap();
    let eff = AvfxPlayer::spawn_effect(
        1, 25858, trig, origin, Vec3::Z, skel, false, 25.0,
        Some(target_ground + Vec3::Y), Some(target_ground), 1.0, None, 0.0, true, false,
    );
    let mut player = AvfxPlayer::new();
    player.set_live_skeleton(skel);
    player.effects.push(eff);
    for _ in 0..32 {
        player.update(1.0 / 30.0, origin, Vec3::Z);
    }
    let probe = player.probe_frame_particles(
        &store,
        Mat4::IDENTITY,
        Vec3::X,
        Vec3::Y,
        Vec3::new(0.0, 2.0, -4.0),
        Vec3::Z,
        origin,
        Vec3::Z,
    );
    let mut circle_zs = Vec::new();
    for it in &probe {
        if it.emitter_idx == 7 && it.ptcl_idx == 9 {
            assert!(
                it.bbox_size[1] > 4.0 && it.bbox_size[2] < 0.6,
                "Resolution rose circle P[09] must stand VERTICAL facing beam +Z, got bbox_size={:?}",
                it.bbox_size
            );
            circle_zs.push(it.center[2]);
        }
    }
    assert!(circle_zs.len() >= 4, "Expected >= 4 Resolution rose circles, got {}", circle_zs.len());
    let z_min = circle_zs.iter().copied().fold(f32::INFINITY, f32::min);
    let z_max = circle_zs.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    assert!(
        z_max - z_min > 8.0,
        "Resolution rose circles must span beam tunnel (> 8m), got z=[{z_min:.2}..{z_max:.2}]"
    );

    // BC1 punch-through alpha + alpha-weighted mip verification on real `mgc2rp25_sakura_anim02p.atex`!
    let sakura_tex = store
        .all_textures()
        .find(|(p, _)| p.ends_with("mgc2rp25_sakura_anim02p.atex"))
        .map(|(_, t)| t.clone())
        .expect("sakura_anim02p texture cached");
    let (_, _, ref mip0) = sakura_tex.mips[0];
    let a0_count = mip0.chunks_exact(4).filter(|px| px[3] == 0).count();
    assert_eq!(a0_count, 216_796, "All 216,796 BC1 c0<=c1 punch-through pixels must decode with alpha=0");
    // Alpha-weighted mip 2 must keep opaque petal pixels bright without black background bleed!
    let (_, _, ref mip2) = sakura_tex.mips[2];
    let max_vis_rgb = mip2
        .chunks_exact(4)
        .filter(|px| px[3] > 64)
        .map(|px| px[0].max(px[1]).max(px[2]))
        .max()
        .unwrap_or(0);
    assert!(max_vis_rgb > 180, "Alpha-weighted mip2 petal RGB must stay bright (>180), got {max_vis_rgb}");
}

#[test]
fn w09b_step2_fast_linear_polylines_a8_and_blend_channel_alignment() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let loaded = store.preload_caster_skills(&[7505, 7506, 25855], &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    let origin = Vec3::new(0.0, 0.0, 0.0);
    let target_ground = Vec3::new(0.0, 0.0, 14.0);
    let target_torso = Vec3::new(0.0, 1.1, 14.0);
    let skel = PlayerSkeletonSnapshot::from_root_pose(origin, Vec3::Z);

    // Coarse 1.5-frame step test for 3f/6f Verthunder (`7505`) and 4f Corps-a-corps (`7506`) Polylines!
    for (action_id, suffix) in [(7505u32, "mgc_rp_b04c1h.avfx"), (7506u32, "abi_2rp001c0h.avfx")] {
        let skill = store.get_skill(action_id).unwrap();
        let trig = skill
            .avfx_triggers
            .iter()
            .find(|t| t.trigger.path.ends_with(suffix))
            .unwrap();
        let eff = AvfxPlayer::spawn_effect(
            1, action_id, trig, origin, Vec3::Z, skel, false, 25.0,
            Some(target_torso), Some(target_ground), 1.0, None, 0.0, true, false,
        );
        let mut player = AvfxPlayer::new();
        player.set_live_skeleton(skel);
        player.effects.push(eff);
        // Step 4 coarse ticks (6 frames total = 1.5f/tick) to verify fast Linear Polylines never drop!
        for _ in 0..4 {
            player.update(1.5 / 30.0, origin, Vec3::Z);
        }
        let eff_now = &player.effects[0];
        let mut best_span = 0.0f32;
        let mut best_pts = 0usize;
        for em in &eff_now.emitters {
            for p in &em.particles {
                if eff_now.doc.particles[p.ptcl_idx].variety == ParticleVariety::Polyline
                    && p.trail_samples.len() >= 2
                {
                    let first = p.trail_samples.first().unwrap().pos;
                    let last = p.trail_samples.last().unwrap().pos;
                    best_span = best_span.max(first.distance(last));
                    best_pts = best_pts.max(p.trail_samples.len());
                }
            }
        }
        assert!(
            best_pts >= 5 && best_span > 8.0,
            "Action {action_id} fast Linear Polyline must densely span start->goal (>=5 pts, >8m), got pts={best_pts} span={best_span:.2}m"
        );
        let sub = player.build_frame_submission(
            &store, true, false, Mat4::IDENTITY, Vec3::X, Vec3::Y, origin, Vec3::Z, 0.0, 1,
        );
        assert!(!sub.batches.is_empty(), "Action {action_id} must emit visible draw batches");
        if action_id == 7506 {
            let a8_batch = sub
                .batches
                .iter()
                .find(|b| b.tex1_path.as_deref().is_some_and(|p| p.ends_with("chane14h.atex")))
                .expect("expected chane14h.atex A8 batch on 7506");
            assert!(!a8_batch.color_to_alpha_1, "0x1131 A8 batch must suppress c2a so RGB=white stays clean");
        }
    }

    // Verify 0x1131 A8 `chane14h.atex` decodes RGB=(255,255,255) with authentic alpha ramp.
    let chane = store
        .all_textures()
        .find(|(p, _)| p.ends_with("chane14h.atex"))
        .map(|(_, t)| t.clone())
        .expect("chane14h.atex cached");
    assert_eq!(chane.format_code, 0x1131);
    let (_, _, ref mip0) = chane.mips[0];
    assert!(mip0.chunks_exact(4).all(|px| px[0] == 255 && px[1] == 255 && px[2] == 255));
    assert_eq!(mip0.chunks_exact(4).map(|px| px[3]).min(), Some(0));
    assert_eq!(mip0.chunks_exact(4).map(|px| px[3]).max(), Some(255));

    // Verify VFXEditor DrawMode (`RMT`) alignment (including Reverse=5 -> Subtract).
    assert_eq!(AvfxBlendMode::from_rmt(0), AvfxBlendMode::AlphaBlend);
    assert_eq!(AvfxBlendMode::from_rmt(1), AvfxBlendMode::Multiply);
    assert_eq!(AvfxBlendMode::from_rmt(2), AvfxBlendMode::Additive);
    assert_eq!(AvfxBlendMode::from_rmt(3), AvfxBlendMode::Subtract);
    assert_eq!(AvfxBlendMode::from_rmt(4), AvfxBlendMode::Screen);
    assert_eq!(AvfxBlendMode::from_rmt(5), AvfxBlendMode::Subtract);
}

#[test]
fn w09b_step3_item1_veraero_verthunder_and_starstorm_blend_priority() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let loaded = store.preload_caster_skills(&[7507, 7505, 25855, 204], &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    let origin = Vec3::ZERO;
    let target_ground = Vec3::new(0.0, 0.0, 8.0);
    let target_torso = Vec3::new(0.0, 1.1, 8.0);
    let skel = PlayerSkeletonSnapshot::from_root_pose(origin, Vec3::Z);

    // 1. 7507 Veraero (`mgc_rp_w05c0h`): P[3] (LightModel, TC1.TCCT=0 Multiply, smk_u15ah)
    //    must keep authentic AlphaBlend with tc1_color_none=false (TCCT=0 is Multiply, NOT None!),
    //    P[1] (BC1 opaque black-backed aura_u02ah) must enable c2a_1 luma mask, and DwPr=0 backing
    //    disc (ring001bt) must sort strictly BEFORE DwPr=1 AlphaBlend layers!
    let veraero = store.get_skill(7507).unwrap();
    let w05 = veraero
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.ends_with("mgc_rp_w05c0h.avfx"))
        .unwrap();
    assert_eq!(w05.doc.particles[3].tc1.color_calc, TexColorCalc::Multiply);
    assert_eq!(w05.doc.particles[7].draw_priority, 0);
    assert_eq!(w05.doc.particles[8].draw_priority, 1);
    let mut p_aero = AvfxPlayer::new();
    p_aero.set_live_skeleton(skel);
    p_aero.effects.push(AvfxPlayer::spawn_effect(
        1, 7507, w05, origin, Vec3::Z, skel, false, 25.0,
        Some(target_torso), Some(target_ground), 1.0, None, 0.0, true, false,
    ));
    for _ in 0..12 {
        p_aero.update(1.0 / 30.0, origin, Vec3::Z);
    }
    let sub = p_aero.build_frame_submission(
        &store, true, false, Mat4::IDENTITY, Vec3::X, Vec3::Y, origin, Vec3::Z, 0.0, 1,
    );
    let p3_blend = sub.batches.iter().find(|b| {
        b.tex1_path.as_deref().is_some_and(|p| p.ends_with("smk_u15ah.atex"))
            && b.blend_mode == AvfxBlendMode::AlphaBlend
            && !b.tc1_color_none
    });
    assert!(
        p3_blend.is_some(),
        "7507 mgc_rp_w05c0h P[3] (LightModel TC1.TCCT=Multiply) must stay AlphaBlend with tc1_color_none=false"
    );
    assert!(
        sub.batches.iter().all(|b| !b.tc1_color_none && !b.tc1_alpha_none),
        "7507 has no TC1.TCCT=None/TCAT=None layers; TCCT=0/TCAT=0 must never skip texture sampling"
    );
    let ring_idx = sub.batches.iter().position(|b| {
        b.blend_mode == AvfxBlendMode::AlphaBlend
            && b.tex1_path.as_deref().is_some_and(|p| p.ends_with("ring001bt.atex"))
    });
    let wind_idx = sub.batches.iter().position(|b| {
        b.blend_mode == AvfxBlendMode::AlphaBlend
            && b.tex1_path.as_deref().is_some_and(|p| p.ends_with("uv_wind_01.atex"))
    });
    if let (Some(ri), Some(wi)) = (ring_idx, wind_idx) {
        assert!(
            ri < wi,
            "DwPr=0 dark backing (ring001bt @ {ri}) must draw BEFORE DwPr=1 wind (uv_wind_01 @ {wi})"
        );
    }

    // 2. 204 Starstorm (`lbk_caster_lv2_2tm`): P[5/7] (LightModel, bC2A=0, TCCT=Add) must STAY AlphaBlend!
    let star = store.get_skill(204).unwrap();
    let lv2_2tm = star
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.ends_with("lbk_caster_lv2_2tm.avfx"))
        .unwrap();
    assert_eq!(lv2_2tm.doc.particles[5].tc1.color_calc, TexColorCalc::Add);
    assert_eq!(lv2_2tm.doc.particles[7].tc1.color_calc, TexColorCalc::Add);
    let mut p_star = AvfxPlayer::new();
    p_star.set_live_skeleton(skel);
    p_star.effects.push(AvfxPlayer::spawn_effect(
        2, 204, lv2_2tm, origin, Vec3::Z, skel, false, 25.0,
        Some(target_torso), Some(target_ground), 1.0, None, 0.0, true, false,
    ));
    for _ in 0..20 {
        p_star.update(1.0 / 30.0, origin, Vec3::Z);
    }
    let sub_star = p_star.build_frame_submission(
        &store, true, false, Mat4::IDENTITY, Vec3::X, Vec3::Y, origin, Vec3::Z, 0.0, 2,
    );
    assert!(
        sub_star.batches.iter().all(|b| {
            let is_smoke = b.tex1_path.as_deref().is_some_and(|p| {
                p.ends_with("smoke001am.atex") || p.ends_with("smoke045am.atex")
            });
            !is_smoke || b.blend_mode == AvfxBlendMode::AlphaBlend
        }),
        "204 Starstorm smoke LightModels (bC2A=0, TCCT=1) must stay AlphaBlend (no 5m white column)"
    );

    // 3. 7505 Verthunder (`mgc_rp_b04c1h`): RMT=1 Multiply layers with bC2A=1 stay Multiply + c2a_1=true.
    let vt = store.get_skill(7505).unwrap();
    let b04 = vt
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.ends_with("mgc_rp_b04c1h.avfx"))
        .unwrap();
    let mut p_vt = AvfxPlayer::new();
    p_vt.set_live_skeleton(skel);
    p_vt.effects.push(AvfxPlayer::spawn_effect(
        3, 7505, b04, origin, Vec3::Z, skel, false, 25.0,
        Some(target_torso), Some(target_ground), 1.0, None, 0.0, true, false,
    ));
    for _ in 0..8 {
        p_vt.update(1.0 / 30.0, origin, Vec3::Z);
    }
    let sub_vt = p_vt.build_frame_submission(
        &store, true, false, Mat4::IDENTITY, Vec3::X, Vec3::Y, origin, Vec3::Z, 0.0, 3,
    );
    assert!(
        sub_vt.batches.iter().any(|b| b.blend_mode == AvfxBlendMode::Multiply && b.color_to_alpha_1),
        "7505 RMT=1 Multiply c2a layers must emit Multiply+c2a_1 batches"
    );
}

#[test]
fn verfire_spline_reaches_its_target_at_5m8_and_14m() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let loaded = store.preload_caster_skills(&[7510], &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    let origin = Vec3::ZERO;
    let ground_skel = PlayerSkeletonSnapshot::from_root_pose(origin, Vec3::Z);

    for dist in [5.8f32, 14.0f32] {
        let target_ground = Vec3::new(0.0, 0.0, dist);
        let target_torso = Vec3::new(0.0, 1.1, dist);

        let vf = store.get_skill(7510).unwrap();
        let vf_trig = vf
            .avfx_triggers
            .iter()
            .find(|t| t.doc.binders.iter().any(|b| b.variety == BinderVariety::Spline))
            .expect("7510 Verfire spline trigger");
        let mut pv = AvfxPlayer::new();
        pv.set_live_skeleton(ground_skel);
        pv.effects.push(AvfxPlayer::spawn_effect(
            30, 7510, vf_trig, origin, Vec3::Z, ground_skel, false, 25.0,
            Some(target_torso), Some(target_ground), 1.0, None, 0.0, true, false,
        ));
        for _ in 0..18 {
            pv.update(1.0 / 30.0, origin, Vec3::Z);
        }
        let (_, wp_v, _) = AvfxPlayer::eval_binder_world(&pv.effects[0], 0, &ground_skel);
        assert!(
            wp_v.z > dist * 0.65,
            "7510 Verfire @ {dist}m must travel cleanly toward target, got {wp_v:?}"
        );
    }
}

#[test]
fn w09b_step3_item3_manafication_spiral_orbit_and_prefulgence_swords() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    let loaded = store.preload_caster_skills(&[7521, 37007], &[], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    let origin = Vec3::ZERO;
    let skel = PlayerSkeletonSnapshot::from_root_pose(origin, Vec3::Z);

    // 1. 7521 Manafication (`abi_2rp007c0h`): child orbs (Emit[2] under Emit[4] Sphere, PICd=1 ICbP=1 ICbR=0)
    //    must orbit smoothly in azimuth around the caster (NOT sit frozen at one static point!).
    let mana = store.get_skill(7521).unwrap();
    let m_trig = mana
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.ends_with("abi_2rp007c0h.avfx"))
        .unwrap();
    let mut pm = AvfxPlayer::new();
    pm.set_live_skeleton(skel);
    pm.effects.push(AvfxPlayer::spawn_effect(
        40, 7521, m_trig, origin, Vec3::Z, skel, false, 25.0,
        None, None, 1.0, None, 0.0, true, false,
    ));
    let mut tracked_uid: Option<u32> = None;
    let mut positions: Vec<Vec3> = Vec::new();
    for f in 1..=35 {
        pm.update(1.0 / 30.0, origin, Vec3::Z);
        if f >= 4 {
            if let Some(em) = pm.effects[0].emitters.iter().find(|e| {
                e.emit_idx == 2 && tracked_uid.map_or(true, |u| e.uid == u)
            }) {
                tracked_uid = Some(em.uid);
                positions.push(em.cached_pos);
            }
        }
    }
    assert!(positions.len() >= 20, "Expected 7521 child orb Emit[2] to stay alive >=20f");
    let max_rad = positions
        .iter()
        .map(|p| (p.x * p.x + p.z * p.z).sqrt())
        .fold(0.0f32, f32::max);
    let mut total_ang = 0.0f32;
    for w in positions.windows(2) {
        let a0 = w[0].z.atan2(w[0].x);
        let a1 = w[1].z.atan2(w[1].x);
        let mut da = a1 - a0;
        while da > std::f32::consts::PI { da -= std::f32::consts::TAU; }
        while da < -std::f32::consts::PI { da += std::f32::consts::TAU; }
        total_ang += da.abs();
    }
    assert!(
        max_rad > 0.35 && total_ang > 2.5,
        "7521 Manafication child orb must revolve around caster (rad={max_rad:.2}m, sweep={total_ang:.2} rad)"
    );

    // 2. 37007 Prefulgence (`abi_2rp017c1p` caster ascending swords + `abi_2rp017t0p` target falling swords)
    let pref = store.get_skill(37007).unwrap();
    let c1p = pref
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.ends_with("abi_2rp017c1p.avfx"))
        .unwrap();
    let mut pc1 = AvfxPlayer::new();
    pc1.set_live_skeleton(skel);
    pc1.effects.push(AvfxPlayer::spawn_effect(
        41, 37007, c1p, origin, Vec3::Z, skel, false, 25.0,
        None, None, 1.0, None, 0.0, true, false,
    ));
    let mut saw_ascending_sword = false;
    for _ in 0..32 {
        pc1.update(1.0 / 30.0, origin, Vec3::Z);
        for em in &pc1.effects[0].emitters {
            if em.emit_idx == 6 {
                if let Some(dir) = em.move_dir {
                    if dir.y > 0.5 && em.cached_pos.y > 3.0 {
                        saw_ascending_sword = true;
                    }
                }
            }
        }
    }
    assert!(
        saw_ascending_sword,
        "37007 c1p Emit[6] ascending holy swords must point upward (move_dir.y > 0.5, y > 3m)"
    );

    // Target impact (`t0p`): sky portals must wait for CrC before raining swords onto target_ground!
    let target_ground = Vec3::new(0.0, 0.0, 14.0);
    let mut pt = AvfxPlayer::new();
    pt.set_live_skeleton(skel);
    pt.spawn_hit_impact_vfx(&pref, None, target_ground, 1.8, Vec3::Z, 0, 1);
    assert!(pt.effects.len() >= 2, "37007 hit impact must spawn t0p + t1p");
    // At f=3 (CrC(3)=0.25 -> 0), no E[4] falling sword should have spawned prematurely!
    for _ in 0..3 {
        pt.update(1.0 / 30.0, origin, Vec3::Z);
    }
    let t0p_eff = pt
        .effects
        .iter()
        .find(|e| e.doc.particles.len() == 14)
        .expect("t0p effect (14 particles)");
    let early_e4 = t0p_eff.emitters.iter().filter(|e| e.emit_idx == 4).count();
    assert_eq!(early_e4, 0, "37007 t0p E[4] must wait for E[0..2].CrC > 0 before raining swords");
    // By f=22, falling swords E[5] must descend (move_dir.y < -0.4) directly above target_ground!
    let mut saw_falling_sword_on_target = false;
    for _ in 0..20 {
        pt.update(1.0 / 30.0, origin, Vec3::Z);
        if let Some(t0p_now) = pt.effects.iter().find(|e| e.doc.particles.len() == 14) {
            let (bmat, _, _) = AvfxPlayer::eval_binder_world(t0p_now, 0, &skel);
            for em in &t0p_now.emitters {
                if em.emit_idx == 5 {
                    let wpos = bmat.transform_point3(em.cached_pos);
                    if let Some(dir) = em.move_dir {
                        if dir.y < -0.4 && (wpos.z - target_ground.z).abs() < 8.0 {
                            saw_falling_sword_on_target = true;
                        }
                    }
                }
            }
        }
    }
    assert!(
        saw_falling_sword_on_target,
        "37007 t0p E[5] falling swords must descend over target_ground after CrC opens"
    );
}

#[test]
fn w09b_step3_item4_lb_cast_loop_ground_anchor_continuity_and_unloop() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return;
    }
    let mut store = AvfxAssetStore::open(root).unwrap();
    const TEST_LB3_CAST_ID: u32 = 99_7862;
    let loaded = store.preload_caster_skills(&[203, 204, 7862], &[(TEST_LB3_CAST_ID, 7862, "LB3 Cast")], None);
    assert!(loaded.failed_skills.is_empty(), "{:?}", loaded.failed_skills);

    let origin = Vec3::new(3.0, 0.0, -2.0);
    let skel = PlayerSkeletonSnapshot::from_root_pose(origin, Vec3::Z);

    // Verify cmcs_castx1m parses particle LpSt/LpEd loop windows!
    let lb3_cast = store.get_skill(TEST_LB3_CAST_ID).unwrap();
    let cast_trig = lb3_cast
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.ends_with("cmcs_castx1m.avfx"))
        .expect("cmcs_castx1m on LB3 cast");
    assert_eq!(cast_trig.doc.particles[0].loop_start, 10);
    assert_eq!(cast_trig.doc.particles[0].loop_end, 20);
    assert_eq!(cast_trig.doc.particles[2].loop_start, 10);
    assert_eq!(cast_trig.doc.particles[2].loop_end, 30);

    // 1. Ground anchor BPID 0 invariant even if weapon_bind_point == 0x201!
    let mut eff_bpid_test = AvfxPlayer::spawn_effect(
        50, 7862, cast_trig, origin, Vec3::Z, skel, false, 25.0,
        None, None, 1.0, None, 0.0, true, true,
    );
    eff_bpid_test.weapon_bind_point = 0x201;
    let (_, wp, _) = AvfxPlayer::eval_binder_world(&eff_bpid_test, 0, &skel);
    assert!(
        (wp.y - origin.y).abs() < 0.25,
        "cmcs_castx1m (BPTP=0, BPID=0) must stay anchored on ground even if weapon_bind_point=0x201, got y={:.3}",
        wp.y
    );

    // 2. Continuous 4.5s (135 frames) LB3 cast loop: zero fade-out at 1.33s (f=40..135) and bounded particle count!
    let mut p = AvfxPlayer::new();
    p.set_live_skeleton(skel);
    p.effects.push(AvfxPlayer::spawn_effect(
        51, 7862, cast_trig, origin, Vec3::Z, skel, false, 25.0,
        None, None, 1.0, None, 0.0, true, true,
    ));
    for f in 1..=135 {
        p.update(1.0 / 30.0, origin, Vec3::Z);
        if matches!(f, 15 | 40 | 60 | 90 | 120 | 135) {
            let st = p.stats();
            assert!(
                st.active_effects == 1 && st.active_particles >= 6 && st.active_particles <= 160,
                "cmcs_castx1m must stay smoothly looping at f={f}/135 without dying or exploding: {st:?}"
            );
            let sub = p.build_frame_submission(
                &store, true, false, Mat4::IDENTITY, Vec3::X, Vec3::Y, origin, Vec3::Z, 0.0, f as u64,
            );
            assert!(
                !sub.vertices.is_empty() && !sub.decals.is_empty(),
                "cmcs_castx1m must render both 3D swirl & ground decal at f={f}/135"
            );
        }
    }

    // 3. Cast completion (`complete_skill_casts`): native `cmcs_castx1m` `TmLn[1]` (`ULLP@0`, `KILL@70f`)
    //    gracefully unloops (still visible at f+4) and clears cleanly by f+72!
    p.complete_skill_casts(7862);
    for _ in 0..4 {
        p.update(1.0 / 30.0, origin, Vec3::Z);
    }
    assert_eq!(
        p.stats().active_effects,
        1,
        "cmcs_castx1m should gracefully unloop after complete_skill_casts (still fading at f+4)"
    );
    for _ in 0..68 {
        p.update(1.0 / 30.0, origin, Vec3::Z);
    }
    assert_eq!(
        p.stats().active_effects,
        0,
        "cmcs_castx1m must fully clear after native ULLP + KILL@70f"
    );

    // 4. Cast cancel (`cancel_skill_casts`): quick 140ms roll-cancel fade-out!
    let mut p_cancel = AvfxPlayer::new();
    p_cancel.set_live_skeleton(skel);
    p_cancel.effects.push(AvfxPlayer::spawn_effect(
        52, 203, cast_trig, origin, Vec3::Z, skel, false, 25.0,
        None, None, 1.0, None, 0.0, true, true,
    ));
    for _ in 0..25 {
        p_cancel.update(1.0 / 30.0, origin, Vec3::Z);
    }
    p_cancel.cancel_skill_casts(203);
    for _ in 0..6 {
        p_cancel.update(1.0 / 30.0, origin, Vec3::Z);
    }
    assert_eq!(
        p_cancel.stats().active_effects,
        0,
        "cancel_skill_casts must clear cmcs_castx1m within ~200ms"
    );
}
