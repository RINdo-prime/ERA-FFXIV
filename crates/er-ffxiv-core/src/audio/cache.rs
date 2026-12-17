//! Static startup-prewarmed `.scd` audio cache & data-driven `Action -> TMB (C063) -> SCD` resolver.
//!
//! Reads directly from the user's local FFXIV SqPack via `ironworks` ONCE during startup prewarm;
//! runtime playback performs ZERO disk I/O and ZERO codec decoding.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

use ironworks::sqpack::{Install, SqPack};
use ironworks::Ironworks;

use crate::avfx::parser::{parse_avfx, BinderVariety};
use crate::avfx::tmb::{load_tmb_with_sub_timelines, parse_tmb};
use crate::ffxiv_assets::{client_excel, normalize_ffxiv_root};

use super::scd::{decode_scd_track, parse_scd_header, resolve_scd_sound_id_wave_index, DecodedScdClip, ScdCodec};

#[derive(Debug, Clone)]
pub struct LoadedSoundEvent {
    /// Start frame in 30fps FFXIV TMB clock.
    pub trigger_frame: u16,
    /// `1` = Caster/Self, `2` = Target, `0` = Unknown.
    pub actor_type: u16,
    /// Normalized SqPack `.scd` path.
    pub scd_path: String,
    /// 0-based track index decoded from `.scd`.
    pub track_index: usize,
    /// Statically cached stereo `48kHz` `f32` audio clip.
    pub clip: Arc<DecodedScdClip>,
}

#[derive(Debug, Clone)]
pub struct LoadedSkillAudio {
    pub action_id: u32,
    pub action_name: String,
    pub tmb_path: String,
    pub duration_frames: u16,
    /// Data-driven flag: `true` if any referenced `.avfx` uses `BinderVariety::Linear` (detached projectile).
    pub is_detached_projectile: bool,
    pub sound_events: Vec<LoadedSoundEvent>,
}

#[derive(Debug, Clone, Default)]
pub struct AudioPrewarmSummary {
    pub skills_loaded: usize,
    pub total_sound_events: usize,
    pub cached_clips: usize,
    pub total_decodes: u64,
    pub codec_counts: BTreeMap<u32, usize>,
    pub failed_skills: Vec<(u32, String)>,
}

/// Read-only FFXIV `.scd` store with O(1) cache deduplication.
pub struct ScdAudioStore {
    ironworks: Arc<Ironworks>,
    clip_cache: HashMap<(String, usize), Arc<DecodedScdClip>>,
    ui_sound_cache: HashMap<(String, u32), Arc<DecodedScdClip>>,
    skills: HashMap<u32, Arc<LoadedSkillAudio>>,
    decode_count: u64,
}

