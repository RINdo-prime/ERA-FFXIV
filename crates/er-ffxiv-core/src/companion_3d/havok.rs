//! Pure-Rust FFXIV `.sklb` (`0021`/`0031`), `.eid` (`die\0` v2101), `.pap` (`pap `),
//! Havok 2014 Binary Tagfile v3 (`1E0DB0CACEFA11D0`), and `hkaSplineCompressedAnimation` decoder.
//!
//! Zero external processes or DLLs; decodes Eos/Selene (`m7001`, 31 bones) and Seraph (`m7105`,
//! 17 bones) skeletons, EID anchors, and all 24 `.pap` animations in `< 1 ms`.

use std::collections::HashMap;
use std::f32::consts::FRAC_1_SQRT_2;

use glam::{Mat4, Quat, Vec3};

use super::mdl::{f32_le, u16_le, u32_le};

/// Local bone transform (FFXIV right-handed space: `+X = left`, `+Y = up`, `+Z = forward`).
#[derive(Debug, Clone, Copy)]
pub struct BoneTrs {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Default for BoneTrs {
    fn default() -> Self {
        Self {
            translation: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            scale: Vec3::ONE,
        }
    }
}

impl BoneTrs {
    #[inline]
    pub fn to_mat4(self) -> Mat4 {
        Mat4::from_scale_rotation_translation(self.scale, self.rotation.normalize(), self.translation)
    }

    /// Havok `hkQsTransform::setMul` (non-inheriting translation scale):
    /// `T = parent.T + parent.R * child.T`,
    /// `R = (parent.R * child.R).normalize()`,
    /// `S = parent.S * child.S`.
    #[inline]
    pub fn mul_havok(self, child: Self) -> Self {
        Self {
            translation: self.translation + self.rotation * child.translation,
            rotation: (self.rotation * child.rotation).normalize(),
            scale: self.scale * child.scale,
        }
    }

