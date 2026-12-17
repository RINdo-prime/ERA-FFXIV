use std::path::Path;

use er_ffxiv_core::audio::mixer::SkillAudioScheduler;
use er_ffxiv_core::avfx::sim::AvfxPlayer;
use er_ffxiv_core::combat::geometry::CombatHitEngine;
use er_ffxiv_core::combat::world_scan::ScannedTarget;
use er_ffxiv_core::input_mode::ControlMode;
use glam::{Mat4, Vec3};

use super::*;

const FUKO: u32 = 25780;

#[derive(Debug, Default)]
struct FrameOutput {
    peak_vertices: usize,
    peak_alpha: f32,
    peak_rgb: f32,
    max_extent_m: Vec3,
    peak_decals: usize,
}

impl FrameOutput {
    fn sample(&mut self, player: &mut AvfxPlayer, store: &AvfxAssetStore, frame: u64) {
        let eye = Vec3::new(0.0, 3.2, -4.5);
        let aim = Vec3::new(0.0, 1.2, 2.0);
        let camera_fwd = (aim - eye).normalize();
        let camera_up = camera_fwd.cross(Vec3::X);
        let vp = Mat4::perspective_lh(50.0f32.to_radians(), 1.0, 0.1, 100.0)
            * Mat4::look_at_lh(eye, aim, Vec3::Y);
        let submission = player.build_frame_submission(
            store,
            true,
            true,
            vp,
            Vec3::X,
            camera_up,
            Vec3::ZERO,
            Vec3::Z,
            0.00002,
            frame,
        );
        self.peak_vertices = self.peak_vertices.max(submission.vertices.len());
        self.peak_decals = self.peak_decals.max(submission.decals.len());
        let mut min = Vec3::splat(f32::INFINITY);
        let mut max = Vec3::splat(f32::NEG_INFINITY);
        for vertex in submission.vertices.iter().filter(|v| v.color[3] > 0.0) {
            let pos = Vec3::from(vertex.pos);
            min = min.min(pos);
            max = max.max(pos);
            self.peak_alpha = self.peak_alpha.max(vertex.color[3]);
            self.peak_rgb = self
                .peak_rgb
                .max(Vec3::from_slice(&vertex.color).max_element());
        }
        self.max_extent_m = self.max_extent_m.max(max - min);
    }
}

