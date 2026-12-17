//! Independent DX12 3D Skinned Companion Subsystem (Eos / Selene / Seraph).
//!
//! Reads native CN FFXIV `.mdl`, `.mtrl`, `.tex`, `.sklb`, `.eid`, and `.pap` directly from
//! local `SqPack` on demand (zero bundled copyright assets, zero external processes).

pub mod bridge;
pub mod havok;
pub mod mdl;
pub mod mtrl;
pub mod renderer;
mod transition;
#[cfg(test)]
mod fray_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod w13c_r2_tests;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use glam::{Mat4, Quat, Vec3, Vec4};
use ironworks::sqpack::{Install, SqPack};
use ironworks::Ironworks;

use crate::companion::{CompanionAnimation, CompanionModel, CompanionRenderState};
use crate::ffxiv_assets::normalize_ffxiv_root;
use crate::skeleton::{AnchorSource, AnchorTransform, BpidAnchorKind, PlayerSkeletonSnapshot};

use self::havok::{parse_eid, parse_pap, parse_sklb, BoneTrs, ParsedEid, ParsedPap, ParsedSkeleton};
use self::mdl::{parse_companion_mdl, ParsedCompanionMdl};
use self::mtrl::{decode_companion_tex, parse_companion_mtrl, DecodedCompanionTex, ParsedCompanionMtrl};

pub const MAX_COMPANION_BONES: usize = 128;
const CROSSFADE_DURATION_SEC: f32 = 0.16;

#[derive(Debug, Clone, Copy)]
pub struct CompanionAssetSpec {
    pub mdl_path: &'static str,
    pub mtrl_path: &'static str,
    pub sklb_path: &'static str,
    pub eid_path: &'static str,
}

pub fn asset_spec_for(model: CompanionModel) -> CompanionAssetSpec {
    match model {
        CompanionModel::Eos => CompanionAssetSpec {
            mdl_path: "chara/monster/m7001/obj/body/b0001/model/m7001b0001.mdl",
            mtrl_path: "chara/monster/m7001/obj/body/b0001/material/v0001/mt_m7001b0001_a.mtrl",
            sklb_path: "chara/monster/m7001/skeleton/base/b0001/skl_m7001b0001.sklb",
            eid_path: "chara/monster/m7001/skeleton/base/b0001/eid_m7001b0001.eid",
        },
        CompanionModel::Selene => CompanionAssetSpec {
            mdl_path: "chara/monster/m7001/obj/body/b0002/model/m7001b0002.mdl",
            mtrl_path: "chara/monster/m7001/obj/body/b0002/material/v0001/mt_m7001b0002_a.mtrl",
            sklb_path: "chara/monster/m7001/skeleton/base/b0001/skl_m7001b0001.sklb",
            eid_path: "chara/monster/m7001/skeleton/base/b0001/eid_m7001b0001.eid",
        },
        CompanionModel::Seraph => CompanionAssetSpec {
            mdl_path: "chara/monster/m7105/obj/body/b0001/model/m7105b0001.mdl",
            mtrl_path: "chara/monster/m7105/obj/body/b0001/material/v0001/mt_m7105b0001_a.mtrl",
            sklb_path: "chara/monster/m7105/skeleton/base/b0001/skl_m7105b0001.sklb",
            eid_path: "chara/monster/m7105/skeleton/base/b0001/eid_m7105b0001.eid",
        },
        CompanionModel::Fray => CompanionAssetSpec {
            mdl_path: "chara/equipment/e9174/model/c0101e9174_top.mdl",
            mtrl_path: "chara/equipment/e9174/material/v0001/mt_c0101e9174_top_a.mtrl",
            sklb_path: "chara/human/c0101/skeleton/base/b0001/skl_c0101b0001.sklb",
            eid_path: "chara/human/c0101/skeleton/base/b0001/eid_c0101b0001.eid",
        },
    }
}

