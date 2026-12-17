//! Real CN FFXIV SqPack end-to-end decoder & skinning assertions for Eos, Selene, and Seraph.

use std::path::Path;

use glam::{Quat, Vec3};

use crate::companion::{CompanionAnimation, CompanionAnimationPhase, CompanionModel, CompanionRenderState};
use crate::ffxiv_assets::DEFAULT_FFXIV_ROOT;

use super::{resolve_companion_bpid_world, Companion3dStore, CompanionPoseController};

pub(super) fn open_store() -> Option<Companion3dStore> {
    let root = Path::new(DEFAULT_FFXIV_ROOT);
    if !root.join("game/sqpack").is_dir() {
        return None;
    }
    Some(Companion3dStore::open(root).expect("open CN SqPack for companion_3d"))
}

#[test]
fn real_cn_sqpack_eos_selene_seraph_mdl_mtrl_sklb_eid_and_pap_skinning_valid() {
    let Some(mut store) = open_store() else {
        return;
    };

    let cases = [
        (
            CompanionModel::Eos,
            2242usize,
            8946usize,
            31usize,
            20usize,
            "chara/monster/m7001/animation/a0001/bt_common/resident/monster.pap",
            "chara/monster/m7001/animation/a0001/bt_common/mon_sp/m7001/mon_sp001.pap",
            1.0f32,
        ),
        (
            CompanionModel::Selene,
            2025usize,
            8190usize,
            31usize,
            20usize,
            "chara/monster/m7001/animation/a0001/bt_common/resident/monster.pap",
            "chara/monster/m7001/animation/a0001/bt_common/mon_sp/m7001/mon_sp012.pap",
            1.0f32,
        ),
        (
            CompanionModel::Seraph,
            1075usize,
            3090usize,
            17usize,
            14usize,
            "chara/monster/m7105/animation/a0001/bt_common/resident/monster.pap",
            "chara/monster/m7105/animation/a0001/bt_common/mon_sp/m7105/mon_sp006.pap",
            1.25f32,
        ),
    ];

    for (model, exp_v, exp_i, exp_bones, exp_eids, res_pap, sp_pap, scale) in cases {
        let bundle = store
            .ensure_model(model)
            .unwrap_or_else(|e| panic!("ensure_model({model:?}) failed: {e}"));
        let mesh = bundle.mdl.lod0_meshes.first().expect("LOD0 mesh");
        assert_eq!(mesh.vertices.len(), exp_v, "{model:?} vertex count");
        assert_eq!(mesh.indices.len(), exp_i, "{model:?} index count");
        assert_eq!(bundle.skeleton.bone_names.len(), exp_bones, "{model:?} skeleton bone count");
        assert_eq!(bundle.eid.entries.len(), exp_eids, "{model:?} EID entry count");
        assert_eq!(bundle.mtrl.shader_pack, "characterlegacy.shpk");
        assert!(bundle.mtrl.is_double_sided(), "{model:?} must be double-sided");
        assert!((bundle.mtrl.alpha_threshold - 0.5).abs() < 1e-4);
        assert_eq!(bundle.mtrl.color_set_rows.len(), 32);

        // Verify EID BPID=30 -> n_hara
        let eid30 = bundle.eid.find(30).expect("EID BPID 30");
        assert_eq!(eid30.bone_name, "n_hara");

        // Verify ColorSet HDR Emissive and _n.tex Blue cutout channel
        if model == CompanionModel::Seraph {
            let row12 = bundle.mtrl.color_set_rows[12];
            assert!(
                row12.emissive[1] > 1.0 && row12.emissive[2] > 1.0,
                "Seraph Row[12] HDR emissive must be > 1.0, got {:?}",
                row12.emissive
            );
            let (_, _, ref n_rgba) = bundle.tex_normal.mips[0];
            let cutout_px = n_rgba.chunks_exact(4).filter(|p| p[2] < 128).count();
            let ratio = cutout_px as f32 / (n_rgba.len() / 4) as f32;
            assert!(
                (0.03..=0.20).contains(&ratio),
                "Seraph _n.tex Blue cutout ratio expected ~6.6%, got {:.3}",
                ratio
            );
        }

        // Verify resident + cast PAP decode & track_to_bone skipping bone 0 (n_root)
        let pap_r = store.ensure_pap(res_pap).expect("decode resident pap");
        let idle = pap_r.clip(5, "cbbm_id0").expect("cbbm_id0 clip");
        assert_eq!(idle.track_to_bone.first().copied(), Some(1), "{model:?} track[0] must map to bone[1]");
        assert_eq!(idle.track_to_bone.len(), exp_bones - 1);

        let pap_s = store.ensure_pap(sp_pap).expect("decode skill pap");
        assert!(!pap_s.clips.is_empty(), "{model:?} skill pap empty");

        // Evaluate live animated skinning across multiple frames & verify clean finite bounding box
        let mut ctrl = CompanionPoseController::default();
        for &(clip_idx, clip_name, pap_p, t_sec) in &[
            (5u16, "cbbm_id0", res_pap, 0.0f32),
            (5u16, "cbbm_id0", res_pap, 0.75f32),
            (if model == CompanionModel::Seraph { 0 } else { 1 }, "cbbm_02f_lp0", res_pap, 1.0f32),
            (0u16, "", sp_pap, 0.5f32),
        ] {
            let state = CompanionRenderState {
                model,
                position: Vec3::new(2.0, 1.5, -1.5),
                orientation: Quat::IDENTITY,
                scale,
                alpha: 1.0,
                animation: CompanionAnimation {
                    phase: CompanionAnimationPhase::Idle,
                    pap_path: pap_p,
                    clip_index: clip_idx,
                    clip_name,
                    duration_sec: 2.0,
                    looping: true,
                },
                anim_time: t_sec,
                ambient_avfx: None,
            };
            let (b, pose) = ctrl.evaluate(&mut store, &state, 1.0 / 30.0).expect("evaluate pose");
            let mut bmin = Vec3::splat(f32::MAX);
            let mut bmax = Vec3::splat(f32::MIN);
            for v in &mesh.vertices {
                let mut wp = Vec3::ZERO;
                for k in 0..4 {
                    let w = v.bone_weights[k];
                    if w > 0.0 {
                        let m = pose.skin_world_mats[v.bone_indices[k] as usize];
                        wp += m.transform_point3(Vec3::from(v.position)) * w;
                    }
                }
                assert!(wp.is_finite(), "{model:?} non-finite skinned vertex at t={t_sec}");
                bmin = bmin.min(wp);
                bmax = bmax.max(wp);
            }
            let sz = bmax - bmin;
            assert!(
                sz.x > 0.15 && sz.x < 2.2 && sz.y > 0.30 && sz.y < 2.2 && sz.z > 0.10 && sz.z < 2.2,
                "{model:?} ({clip_name}@{t_sec}s) abnormal skinned bbox size={sz:?}"
            );
            let hara = resolve_companion_bpid_world(&b, pose.world_matrix, &pose.model_bone_mats, 30);
            let max_hara_off = if model == CompanionModel::Seraph { 1.4 } else { 0.8 };
            assert!(
                (hara - state.position).length() < max_hara_off,
                "{model:?} EID BPID=30 n_hara={hara:?} drifted from root {:?}",
                state.position
            );
        }
    }

    // Verify ALL Scholar companion skill & resident PAP files decode cleanly with 0 NaN/Inf.
    for pap_path in [
        "chara/monster/m7001/animation/a0001/bt_common/resident/monster.pap",
        "chara/monster/m7001/animation/a0001/bt_common/mon_sp/m7001/mon_sp001.pap",
        "chara/monster/m7001/animation/a0001/bt_common/mon_sp/m7001/mon_sp004.pap",
        "chara/monster/m7001/animation/a0001/bt_common/mon_sp/m7001/mon_sp010.pap",
        "chara/monster/m7001/animation/a0001/bt_common/mon_sp/m7001/mon_sp012.pap",
        "chara/monster/m7001/animation/a0001/bt_common/mon_sp/m7001/mon_sp013.pap",
        "chara/monster/m7105/animation/a0001/bt_common/resident/monster.pap",
        "chara/monster/m7105/animation/a0001/bt_common/mon_sp/m7105/mon_sp001.pap",
        "chara/monster/m7105/animation/a0001/bt_common/mon_sp/m7105/mon_sp004.pap",
        "chara/monster/m7105/animation/a0001/bt_common/mon_sp/m7105/mon_sp006.pap",
        "chara/monster/m7105/animation/a0001/bt_common/mon_sp/m7105/mon_sp007.pap",
    ] {
        let pap = store
            .ensure_pap(pap_path)
            .unwrap_or_else(|e| panic!("failed to decode '{pap_path}': {e}"));
        assert!(!pap.clips.is_empty(), "empty PAP '{pap_path}'");
    }
}

