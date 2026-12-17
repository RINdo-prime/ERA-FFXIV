//! hk2018 TAG0, fixed ER 1.16 animation compendium. No embedded file template.
use crate::{
    havok::{unpack_spline_block, ParsedAnimClip},
    mdl::{f32_le, u32_le},
    Result,
};
mod spline;

pub struct Clip {
    pub anim: ParsedAnimClip,
    pub motion: Vec<[f32; 4]>,
    pub tcrf: Vec<u8>,
}
fn section<'a>(mut bytes: &'a [u8], name: &[u8; 4]) -> Result<&'a [u8]> {
    while bytes.len() >= 8 {
        let len = (u32_le(bytes, 0)?.swap_bytes() & 0x3fffffff) as usize;
        if len < 8 || len > bytes.len() {
            return Err("invalid HKX section".into());
        }
        if &bytes[4..8] == name {
            return Ok(&bytes[8..len]);
        }
        bytes = &bytes[len..];
    }
    Err(format!("missing section {name:?}"))
}
pub fn decode(bytes: &[u8]) -> Result<Clip> {
    let tag = section(bytes, b"TAG0")?;
    if section(tag, b"SDKV")? != b"20180100" {
        return Err("expected hk2018".into());
    }
    let tcrf = section(tag, b"TCRF")?.to_vec();
    let data = section(tag, b"DATA")?;
    let items = section(section(tag, b"INDX")?, b"ITEM")?;
    let item = |idx: usize, kind: u32, stride: usize| -> Result<&[u8]> {
        let i = idx * 12;
        if u32_le(items, i)? != kind {
            return Err(format!("unexpected ITEM {idx} (expected {kind:x})"));
        }
        let offset = u32_le(items, i + 4)? as usize;
        let count = u32_le(items, i + 8)? as usize;
        data.get(offset..offset + count * stride)
            .ok_or_else(|| format!("bad bounds for ITEM {idx}"))
    };
    let find = |kind: u32| -> Result<usize> {
        items
            .chunks_exact(12)
            .position(|i| i[..4] == kind.to_le_bytes())
            .ok_or_else(|| format!("missing ITEM type {kind:x}"))
    };
    let index = find(0x100000d8)?;
    let a = item(index, 0x100000d8, 176)?;
    let binding = item(find(0x10000041)?, 0x10000041, 88)?;
    let skeleton = item(u32_le(binding, 24)? as usize, 0x2000002c, 1)?;
    let name = std::str::from_utf8(skeleton.strip_suffix(&[0]).ok_or("bad skeleton string")?)
        .map_err(|_| "invalid skeleton name")?
        .to_owned();
    if u32_le(binding, 32)? != index as u32 || u32_le(a, 24)? != 3 {
        return Err("bad spline binding".into());
    }
    let tracks = u32_le(a, 32)? as usize;
    let bones = item(u32_le(binding, 40)? as usize, 0x20000054, 2)?;
    let track_to_bone: Vec<_> = bones
        .chunks_exact(2)
        .map(|s| i16::from_le_bytes([s[0], s[1]]))
        .collect();
    let num_frames = u32_le(a, 64)?;
    let duration_sec = f32_le(a, 28)?;
    let frame_duration = f32_le(a, 88)?;
    let max_frames_per_block = u32_le(a, 72)?;
    if tracks != track_to_bone.len()
        || !(1..=150).contains(&tracks)
        || track_to_bone.iter().any(|i| !(0..150).contains(i))
        || !(2..=10000).contains(&num_frames)
        || max_frames_per_block != 256
        || !duration_sec.is_finite()
        || !frame_duration.is_finite()
        || (duration_sec - (num_frames - 1) as f32 / 30.).abs() > 1e-4
        || (frame_duration - 1. / 30.).abs() > 1e-6
    {
        return Err(format!(
            "invalid animation metadata {tracks}t {num_frames}f {duration_sec}s"
        ));
    }
    let offsets = item(u32_le(a, 96)? as usize, 0x2000002b, 4)?;
    let compressed = item(u32_le(a, 160)? as usize, 0x200000bf, 1)?;
    if offsets.len() != 4 * u32_le(a, 68)? as usize
        || offsets.len() / 4 != (num_frames as usize - 1).div_ceil(255)
    {
        return Err("inconsistent HKX blocks".into());
    }
    let mut blocks = vec![];
    for off in offsets.chunks_exact(4) {
        blocks.push(unpack_spline_block(
            compressed,
            u32_le(off, 0)? as usize,
            tracks,
        )?);
    }
    let mut motion = vec![];
    if u32_le(a, 40)? != 0 {
        let reference = item(u32_le(a, 40)? as usize, 0x100000d9, 88)?;
        for row in item(u32_le(reference, 72)? as usize, 0x200000a9, 16)?.chunks_exact(16) {
            motion.push([
                f32_le(row, 0)?,
                f32_le(row, 4)?,
                f32_le(row, 8)?,
                f32_le(row, 12)?,
            ]);
        }
        if motion.len() != num_frames as usize || !motion.iter().flatten().all(|v| v.is_finite()) {
            return Err("invalid motion samples".into());
        }
    }
    Ok(Clip {
        anim: ParsedAnimClip {
            name,
            duration_sec,
            num_frames,
            frame_duration,
            max_frames_per_block,
            blend_hint: 0,
            track_to_bone,
            blocks,
        },
        motion,
        tcrf,
    })
}

