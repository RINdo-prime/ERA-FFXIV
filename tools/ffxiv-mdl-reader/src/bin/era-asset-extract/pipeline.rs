use crate::{
    codex,
    havok::{self, BoneTrs, ParsedAnimClip, ParsedPap, ParsedSkeleton},
    hkx::{self, Clip},
    read,
    retarget::{self, Options, PoseKind, ScabbardWindow, Side, WeaponCalibration},
    write_new, Result,
};
use glam::{Quat, Vec3};
use ironworks::Ironworks;
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::Path,
    process::Command,
};

type Frames = Vec<Vec<BoneTrs>>;
const BANK: &str = "bt_common/resident/action.pap";
pub const PLAN: &str = include_str!("slots.tsv");

pub fn rig(dir: &Path) -> Result<ParsedSkeleton> {
    let raw = fs::read_to_string(dir.join("rig.tsv")).map_err(|e| e.to_string())?;
    let mut sk = ParsedSkeleton {
        name: "master".into(),
        bone_names: vec![],
        parent_indices: vec![],
        reference_pose: vec![],
        inverse_bind_mats: vec![],
    };
    for line in raw.lines() {
        let mut fields = line.split('\t');
        let name = fields.next().ok_or("missing bone name")?;
        let parent: i16 = fields
            .next()
            .ok_or("missing parent")?
            .parse()
            .map_err(|_| "invalid parent")?;
        let v = fields
            .map(|s| s.parse::<f32>().map_err(|_| "invalid rig TRS".into()))
            .collect::<Result<Vec<_>>>()?;
        if v.len() != 10 || !v.iter().all(|x| x.is_finite()) || parent >= sk.bone_names.len() as i16
        {
            return Err(format!("invalid rig bone {name}"));
        }
        sk.bone_names.push(name.to_string());
        sk.parent_indices.push(parent);
        sk.reference_pose.push(BoneTrs {
            translation: Vec3::from_slice(&v),
            rotation: Quat::from_slice(&v[3..]).normalize(),
            scale: Vec3::from_slice(&v[7..]),
        });
    }
    if sk.bone_names.len() != 150 {
        return Err("unexpected c0000 skeleton".into());
    }
    Ok(sk)
}
fn templates(packer: &str, game: &str) -> Result<Vec<Clip>> {
    let mut cmd = if packer.to_ascii_lowercase().ends_with(".dll") {
        let mut c = Command::new("dotnet");
        c.arg(packer);
        c
    } else {
        Command::new(packer)
    };
    let output = cmd
        .args(["--cleanroom-templates", game])
        .output()
        .map_err(|e| e.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).into_owned());
    }
    let mut bytes = &output.stdout[..];
    let mut clips = vec![];
    for _ in 0..7 {
        let size = crate::mdl::u32_le(bytes, 0)? as usize;
        clips.push(hkx::decode(
            bytes.get(4..4 + size).ok_or("truncated template")?,
        )?);
        bytes = &bytes[4 + size..];
    }
    if !bytes.is_empty() {
        return Err("unexpected data after templates".into());
    }
    Ok(clips)
}

pub fn sample(clip: &ParsedAnimClip, sk: &ParsedSkeleton) -> Frames {
    (0..clip.num_frames)
        .map(|i| clip.sample_pose(sk, i as f32 * clip.frame_duration, false))
        .collect()
}
struct Sources<'a> {
    iw: &'a Ironworks,
    ff: ParsedSkeleton,
    cache: HashMap<String, ParsedPap>,
}
impl Sources<'_> {
    fn load(&mut self, path: &str, idx: usize) -> Result<Frames> {
        if !self.cache.contains_key(path) {
            let data = read(
                self.iw,
                &format!("chara/human/c0101/animation/a0001/{path}"),
            )?;
            let pap = ordered_pap(&data).map_err(|e| format!("{path}: {e}"))?;
            self.cache.insert(path.into(), pap);
        }
        let clip = self.cache[path]
            .clips
            .get(idx)
            .ok_or_else(|| format!("missing {path}#{idx}"))?;
        if clip.num_frames < 2 || clip.track_to_bone.is_empty() {
            return Err(format!("invalid {path}#{idx}"));
        }
        Ok(sample(clip, &self.ff))
    }
    fn action(&mut self, id: u32, path: &str, index: usize) -> Result<Frames> {
        let mut frames = self.load(path, index)?;
        // The W09b RDM LB3 wind-up holds frame 35 for a second tick before
        // the turn. Keep the original release boundary and ease the thumb.
        if id == 702033 {
            if frames.len() != 60 {
                return Err("unexpected RDM LB3 wind-up length".into());
            }
            frames.insert(36, frames[35].clone());
            frames.pop();
            let thumb = self.ff.bone_index("j_oya_b_r").ok_or("missing thumb")?;
            frames[35][thumb] = frames[34][thumb].lerp(frames[36][thumb], 0.2);
        }
        if id == 701011 {
            frames.extend(self.load(BANK, 107)?.into_iter().skip(1).take(18))
        }
        let target: usize = match id {
            701038 => 136,
            701045 | 702004 => 106,
            702001 => 61,
            702033 => 151,
            _ => 0,
        };
        if target > 0 {
            let tail = if id == 702001 {
                self.load(BANK, 90)?
            } else {
                self.load(&path.replace("_start", "_loop"), 0)?
            };
            let cycle = &tail[1..];
            let need = cycle.len().max(target.saturating_sub(frames.len()));
            frames.extend(cycle.iter().cycle().take(need).cloned());
            if id == 702001 {
                frames.extend(self.load(BANK, 91)?.into_iter().skip(1))
            }
        }
        Ok(frames)
    }
}