fn naive_affine_model_matrices(skel: &super::havok::ParsedSkeleton, pose: &[super::havok::BoneTrs]) -> Vec<glam::Mat4> {
    let n = skel.bone_names.len();
    let mut out = vec![glam::Mat4::IDENTITY; n];
    for i in 0..n {
        let local = pose.get(i).copied().unwrap_or(skel.reference_pose[i]).to_mat4();
        let p = skel.parent_indices[i];
        out[i] = if p >= 0 && (p as usize) < i { out[p as usize] * local } else { local };
    }
    out
}

fn skinned_bbox_size(
    bundle: &super::CompanionModelBundle,
    model_mats: &[glam::Mat4],
    world_scale: f32,
) -> (Vec3, Vec3, Vec3) {
    let world = glam::Mat4::from_scale(Vec3::new(-world_scale, world_scale, world_scale));
    let mut skin = [world; super::MAX_COMPANION_BONES];
    for (mi, &si) in bundle.mdl_to_skel_bone.iter().enumerate().take(super::MAX_COMPANION_BONES) {
        skin[mi] = world * model_mats[si] * bundle.skeleton.inverse_bind_mats[si];
    }
    let mesh = &bundle.mdl.lod0_meshes[0];
    let mut bmin = Vec3::splat(f32::MAX);
    let mut bmax = Vec3::splat(f32::MIN);
    for v in &mesh.vertices {
        let mut wp = Vec3::ZERO;
        for k in 0..4 {
            let w = v.bone_weights[k];
            if w > 0.0 {
                wp += skin[v.bone_indices[k] as usize].transform_point3(Vec3::from(v.position)) * w;
            }
        }
        assert!(wp.is_finite(), "non-finite skinned vertex");
        bmin = bmin.min(wp);
        bmax = bmax.max(wp);
    }
    (bmin, bmax, bmax - bmin)
}

