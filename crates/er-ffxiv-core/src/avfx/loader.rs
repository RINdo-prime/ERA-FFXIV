//! Runtime data-driven loader resolving FFXIV `Action -> ActionTimeline -> .tmb -> .avfx -> .tex`
//! directly from the user's local FFXIV SqPack via `ironworks`, with CPU-side decoded RGBA8 +
//! mipmap chain cache (zero assets committed or compiled into Rust source).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use ironworks::sqpack::{Install, SqPack};
use ironworks::Ironworks;

use crate::avfx::parser::{parse_avfx, AvfxDocument};
use crate::avfx::tmb::{load_tmb_with_sub_timelines, parse_tmb, TmbDocument, TmbVfxTrigger};
use crate::ffxiv_assets::{client_excel, decode_ffxiv_tex_bc7_mips, decode_ffxiv_tex_rgba8, normalize_ffxiv_root};

/// Decoded AVFX texture ready for one-time D3D12 upload (either RGBA8 mip chain or hardware BC7 blocks).
#[derive(Debug, Clone)]
pub struct DecodedAvfxTexture {
    pub path: String,
    pub format_code: u32,
    pub width: u32,
    pub height: u32,
    /// When true, `mips` contains raw 16-byte 4x4 `DXGI_FORMAT_BC7_UNORM` blocks (zero CPU decode).
    /// When false, `mips` contains tightly packed `DXGI_FORMAT_R8G8B8A8_UNORM` pixels.
    pub is_bc7: bool,
    /// True when the source `.atex` is BC1 (`0x3420`) with no 1-bit punch-through alpha pixels
    /// (every mip-0 texel has `A == 255`), so it carries no independent alpha channel.
    pub is_opaque_bc1: bool,
    /// True when `is_opaque_bc1` AND mip-0 has substantial near-black background (`>= 20%` texels
    /// with `max(r, g, b) <= 16` while `A == 255`), e.g. `aura_u02ah.atex` black-backed aura masks.
    pub opaque_bc1_has_dark_bg: bool,
    /// Mip levels starting from level 0 (`width x height`).
    pub mips: Vec<(u32, u32, Vec<u8>)>,
}

/// Generate a full RGBA8 alpha-weighted box-filter mipmap chain starting from level 0.
/// Weighting RGB by pixel alpha prevents `(0,0,0,0)` cutout backgrounds (e.g. BC1 punch-through
/// petals) from bleeding black into mip 1..N edges while remaining identical for opaque textures.
pub fn generate_rgba8_mip_chain(width: u32, height: u32, level0: Vec<u8>) -> Vec<(u32, u32, Vec<u8>)> {
    let mut mips = vec![(width, height, level0)];
    let mut cur_w = width;
    let mut cur_h = height;
    while cur_w > 1 || cur_h > 1 {
        let next_w = (cur_w / 2).max(1);
        let next_h = (cur_h / 2).max(1);
        let (_, _, ref prev) = *mips.last().unwrap();
        let mut next = vec![0u8; (next_w as usize) * (next_h as usize) * 4];
        for y in 0..next_h {
            for x in 0..next_w {
                let x0 = (x * 2).min(cur_w - 1) as usize;
                let x1 = (x * 2 + 1).min(cur_w - 1) as usize;
                let y0 = (y * 2).min(cur_h - 1) as usize;
                let y1 = (y * 2 + 1).min(cur_h - 1) as usize;
                let cw = cur_w as usize;
                let idxs = [
                    (y0 * cw + x0) * 4,
                    (y0 * cw + x1) * 4,
                    (y1 * cw + x0) * 4,
                    (y1 * cw + x1) * 4,
                ];
                let dst = ((y as usize) * (next_w as usize) + (x as usize)) * 4;
                let a_sum: u32 = idxs.iter().map(|&idx| prev[idx + 3] as u32).sum();
                next[dst + 3] = ((a_sum + 2) / 4) as u8;
                if a_sum > 0 {
                    for c in 0..3 {
                        let wsum: u32 = idxs
                            .iter()
                            .map(|&idx| (prev[idx + c] as u32) * (prev[idx + 3] as u32))
                            .sum();
                        next[dst + c] = ((wsum + a_sum / 2) / a_sum).min(255) as u8;
                    }
                } else {
                    for c in 0..3 {
                        let sum: u32 = idxs.iter().map(|&idx| prev[idx + c] as u32).sum();
                        next[dst + c] = ((sum + 2) / 4) as u8;
                    }
                }
            }
        }
        mips.push((next_w, next_h, next));
        cur_w = next_w;
        cur_h = next_h;
    }
    mips
}

#[derive(Debug, Clone)]
pub struct LoadedAvfxTrigger {
    pub trigger: TmbVfxTrigger,
    pub doc: Arc<AvfxDocument>,
    pub(crate) native_spell: bool,
}

impl LoadedAvfxTrigger {
    pub(crate) fn is_target_only(&self) -> bool {
        if self.trigger.actor_type == 2 {
            return true;
        }
        let has_target = self.doc.binders.iter().any(|b| b.source_bind_type == 1);
        has_target && (!self.native_spell || self.doc.binders.iter().all(|b| b.source_bind_type == 1))
    }
}

#[derive(Debug, Clone)]
pub struct LoadedSkillVfx {
    pub action_id: u32,
    pub action_name: String,
    pub timeline_id: u32,
    pub timeline_key: String,
    pub tmb_path: String,
    pub tmb: TmbDocument,
    pub avfx_triggers: Vec<LoadedAvfxTrigger>,
    pub unsupported_notes: Vec<String>,
}

/// Verified SqPack paths & decal parameters extracted at runtime from authentic FFXIV
/// `vfx/common/eff/ui_tgl001a_o.avfx` (luminous core) and `ui_tgl001b_o.avfx` (shadow underlay).
#[derive(Debug, Clone)]
pub struct TargetRingAssets {
    pub ring_glow_tex: String,
    pub ring_shadow_tex: String,
    pub front_arrow_glow_tex: String,
    pub front_arrow_shadow_tex: String,
    pub flank_arrow_glow_tex: String,
    pub flank_arrow_shadow_tex: String,
    pub ring_width: f32,
}

impl TargetRingAssets {
    pub const GLOW_AVFX_PATH: &'static str = "vfx/common/eff/ui_tgl001a_o.avfx";
    pub const SHADOW_AVFX_PATH: &'static str = "vfx/common/eff/ui_tgl001b_o.avfx";
}