struct Anchors {
    right: BoneTrs,
    left: BoneTrs,
    hip: BoneTrs,
}
impl Anchors {
    fn new(dir: &Path, er: &ParsedSkeleton) -> Result<Self> {
        let rest = er.compute_model_transforms(&er.reference_pose);
        let local = |id, name: &str| -> Result<BoneTrs> {
            let parent = rest[er.bone_index(name).ok_or("missing anchor bone")?];
            let world = codex::dummy(&dir.join("dummy.tsv"), id)?;
            let inv = parent.rotation.inverse();
            Ok(BoneTrs {
                translation: inv * (world.w_axis.truncate() - parent.translation),
                rotation: (inv * Quat::from_mat4(&world)).normalize(),
                scale: Vec3::ONE,
            })
        };
        Ok(Self {
            right: local(20, "R_Weapon")?,
            left: local(21, "L_Weapon")?,
            hip: local(30, "Pelvis")?,
        })
    }
    fn weapon(&self, id: u32, mode: &str) -> Option<WeaponCalibration> {
        match id / 1000 {
            701 => None,
            702 if mode == "role_variant" => None,
            702 if mode.starts_with("pose") => Some(WeaponCalibration::Hand {
                side: Side::Left,
                dummy: self.left,
            }),
            702 => Some(WeaponCalibration::Rapier {
                right_dummy: self.right,
                left_dummy: self.left,
                hip_dummy: self.hip,
                park_start: matches!(mode, "standalone" | "cast_start"),
                park_end: matches!(mode, "standalone" | "cast_release"),
            }),
            _ => Some(WeaponCalibration::Hand {
                side: Side::Right,
                dummy: self.right,
            }),
        }
    }
}
fn options(id: u32, n: usize, weapon: Option<WeaponCalibration>) -> Options {
    let mut o = Options {
        weapon,
        ..Default::default()
    };
    o.max_xz_excursion = match id {
        701011 | 701038 | 701045 => 0.15,
        701001..=701045 | 702001 => 0.35,
        _ => 0.,
    };
    o.synthetic_rm_z = match id {
        701017 | 704023 | 704024 => Some((2, 14, -8.5)),
        701018 => Some((7, 23, 5.8)),
        _ => None,
    };
    if id == 701037 {
        o.scabbard = Some(ScabbardWindow {
            blend_in_start: 138,
            slide_start: 152,
            lock: 205,
            slide_end: 233,
            blend_out_end: 241,
        })
    }
    if matches!(id, 702065 | 702066) {
        let (start, end, d) = if id == 702065 {
            (0., 12., -25.)
        } else {
            (7., 21., 15.)
        };
        o.authored_rm_z = Some(
            (0..n)
                .map(|i| {
                    let t = ((i as f64 - start) / (end - start)).clamp(0., 1.);
                    (d * (0.5 - 0.5 * (t * std::f64::consts::PI).cos())) as f32
                })
                .collect(),
        );
    }
    o
}

