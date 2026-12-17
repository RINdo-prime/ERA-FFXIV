//! Piecewise-linear B-splines with shared block endpoints. Preserve constant
//! axes exactly; use 16-bit ranges and smallest-three quaternion encoding.
use crate::{havok::BoneTrs, Result};
use glam::{Quat, Vec3};
pub(super) fn align(out: &mut Vec<u8>, a: usize) {
    out.resize(out.len().next_multiple_of(a), 0)
}
fn knots(out: &mut Vec<u8>, n: usize) {
    out.extend(((n - 1) as u16).to_le_bytes());
    out.extend([1, 0]);
    out.extend((0..n).map(|v| v as u8));
    out.push((n - 1) as u8);
}
fn vector(out: &mut Vec<u8>, v: &[Vec3], default: f32) -> u8 {
    let lo = v.iter().copied().reduce(Vec3::min).unwrap();
    let hi = v.iter().copied().reduce(Vec3::max).unwrap();
    let mut mask = 0u8;
    for i in 0..3 {
        if hi[i] - lo[i] > 1e-7 {
            mask |= 16 << i
        } else if lo[i] != default {
            mask |= 1 << i
        }
    }
    if mask & 0x70 != 0 {
        knots(out, v.len());
        align(out, 4)
    }
    for i in 0..3 {
        if mask & (17 << i) != 0 {
            out.extend(lo[i].to_le_bytes())
        }
        if mask & (16 << i) != 0 {
            out.extend(hi[i].to_le_bytes())
        }
    }
    if mask & 0x70 != 0 {
        for p in v {
            for i in 0..3 {
                if mask & (16 << i) != 0 {
                    let t = (((p[i] - lo[i]) / (hi[i] - lo[i])) * 65535.).round() as u16;
                    out.extend(t.to_le_bytes());
                }
            }
        }
        align(out, 4);
    }
    mask
}
fn quat(out: &mut Vec<u8>, q: Quat) {
    let q = q.normalize().to_array();
    let k = (0..4)
        .max_by(|&a, &b| q[a].abs().total_cmp(&q[b].abs()))
        .unwrap();
    let mut word = (k as u64) << 36 | ((q[k] < 0.) as u64) << 38;
    for (i, j) in (0..4).filter(|&i| i != k).enumerate() {
        // The ER encoder truncates the signed value before applying the bias.
        let val =
            ((q[j] * std::f32::consts::SQRT_2 * 2047.).trunc() + 2047.).clamp(0., 4094.) as u64;
        word |= val << (12 * i);
    }
    out.extend(&word.to_le_bytes()[..5]);
}
pub(super) fn block(out: &mut Vec<u8>, frames: &[Vec<BoneTrs>], bones: &[i16]) -> Result<()> {
    let start = out.len();
    out.resize(start + bones.len() * 4, 0);
    for (i, &b) in bones.iter().enumerate() {
        let m = start + i * 4;
        let mut pos = vec![];
        let mut rot = vec![];
        let mut scl = vec![];
        for f in frames {
            let x = f.get(b as usize).ok_or("invalid target track")?;
            if !x.translation.is_finite() || !x.rotation.is_normalized() || !x.scale.is_finite() {
                return Err(format!("invalid transform at {b}"));
            }
            pos.push(x.translation);
            let mut q = x.rotation;
            if rot.last().is_some_and(|&prev| q.dot(prev) < 0.) {
                q = -q
            }
            rot.push(q);
            scl.push(x.scale);
        }
        out[m] = 0x45;
        out[m + 1] = vector(out, &pos, 0.);
        if rot.iter().all(|&q| q.abs_diff_eq(rot[0], 1e-7)) {
            if rot[0] != Quat::IDENTITY {
                out[m + 2] = 0xf;
                quat(out, rot[0])
            }
        } else {
            out[m + 2] = 0xf0;
            knots(out, rot.len());
            for q in rot {
                quat(out, q)
            }
        }
        align(out, 4);
        out[m + 3] = vector(out, &scl, 1.);
    }
    align(out, 16);
    Ok(())
}