/// Verified CN FFXIV SqPack Omen (ground AOE telegraph) assets extracted at runtime from
/// `Omen.exd` (`general_1bf` radial circle/fan/donut + `general02f` line/rect corridor).
///
/// Decoded ONCE into `AvfxAssetStore::tex_cache` and uploaded ONCE onto the shared D3D12
/// `GpuAvfxTexCache` (zero per-frame uploads, zero committed FFXIV binaries).
#[derive(Debug, Clone)]
pub struct OmenAssets {
    /// `vfx/omen/texture/msk_grd1bf.atex` (256x16 A8: uniform interior fill + crisp bright outer rim).
    pub radial_mask_tex: String,
    /// `vfx/omen/texture/msk_grd0f.atex` (16x256 A8: directional advancing cast-progress wave).
    pub wave_mask_tex: String,
    /// `vfx/omen/texture/squa_s001bf.atex` (128x128 A8: rectangular luminous outer border).
    pub rect_border_tex: String,
    /// `vfx/omen/texture/squa_s001df.atex` (128x128 BC1: rectangular body fill + outer rim).
    pub rect_body_tex: String,
    /// Authentic `general_1bf.avfx` `ptcl[1]` (AlphaBlend) orange-red interior RGBA at mid-life.
    pub body_color: [f32; 4],
    /// Authentic `general_1bf.avfx` `ptcl[2]` (Additive) golden-yellow luminous outer rim RGBA.
    pub rim_color: [f32; 4],
    /// Authentic `general_1bf.avfx` `ptcl[0]` (AlphaBlend) advancing radial pulse wave RGBA.
    pub wave_color: [f32; 4],
    /// Authentic `general02f.avfx` `ptcl[1]` (AlphaBlend) rectangular orange-red interior RGBA.
    pub rect_body_color: [f32; 4],
    /// Authentic `general02f.avfx` `ptcl[0]` (AlphaBlend) rectangular golden-yellow border RGBA.
    pub rect_rim_color: [f32; 4],
}

impl OmenAssets {
    pub const RADIAL_OMEN_EXD_ROW: u32 = 1;
    pub const RECT_OMEN_EXD_ROW: u32 = 2;
    pub const FALLBACK_RADIAL_AVFX: &'static str = "vfx/omen/eff/general_1bf.avfx";
    pub const FALLBACK_RECT_AVFX: &'static str = "vfx/omen/eff/general02f.avfx";
}

/// Startup prewarm summary across all 26 executable M2 Samurai skills.
#[derive(Debug, Clone, Default)]
pub struct AvfxPrewarmSummary {
    pub skills_loaded: usize,
    pub total_triggers: usize,
    pub unique_avfx_docs: usize,
    pub decoded_textures: usize,
    pub unsupported_notes: Vec<String>,
    pub failed_skills: Vec<(u32, String)>,
}

/// Runtime cache of parsed `.avfx` documents and decoded `.atex`/`.tex` textures,
/// backed by a single read-only `Ironworks` instance pointed at the local FFXIV install.
pub struct AvfxAssetStore {
    ironworks: Arc<Ironworks>,
    avfx_cache: HashMap<String, Arc<AvfxDocument>>,
    tex_cache: HashMap<String, Arc<DecodedAvfxTexture>>,
    skills: HashMap<u32, Arc<LoadedSkillVfx>>,
    tex_decode_count: u64,
}

/// Returns `true` for FFXIV cutscene/Limit Break camera-only AVFX tracks (`vfx/camera/*`).
///
/// These tracks drive FFXIV's internal camera rig and contain no world-space combat particles;
/// skipping them keeps Elden Ring's camera 100% hook-free and avoids wasted decodes.
fn path_cache_key(prefix: &str, primary: &str, secondary: Option<&str>) -> u32 {
    let mut h: u32 = 0x811C_9DC5;
    for s in [prefix, "|", primary, "|", secondary.unwrap_or("")] {
        for &b in s.as_bytes() {
            h ^= b as u32;
            h = h.wrapping_mul(0x0100_0193);
        }
    }
    0x8000_0000 | (h & 0x7FFF_FFFF)
}

#[inline]
pub fn is_camera_vfx_path(path: &str) -> bool {
    path.to_ascii_lowercase().starts_with("vfx/camera/")
}

impl AvfxAssetStore {
    pub fn open(ffxiv_path: &Path) -> Result<Self, String> {
        let root = normalize_ffxiv_root(ffxiv_path);
        if root.as_os_str().is_empty() || !root.join("game").join("sqpack").is_dir() {
            return Err(format!(
                "FFXIV game/sqpack directory not found under {}",
                root.display()
            ));
        }
        let ironworks = Arc::new(Ironworks::new().with_resource(SqPack::new(Install::at(&root))));
        Ok(Self {
            ironworks,
            avfx_cache: HashMap::new(),
            tex_cache: HashMap::new(),
            skills: HashMap::new(),
            tex_decode_count: 0,
        })
    }

    pub fn tex_decode_count(&self) -> u64 {
        self.tex_decode_count
    }

    pub fn cached_texture_count(&self) -> usize {
        self.tex_cache.len()
    }

    pub fn get_texture(&self, path: &str) -> Option<Arc<DecodedAvfxTexture>> {
        self.tex_cache.get(path).cloned()
    }

    pub fn all_textures(&self) -> impl Iterator<Item = (&String, &Arc<DecodedAvfxTexture>)> {
        self.tex_cache.iter()
    }

    pub fn get_skill(&self, action_id: u32) -> Option<Arc<LoadedSkillVfx>> {
        self.skills.get(&action_id).cloned()
    }

    /// Decode and cache a single `.tex`/`.atex` path ONCE. Repeated calls are O(1) cache hits.
    pub fn ensure_texture(&mut self, path: &str) -> Result<Arc<DecodedAvfxTexture>, String> {
        if let Some(existing) = self.tex_cache.get(path) {
            return Ok(Arc::clone(existing));
        }
        let raw = self
            .ironworks
            .file::<Vec<u8>>(path)
            .map_err(|e| format!("failed to read tex '{path}': {e:?}"))?;
        let is_bc7 = raw.len() >= 8 && u32::from_le_bytes(raw[4..8].try_into().unwrap()) == 0x6432;
        let decoded = if is_bc7 {
            let (width, height, format_code, mips) =
                decode_ffxiv_tex_bc7_mips(&raw).map_err(|e| format!("decode BC7 '{path}': {e}"))?;
            Arc::new(DecodedAvfxTexture {
                path: path.to_string(),
                format_code,
                width,
                height,
                is_bc7: true,
                is_opaque_bc1: false,
                opaque_bc1_has_dark_bg: false,
                mips,
            })
        } else {
            let (width, height, format_code, rgba) =
                decode_ffxiv_tex_rgba8(&raw).map_err(|e| format!("decode '{path}': {e}"))?;
            let (is_opaque_bc1, opaque_bc1_has_dark_bg) = if format_code == 0x3420 {
                let total = rgba.len() / 4;
                let mut all_opaque = total > 0;
                let mut dark_count = 0usize;
                for px in rgba.chunks_exact(4) {
                    if px[3] < 255 {
                        all_opaque = false;
                        break;
                    }
                    if px[0].max(px[1]).max(px[2]) <= 16 {
                        dark_count += 1;
                    }
                }
                (all_opaque, all_opaque && total > 0 && dark_count * 5 >= total)
            } else {
                (false, false)
            };
            let mips = generate_rgba8_mip_chain(width, height, rgba);
            Arc::new(DecodedAvfxTexture {
                path: path.to_string(),
                format_code,
                width,
                height,
                is_bc7: false,
                is_opaque_bc1,
                opaque_bc1_has_dark_bg,
                mips,
            })
        };
        self.tex_cache.insert(path.to_string(), Arc::clone(&decoded));
        self.tex_decode_count += 1;
        Ok(decoded)
    }