#[test]
fn seraph_havok_non_inheriting_scale_restores_true_proportions_with_zero_fairy_regression() {
    let Some(mut store) = open_store() else {
        return;
    };
    let seraph = store.ensure_model(CompanionModel::Seraph).expect("Seraph bundle");
    let i_sebo = seraph.skeleton.bone_index("j_sebo").expect("j_sebo");
    let i_kubi = seraph.skeleton.bone_index("j_kubi").expect("j_kubi");

    let seraph_bind_mats = seraph.skeleton.compute_model_matrices(&seraph.skeleton.reference_pose);
    let (_, _, bind_sz) = skinned_bbox_size(&seraph, &seraph_bind_mats, 1.0);
    let expected_upright_world_h = bind_sz.y * 2.0 * 1.25;
    eprintln!(
        "SERAPH[bind]: raw_H={:.4}m | expected_upright(x2.0x1.25)={expected_upright_world_h:.3}m",
        bind_sz.y
    );
    assert!(
        (0.47..=0.53).contains(&bind_sz.y) && (1.20..=1.30).contains(&expected_upright_world_h),
        "Seraph bind height expected ~0.499m (upright world ~1.248m), got {:.4}m",
        bind_sz.y
    );

    let seraph_paps = [
        ("resident", "chara/monster/m7105/animation/a0001/bt_common/resident/monster.pap", 5u16, "cbbm_id0"),
        ("sp001", "chara/monster/m7105/animation/a0001/bt_common/mon_sp/m7105/mon_sp001.pap", 0, ""),
        ("sp004", "chara/monster/m7105/animation/a0001/bt_common/mon_sp/m7105/mon_sp004.pap", 0, ""),
        ("sp006", "chara/monster/m7105/animation/a0001/bt_common/mon_sp/m7105/mon_sp006.pap", 0, ""),
        ("sp007", "chara/monster/m7105/animation/a0001/bt_common/mon_sp/m7105/mon_sp007.pap", 0, ""),
    ];

    for (label, pap_path, clip_idx, clip_name) in seraph_paps {
        let pap = store.ensure_pap(pap_path).expect("Seraph pap");
        let clip = pap.clip(clip_idx, clip_name).expect("Seraph clip");
        let pose = clip.sample_pose(&seraph.skeleton, 0.25, true);

        let before_mats = naive_affine_model_matrices(&seraph.skeleton, &pose);
        let after_mats = seraph.skeleton.compute_model_matrices(&pose);

        let before_neck = (before_mats[i_kubi].w_axis.truncate() - before_mats[i_sebo].w_axis.truncate()).length();
        let after_neck = (after_mats[i_kubi].w_axis.truncate() - after_mats[i_sebo].w_axis.truncate()).length();
        let (_, before_max, before_sz) = skinned_bbox_size(&seraph, &before_mats, 1.25);
        let (after_min, after_max, after_sz) = skinned_bbox_size(&seraph, &after_mats, 1.25);

        eprintln!(
            "SERAPH[{label}]: j_sebo->j_kubi BEFORE={before_neck:.4}m AFTER={after_neck:.4}m | world_H BEFORE={:.3}m (topY={:.3}m) AFTER={:.3}m (topY={:.3}m, sz={:.3}x{:.3}x{:.3}m)",
            before_sz.y, before_max.y, after_sz.y, after_max.y, after_sz.x, after_sz.y, after_sz.z
        );

        assert!(
            before_neck > 0.24 && (0.115..=0.145).contains(&after_neck),
            "Seraph[{label}] j_sebo->j_kubi expected ~0.131m (before ~0.262m), got before={before_neck:.4} after={after_neck:.4}"
        );
        assert!(
            (before_neck / after_neck - 2.0).abs() < 0.02,
            "Seraph[{label}] expected exact 2.0x bone-spacing fix, got ratio={:.4}",
            before_neck / after_neck
        );
        assert!(
            before_sz.y > after_sz.y + 0.30 && (0.80..=1.40).contains(&after_sz.y),
            "Seraph[{label}] world height (x1.25) failed: before={:.3} after={:.3}",
            before_sz.y, after_sz.y
        );
        // Verify BPID=30 (n_hara) sits cleanly within the corrected torso Y span
        let world_m = glam::Mat4::from_scale(Vec3::new(-1.25, 1.25, 1.25));
        let bpid30 = resolve_companion_bpid_world(&seraph, world_m, &after_mats, 30);
        assert!(
            bpid30.y >= after_min.y - 0.15 && bpid30.y <= after_max.y + 0.15,
            "Seraph[{label}] BPID=30 {bpid30:?} outside corrected Y range [{:.3}, {:.3}]",
            after_min.y, after_max.y
        );
    }

    // Verify Eos & Selene zero regression (scale = 1.0, exact match with naive Mat4)
    for model in [CompanionModel::Eos, CompanionModel::Selene] {
        let bundle = store.ensure_model(model).expect("fairy bundle");
        let pap = store
            .ensure_pap("chara/monster/m7001/animation/a0001/bt_common/resident/monster.pap")
            .expect("m7001 resident pap");
        let clip = pap.clip(5, "cbbm_id0").expect("fairy cbbm_id0");
        let pose = clip.sample_pose(&bundle.skeleton, 0.25, true);
        let before_mats = naive_affine_model_matrices(&bundle.skeleton, &pose);
        let after_mats = bundle.skeleton.compute_model_matrices(&pose);
        let (_, _, b_sz) = skinned_bbox_size(&bundle, &before_mats, 1.0);
        let (_, _, a_sz) = skinned_bbox_size(&bundle, &after_mats, 1.0);
        eprintln!(
            "FAIRY[{model:?}]: BEFORE={:.3}x{:.3}x{:.3}m AFTER={:.3}x{:.3}x{:.3}m",
            b_sz.x, b_sz.y, b_sz.z, a_sz.x, a_sz.y, a_sz.z
        );
        assert!((a_sz - b_sz).length() < 1e-4, "{model:?} size regressed: {b_sz:?} -> {a_sz:?}");
        assert!(
            (0.35..=0.65).contains(&a_sz.x) && (0.45..=0.70).contains(&a_sz.y) && (0.20..=0.45).contains(&a_sz.z),
            "{model:?} unexpected bbox {a_sz:?}"
        );
    }
}

