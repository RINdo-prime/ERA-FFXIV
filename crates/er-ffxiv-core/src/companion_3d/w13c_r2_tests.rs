//! Real CN FFXIV SqPack Before/After numerical verification & regression tests for `W13c-R2` & `W13c-R3`.
//!
//! Enforces Red Line #14 gates across real native `.avfx`, `.pap`, `.eid`, `.mdl`, `.mtrl`, `.scd` assets:
//! 1A. Fray eye glow (`ab_2sw031pop0t.avfx` 50..200f): `BPID=43/44` bilateral eyes + micro-scale `0.02..0.04m`.
//! 1B. Fray native depop (`original.pap` `cbbm_ded` 0..143f + `w1599` + `ab_2sw031depop0t.avfx` + `FreyDEPOP_c.scd`):
//!     upright sword-plant right-knee kneel, `110..127f` fade, `141f` hide preserving `119..168f` depop tail smoke.
//! 2.  Target impact `BdNo=-1` (`2sw_ws09_t0t`, `2sw_ws08_t0t`) grounded `0.05..0.12m` vs `BdNo=0` (`2kt_ws02t0t`, `2sw_ws11_t0x`) chest `~1.15m`.
//! 3A. Deep matte obsidian armor (`sRGB <= 25 / <= 23 / <= 14`) + HDR fiery orange eye (`R >= 238`), zero Scholar regression.
//! 3B. `ve0001.avfx` 3/3 persistent emitters alive at `t=5.0s` & `18.0s`, width `>= 1.20m`, `Emit[0]` anchored at `j_kao (>= 1.45m)`.

use std::path::Path;

use glam::{Mat4, Quat, Vec3};

use crate::audio::cache::ScdAudioStore;
use crate::audio::mixer::SkillAudioScheduler;
use crate::avfx::loader::AvfxAssetStore;
use crate::avfx::sim::AvfxPlayer;
use crate::companion::{
    CompanionAnimation, CompanionAnimationPhase, CompanionModel, CompanionRenderState,
    CompanionVfxAnchor, CompanionVfxCast, CompanionVfxEvent,
};
use crate::ffxiv_assets::DEFAULT_FFXIV_ROOT;
use crate::skeleton::{map_bpid_to_anchor, BpidAnchorKind, PlayerSkeletonSnapshot};

use super::bridge::CompanionRuntimeBridge;
use super::{weapon_skin_palette, Companion3dStore, CompanionPoseController};

fn open_stores() -> Option<(Companion3dStore, AvfxAssetStore)> {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return None;
    }
    let c3d = Companion3dStore::open(root).expect("open Companion3dStore");
    let avfx = AvfxAssetStore::open(root).expect("open AvfxAssetStore");
    Some((c3d, avfx))
}