#[test]
fn fuko_keeps_native_cast_frames_without_fallback_impact_geometry() {
    let root = Path::new(ffxiv_assets::DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        assert_ne!(
            std::env::var("ERA_REQUIRE_LOCAL_ASSETS").as_deref(),
            Ok("1"),
            "missing CN SqPack at {}",
            root.display()
        );
        return;
    }
    let mut store = AvfxAssetStore::open(root).expect("open CN FFXIV SqPack");
    store.preload_skills(&[FUKO, 7477, 7483, 36963], &[]);
    let fuko = store.get_skill(FUKO).expect("load Fuko");
    let mut paths: Vec<_> = fuko
        .avfx_triggers
        .iter()
        .map(|t| t.trigger.path.rsplit('/').next().unwrap())
        .collect();
    paths.sort_unstable();
    assert_eq!(paths, ["2kt_ws12c0x.avfx", "cmws_shoot1c.avfx"]);
    let hakaze = store.get_skill(7477).expect("load Hakaze");
    let hakaze_impact = hakaze
        .avfx_triggers
        .iter()
        .find(|t| t.trigger.path.ends_with("/2kt_ws01t0t.avfx"))
        .expect("load native Hakaze target asset");
    eprintln!(
        "Fuko cast paths={paths:?}; Hakaze target path={} emitters={} particles={} models={}",
        hakaze_impact.trigger.path,
        hakaze_impact.doc.emitters.len(),
        hakaze_impact.doc.particles.len(),
        hakaze_impact.doc.models.len()
    );

    // Run the controls first so they are measured even when this test is red on the old code.
    for (id, anim_id, target_count, expected_hits) in [
        (7477, 701001, 1, 2),
        (7483, 701007, 1, 1),
        (36963, 701030, 1, 2),
        (FUKO, 701026, 2, 2),
    ] {
        let skill = store
            .get_skill(id)
            .expect("load tested action from CN SqPack");
        let mut plugin = SamuraiPlugin::new();
        let mut caster = AvfxPlayer::new();
        caster.set_hit_driven_target_vfx(true);
        let cast_id = caster.trigger_skill_for_anim(&skill, Vec3::ZERO, Vec3::Z);
        assert_eq!(caster.bind_active_skill_anim(id, anim_id), 1);

        let mut impact_player = AvfxPlayer::new();
        let mut engine = CombatHitEngine::new();
        engine.register_cast(
            cast_id,
            lookup_hit_profile(id).unwrap(),
            false,
            false,
            1.0,
            160.0,
            Vec3::ZERO,
            Vec3::Z,
            None,
        );
        let mut services = JobServices {
            game: &Default::default(),
            target: &Default::default(),
            quick_items: &Default::default(),
            player_forward: Vec3::Z,
            player_moving: false,
            control_mode: ControlMode::Mmo,
            auto_face_target_enabled: false,
            enable_avfx: true,
            avfx_store: Some(&store),
            avfx_player: &mut impact_player,
            audio_store: None,
            audio_engine: None,
            audio_scheduler: &mut SkillAudioScheduler::new(),
            combat_engine: &mut engine,
            limit_break: &mut Default::default(),
            recent_dealt_non_dot_damage: 0,
            build: &Default::default(),
            baseline_ar: 160.0,
            fallback_cast_id: &mut 0,
            flash_requested: &mut false,
        };
        // The second enemy stands behind the caster to exercise Fuko's circle geometry.
        let targets =
            [Vec3::new(0.0, 0.0, 2.0), Vec3::new(0.0, 0.0, -2.0)].map(|pos| ScannedTarget {
                handle: TargetHandleKey {
                    selector_raw: pos.z.to_bits(),
                    block_id_raw: 1,
                },
                pos,
                radius: 0.45,
                height: 1.8,
                hp: 1000,
                is_locked: false,
            });
        let mut spawned_per_hit = Vec::new();
        let mut damage = Vec::new();
        let mut cast_effects = 0;
        let mut cast_output = FrameOutput::default();
        let mut impact_output = FrameOutput::default();
        let dt = 1.0 / 60.0;
        for frame in 0..120 {
            caster.sync_external_anim(anim_id, frame as f32 * dt);
            caster.update(dt, Vec3::ZERO, Vec3::Z);
            cast_effects = cast_effects.max(caster.stats().active_effects);
            if id == FUKO {
                cast_output.sample(&mut caster, &store, frame);
            }

            let output = services.combat_engine.evaluate(
                dt,
                Vec3::ZERO,
                Vec3::Z,
                &targets[..target_count],
                |key| caster.find_cast_timeline(key),
            );
            damage.extend(
                output
                    .damage_requests
                    .iter()
                    .map(|d| (frame, d.damage_level, d.phys_damage, d.post_defense_weight)),
            );
            for hit in output.hit_impacts {
                let player = &services.avfx_player;
                let before = player.target_effect_positions().len();
                plugin.apply_combat_outputs(
                    &CombatStepOutput {
                        hit_impacts: vec![hit],
                        ..Default::default()
                    },
                    &mut services,
                );
                let positions = services.avfx_player.target_effect_positions();
                assert!(positions[before..]
                    .iter()
                    .all(|&pos| pos == hit.hit_ground_pos));
                spawned_per_hit.push(positions.len() - before);
            }
            services.avfx_player.update(dt, Vec3::ZERO, Vec3::Z);
            impact_output.sample(services.avfx_player, &store, frame);
        }

        eprintln!("action={id} anim={anim_id} damage(frame60,dl,phys,weight)={damage:?} target_effects_per_hit={spawned_per_hit:?} impact={impact_output:?}");
        assert_eq!(damage.len(), expected_hits, "action {id} damage requests");
        assert_eq!(
            spawned_per_hit.len(),
            expected_hits,
            "action {id} geometry hits"
        );
        if id == FUKO {
            eprintln!("Fuko native cast active={cast_effects} {cast_output:?}");
            assert_eq!(cast_effects, 2, "both native cast effects must start");
            assert!(cast_output.peak_vertices > 0 && cast_output.peak_alpha > 0.0);
            assert_eq!(damage, [(16, 1, 144.0, 0.96); 2]);
            assert_eq!(
                spawned_per_hit,
                [0, 0],
                "Fuko must leave both struck targets free of borrowed AVFX"
            );
            assert_eq!(impact_output.peak_vertices, 0);
            assert_eq!(impact_output.peak_decals, 0);
        } else {
            assert!(
                spawned_per_hit.iter().all(|&count| count == 1),
                "action {id} must retain one target effect per hit"
            );
            assert!(
                impact_output.peak_vertices > 0 && impact_output.peak_alpha > 0.0,
                "action {id} must submit impact geometry"
            );
        }
    }
}