pub fn build(iw: &Ironworks, game: &str, packer: &str, dir: &Path, out: &Path) -> Result<()> {
    fs::create_dir(out).map_err(|e| format!("new output directory required: {e}"))?;
    let ff = havok::parse_sklb(&read(
        iw,
        "chara/human/c0101/skeleton/base/b0001/skl_c0101b0001.sklb",
    )?)?;
    let mut source = Sources {
        iw,
        ff,
        cache: HashMap::new(),
    };
    let er = rig(dir)?;
    let native = templates(packer, game)?;
    let anchors = Anchors::new(dir, &er)?;
    let mut manifest = String::new();
    let mut seen = HashSet::new();
    let mut total = 0;
    let mut peak_mm = 0_f32;
    let mut peak_deg = 0_f64;
    let all: Vec<i16> = (0..150).collect();
    for row in PLAN.lines() {
        let cols: Vec<_> = row.split('\t').collect();
        let [slot, path, index, mode, dur, looping, opts] = cols[..] else {
            return Err(format!("bad row {row}"));
        };
        let id = slot.parse::<u32>().map_err(|_| "invalid slot")?;
        if !seen.insert(id) {
            return Err(format!("duplicate {id}"));
        }
        let src = source.action(id, path, index.parse().map_err(|_| "bad source index")?)?;
        let weapon = anchors.weapon(id, mode);
        let (mut converted, tracks, tcrf, rm) = if let Some(pose) = mode.strip_prefix("pose") {
            let k = pose.parse::<usize>().map_err(|_| "invalid pose")?;
            let template = native.get(k).ok_or("unknown native pose")?;
            let target = sample(&template.anim, &er);
            let motion = if template.motion.is_empty() {
                vec![[0.; 4]; target.len()]
            } else {
                template.motion.clone()
            };
            let kind = if k == 0 {
                PoseKind::Idle
            } else {
                PoseKind::Locomotion
            };
            let v = retarget::retarget_pose(&source.ff, &er, &src, &target, &motion, kind, weapon)
                .map_err(|e| format!("{slot}: {e}"))?;
            (
                v,
                &template.anim.track_to_bone,
                &template.tcrf,
                !template.motion.is_empty(),
            )
        } else {
            let v = retarget::retarget(&source.ff, &er, &src, &options(id, src.len(), weapon))
                .map_err(|e| format!("{slot}: {e}"))?;
            (v, &all, &native[usize::from(id == 702001)].tcrf, true)
        };
        let motion = if rm { &converted.root_motion[..] } else { &[] };
        if !mode.starts_with("pose") {
            if let Some(calibration) = weapon {
                let first = hkx::decode(&hkx::encode(
                    &converted.frames,
                    tracks,
                    motion,
                    tcrf,
                    "master",
                )?)?;
                retarget::refit(
                    &source.ff,
                    &er,
                    &src,
                    &sample(&first.anim, &er),
                    &mut converted.frames,
                    calibration,
                )?;
            }
        }
        let skeleton = if mode.starts_with("pose") {
            "c0000"
        } else {
            "master"
        };
        let bytes = hkx::encode(&converted.frames, tracks, motion, tcrf, skeleton)?;
        let decoded = hkx::decode(&bytes)?;
        for (original, quantized) in converted.frames.iter().zip(sample(&decoded.anim, &er)) {
            for &bone in tracks {
                let i = bone as usize;
                if !crate::compare::valid_transform(&original[i])
                    || !crate::compare::valid_transform(&quantized[i])
                {
                    return Err(format!("invalid transform {slot} bone {bone}"));
                }
                peak_mm = peak_mm
                    .max((original[i].translation - quantized[i].translation).length() * 1000.);
                peak_deg = peak_deg.max(crate::compare::angle(
                    original[i].rotation,
                    quantized[i].rotation,
                ));
                if !original[i].scale.abs_diff_eq(quantized[i].scale, 0.0001) {
                    return Err(format!("scale drift {slot} bone {bone}"));
                }
            }
        }
        if peak_mm > 0.4 || peak_deg > 0.2 {
            return Err(format!(
                "codec error at {slot}: {peak_mm} mm, {peak_deg} deg"
            ));
        }
        if decoded.anim.num_frames as usize != converted.frames.len()
            || decoded.anim.track_to_bone != *tracks
            || decoded.motion != motion
        {
            return Err(format!("failed round trip {id}"));
        }
        let name = format!("a000_{id}.hkx");
        write_new(&out.join(&name), &bytes)?;
        total += converted.frames.len();
        let opts = if opts == "-" { "" } else { opts };
        manifest.push_str(&format!("a000:{id}|{name}|{dur}|{id}|{looping}|{opts}\n"));
    }
    if seen.len() != 236 {
        return Err("incomplete slot plan".into());
    }
    write_new(&out.join("manifest.txt"), manifest.as_bytes())?;
    println!(
        "{} PAP sources, {} slots, {total} frames, codec peak {peak_mm:.5} mm / {peak_deg:.5} deg",
        source.cache.len(),
        seen.len()
    );
    Ok(())
}

/// Authoring indices are Havok animation IDs. The PAP name table can use
/// a different order. Reject missing/duplicate entries instead of falling back.
pub fn ordered_pap(data: &[u8]) -> Result<ParsedPap> {
    let mut pap = havok::parse_pap(data)?;
    let count = crate::mdl::u16_le(data, 8)? as usize;
    let offset = crate::mdl::u32_le(data, 14)? as usize;
    if count != pap.clips.len() {
        return Err("incomplete PAP table".into());
    }
    let mut order = Vec::with_capacity(count);
    for (i, clip) in pap.clips.drain(..).enumerate() {
        order.push((
            crate::mdl::u16_le(data, offset + i * 40 + 34)? as usize,
            clip,
        ));
    }
    order.sort_by_key(|p| p.0);
    for (index, clip) in order {
        if index != pap.clips.len() {
            return Err("invalid PAP animation index".into());
        }
        pap.clips.push(clip);
    }
    Ok(pap)
}