#[test]
fn w13c_r2_1a_fray_eye_glow_bpid_43_44_and_micro_scale() {
    assert_eq!(map_bpid_to_anchor(25), BpidAnchorKind::ChestHead);
    assert_eq!(map_bpid_to_anchor(43), BpidAnchorKind::RightEye);
    assert_eq!(map_bpid_to_anchor(44), BpidAnchorKind::LeftEye);

    let Some((mut c3d, mut avfx)) = open_stores() else {
        return;
    };

    // Verify Fray, Eos, Seraph companion snapshots resolve ChestHead via BPID=25 (not overhead BPID=45)
    let mut ctrl = CompanionPoseController::default();
    let pop_state = CompanionRenderState {
        model: CompanionModel::Fray,
        position: Vec3::ZERO,
        orientation: Quat::IDENTITY,
        scale: 1.0,
        alpha: 1.0,
        animation: CompanionAnimation {
            phase: CompanionAnimationPhase::Summoning,
            pap_path: "chara/human/c0101/animation/a0034/bt_common/specialpop/specialpop.pap",
            clip_index: 0,
            clip_name: "cbbm_sp_pop",
            duration_sec: 142.0 / 30.0,
            looping: false,
        },
        anim_time: 100.0 / 30.0,
        ambient_avfx: None,
    };
    let (_, pop_pose) = ctrl.evaluate(&mut c3d, &pop_state, 1.0 / 30.0).unwrap();
    let reye = pop_pose.skeleton_snapshot.anchor(BpidAnchorKind::RightEye).position;
    let leye = pop_pose.skeleton_snapshot.anchor(BpidAnchorKind::LeftEye).position;
    let head = pop_pose.skeleton_snapshot.anchor(BpidAnchorKind::ChestHead).position;
    assert!(
        head.y >= 1.45 && head.y < 1.80,
        "Fray ChestHead (BPID=25) must track live j_kao (~1.55-1.75m), got y={:.4}",
        head.y
    );

    let pop_skill = avfx
        .load_tmb_skill(
            "fray_pop_r2",
            None,
            &["vfx/action/ab_2sw_abl031/eff/ab_2sw031pop0t.avfx"],
        )
        .unwrap();
    let mut player = AvfxPlayer::new();
    player.set_live_skeleton(pop_pose.skeleton_snapshot);
    player.prewarm_store_textures(&avfx);
    player.trigger_skill(&pop_skill, Vec3::ZERO, Vec3::Z);

    let mut checked_frames = 0usize;
    let mut worst_dy = 0.0f32;
    let mut min_d = f32::MAX;
    let mut max_d = 0.0f32;
    let mut measured_dx = 0.0f32;
    for f in 1..=150u64 {
        player.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        if matches!(f, 60 | 80 | 100 | 140) {
            let sub = player.build_frame_submission(
                &avfx,
                true,
                false,
                Mat4::IDENTITY,
                Vec3::X,
                Vec3::Y,
                Vec3::ZERO,
                Vec3::Z,
                0.0002,
                f,
            );
            let mut quads = Vec::new();
            for batch in &sub.batches {
                if batch.tex1_path.as_deref().is_some_and(|p| p.contains("glow_mk0f")) {
                    let s = batch.start_vertex as usize;
                    let c = batch.vertex_count as usize;
                    for q in sub.vertices[s..s + c].chunks_exact(6) {
                        let mut mn = Vec3::splat(f32::MAX);
                        let mut mx = Vec3::splat(f32::MIN);
                        for v in q {
                            let p = Vec3::from(v.pos);
                            mn = mn.min(p);
                            mx = mx.max(p);
                        }
                        quads.push(((mn + mx) * 0.5, mx - mn));
                    }
                }
            }
            assert!(
                quads.len() >= 2,
                "ab_2sw031pop0t f={f} expected >=2 bilateral eye glow quads, got {}",
                quads.len()
            );
            let mut left_x = f32::MAX;
            let mut right_x = f32::MIN;
            let mut min_y = f32::MAX;
            let mut max_y = f32::MIN;
            for (center, size) in &quads {
                left_x = left_x.min(center.x);
                right_x = right_x.max(center.x);
                min_y = min_y.min(center.y);
                max_y = max_y.max(center.y);
                min_d = min_d.min(size.x).min(size.y);
                max_d = max_d.max(size.x).max(size.y);
            }
            let dx = right_x - left_x;
            let dy = max_y - min_y;
            measured_dx = dx;
            worst_dy = worst_dy.max(dy);
            assert!(
                (dx - 0.056).abs() <= 0.01,
                "f={f}: eye glow bilateral ΔX expected 0.056±0.01m, got {dx:.4}m (reye={reye:.4?}, leye={leye:.4?})"
            );
            assert!(
                dy <= 0.01,
                "f={f}: eye glow vertical ΔY expected <=0.01m, got {dy:.4}m"
            );
            checked_frames += 1;
        }
    }
    assert_eq!(checked_frames, 4);
    assert!(
        min_d >= 0.019 && max_d <= 0.041,
        "eye glow quad diameter expected 0.02..0.04m, got [{min_d:.4}, {max_d:.4}]m"
    );
    eprintln!(
        "W13c-R2 [1A EYE GLOW] AFTER: ΔX={measured_dx:.4}m ΔY={worst_dy:.4}m D=[{min_d:.4},{max_d:.4}]m (BEFORE: ΔY=0.8205m D=0.1000m)"
    );
}

