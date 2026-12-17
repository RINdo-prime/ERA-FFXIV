//! Generic FFXIV `.tmb` (`TMLB`) timeline binary parser.
//!
//! Extracts timed `C012` VFX trigger entries (path, start frame, duration, bind points,
//! transform offsets, and whether the trigger belongs to the Caster or Target actor)
//! while safely skipping any unknown or unsupported timeline entry types.

use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
pub struct TmbVfxTrigger {
    pub entry_id: u16,
    /// Start time in 30fps timeline frames.
    pub time: u16,
    /// Duration in 30fps timeline frames.
    pub duration: u32,
    /// Normalized SqPack path (e.g. `vfx/ws/2kt_ws_s04/eff/2kt_ws04c0t.avfx`).
    pub path: String,
    pub bind_point_1: i16,
    pub bind_point_2: i16,
    pub scale: [f32; 3],
    pub rotation: [f32; 3],
    pub position: [f32; 3],
    /// Actor type from parent `TMAC` (1 = Caster/Self, 2 = Target, 0 = Unknown).
    pub actor_type: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmbSoundTrigger {
    pub entry_id: u16,
    /// Start time in 30fps timeline frames.
    pub time: u16,
    /// Raw C063 flag/loop field at entry+12.
    pub unknown_flag: u32,
    /// Normalized SqPack `.scd` path (e.g. `sound/vfx/weponskill/SE_VFX_Wep_Sam_WS2-3_c.scd`).
    pub path: String,
    /// 1-based sound track index stored at C063 entry+28 (1 => track 0).
    pub sound_index_1based: u32,
    /// Actor type from parent `TMAC` (1 = Caster/Self, 2 = Target, 0 = Unknown).
    pub actor_type: u16,
}

/// Caster-owned C093 linear RGBA multiplier, timed in TMB frames (30 Hz).
#[derive(Debug, Clone)]
pub(crate) struct CasterColor {
    pub start: u16,
    pub duration: u32,
    pub from: [f32; 4],
    pub to: [f32; 4],
}

impl CasterColor {
    pub fn sample(&self, frame: f32) -> Option<[f32; 4]> {
        let t = (frame - self.start as f32) / self.duration as f32;
        (0.0..=1.0).contains(&t).then(|| {
            std::array::from_fn(|i| self.from[i] + t * (self.to[i] - self.from[i]))
        })
    }
}

/// Temporary model specified in the animation's embedded TMLB.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ModelCue {
    pub start: u16,
    pub duration: u32,
    pub model: u16,
    pub body: u16,
    pub variant: u16,
}

#[derive(Debug, Clone, Default)]
pub struct TmbDocument {
    pub(crate) model_cue: Option<ModelCue>,
    pub(crate) model_anim_start: Option<u16>,
    pub(crate) caster_colors: Vec<CasterColor>,
    pub duration_frames: u16,
    pub entry_count: u32,
    pub vfx_triggers: Vec<TmbVfxTrigger>,
    pub sound_triggers: Vec<TmbSoundTrigger>,
    pub skipped_tags: Vec<String>,
    pub(crate) sub_timelines: Vec<(String, u16)>,
}