impl ScdAudioStore {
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
            clip_cache: HashMap::new(),
            ui_sound_cache: HashMap::new(),
            skills: HashMap::new(),
            decode_count: 0,
        })
    }

    pub fn cached_clip_count(&self) -> usize {
        self.clip_cache.len()
    }

    pub fn decode_count(&self) -> u64 {
        self.decode_count
    }

    pub fn get_skill(&self, action_id: u32) -> Option<Arc<LoadedSkillAudio>> {
        self.skills.get(&action_id).cloned()
    }

    /// Decode and statically cache `(scd_path, track_idx)` ONCE. Repeated calls are O(1) hits.
    pub fn ensure_clip(
        &mut self,
        scd_path: &str,
        track_idx: usize,
    ) -> Result<Arc<DecodedScdClip>, String> {
        let key = (scd_path.to_string(), track_idx);
        if let Some(existing) = self.clip_cache.get(&key) {
            return Ok(Arc::clone(existing));
        }
        let raw = self
            .ironworks
            .file::<Vec<u8>>(scd_path)
            .map_err(|e| format!("failed to read scd '{scd_path}': {e:?}"))?;
        self.decode_and_cache(key, &raw)
    }

    fn decode_and_cache(&mut self, key: (String, usize), raw: &[u8]) -> Result<Arc<DecodedScdClip>, String> {
        if let Some(clip) = self.clip_cache.get(&key) {
            return Ok(Arc::clone(clip));
        }
        let decoded = Arc::new(decode_scd_track(&key.0, raw, key.1)?);
        self.clip_cache.insert(key, Arc::clone(&decoded));
        self.decode_count = self.decode_count.saturating_add(1);
        Ok(decoded)
    }

    /// Some C063 entries carry an external cue number alongside a dedicated single-wave bank.
    /// It cannot select among waves when the bank has exactly one playable entry.
    fn ensure_tmb_clip(&mut self, path: &str, cue: u32) -> Result<Arc<DecodedScdClip>, String> {
        let requested = cue.saturating_sub(1) as usize;
        if let Some(cached) = self.clip_cache.get(&(path.to_owned(), requested)) {
            return Ok(Arc::clone(cached));
        }
        let raw = self.ironworks.file::<Vec<u8>>(path)
            .map_err(|err| format!("failed to read scd '{path}': {err:?}"))?;
        let header = parse_scd_header(&raw)?;
        let resolved = if requested >= header.sound_count && header.sound_count == 1
            && header.tracks.len() == 1
        {
            header.tracks[0].index
        } else {
            requested
        };
        self.decode_and_cache((path.to_owned(), resolved), &raw)
    }

    /// Resolve a 1-based FFXIV `SE_UI` / `PlaySoundEffect(sound_id)` Sound ID inside an `.scd` bank
    /// (such as `"sound/system/SE_UI.scd"`) to its Wave Entry index and cache the decoded stereo PCM ONCE.
    pub fn ensure_ui_sound(
        &mut self,
        scd_path: &str,
        sound_id_1based: u32,
    ) -> Result<Arc<DecodedScdClip>, String> {
        let ui_key = (scd_path.to_string(), sound_id_1based);
        if let Some(existing) = self.ui_sound_cache.get(&ui_key) {
            return Ok(Arc::clone(existing));
        }
        let raw = self
            .ironworks
            .file::<Vec<u8>>(scd_path)
            .map_err(|e| format!("failed to read scd '{scd_path}': {e:?}"))?;
        let wave_idx = resolve_scd_sound_id_wave_index(&raw, sound_id_1based)?;
        let key = (scd_path.to_string(), wave_idx);
        let decoded = if let Some(existing) = self.clip_cache.get(&key) {
            Arc::clone(existing)
        } else {
            let clip = Arc::new(decode_scd_track(scd_path, &raw, wave_idx)?);
            self.clip_cache.insert(key, Arc::clone(&clip));
            self.decode_count = self.decode_count.saturating_add(1);
            clip
        };
        self.ui_sound_cache.insert(ui_key, Arc::clone(&decoded));
        Ok(decoded)
    }

    /// Resolve `Action(action_id) -> ActionTimeline -> .tmb (C063) -> .scd` completely data-driven.
    pub fn load_skill_audio(&mut self, action_id: u32) -> Result<Arc<LoadedSkillAudio>, String> {
        self.load_action_audio(action_id, false)
    }

    fn load_action_audio(&mut self, action_id: u32, native_spell: bool) -> Result<Arc<LoadedSkillAudio>, String> {
        if let Some(existing) = self.skills.get(&action_id) {
            return Ok(Arc::clone(existing));
        }

        let excel = client_excel(Arc::clone(&self.ironworks));
        let action_sheet = excel
            .sheet("Action")
            .map_err(|e| format!("Action sheet error: {e:?}"))?;
        let action_row = action_sheet
            .row(action_id)
            .map_err(|e| format!("Action[{action_id}] error: {e:?}"))?;

        let action_name = action_row
            .field(0)
            .ok()
            .and_then(|f| f.into_string().ok())
            .and_then(|s| s.format().ok())
            .unwrap_or_else(|| format!("Action#{action_id}"));

        let timeline_id = action_row
            .field(7)
            .map_err(|e| format!("Action[{action_id}].col7 error: {e:?}"))?
            .into_i16()
            .map_err(|e| format!("Action[{action_id}].col7 not i16: {e:?}"))?;
        if timeline_id <= 0 {
            return Err(format!(
                "Action {action_id} has invalid AnimationEnd timeline {timeline_id}"
            ));
        }

        let tl_sheet = excel
            .sheet("ActionTimeline")
            .map_err(|e| format!("ActionTimeline sheet error: {e:?}"))?;
        let tl_row = tl_sheet
            .row(timeline_id as u32)
            .map_err(|e| format!("ActionTimeline[{timeline_id}] error: {e:?}"))?;
        let tl_key = tl_row
            .field(6)
            .map_err(|e| format!("ActionTimeline[{timeline_id}].col6 error: {e:?}"))?
            .into_string()
            .map_err(|e| format!("ActionTimeline[{timeline_id}].col6 not string: {e:?}"))?
            .format()
            .map_err(|e| format!("ActionTimeline[{timeline_id}].col6 format err: {e:?}"))?;

        let tmb_path = format!("chara/action/{tl_key}.tmb");
        let read_tmb = |path: &str| {
            self.ironworks.file::<Vec<u8>>(path)
                .map_err(|e| format!("failed to read '{path}': {e:?}"))
        };
        let tmb = if native_spell {
            load_tmb_with_sub_timelines(&tmb_path, read_tmb, None)?
        } else {
            parse_tmb(&read_tmb(&tmb_path)?)?
        };

        // Data-driven detached projectile detection: check if any referenced combat AVFX contains a Linear binder.
        let mut is_detached_projectile = false;
        for vfx in &tmb.vfx_triggers {
            if crate::avfx::loader::is_camera_vfx_path(&vfx.path) {
                continue;
            }
            if let Ok(raw_avfx) = self.ironworks.file::<Vec<u8>>(&vfx.path) {
                if let Ok(doc) = parse_avfx(&raw_avfx) {
                    if doc.binders.iter().any(|b| b.variety == BinderVariety::Linear) {
                        is_detached_projectile = true;
                        break;
                    }
                }
            }
        }

        let mut sound_events = Vec::new();
        for trig in &tmb.sound_triggers {
            let clip = self.ensure_tmb_clip(&trig.path, trig.sound_index_1based)?;
            sound_events.push(LoadedSoundEvent {
                trigger_frame: trig.time,
                actor_type: trig.actor_type,
                scd_path: trig.path.clone(),
                track_index: clip.track_index,
                clip,
            });
        }

        // Also inspect ActionTimelineHit (col 8) if distinct from normal_hit (1875) for AoE hit SCDs.
        if let Some(hit_tl_id) = action_row
            .field(8)
            .ok()
            .and_then(|f| f.into_u16().ok())
            .map(u32::from)
            .filter(|&id| id > 0 && id != 1875)
        {
            if let Ok(hrow) = tl_sheet.row(hit_tl_id) {
                if let Some(hkey) = hrow
                    .field(6)
                    .ok()
                    .and_then(|f| f.into_string().ok())
                    .and_then(|s| s.format().ok())
                {
                    let hit_tmb_path = format!("chara/action/{hkey}.tmb");
                    if let Ok(hit_bytes) = self.ironworks.file::<Vec<u8>>(&hit_tmb_path) {
                        if let Ok(hit_tmb) = parse_tmb(&hit_bytes) {
                            for trig in &hit_tmb.sound_triggers {
                                if let Ok(clip) = self.ensure_tmb_clip(&trig.path, trig.sound_index_1based) {
                                    sound_events.push(LoadedSoundEvent {
                                        trigger_frame: trig.time,
                                        actor_type: 2,
                                        scd_path: trig.path.clone(),
                                        track_index: clip.track_index,
                                        clip,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }

        sound_events.sort_by_key(|ev| (ev.trigger_frame, ev.actor_type));

        let loaded = Arc::new(LoadedSkillAudio {
            action_id,
            action_name,
            tmb_path,
            duration_frames: tmb.duration_frames.max(30),
            is_detached_projectile,
            sound_events,
        });
        self.skills.insert(action_id, Arc::clone(&loaded));
        Ok(loaded)
    }

    /// Load and cache `.tmb` (+ optional hit `.tmb`) `.scd` sound cues directly by SqPack path.
    pub fn load_tmb_audio(
        &mut self,
        release_tmb: &str,
        hit_tmb: Option<&str>,
        fallback_scd_paths: &[&str],
    ) -> Result<Arc<LoadedSkillAudio>, String> {
        let mut h: u32 = 0x811C_9DC5;
        for s in ["tmb_aud|", release_tmb, "|", hit_tmb.unwrap_or("")] {
            for &b in s.as_bytes() {
                h ^= b as u32;
                h = h.wrapping_mul(0x0100_0193);
            }
        }
        let key = 0x8000_0000 | (h & 0x7FFF_FFFF);
        if let Some(existing) = self.skills.get(&key) {
            return Ok(Arc::clone(existing));
        }
        let read_tmb = |path: &str| {
            self.ironworks
                .file::<Vec<u8>>(path)
                .map_err(|e| format!("failed to read '{path}': {e:?}"))
        };
        let tmb = load_tmb_with_sub_timelines(release_tmb, read_tmb, None).unwrap_or_default();
        let mut sound_events = Vec::new();
        for trig in &tmb.sound_triggers {
            let track_idx = trig.sound_index_1based.saturating_sub(1) as usize;
            if let Ok(clip) = self.ensure_clip(&trig.path, track_idx) {
                sound_events.push(LoadedSoundEvent {
                    trigger_frame: trig.time,
                    actor_type: trig.actor_type,
                    scd_path: trig.path.clone(),
                    track_index: clip.track_index,
                    clip,
                });
            }
        }
        if let Some(hit_path) = hit_tmb {
            if let Ok(hit_bytes) = self.ironworks.file::<Vec<u8>>(hit_path) {
                if let Ok(hit_doc) = parse_tmb(&hit_bytes) {
                    for trig in &hit_doc.sound_triggers {
                        let track_idx = trig.sound_index_1based.saturating_sub(1) as usize;
                        if let Ok(clip) = self.ensure_clip(&trig.path, track_idx) {
                            sound_events.push(LoadedSoundEvent {
                                trigger_frame: trig.time,
                                actor_type: 2,
                                scd_path: trig.path.clone(),
                                track_index: clip.track_index,
                                clip,
                            });
                        }
                    }
                }
            }
        }
        if sound_events.is_empty() {
            for &scd in fallback_scd_paths {
                if let Ok(clip) = self.ensure_clip(scd, 0) {
                    sound_events.push(LoadedSoundEvent {
                        trigger_frame: 0,
                        actor_type: 1,
                        scd_path: scd.to_string(),
                        track_index: clip.track_index,
                        clip,
                    });
                }
            }
        }
        sound_events.sort_by_key(|ev| (ev.trigger_frame, ev.actor_type));
        let loaded = Arc::new(LoadedSkillAudio {
            action_id: key,
            action_name: release_tmb.to_string(),
            tmb_path: release_tmb.to_string(),
            duration_frames: tmb.duration_frames.max(30),
            is_detached_projectile: true,
            sound_events,
        });
        self.skills.insert(key, Arc::clone(&loaded));
        Ok(loaded)
    }

    /// Resolve and cache a skill's Phase-1 cast-sheathe `.scd` audio data-driven from
    /// `Action[source_action_id].col6 (ActionCastVFX) -> VFX -> .avfx -> embedded .scd`.
    pub fn load_cast_audio_for_action(
        &mut self,
        cache_action_id: u32,
        source_action_id: u32,
        label: &str,
    ) -> Result<Arc<LoadedSkillAudio>, String> {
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
        let mut chosen_avfx = None;
        for path in candidates {
            if let Ok(raw) = self.ironworks.file::<Vec<u8>>(&path) {
                if let Ok(doc) = parse_avfx(&raw) {
                    chosen_avfx = Some((path, doc));
                    break;
                }
            }
        }
        let (avfx_path, doc) =
            chosen_avfx.ok_or_else(|| format!("CastVFX AVFX for Action {source_action_id} not found"))?;

        let mut sound_events = Vec::new();
        for scd_path in &doc.sound_paths {
            let clip = self.ensure_clip(scd_path, 0)?;
            sound_events.push(LoadedSoundEvent {
                trigger_frame: 0,
                actor_type: 1,
                scd_path: scd_path.clone(),
                track_index: clip.track_index,
                clip,
            });
        }
        // Some cast VFX (e.g. melee LB1/2 `cmml_castx1f.avfx`) carry 0 embedded `.scd` paths
        // because their charging audio lives on `Action[src].col5 (ActionCastTimeline) -> ActionTimeline -> .tmb`!
        let mut source_path = avfx_path;
        let mut duration_frames: u16 = 45;
        if sound_events.is_empty() {
            if let Some(act_id) = row.field(5).ok().and_then(|f| match f {
                ironworks::excel::Field::U8(v) => Some(v as u32),
                ironworks::excel::Field::U16(v) => Some(v as u32),
                _ => None,
            }) {
                if act_id > 0 {
                    let tl_id_opt = excel
                        .sheet("ActionCastTimeline")
                        .ok()
                        .and_then(|s| s.row(act_id).ok())
                        .and_then(|r| r.field(0).ok())
                        .and_then(|f| match f {
                            ironworks::excel::Field::U16(v) => Some(v as u32),
                            ironworks::excel::Field::I16(v) if v > 0 => Some(v as u32),
                            _ => None,
                        });
                    if let Some(tl_id) = tl_id_opt.filter(|&id| id > 0) {
                        if let Ok(tl_sheet) = excel.sheet("ActionTimeline") {
                            if let Ok(tl_row) = tl_sheet.row(tl_id) {
                                if let Some(tl_key) = tl_row
                                    .field(6)
                                    .ok()
                                    .and_then(|f| f.into_string().ok())
                                    .and_then(|s| s.format().ok())
                                {
                                    let cast_tmb_path = format!("chara/action/{tl_key}.tmb");
                                    if let Ok(tmb_bytes) =
                                        self.ironworks.file::<Vec<u8>>(&cast_tmb_path)
                                    {
                                        if let Ok(tmb) = parse_tmb(&tmb_bytes) {
                                            duration_frames = tmb.duration_frames.max(45);
                                            for trig in &tmb.sound_triggers {
                                                let track_idx =
                                                    trig.sound_index_1based.saturating_sub(1)
                                                        as usize;
                                                if let Ok(clip) =
                                                    self.ensure_clip(&trig.path, track_idx)
                                                {
                                                    sound_events.push(LoadedSoundEvent {
                                                        trigger_frame: trig.time,
                                                        actor_type: trig.actor_type,
                                                        scd_path: trig.path.clone(),
                                                        track_index: clip.track_index,
                                                        clip,
                                                    });
                                                }
                                            }
                                            if !sound_events.is_empty() {
                                                source_path = cast_tmb_path;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        if sound_events.is_empty() {
            return Err(format!(
                "CastVFX '{source_path}' and ActionCastTimeline contain no .scd audio for Action {source_action_id}"
            ));
        }

        let loaded = Arc::new(LoadedSkillAudio {
            action_id: cache_action_id,
            action_name: label.to_string(),
            tmb_path: source_path,
            duration_frames,
            is_detached_projectile: false,
            sound_events,
        });
        self.skills.insert(cache_action_id, Arc::clone(&loaded));
        Ok(loaded)
    }

    /// Resolve and cache a caster skill's full Phase-1 cast `.scd` audio data-driven from
    /// `ActionCastTimeline.col1` (e.g. `cmrd_castx0h.avfx -> SE_VFX_Wep_Rdm_Cast_c.scd`),
    /// `ActionCastTimeline.col0` TMB VFX triggers (e.g. `cmrd_sbwep0h.avfx @ f8 -> SE_VFX_Abi_Rdm_SetOrb_c.scd`),
    /// and `Action.col6` (`ActionCastVFX`).
    pub fn load_caster_cast_audio_for_action(
        &mut self,
        cache_action_id: u32,
        source_action_id: u32,
        label: &str,
    ) -> Result<Arc<LoadedSkillAudio>, String> {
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

        let mut sound_events = Vec::new();
        let mut seen_scd = Vec::<(u16, String)>::new();
        let mut source_path = String::new();
        let mut duration_frames = 60u16;

        let collect_avfx_scds = |store: &mut Self,
                                 avfx_path: &str,
                                 trigger_frame: u16,
                                 sound_events: &mut Vec<LoadedSoundEvent>,
                                 seen_scd: &mut Vec<(u16, String)>,
                                 source_path: &mut String| {
            let Ok(raw) = store.ironworks.file::<Vec<u8>>(avfx_path) else {
                return;
            };
            let Ok(doc) = parse_avfx(&raw) else {
                return;
            };
            for scd_path in &doc.sound_paths {
                let key = (trigger_frame, scd_path.clone());
                if seen_scd.contains(&key) {
                    continue;
                }
                if let Ok(clip) = store.ensure_clip(scd_path, 0) {
                    if source_path.is_empty() {
                        *source_path = avfx_path.to_string();
                    }
                    seen_scd.push(key);
                    sound_events.push(LoadedSoundEvent {
                        trigger_frame,
                        actor_type: 1,
                        scd_path: scd_path.clone(),
                        track_index: clip.track_index,
                        clip,
                    });
                }
            }
        };

        // 1. ActionCastTimeline (col 5): cast ring AVFX + start TMB VFX/SCD triggers
        if let Some(act_id) = row.field(5).ok().and_then(|f| match f {
            ironworks::excel::Field::U8(v) => Some(v as u32),
            ironworks::excel::Field::U16(v) => Some(v as u32),
            _ => None,
        }) {
            if act_id > 0 {
                if let Ok(act_row) = excel.sheet("ActionCastTimeline").and_then(|s| s.row(act_id)) {
                    if let Some(vfx_id) = act_row.field(1).ok().and_then(|f| f.into_u16().ok()).filter(|&v| v > 0) {
                        if let Some(loc) = vfx_sheet
                            .row(u32::from(vfx_id))
                            .ok()
                            .and_then(|r| r.field(0).ok())
                            .and_then(|f| f.into_string().ok())
                            .and_then(|s| s.format().ok())
                        {
                            collect_avfx_scds(
                                self,
                                &format!("vfx/common/eff/{loc}.avfx"),
                                0,
                                &mut sound_events,
                                &mut seen_scd,
                                &mut source_path,
                            );
                        }
                    }
                    if let Some(tl_id) = act_row.field(0).ok().and_then(|f| match f {
                        ironworks::excel::Field::U16(v) => Some(u32::from(v)),
                        ironworks::excel::Field::I16(v) if v > 0 => Some(v as u32),
                        _ => None,
                    }) {
                        if let Ok(tl_row) = excel.sheet("ActionTimeline").and_then(|s| s.row(tl_id)) {
                            if let Some(key) = tl_row
                                .field(6)
                                .ok()
                                .and_then(|f| f.into_string().ok())
                                .and_then(|s| s.format().ok())
                            {
                                let tmb_path = format!("chara/action/{key}.tmb");
                                if let Ok(tmb_bytes) = self.ironworks.file::<Vec<u8>>(&tmb_path) {
                                    if let Ok(tmb) = parse_tmb(&tmb_bytes) {
                                        duration_frames = duration_frames.max(tmb.duration_frames);
                                        for trig in &tmb.vfx_triggers {
                                            collect_avfx_scds(
                                                self,
                                                &trig.path,
                                                trig.time,
                                                &mut sound_events,
                                                &mut seen_scd,
                                                &mut source_path,
                                            );
                                        }
                                        for trig in &tmb.sound_triggers {
                                            let track_idx = trig.sound_index_1based.saturating_sub(1) as usize;
                                            let key = (trig.time, trig.path.clone());
                                            if !seen_scd.contains(&key) {
                                                if let Ok(clip) = self.ensure_clip(&trig.path, track_idx) {
                                                    seen_scd.push(key);
                                                    sound_events.push(LoadedSoundEvent {
                                                        trigger_frame: trig.time,
                                                        actor_type: trig.actor_type,
                                                        scd_path: trig.path.clone(),
                                                        track_index: clip.track_index,
                                                        clip,
                                                    });
                                                }
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // 2. Fallback/supplement from ActionCastVFX (col 6) only if no job-specific cast chime at frame 0.
        let has_frame0_sound = sound_events.iter().any(|ev| ev.trigger_frame == 0);
        if !has_frame0_sound {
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
                            collect_avfx_scds(
                                self,
                                &format!("vfx/common/eff/{loc}.avfx"),
                                0,
                                &mut sound_events,
                                &mut seen_scd,
                                &mut source_path,
                            );
                        }
                    }
                }
            }
        }

        if sound_events.is_empty() {
            return Err(format!(
                "Caster CastAudio for Action {source_action_id} found no .scd"
            ));
        }

        sound_events.sort_by_key(|ev| (ev.trigger_frame, ev.actor_type));
        let loaded = Arc::new(LoadedSkillAudio {
            action_id: cache_action_id,
            action_name: label.to_string(),
            tmb_path: source_path,
            duration_frames,
            is_detached_projectile: false,
            sound_events,
        });
        self.skills.insert(cache_action_id, Arc::clone(&loaded));
        Ok(loaded)
    }

    /// Prewarm a caster job's skill audio plus full caster cast-stance audio entries ONCE.
    pub fn prewarm_caster_skills(
        &mut self,
        action_ids: &[u32],
        cast_audio_entries: &[(u32, u32, &str)],
    ) -> AudioPrewarmSummary {
        let mut summary = self.prewarm_action_audio(action_ids, true);
        for &(cache_id, src_id, label) in cast_audio_entries {
            match self.load_caster_cast_audio_for_action(cache_id, src_id, label) {
                Ok(cast_audio) => {
                    summary.total_sound_events += cast_audio.sound_events.len();
                    for ev in &cast_audio.sound_events {
                        *summary
                            .codec_counts
                            .entry(ev.clip.source_codec.raw_code())
                            .or_default() += 1;
                    }
                }
                Err(e) => {
                    summary.failed_skills.push((cache_id, e));
                }
            }
        }
        summary.cached_clips = self.clip_cache.len();
        summary.total_decodes = self.decode_count;
        summary
    }

    /// Prewarm a job-supplied list of action IDs and optional `(cache_id, source_action_id, label)` cast-audio entries ONCE.
    pub fn prewarm_skills(
        &mut self,
        action_ids: &[u32],
        cast_audio_entries: &[(u32, u32, &str)],
    ) -> AudioPrewarmSummary {
        let mut summary = self.prewarm_action_audio(action_ids, false);
        for &(cache_id, src_id, label) in cast_audio_entries {
            match self.load_cast_audio_for_action(cache_id, src_id, label) {
                Ok(cast_audio) => {
                    summary.total_sound_events += cast_audio.sound_events.len();
                    for ev in &cast_audio.sound_events {
                        *summary
                            .codec_counts
                            .entry(ev.clip.source_codec.raw_code())
                            .or_default() += 1;
                    }
                }
                Err(e) => {
                    summary.failed_skills.push((cache_id, e));
                }
            }
        }
        summary.cached_clips = self.clip_cache.len();
        summary.total_decodes = self.decode_count;
        summary
    }

    fn prewarm_action_audio(&mut self, action_ids: &[u32], native_spell: bool) -> AudioPrewarmSummary {
        let mut summary = AudioPrewarmSummary::default();
        for &id in action_ids {
            match self.load_action_audio(id, native_spell) {
                Ok(skill) => {
                    summary.skills_loaded += 1;
                    summary.total_sound_events += skill.sound_events.len();
                    for event in &skill.sound_events {
                        *summary.codec_counts.entry(event.clip.source_codec.raw_code()).or_default() += 1;
                    }
                }
                Err(e) => summary.failed_skills.push((id, e)),
            }
        }
        summary
    }

    /// Inspect codec labels across all cached clips.
    pub fn cached_codec_summary(&self) -> Vec<(ScdCodec, usize)> {
        let mut map: BTreeMap<u32, (ScdCodec, usize)> = BTreeMap::new();
        for clip in self.clip_cache.values() {
            let entry = map
                .entry(clip.source_codec.raw_code())
                .or_insert((clip.source_codec, 0));
            entry.1 += 1;
        }
        map.into_values().collect()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use crate::ffxiv_assets::DEFAULT_FFXIV_ROOT;

    use super::*;

    #[test]
    fn w04a_three_probe_skills_resolve_decode_non_silent_and_deduplicate_cache() {
        let root = Path::new(DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        const TEST_AUDIO_IDS: [u32; 3] = [7480, 7487, 7486];
        const TEST_CAST_ID: u32 = 7867;
        let mut store = ScdAudioStore::open(root).expect("open CN FFXIV SqPack");
        let summary = store.prewarm_skills(&TEST_AUDIO_IDS, &[(TEST_CAST_ID, 7487, "居合术·雪月花蓄力")]);

        assert_eq!(summary.skills_loaded, 3, "failed={:?}", summary.failed_skills);
        assert!(summary.failed_skills.is_empty());
        assert_eq!(
            summary.total_sound_events, 7,
            "3 skills x (caster + target) + 1 Midare cast-sheathe = 7 triggers"
        );
        assert_eq!(summary.cached_clips, 7);
        assert_eq!(summary.total_decodes, 7);
        // Verify all 7 clips in CN 7.0+ are MS-ADPCM (0x0C)
        assert_eq!(summary.codec_counts.get(&0x0C).copied(), Some(7));

        // Verify Midare Phase-1 cast-sheathe charging audio (`7867`) decoded cleanly from `mgc_2kt001c1t.avfx`
        let midare_cast = store
            .get_skill(TEST_CAST_ID)
            .expect("Midare cast-sheathe audio cached");
        assert_eq!(midare_cast.sound_events.len(), 1);
        assert!(midare_cast.sound_events[0]
            .scd_path
            .ends_with("SE_VFX_Wep_Sam_FlowerfallCast_c.scd"));
        assert!(midare_cast.sound_events[0].clip.rms() > 0.05);

        // Verify Yukikaze (7480), Midare (7487), Enpi (7486) properties & audio quality
        let yuki = store.get_skill(7480).expect("Yukikaze cached");
        let midare = store.get_skill(7487).expect("Midare cached");
        let enpi = store.get_skill(7486).expect("Enpi cached");

        assert!(!yuki.is_detached_projectile);
        assert!(!midare.is_detached_projectile);
        assert!(enpi.is_detached_projectile, "Enpi must be data-driven detached projectile");

        assert_eq!(yuki.sound_events[0].trigger_frame, 11);
        assert_eq!(yuki.sound_events[1].trigger_frame, 21);
        assert_eq!(midare.sound_events[0].trigger_frame, 1);
        assert_eq!(midare.sound_events[1].trigger_frame, 1);
        assert_eq!(enpi.sound_events[0].trigger_frame, 15);
        assert_eq!(enpi.sound_events[1].trigger_frame, 19);

        for skill in [&yuki, &midare, &enpi] {
            for ev in &skill.sound_events {
                let clip = &ev.clip;
                let dur = clip.duration_sec();
                let rms = clip.rms();
                let peak = clip.peak_abs();
                assert!(
                    dur > 0.5 && dur < 6.0,
                    "unexpected duration {dur}s for {}",
                    clip.path
                );
                assert!(
                    rms > 0.005,
                    "decoded clip looks silent (rms={rms}) for {}",
                    clip.path
                );
                assert!(
                    peak > 0.05 && peak <= 1.0,
                    "peak out of bounds (peak={peak}) for {}",
                    clip.path
                );
                assert!(
                    clip.samples_stereo.iter().all(|s| s.is_finite()),
                    "NaN/Inf detected in {}",
                    clip.path
                );
            }
        }

        // Cache deduplication: 30 repeated skill loads must cause ZERO additional decodes!
        let decodes_before = store.decode_count();
        for _ in 0..30 {
            for &aid in &TEST_AUDIO_IDS {
                let _ = store.load_skill_audio(aid).unwrap();
            }
        }
        assert_eq!(
            store.decode_count(),
            decodes_before,
            "repeated loads after startup prewarm must incur ZERO new SCD decodes"
        );

        // Also verify aux_count=1 (`MARK` chunk + WAVEFORMATEX) in SE_VFX_common.scd decodes cleanly.
        let common_clip = store
            .ensure_clip("sound/vfx/SE_VFX_common.scd", 2)
            .expect("decode aux_count=1 MARK+MS-ADPCM clip");
        assert_eq!(common_clip.source_codec, ScdCodec::MsAdpcm);
        assert!(common_clip.rms() > 0.001 && common_clip.peak_abs() <= 1.0);
        assert!(common_clip.samples_stereo.iter().all(|s| s.is_finite()));

        // Verify authentic FFXIV Limit Break activation sound `SE_UI[71]` (`~3.82s` CRI-HCA) decodes non-silent.
        let lb_act = store
            .ensure_ui_sound(crate::audio::scd::SE_UI_SCD_PATH, crate::combat::limit_break::DEFAULT_LB_ACTIVATE_SE_ID)
            .expect("decode SE_UI[71] LB activation sound");
        assert!(lb_act.duration_sec() > 2.5 && lb_act.duration_sec() < 6.0);
        assert!(lb_act.rms() > 0.05 && lb_act.peak_abs() > 0.5);
    }
}