pub fn fray_weapon_asset_spec() -> CompanionAssetSpec {
    CompanionAssetSpec {
        mdl_path: "chara/weapon/w1599/obj/body/b0001/model/w1599b0001.mdl",
        mtrl_path: "chara/weapon/w1599/obj/body/b0001/material/v0001/mt_w1599b0001_a.mtrl",
        sklb_path: "chara/weapon/w1599/skeleton/base/b0001/skl_w1599b0001.sklb",
        eid_path: "",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkinnedModel {
    Companion(CompanionModel),
    WingProp,
    FrayWeapon,
}

/// Decoded material & texture set for one submesh material slot.
#[derive(Clone)]
pub struct CompanionMaterialBundle {
    pub mtrl: ParsedCompanionMtrl,
    pub tex_diffuse: Arc<DecodedCompanionTex>,
    pub tex_normal: Arc<DecodedCompanionTex>,
    pub tex_specular: Arc<DecodedCompanionTex>,
    pub tex_id: Arc<DecodedCompanionTex>,
    /// True when `_d.tex` and `_s.tex` are pure zero-black with no emissive ColorSet rows
    /// (e.g. Fray Living Shadow armor `e9174_top_a` & blade `w1599b0001_a`).
    pub is_zero_albedo_shadow: bool,
    /// True when `_d.tex` and `_s.tex` are pure zero-black WITH HDR emissive ColorSet rows
    /// (e.g. Fray visor eyes `e9174_top_b` Row[2]).
    pub is_zero_albedo_emissive: bool,
}

/// Complete decoded CPU-side asset bundle for one companion form (loaded ONCE per model).
pub struct CompanionModelBundle {
    pub model: SkinnedModel,
    pub mdl: ParsedCompanionMdl,
    pub mtrl: ParsedCompanionMtrl,
    pub skeleton: ParsedSkeleton,
    pub eid: ParsedEid,
    /// Map `mdl_bone_idx -> skeleton_bone_idx` resolved by bone name.
    pub mdl_to_skel_bone: Vec<usize>,
    pub tex_diffuse: Arc<DecodedCompanionTex>,
    pub tex_normal: Arc<DecodedCompanionTex>,
    pub tex_specular: Arc<DecodedCompanionTex>,
    pub tex_id: Arc<DecodedCompanionTex>,
    /// Per-material decoded sets matching `mdl.material_names` (index 0 equals the primary fields).
    pub materials: Vec<CompanionMaterialBundle>,
}

/// Lazy read-only SqPack loader & cache for companion 3D models, skeletons, EIDs, and `.pap` clips.
pub struct Companion3dStore {
    ironworks: Arc<Ironworks>,
    transition: Option<(String, Option<transition::Attachment>)>,
    bundles: HashMap<SkinnedModel, Arc<CompanionModelBundle>>,
    paps: HashMap<String, Arc<ParsedPap>>,
}

impl Companion3dStore {
    pub fn open(ffxiv_root: &Path) -> Result<Self, String> {
        let root = normalize_ffxiv_root(ffxiv_root);
        if root.as_os_str().is_empty() || !root.join("game").join("sqpack").is_dir() {
            return Err(format!("FFXIV sqpack not found under {}", root.display()));
        }
        let ironworks = Arc::new(Ironworks::new().with_resource(SqPack::new(Install::at(&root))));
        Ok(Self {
            ironworks,
            transition: None,
            bundles: HashMap::new(),
            paps: HashMap::new(),
        })
    }

    pub fn ensure_model(&mut self, model: CompanionModel) -> Result<Arc<CompanionModelBundle>, String> {
        self.load_model(SkinnedModel::Companion(model), asset_spec_for(model))
    }

    pub fn ensure_fray_weapon(&mut self) -> Result<Arc<CompanionModelBundle>, String> {
        self.load_model(SkinnedModel::FrayWeapon, fray_weapon_asset_spec())
    }

    fn load_material(&self, mtrl_path: &str) -> Result<CompanionMaterialBundle, String> {
        let mtrl_raw = self
            .ironworks
            .file::<Vec<u8>>(mtrl_path)
            .map_err(|e| format!("SqPack read '{mtrl_path}': {e:?}"))?;
        let mtrl = parse_companion_mtrl(&mtrl_raw)?;

        let load_tex = |pred: &dyn Fn(&str) -> bool, label: &str| -> Result<Arc<DecodedCompanionTex>, String> {
            let path = mtrl
                .texture_paths
                .iter()
                .find(|p| pred(p))
                .ok_or_else(|| format!("missing texture '{label}' in {mtrl_path}"))?;
            let raw = self
                .ironworks
                .file::<Vec<u8>>(path)
                .map_err(|e| format!("SqPack read tex '{path}': {e:?}"))?;
            Ok(Arc::new(decode_companion_tex(path, &raw)?))
        };

        let tex_diffuse = load_tex(&|p| p.ends_with("_d.tex"), "_d.tex")?;
        let tex_normal = load_tex(&|p| p.ends_with("_n.tex"), "_n.tex")?;
        let tex_specular = load_tex(&|p| p.ends_with("_s.tex"), "_s.tex")?;
        let tex_id = load_tex(&|p| p.ends_with("_id.tex") || p.contains("/id_"), "_id.tex/id_*.tex")?;

        let max_rgb = |tex: &DecodedCompanionTex| -> u8 {
            tex.mips
                .first()
                .map(|(_, _, rgba)| {
                    rgba.chunks_exact(4)
                        .map(|px| px[0].max(px[1]).max(px[2]))
                        .max()
                        .unwrap_or(0)
                })
                .unwrap_or(0)
        };
        let has_emissive = mtrl
            .color_set_rows
            .iter()
            .any(|r| r.emissive[0] > 0.05 || r.emissive[1] > 0.05 || r.emissive[2] > 0.05);
        let is_zero_albedo_shadow =
            max_rgb(&tex_diffuse) <= 4 && max_rgb(&tex_specular) <= 4 && !has_emissive;
        let is_zero_albedo_emissive =
            max_rgb(&tex_diffuse) <= 4 && max_rgb(&tex_specular) <= 4 && has_emissive;

        Ok(CompanionMaterialBundle {
            mtrl,
            tex_diffuse,
            tex_normal,
            tex_specular,
            tex_id,
            is_zero_albedo_shadow,
            is_zero_albedo_emissive,
        })
    }

    fn load_model(&mut self, model: SkinnedModel, spec: CompanionAssetSpec) -> Result<Arc<CompanionModelBundle>, String> {
        if let Some(existing) = self.bundles.get(&model) {
            return Ok(Arc::clone(existing));
        }
        let mdl_raw = self
            .ironworks
            .file::<Vec<u8>>(spec.mdl_path)
            .map_err(|e| format!("SqPack read '{}': {e:?}", spec.mdl_path))?;
        let sklb_raw = self
            .ironworks
            .file::<Vec<u8>>(spec.sklb_path)
            .map_err(|e| format!("SqPack read '{}': {e:?}", spec.sklb_path))?;
        let eid = if spec.eid_path.is_empty() {
            ParsedEid { entries: Vec::new() }
        } else {
            let raw = self.ironworks.file::<Vec<u8>>(spec.eid_path)
                .map_err(|e| format!("SqPack read '{}': {e:?}", spec.eid_path))?;
            parse_eid(&raw)?
        };

        let mdl = parse_companion_mdl(&mdl_raw)?;
        let skeleton = parse_sklb(&sklb_raw)?;

        let mdl_to_skel_bone = mdl
            .bone_names
            .iter()
            .map(|bn| resolve_mdl_bone_index(&skeleton, bn))
            .collect();

        let primary_mat = self.load_material(spec.mtrl_path)?;
        let mtrl_dir = spec
            .mtrl_path
            .rsplit_once('/')
            .map(|(dir, _)| dir)
            .unwrap_or("");
        let mut materials = Vec::with_capacity(mdl.material_names.len().max(1));
        materials.push(primary_mat.clone());
        for mat_name in mdl.material_names.iter().skip(1) {
            let resolved = if mat_name.starts_with("chara/") {
                mat_name.clone()
            } else {
                format!("{mtrl_dir}/{}", mat_name.trim_start_matches('/'))
            };
            match self.load_material(&resolved) {
                Ok(mb) => materials.push(mb),
                Err(_) => materials.push(primary_mat.clone()),
            }
        }

        let bundle = Arc::new(CompanionModelBundle {
            model,
            mdl,
            mtrl: primary_mat.mtrl,
            skeleton,
            eid,
            mdl_to_skel_bone,
            tex_diffuse: primary_mat.tex_diffuse,
            tex_normal: primary_mat.tex_normal,
            tex_specular: primary_mat.tex_specular,
            tex_id: primary_mat.tex_id,
            materials,
        });
        self.bundles.insert(model, Arc::clone(&bundle));
        Ok(bundle)
    }

    pub fn ensure_pap(&mut self, pap_path: &str) -> Result<Arc<ParsedPap>, String> {
        if let Some(existing) = self.paps.get(pap_path) {
            return Ok(Arc::clone(existing));
        }
        let raw = self
            .ironworks
            .file::<Vec<u8>>(pap_path)
            .map_err(|e| format!("SqPack read pap '{pap_path}': {e:?}"))?;
        let pap = Arc::new(parse_pap(&raw)?);
        self.paps.insert(pap_path.to_string(), Arc::clone(&pap));
        Ok(pap)
    }
}

/// Real-time evaluated world-space companion skeleton, skinning palette & EID anchors.
#[derive(Clone)]
pub struct EvaluatedCompanionPose {
    pub model: CompanionModel,
    pub world_matrix: Mat4,
    pub forward: Vec3,
    pub model_bone_mats: Vec<Mat4>,
    pub skin_world_mats: [Mat4; MAX_COMPANION_BONES],
    /// Live world-space transform of `n_buki_r` right-hand weapon attachment bone (when present).
    pub right_weapon_world: Option<Mat4>,
    pub skeleton_snapshot: PlayerSkeletonSnapshot,
}

/// Stateful crossfading pose evaluator shared by 3D rendering AND companion-origin AVFX.
#[derive(Default)]
pub struct CompanionPoseController {
    last_model: Option<CompanionModel>,
    last_anim: Option<CompanionAnimation>,
    prev_pose: Vec<BoneTrs>,
    crossfade_elapsed: f32,
    latest_pose: Vec<BoneTrs>,
}

impl CompanionPoseController {
    pub fn reset(&mut self) {
        self.last_model = None;
        self.last_anim = None;
        self.prev_pose.clear();
        self.latest_pose.clear();
        self.crossfade_elapsed = CROSSFADE_DURATION_SEC;
    }

    /// Build FFXIV-RH -> Elden Ring-LH companion world matrix.
    ///
    /// `state.orientation` has local `+Z = forward`, `+Y = up`, and `+X = screen right` (LH).
    /// FFXIV `.mdl` / `.sklb` is right-handed with `+X = character left`, so mirroring local X
    /// aligns left/right wings with zero horizontal flip while `CullMode::None` + inverse-transpose
    /// normals preserve outward shading.
    #[inline]
    pub fn companion_world_matrix(state: &CompanionRenderState) -> Mat4 {
        let scale = state.scale.clamp(0.1, 4.0);
        let rot = if state.orientation.is_finite() && state.orientation.length_squared() > 1e-4 {
            state.orientation.normalize()
        } else {
            Quat::IDENTITY
        };
        Mat4::from_scale_rotation_translation(Vec3::splat(scale), rot, state.position)
            * Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0))
    }

    pub fn evaluate(
        &mut self,
        store: &mut Companion3dStore,
        state: &CompanionRenderState,
        dt: f32,
    ) -> Result<(Arc<CompanionModelBundle>, EvaluatedCompanionPose), String> {
        let bundle = store.ensure_model(state.model)?;
        let pap = store.ensure_pap(state.animation.pap_path).ok();
        let target_pose = pap
            .as_ref()
            .and_then(|p| p.clip(state.animation.clip_index, state.animation.clip_name))
            .map(|clip| clip.sample_pose(&bundle.skeleton, state.anim_time, state.animation.looping))
            .unwrap_or_else(|| bundle.skeleton.reference_pose.clone());

        let skeleton_changed = self.last_model.is_some_and(|m| {
            m != state.model
                && !matches!(
                    (m, state.model),
                    (CompanionModel::Eos, CompanionModel::Selene)
                        | (CompanionModel::Selene, CompanionModel::Eos)
                )
        });
        if skeleton_changed || self.latest_pose.len() != target_pose.len() {
            self.prev_pose.clear();
            self.crossfade_elapsed = CROSSFADE_DURATION_SEC;
        } else if self.last_anim != Some(state.animation) && !self.latest_pose.is_empty() {
            self.prev_pose = self.latest_pose.clone();
            self.crossfade_elapsed = 0.0;
        }
        self.last_model = Some(state.model);
        self.last_anim = Some(state.animation);

        let blended_pose = if !self.prev_pose.is_empty() && self.crossfade_elapsed < CROSSFADE_DURATION_SEC {
            self.crossfade_elapsed = (self.crossfade_elapsed + dt.max(0.0)).min(CROSSFADE_DURATION_SEC);
            let alpha = (self.crossfade_elapsed / CROSSFADE_DURATION_SEC).clamp(0.0, 1.0);
            self.prev_pose
                .iter()
                .zip(target_pose.iter())
                .map(|(a, b)| a.lerp(*b, alpha))
                .collect()
        } else {
            target_pose
        };
        self.latest_pose = blended_pose.clone();

        let world_matrix = Self::companion_world_matrix(state);
        let model_bone_mats = bundle.skeleton.compute_model_matrices(&blended_pose);

        let skin_world_mats = skin_palette(&bundle, world_matrix, &model_bone_mats);
        let right_weapon_world = bundle
            .skeleton
            .bone_index("n_buki_r")
            .and_then(|bi| model_bone_mats.get(bi))
            .map(|&bm| world_matrix * bm)
            .filter(|m| m.is_finite());

        let fwd = (state.orientation * Vec3::Z).normalize_or(Vec3::Z);
        let skeleton_snapshot =
            build_companion_skeleton_snapshot(&bundle, world_matrix, &model_bone_mats, state.position, fwd);

        Ok((
            bundle,
            EvaluatedCompanionPose {
                model: state.model,
                world_matrix,
                forward: fwd,
                model_bone_mats,
                skin_world_mats,
                right_weapon_world,
                skeleton_snapshot,
            },
        ))
    }
}