    #[inline]
    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let q = if self.rotation.dot(other.rotation) < 0.0 {
            self.rotation.slerp(-other.rotation, t)
        } else {
            self.rotation.slerp(other.rotation, t)
        };
        Self {
            translation: self.translation.lerp(other.translation, t),
            rotation: q.normalize(),
            scale: self.scale.lerp(other.scale, t),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ParsedSkeleton {
    pub name: String,
    pub bone_names: Vec<String>,
    pub parent_indices: Vec<i16>,
    pub reference_pose: Vec<BoneTrs>,
    /// Precomputed inverse bind matrices (`M_bind_model[i].inverse()`).
    pub inverse_bind_mats: Vec<Mat4>,
}

impl ParsedSkeleton {
    pub fn bone_index(&self, name: &str) -> Option<usize> {
        self.bone_names.iter().position(|n| n == name)
    }

    /// Evaluate model-space bone TRS transforms via Havok `hkQsTransform::setMul`
    /// (parent-before-child order, non-inheriting translation scale).
    pub fn compute_model_transforms(&self, local_poses: &[BoneTrs]) -> Vec<BoneTrs> {
        let n = self.bone_names.len();
        let mut out = vec![BoneTrs::default(); n];
        for i in 0..n {
            let local = local_poses
                .get(i)
                .copied()
                .unwrap_or_else(|| self.reference_pose[i]);
            let p = self.parent_indices[i];
            out[i] = if p >= 0 && (p as usize) < i {
                out[p as usize].mul_havok(local)
            } else {
                BoneTrs {
                    translation: local.translation,
                    rotation: local.rotation.normalize(),
                    scale: local.scale,
                }
            };
        }
        out
    }

    /// Evaluate model-space bone matrices from local TRS poses (parent-before-child order).
    pub fn compute_model_matrices(&self, local_poses: &[BoneTrs]) -> Vec<Mat4> {
        self.compute_model_transforms(local_poses)
            .into_iter()
            .map(BoneTrs::to_mat4)
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct EidEntry {
    pub bpid: u32,
    pub bone_name: String,
    pub offset: Vec3,
    pub rotation: Vec3,
}

#[derive(Debug, Clone)]
pub struct ParsedEid {
    pub entries: Vec<EidEntry>,
}

impl ParsedEid {
    pub fn find(&self, bpid: u32) -> Option<&EidEntry> {
        self.entries.iter().find(|e| e.bpid == bpid)
    }
}

#[derive(Debug, Clone)]
enum ScalarTrack {
    Constant(f32),
    Spline {
        degree: u8,
        knots: Vec<f32>,
        values: Vec<f32>,
    },
}

impl ScalarTrack {
    fn eval(&self, frame: f32) -> f32 {
        match self {
            Self::Constant(v) => *v,
            Self::Spline {
                degree,
                knots,
                values,
            } => eval_bspline_scalar(frame, *degree as usize, knots, values),
        }
    }
}

#[derive(Debug, Clone)]
enum QuatTrack {
    Constant(Quat),
    Spline {
        degree: u8,
        knots: Vec<f32>,
        values: Vec<Quat>,
    },
}

impl QuatTrack {
    fn eval(&self, frame: f32) -> Quat {
        match self {
            Self::Constant(q) => *q,
            Self::Spline {
                degree,
                knots,
                values,
            } => eval_bspline_quat(frame, *degree as usize, knots, values),
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SplineTrack {
    pos: [ScalarTrack; 3],
    rot: QuatTrack,
    scl: [ScalarTrack; 3],
}

#[derive(Debug, Clone)]
pub struct ParsedAnimClip {
    pub name: String,
    pub duration_sec: f32,
    pub num_frames: u32,
    pub frame_duration: f32,
    pub max_frames_per_block: u32,
    pub blend_hint: i32,
    /// `track_to_bone[track_idx]` -> skeleton bone index (strictly honors Havok binding!).
    pub track_to_bone: Vec<i16>,
    /// Multi-block Havok spline chunks indexed by `frame / (max_frames_per_block - 1)`.
    pub(crate) blocks: Vec<Vec<SplineTrack>>,
}

impl ParsedAnimClip {
    /// Number of decoded Havok spline blocks in this clip.
    pub fn block_count(&self) -> usize {
        self.blocks.len()
    }

    /// Sample this clip at `time_sec` into `out_pose` (starting from `skeleton.reference_pose`).
    pub fn sample_pose(&self, skeleton: &ParsedSkeleton, time_sec: f32, looping: bool) -> Vec<BoneTrs> {
        let mut pose = skeleton.reference_pose.clone();
        if self.blocks.is_empty() {
            return pose;
        }
        let dur = self.duration_sec.max(1e-4);
        let t = if looping {
            time_sec.rem_euclid(dur)
        } else {
            time_sec.clamp(0.0, dur)
        };
        let frame = if self.frame_duration > 1e-6 {
            (t / self.frame_duration).clamp(0.0, self.num_frames.saturating_sub(1) as f32)
        } else {
            0.0
        };
        let stride = self.max_frames_per_block.saturating_sub(1).max(1) as f32;
        let block_idx = ((frame / stride).floor() as usize).min(self.blocks.len().saturating_sub(1));
        let local_frame = (frame - (block_idx as f32) * stride).max(0.0);
        let tracks = &self.blocks[block_idx];
        for (ti, track) in tracks.iter().enumerate() {
            let Some(&bone_i) = self.track_to_bone.get(ti) else {
                continue;
            };
            if bone_i < 0 || (bone_i as usize) >= pose.len() {
                continue;
            }
            let bi = bone_i as usize;
            let tr = Vec3::new(
                track.pos[0].eval(local_frame),
                track.pos[1].eval(local_frame),
                track.pos[2].eval(local_frame),
            );
            let rot = track.rot.eval(local_frame).normalize();
            let scl = Vec3::new(
                track.scl[0].eval(local_frame),
                track.scl[1].eval(local_frame),
                track.scl[2].eval(local_frame),
            );
            if tr.is_finite() && rot.is_finite() && scl.is_finite() {
                if self.blend_hint == 1 {
                    // Additive animation clip
                    let base = pose[bi];
                    pose[bi] = BoneTrs {
                        translation: base.translation + tr,
                        rotation: (base.rotation * rot).normalize(),
                        scale: base.scale * scl,
                    };
                } else {
                    pose[bi] = BoneTrs {
                        translation: tr,
                        rotation: rot,
                        scale: scl,
                    };
                }
            }
        }
        pose
    }
}

#[derive(Debug, Clone)]
pub struct ParsedPap {
    pub clips: Vec<ParsedAnimClip>,
}

impl ParsedPap {
    pub fn clip(&self, index: u16, name: &str) -> Option<&ParsedAnimClip> {
        if let Some(c) = self.clips.get(index as usize) {
            if name.is_empty() || c.name == name {
                return Some(c);
            }
        }
        self.clips
            .iter()
            .find(|c| c.name == name)
            .or_else(|| self.clips.get(index as usize))
            .or_else(|| self.clips.first())
    }
}

// ============================================================================
//  .eid parser (`die\0` v2101, 64B/entry)
// ============================================================================

pub fn parse_eid(raw: &[u8]) -> Result<ParsedEid, String> {
    if raw.len() < 16 {
        return Err(format!("EID too short ({} < 16)", raw.len()));
    }
    if &raw[0..4] != b"die\0" {
        return Err(format!("invalid EID magic {:?}", &raw[0..4]));
    }
    let count = u32_le(raw, 8)? as usize;
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let off = 16 + i * 64;
        if off + 64 > raw.len() {
            break;
        }
        let name_slice = &raw[off..off + 32];
        let end = name_slice.iter().position(|&b| b == 0).unwrap_or(32);
        let bone_name = String::from_utf8_lossy(&name_slice[..end]).into_owned();
        let bpid = u32_le(raw, off + 32)?;
        let offset = Vec3::new(
            f32_le(raw, off + 36)?,
            f32_le(raw, off + 40)?,
            f32_le(raw, off + 44)?,
        );
        let rotation = Vec3::new(
            f32_le(raw, off + 48)?,
            f32_le(raw, off + 52)?,
            f32_le(raw, off + 56)?,
        );
        entries.push(EidEntry {
            bpid,
            bone_name,
            offset,
            rotation,
        });
    }
    Ok(ParsedEid { entries })
}

// ============================================================================
//  .sklb & .pap container wrappers
// ============================================================================

pub fn parse_sklb(raw: &[u8]) -> Result<ParsedSkeleton, String> {
    if raw.len() < 16 || &raw[0..4] != b"blks" {
        return Err("invalid SKLB header".to_string());
    }
    let hk_off = match &raw[4..8] {
        b"0021" => u16_le(raw, 10)? as usize,
        b"0031" => u32_le(raw, 12)? as usize,
        other => return Err(format!("unsupported SKLB version {:?}", other)),
    };
    if hk_off >= raw.len() {
        return Err(format!("SKLB havok offset 0x{hk_off:X} out of bounds"));
    }
    let tf = parse_tagfile(&raw[hk_off..])?;
    extract_skeleton(&tf)
}

pub fn parse_pap(raw: &[u8]) -> Result<ParsedPap, String> {
    if raw.len() < 26 || &raw[0..4] != b"pap " {
        return Err("invalid PAP header".to_string());
    }
    let anim_cnt = u16_le(raw, 8)? as usize;
    let info_off = u32_le(raw, 14)? as usize;
    let hk_off = u32_le(raw, 18)? as usize;
    let tmb_off = u32_le(raw, 22)? as usize;
    let hk_end = if tmb_off > hk_off && tmb_off <= raw.len() {
        tmb_off
    } else {
        raw.len()
    };
    if hk_off >= hk_end {
        return Err("PAP Havok slice empty".to_string());
    }

    let mut clip_infos = Vec::with_capacity(anim_cnt);
    for i in 0..anim_cnt {
        let o = info_off + i * 40;
        if o + 40 > raw.len() {
            break;
        }
        let ns = &raw[o..o + 32];
        let end = ns.iter().position(|&b| b == 0).unwrap_or(32);
        let name = String::from_utf8_lossy(&ns[..end]).into_owned();
        let hk_idx = u16_le(raw, o + 34)? as usize;
        clip_infos.push((name, hk_idx));
    }

    let tf = parse_tagfile(&raw[hk_off..hk_end])?;
    extract_pap_clips(&tf, &clip_infos)
}

// ============================================================================
//  Havok 2014 Binary Tagfile v3 reader (`1E 0D B0 CA CE FA 11 D0`)
// ============================================================================

const TAGFILE_MAGIC: [u8; 8] = [0x1E, 0x0D, 0xB0, 0xCA, 0xCE, 0xFA, 0x11, 0xD0];

#[derive(Debug, Clone)]
struct TfMember {
    name: String,
    base: u8,
    is_array: bool,
    is_tuple: bool,
    tuple_size: usize,
    class_name: String,
}

#[derive(Debug, Clone)]
struct TfType {
    name: String,
    parent: usize,
    members: Vec<TfMember>,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
enum TfValue {
    Null,
    Byte(u8),
    Int(i64),
    Real(f32),
    Floats(Vec<f32>),
    ObjRef(usize),
    Str(String),
    Bytes(Vec<u8>),
    Ints(Vec<i64>),
    Strs(Vec<String>),
    ObjRefs(Vec<usize>),
    Struct(HashMap<String, TfValue>),
    StructArray(Vec<HashMap<String, TfValue>>),
}

#[derive(Debug, Clone)]
struct TfObject {
    type_name: String,
    fields: HashMap<String, TfValue>,
}

struct Tagfile {
    objects: Vec<TfObject>, // 1-based; index 0 is dummy
}

struct TfCursor<'a> {
    data: &'a [u8],
    pos: usize,
    strings: Vec<String>,
    types: Vec<TfType>, // 1-based; index 0 is dummy
}

impl<'a> TfCursor<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            strings: vec!["<null>".to_string(), String::new()],
            types: vec![TfType {
                name: String::new(),
                parent: 0,
                members: Vec::new(),
            }],
        }
    }

    fn read_u8(&mut self) -> Result<u8, String> {
        let b = *self
            .data
            .get(self.pos)
            .ok_or_else(|| format!("Tagfile EOF at 0x{:X}", self.pos))?;
        self.pos += 1;
        Ok(b)
    }

    fn read_bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        let s = self
            .data
            .get(self.pos..self.pos + n)
            .ok_or_else(|| format!("Tagfile EOF reading {n}B at 0x{:X}", self.pos))?;
        self.pos += n;
        Ok(s)
    }

    fn read_f32(&mut self) -> Result<f32, String> {
        let s = self.read_bytes(4)?;
        Ok(f32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }

    /// Havok signed varint: byte0 bit0=sign, bits1..6=val(6b), bit7=cont; subsequent bytes 7b each.
    fn read_varint(&mut self) -> Result<i64, String> {
        let b0 = self.read_u8()?;
        let neg = (b0 & 1) != 0;
        let mut val = ((b0 >> 1) & 0x3F) as u64;
        let mut shift = 6u32;
        let mut cont = (b0 & 0x80) != 0;
        while cont {
            let b = self.read_u8()?;
            val |= ((b & 0x7F) as u64) << shift;
            shift += 7;
            cont = (b & 0x80) != 0;
        }
        Ok(if neg { -(val as i64) } else { val as i64 })
    }

    fn read_str(&mut self) -> Result<String, String> {
        let n = self.read_varint()?;
        if n == 0 {
            Ok(String::new())
        } else if n == -1 {
            Ok(String::new())
        } else if n < -1 {
            let idx = (-n) as usize;
            Ok(self.strings.get(idx).cloned().unwrap_or_default())
        } else {
            let raw = self.read_bytes(n as usize)?;
            let s = String::from_utf8_lossy(raw).into_owned();
            self.strings.push(s.clone());
            Ok(s)
        }
    }

    fn find_type_by_name(&self, name: &str) -> Option<usize> {
        self.types.iter().position(|t| t.name == name)
    }

    fn all_members(&self, type_idx: usize) -> Vec<TfMember> {
        let mut chain = Vec::new();
        let mut cur = type_idx;
        let mut guard = 0;
        while cur > 0 && cur < self.types.len() && guard < 32 {
            chain.push(cur);
            cur = self.types[cur].parent;
            guard += 1;
        }
        chain.reverse();
        let mut out = Vec::new();
        for ti in chain {
            out.extend(self.types[ti].members.iter().cloned());
        }
        out
    }

    fn read_scalar(&mut self, base: u8, class_name: &str) -> Result<TfValue, String> {
        match base {
            0 => Ok(TfValue::Null),
            1 => Ok(TfValue::Byte(self.read_u8()?)),
            2 => Ok(TfValue::Int(self.read_varint()?)),
            3 => Ok(TfValue::Real(self.read_f32()?)),
            4 | 5 | 6 | 7 => {
                let nf = match base {
                    4 => 4,
                    5 => 8,
                    6 => 12,
                    _ => 16,
                };
                let mut v = Vec::with_capacity(nf);
                for _ in 0..nf {
                    v.push(self.read_f32()?);
                }
                Ok(TfValue::Floats(v))
            }
            8 => Ok(TfValue::ObjRef(self.read_varint()?.max(0) as usize)),
            9 => {
                let ti = self
                    .find_type_by_name(class_name)
                    .ok_or_else(|| format!("unknown Tagfile struct '{class_name}'"))?;
                let fields = self.read_object_fields(ti)?;
                Ok(TfValue::Struct(fields))
            }
            10 => Ok(TfValue::Str(self.read_str()?)),
            other => Err(format!("unsupported Tagfile scalar base type {other}")),
        }
    }

    fn read_member_value(&mut self, m: &TfMember) -> Result<TfValue, String> {
        if m.is_array {
            let count = self.read_varint()?.max(0) as usize;
            if count == 0 {
                return Ok(match m.base {
                    1 => TfValue::Bytes(Vec::new()),
                    2 => TfValue::Ints(Vec::new()),
                    8 => TfValue::ObjRefs(Vec::new()),
                    9 => TfValue::StructArray(Vec::new()),
                    10 => TfValue::Strs(Vec::new()),
                    _ => TfValue::Floats(Vec::new()),
                });
            }
            self.read_array_payload(m.base, &m.class_name, count)
        } else if m.is_tuple {
            self.read_array_payload(m.base, &m.class_name, m.tuple_size)
        } else {
            self.read_scalar(m.base, &m.class_name)
        }
    }

    fn read_array_payload(
        &mut self,
        base: u8,
        class_name: &str,
        count: usize,
    ) -> Result<TfValue, String> {
        match base {
            1 => Ok(TfValue::Bytes(self.read_bytes(count)?.to_vec())),
            2 => {
                let mode = self.read_varint()?;
                if mode == 1 {
                    Ok(TfValue::Bytes(self.read_bytes(count)?.to_vec()))
                } else {
                    let mut v = Vec::with_capacity(count);
                    for _ in 0..count {
                        v.push(self.read_varint()?);
                    }
                    Ok(TfValue::Ints(v))
                }
            }
            3 | 4 | 5 | 6 | 7 => {
                let per = match base {
                    3 => 1,
                    4 => 4,
                    5 => 8,
                    6 => 12,
                    _ => 16,
                };
                let mut v = Vec::with_capacity(count * per);
                for _ in 0..(count * per) {
                    v.push(self.read_f32()?);
                }
                Ok(TfValue::Floats(v))
            }
            8 => {
                let mut v = Vec::with_capacity(count);
                for _ in 0..count {
                    v.push(self.read_varint()?.max(0) as usize);
                }
                Ok(TfValue::ObjRefs(v))
            }
            9 => {
                // Columnar SoA struct array
                let ti = self
                    .find_type_by_name(class_name)
                    .ok_or_else(|| format!("unknown Tagfile struct array '{class_name}'"))?;
                let members = self.all_members(ti);
                let mask_len = members.len().div_ceil(8);
                let mask = self.read_bytes(mask_len)?.to_vec();
                let mut rows: Vec<HashMap<String, TfValue>> =
                    (0..count).map(|_| HashMap::new()).collect();
                for (mi, sm) in members.iter().enumerate() {
                    if ((mask[mi / 8] >> (mi % 8)) & 1) == 0 {
                        continue;
                    }
                    if sm.is_array || sm.is_tuple {
                        for row in &mut rows {
                            let val = self.read_member_value(sm)?;
                            row.insert(sm.name.clone(), val);
                        }
                    } else if sm.base == 2 {
                        let col = self.read_array_payload(2, &sm.class_name, count)?;
                        match col {
                            TfValue::Bytes(bs) => {
                                for (row, b) in rows.iter_mut().zip(bs) {
                                    row.insert(sm.name.clone(), TfValue::Int(b as i64));
                                }
                            }
                            TfValue::Ints(is) => {
                                for (row, v) in rows.iter_mut().zip(is) {
                                    row.insert(sm.name.clone(), TfValue::Int(v));
                                }
                            }
                            _ => {}
                        }
                    } else if sm.base == 1 {
                        let bs = self.read_bytes(count)?;
                        for (row, &b) in rows.iter_mut().zip(bs) {
                            row.insert(sm.name.clone(), TfValue::Byte(b));
                        }
                    } else {
                        for row in &mut rows {
                            let val = self.read_scalar(sm.base, &sm.class_name)?;
                            row.insert(sm.name.clone(), val);
                        }
                    }
                }
                Ok(TfValue::StructArray(rows))
            }
            10 => {
                let mut v = Vec::with_capacity(count);
                for _ in 0..count {
                    v.push(self.read_str()?);
                }
                Ok(TfValue::Strs(v))
            }
            other => Err(format!("unsupported Tagfile array base {other}")),
        }
    }

    fn read_object_fields(&mut self, type_idx: usize) -> Result<HashMap<String, TfValue>, String> {
        let members = self.all_members(type_idx);
        let mask_len = members.len().div_ceil(8);
        let mask = self.read_bytes(mask_len)?.to_vec();
        let mut fields = HashMap::new();
        for (mi, m) in members.iter().enumerate() {
            if ((mask[mi / 8] >> (mi % 8)) & 1) != 0 {
                let val = self.read_member_value(m)?;
                fields.insert(m.name.clone(), val);
            }
        }
        Ok(fields)
    }
}

fn parse_tagfile(raw: &[u8]) -> Result<Tagfile, String> {
    if raw.len() < 10 || raw[0..8] != TAGFILE_MAGIC {
        return Err("invalid Havok Binary Tagfile magic".to_string());
    }
    let mut c = TfCursor::new(raw);
    c.pos = 8;
    let mut objects = vec![TfObject {
        type_name: String::new(),
        fields: HashMap::new(),
    }];

    while c.pos < c.data.len() {
        let tag = c.read_varint()?;
        match tag {
            1 => {
                // TAG_METADATA
                let ver = c.read_varint()?;
                if ver != 3 {
                    return Err(format!("unsupported Havok Tagfile version {ver} (expected 3)"));
                }
            }
            2 => {
                // TAG_TYPE
                let name = c.read_str()?;
                let _version = c.read_varint()?;
                let parent = c.read_varint()?.max(0) as usize;
                let mcnt = c.read_varint()?.max(0) as usize;
                let mut members = Vec::with_capacity(mcnt);
                for _ in 0..mcnt {
                    let mname = c.read_str()?;
                    let mtype = c.read_varint()? as u32;
                    let base = (mtype & 0x0F) as u8;
                    let is_array = (mtype & 0x10) != 0;
                    let is_tuple = (mtype & 0x20) != 0;
                    let tuple_size = if is_tuple {
                        c.read_varint()?.max(0) as usize
                    } else {
                        0
                    };
                    let class_name = if base == 8 || base == 9 {
                        c.read_str()?
                    } else {
                        String::new()
                    };
                    members.push(TfMember {
                        name: mname,
                        base,
                        is_array,
                        is_tuple,
                        tuple_size,
                        class_name,
                    });
                }
                c.types.push(TfType {
                    name,
                    parent,
                    members,
                });
            }
            4 => {
                // TAG_OBJECT_REMEMBER
                let type_idx = c.read_varint()?.max(0) as usize;
                let type_name = c
                    .types
                    .get(type_idx)
                    .map(|t| t.name.clone())
                    .ok_or_else(|| format!("Tagfile invalid type_idx {type_idx}"))?;
                let fields = c.read_object_fields(type_idx)?;
                objects.push(TfObject { type_name, fields });
            }
            7 => break, // TAG_EOF
            other => return Err(format!("unexpected Havok Tagfile tag {other} at 0x{:X}", c.pos)),
        }
    }
    Ok(Tagfile { objects })
}

// ============================================================================
//  Skeleton & SplineCompressedAnimation extraction
// ============================================================================

fn extract_skeleton(tf: &Tagfile) -> Result<ParsedSkeleton, String> {
    let skel = tf
        .objects
        .iter()
        .find(|o| o.type_name == "hkaSkeleton")
        .ok_or("hkaSkeleton not found in SKLB Tagfile")?;
    let name = match skel.fields.get("name") {
        Some(TfValue::Str(s)) => s.clone(),
        _ => String::new(),
    };
    let parent_indices: Vec<i16> = match skel.fields.get("parentIndices") {
        Some(TfValue::Ints(v)) => v.iter().map(|&x| x as i16).collect(),
        Some(TfValue::Bytes(v)) => v.iter().map(|&x| x as i8 as i16).collect(),
        _ => return Err("hkaSkeleton missing parentIndices".to_string()),
    };
    let bone_names: Vec<String> = match skel.fields.get("bones") {
        Some(TfValue::StructArray(rows)) => rows
            .iter()
            .map(|r| match r.get("name") {
                Some(TfValue::Str(s)) => s.clone(),
                _ => String::new(),
            })
            .collect(),
        _ => return Err("hkaSkeleton missing bones".to_string()),
    };
    let ref_floats = match skel.fields.get("referencePose") {
        Some(TfValue::Floats(f)) => f,
        _ => return Err("hkaSkeleton missing referencePose".to_string()),
    };
    let n = bone_names.len();
    if ref_floats.len() < n * 12 {
        return Err(format!(
            "hkaSkeleton referencePose too short ({} < {})",
            ref_floats.len(),
            n * 12
        ));
    }
    let mut reference_pose = Vec::with_capacity(n);
    for i in 0..n {
        let base = i * 12;
        let t = Vec3::new(ref_floats[base], ref_floats[base + 1], ref_floats[base + 2]);
        let r = Quat::from_xyzw(
            ref_floats[base + 4],
            ref_floats[base + 5],
            ref_floats[base + 6],
            ref_floats[base + 7],
        )
        .normalize();
        let s = Vec3::new(ref_floats[base + 8], ref_floats[base + 9], ref_floats[base + 10]);
        reference_pose.push(BoneTrs {
            translation: t,
            rotation: r,
            scale: s,
        });
    }
    let mut out = ParsedSkeleton {
        name,
        bone_names,
        parent_indices,
        reference_pose,
        inverse_bind_mats: Vec::new(),
    };
    let bind_mats = out.compute_model_matrices(&out.reference_pose);
    out.inverse_bind_mats = bind_mats.iter().map(Mat4::inverse).collect();
    Ok(out)
}

fn get_i64(fields: &HashMap<String, TfValue>, key: &str, default: i64) -> i64 {
    match fields.get(key) {
        Some(TfValue::Int(v)) => *v,
        Some(TfValue::Byte(v)) => *v as i64,
        _ => default,
    }
}

fn get_f32(fields: &HashMap<String, TfValue>, key: &str, default: f32) -> f32 {
    match fields.get(key) {
        Some(TfValue::Real(v)) => *v,
        _ => default,
    }
}

fn extract_pap_clips(tf: &Tagfile, clip_infos: &[(String, usize)]) -> Result<ParsedPap, String> {
    let container = tf
        .objects
        .iter()
        .find(|o| o.type_name == "hkaAnimationContainer")
        .ok_or("hkaAnimationContainer not found in PAP Tagfile")?;
    let anim_refs = match container.fields.get("animations") {
        Some(TfValue::ObjRefs(r)) => r.as_slice(),
        _ => &[],
    };
    let bind_refs = match container.fields.get("bindings") {
        Some(TfValue::ObjRefs(r)) => r.as_slice(),
        _ => &[],
    };

    let mut decoded_by_hk_idx: Vec<Option<ParsedAnimClip>> = vec![None; anim_refs.len()];
    for (hk_idx, &anim_oid) in anim_refs.iter().enumerate() {
        let Some(anim_obj) = tf.objects.get(anim_oid) else {
            continue;
        };
        if anim_obj.type_name != "hkaSplineCompressedAnimation" {
            continue;
        }
        let binding_obj = bind_refs
            .iter()
            .filter_map(|&oid| tf.objects.get(oid))
            .find(|b| matches!(b.fields.get("animation"), Some(TfValue::ObjRef(id)) if *id == anim_oid))
            .or_else(|| bind_refs.get(hk_idx).and_then(|&oid| tf.objects.get(oid)));
        let track_to_bone: Vec<i16> = match binding_obj.and_then(|b| b.fields.get("transformTrackToBoneIndices")) {
            Some(TfValue::Ints(v)) => v.iter().map(|&x| x as i16).collect(),
            Some(TfValue::Bytes(v)) => v.iter().map(|&x| x as i16).collect(),
            _ => Vec::new(),
        };
        let blend_hint = binding_obj
            .map(|b| get_i64(&b.fields, "blendHint", 0) as i32)
            .unwrap_or(0);
        let clip = decode_spline_animation(anim_obj, track_to_bone, blend_hint)?;
        decoded_by_hk_idx[hk_idx] = Some(clip);
    }

    let mut clips = Vec::with_capacity(clip_infos.len().max(decoded_by_hk_idx.len()));
    if clip_infos.is_empty() {
        for (i, opt) in decoded_by_hk_idx.into_iter().enumerate() {
            if let Some(mut c) = opt {
                c.name = format!("clip_{i}");
                clips.push(c);
            }
        }
    } else {
        for (name, hk_idx) in clip_infos {
            if let Some(Some(base)) = decoded_by_hk_idx.get(*hk_idx) {
                let mut c = base.clone();
                c.name = name.clone();
                clips.push(c);
            }
        }
    }
    Ok(ParsedPap { clips })
}

fn decode_spline_animation(
    obj: &TfObject,
    track_to_bone: Vec<i16>,
    blend_hint: i32,
) -> Result<ParsedAnimClip, String> {
    let duration_sec = get_f32(&obj.fields, "duration", 1.0);
    let num_tracks = get_i64(&obj.fields, "numberOfTransformTracks", 0).max(0) as usize;
    let num_frames = get_i64(&obj.fields, "numFrames", 1).max(1) as u32;
    let frame_duration = get_f32(&obj.fields, "frameDuration", 1.0 / 30.0);
    let max_frames_per_block = get_i64(&obj.fields, "maxFramesPerBlock", 256).max(2) as u32;
    let data: &[u8] = match obj.fields.get("data") {
        Some(TfValue::Bytes(b)) => b.as_slice(),
        _ => return Err("hkaSplineCompressedAnimation missing data bytes".to_string()),
    };
    let block_offsets: Vec<usize> = match obj.fields.get("blockOffsets") {
        Some(TfValue::Ints(v)) if !v.is_empty() => v.iter().map(|&x| x.max(0) as usize).collect(),
        Some(TfValue::Bytes(v)) if !v.is_empty() => v.iter().map(|&x| x as usize).collect(),
        _ => vec![0],
    };

    let mut blocks = Vec::with_capacity(block_offsets.len());
    for bo in block_offsets {
        blocks.push(unpack_spline_block(data, bo, num_tracks)?);
    }
    let track_to_bone = if track_to_bone.is_empty() {
        (0..num_tracks as i16).collect()
    } else {
        track_to_bone
    };
    Ok(ParsedAnimClip {
        name: String::new(),
        duration_sec,
        num_frames,
        frame_duration,
        max_frames_per_block,
        blend_hint,
        track_to_bone,
        blocks,
    })
}

#[inline]
fn align4(p: usize) -> usize {
    (p + 3) & !3
}

fn read_vec3_spline_or_static(
    data: &[u8],
    pos: &mut usize,
    mask: u8,
    quant_type: u8,
    default_val: f32,
) -> Result<[ScalarTrack; 3], String> {
    let has_spline = (mask & 0x70) != 0;
    let has_static = (mask & 0x07) != 0;
    if !has_spline && !has_static {
        return Ok([
            ScalarTrack::Constant(default_val),
            ScalarTrack::Constant(default_val),
            ScalarTrack::Constant(default_val),
        ]);
    }
    if !has_spline {
        let mut out = [
            ScalarTrack::Constant(default_val),
            ScalarTrack::Constant(default_val),
            ScalarTrack::Constant(default_val),
        ];
        for c in 0..3 {
            if (mask & (1 << c)) != 0 {
                out[c] = ScalarTrack::Constant(f32_le(data, *pos)?);
                *pos += 4;
            }
        }
        return Ok(out);
    }

    let num_items = u16_le(data, *pos)? as usize;
    *pos += 2;
    let degree = *data.get(*pos).ok_or("EOF spline degree")?;
    *pos += 1;
    let n_ctrl = num_items + 1;
    let n_knots = n_ctrl + (degree as usize) + 1;
    let knot_bytes = data
        .get(*pos..*pos + n_knots)
        .ok_or("EOF spline knots")?;
    let knots: Vec<f32> = knot_bytes.iter().map(|&k| k as f32).collect();
    *pos += n_knots;
    *pos = align4(*pos);

    let mut mins = [0.0f32; 3];
    let mut maxs = [0.0f32; 3];
    let mut statics = [default_val; 3];
    for c in 0..3 {
        if (mask & (0x10 << c)) != 0 {
            mins[c] = f32_le(data, *pos)?;
            maxs[c] = f32_le(data, *pos + 4)?;
            *pos += 8;
        } else if (mask & (1 << c)) != 0 {
            statics[c] = f32_le(data, *pos)?;
            *pos += 4;
        }
    }

    let mut ctrl_vals: [Vec<f32>; 3] = [
        if (mask & 0x10) != 0 { Vec::with_capacity(n_ctrl) } else { Vec::new() },
        if (mask & 0x20) != 0 { Vec::with_capacity(n_ctrl) } else { Vec::new() },
        if (mask & 0x40) != 0 { Vec::with_capacity(n_ctrl) } else { Vec::new() },
    ];
    for _ in 0..n_ctrl {
        for c in 0..3 {
            if (mask & (0x10 << c)) != 0 {
                let frac = if quant_type == 0 {
                    let b = *data.get(*pos).ok_or("EOF 8bit spline sample")?;
                    *pos += 1;
                    b as f32 / 255.0
                } else {
                    let v = u16_le(data, *pos)?;
                    *pos += 2;
                    v as f32 / 65535.0
                };
                ctrl_vals[c].push(mins[c] + frac * (maxs[c] - mins[c]));
            }
        }
    }
    *pos = align4(*pos);

    Ok([0, 1, 2].map(|c| {
        if (mask & (0x10 << c)) != 0 {
            ScalarTrack::Spline {
                degree,
                knots: knots.clone(),
                values: std::mem::take(&mut ctrl_vals[c]),
            }
        } else {
            ScalarTrack::Constant(statics[c])
        }
    }))
}

fn unpack_three_comp_40(bytes: &[u8]) -> Quat {
    let raw: u64 = (bytes[0] as u64)
        | ((bytes[1] as u64) << 8)
        | ((bytes[2] as u64) << 16)
        | ((bytes[3] as u64) << 24)
        | ((bytes[4] as u64) << 32);
    const FRAC: f32 = FRAC_1_SQRT_2 / 2047.0;
    let c0 = (((raw & 0xFFF) as i32) - 2047) as f32 * FRAC;
    let c1 = ((((raw >> 12) & 0xFFF) as i32) - 2047) as f32 * FRAC;
    let c2 = ((((raw >> 24) & 0xFFF) as i32) - 2047) as f32 * FRAC;
    let shift = ((raw >> 36) & 0x3) as usize;
    let neg = ((raw >> 38) & 0x1) != 0;
    let mut rem = (1.0 - c0 * c0 - c1 * c1 - c2 * c2).max(0.0).sqrt();
    if neg {
        rem = -rem;
    }
    let q = match shift {
        0 => [rem, c0, c1, c2],
        1 => [c0, rem, c1, c2],
        2 => [c0, c1, rem, c2],
        _ => [c0, c1, c2, rem],
    };
    Quat::from_xyzw(q[0], q[1], q[2], q[3]).normalize()
}

fn unpack_polar_32(c_val: u32) -> Quat {
    const R_MASK: u32 = (1 << 10) - 1;
    const R_FRAC: f32 = 1.0 / (R_MASK as f32);
    const PHI_FRAC: f32 = std::f32::consts::FRAC_PI_2 / 511.0;

    let mut r = ((c_val >> 18) & R_MASK) as f32 * R_FRAC;
    r = 1.0 - r * r;
    let phi_theta = (c_val & 0x3_FFFF) as f32;
    let mut phi = phi_theta.sqrt().floor();
    let mut theta = 0.0f32;
    if phi > 0.0 {
        theta = std::f32::consts::FRAC_PI_4 * (phi_theta - phi * phi) / phi;
        phi *= PHI_FRAC;
    }
    let mag = (1.0 - r * r).max(0.0).sqrt();
    let mut q = [
        phi.sin() * theta.cos() * mag,
        phi.sin() * theta.sin() * mag,
        phi.cos() * mag,
        r,
    ];
    if (c_val & 0x1000_0000) != 0 {
        q[0] = -q[0];
    }
    if (c_val & 0x2000_0000) != 0 {
        q[1] = -q[1];
    }
    if (c_val & 0x4000_0000) != 0 {
        q[2] = -q[2];
    }
    if (c_val & 0x8000_0000) != 0 {
        q[3] = -q[3];
    }
    Quat::from_xyzw(q[0], q[1], q[2], q[3]).normalize()
}

fn read_quantized_quat(data: &[u8], pos: &mut usize, rot_quant: u8) -> Result<Quat, String> {
    match rot_quant {
        0 => {
            let v = u32_le(data, *pos)?;
            *pos += 4;
            Ok(unpack_polar_32(v))
        }
        1 => {
            let b = data
                .get(*pos..*pos + 5)
                .ok_or("EOF reading ThreeComp40 quat")?;
            *pos += 5;
            Ok(unpack_three_comp_40(b))
        }
        2 => {
            // ThreeComp48 (6B) fallback support
            let x = u16_le(data, *pos)?;
            let y = u16_le(data, *pos + 2)?;
            let z = u16_le(data, *pos + 4)?;
            *pos += 6;
            // ThreeComp48 stores the low index bit in x and the high bit in y.
            let shift = ((x >> 15) | ((y >> 15) << 1)) as usize;
            let neg = ((z >> 15) & 1) != 0;
            const FRAC: f32 = FRAC_1_SQRT_2 / 16383.0;
            let c0 = (((x & 0x7FFF) as i32) - 16383) as f32 * FRAC;
            let c1 = (((y & 0x7FFF) as i32) - 16383) as f32 * FRAC;
            let c2 = (((z & 0x7FFF) as i32) - 16383) as f32 * FRAC;
            let mut rem = (1.0 - c0 * c0 - c1 * c1 - c2 * c2).max(0.0).sqrt();
            if neg {
                rem = -rem;
            }
            let q = match shift {
                0 => [rem, c0, c1, c2],
                1 => [c0, rem, c1, c2],
                2 => [c0, c1, rem, c2],
                _ => [c0, c1, c2, rem],
            };
            Ok(Quat::from_xyzw(q[0], q[1], q[2], q[3]).normalize())
        }
        5 => {
            let q = Quat::from_xyzw(
                f32_le(data, *pos)?,
                f32_le(data, *pos + 4)?,
                f32_le(data, *pos + 8)?,
                f32_le(data, *pos + 12)?,
            )
            .normalize();
            *pos += 16;
            Ok(q)
        }
        other => Err(format!("unsupported Havok rotation quantization type {other}")),
    }
}

pub(crate) fn unpack_spline_block(
    data: &[u8],
    block_offset: usize,
    num_tracks: usize,
) -> Result<Vec<SplineTrack>, String> {
    let masks_end = block_offset + num_tracks * 4;
    if masks_end > data.len() {
        return Err("spline block mask table out of bounds".to_string());
    }
    let mut pos = align4(masks_end);
    let mut tracks = Vec::with_capacity(num_tracks);
    for ti in 0..num_tracks {
        let mo = block_offset + ti * 4;
        let qtype = data[mo];
        let pos_mask = data[mo + 1];
        let rot_mask = data[mo + 2];
        let scl_mask = data[mo + 3];
        let pos_q = qtype & 0x03;
        let rot_q = (qtype >> 2) & 0x0F;
        let scl_q = (qtype >> 6) & 0x03;

        let pos_track = read_vec3_spline_or_static(data, &mut pos, pos_mask, pos_q, 0.0)?;

        let rot_track = if (rot_mask & 0xF0) != 0 {
            let num_items = u16_le(data, pos)? as usize;
            pos += 2;
            let degree = *data.get(pos).ok_or("EOF rot degree")?;
            pos += 1;
            let n_ctrl = num_items + 1;
            let n_knots = n_ctrl + (degree as usize) + 1;
            let knots: Vec<f32> = data
                .get(pos..pos + n_knots)
                .ok_or("EOF rot knots")?
                .iter()
                .map(|&k| k as f32)
                .collect();
            pos += n_knots;
            if rot_q == 2 {
                pos = (pos + 1) & !1;
            } else if rot_q == 0 || rot_q == 5 {
                pos = align4(pos);
            }
            let mut vals = Vec::with_capacity(n_ctrl);
            for _ in 0..n_ctrl {
                vals.push(read_quantized_quat(data, &mut pos, rot_q)?);
            }
            pos = align4(pos);
            QuatTrack::Spline {
                degree,
                knots,
                values: vals,
            }
        } else if (rot_mask & 0x0F) != 0 {
            let q = read_quantized_quat(data, &mut pos, rot_q)?;
            pos = align4(pos);
            QuatTrack::Constant(q)
        } else {
            QuatTrack::Constant(Quat::IDENTITY)
        };

        let scl_track = read_vec3_spline_or_static(data, &mut pos, scl_mask, scl_q, 1.0)?;
        tracks.push(SplineTrack {
            pos: pos_track,
            rot: rot_track,
            scl: scl_track,
        });
    }
    Ok(tracks)
}

// ============================================================================
//  Cox-de Boor B-Spline evaluation
// ============================================================================

fn find_knot_span(t: f32, degree: usize, n_ctrl: usize, knots: &[f32]) -> usize {
    if n_ctrl == 0 {
        return 0;
    }
    let last = n_ctrl - 1;
    if t >= knots[n_ctrl] {
        return last;
    }
    if t <= knots[degree] {
        return degree;
    }
    let mut low = degree;
    let mut high = n_ctrl;
    let mut mid = (low + high) / 2;
    while t < knots[mid] || t >= knots[mid + 1] {
        if t < knots[mid] {
            high = mid;
        } else {
            low = mid;
        }
        mid = (low + high) / 2;
        if high <= low + 1 {
            break;
        }
    }
    mid.clamp(degree, last)
}

fn bspline_basis(span: usize, t: f32, degree: usize, knots: &[f32]) -> [f32; 8] {
    let mut n = [0.0f32; 8];
    let mut left = [0.0f32; 8];
    let mut right = [0.0f32; 8];
    n[0] = 1.0;
    let p = degree.min(7);
    for j in 1..=p {
        left[j] = t - knots[span + 1 - j];
        right[j] = knots[span + j] - t;
        let mut saved = 0.0f32;
        for r in 0..j {
            let denom = right[r + 1] + left[j - r];
            let temp = if denom.abs() > 1e-7 {
                n[r] / denom
            } else {
                0.0
            };
            n[r] = saved + right[r + 1] * temp;
            saved = left[j - r] * temp;
        }
        n[j] = saved;
    }
    n
}

fn eval_bspline_scalar(t: f32, degree: usize, knots: &[f32], values: &[f32]) -> f32 {
    if values.is_empty() {
        return 0.0;
    }
    if values.len() == 1 || degree == 0 || knots.len() <= values.len() || degree >= knots.len() {
        return values[0];
    }
    let t = t.clamp(knots[degree], knots[values.len()]);
    let span = find_knot_span(t, degree, values.len(), knots);
    let basis = bspline_basis(span, t, degree, knots);
    let mut sum = 0.0f32;
    for i in 0..=degree.min(7) {
        let idx = span.saturating_sub(degree) + i;
        if let Some(&v) = values.get(idx) {
            sum += basis[i] * v;
        }
    }
    sum
}

fn eval_bspline_quat(t: f32, degree: usize, knots: &[f32], values: &[Quat]) -> Quat {
    if values.is_empty() {
        return Quat::IDENTITY;
    }
    if values.len() == 1 || degree == 0 || knots.len() <= values.len() || degree >= knots.len() {
        return values[0];
    }
    let t = t.clamp(knots[degree], knots[values.len()]);
    let span = find_knot_span(t, degree, values.len(), knots);
    let basis = bspline_basis(span, t, degree, knots);
    let mut acc = [0.0f32; 4];
    let mut ref_q: Option<Quat> = None;
    for i in 0..=degree.min(7) {
        let idx = span.saturating_sub(degree) + i;
        if let Some(&q_raw) = values.get(idx) {
            let q = match ref_q {
                Some(rq) if rq.dot(q_raw) < 0.0 => -q_raw,
                Some(_) => q_raw,
                None => {
                    ref_q = Some(q_raw);
                    q_raw
                }
            };
            let w = basis[i];
            acc[0] += q.x * w;
            acc[1] += q.y * w;
            acc[2] += q.z * w;
            acc[3] += q.w * w;
        }
    }
    let out = Quat::from_xyzw(acc[0], acc[1], acc[2], acc[3]);
    if out.length_squared() > 1e-8 {
        out.normalize()
    } else {
        Quat::IDENTITY
    }
}