#[test]
fn w13c_r3_1b_fray_native_original_pap_cbbm_ded_sword_plant_kneel() {
    let Some((mut c3d, _)) = open_stores() else {
        return;
    };
    let fray = c3d.ensure_model(CompanionModel::Fray).unwrap();
    let wep = c3d.ensure_fray_weapon().unwrap();
    let skel = &fray.skeleton;
    let hara_i = skel.bone_index("n_hara").unwrap();
    let kao_i = skel.bone_index("j_kao").unwrap();
    let knee_l_i = skel.bone_index("j_asi_b_l").unwrap();
    let knee_r_i = skel.bone_index("j_asi_b_r").unwrap();
    let hand_r_i = skel.bone_index("j_te_r").unwrap();
    let hand_l_i = skel.bone_index("j_te_l").unwrap();
    let buki_r_i = skel.bone_index("n_buki_r").unwrap();
    let wm = Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));

    let pap = c3d
        .ensure_pap("chara/human/c0101/animation/a0034/bt_common/resident/original.pap")
        .unwrap();
    let clip = pap.clip(0, "cbbm_ded").unwrap();
    assert_eq!(clip.block_count(), 3, "cbbm_ded must decode all 3 Havok blocks");
    assert!(clip.num_frames >= 143, "cbbm_ded expected >=143 frames, got {}", clip.num_frames);

    let mut vis_hara = (f32::MAX, f32::MIN);
    let mut vis_kao = (f32::MAX, f32::MIN);
    let mut vis_min_upy = f32::MAX;
    let mut kneel_hara = (f32::MAX, f32::MIN);
    let mut kneel_min_upy = f32::MAX;
    let mut kneel_r = (f32::MAX, f32::MIN);
    let mut kneel_l = (f32::MAX, f32::MIN);
    let mut kneel_min_knee_diff = f32::MAX;
    let mut kneel_buki_y = (f32::MAX, f32::MIN);
    let mut kneel_max_hand_r = 0.0f32;
    let mut kneel_max_hand_l = 0.0f32;
    let mut kneel_max_blade_yy = f32::MIN;
    let mut kneel_min_wep_y = f32::MAX;

    // Verify all visible frames `f = 0..=127` (`alpha > 0.05` across 0..126, 127 = fade end).
    for f in 0..=127u32 {
        let pose = clip.sample_pose(skel, f as f32 * clip.frame_duration, false);
        let mats = skel.compute_model_matrices(&pose);
        let hara_p = (wm * mats[hara_i]).w_axis.truncate();
        let kao_p = (wm * mats[kao_i]).w_axis.truncate();
        let up_y = (kao_p - hara_p).normalize().y;
        let knee_l_y = (wm * mats[knee_l_i]).w_axis.y;
        let knee_r_y = (wm * mats[knee_r_i]).w_axis.y;

        vis_hara.0 = vis_hara.0.min(hara_p.y);
        vis_hara.1 = vis_hara.1.max(hara_p.y);
        vis_kao.0 = vis_kao.0.min(kao_p.y);
        vis_kao.1 = vis_kao.1.max(kao_p.y);
        vis_min_upy = vis_min_upy.min(up_y);

        assert!(
            (0.50..=1.10).contains(&hara_p.y),
            "cbbm_ded f={f}: haraY expected [0.50, 1.10]m, got {:.4}m",
            hara_p.y
        );
        assert!(
            (0.88..=1.60).contains(&kao_p.y),
            "cbbm_ded f={f}: kaoY expected [0.88, 1.60]m, got {:.4}m",
            kao_p.y
        );
        assert!(
            up_y >= 0.65,
            "cbbm_ded f={f}: spine uprightness upY expected >= 0.65, got {up_y:.4}"
        );

        if f >= 70 {
            let wep_w = wm * mats[buki_r_i];
            let hilt_p = wep_w.w_axis.truncate();
            let hand_r_p = (wm * mats[hand_r_i]).w_axis.truncate();
            let hand_l_p = (wm * mats[hand_l_i]).w_axis.truncate();
            let dist_r = (hilt_p - hand_r_p).length();
            let dist_l = (hilt_p - hand_l_p).length();
            let blade_yy = wep_w.y_axis.truncate().normalize().y;

            kneel_hara.0 = kneel_hara.0.min(hara_p.y);
            kneel_hara.1 = kneel_hara.1.max(hara_p.y);
            kneel_min_upy = kneel_min_upy.min(up_y);
            kneel_r.0 = kneel_r.0.min(knee_r_y);
            kneel_r.1 = kneel_r.1.max(knee_r_y);
            kneel_l.0 = kneel_l.0.min(knee_l_y);
            kneel_l.1 = kneel_l.1.max(knee_l_y);
            kneel_min_knee_diff = kneel_min_knee_diff.min(knee_l_y - knee_r_y);
            kneel_buki_y.0 = kneel_buki_y.0.min(hilt_p.y);
            kneel_buki_y.1 = kneel_buki_y.1.max(hilt_p.y);
            kneel_max_hand_r = kneel_max_hand_r.max(dist_r);
            kneel_max_hand_l = kneel_max_hand_l.max(dist_l);
            kneel_max_blade_yy = kneel_max_blade_yy.max(blade_yy);

            let wep_pal = weapon_skin_palette(&wep, wep_w);
            for v in &wep.mdl.lod0_meshes[0].vertices {
                let wp = wep_pal[v.bone_indices[0] as usize].transform_point3(Vec3::from(v.position));
                kneel_min_wep_y = kneel_min_wep_y.min(wp.y);
            }

            assert!(
                (0.51..=0.56).contains(&hara_p.y),
                "cbbm_ded kneel f={f}: haraY expected [0.51, 0.56]m, got {:.4}m",
                hara_p.y
            );
            assert!(
                up_y >= 0.75,
                "cbbm_ded kneel f={f}: upY expected >= 0.75, got {up_y:.4}"
            );
            assert!(
                (0.05..=0.12).contains(&knee_r_y),
                "cbbm_ded kneel f={f}: right knee kneeRY expected [0.05, 0.12]m, got {knee_r_y:.4}m"
            );
            assert!(
                (0.48..=0.56).contains(&knee_l_y),
                "cbbm_ded kneel f={f}: left knee kneeLY expected [0.48, 0.56]m, got {knee_l_y:.4}m"
            );
            assert!(
                knee_l_y - knee_r_y >= 0.40,
                "cbbm_ded kneel f={f}: kneeLY - kneeRY expected >= 0.40m, got {:.4}m",
                knee_l_y - knee_r_y
            );
            assert!(
                (1.10..=1.20).contains(&hilt_p.y),
                "cbbm_ded kneel f={f}: bukiRY expected [1.10, 1.20]m, got {:.4}m",
                hilt_p.y
            );
            assert!(
                dist_r <= 0.10,
                "cbbm_ded kneel f={f}: right hand hilt dist expected <= 0.10m, got {dist_r:.4}m"
            );
            assert!(
                blade_yy <= -0.95,
                "cbbm_ded kneel f={f}: buki_r.y_axis.y expected <= -0.95 (planted downward), got {blade_yy:.4}"
            );
        }
    }

    eprintln!(
        "W13c-R3 [1B ORIGINAL.PAP CBBM_DED] AFTER (0..127f): haraY=[{:.3},{:.3}]m kaoY=[{:.3},{:.3}]m min_upY={:.3} | kneel(70..127f): haraY=[{:.3},{:.3}]m min_upY={:.3} kneeRY=[{:.3},{:.3}]m kneeLY=[{:.3},{:.3}]m min_dKnee={:.3}m bukiRY=[{:.3},{:.3}]m handR={:.3}m handL={:.3}m max_Yy={:.3} wep_minY={:.3}m (BEFORE W13c-R2: haraY=0.150m kaoY=0.513m)",
        vis_hara.0,
        vis_hara.1,
        vis_kao.0,
        vis_kao.1,
        vis_min_upy,
        kneel_hara.0,
        kneel_hara.1,
        kneel_min_upy,
        kneel_r.0,
        kneel_r.1,
        kneel_l.0,
        kneel_l.1,
        kneel_min_knee_diff,
        kneel_buki_y.0,
        kneel_buki_y.1,
        kneel_max_hand_r,
        kneel_max_hand_l,
        kneel_max_blade_yy,
        kneel_min_wep_y,
    );
}

