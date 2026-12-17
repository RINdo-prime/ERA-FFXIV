use super::*;

#[test]
fn real_cn_companion_and_transition_share_frame_without_overwriting_palettes() {
    use crate::audio::mixer::SkillAudioScheduler;
    use crate::avfx::{loader::AvfxAssetStore, sim::AvfxPlayer};
    use crate::companion::{
        CompanionAnimation, CompanionAnimationPhase, CompanionRenderState, CompanionVfxAnchor,
        CompanionVfxCast, CompanionVfxEvent,
    };
    use crate::companion_3d::bridge::CompanionRuntimeBridge;
    use crate::ffxiv_assets::DEFAULT_FFXIV_ROOT;
    use crate::skeleton::PlayerSkeletonSnapshot;

    let root = std::path::Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        assert_ne!(
            std::env::var("ERA_REQUIRE_LOCAL_ASSETS").as_deref(),
            Ok("1")
        );
        return;
    }
    let mut bridge = CompanionRuntimeBridge::default();
    let mut assets = Some(AvfxAssetStore::open(root).unwrap());
    let mut player = AvfxPlayer::new();
    let pos = Vec3::new(3.0, 1.0, -2.0);
    let skel = PlayerSkeletonSnapshot::from_root_pose(pos, Vec3::Z);
    player.set_live_skeleton(skel);
    let pet = CompanionRenderState {
        model: CompanionModel::Eos,
        position: pos + Vec3::X,
        orientation: glam::Quat::IDENTITY,
        scale: 1.0,
        alpha: 1.0,
        animation: CompanionAnimation {
            phase: CompanionAnimationPhase::Idle,
            pap_path: "chara/monster/m7001/animation/a0001/bt_common/resident/monster.pap",
            clip_index: 0,
            clip_name: "",
            duration_sec: 2.0,
            looping: true,
        },
        anim_time: 0.0,
        ambient_avfx: None,
    };
    let mut events = vec![CompanionVfxEvent::Cast(CompanionVfxCast {
        action_id: 37014,
        source: CompanionVfxAnchor::Player { position: pos },
        targets: [None; crate::combat::party::PARTY_SIZE],
        release_tmb: "chara/action/magic/swl_summon/mgc035.tmb",
        hit_tmb: None,
        avfx_paths: &[],
        scd_paths: &[],
    })];
    for f in 0..=56 {
        let ready = bridge.prepare_frame(
            root,
            1.0 / 30.0,
            true,
            true,
            true,
            true,
            true,
            0.0002,
            f,
            Some((Mat4::IDENTITY, pos)),
            &skel,
            Some(pet),
            None,
            std::mem::take(&mut events),
            &mut assets,
            &mut player,
            &mut None,
            &mut SkillAudioScheduler::new(),
        );
        if f == 0 {
            assert!(player.local_transition_frame().is_none());
            assert_eq!(player.bind_active_skill_anim(37014, 703047), 1);
        }
        player.sync_external_anim(703047, f as f32 / 30.0);
        player.update(1.0 / 30.0, pos, Vec3::Z);
        assert!(bridge.submit_frame(root, ready, &player));
        let pending = PENDING_FRAME.lock();
        let [pet_draw, attachment] = &pending.sub.draws;
        assert_eq!(pending.sub.frame_index, f);
        assert_eq!(attachment.is_some(), (1..55).contains(&f), "frame {f}");
        let pet_draw = pet_draw.as_ref().unwrap();
        if let Some(prop) = attachment {
            assert_ne!(pet_draw.skin_world_mats, prop.skin_world_mats);
            assert_eq!(model_base_srv_slot(pet_draw.bundle.model), 1);
            assert_eq!(
                model_base_srv_slot(prop.bundle.model) + 4,
                COMPANION_SRV_SLOTS
            );
        }
    }
    bridge.clear_runtime(&mut player);
    assert!(!has_pending_work());
}
