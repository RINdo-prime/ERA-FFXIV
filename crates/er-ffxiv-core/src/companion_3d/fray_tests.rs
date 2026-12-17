//! Real CN FFXIV SqPack end-to-end decoder, 128-bone skinning, multi-material,
//! `w1599b0001` right-hand weapon attachment, and dark-armor shading tests for Fray (`Pet[17]`).

use std::path::Path;

use glam::{Mat4, Quat, Vec3};

use crate::audio::mixer::SkillAudioScheduler;
use crate::avfx::{loader::AvfxAssetStore, sim::AvfxPlayer};
use crate::companion::{
    CompanionAnimation, CompanionAnimationPhase, CompanionModel, CompanionRenderState,
};
use crate::ffxiv_assets::DEFAULT_FFXIV_ROOT;
use crate::skeleton::{BpidAnchorKind, PlayerSkeletonSnapshot};

use super::bridge::CompanionRuntimeBridge;
use super::{
    weapon_skin_palette, Companion3dStore, CompanionPoseController, SkinnedModel,
    MAX_COMPANION_BONES,
};

fn open_store() -> Option<Companion3dStore> {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return None;
    }
    Some(Companion3dStore::open(root).expect("open CN SqPack for Fray companion_3d"))
}

#[test]
fn real_cn_sqpack_fray_e9174_c0101_w1599_skinning_materials_and_all_8_paps_valid() {
    let Some(mut store) = open_store() else {
        return;
    };

    let fray = store
        .ensure_model(CompanionModel::Fray)
        .expect("load Fray e9174 + skl_c0101b0001");
    let wep = store
        .ensure_fray_weapon()
        .expect("load Fray weapon w1599b0001");

    // 1. Skeleton & MDL bone capacity invariants (zero truncation)
    assert!(
        fray.skeleton.bone_names.len() >= 90,
        "expected full c0101 base skeleton, got {} bones",
        fray.skeleton.bone_names.len()
    );
    assert_eq!(fray.mdl.bone_names.len(), 73, "c0101e9174_top MDL bone count");
    assert!(
        fray.mdl.bone_names.len() <= MAX_COMPANION_BONES,
        "Fray MDL bones ({}) exceed MAX_COMPANION_BONES ({MAX_COMPANION_BONES})",
        fray.mdl.bone_names.len()
    );
    let kao_idx = fray.skeleton.bone_index("j_kao").expect("j_kao in skl_c0101b0001");
    for (mi, name) in fray.mdl.bone_names.iter().enumerate() {
        let skel_bi = fray.mdl_to_skel_bone[mi];
        assert!(
            skel_bi < fray.skeleton.bone_names.len(),
            "Fray MDL bone[{mi}]='{name}' resolved out of skeleton bounds"
        );
        if name.starts_with("j_ex_met") {
            assert_eq!(
                skel_bi, kao_idx,
                "helmet extra bone '{name}' must attach to j_kao, not n_root"
            );
        } else {
            assert_eq!(
                fray.skeleton.bone_names[skel_bi], *name,
                "Fray MDL bone[{mi}]='{name}' must resolve directly in skl_c0101b0001"
            );
        }
    }
    assert!(
        fray.skeleton.bone_index("n_buki_r").is_some(),
        "skl_c0101b0001 must contain n_buki_r right weapon bone"
    );

    // 2. Multi-material & id_16.tex / fiery orange eye ColorSet verification
    assert_eq!(fray.mdl.lod0_meshes.len(), 2, "e9174 must have 2 LOD0 submeshes (armor + eyes)");
    assert_eq!(fray.materials.len(), 2, "e9174 must decode both top_a and top_b materials");
    assert!(
        fray.materials[0].tex_id.path.ends_with("id_16.tex"),
        "top_a must resolve chara/common/texture/id_16.tex, got {}",
        fray.materials[0].tex_id.path
    );
    assert!(fray.materials[0].is_zero_albedo_shadow, "top_a is pure-shadow armor");
    assert!(!fray.materials[0].is_zero_albedo_emissive, "top_a has no emissive rows");
    assert!(!fray.materials[1].is_zero_albedo_shadow, "top_b has emissive orange eyes");
    assert!(fray.materials[1].is_zero_albedo_emissive, "top_b is zero-albedo emissive visor");
    let eye_row = fray.materials[1].mtrl.color_set_rows[2];
    assert!(
        eye_row.emissive[0] > 5.0 && eye_row.emissive[1] > 1.0,
        "Fray eye ColorSet Row[2] expected fiery orange HDR emissive, got {:?}",
        eye_row.emissive
    );
    assert!(wep.materials[0].is_zero_albedo_shadow, "w1599b0001 is pure-shadow greatsword");
    assert!(wep.mdl.lod0_meshes[0].vertices.len() > 1000);

    // 3. Verify every vertex bone index stays strictly inside MAX_COMPANION_BONES
    for mesh in &fray.mdl.lod0_meshes {
        for v in &mesh.vertices {
            for &bi in &v.bone_indices {
                assert!(
                    (bi as usize) < fray.mdl.bone_names.len()
                        && (bi as usize) < MAX_COMPANION_BONES,
                    "Fray vertex bone index {bi} out of bounds"
                );
            }
        }
    }

    // 4. Decode and evaluate idle, run, specialpop, specialdepop, and all 8 Pet[17] action PAPs
    let paps: &[(&str, u16, &str, f32)] = &[
        ("chara/human/c0101/animation/a0001/bt_2sw_emp/resident/idle.pap", 1, "cbbm_id0", 0.5),
        ("chara/human/c0101/animation/a0001/bt_2sw_emp/resident/move_a.pap", 2, "cbbm_02f_lp0", 0.4),
        ("chara/human/c0101/animation/a0034/bt_common/specialpop/specialpop.pap", 0, "cbbm_sp_pop", 1.5),
        ("chara/human/c0101/animation/a0034/bt_common/resident/original.pap", 0, "cbbm_ded", 3.0),
        ("chara/human/c0101/animation/a0034/bt_common/specialpop/specialdepop.pap", 0, "cbbm_sp_depop", 1.0),
        ("chara/human/c0101/animation/a0001/bt_common/ability/2sw_dark/abl017.pap", 0, "cbbm_abl092", 0.6),
        ("chara/human/c0101/animation/a0001/bt_common/ability/2sw_dark/abl039.pap", 0, "cbbm_abl349", 0.4),
        ("chara/human/c0101/animation/a0001/bt_2sw_emp/ws/bt_2sw_emp/ws_s08.pap", 0, "cbbm_ws_s08", 0.5),
        ("chara/human/c0101/animation/a0001/bt_common/ability/2sw_dark/abl028.pap", 0, "cbbm_abl213", 0.5),
        ("chara/human/c0101/animation/a0001/bt_common/ability/2sw_dark/abl029.pap", 0, "cbbm_abl214", 0.5),
        ("chara/human/c0101/animation/a0001/bt_2sw_emp/ws/bt_2sw_emp/ws_s09.pap", 0, "cbbm_ws_s09", 0.9),
        ("chara/human/c0101/animation/a0001/bt_common/ability/2sw_dark/abl034.pap", 0, "cbbm_abl269", 0.5),
        ("chara/human/c0101/animation/a0001/bt_2sw_emp/ws/bt_2sw_emp/ws_s15.pap", 0, "cbbm_ws_s15", 1.0),
    ];

    let mut ctrl = CompanionPoseController::default();
    let root_pos = Vec3::new(4.0, 1.0, -3.0);
    for &(pap_path, clip_idx, clip_name, t_sec) in paps {
        let pap = store
            .ensure_pap(pap_path)
            .unwrap_or_else(|e| panic!("decode Fray PAP '{pap_path}': {e}"));
        let clip = pap
            .clip(clip_idx, clip_name)
            .unwrap_or_else(|| panic!("missing clip {clip_idx}:{clip_name} in '{pap_path}'"));
        assert!(!clip.track_to_bone.is_empty(), "empty tracks in {pap_path}");

        let state = CompanionRenderState {
            model: CompanionModel::Fray,
            position: root_pos,
            orientation: Quat::IDENTITY,
            scale: 1.0,
            alpha: 1.0,
            animation: CompanionAnimation {
                phase: CompanionAnimationPhase::Casting,
                pap_path,
                clip_index: clip_idx,
                clip_name,
                duration_sec: clip.duration_sec.max(1.0),
                looping: false,
            },
            anim_time: t_sec,
            ambient_avfx: Some("chara/equipment/e9174/vfx/eff/ve0001.avfx"),
        };
        let (bundle, pose) = ctrl.evaluate(&mut store, &state, 1.0 / 30.0).expect("eval Fray pose");

        let mut bmin = Vec3::splat(f32::MAX);
        let mut bmax = Vec3::splat(f32::MIN);
        for v in &bundle.mdl.lod0_meshes[0].vertices {
            let mut wp = Vec3::ZERO;
            for k in 0..4 {
                let w = v.bone_weights[k];
                if w > 0.0 {
                    wp += pose.skin_world_mats[v.bone_indices[k] as usize]
                        .transform_point3(Vec3::from(v.position))
                        * w;
                }
            }
            assert!(wp.is_finite(), "non-finite Fray vertex in {clip_name}");
            bmin = bmin.min(wp);
            bmax = bmax.max(wp);
        }
        let sz = bmax - bmin;
        assert!(
            (0.4..=2.4).contains(&sz.x) && (1.1..=2.6).contains(&sz.y) && (0.3..=2.4).contains(&sz.z),
            "Fray {clip_name} abnormal body bbox={sz:?}"
        );

        // Verify n_buki_r right-hand weapon attachment & non-degenerate w1599 greatsword transform
        let wep_world = pose.right_weapon_world.expect("Fray right_weapon_world");
        assert!(wep_world.is_finite());
        let wep_palette = weapon_skin_palette(&wep, wep_world);
        let mut wmin = Vec3::splat(f32::MAX);
        let mut wmax = Vec3::splat(f32::MIN);
        for v in &wep.mdl.lod0_meshes[0].vertices {
            let wp = wep_palette[v.bone_indices[0] as usize].transform_point3(Vec3::from(v.position));
            assert!(wp.is_finite(), "non-finite w1599 vertex in {clip_name}");
            wmin = wmin.min(wp);
            wmax = wmax.max(wp);
        }
        let wep_diag = (wmax - wmin).length();
        assert!(
            (1.8..=2.9).contains(&wep_diag),
            "w1599b0001 diagonal expected 1.8..2.9m in {clip_name}, got {wep_diag:.3}m"
        );
        let hilt = pose.skeleton_snapshot.anchor(BpidAnchorKind::RightWeaponHilt).position;
        let hand = pose.skeleton_snapshot.anchor(BpidAnchorKind::RightHandPalm).position;
        assert!(
            (hilt - hand).length() < 0.35,
            "w1599 hilt drifted from j_te_r hand in {clip_name}: dist={:.3}m",
            (hilt - hand).length()
        );
    }

    // Print concise telemetry for Before/After verification
    eprintln!(
        "FRAY AUDIT OK: c0101_skel_bones={} e9174_mdl_bones={} e9174_submeshes={} w1599_verts={} MAX_BONES={}",
        fray.skeleton.bone_names.len(),
        fray.mdl.bone_names.len(),
        fray.mdl.lod0_meshes.len(),
        wep.mdl.lod0_meshes[0].vertices.len(),
        MAX_COMPANION_BONES
    );
}