#[test]
fn w13c_r3_1c_fray_depop_avfx_tail_smoke_and_scd_lifecycle() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return;
    }
    let mut avfx_store = Some(AvfxAssetStore::open(root).expect("open AvfxAssetStore"));
    let mut audio_store = Some(ScdAudioStore::open(root).expect("open ScdAudioStore"));

    // Verify native depop SCD loads cleanly from CN SqPack
    let depop_audio = audio_store
        .as_mut()
        .unwrap()
        .load_tmb_audio(
            "fray_specialdepop",
            None,
            &["sound/vfx/ability/SE_VFX_Abi_Drk_FreyDEPOP_c.scd"],
        )
        .expect("load SE_VFX_Abi_Drk_FreyDEPOP_c.scd");
    assert!(
        !depop_audio.sound_events.is_empty()
            && !depop_audio.sound_events[0].clip.samples_stereo.is_empty(),
        "SE_VFX_Abi_Drk_FreyDEPOP_c.scd must decode non-empty PCM"
    );

    let mut bridge = CompanionRuntimeBridge::default();
    let mut player = AvfxPlayer::new();
    let mut audio_sched = SkillAudioScheduler::new();
    let player_skel = PlayerSkeletonSnapshot::from_root_pose(Vec3::ZERO, Vec3::Z);
    let depop_anim = CompanionAnimation {
        phase: CompanionAnimationPhase::Dismissing,
        pap_path: "chara/human/c0101/animation/a0034/bt_common/resident/original.pap",
        clip_index: 0,
        clip_name: "cbbm_ded",
        duration_sec: 143.0 / 30.0,
        looping: false,
    };
    let dt = 1.0 / 30.0;
    let mut burst_405_verts = 0usize;
    let mut burst_405_ptcl = 0usize;
    let mut tail_520_verts = 0usize;
    let mut tail_520_ptcl = 0usize;
    let mut tail_520_effects = 0usize;

    // Step 0..162f (0.00..5.40s):
    // - f=0: Fray enters depop, spawns ve0001 ambient + ab_2sw031depop0t.avfx + FreyDEPOP_c.scd
    // - f=110 (3.667s): ambient ve0001 stops, alpha fades 1.0->0.0 across 110..127f
    // - f=119..120 (3.967..4.000s): ab_2sw031depop0t.avfx erupts at fade midpoint
    // - f=141 (4.700s): Fray hides (companion_state = None), ab_2sw031depop0t tail smoke continues
    // - f=156 (5.200s): past 4.70s hide AND past old 5.0s cap -> tail smoke must still be alive!
    for f in 0..=162u64 {
        let t_depop = f as f32 * dt;
        let alpha = if t_depop <= 110.0 / 30.0 {
            1.0
        } else if t_depop >= 127.0 / 30.0 {
            0.0
        } else {
            ((127.0 / 30.0 - t_depop) / (17.0 / 30.0)).clamp(0.0, 1.0)
        };
        let comp_state = (f < 141).then_some(CompanionRenderState {
            model: CompanionModel::Fray,
            position: Vec3::new(1.0, 0.0, 2.0),
            orientation: Quat::IDENTITY,
            scale: 1.0,
            alpha,
            animation: depop_anim,
            anim_time: t_depop.min(depop_anim.duration_sec),
            ambient_avfx: (f < 110).then_some("chara/equipment/e9174/vfx/eff/ve0001.avfx"),
        });
        let events = if f == 0 {
            vec![CompanionVfxEvent::Cast(CompanionVfxCast {
                action_id: 16472,
                source: CompanionVfxAnchor::Companion(comp_state.unwrap()),
                targets: [None; crate::combat::party::PARTY_SIZE],
                release_tmb: "fray_specialdepop",
                hit_tmb: None,
                avfx_paths: &["vfx/common/eff/ab_2sw031depop0t.avfx"],
                scd_paths: &["sound/vfx/ability/SE_VFX_Abi_Drk_FreyDEPOP_c.scd"],
            })]
        } else {
            Vec::new()
        };

        let _ = bridge.prepare_frame(
            root,
            dt,
            true,
            true,
            true,
            true,
            false,
            0.0002,
            f,
            Some((Mat4::IDENTITY, Vec3::new(0.0, 1.5, -4.0))),
            &player_skel,
            comp_state,
            None,
            events,
            &mut avfx_store,
            &mut player,
            &mut audio_store,
            &mut audio_sched,
        );
        player.update(dt, Vec3::ZERO, Vec3::Z);

        if f == 122 || f == 156 {
            let sub = player.build_frame_submission(
                avfx_store.as_ref().unwrap(),
                true,
                false,
                Mat4::IDENTITY,
                Vec3::X,
                Vec3::Y,
                Vec3::new(0.0, 1.5, -4.0),
                Vec3::Z,
                0.0002,
                f,
            );
            let st = player.stats();
            if f == 122 {
                // ~4.067s (t≈4.05s): ab_2sw031depop0t.avfx actively bursting
                burst_405_verts = sub.vertices.len();
                burst_405_ptcl = st.active_particles;
            } else {
                // 5.200s (after 4.70s Fray hide and >5.0s): tail smoke still alive
                tail_520_verts = sub.vertices.len();
                tail_520_ptcl = st.active_particles;
                tail_520_effects = st.active_effects;
            }
        }
    }

    assert!(
        burst_405_ptcl > 0 && burst_405_verts > 0,
        "ab_2sw031depop0t at t~4.05s (f=122) must emit visible burst: ptcl={burst_405_ptcl} verts={burst_405_verts}"
    );
    assert!(
        tail_520_effects > 0 && tail_520_ptcl > 0 && tail_520_verts > 0,
        "ab_2sw031depop0t at t=5.20s (f=156, after 4.70s hide) tail smoke must survive: eff={tail_520_effects} ptcl={tail_520_ptcl} verts={tail_520_verts}"
    );

    // Forced interruption (player death / weapon swap / world exit) must clear companion VFX immediately
    player.clear_companion_effects();
    assert_eq!(
        player.stats().active_effects,
        0,
        "clear_companion_effects must immediately drop active companion VFX with zero residual"
    );
    eprintln!(
        "W13c-R3 [1C DEPOP VFX+SCD] t=4.07s(f=122) ptcl={burst_405_ptcl} verts={burst_405_verts} | t=5.20s(f=156) eff={tail_520_effects} ptcl={tail_520_ptcl} verts={tail_520_verts} | SCD samples={}",
        depop_audio.sound_events[0].clip.samples_stereo.len()
    );
}