fn eval_companion_shader_srgb(
    d_srgb: Vec3,
    s_srgb: Vec3,
    cs_diff: Vec3,
    cs_spec: Vec3,
    cs_spec_w: f32,
    cs_spec_pow: f32,
    cs_emis: Vec3,
    world_n: Vec3,
    view_dir: Vec3,
    after: bool,
) -> [f32; 3] {
    let l_key = Vec3::new(0.42, 0.80, 0.42).normalize();
    let l_fill = Vec3::new(-0.55, 0.35, -0.75).normalize();
    let h = (l_key + view_dir).normalize();

    let d_lin = Vec3::new(
        d_srgb.x.max(0.0).powf(2.2),
        d_srgb.y.max(0.0).powf(2.2),
        d_srgb.z.max(0.0).powf(2.2),
    );
    let albedo = d_lin * cs_diff.max(Vec3::ZERO);
    let spec_col = Vec3::new(
        s_srgb.x.max(0.0).powf(2.2),
        s_srgb.y.max(0.0).powf(2.2),
        s_srgb.z.max(0.0).powf(2.2),
    ) * cs_spec.max(Vec3::ZERO);
    let spec_pow = (cs_spec_pow * 4.0).clamp(8.0, 64.0);

    let hemi_t = (world_n.y * 0.5 + 0.5).clamp(0.0, 1.0);
    let ndv = world_n.dot(view_dir).clamp(0.0, 1.0);
    let ndh = world_n.dot(h).clamp(0.0, 1.0);
    let emis = cs_emis.max(Vec3::ZERO);
    let emis_max = emis.x.max(emis.y).max(emis.z).clamp(0.0, 1.0);

    let mapped = if !after {
        let ambient = Vec3::new(0.28, 0.27, 0.32).lerp(Vec3::new(0.58, 0.60, 0.68), hemi_t);
        let wrap_key = ((world_n.dot(l_key) + 0.35) / 1.35).clamp(0.0, 1.0);
        let wrap_fill = ((world_n.dot(l_fill) + 0.30) / 1.30).clamp(0.0, 1.0);
        let diffuse_lit = albedo
            * (ambient
                + Vec3::new(0.95, 0.93, 0.88) * (wrap_key * 0.88)
                + Vec3::new(0.42, 0.48, 0.62) * (wrap_fill * 0.32));
        let spec_lit = spec_col * (ndh.powf(spec_pow) * (0.45 + 0.35 * cs_spec_w.clamp(0.0, 1.0)));
        let fresnel = (1.0 - ndv).powf(2.6);
        let emis_hdr = emis * (Vec3::splat(0.52) + Vec3::splat(0.48) * d_lin);
        let rim_tint = Vec3::new(0.75, 0.88, 1.0).lerp((emis + Vec3::splat(0.35)).clamp(Vec3::ZERO, Vec3::ONE), 0.65);
        let rim_lit = rim_tint * (fresnel * (0.24 + 0.38 * emis_max));
        let lin = diffuse_lit + spec_lit + emis_hdr + rim_lit;
        (lin * (Vec3::ONE + lin * 0.22)) / (Vec3::ONE + lin)
    } else {
        let ambient = Vec3::new(0.18, 0.19, 0.23).lerp(Vec3::new(0.36, 0.38, 0.43), hemi_t);
        let wrap_key = ((world_n.dot(l_key) + 0.20) / 1.20).clamp(0.0, 1.0);
        let wrap_fill = ((world_n.dot(l_fill) + 0.20) / 1.20).clamp(0.0, 1.0);
        let diffuse_lit = albedo
            * (ambient
                + Vec3::new(0.96, 0.94, 0.90) * (wrap_key * 0.68)
                + Vec3::new(0.45, 0.52, 0.68) * (wrap_fill * 0.20));
        let spec_lit = spec_col * (ndh.powf(spec_pow) * (0.35 + 0.25 * cs_spec_w.clamp(0.0, 1.0)));
        let fresnel = (1.0 - ndv).powf(3.0);
        let emis_hdr = emis * (Vec3::splat(0.38) * (Vec3::splat(0.45) + Vec3::splat(0.55) * d_lin));
        let rim_tint = Vec3::new(0.68, 0.84, 1.0).lerp((emis + Vec3::splat(0.25)).clamp(Vec3::ZERO, Vec3::ONE), 0.55);
        let rim_lit = rim_tint * (fresnel * (0.08 + 0.10 * emis_max));
        let lin = diffuse_lit + spec_lit + emis_hdr + rim_lit;
        lin / (Vec3::ONE + lin)
    };
    let c = mapped.clamp(Vec3::ZERO, Vec3::ONE);
    [
        c.x.powf(1.0 / 2.2) * 255.0,
        c.y.powf(1.0 / 2.2) * 255.0,
        c.z.powf(1.0 / 2.2) * 255.0,
    ]
}