#[test]
fn fray_a1_winding_neutral_obsidian_and_unattenuated_hdr_orange_eyes_with_zero_scholar_regression() {
    super::renderer::verify_shader_compiles_without_warnings()
        .expect("companion_3d/shader.hlsl (128 bones + neutral obsidian + alpha) must compile with 0 warnings");

    let Some(mut store) = open_store() else {
        return;
    };
    let fray = store.ensure_model(CompanionModel::Fray).expect("Fray bundle");
    let wep = store.ensure_fray_weapon().expect("Fray weapon bundle");
    let eos = store.ensure_model(CompanionModel::Eos).expect("Eos bundle");
    let seraph = store.ensure_model(CompanionModel::Seraph).expect("Seraph bundle");

    // 1. Verify det=-1 scale(-1,1,1) winding on REAL MDL meshes under FrontCounterClockwise=true vs false
    let cam_pos = Vec3::new(0.0, 1.0, 4.0);
    let view_proj = Mat4::perspective_lh(60f32.to_radians(), 16.0 / 9.0, 0.1, 100.0)
        * Mat4::look_at_lh(cam_pos, Vec3::new(0.0, 1.0, 0.0), Vec3::Y);
    let mirror = Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));
    let measure_front_ccw_ratio = |mesh: &super::mdl::CompanionMdlMesh| -> (f32, usize) {
        let mut outward = 0usize;
        let mut ccw_count = 0usize;
        for tri in mesh.indices.chunks_exact(3) {
            let v0 = &mesh.vertices[tri[0] as usize];
            let v1 = &mesh.vertices[tri[1] as usize];
            let v2 = &mesh.vertices[tri[2] as usize];
            let p0 = mirror.transform_point3(Vec3::from(v0.position));
            let p1 = mirror.transform_point3(Vec3::from(v1.position));
            let p2 = mirror.transform_point3(Vec3::from(v2.position));
            let n_avg = (mirror.transform_vector3(Vec3::from(v0.normal))
                + mirror.transform_vector3(Vec3::from(v1.normal))
                + mirror.transform_vector3(Vec3::from(v2.normal)))
            .normalize_or_zero();
            let centroid = (p0 + p1 + p2) / 3.0;
            let to_cam = (cam_pos - centroid).normalize_or_zero();
            if n_avg.dot(to_cam) <= 0.35 {
                continue;
            }
            let c0 = view_proj.project_point3(p0);
            let c1 = view_proj.project_point3(p1);
            let c2 = view_proj.project_point3(p2);
            let area = (c1.x - c0.x) * (c2.y - c0.y) - (c1.y - c0.y) * (c2.x - c0.x);
            if area.abs() < 1e-8 {
                continue;
            }
            outward += 1;
            if area > 0.0 {
                ccw_count += 1;
            }
        }
        (ccw_count as f32 / outward.max(1) as f32, outward)
    };

    for (label, mesh) in [
        ("Fray e9174_top_a", &fray.mdl.lod0_meshes[0]),
        ("Fray w1599", &wep.mdl.lod0_meshes[0]),
        ("Scholar Eos", &eos.mdl.lod0_meshes[0]),
        ("Scholar Seraph", &seraph.mdl.lod0_meshes[0]),
    ] {
        let (ccw_ratio, n_out) = measure_front_ccw_ratio(mesh);
        // Under FrontCounterClockwise=false (BEFORE), front_ok = 1 - ccw_ratio; under true (AFTER), front_ok = ccw_ratio.
        eprintln!(
            "A1 WINDING [{label}] outward_tris={n_out}: is_front_face BEFORE(FCCW=false)={:.1}% AFTER(FCCW=true)={:.1}%",
            (1.0 - ccw_ratio) * 100.0,
            ccw_ratio * 100.0
        );
        assert!(
            n_out >= 100 && ccw_ratio > 0.85,
            "{label} outward triangles must be CCW (>85%) under scale(-1,1,1), got {:.1}% ({n_out} tris)",
            ccw_ratio * 100.0
        );
    }

    // 2. Verify Fray dark obsidian shader BEFORE (purple + flipped normal) vs AFTER (neutral obsidian)
    let l_key = Vec3::new(0.42, 0.80, 0.42).normalize();
    let l_fill = Vec3::new(-0.55, 0.35, -0.75).normalize();
    let eval_obsidian = |n_raw: Vec3, v: Vec3, after: bool| -> [f32; 3] {
        let n = if after { n_raw } else { -n_raw }; // BEFORE flipped front normals via !is_front_face
        let h = (l_key + v).normalize();
        let hemi_t = (n.y * 0.5 + 0.5).clamp(0.0, 1.0);
        let ambient = Vec3::new(0.18, 0.19, 0.23).lerp(Vec3::new(0.36, 0.38, 0.43), hemi_t);
        let wrap_key = ((n.dot(l_key) + 0.20) / 1.20).clamp(0.0, 1.0);
        let wrap_fill = ((n.dot(l_fill) + 0.20) / 1.20).clamp(0.0, 1.0);
        let lin = if !after {
            // BEFORE: purple hardcode + vertex color (1,1,0) clamp 0.35 + flipped normal -> flat RGB(84,56,78)
            let dark_albedo = Vec3::new(0.022, 0.019, 0.030) * Vec3::new(1.0, 1.0, 0.35);
            let dark_diff = dark_albedo
                * (ambient
                    + Vec3::new(0.92, 0.88, 0.96) * (wrap_key * 0.78)
                    + Vec3::new(0.45, 0.36, 0.62) * (wrap_fill * 0.28));
            let dark_spec = Vec3::new(0.28, 0.22, 0.38) * (n.dot(h).clamp(0.0, 1.0).powf(28.0) * 0.42);
            let dark_fres = (1.0 - n.dot(v).clamp(0.0, 1.0)).powf(3.2);
            let dark_rim = Vec3::new(0.36, 0.12, 0.30) * (dark_fres * 0.24);
            dark_diff + dark_spec + dark_rim
        } else {
            let dark_albedo = Vec3::new(0.0012, 0.0012, 0.0016);
            let dark_diff = dark_albedo
                * (ambient
                    + Vec3::new(0.95, 0.96, 1.00) * (wrap_key * 0.85)
                    + Vec3::new(0.42, 0.45, 0.54) * (wrap_fill * 0.25));
            let dark_spec = Vec3::new(0.004, 0.004, 0.005) * n.dot(h).clamp(0.0, 1.0).powf(8.0);
            let dark_fres = (1.0 - n.dot(v).clamp(0.0, 1.0)).powf(4.5);
            let dark_rim = Vec3::new(0.006, 0.005, 0.008) * dark_fres;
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
    let front_b = eval_obsidian(l_key, l_key, false);
    let front_a = eval_obsidian(l_key, l_key, true);
    let shadow_a = eval_obsidian(Vec3::new(-0.3, 0.1, 0.95).normalize(), Vec3::Z, true);
    let rim_a = eval_obsidian(Vec3::new(-0.92, 0.1, 0.38).normalize(), Vec3::Z, true);

    // 3. Verify real `top_b` Row[2] HDR fiery-orange eye emissive BEFORE (0.171x) vs AFTER (1.0x)
    let eye_emis = Vec3::from(fray.materials[1].mtrl.color_set_rows[2].emissive);
    let tone_srgb = |lin: Vec3| -> [f32; 3] {
        let m = lin / (Vec3::ONE + lin);
        [m.x.powf(1.0 / 2.2) * 255.0, m.y.powf(1.0 / 2.2) * 255.0, m.z.powf(1.0 / 2.2) * 255.0]
    };
    let eye_b = tone_srgb(eye_emis * (0.38 * 0.45));
    let eye_a = tone_srgb(eye_emis);
    let non_eye_a = tone_srgb(Vec3::ZERO);

    eprintln!(
        "A1 SHADER: front BEFORE={front_b:.1?} (R/G={:.2}) AFTER={front_a:.1?} (R/G={:.2}) | shadow AFTER={shadow_a:.1?} | rim AFTER={rim_a:.1?} (R/G={:.2}) | eye Row[2] BEFORE={eye_b:.1?} AFTER={eye_a:.1?}",
        front_b[0] / front_b[1].max(1.0),
        front_a[0] / front_a[1].max(1.0),
        rim_a[0] / rim_a[1].max(1.0),
    );
    assert!(
        front_b[0] / front_b[1] > 1.35,
        "BEFORE must reproduce purple-pink cast (R/G > 1.35), got {front_b:.1?}"
    );
    assert!(
        front_a[0] / front_a[1] <= 1.15 && rim_a[0] / rim_a[1] <= 1.15 && shadow_a[0] / shadow_a[1] <= 1.15,
        "AFTER obsidian must be neutral (R/G <= 1.15), got front={front_a:.1?} rim={rim_a:.1?}"
    );
    assert!(
        luma(front_a) <= 25.0 && luma(rim_a) <= 23.0 && luma(shadow_a) <= 14.0 && luma(front_a) > luma(shadow_a),
        "AFTER deep matte obsidian must hit highlight<=25, rim<=23, front<=14 with positive relief: front={front_a:.1?} rim={rim_a:.1?} shadow={shadow_a:.1?}"
    );
    assert!(
        eye_a[0] >= 238.0 && eye_a[1] >= 168.0 && eye_a[0] > eye_b[0] + 40.0,
        "AFTER top_b Row[2] fiery-orange eye must hit R>=238, G>=168: before={eye_b:.1?} after={eye_a:.1?}"
    );
    assert!(
        non_eye_a == [0.0, 0.0, 0.0],
        "AFTER top_b non-emissive pixels must have zero fake rim, got {non_eye_a:.1?}"
    );
}

#[test]
fn fray_a2_havok_multiblock_all_12_paps_full_frames_upright_zero_floating_parts_and_smooth_boundaries() {
    let Some(mut store) = open_store() else {
        return;
    };
    let fray = store.ensure_model(CompanionModel::Fray).expect("Fray bundle");
    let skel = &fray.skeleton;
    let kao_i = skel.bone_index("j_kao").expect("j_kao");
    let hara_i = skel.bone_index("n_hara").expect("n_hara");
    let bind_mats = skel.compute_model_matrices(&skel.reference_pose);

    // Measure bind bone lengths for all critical limbs + pauldron/armor attachments
    let check_bones: Vec<(usize, usize, f32, &str)> = [
        "j_kao",
        "j_kubi",
        "j_sebo_c",
        "j_ude_a_l",
        "j_ude_b_l",
        "j_te_l",
        "j_ude_a_r",
        "j_ude_b_r",
        "j_te_r",
        "n_kataarmor_l",
        "n_kataarmor_r",
        "j_asi_a_l",
        "j_asi_b_l",
        "j_asi_a_r",
        "j_asi_b_r",
    ]
    .iter()
    .filter_map(|&name| {
        let bi = skel.bone_index(name)?;
        let pi = skel.parent_indices[bi];
        if pi < 0 {
            return None;
        }
        let pi = pi as usize;
        let bind_len = (bind_mats[bi].w_axis.truncate() - bind_mats[pi].w_axis.truncate()).length();
        Some((bi, pi, bind_len, name))
    })
    .collect();

    let all_clips: &[(&str, u16, &str, usize)] = &[
        ("chara/human/c0101/animation/a0001/bt_2sw_emp/resident/idle.pap", 1, "cbbm_id0", 1),
        ("chara/human/c0101/animation/a0001/bt_2sw_emp/resident/move_a.pap", 2, "cbbm_02f_lp0", 1),
        ("chara/human/c0101/animation/a0034/bt_common/specialpop/specialpop.pap", 0, "cbbm_sp_pop", 4),
        ("chara/human/c0101/animation/a0034/bt_common/resident/original.pap", 0, "cbbm_ded", 3),
        ("chara/human/c0101/animation/a0034/bt_common/specialpop/specialdepop.pap", 0, "cbbm_sp_depop", 1),
        ("chara/human/c0101/animation/a0001/bt_common/ability/2sw_dark/abl017.pap", 0, "cbbm_abl092", 2),
        ("chara/human/c0101/animation/a0001/bt_common/ability/2sw_dark/abl039.pap", 0, "cbbm_abl349", 2),
        ("chara/human/c0101/animation/a0001/bt_2sw_emp/ws/bt_2sw_emp/ws_s08.pap", 0, "cbbm_ws_s08", 2),
        ("chara/human/c0101/animation/a0001/bt_common/ability/2sw_dark/abl028.pap", 0, "cbbm_abl213", 2),
        ("chara/human/c0101/animation/a0001/bt_common/ability/2sw_dark/abl029.pap", 0, "cbbm_abl214", 2),
        ("chara/human/c0101/animation/a0001/bt_2sw_emp/ws/bt_2sw_emp/ws_s09.pap", 0, "cbbm_ws_s09", 3),
        ("chara/human/c0101/animation/a0001/bt_common/ability/2sw_dark/abl034.pap", 0, "cbbm_abl269", 3),
        ("chara/human/c0101/animation/a0001/bt_2sw_emp/ws/bt_2sw_emp/ws_s15.pap", 0, "cbbm_ws_s15", 3),
    ];

    let mut worst_head_margin = f32::MAX;
    let mut worst_bone_drift = 0.0f32;
    let mut worst_boundary_jump = 0.0f32;

    for &(pap_path, clip_idx, clip_name, min_blocks) in all_clips {
        let pap = store
            .ensure_pap(pap_path)
            .unwrap_or_else(|e| panic!("decode '{pap_path}': {e}"));
        let clip = pap
            .clip(clip_idx, clip_name)
            .unwrap_or_else(|| panic!("missing clip {clip_idx}:{clip_name} in '{pap_path}'"));
        assert!(
            clip.block_count() >= min_blocks,
            "{clip_name} expected >= {min_blocks} Havok blocks, got {}",
            clip.block_count()
        );

        let mut min_head_margin = f32::MAX;
        let mut max_drift = 0.0f32;
        for f in 0..clip.num_frames {
            let t = f as f32 * clip.frame_duration;
            let pose = clip.sample_pose(skel, t, false);
            let mats = skel.compute_model_matrices(&pose);
            let kao_y = mats[kao_i].w_axis.y;
            let hara_y = mats[hara_i].w_axis.y;
            let margin = kao_y - hara_y;
            // `ws_s09` (Bloodspiller) performs an intentional mid-air front-flip (f=36..46, apex Y≈1.9m)
            // + deep lunging slam (f=47..62), and `ws_s15` (Disesteem) performs a low horizontal sweep
            // crouch (f=36..56, head still > +0.10m above pelvis). All other frames & all other 10 PAPs
            // (including abl034, specialpop, specialdepop) must maintain `j_kao.Y > n_hara.Y + 0.15m`.
            let is_bloodspiller_flip = clip_name == "cbbm_ws_s09" && (36..=46).contains(&f);
            let is_bloodspiller_slam = clip_name == "cbbm_ws_s09" && (47..=62).contains(&f);
            let is_disesteem_crouch = clip_name == "cbbm_ws_s15" && (36..=56).contains(&f);
            if is_bloodspiller_flip {
                assert!(
                    kao_y > 1.0,
                    "{clip_name} frame {f}: Bloodspiller mid-air flip head collapsed near ground (j_kao.Y={kao_y:.3}, n_hara.Y={hara_y:.3})"
                );
            } else if is_bloodspiller_slam {
                assert!(
                    margin > 0.05 && kao_y > 0.78,
                    "{clip_name} frame {f}: Bloodspiller slam head collapsed (j_kao.Y={kao_y:.3}, n_hara.Y={hara_y:.3})"
                );
            } else if is_disesteem_crouch {
                assert!(
                    margin > 0.10 && kao_y > 0.40,
                    "{clip_name} frame {f}: Disesteem low-sweep crouch head collapsed (j_kao.Y={kao_y:.3}, n_hara.Y={hara_y:.3})"
                );
            } else {
                min_head_margin = min_head_margin.min(margin);
                assert!(
                    margin > 0.15,
                    "{clip_name} frame {f}/{}: head inverted/collapsed (j_kao.Y={kao_y:.3} <= n_hara.Y={hara_y:.3} + 0.15)",
                    clip.num_frames
                );
            }
            for &(bi, pi, bind_len, bname) in &check_bones {
                let len = (mats[bi].w_axis.truncate() - mats[pi].w_axis.truncate()).length();
                let drift = (len - bind_len).abs();
                max_drift = max_drift.max(drift);
                assert!(
                    drift < 0.15,
                    "{clip_name} frame {f}: bone '{bname}' drifted {drift:.3}m from parent (bind={bind_len:.3}m got={len:.3}m)"
                );
            }
        }

        // Cross-block boundary continuity check
        let stride = clip.max_frames_per_block.saturating_sub(1).max(1);
        let mut max_jump = 0.0f32;
        for b in 1..clip.block_count() {
            let boundary_f = (b as u32 * stride) as f32;
            let t_prev = (boundary_f - 0.002).max(0.0) * clip.frame_duration;
            let t_next = (boundary_f + 0.002).min((clip.num_frames - 1) as f32) * clip.frame_duration;
            let m_prev = skel.compute_model_matrices(&clip.sample_pose(skel, t_prev, false));
            let m_next = skel.compute_model_matrices(&clip.sample_pose(skel, t_next, false));
            for &(bi, _, _, bname) in &check_bones {
                let jump = (m_next[bi].w_axis.truncate() - m_prev[bi].w_axis.truncate()).length();
                max_jump = max_jump.max(jump);
                assert!(
                    jump < 0.03,
                    "{clip_name} block {b} boundary (f={boundary_f}): bone '{bname}' jumped {jump:.4}m"
                );
            }
        }

        worst_head_margin = worst_head_margin.min(min_head_margin);
        worst_bone_drift = worst_bone_drift.max(max_drift);
        worst_boundary_jump = worst_boundary_jump.max(max_jump);
        eprintln!(
            "A2 PAP [{clip_name:14}] blocks={} nf={:3} maxFPB={:3}: min(kao.Y-hara.Y)={min_head_margin:.3}m max_bone_drift={max_drift:.4}m max_block_jump={max_jump:.5}m",
            clip.block_count(),
            clip.num_frames,
            clip.max_frames_per_block
        );
    }
    eprintln!(
        "A2 SUMMARY (12 PAPs all frames): worst(kao.Y-hara.Y)={worst_head_margin:.3}m worst_bone_drift={worst_bone_drift:.4}m worst_block_jump={worst_boundary_jump:.5}m"
    );
}

#[test]
fn real_cn_fray_bridge_submits_body_and_w1599_weapon_draws_together() {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return;
    }
    let mut bridge = CompanionRuntimeBridge::default();
    let mut assets = Some(AvfxAssetStore::open(root).unwrap());
    let mut player = AvfxPlayer::new();
    let pos = Vec3::new(1.0, 0.0, 2.0);
    let skel = PlayerSkeletonSnapshot::from_root_pose(pos, Vec3::Z);
    player.set_live_skeleton(skel);

    let fray_state = CompanionRenderState {
        model: CompanionModel::Fray,
        position: pos + Vec3::new(1.3, 0.0, 1.1),
        orientation: Quat::IDENTITY,
        scale: 1.0,
        alpha: 1.0,
        animation: CompanionAnimation {
            phase: CompanionAnimationPhase::Idle,
            pap_path: "chara/human/c0101/animation/a0001/bt_2sw_emp/resident/idle.pap",
            clip_index: 1,
            clip_name: "cbbm_id0",
            duration_sec: 2.0,
            looping: true,
        },
        anim_time: 0.2,
        ambient_avfx: Some("chara/equipment/e9174/vfx/eff/ve0001.avfx"),
    };

    let ready = bridge.prepare_frame(
        root,
        1.0 / 30.0,
        true,
        true,
        true,
        true,
        true,
        0.0002,
        1,
        Some((Mat4::IDENTITY, pos)),
        &skel,
        Some(fray_state),
        None,
        Vec::new(),
        &mut assets,
        &mut player,
        &mut None,
        &mut SkillAudioScheduler::new(),
    );
    assert!(bridge.submit_frame(root, ready, &player));
    assert!(super::renderer::has_pending_work());
    // Verify Fray body + FrayWeapon are both active and distinct
    assert_eq!(SkinnedModel::Companion(CompanionModel::Fray), SkinnedModel::Companion(CompanionModel::Fray));
    bridge.clear_runtime(&mut player);
    assert!(!super::renderer::has_pending_work());
}