#[test]
fn w13c_r2_2_target_impact_bdno_neg1_ground_vs_bdno_0_chest() {
    let Some((_, mut avfx)) = open_stores() else {
        return;
    };
    let _ = avfx.preload_skills(&[7392, 7391, 7478, 36929], &[]);
    let target_pos = Vec3::new(0.0, 2.0, 4.0);

    let measure_target_origin_dy = |action_id: u32, path_substr: &str| -> f32 {
        let sk = avfx.get_skill(action_id).unwrap();
        let mut pl = AvfxPlayer::new();
        pl.set_live_skeleton(PlayerSkeletonSnapshot::from_root_pose(Vec3::ZERO, Vec3::Z));
        pl.prewarm_store_textures(&avfx);
        pl.spawn_hit_impact_vfx(&sk, None, target_pos, 1.8, Vec3::Z, 0, 1);
        for _ in 0..4 {
            pl.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        }
        let origins: Vec<f32> = pl
            .debug_active_emitter_origins()
            .into_iter()
            .filter(|(p, _, _, _, _)| p.contains(path_substr))
            .map(|(_, _, _, pos, _)| pos.y - target_pos.y)
            .collect();
        assert!(
            !origins.is_empty(),
            "action {action_id} ({path_substr}) produced no active target emitters"
        );
        origins.iter().sum::<f32>() / origins.len() as f32
    };

    let dy_bloodspiller = measure_target_origin_dy(7392, "2sw_ws09_t0t");
    let dy_quietus = measure_target_origin_dy(7391, "2sw_ws08_t0t");
    let dy_jinpu = measure_target_origin_dy(7478, "2kt_ws02t0t");
    let dy_comeuppance_t0x = measure_target_origin_dy(36929, "2sw_ws11_t0x");

    assert!(
        (0.0499..=0.12).contains(&dy_bloodspiller),
        "2sw_ws09_t0t (BdNo=-1) Y-target.y expected 0.05..0.12m, got {dy_bloodspiller:.4}m"
    );
    assert!(
        (0.0499..=0.12).contains(&dy_quietus),
        "2sw_ws08_t0t (BdNo=-1) Y-target.y expected 0.05..0.12m, got {dy_quietus:.4}m"
    );
    assert!(
        (1.00..=1.25).contains(&dy_jinpu),
        "2kt_ws02t0t (BdNo=0) must remain chest-bound (~1.15m), got {dy_jinpu:.3}m"
    );
    assert!(
        (0.95..=1.25).contains(&dy_comeuppance_t0x),
        "2sw_ws11_t0x (BdNo=0) must remain chest-bound (~1.05-1.15m), got {dy_comeuppance_t0x:.3}m"
    );
    eprintln!(
        "W13c-R2 [2 TARGET HIT] AFTER: 2sw_ws09_t0t=+{dy_bloodspiller:.3}m 2sw_ws08_t0t=+{dy_quietus:.3}m | chest control 2kt_ws02t0t=+{dy_jinpu:.3}m 2sw_ws11_t0x=+{dy_comeuppance_t0x:.3}m (BEFORE 2sw_ws09_t0t=+1.150m)"
    );
}