fn sample_row_avg_texels(bundle: &super::CompanionModelBundle, target_row: usize) -> (Vec3, Vec3, usize) {
    let (_, _, ref d_rgba) = bundle.tex_diffuse.mips[0];
    let (_, _, ref s_rgba) = bundle.tex_specular.mips[0];
    let (_, _, ref n_rgba) = bundle.tex_normal.mips[0];
    let (_, _, ref id_rgba) = bundle.tex_id.mips[0];
    let n_px = (d_rgba.len() / 4).min(id_rgba.len() / 4).min(n_rgba.len() / 4).min(s_rgba.len() / 4);
    let mut sum_d = Vec3::ZERO;
    let mut sum_s = Vec3::ZERO;
    let mut cnt = 0usize;
    for i in 0..n_px {
        if n_rgba[i * 4 + 2] < 128 {
            continue;
        }
        let id_r = id_rgba[i * 4] as f32 / 255.0;
        let id_g = id_rgba[i * 4 + 1] as f32 / 255.0;
        let pair = ((id_r * (255.0 / 17.0) + 0.5).floor() as i32).clamp(0, 15) as usize;
        let dom_row = if id_g >= 0.5 { pair * 2 } else { pair * 2 + 1 };
        if dom_row == target_row {
            sum_d += Vec3::new(d_rgba[i * 4] as f32, d_rgba[i * 4 + 1] as f32, d_rgba[i * 4 + 2] as f32) / 255.0;
            sum_s += Vec3::new(s_rgba[i * 4] as f32, s_rgba[i * 4 + 1] as f32, s_rgba[i * 4 + 2] as f32) / 255.0;
            cnt += 1;
        }
    }
    if cnt == 0 {
        return (Vec3::splat(0.75), Vec3::splat(0.25), 0);
    }
    (sum_d / cnt as f32, sum_s / cnt as f32, cnt)
}