    /// Parse and cache a single `.avfx` path and ensure all its referenced `.atex` textures are decoded.
    pub fn ensure_avfx(&mut self, path: &str) -> Result<Arc<AvfxDocument>, String> {
        if let Some(existing) = self.avfx_cache.get(path) {
            return Ok(Arc::clone(existing));
        }
        let raw = self
            .ironworks
            .file::<Vec<u8>>(path)
            .map_err(|e| format!("failed to read avfx '{path}': {e:?}"))?;
        let doc = parse_avfx(&raw).map_err(|e| format!("parse '{path}': {e}"))?;
        for tex_path in &doc.textures {
            // Best-effort decode; individual missing/unsupported textures shouldn't abort the skill.
            let _ = self.ensure_texture(tex_path);
        }
        let arc = Arc::new(doc);
        self.avfx_cache.insert(path.to_string(), Arc::clone(&arc));
        Ok(arc)
    }

    /// Resolve `Action(action_id) -> ActionTimeline -> .tmb -> .avfx -> .atex` completely data-driven.
    /// Load a single standalone `.avfx` path into a synthetic `LoadedSkillVfx` (used by offline probes).
    pub fn load_standalone_avfx(&mut self, path: &str) -> Result<Arc<LoadedSkillVfx>, String> {
        let doc = self.ensure_avfx(path)?;
        let unsupported_notes = doc
            .unsupported_notes
            .iter()
            .map(|n| format!("{path}: {n}"))
            .collect();
        let trig = TmbVfxTrigger {
            entry_id: 0,
            time: 0,
            duration: 90,
            path: path.to_string(),
            bind_point_1: 0,
            bind_point_2: 0,
            scale: [1.0, 1.0, 1.0],
            rotation: [0.0, 0.0, 0.0],
            position: [0.0, 0.0, 0.0],
            actor_type: 1,
        };
        Ok(Arc::new(LoadedSkillVfx {
            action_id: 0,
            action_name: path.to_string(),
            timeline_id: 0,
            timeline_key: path.to_string(),
            tmb_path: String::new(),
            tmb: TmbDocument::default(),
            avfx_triggers: vec![LoadedAvfxTrigger {
                trigger: trig,
                doc,
                native_spell: true,
            }],
            unsupported_notes,
        }))
    }

    pub fn load_skill_by_action_id(&mut self, action_id: u32) -> Result<Arc<LoadedSkillVfx>, String> {
        self.load_action_vfx(action_id, false, None)
    }