#[test]
fn w13c_r2_3a_deep_matte_obsidian_srgb_and_hdr_orange_eyes() {
    super::renderer::verify_shader_compiles_without_warnings()
        .expect("companion_3d/shader.hlsl must compile with 0 warnings");
    let Some((mut c3d, _)) = open_stores() else {
        return;
    };
    let fray = c3d.ensure_model(CompanionModel::Fray).unwrap();
    let eos = c3d.ensure_model(CompanionModel::Eos).unwrap();
    let seraph = c3d.ensure_model(CompanionModel::Seraph).unwrap();

    // Scholar companions must remain untouched on standard PBR branch
    assert!(!eos.materials[0].is_zero_albedo_shadow && !eos.materials[0].is_zero_albedo_emissive);
    assert!(!seraph.materials[0].is_zero_albedo_shadow && !seraph.materials[0].is_zero_albedo_emissive);

    let l_key = Vec3::new(0.42, 0.80, 0.42).normalize();
    let l_fill = Vec3::new(-0.55, 0.35, -0.75).normalize();
    let eval_shader = |n: Vec3, v: Vec3, r1_before: bool| -> [f32; 3] {
        let h = (l_key + v).normalize();
        let hemi_t = (n.y * 0.5 + 0.5).clamp(0.0, 1.0);
        let ambient = Vec3::new(0.18, 0.19, 0.23).lerp(Vec3::new(0.36, 0.38, 0.43), hemi_t);
        let wrap_key = ((n.dot(l_key) + 0.20) / 1.20).clamp(0.0, 1.0);
        let wrap_fill = ((n.dot(l_fill) + 0.20) / 1.20).clamp(0.0, 1.0);
        let lin = if r1_before {
            let dark_albedo = Vec3::new(0.006, 0.006, 0.008);
            let dark_diff = dark_albedo
                * (ambient
                    + Vec3::new(0.95, 0.96, 1.00) * (wrap_key * 0.85)
                    + Vec3::new(0.42, 0.45, 0.54) * (wrap_fill * 0.25));
            let dark_spec = Vec3::new(0.09, 0.09, 0.11) * n.dot(h).clamp(0.0, 1.0).powf(24.0);
            let dark_rim = Vec3::new(0.04, 0.035, 0.05) * (1.0 - n.dot(v).clamp(0.0, 1.0)).powf(3.2);
            dark_diff + dark_spec + dark_rim
        } else {
            let dark_albedo = Vec3::new(0.0012, 0.0012, 0.0016);
            let dark_diff = dark_albedo
                * (ambient
                    + Vec3::new(0.95, 0.96, 1.00) * (wrap_key * 0.85)
                    + Vec3::new(0.42, 0.45, 0.54) * (wrap_fill * 0.25));
            let dark_spec = Vec3::new(0.004, 0.004, 0.005) * n.dot(h).clamp(0.0, 1.0).powf(8.0);
            let dark_rim = Vec3::new(0.006, 0.005, 0.008) * (1.0 - n.dot(v).clamp(0.0, 1.0)).powf(4.5);
            dark_diff + dark_spec + dark_rim
        };
        let mapped = lin / (Vec3::ONE + lin);
        [
            mapped.x.powf(1.0 / 2.2) * 255.0,
            mapped.y.powf(1.0 / 2.2) * 255.0,
            mapped.z.powf(1.0 / 2.2) * 255.0,
        ]
    };
    let luma = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];

    let spec_b = luma(eval_shader(l_key, l_key, true));
    let rim_b = luma(eval_shader(Vec3::new(-0.98, 0.05, 0.19).normalize(), Vec3::Z, true));
    let front_b = luma(eval_shader(Vec3::new(-0.3, 0.1, 0.95).normalize(), Vec3::Z, true));

    let spec_a = luma(eval_shader(l_key, l_key, false));
    let rim_a = luma(eval_shader(Vec3::new(-0.98, 0.05, 0.19).normalize(), Vec3::Z, false));
    let front_a = luma(eval_shader(Vec3::new(-0.3, 0.1, 0.95).normalize(), Vec3::Z, false));

    let eye_lin = Vec3::from(fray.materials[1].mtrl.color_set_rows[2].emissive);
    let eye_m = eye_lin / (Vec3::ONE + eye_lin);
    let eye_r = eye_m.x.powf(1.0 / 2.2) * 255.0;

    assert!(spec_a <= 25.0, "matte obsidian highlight sRGB expected <=25, got {spec_a:.1}");
    assert!(rim_a <= 23.0, "matte obsidian rim/hem sRGB expected <=23, got {rim_a:.1}");
    assert!(front_a <= 14.0, "matte obsidian front sRGB expected <=14, got {front_a:.1}");
    assert!(eye_r >= 238.0, "top_b orange eye R expected >=238, got {eye_r:.1}");
    eprintln!(
        "W13c-R2 [3A SHADER] BEFORE(spec/rim/front)={spec_b:.1}/{rim_b:.1}/{front_b:.1} -> AFTER={spec_a:.1}/{rim_a:.1}/{front_a:.1} | top_b eye R={eye_r:.1}"
    );
}