#[test]
fn companion_shader_hlsl_compiles_cleanly_and_fixes_seraph_overexposure() {
    super::renderer::verify_shader_compiles_without_warnings()
        .expect("companion_3d/shader.hlsl must compile with zero errors and zero warnings");

    let Some(mut store) = open_store() else {
        return;
    };
    let seraph = store.ensure_model(CompanionModel::Seraph).expect("Seraph bundle");
    let eos = store.ensure_model(CompanionModel::Eos).expect("Eos bundle");

    let l_key = Vec3::new(0.42, 0.80, 0.42).normalize();
    let n_lit = l_key;
    let n_shadow = Vec3::new(-0.42, -0.35, -0.84).normalize();
    let view = Vec3::new(0.25, 0.20, 0.95).normalize();

    let eval_row = |bundle: &super::CompanionModelBundle, row_idx: usize, n: Vec3, after: bool| {
        let (d_avg, s_avg, cnt) = sample_row_avg_texels(bundle, row_idx);
        let row = bundle.mtrl.color_set_rows[row_idx];
        let rgb = eval_companion_shader_srgb(
            d_avg,
            s_avg,
            Vec3::from(row.diffuse),
            Vec3::from(row.specular),
            row.gloss_scale,
            row.specular_power,
            Vec3::from(row.emissive),
            n,
            view,
            after,
        );
        (rgb, cnt)
    };

    let (r15_lit_b, r15_cnt) = eval_row(&seraph, 15, n_lit, false);
    let (r15_shd_b, _) = eval_row(&seraph, 15, n_shadow, false);
    let (r15_lit_a, _) = eval_row(&seraph, 15, n_lit, true);
    let (r15_shd_a, _) = eval_row(&seraph, 15, n_shadow, true);

    let (r14_lit_b, r14_cnt) = eval_row(&seraph, 14, n_lit, false);
    let (r14_shd_b, _) = eval_row(&seraph, 14, n_shadow, false);
    let (r14_lit_a, _) = eval_row(&seraph, 14, n_lit, true);
    let (r14_shd_a, _) = eval_row(&seraph, 14, n_shadow, true);

    let (r12_lit_b, r12_cnt) = eval_row(&seraph, 12, n_lit, false);
    let (r12_lit_a, _) = eval_row(&seraph, 12, n_lit, true);

    // Pick Eos's dominant non-black opaque ColorSet row from real _id.tex
    let eos_dom_row = (0..32)
        .max_by_key(|&r| sample_row_avg_texels(&eos, r).2)
        .unwrap_or(0);
    let (eos_lit_b, eos_cnt) = eval_row(&eos, eos_dom_row, n_lit, false);
    let (eos_shd_b, _) = eval_row(&eos, eos_dom_row, n_shadow, false);
    let (eos_lit_a, _) = eval_row(&eos, eos_dom_row, n_lit, true);
    let (eos_shd_a, _) = eval_row(&eos, eos_dom_row, n_shadow, true);

    eprintln!(
        "SHADER Seraph Row[15](skirt,px={r15_cnt}): lit BEFORE={r15_lit_b:.0?} AFTER={r15_lit_a:.0?} | shadow BEFORE={r15_shd_b:.0?} AFTER={r15_shd_a:.0?}"
    );
    eprintln!(
        "SHADER Seraph Row[14](limbs,px={r14_cnt}): lit BEFORE={r14_lit_b:.0?} AFTER={r14_lit_a:.0?} | shadow BEFORE={r14_shd_b:.0?} AFTER={r14_shd_a:.0?}"
    );
    eprintln!(
        "SHADER Seraph Row[12](wings,px={r12_cnt}): lit BEFORE={r12_lit_b:.0?} AFTER={r12_lit_a:.0?}"
    );
    eprintln!(
        "SHADER Eos    Row[{eos_dom_row}](main,px={eos_cnt}):  lit BEFORE={eos_lit_b:.0?} AFTER={eos_lit_a:.0?} | shadow BEFORE={eos_shd_b:.0?} AFTER={eos_shd_a:.0?}"
    );

    // Also evaluate bright grazing-edge pixels (high fresnel) where BEFORE blew out to 224..252 whitewash
    let view_graze = Vec3::new(-0.88, 0.35, -0.32).normalize();
    let r15_row = seraph.mtrl.color_set_rows[15];
    let r15_graze_b = eval_companion_shader_srgb(
        Vec3::splat(0.90),
        Vec3::splat(0.35),
        Vec3::from(r15_row.diffuse),
        Vec3::from(r15_row.specular),
        r15_row.gloss_scale,
        r15_row.specular_power,
        Vec3::from(r15_row.emissive),
        n_lit,
        view_graze,
        false,
    );
    let r15_graze_a = eval_companion_shader_srgb(
        Vec3::splat(0.90),
        Vec3::splat(0.35),
        Vec3::from(r15_row.diffuse),
        Vec3::from(r15_row.specular),
        r15_row.gloss_scale,
        r15_row.specular_power,
        Vec3::from(r15_row.emissive),
        n_lit,
        view_graze,
        true,
    );
    eprintln!(
        "SHADER Seraph Row[15](bright+rim): BEFORE={r15_graze_b:.0?} AFTER={r15_graze_a:.0?}"
    );

    assert!(r15_cnt > 100 && r14_cnt > 100 && r12_cnt > 100 && eos_cnt > 100);
    let luma = |c: [f32; 3]| 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    // Seraph skirt: before blew out toward dead-white; after restores crisp fold contrast & drops bright+rim below 205
    let r15_contrast_b = luma(r15_lit_b) - luma(r15_shd_b);
    let r15_contrast_a = luma(r15_lit_a) - luma(r15_shd_a);
    assert!(
        luma(r15_graze_b) > 220.0 && luma(r15_graze_a) < 200.0,
        "Seraph Row[15] bright+rim must drop out of 224..252 whitewash: before={r15_graze_b:.1?} after={r15_graze_a:.1?}"
    );
    assert!(
        luma(r15_lit_a) < luma(r15_lit_b) - 25.0 && r15_contrast_a > r15_contrast_b + 8.0 && r15_contrast_a >= 30.0,
        "Seraph Row[15] drapery contrast must improve cleanly: before_delta={r15_contrast_b:.1} after_delta={r15_contrast_a:.1}"
    );
    assert!(
        r15_shd_a[1] > r15_shd_a[0] && r15_shd_a[2] > r15_shd_a[0],
        "Seraph Row[15] cool cyan-blue shadow hue (G,B > R) must be preserved: {r15_shd_a:.1?}"
    );
    // Seraph limbs: no dead-white flat shading; shadow contrast doubles
    let r14_contrast_b = luma(r14_lit_b) - luma(r14_shd_b);
    let r14_contrast_a = luma(r14_lit_a) - luma(r14_shd_a);
    assert!(
        luma(r14_lit_a) < luma(r14_lit_b) - 25.0 && r14_contrast_a > r14_contrast_b * 2.0 && r14_contrast_a >= 22.0,
        "Seraph Row[14] limbs shading check failed: before_delta={r14_contrast_b:.1} after_delta={r14_contrast_a:.1}"
    );
    // Seraph wings: drops out of 240+ clipping while staying brighter than skirt with cyan-silver hue
    assert!(
        luma(r12_lit_b) > 235.0
            && luma(r12_lit_a) < 200.0
            && luma(r12_lit_a) > luma(r15_lit_a)
            && r12_lit_a[1] > r12_lit_a[0]
            && r12_lit_a[2] > r12_lit_a[0],
        "Seraph Row[12] wings must glow softly with cyan tint without clipping: before={r12_lit_b:.1?} after={r12_lit_a:.1?}"
    );
    // Eos: vibrant and well-shaded with stronger depth than before
    assert!(
        luma(eos_lit_a) >= 120.0
            && luma(eos_lit_a) <= 210.0
            && luma(eos_lit_a) - luma(eos_shd_a) >= 25.0,
        "Eos main shading out of sweet spot: lit={eos_lit_a:.1?} shd={eos_shd_a:.1?}"
    );
}