fn chunk(dst: &mut Vec<u8>, name: &[u8; 4], body: &[u8], leaf: bool) {
    let size = (body.len() as u32 + 8) | if leaf { 0x40000000 } else { 0 };
    dst.extend(size.to_be_bytes());
    dst.extend(name);
    dst.extend(body);
}
fn put(buf: &mut [u8], off: usize, v: usize) {
    buf[off..off + 4].copy_from_slice(&(v as u32).to_le_bytes());
}
pub fn encode(
    frames: &[Vec<crate::havok::BoneTrs>],
    bones: &[i16],
    motion: &[[f32; 4]],
    tcrf: &[u8],
    skeleton: &str,
) -> Result<Vec<u8>> {
    let n = frames.len();
    if !(2..=10000).contains(&n) || (!motion.is_empty() && motion.len() != n) || tcrf.len() != 24 {
        return Err("bad encoder input".into());
    }
    let mut storage = Vec::new();
    let mut offsets = vec![];
    let mut float_offsets = vec![];
    for start in (0..n - 1).step_by(255) {
        offsets.push(storage.len() as u32);
        spline::block(&mut storage, &frames[start..n.min(start + 256)], bones)?;
        float_offsets.push(storage.len() as u32 - offsets.last().unwrap());
    }
    let mut data = vec![0; 416];
    let mut items = vec![
        (0, 0, 0),
        (0x10000001, 0, 1),
        (0x20000003, 16, 1),
        (0x1000002d, 96, 1),
        (0x2000002c, 40, 27),
        (0x2000002c, 68, 22),
        (0x20000035, 208, 1),
        (0x20000037, 224, 1),
        (0x100000d8, 232, 1),
        (0x10000041, 0, 1),
    ];
    let rm = !motion.is_empty();
    if rm {
        items.push((0x100000d9, 0, 1))
    }
    let base = items.len();
    data[40..67].copy_from_slice(b"Merged Animation Container\0");
    data[68..90].copy_from_slice(b"hkaAnimationContainer\0");
    for (p, v) in [
        (0, 2),
        (16, 4),
        (24, 5),
        (32, 3),
        (136, 6),
        (152, 7),
        (208, 8),
        (224, 9),
    ] {
        put(&mut data, p, v)
    }
    let dur = ((n - 1) as f32 / 30.).to_bits() as usize;
    for (p, v) in [
        (24, 3),
        (28, dur),
        (32, bones.len()),
        (40, if rm { 10 } else { 0 }),
        (64, n),
        (68, offsets.len()),
        (72, 256),
        (76, bones.len() * 4),
        (80, 8.5f32.to_bits() as usize),
        (84, (1f32 / 8.5).to_bits() as usize),
        (88, (1f32 / 30.).to_bits() as usize),
        (96, base),
        (112, base + 1),
        (160, base + 2),
    ] {
        put(&mut data, 232 + p, v)
    }
    for arr in [offsets, float_offsets] {
        items.push((0x2000002b, data.len(), arr.len()));
        data.extend(arr.into_iter().flat_map(u32::to_le_bytes));
        spline::align(&mut data, 16);
    }
    items.push((0x200000bf, data.len(), storage.len()));
    data.extend(storage);
    let bind = data.len();
    items[9].1 = bind;
    data.resize(bind + 96, 0);
    put(&mut data, bind + 24, base + 4);
    put(&mut data, bind + 32, 8);
    put(&mut data, bind + 40, base + 3);
    items.push((0x20000054, data.len(), bones.len()));
    data.extend(bones.iter().flat_map(|v| v.to_le_bytes()));
    items.push((0x2000002c, data.len(), skeleton.len() + 1));
    data.extend(skeleton.as_bytes());
    data.push(0);
    spline::align(&mut data, 16);
    let reference = data.len();
    if rm {
        items[10].1 = reference;
        data.resize(reference + 96, 0);
        for (p, v) in [
            (36, 1f32.to_bits() as usize),
            (56, 1f32.to_bits() as usize),
            (64, dur),
            (72, base + 5),
        ] {
            put(&mut data, reference + p, v)
        }
        items.push((0x200000a9, data.len(), n));
        data.extend(motion.iter().flatten().flat_map(|v| v.to_le_bytes()));
    }
    let mut ptch = Vec::new();
    for (ty, refs) in [
        (2, vec![0]),
        (7, vec![16, 24, bind + 24]),
        (8, vec![32]),
        (47, vec![136]),
        (48, vec![152]),
        (53, vec![208, bind + 32]),
        (55, vec![224]),
        (71, vec![bind + 40]),
        (80, vec![272]),
        (181, vec![328, 344]),
        (183, vec![392]),
        (218, vec![reference + 72]),
    ] {
        if !rm && matches!(ty, 80 | 218) {
            continue;
        }
        ptch.extend(
            [ty, refs.len()]
                .into_iter()
                .chain(refs)
                .flat_map(|v| (v as u32).to_le_bytes()),
        );
    }
    let mut index = vec![];
    let table = items
        .into_iter()
        .flat_map(|(t, o, n)| [t, o, n])
        .flat_map(|v| (v as u32).to_le_bytes())
        .collect::<Vec<_>>();
    chunk(&mut index, b"ITEM", &table, true);
    chunk(&mut index, b"PTCH", &ptch, true);
    let mut tag = vec![];
    chunk(&mut tag, b"SDKV", b"20180100", true);
    chunk(&mut tag, b"DATA", &data, true);
    chunk(&mut tag, b"TCRF", tcrf, true);
    chunk(&mut tag, b"INDX", &index, false);
    let mut hkx = vec![];
    chunk(&mut hkx, b"TAG0", &tag, false);
    Ok(hkx)
}