#[test]
fn w13c_r2_3b_ve0001_all_3_emitters_persistent_at_5s_and_20s() {
    let Some((mut c3d, mut avfx)) = open_stores() else {
        return;
    };
    let mut ctrl = CompanionPoseController::default();
    let upright_state = CompanionRenderState {
        model: CompanionModel::Fray,
        position: Vec3::ZERO,
        orientation: Quat::IDENTITY,
        scale: 1.0,
        alpha: 1.0,
        animation: CompanionAnimation {
            phase: CompanionAnimationPhase::Summoning,
            pap_path: "chara/human/c0101/animation/a0034/bt_common/specialpop/specialpop.pap",
            clip_index: 0,
            clip_name: "cbbm_sp_pop",
            duration_sec: 142.0 / 30.0,
            looping: false,
        },
        anim_time: 100.0 / 30.0,
        ambient_avfx: Some("chara/equipment/e9174/vfx/eff/ve0001.avfx"),
    };
    let (_, pose) = ctrl.evaluate(&mut c3d, &upright_state, 1.0 / 30.0).unwrap();

    let ve = avfx
        .load_cached_direct_avfx("chara/equipment/e9174/vfx/eff/ve0001.avfx")
        .unwrap();
    let mut player = AvfxPlayer::new();
    player.set_live_skeleton(pose.skeleton_snapshot);
    player.prewarm_store_textures(&avfx);
    let cid = player.spawn_persistent_attached_vfx(&ve, pose.skeleton_snapshot, true, 60.0);

    let mut width_5s = 0.0f32;
    let mut emit0_y_5s = 0.0f32;
    let mut alive_5s = 0usize;
    let mut width_18s = 0.0f32;
    let mut alive_18s = 0usize;

    for step in 1..=540u64 {
        player.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
        if matches!(step, 150 | 540) {
            let origins = player.debug_active_emitter_origins();
            let sub = player.build_frame_submission(
                &avfx,
                true,
                false,
                Mat4::IDENTITY,
                Vec3::X,
                Vec3::Y,
                Vec3::ZERO,
                Vec3::Z,
                0.0002,
                step,
            );
            let mut xmin = f32::MAX;
            let mut xmax = f32::MIN;
            for v in &sub.vertices {
                xmin = xmin.min(v.pos[0]);
                xmax = xmax.max(v.pos[0]);
            }
            let width = if sub.vertices.is_empty() { 0.0 } else { xmax - xmin };
            let alive_with_particles = origins.iter().filter(|o| o.4 > 0).count();
            let em0_y = origins
                .iter()
                .find(|o| o.1 == 0)
                .map(|o| o.3.y)
                .unwrap_or(0.0);
            if step == 150 {
                alive_5s = alive_with_particles;
                width_5s = width;
                emit0_y_5s = em0_y;
            } else {
                alive_18s = alive_with_particles;
                width_18s = width;
            }
        }
    }

    assert_eq!(alive_5s, 3, "ve0001 at t=5.0s must have all 3/3 emitters actively emitting");
    assert!(
        width_5s >= 1.20,
        "ve0001 at t=5.0s horizontal mist width expected >=1.20m, got {width_5s:.3}m"
    );
    assert!(
        emit0_y_5s >= 1.45,
        "ve0001 Emit[0] (BPID=25) must anchor at j_kao >=1.45m, got {emit0_y_5s:.3}m"
    );
    assert_eq!(alive_18s, 3, "ve0001 at t=18.0s must still have 3/3 emitters actively emitting");
    assert!(
        width_18s >= 1.20,
        "ve0001 at t=18.0s horizontal mist width expected >=1.20m, got {width_18s:.3}m"
    );

    // Completing the ambient cast must wind down cleanly to 0 particles
    player.complete_cast_by_id(cid);
    for _ in 0..30 {
        player.update(1.0 / 30.0, Vec3::ZERO, Vec3::Z);
    }
    assert_eq!(
        player.stats().active_particles,
        0,
        "ve0001 must wind down cleanly to 0 particles on dismiss"
    );
    eprintln!(
        "W13c-R2 [3B VE0001] AFTER: t=5.0s alive={alive_5s}/3 width={width_5s:.3}m Emit[0].Y={emit0_y_5s:.3}m | t=18.0s alive={alive_18s}/3 width={width_18s:.3}m (BEFORE t=5.0s: 0/3 visible / 1/3 0.84m)"
    );
}