fn read_u16_le(data: &[u8], off: usize) -> Option<u16> {
    let bytes: [u8; 2] = data.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

fn read_i16_le(data: &[u8], off: usize) -> Option<i16> {
    let bytes: [u8; 2] = data.get(off..off + 2)?.try_into().ok()?;
    Some(i16::from_le_bytes(bytes))
}

fn read_u32_le(data: &[u8], off: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn read_f32_le(data: &[u8], off: usize) -> Option<f32> {
    let bytes: [u8; 4] = data.get(off..off + 4)?.try_into().ok()?;
    Some(f32::from_le_bytes(bytes))
}

fn caster_color(data: &[u8], off: usize) -> Option<CasterColor> {
    let rgba = |field: usize| {
        let rel = read_u32_le(data, off + field)?;
        if rel == 0 || read_u32_le(data, off + field + 4)? != 4 {
            return None;
        }
        let start = (off + 8).checked_add(rel as usize)?;
        let bytes = data.get(start..start.checked_add(16)?)?;
        let mut out = [0.0; 4];
        for (axis, v) in out.iter_mut().enumerate() {
            *v = read_f32_le(bytes, axis * 4)?;
            if !v.is_finite() { return None; }
        }
        Some(out)
    };
    let duration = read_u32_le(data, off + 12)?;
    if duration == 0 { return None; }
    Some(CasterColor {
        start: read_u16_le(data, off + 10)?,
        duration,
        from: rgba(20)?,
        to: rgba(28)?,
    })
}

fn read_cstr(data: &[u8], off: usize) -> Option<String> {
    if off >= data.len() {
        return None;
    }
    let slice = &data[off..];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    if end == 0 {
        return None;
    }
    Some(String::from_utf8_lossy(&slice[..end]).into_owned())
}

fn read_vec3_at_rel(data: &[u8], entry_off: usize, rel_off: u32, count: u32, default: [f32; 3]) -> [f32; 3] {
    if count < 3 || rel_off == 0 {
        return default;
    }
    // Timeline extra-data offsets are relative to `entry_off + 8` (end of tag+size header).
    let base = entry_off.saturating_add(8).saturating_add(rel_off as usize);
    let (Some(x), Some(y), Some(z)) = (
        read_f32_le(data, base),
        read_f32_le(data, base + 4),
        read_f32_le(data, base + 8),
    ) else {
        return default;
    };
    if x.is_finite() && y.is_finite() && z.is_finite() {
        [x, y, z]
    } else {
        default
    }
}

/// Parse a binary FFXIV `.tmb` (`TMLB`) file into a structured `TmbDocument`.
pub fn parse_tmb(data: &[u8]) -> Result<TmbDocument, String> {
    parse_tmb_for_job(data, None)
}

/// Evaluate the equality/OR ClassJob expressions authored in the caster role TMBs.
/// Leave other expression forms to their existing unfiltered path.
fn class_job_matches(data: &[u8], offset: usize, class_job: u32) -> Option<bool> {
    if read_u32_le(data, offset)? != 8 {
        return None;
    }
    let count = read_u32_le(data, offset + 4)? as usize;
    let tokens = data.get(offset + 8..)?.get(..count.checked_mul(12)?)?;
    let mut expression = tokens.chunks_exact(12).filter_map(|token| {
        let op = read_u32_le(token, 0)?;
        let value = read_u32_le(token, 4)?;
        (!matches!(op, 1 | 2)).then_some((op, value))
    });
    let mut matched = false;
    loop {
        if expression.next() != Some((0x13, 0x1000_0029)) || expression.next() != Some((0x0d, 0)) {
            return None;
        }
        let (0x11, job) = expression.next()? else { return None };
        matched |= job == class_job;
        match expression.next() {
            Some((0x0f, 0)) => {}
            None => return Some(matched),
            _ => return None,
        }
    }
}

fn parse_tmb_for_job(data: &[u8], class_job: Option<u32>) -> Result<TmbDocument, String> {
    if data.len() < 12 {
        return Err(format!("TMB too short ({} bytes < 12)", data.len()));
    }
    if &data[0..4] != b"TMLB" {
        return Err(format!("invalid TMB magic: {:?}", &data[0..4]));
    }
    let entry_count = read_u32_le(data, 8).unwrap_or(0);
    let mut doc = TmbDocument {
        model_cue: None,
        model_anim_start: None,
        caster_colors: Vec::new(),
        duration_frames: 0,
        entry_count,
        vfx_triggers: Vec::new(),
        sound_triggers: Vec::new(),
        skipped_tags: Vec::new(),
        sub_timelines: Vec::new(),
    };

    // Map TMTR entry_id -> actor_type (from TMAC), and Cxxx entry_id -> actor_type (from TMTR).
    let mut track_to_actor: HashMap<u16, u16> = HashMap::new();
    let mut entry_to_actor: HashMap<u16, u16> = HashMap::new();
    let mut filtered = HashSet::new();

    // First pass: walk all sequential entries to collect TMAC/TMTR ownership and parse C012.
    struct RawEntry {
        off: usize,
        size: usize,
        tag: [u8; 4],
    }
    let mut entries = Vec::with_capacity(entry_count.min(256) as usize);
    let mut off = 12usize;
    for _ in 0..entry_count {
        if off + 8 > data.len() {
            break;
        }
        let tag: [u8; 4] = data[off..off + 4].try_into().unwrap();
        let size = read_u32_le(data, off + 4).unwrap_or(0) as usize;
        if size < 8 || off + size > data.len() {
            break;
        }
        entries.push(RawEntry { off, size, tag });
        off += size;
    }

    // Pass 1: TMDH + TMAC (actor -> track IDs)
    for e in &entries {
        match &e.tag {
            b"TMDH" if e.size >= 16 => {
                doc.duration_frames = read_u16_le(data, e.off + 12).unwrap_or(0);
            }
            b"TMAC" if e.size >= 28 => {
                let actor_type = read_u16_le(data, e.off + 10).unwrap_or(0);
                let rel_off = read_u32_le(data, e.off + 20).unwrap_or(0) as usize;
                let count = read_u32_le(data, e.off + 24).unwrap_or(0) as usize;
                let list_base = e.off + 8 + rel_off;
                for i in 0..count.min(64) {
                    if let Some(track_id) = read_u16_le(data, list_base + i * 2) {
                        track_to_actor.insert(track_id, actor_type);
                    }
                }
            }
            _ => {}
        }
    }

    // Pass 2: TMTR (track -> child entry IDs)
    for e in &entries {
        if &e.tag == b"TMTR" && e.size >= 24 {
            let track_id = read_u16_le(data, e.off + 8).unwrap_or(0);
            let actor_type = track_to_actor.get(&track_id).copied().unwrap_or(0);
            let rel_off = read_u32_le(data, e.off + 12).unwrap_or(0) as usize;
            let count = read_u32_le(data, e.off + 16).unwrap_or(0) as usize;
            let list_base = e.off + 8 + rel_off;
            let condition = read_u32_le(data, e.off + 20).unwrap_or(0) as usize;
            let include = class_job
                .filter(|_| condition != 0)
                .and_then(|job| class_job_matches(data, e.off + 8 + condition, job))
                .unwrap_or(true);
            for i in 0..count.min(64) {
                if let Some(child_id) = read_u16_le(data, list_base + i * 2) {
                    entry_to_actor.insert(child_id, actor_type);
                    if !include {
                        filtered.insert(child_id);
                    }
                }
            }
        }
    }

    // Pass 3: Extract C012 VFX trigger entries
    for e in &entries {
        if read_u16_le(data, e.off + 8).is_some_and(|id| filtered.contains(&id)) {
            continue;
        }
        if &e.tag == b"C002" && e.size >= 28 {
            let path_rel = read_u32_le(data, e.off + 24).unwrap_or(0) as usize;
            if let Some(path) = read_cstr(data, e.off + 8 + path_rel) {
                if path.starts_with("chara/action/") {
                    let path = format!("{}.tmb", path.trim_end_matches(".tmb"));
                    let time = read_u16_le(data, e.off + 10).unwrap_or(0);
                    doc.sub_timelines.push((path, time));
                }
            }
        } else if &e.tag == b"C043" && e.size >= 32 {
            doc.model_cue.get_or_insert(ModelCue {
                start: read_u16_le(data, e.off + 10).unwrap_or_default(),
                duration: read_u32_le(data, e.off + 12).unwrap_or_default(),
                model: read_u16_le(data, e.off + 24).unwrap_or_default(),
                body: read_u16_le(data, e.off + 26).unwrap_or_default(),
                variant: read_u16_le(data, e.off + 28).unwrap_or_default(),
            });
        } else if &e.tag == b"C203" && e.size >= 44 && doc.model_anim_start.is_none() {
            doc.model_anim_start = read_u16_le(data, e.off + 10);
        } else if &e.tag == b"C093" && e.size >= 40 {
            let id = read_u16_le(data, e.off + 8).unwrap_or(0);
            if entry_to_actor.get(&id) == Some(&1) {
                if let Some(color) = caster_color(data, e.off) {
                    doc.caster_colors.push(color);
                }
            }
        } else if &e.tag == b"C012" && e.size >= 48 {
            let entry_id = read_u16_le(data, e.off + 8).unwrap_or(0);
            let time = read_u16_le(data, e.off + 10).unwrap_or(0);
            let duration = read_u32_le(data, e.off + 12).unwrap_or(30);
            let path_rel = read_u32_le(data, e.off + 20).unwrap_or(0) as usize;
            let path_abs = e.off + 8 + path_rel;
            let Some(path) = read_cstr(data, path_abs) else {
                continue;
            };
            if !path.ends_with(".avfx") {
                continue;
            }
            let bind_point_1 = read_i16_le(data, e.off + 24).unwrap_or(-1);
            let bind_point_2 = read_i16_le(data, e.off + 26).unwrap_or(-1);

            let scale_rel = read_u32_le(data, e.off + 32).unwrap_or(0);
            let scale_cnt = read_u32_le(data, e.off + 36).unwrap_or(0);
            let rot_rel = read_u32_le(data, e.off + 40).unwrap_or(0);
            let rot_cnt = read_u32_le(data, e.off + 44).unwrap_or(0);
            let (pos_rel, pos_cnt) = if e.size >= 56 {
                (
                    read_u32_le(data, e.off + 48).unwrap_or(0),
                    read_u32_le(data, e.off + 52).unwrap_or(0),
                )
            } else {
                (0, 0)
            };

            let scale = read_vec3_at_rel(data, e.off, scale_rel, scale_cnt, [1.0, 1.0, 1.0]);
            let rotation = read_vec3_at_rel(data, e.off, rot_rel, rot_cnt, [0.0, 0.0, 0.0]);
            let position = read_vec3_at_rel(data, e.off, pos_rel, pos_cnt, [0.0, 0.0, 0.0]);
            let actor_type = entry_to_actor.get(&entry_id).copied().unwrap_or(0);

            doc.vfx_triggers.push(TmbVfxTrigger {
                entry_id,
                time,
                duration,
                path,
                bind_point_1,
                bind_point_2,
                scale,
                rotation,
                position,
                actor_type,
            });
        } else if &e.tag == b"C063" && e.size >= 32 {
            let entry_id = read_u16_le(data, e.off + 8).unwrap_or(0);
            let time = read_u16_le(data, e.off + 10).unwrap_or(0);
            let unknown_flag = read_u32_le(data, e.off + 12).unwrap_or(1);
            let path_rel = read_u32_le(data, e.off + 20).unwrap_or(0) as usize;
            let path_abs = e.off + 8 + path_rel;
            let Some(path) = read_cstr(data, path_abs) else {
                continue;
            };
            if !path.to_ascii_lowercase().ends_with(".scd") {
                continue;
            }
            let sound_index_1based = read_u32_le(data, e.off + 28).unwrap_or(1);
            let actor_type = entry_to_actor.get(&entry_id).copied().unwrap_or(0);
            doc.sound_triggers.push(TmbSoundTrigger {
                entry_id,
                time,
                unknown_flag,
                path,
                sound_index_1based,
                actor_type,
            });
        } else if !matches!(&e.tag, b"TMDH" | b"TMAL" | b"TMAC" | b"TMTR") {
            let tag_str = String::from_utf8_lossy(&e.tag).into_owned();
            if !doc.skipped_tags.contains(&tag_str) {
                doc.skipped_tags.push(tag_str);
            }
        }
    }

    Ok(doc)
}

/// Expand timed C002 sub-timelines, retaining their native caster/target ownership.
pub(crate) fn load_tmb_with_sub_timelines(
    path: &str,
    read: impl Fn(&str) -> Result<Vec<u8>, String>,
    class_job: Option<u32>,
) -> Result<TmbDocument, String> {
    fn load(
        path: &str,
        read: &impl Fn(&str) -> Result<Vec<u8>, String>,
        ancestors: &mut Vec<String>,
        class_job: Option<u32>,
    ) -> Result<TmbDocument, String> {
        if ancestors.len() >= 16 || ancestors.iter().any(|ancestor| ancestor == path) {
            return Err(format!("recursive TMB sub-timeline: {path}"));
        }
        let mut doc = parse_tmb_for_job(&read(path)?, class_job)?;
        ancestors.push(path.to_owned());
        for (child_path, frame) in std::mem::take(&mut doc.sub_timelines) {
            let mut child = load(&child_path, read, ancestors, class_job)?;
            doc.duration_frames = doc.duration_frames.max(frame.saturating_add(child.duration_frames));
            doc.entry_count = doc.entry_count.saturating_add(child.entry_count);
            for trigger in &mut child.vfx_triggers {
                trigger.time = trigger.time.saturating_add(frame);
            }
            for trigger in &mut child.sound_triggers {
                trigger.time = trigger.time.saturating_add(frame);
            }
            doc.vfx_triggers.extend(child.vfx_triggers);
            doc.sound_triggers.extend(child.sound_triggers);
            for mut color in child.caster_colors {
                color.start = color.start.saturating_add(frame);
                doc.caster_colors.push(color);
            }
        }
        ancestors.pop();
        Ok(doc)
    }

    load(path, &read, &mut Vec::new(), class_job)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_tmb_rejects_short_or_bad_magic_without_panicking() {
        assert!(parse_tmb(&[]).is_err());
        assert!(parse_tmb(b"NOPE12345678").is_err());
    }

    #[test]
    fn parse_tmb_skips_unknown_entries_safely() {
        let mut buf = Vec::new();
        buf.extend_from_slice(b"TMLB");
        buf.extend_from_slice(&28u32.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());
        // Unknown entry C999 (16 bytes)
        buf.extend_from_slice(b"C999");
        buf.extend_from_slice(&16u32.to_le_bytes());
        buf.extend_from_slice(&[0u8; 8]);
        let doc = parse_tmb(&buf).expect("should skip unknown C999");
        assert!(doc.vfx_triggers.is_empty());
        assert!(doc.sound_triggers.is_empty());
        assert_eq!(doc.skipped_tags, vec!["C999".to_string()]);
    }

    #[test]
    fn parse_tmb_extracts_c063_sound_trigger_with_path_time_and_index() {
        let mut buf = Vec::new();
        let scd_path = b"sound/vfx/weponskill/SE_VFX_Wep_Sam_WS2-3_c.scd\0";
        let total_size = (12 + 32 + scd_path.len()) as u32;
        buf.extend_from_slice(b"TMLB");
        buf.extend_from_slice(&total_size.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes()); // entry_count = 1
        // C063 entry at offset 12 (size 32)
        buf.extend_from_slice(b"C063");
        buf.extend_from_slice(&32u32.to_le_bytes());
        buf.extend_from_slice(&16u16.to_le_bytes()); // entry_id
        buf.extend_from_slice(&11u16.to_le_bytes()); // time = 11f
        buf.extend_from_slice(&1u32.to_le_bytes());  // flag
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&24u32.to_le_bytes()); // path_rel relative to off+8 (20 + 24 = 44)
        buf.extend_from_slice(&0u32.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes());  // sound_index_1based = 1
        buf.extend_from_slice(scd_path);

        let doc = parse_tmb(&buf).expect("should parse C063");
        assert_eq!(doc.sound_triggers.len(), 1);
        let st = &doc.sound_triggers[0];
        assert_eq!(st.entry_id, 16);
        assert_eq!(st.time, 11);
        assert_eq!(st.sound_index_1based, 1);
        assert_eq!(st.path, "sound/vfx/weponskill/SE_VFX_Wep_Sam_WS2-3_c.scd");
    }
}