/// Build the world-space skinning palette for a rigid/bind-pose sub-weapon attached to `attach_world`
/// (e.g. `w1599b0001` mounted on Fray's live `n_buki_r` bone).
pub fn weapon_skin_palette(
    bundle: &CompanionModelBundle,
    attach_world: Mat4,
) -> [Mat4; MAX_COMPANION_BONES] {
    let bind_mats = bundle
        .skeleton
        .compute_model_matrices(&bundle.skeleton.reference_pose);
    skin_palette(bundle, attach_world, &bind_mats)
}

fn resolve_mdl_bone_index(skeleton: &ParsedSkeleton, bone_name: &str) -> usize {
    if let Some(idx) = skeleton.bone_index(bone_name) {
        return idx;
    }
    let fallback = if bone_name.starts_with("j_ex_met") || bone_name == "j_ago" {
        "j_kao"
    } else if bone_name.starts_with("j_ex_top") {
        "j_sebo_c"
    } else if bone_name.starts_with("j_ex_") {
        "j_kosi"
    } else {
        "n_root"
    };
    skeleton.bone_index(fallback).unwrap_or(0)
}

fn skin_palette(
    bundle: &CompanionModelBundle,
    world_matrix: Mat4,
    model_bone_mats: &[Mat4],
) -> [Mat4; MAX_COMPANION_BONES] {
    let mut skin_world_mats = [world_matrix; MAX_COMPANION_BONES];
    for (mdl_bi, &skel_bi) in bundle.mdl_to_skel_bone.iter().enumerate().take(MAX_COMPANION_BONES) {
        if let (Some(&bone_m), Some(&inv_bind)) = (
            model_bone_mats.get(skel_bi),
            bundle.skeleton.inverse_bind_mats.get(skel_bi),
        ) {
            skin_world_mats[mdl_bi] = world_matrix * bone_m * inv_bind;
        }
    }
    skin_world_mats
}