    fn load_action_vfx(&mut self, action_id: u32, native_spell: bool, class_job: Option<u32>) -> Result<Arc<LoadedSkillVfx>, String> {
        if let Some(existing) = self.skills.get(&action_id) {
            return Ok(Arc::clone(existing));
        }

        let excel = client_excel(Arc::clone(&self.ironworks));
        let action_sheet = excel
            .sheet("Action")
            .map_err(|e| format!("Action sheet error: {e:?}"))?;
        let action_row = action_sheet
            .row(action_id)
            .map_err(|e| format!("Action row {action_id} error: {e:?}"))?;

        let action_name = action_row
            .field(0)
            .ok()
            .and_then(|f| f.into_string().ok())
            .and_then(|s| s.format().ok())
            .unwrap_or_else(|| format!("Action#{action_id}"));

        // Action column 7 is `AnimationEnd` (i16 referencing ActionTimeline).
        let timeline_id = action_row
            .field(7)
            .map_err(|e| format!("Action[{action_id}].col7 error: {e:?}"))?
            .into_i16()
            .map_err(|e| format!("Action[{action_id}].col7 not i16: {e:?}"))?;
        if timeline_id <= 0 {
            return Err(format!("Action {action_id} has invalid AnimationEnd timeline {timeline_id}"));
        }
        let timeline_id = timeline_id as u32;

        let tl_sheet = excel
            .sheet("ActionTimeline")
            .map_err(|e| format!("ActionTimeline sheet error: {e:?}"))?;
        let tl_row = tl_sheet
            .row(timeline_id)
            .map_err(|e| format!("ActionTimeline[{timeline_id}] error: {e:?}"))?;
        let timeline_key = tl_row
            .field(6)
            .map_err(|e| format!("ActionTimeline[{timeline_id}].col6 error: {e:?}"))?
            .into_string()
            .map_err(|e| format!("ActionTimeline[{timeline_id}].col6 not string: {e:?}"))?
            .format()
            .map_err(|e| format!("ActionTimeline[{timeline_id}].col6 format err: {e:?}"))?;

        let tmb_path = format!("chara/action/{timeline_key}.tmb");
        let read_tmb = |path: &str| {
            self.ironworks.file::<Vec<u8>>(path)
                .map_err(|e| format!("failed to read '{path}': {e:?}"))
        };
        let tmb = if native_spell {
            load_tmb_with_sub_timelines(&tmb_path, read_tmb, class_job)?
        } else {
            parse_tmb(&read_tmb(&tmb_path)?)?
        };

        let mut avfx_triggers = Vec::new();
        let mut unsupported_notes = Vec::new();
        for trig in &tmb.vfx_triggers {
            if is_camera_vfx_path(&trig.path) {
                continue;
            }
            // Load ALL referenced combat AVFXs data-driven!
            match self.ensure_avfx(&trig.path) {
                Ok(doc) => {
                    for note in &doc.unsupported_notes {
                        let full = format!("{}: {note}", trig.path);
                        if !unsupported_notes.contains(&full) {
                            unsupported_notes.push(full);
                        }
                    }
                    avfx_triggers.push(LoadedAvfxTrigger {
                        trigger: trig.clone(),
                        doc,
                        native_spell,
                    });
                }
                Err(e) => {
                    unsupported_notes.push(format!("load failed {}: {e}", trig.path));
                }
            }
        }

        // Action column 8 is `ActionTimelineHit` (u16): both melee AoE skills (Fuga 5271, Mangetsu 5272,
        // Oka 5273, Tenka Goken 5274) and caster spells/abilities (e.g. Moulinet 5277, Embolden 5280,
        // Magick Barrier 11865) store authentic target hit VFX in this dedicated hit timeline.
        // Load all valid non-generic hit timelines (`id > 0 && id != 1875`) generically for every
        // skill, deduplicating by `.avfx` path so already-loaded triggers are never duplicated.
        if let Some(hit_tl_id) = action_row
            .field(8)
            .ok()
            .and_then(|f| f.into_u16().ok())
            .map(u32::from)
            .filter(|&id| id > 0 && id != 1875)
        {
            if let Ok(hit_row) = tl_sheet.row(hit_tl_id) {
                if let Some(hit_key) = hit_row
                    .field(6)
                    .ok()
                    .and_then(|f| f.into_string().ok())
                    .and_then(|s| s.format().ok())
                {
                    let hit_tmb_path = format!("chara/action/{hit_key}.tmb");
                    if let Ok(hit_bytes) = self.ironworks.file::<Vec<u8>>(&hit_tmb_path) {
                        if let Ok(hit_tmb) = parse_tmb(&hit_bytes) {
                            for trig in &hit_tmb.vfx_triggers {
                                if is_camera_vfx_path(&trig.path)
                                    || avfx_triggers.iter().any(|t| t.trigger.path == trig.path)
                                {
                                    continue;
                                }
                                if let Ok(doc) = self.ensure_avfx(&trig.path) {
                                    for note in &doc.unsupported_notes {
                                        let full = format!("{}: {note}", trig.path);
                                        if !unsupported_notes.contains(&full) {
                                            unsupported_notes.push(full);
                                        }
                                    }
                                    let mut t_copy = trig.clone();
                                    t_copy.actor_type = 2; // Ensure treated as Target-bound hit VFX
                                    avfx_triggers.push(LoadedAvfxTrigger {
                                        trigger: t_copy,
                                        doc,
                                        native_spell,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }

        let skill = Arc::new(LoadedSkillVfx {
            action_id,
            action_name,
            timeline_id,
            timeline_key,
            tmb_path,
            tmb,
            avfx_triggers,
            unsupported_notes,
        });
        self.skills.insert(action_id, Arc::clone(&skill));
        Ok(skill)
    }

    /// Load and cache a standalone `.avfx` path directly (e.g. persistent ground field / status loop VFX).
    pub fn load_direct_avfx(
        &mut self,
        cache_action_id: u32,
        avfx_path: &str,
        label: &str,
    ) -> Result<Arc<LoadedSkillVfx>, String> {
        if let Some(existing) = self.skills.get(&cache_action_id) {
            return Ok(Arc::clone(existing));
        }
        let doc = self.ensure_avfx(avfx_path)?;
        let trig = TmbVfxTrigger {
            entry_id: 1,
            time: 0,
            duration: 45,
            actor_type: 1,
            bind_point_1: -1,
            bind_point_2: -1,
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
            path: avfx_path.to_string(),
        };
        let tmb = TmbDocument {
            duration_frames: 45,
            entry_count: 1,
            vfx_triggers: vec![trig.clone()],
            ..TmbDocument::default()
        };
        let unsupported_notes = doc
            .unsupported_notes
            .iter()
            .map(|n| format!("{avfx_path}: {n}"))
            .collect();
        let skill = Arc::new(LoadedSkillVfx {
            action_id: cache_action_id,
            action_name: label.to_string(),
            timeline_id: 0,
            timeline_key: avfx_path.to_string(),
            tmb_path: avfx_path.to_string(),
            tmb,
            avfx_triggers: vec![LoadedAvfxTrigger {
                trigger: trig,
                doc,
                native_spell: false,
            }],
            unsupported_notes,
        });
        self.skills.insert(cache_action_id, Arc::clone(&skill));
        Ok(skill)
    }

    /// Deterministically cache and load a standalone `.avfx` by SqPack path (O(1) repeat hits).
    pub fn load_cached_direct_avfx(&mut self, avfx_path: &str) -> Result<Arc<LoadedSkillVfx>, String> {
        let key = path_cache_key("avfx", avfx_path, None);
        if let Some(existing) = self.skills.get(&key) {
            return Ok(Arc::clone(existing));
        }
        let mut skill = (*self.load_standalone_avfx(avfx_path)?).clone();
        skill.action_id = key;
        let arc = Arc::new(skill);
        self.skills.insert(key, Arc::clone(&arc));
        Ok(arc)
    }

    /// Load and cache a `.tmb` (+ optional hit `.tmb`) directly by SqPack path (used by companion
    /// and status-transition VFX events without hardcoding any job skill IDs).
    pub fn load_tmb_skill(
        &mut self,
        release_tmb: &str,
        hit_tmb: Option<&str>,
        fallback_avfx_paths: &[&str],
    ) -> Result<Arc<LoadedSkillVfx>, String> {
        let key = path_cache_key("tmb", release_tmb, hit_tmb);
        if let Some(existing) = self.skills.get(&key) {
            return Ok(Arc::clone(existing));
        }
        let read_tmb = |path: &str| {
            self.ironworks
                .file::<Vec<u8>>(path)
                .map_err(|e| format!("failed to read '{path}': {e:?}"))
        };
        let tmb = load_tmb_with_sub_timelines(release_tmb, read_tmb, None).unwrap_or_default();
        let mut avfx_triggers = Vec::new();
        let mut unsupported_notes = Vec::new();
        for trig in &tmb.vfx_triggers {
            if is_camera_vfx_path(&trig.path) {
                continue;
            }
            if let Ok(doc) = self.ensure_avfx(&trig.path) {
                avfx_triggers.push(LoadedAvfxTrigger {
                    trigger: trig.clone(),
                    doc,
                    native_spell: true,
                });
            }
        }
        if let Some(hit_path) = hit_tmb {
            if let Ok(hit_bytes) = self.ironworks.file::<Vec<u8>>(hit_path) {
                if let Ok(hit_doc) = parse_tmb(&hit_bytes) {
                    for trig in &hit_doc.vfx_triggers {
                        if is_camera_vfx_path(&trig.path)
                            || avfx_triggers.iter().any(|t| t.trigger.path == trig.path)
                        {
                            continue;
                        }
                        if let Ok(doc) = self.ensure_avfx(&trig.path) {
                            let mut t_copy = trig.clone();
                            t_copy.actor_type = 2;
                            avfx_triggers.push(LoadedAvfxTrigger {
                                trigger: t_copy,
                                doc,
                                native_spell: true,
                            });
                        }
                    }
                }
            }
        }
        if avfx_triggers.is_empty() {
            for &path in fallback_avfx_paths {
                if let Ok(doc) = self.ensure_avfx(path) {
                    avfx_triggers.push(LoadedAvfxTrigger {
                        trigger: TmbVfxTrigger {
                            entry_id: 0,
                            time: 0,
                            duration: 60,
                            path: path.to_string(),
                            bind_point_1: -1,
                            bind_point_2: -1,
                            scale: [1.0; 3],
                            rotation: [0.0; 3],
                            position: [0.0; 3],
                            actor_type: 1,
                        },
                        doc,
                        native_spell: true,
                    });
                } else {
                    unsupported_notes.push(format!("fallback load failed: {path}"));
                }
            }
        }
        // Include release, hit and fallback documents in the same diagnostic.
        for trigger in &avfx_triggers {
            for note in &trigger.doc.unsupported_notes {
                let full = format!("{}: {note}", trigger.trigger.path);
                if !unsupported_notes.contains(&full) {
                    unsupported_notes.push(full);
                }
            }
        }
        let skill = Arc::new(LoadedSkillVfx {
            action_id: key,
            action_name: release_tmb.to_string(),
            timeline_id: 0,
            timeline_key: release_tmb.to_string(),
            tmb_path: release_tmb.to_string(),
            tmb,
            avfx_triggers,
            unsupported_notes,
        });
        self.skills.insert(key, Arc::clone(&skill));
        Ok(skill)
    }

    /// Resolve and cache an Iaijutsu Phase-1 cast-sheathe AVFX data-driven from
    /// `Action[source_action_id].col6 (ActionCastVFX) -> VFX -> .avfx -> .atex`.
    pub fn load_cast_vfx_for_action(
        &mut self,
        cache_action_id: u32,
        source_action_id: u32,
        label: &str,
    ) -> Result<Arc<LoadedSkillVfx>, String> {
        if let Some(existing) = self.skills.get(&cache_action_id) {
            return Ok(Arc::clone(existing));
        }

        let excel = client_excel(Arc::clone(&self.ironworks));
        let action_sheet = excel
            .sheet("Action")
            .map_err(|e| format!("Action sheet error: {e:?}"))?;
        let row = action_sheet
            .row(source_action_id)
            .map_err(|e| format!("Action[{source_action_id}] error: {e:?}"))?;
        let acv_id = row
            .field(6)
            .ok()
            .and_then(|f| match f {
                ironworks::excel::Field::U8(v) => Some(v as u32),
                ironworks::excel::Field::U16(v) => Some(v as u32),
                _ => None,
            })
            .ok_or_else(|| format!("Action[{source_action_id}].col6 (ActionCastVFX) missing"))?;
        let acv_sheet = excel
            .sheet("ActionCastVFX")
            .map_err(|e| format!("ActionCastVFX sheet error: {e:?}"))?;
        let vfx_id = acv_sheet
            .row(acv_id)
            .ok()
            .and_then(|r| r.field(0).ok())
            .and_then(|f| f.into_u16().ok())
            .ok_or_else(|| format!("ActionCastVFX[{acv_id}] missing VFX id"))? as u32;
        let vfx_sheet = excel
            .sheet("VFX")
            .map_err(|e| format!("VFX sheet error: {e:?}"))?;
        let loc = vfx_sheet
            .row(vfx_id)
            .ok()
            .and_then(|r| r.field(0).ok())
            .and_then(|f| f.into_string().ok())
            .and_then(|s| s.format().ok())
            .ok_or_else(|| format!("VFX[{vfx_id}] location missing"))?;

        let candidates = [
            format!("vfx/common/eff/{loc}.avfx"),
            format!("vfx/action/mgc_2kt_001/eff/{loc}.avfx"),
        ];
        let mut chosen: Option<(String, Arc<AvfxDocument>)> = None;
        let mut last_err = String::new();
        for p in candidates {
            match self.ensure_avfx(&p) {
                Ok(doc) => {
                    chosen = Some((p, doc));
                    break;
                }
                Err(e) => last_err = e,
            }
        }
        let (avfx_path, doc) = chosen.ok_or_else(|| format!("Iaijutsu CastVFX load failed: {last_err}"))?;

        let trig = TmbVfxTrigger {
            entry_id: 1,
            time: 0,
            duration: 45,
            actor_type: 1,
            bind_point_1: -1,
            bind_point_2: -1,
            position: [0.0; 3],
            rotation: [0.0; 3],
            scale: [1.0; 3],
            path: avfx_path.clone(),
        };
        let tmb = TmbDocument {
            duration_frames: 45,
            entry_count: 1,
            vfx_triggers: vec![trig.clone()],
            ..TmbDocument::default()
        };
        let unsupported_notes = doc
            .unsupported_notes
            .iter()
            .map(|n| format!("{avfx_path}: {n}"))
            .collect();
        let skill = Arc::new(LoadedSkillVfx {
            action_id: cache_action_id,
            action_name: label.to_string(),
            timeline_id: 5116,
            timeline_key: "battle/magic_sam_start".to_string(),
            tmb_path: avfx_path,
            tmb,
            avfx_triggers: vec![LoadedAvfxTrigger { trigger: trig, doc, native_spell: false }],
            unsupported_notes,
        });
        self.skills.insert(cache_action_id, Arc::clone(&skill));
        Ok(skill)
    }

    /// Resolve and cache a full caster cast-stance AVFX data-driven from BOTH
    /// `Action[source_action_id].col5 (ActionCastTimeline -> start TMB + VFX)` AND
    /// `Action[source_action_id].col6 (ActionCastVFX -> VFX)`, preserving exact native frame offsets
    /// (e.g. `magic_rdm_start.tmb` `cmrd_sbwep0h.avfx @ f8` + `cmrd_castx0h.avfx @ f0` + `cmat_ligct0c.avfx @ f0`).
    pub fn load_caster_cast_vfx_for_action(
        &mut self,
        cache_action_id: u32,
        source_action_id: u32,
        label: &str,
    ) -> Result<Arc<LoadedSkillVfx>, String> {
        if let Some(existing) = self.skills.get(&cache_action_id) {
            return Ok(Arc::clone(existing));
        }

        let excel = client_excel(Arc::clone(&self.ironworks));
        let action_sheet = excel
            .sheet("Action")
            .map_err(|e| format!("Action sheet error: {e:?}"))?;
        let row = action_sheet
            .row(source_action_id)
            .map_err(|e| format!("Action[{source_action_id}] error: {e:?}"))?;
        let vfx_sheet = excel
            .sheet("VFX")
            .map_err(|e| format!("VFX sheet error: {e:?}"))?;

        let mut avfx_triggers = Vec::new();
        let mut unsupported_notes = Vec::new();
        let mut seen_paths = Vec::<String>::new();
        let mut timeline_id = 0u32;
        let mut timeline_key = String::new();
        let mut duration_frames = 60u16;

        let push_common_vfx = |store: &mut Self,
                               path: String,
                               time: u16,
                               avfx_triggers: &mut Vec<LoadedAvfxTrigger>,
                               unsupported_notes: &mut Vec<String>,
                               seen_paths: &mut Vec<String>| {
            if seen_paths.iter().any(|p| p == &path) {
                return;
            }
            if let Ok(doc) = store.ensure_avfx(&path) {
                for note in &doc.unsupported_notes {
                    let full = format!("{path}: {note}");
                    if !unsupported_notes.contains(&full) {
                        unsupported_notes.push(full);
                    }
                }
                let trig = TmbVfxTrigger {
                    entry_id: (avfx_triggers.len() + 1) as u16,
                    time,
                    duration: 60,
                    actor_type: 1,
                    bind_point_1: -1,
                    bind_point_2: -1,
                    position: [0.0; 3],
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                    path: path.clone(),
                };
                avfx_triggers.push(LoadedAvfxTrigger { trigger: trig, doc, native_spell: true });
                seen_paths.push(path);
            }
        };

        // Sheet VFX and TMB VFX have independent mounts. Keep each TMB entry's bind points
        // on that entry, while sheet VFX resolve the bind points declared by their own AVFX.
        if let Some(act_id) = row.field(5).ok().and_then(|f| match f {
            ironworks::excel::Field::U8(v) => Some(v as u32),
            ironworks::excel::Field::U16(v) => Some(v as u32),
            _ => None,
        }) {
            if act_id > 0 {
                if let Ok(act_row) = excel.sheet("ActionCastTimeline").and_then(|s| s.row(act_id)) {
                    let mut start_tmb_triggers: Vec<TmbVfxTrigger> = Vec::new();
                    if let Some(tl_id) = act_row.field(0).ok().and_then(|f| match f {
                        ironworks::excel::Field::U16(v) => Some(u32::from(v)),
                        ironworks::excel::Field::I16(v) if v > 0 => Some(v as u32),
                        _ => None,
                    }) {
                        timeline_id = tl_id;
                        if let Ok(tl_row) = excel.sheet("ActionTimeline").and_then(|s| s.row(tl_id)) {
                            if let Some(key) = tl_row
                                .field(6)
                                .ok()
                                .and_then(|f| f.into_string().ok())
                                .and_then(|s| s.format().ok())
                            {
                                timeline_key = key.clone();
                                let tmb_path = format!("chara/action/{key}.tmb");
                                if let Ok(tmb_bytes) = self.ironworks.file::<Vec<u8>>(&tmb_path) {
                                    if let Ok(tmb) = parse_tmb(&tmb_bytes) {
                                        duration_frames = duration_frames.max(tmb.duration_frames);
                                        start_tmb_triggers = tmb.vfx_triggers;
                                    }
                                }
                            }
                        }
                    }
                    if let Some(vfx_id) = act_row.field(1).ok().and_then(|f| f.into_u16().ok()).filter(|&v| v > 0) {
                        if let Some(loc) = vfx_sheet
                            .row(u32::from(vfx_id))
                            .ok()
                            .and_then(|r| r.field(0).ok())
                            .and_then(|f| f.into_string().ok())
                            .and_then(|s| s.format().ok())
                        {
                            push_common_vfx(
                                self,
                                format!("vfx/common/eff/{loc}.avfx"),
                                0,
                                &mut avfx_triggers,
                                &mut unsupported_notes,
                                &mut seen_paths,
                            );
                        }
                    }
                    for trig in &start_tmb_triggers {
                        if is_camera_vfx_path(&trig.path)
                            || seen_paths.iter().any(|p| p == &trig.path)
                        {
                            continue;
                        }
                        if let Ok(doc) = self.ensure_avfx(&trig.path) {
                            for note in &doc.unsupported_notes {
                                let full = format!("{}: {note}", trig.path);
                                if !unsupported_notes.contains(&full) {
                                    unsupported_notes.push(full);
                                }
                            }
                            avfx_triggers.push(LoadedAvfxTrigger {
                                trigger: trig.clone(),
                                doc,
                                native_spell: true,
                            });
                            seen_paths.push(trig.path.clone());
                        }
                    }
                }
            }
        }

        // 2. ActionCastVFX (col 6): elemental cast aura
        if let Some(acv_id) = row.field(6).ok().and_then(|f| match f {
            ironworks::excel::Field::U8(v) => Some(v as u32),
            ironworks::excel::Field::U16(v) => Some(v as u32),
            _ => None,
        }) {
            if acv_id > 0 {
                if let Some(vfx_id) = excel
                    .sheet("ActionCastVFX")
                    .ok()
                    .and_then(|s| s.row(acv_id).ok())
                    .and_then(|r| r.field(0).ok())
                    .and_then(|f| f.into_u16().ok())
                    .filter(|&v| v > 0)
                {
                    if let Some(loc) = vfx_sheet
                        .row(u32::from(vfx_id))
                        .ok()
                        .and_then(|r| r.field(0).ok())
                        .and_then(|f| f.into_string().ok())
                        .and_then(|s| s.format().ok())
                    {
                        push_common_vfx(
                            self,
                            format!("vfx/common/eff/{loc}.avfx"),
                            0,
                            &mut avfx_triggers,
                            &mut unsupported_notes,
                            &mut seen_paths,
                        );
                    }
                }
            }
        }

        if avfx_triggers.is_empty() {
            return Err(format!(
                "Caster CastVFX load failed: no cast AVFX found for Action {source_action_id}"
            ));
        }

        let tmb = TmbDocument {
            duration_frames,
            entry_count: avfx_triggers.len() as u32,
            vfx_triggers: avfx_triggers.iter().map(|t| t.trigger.clone()).collect(),
            ..TmbDocument::default()
        };
        let tmb_path = avfx_triggers[0].trigger.path.clone();
        let skill = Arc::new(LoadedSkillVfx {
            action_id: cache_action_id,
            action_name: label.to_string(),
            timeline_id,
            timeline_key,
            tmb_path,
            tmb,
            avfx_triggers,
            unsupported_notes,
        });
        self.skills.insert(cache_action_id, Arc::clone(&skill));
        Ok(skill)
    }

    /// Preload a caster job's action IDs plus full cast-stance AVFX entries (`ActionCastTimeline` + `ActionCastVFX`).
    pub fn preload_caster_skills(
        &mut self,
        action_ids: &[u32],
        cast_vfx_entries: &[(u32, u32, &str)],
        class_job: Option<u32>,
    ) -> AvfxPrewarmSummary {
        let mut summary = self.preload_action_vfx(action_ids, true, class_job);
        for &(cache_id, src_id, label) in cast_vfx_entries {
            match self.load_caster_cast_vfx_for_action(cache_id, src_id, label) {
                Ok(cast_skill) => {
                    summary.total_triggers += cast_skill.avfx_triggers.len();
                    for note in &cast_skill.unsupported_notes {
                        if !summary.unsupported_notes.contains(note) {
                            summary.unsupported_notes.push(note.clone());
                        }
                    }
                }
                Err(e) => {
                    summary.failed_skills.push((cache_id, e));
                }
            }
        }
        summary.unique_avfx_docs = self.avfx_cache.len();
        summary.decoded_textures = self.tex_cache.len();
        summary
    }

    /// Preload and cache a job-supplied list of action IDs and optional `(cache_id, source_action_id, label)`
    /// cast-VFX entries ONCE (zero runtime uploads after prewarm).
    pub fn preload_skills(
        &mut self,
        action_ids: &[u32],
        cast_vfx_entries: &[(u32, u32, &str)],
    ) -> AvfxPrewarmSummary {
        let mut summary = self.preload_action_vfx(action_ids, false, None);
        for &(cache_id, src_id, label) in cast_vfx_entries {
            match self.load_cast_vfx_for_action(cache_id, src_id, label) {
                Ok(cast_skill) => {
                    summary.total_triggers += cast_skill.avfx_triggers.len();
                    for note in &cast_skill.unsupported_notes {
                        if !summary.unsupported_notes.contains(note) {
                            summary.unsupported_notes.push(note.clone());
                        }
                    }
                }
                Err(e) => {
                    summary.failed_skills.push((cache_id, e));
                }
            }
        }
        summary.unique_avfx_docs = self.avfx_cache.len();
        summary.decoded_textures = self.tex_cache.len();
        summary
    }

    fn preload_action_vfx(&mut self, action_ids: &[u32], native_spell: bool, class_job: Option<u32>) -> AvfxPrewarmSummary {
        let mut summary = AvfxPrewarmSummary::default();
        for &action_id in action_ids {
            match self.load_action_vfx(action_id, native_spell, class_job) {
                Ok(skill) => {
                    summary.skills_loaded += 1;
                    summary.total_triggers += skill.avfx_triggers.len();
                    for note in &skill.unsupported_notes {
                        if !summary.unsupported_notes.contains(note) {
                            summary.unsupported_notes.push(note.clone());
                        }
                    }
                }
                Err(e) => summary.failed_skills.push((action_id, e)),
            }
        }
        summary
    }

    /// Data-driven runtime loader for authentic FFXIV ground Target Ring assets (`W06a-R1` Gate a).
    ///
    /// Parses `vfx/common/eff/ui_tgl001a_o.avfx` (luminous double ring + front spearhead + flank
    /// chevrons) and `vfx/common/eff/ui_tgl001b_o.avfx` (soft drop-shadow underlay) directly from
    /// the local CN FFXIV SqPack, extracting exact `.atex` texture paths & `DecalRing` width and
    /// decoding all 6 textures ONCE into `self.tex_cache` (zero per-frame re-uploads).
    pub fn preload_target_ring_assets(&mut self) -> Result<TargetRingAssets, String> {
        use crate::avfx::parser::ParticleVariety;

        let glow_doc = self.ensure_avfx(TargetRingAssets::GLOW_AVFX_PATH)?;
        let shadow_doc = self.ensure_avfx(TargetRingAssets::SHADOW_AVFX_PATH)?;

        let tex_of = |doc: &AvfxDocument, p_idx: usize| -> Option<String> {
            let p = doc.particles.get(p_idx)?;
            let ti = *p.tc1.tex_indices.first()? as usize;
            doc.textures.get(ti).cloned()
        };

        let ring_glow_p = glow_doc
            .particles
            .iter()
            .position(|p| p.variety == ParticleVariety::DecalRing)
            .ok_or_else(|| "ui_tgl001a_o.avfx missing DecalRing particle".to_string())?;
        let ring_width = glow_doc.particles[ring_glow_p]
            .decal_ring
            .as_ref()
            .map(|dr| dr.width.evaluate(0.0, 0.25))
            .unwrap_or(0.25)
            .clamp(0.08, 0.50);
        let ring_glow_tex = tex_of(&glow_doc, ring_glow_p)
            .ok_or_else(|| "ui_tgl001a_o.avfx DecalRing missing texture".to_string())?;

        let glow_decals: Vec<String> = glow_doc
            .particles
            .iter()
            .enumerate()
            .filter(|(_, p)| p.variety == ParticleVariety::Decal)
            .filter_map(|(idx, _)| tex_of(&glow_doc, idx))
            .collect();
        let front_arrow_glow_tex = glow_decals
            .first()
            .cloned()
            .ok_or_else(|| "ui_tgl001a_o.avfx missing front arrow Decal texture".to_string())?;
        let flank_arrow_glow_tex = glow_decals
            .iter()
            .find(|p| *p != &front_arrow_glow_tex)
            .cloned()
            .ok_or_else(|| "ui_tgl001a_o.avfx missing flank chevron Decal texture".to_string())?;

        let ring_shadow_p = shadow_doc
            .particles
            .iter()
            .position(|p| p.variety == ParticleVariety::DecalRing)
            .ok_or_else(|| "ui_tgl001b_o.avfx missing DecalRing particle".to_string())?;
        let ring_shadow_tex = tex_of(&shadow_doc, ring_shadow_p)
            .ok_or_else(|| "ui_tgl001b_o.avfx DecalRing missing texture".to_string())?;

        let shadow_decals: Vec<String> = shadow_doc
            .particles
            .iter()
            .enumerate()
            .filter(|(_, p)| p.variety == ParticleVariety::Decal)
            .filter_map(|(idx, _)| tex_of(&shadow_doc, idx))
            .collect();
        let front_arrow_shadow_tex = shadow_decals
            .first()
            .cloned()
            .ok_or_else(|| "ui_tgl001b_o.avfx missing front arrow shadow Decal texture".to_string())?;
        let flank_arrow_shadow_tex = shadow_decals
            .iter()
            .find(|p| *p != &front_arrow_shadow_tex)
            .cloned()
            .ok_or_else(|| "ui_tgl001b_o.avfx missing flank chevron shadow Decal texture".to_string())?;

        for tex_path in [
            &ring_glow_tex,
            &ring_shadow_tex,
            &front_arrow_glow_tex,
            &front_arrow_shadow_tex,
            &flank_arrow_glow_tex,
            &flank_arrow_shadow_tex,
        ] {
            self.ensure_texture(tex_path)?;
        }

        Ok(TargetRingAssets {
            ring_glow_tex,
            ring_shadow_tex,
            front_arrow_glow_tex,
            front_arrow_shadow_tex,
            flank_arrow_glow_tex,
            flank_arrow_shadow_tex,
            ring_width,
        })
    }

    /// Data-driven runtime loader for authentic CN FFXIV ground Omen AOE warning assets (`W06b` Gate a).
    ///
    /// Reads `Omen.exd` rows `1` (`general_1bf` circle/fan/donut) & `2` (`general02f` line/rectangle),
    /// parses their `.avfx` particle layers for authentic texture paths and HDR orange-gold palettes,
    /// and decodes all 4 `.atex` textures ONCE into `self.tex_cache` (zero per-frame re-uploads).
    pub fn preload_omen_assets(&mut self) -> Result<OmenAssets, String> {
        let excel = client_excel(Arc::clone(&self.ironworks));

        let resolve_omen_avfx = |row_id: u32, fallback: &str| -> String {
            excel
                .sheet("Omen")
                .ok()
                .and_then(|s| s.row(row_id).ok())
                .and_then(|r| r.field(0).ok())
                .and_then(|f| f.into_string().ok())
                .and_then(|s| s.format().ok())
                .filter(|s| !s.trim().is_empty())
                .map(|stem| format!("vfx/omen/eff/{}.avfx", stem.trim()))
                .unwrap_or_else(|| fallback.to_string())
        };

        let radial_avfx_path =
            resolve_omen_avfx(OmenAssets::RADIAL_OMEN_EXD_ROW, OmenAssets::FALLBACK_RADIAL_AVFX);
        let rect_avfx_path =
            resolve_omen_avfx(OmenAssets::RECT_OMEN_EXD_ROW, OmenAssets::FALLBACK_RECT_AVFX);

        let radial_doc = self.ensure_avfx(&radial_avfx_path)?;
        let rect_doc = self.ensure_avfx(&rect_avfx_path)?;

        let tex_of = |doc: &AvfxDocument, p_idx: usize| -> Option<String> {
            let p = doc.particles.get(p_idx)?;
            let ti = *p.tc1.tex_indices.first()? as usize;
            doc.textures.get(ti).cloned()
        };

        // `general_1bf.avfx` (3 DecalRing layers sharing `msk_grd1bf.atex`):
        // - ptcl[0]: advancing radial pulse wave (AlphaBlend)
        // - ptcl[1]: orange-red body fill + edge gradient (AlphaBlend)
        // - ptcl[2]: crisp luminous golden-yellow outer rim (Additive)
        let radial_mask_tex = tex_of(&radial_doc, 1)
            .or_else(|| radial_doc.textures.first().cloned())
            .ok_or_else(|| format!("{radial_avfx_path} missing radial mask texture"))?;

        let wave_color = radial_doc
            .particles
            .first()
            .map(|p| p.color.evaluate(15.0))
            .unwrap_or([1.20, 0.574, 0.330, 0.60]);
        let body_color = radial_doc
            .particles
            .get(1)
            .map(|p| p.color.evaluate(15.0))
            .unwrap_or([1.20, 0.514, 0.134, 0.635]);
        let rim_color = radial_doc
            .particles
            .get(2)
            .map(|p| p.color.evaluate(15.0))
            .unwrap_or([1.20, 1.107, 0.522, 0.502]);

        // `general02f.avfx` (3 Decal layers):
        // - ptcl[0]: golden-yellow rectangular border (`squa_s001bf.atex`)
        // - ptcl[1]: deep orange-red rectangular body (`squa_s001df.atex`)
        // - ptcl[2]: directional advancing cast wave (`msk_grd0f.atex`)
        let rect_border_tex = tex_of(&rect_doc, 0)
            .ok_or_else(|| format!("{rect_avfx_path} missing rect border texture"))?;
        let rect_body_tex = tex_of(&rect_doc, 1)
            .ok_or_else(|| format!("{rect_avfx_path} missing rect body texture"))?;
        let wave_mask_tex = tex_of(&rect_doc, 2)
            .ok_or_else(|| format!("{rect_avfx_path} missing wave mask texture"))?;

        let rect_rim_color = rect_doc
            .particles
            .first()
            .map(|p| p.color.evaluate(15.0))
            .unwrap_or([2.16, 1.969, 1.048, 0.549]);
        let rect_body_color = rect_doc
            .particles
            .get(1)
            .map(|p| p.color.evaluate(15.0))
            .unwrap_or([2.10, 0.071, 0.070, 0.455]);

        for tex_path in [
            &radial_mask_tex,
            &wave_mask_tex,
            &rect_border_tex,
            &rect_body_tex,
        ] {
            self.ensure_texture(tex_path)?;
        }

        Ok(OmenAssets {
            radial_mask_tex,
            wave_mask_tex,
            rect_border_tex,
            rect_body_tex,
            body_color,
            rim_color,
            wave_color,
            rect_body_color,
            rect_rim_color,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffxiv_assets::DEFAULT_FFXIV_ROOT;

    #[test]
    fn target_ring_sqpack_assets_parse_decode_and_verify_270deg_open_rear_gap() {
        let root = Path::new(DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let mut store = AvfxAssetStore::open(root).expect("open local CN SqPack");
        let assets = store
            .preload_target_ring_assets()
            .expect("preload authentic FFXIV target ring assets");

        assert_eq!(assets.ring_glow_tex, "vfx/common/texture/uitgl01_o.atex");
        assert_eq!(assets.ring_shadow_tex, "vfx/common/texture/uitgl02_o.atex");
        assert_eq!(assets.front_arrow_glow_tex, "vfx/common/texture/uitgl05_o.atex");
        assert_eq!(assets.front_arrow_shadow_tex, "vfx/common/texture/uitgl06_o.atex");
        assert_eq!(assets.flank_arrow_glow_tex, "vfx/common/texture/uitgl10_o.atex");
        assert_eq!(assets.flank_arrow_shadow_tex, "vfx/common/texture/uitgl11_o.atex");
        assert!((assets.ring_width - 0.25).abs() < 1e-3);

        // Second call must be O(1) cache hit with ZERO additional decodes.
        let decodes_after_first = store.tex_decode_count();
        let _ = store.preload_target_ring_assets().unwrap();
        assert_eq!(store.tex_decode_count(), decodes_after_first);

        // Verify ring texture dimensions & authentic 90-degree open rear gap (V near 0 & 1 dark, V=0.5 bright).
        let ring_tex = store.get_texture(&assets.ring_glow_tex).unwrap();
        assert_eq!((ring_tex.width, ring_tex.height), (128, 512));
        let (_, _, ref rgba) = ring_tex.mips[0];
        let row_max_luma = |y: usize| -> u8 {
            let row_start = y * (ring_tex.width as usize) * 4;
            let row_end = row_start + (ring_tex.width as usize) * 4;
            rgba[row_start..row_end]
                .chunks_exact(4)
                .map(|px| px[0].max(px[1]).max(px[2]))
                .max()
                .unwrap_or(0)
        };
        assert!(row_max_luma(16) < 16, "top rear gap (V~0.03) must be open/dark");
        assert!(row_max_luma(496) < 16, "bottom rear gap (V~0.97) must be open/dark");
        assert!(row_max_luma(256) > 200, "front center (V=0.50) must be luminous");

        let front_tex = store.get_texture(&assets.front_arrow_glow_tex).unwrap();
        assert_eq!((front_tex.width, front_tex.height), (256, 256));
        let flank_tex = store.get_texture(&assets.flank_arrow_glow_tex).unwrap();
        assert_eq!((flank_tex.width, flank_tex.height), (256, 256));
    }

    #[test]
    fn omen_sqpack_assets_parse_decode_and_verify_channels_and_cache() {
        let root = Path::new(DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let mut store = AvfxAssetStore::open(root).expect("open local CN SqPack");
        let omen = store
            .preload_omen_assets()
            .expect("preload authentic FFXIV Omen assets via Omen.exd");

        // 1. Verified SqPack texture paths from Omen.exd rows 1 (`general_1bf`) & 2 (`general02f`)
        assert_eq!(omen.radial_mask_tex, "vfx/omen/texture/msk_grd1bf.atex");
        assert_eq!(omen.wave_mask_tex, "vfx/omen/texture/msk_grd0f.atex");
        assert_eq!(omen.rect_border_tex, "vfx/omen/texture/squa_s001bf.atex");
        assert_eq!(omen.rect_body_tex, "vfx/omen/texture/squa_s001df.atex");

        // 2. Authentic AVFX palette invariants (warm orange-red body + luminous golden-yellow rim)
        assert!(omen.body_color[0] > 1.0 && omen.body_color[1] > 0.35 && omen.body_color[1] < 0.70);
        assert!(omen.body_color[2] < 0.25 && omen.body_color[3] > 0.45);
        assert!(omen.rim_color[0] > 1.0 && omen.rim_color[1] > 0.95 && omen.rim_color[2] > 0.35);
        assert!(omen.wave_color[0] > 1.0 && omen.wave_color[3] > 0.40);
        assert!(omen.rect_rim_color[0] > 1.5 && omen.rect_rim_color[1] > 1.5);

        // 3. Second call must be an O(1) cache hit with ZERO additional texture decodes
        let decodes_after_first = store.tex_decode_count();
        let _ = store.preload_omen_assets().unwrap();
        assert_eq!(store.tex_decode_count(), decodes_after_first);

        // 4. Pixel channel verification on `msk_grd1bf.atex` (256x16 A8: soft fill -> bright rim -> 0 edge)
        let rad = store.get_texture(&omen.radial_mask_tex).unwrap();
        assert_eq!((rad.width, rad.height), (256, 16));
        let (_, _, ref rgba) = rad.mips[0];
        let a_at = |x: u32| rgba[((8 * rad.width + x) * 4 + 3) as usize];
        assert!(a_at(32) >= 30 && a_at(32) <= 70, "interior alpha should be soft (~43), got {}", a_at(32));
        assert!(a_at(224) >= 170, "outer rim alpha should peak brightly (~199), got {}", a_at(224));
        assert_eq!(a_at(255), 0, "outermost edge pixel must drop cleanly to 0");

        // 5. Pixel channel verification on `msk_grd0f.atex` (16x256 A8: sharp wave crest -> smooth tail)
        let wave = store.get_texture(&omen.wave_mask_tex).unwrap();
        assert_eq!((wave.width, wave.height), (16, 256));
        let (_, _, ref wrgba) = wave.mips[0];
        let wa = |y: u32| wrgba[((y * wave.width + 8) * 4 + 3) as usize];
        assert!(wa(32) > 220, "wave leading crest must peak > 220, got {}", wa(32));
        assert!(wa(224) < 50, "wave trailing tail must fade < 50, got {}", wa(224));

        // 6. Rectangular border & body dimensions verified
        let r_bdr = store.get_texture(&omen.rect_border_tex).unwrap();
        let r_body = store.get_texture(&omen.rect_body_tex).unwrap();
        assert_eq!((r_bdr.width, r_bdr.height), (128, 128));
        assert_eq!((r_body.width, r_body.height), (128, 128));
    }
}
