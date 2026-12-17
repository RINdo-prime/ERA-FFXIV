//! TLHD tracks consumed by JobHudRDM0. No client assets are bundled.

use std::collections::BTreeMap;

pub(super) const IDENTITY_COLOR: [i16; 6] = [100, 100, 100, 0, 0, 0];

#[derive(Clone, Copy, Default, Debug)]
pub(super) struct Pose {
    pub position: Option<[f32; 2]>,
    pub rotation: Option<f32>,
    pub scale: Option<[f32; 2]>,
    pub alpha: Option<f32>,
    pub color: Option<[i16; 6]>,
}

#[derive(Default)]
pub(super) struct Timelines(BTreeMap<u32, Track>);

#[derive(Default)]
struct Track {
    ranges: Vec<FrameRange>,
    labels: BTreeMap<u16, u32>,
}

struct FrameRange {
    first: u32,
    last: u32,
    curves: Vec<Curve>,
}

struct Curve {
    usage: u16,
    keys: Vec<Key>,
}

struct Key {
    frame: u32,
    linear: bool,
    value: [f32; 6],
}

fn u16_at(bytes: &[u8], offset: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(offset..offset + 2)?.try_into().ok()?,
    ))
}

fn u32_at(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

/// Split a nested TLHD record using its inclusive byte length.
fn record<'a>(bytes: &mut &'a [u8], size: usize, header: usize) -> Option<&'a [u8]> {
    if size < header {
        return None;
    }
    let (head, tail) = bytes.split_at_checked(size)?;
    *bytes = tail;
    Some(head)
}

impl Timelines {
    pub fn parse(raw: &[u8]) -> Option<Self> {
        let atkh = u32_at(raw, 8)? as usize;
        let offset = u32_at(raw, atkh + 20)? as usize;
        let chunk = raw.get(atkh.checked_add(offset)?..)?;
        if chunk.get(..8)? != b"tlhd0100" {
            return None;
        }
        let track_count = u32_at(chunk, 8)?;
        let mut bytes = chunk.get(16..)?;
        let mut tracks = BTreeMap::new();
        for _ in 0..track_count {
            let size = u32_at(bytes, 4)? as usize;
            let track = record(&mut bytes, size, 12)?;
            let id = u32_at(track, 0)?;
            let curve_ranges = u16_at(track, 8)?;
            let label_ranges = u16_at(track, 10)?;
            let mut frames = &track[12..];
            let mut parsed = Track::default();
            for index in 0..u32::from(curve_ranges) + u32::from(label_ranges) {
                let size = u32_at(frames, 8)? as usize;
                let range = record(&mut frames, size, 16)?;
                let first = u32_at(range, 0)?;
                let last = u32_at(range, 4)?;
                let count = u32_at(range, 12)?;
                let mut groups = &range[16..];
                let mut curves = Vec::new();
                for _ in 0..count {
                    let size = u16_at(groups, 4)? as usize;
                    let group = record(&mut groups, size, 8)?;
                    let usage = u16_at(group, 0)?;
                    let kind = u16_at(group, 2)?;
                    let count = u16_at(group, 6)?;
                    let mut key_bytes = &group[8..];
                    let mut keys = Vec::new();
                    for _ in 0..count {
                        let size = u16_at(key_bytes, 4)? as usize;
                        let raw = record(&mut key_bytes, size, 16)?;
                        let frame = u32_at(raw, 0)?;
                        if index >= u32::from(curve_ranges) && kind == 25 {
                            let id = u16_at(raw, 16)?;
                            if id != 0 {
                                parsed.labels.insert(id, frame);
                            }
                        } else if let Some(value) = decode_key(usage, kind, &raw[16..]) {
                            // JobHudRDM0's sampled groups use only step and linear interpolation.
                            if raw[6] > 1 {
                                return None;
                            }
                            keys.push(Key {
                                frame,
                                linear: raw[6] == 1,
                                value,
                            });
                        }
                    }
                    if !keys.is_empty() {
                        curves.push(Curve { usage, keys });
                    }
                }
                if !curves.is_empty() {
                    parsed.ranges.push(FrameRange {
                        first,
                        last,
                        curves,
                    });
                }
            }
            tracks.insert(id, parsed);
        }
        Some(Self(tracks))
    }

    pub fn sample(&self, id: u32, frame: u32) -> Pose {
        let mut pose = Pose::default();
        let range = self.0.get(&id).and_then(|track| {
            track
                .ranges
                .iter()
                .find(|range| (range.first..=range.last).contains(&frame))
        });
        if let Some(range) = range {
            for curve in &range.curves {
                let key = curve.keys.partition_point(|key| key.frame <= frame);
                let Some(start) = key.checked_sub(1).and_then(|i| curve.keys.get(i)) else {
                    continue;
                };
                let mut value = start.value;
                if let Some(end) = curve.keys.get(key).filter(|_| start.linear) {
                    let fraction = (frame - start.frame) as f32 / (end.frame - start.frame) as f32;
                    for (channel, end) in value.iter_mut().zip(end.value) {
                        *channel += (end - *channel) * fraction;
                    }
                }
                match curve.usage {
                    0 => pose.position = Some([value[0], value[1]]),
                    1 => pose.rotation = Some(value[0]),
                    2 => pose.scale = Some([value[0], value[1]]),
                    3 => pose.alpha = Some(value[0]),
                    4 => pose.color = Some(value.map(|channel| channel.round() as i16)),
                    _ => {}
                }
            }
        }
        pose
    }

    pub fn label(&self, track: u32, label: u16) -> Option<u32> {
        self.0.get(&track)?.labels.get(&label).copied()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }
}

fn decode_key(usage: u16, kind: u16, raw: &[u8]) -> Option<[f32; 6]> {
    let mut result = [0.0; 6];
    match (usage, kind) {
        (0 | 2, 1) | (1, 0) => {
            result[0] = f32::from_bits(u32_at(raw, 0)?);
            if kind == 1 {
                result[1] = f32::from_bits(u32_at(raw, 4)?);
            }
        }
        (3, 6) => result[0] = f32::from(*raw.first()?),
        (4, 24) => {
            for (i, channel) in result.iter_mut().enumerate() {
                *channel = f32::from(u16_at(raw, i * 2)? as i16);
            }
        }
        _ => return None,
    }
    result
        .iter()
        .all(|value| value.is_finite())
        .then_some(result)
}