/// Resolve a companion's live world-space EID bind point (`BPID`) from its real-time animated bones.
pub fn resolve_companion_bpid_world(
    bundle: &CompanionModelBundle,
    world_matrix: Mat4,
    model_bone_mats: &[Mat4],
    bpid: u32,
) -> Vec3 {
    if let Some(entry) = bundle.eid.find(bpid) {
        if let Some(bi) = bundle.skeleton.bone_index(&entry.bone_name) {
            if let Some(&bm) = model_bone_mats.get(bi) {
                let p = (world_matrix * bm).transform_point3(entry.offset);
                if p.is_finite() {
                    return p;
                }
            }
        }
    }
    if bpid == 0 {
        return world_matrix.w_axis.truncate();
    }
    // Fallback to n_hara (bone 1) or root
    if let Some(&bm) = model_bone_mats.get(1).or_else(|| model_bone_mats.first()) {
        let p = (world_matrix * bm).transform_point3(Vec3::ZERO);
        if p.is_finite() {
            return p;
        }
    }
    world_matrix.w_axis.truncate()
}

/// Build a `PlayerSkeletonSnapshot` populated from the companion's real-time 3D bones & EID table,
/// so `AvfxPlayer` renders fairy/seraph casts, ambient sparkles (`vm0001.avfx`), and Aetherpact
/// tether origins (`BPID=30 n_hara`) directly on the live animated 3D companion body!
pub fn build_companion_skeleton_snapshot(
    bundle: &CompanionModelBundle,
    world_matrix: Mat4,
    model_bone_mats: &[Mat4],
    root_pos: Vec3,
    fwd: Vec3,
) -> PlayerSkeletonSnapshot {
    let mut snap = PlayerSkeletonSnapshot::from_root_pose(root_pos, fwd);
    let make_anchor = |pos: Vec3| -> AnchorTransform {
        let f = Vec3::new(fwd.x, 0.0, fwd.z).normalize_or(Vec3::Z);
        let right = Vec3::Y.cross(f).normalize_or(Vec3::X);
        let up = f.cross(right).normalize_or(Vec3::Y);
        let world = Mat4::from_cols(
            Vec4::new(right.x, right.y, right.z, 0.0),
            Vec4::new(up.x, up.y, up.z, 0.0),
            Vec4::new(f.x, f.y, f.z, 0.0),
            Vec4::new(pos.x, pos.y, pos.z, 1.0),
        );
        AnchorTransform {
            world_matrix: world,
            debug_axes: [right, up, f],
            position: pos,
            right,
            up,
            forward: f,
            source: AnchorSource::LiveBone,
        }
    };

    let p_root = resolve_companion_bpid_world(bundle, world_matrix, model_bone_mats, 0);
    let p_hara = resolve_companion_bpid_world(bundle, world_matrix, model_bone_mats, 30);
    let p_29 = resolve_companion_bpid_world(bundle, world_matrix, model_bone_mats, 29);
    let p_16 = resolve_companion_bpid_world(bundle, world_matrix, model_bone_mats, 16);
    let p_32 = resolve_companion_bpid_world(bundle, world_matrix, model_bone_mats, 32);
    let p_33 = resolve_companion_bpid_world(bundle, world_matrix, model_bone_mats, 33);
    // Prefer native EID BPID=25 (j_kao / j_kubi) -> live j_kao bone -> BPID=45 overhead fallback.
    let p_head = if bundle.eid.find(25).is_some() {
        resolve_companion_bpid_world(bundle, world_matrix, model_bone_mats, 25)
    } else if let Some(p_kao) = bundle
        .skeleton
        .bone_index("j_kao")
        .and_then(|bi| model_bone_mats.get(bi))
        .map(|&bm| (world_matrix * bm).transform_point3(Vec3::ZERO))
        .filter(|p| p.is_finite())
    {
        p_kao
    } else {
        resolve_companion_bpid_world(bundle, world_matrix, model_bone_mats, 45)
    };
    let head_right = {
        let f = Vec3::new(fwd.x, 0.0, fwd.z).normalize_or(Vec3::Z);
        Vec3::Y.cross(f).normalize_or(Vec3::X)
    };
    let p_reye = if bundle.eid.find(43).is_some() {
        resolve_companion_bpid_world(bundle, world_matrix, model_bone_mats, 43)
    } else {
        p_head + head_right * 0.0282
    };
    let p_leye = if bundle.eid.find(44).is_some() {
        resolve_companion_bpid_world(bundle, world_matrix, model_bone_mats, 44)
    } else {
        p_head - head_right * 0.0282
    };

    let (p_wep_hilt, p_wep_tip) = bundle
        .skeleton
        .bone_index("n_buki_r")
        .and_then(|bi| model_bone_mats.get(bi))
        .map(|&bm| {
            let wm = world_matrix * bm;
            let hilt = wm.transform_point3(Vec3::ZERO);
            let tip = wm.transform_point3(Vec3::new(0.0, 1.70, 0.0));
            if hilt.is_finite() && tip.is_finite() {
                (hilt, tip)
            } else {
                (p_32, p_32)
            }
        })
        .unwrap_or((p_32, p_32));

    snap.anchors[BpidAnchorKind::CharacterRoot.index()] = make_anchor(p_root);
    snap.anchors[BpidAnchorKind::TorsoCenter.index()] = make_anchor(p_29);
    snap.anchors[BpidAnchorKind::TorsoNoAnim.index()] = make_anchor(p_hara);
    snap.anchors[BpidAnchorKind::RightHand.index()] = make_anchor(p_16);
    snap.anchors[BpidAnchorKind::RightHandPalm.index()] = make_anchor(p_32);
    snap.anchors[BpidAnchorKind::LeftHand.index()] = make_anchor(p_33);
    snap.anchors[BpidAnchorKind::ChestHead.index()] = make_anchor(p_head);
    snap.anchors[BpidAnchorKind::RightEye.index()] = make_anchor(p_reye);
    snap.anchors[BpidAnchorKind::LeftEye.index()] = make_anchor(p_leye);
    snap.anchors[BpidAnchorKind::RightWeaponHilt.index()] = make_anchor(p_wep_hilt);
    snap.anchors[BpidAnchorKind::RightWeaponTip.index()] = make_anchor(p_wep_tip);
    snap.anchors[BpidAnchorKind::LeftWeaponOrSheath.index()] = make_anchor(p_33);
    snap.body_bone_count = bundle.skeleton.bone_names.len() as u32;
    snap.live_anchor_hits = 7;
    snap
}
