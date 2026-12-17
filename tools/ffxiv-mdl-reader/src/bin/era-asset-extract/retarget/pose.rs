#[path = "pose/ik.rs"]
mod ik;

use super::{
    finish, fk, joints, parent_world, reflect_rotation, source_bone, twist, twist_parent, weapon,
    Joint, Retargeted, Rig, WeaponCalibration,
};
use crate::havok::{BoneTrs, ParsedSkeleton};
use glam::{DQuat, DVec3};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PoseKind {
    Idle,
    Locomotion,
}

pub fn retarget_pose(
    ff: &ParsedSkeleton,
    er: &ParsedSkeleton,
    frames: &[Vec<BoneTrs>],
    native_frames: &[Vec<BoneTrs>],
    native_root_motion: &[[f32; 4]],
    kind: PoseKind,
    weapon: Option<WeaponCalibration>,
) -> Result<Retargeted, String> {
    if frames.len() < 2
        || native_frames.len() < 2
        || native_frames.len() != native_root_motion.len()
        || native_root_motion.iter().flatten().any(|v| !v.is_finite())
    {
        return Err(
            "Expected source/native pose cycles and one finite root motion sample per native frame"
                .into(),
        );
    }
    // The PAP-backed Scholar and Dark Knight pose authoring drops source scale.
    // Samurai and Red Mage used full local TRS samples.
    let source_scale = !matches!(
        weapon,
        Some(WeaponCalibration::Hand {
            side: weapon::Side::Right,
            ..
        })
    );
    let ff = Rig::new(ff, source_scale)?;
    let er = Rig::new(er, true)?;
    let native = native_frames
        .iter()
        .map(|row| joints(row, er.names.len(), true))
        .collect::<Result<Vec<_>, _>>()?;
    let native_world: Vec<_> = native.iter().map(|p| fk(er.parents, p)).collect();

    let mut cycle = frames
        .iter()
        .map(|row| joints(row, ff.names.len(), source_scale))
        .collect::<Result<Vec<_>, _>>()?;
    close_source_cycle(&mut cycle);
    let phase = if kind == PoseKind::Locomotion {
        best_phase(&ff, &er, &cycle, &native_world)?
    } else {
        0.0
    };
    let last = native.len() - 1;
    let src_worlds: Vec<_> = (0..=last)
        .map(|i| {
            let (a, b, weight) = cyclic_sample(cycle.len() - 1, i as f64 / last as f64 + phase);
            let frame: Vec<_> = cycle[a]
                .iter()
                .zip(&cycle[b])
                .map(|(&a, &b)| a.interpolate(b, weight))
                .collect();
            fk(ff.parents, &frame)
        })
        .collect();

    let mappings: Vec<_> = er
        .names
        .iter()
        .map(|name| {
            let leg = ["_Thigh", "_Calf", "_Foot", "_Toe0"]
                .iter()
                .any(|suffix| name.ends_with(suffix));
            if root_bone(name) || (kind == PoseKind::Locomotion && (leg || name.contains("Finger")))
            {
                None
            } else {
                source_bone(&ff, name)
            }
        })
        .collect();
    let mut output = Vec::with_capacity(native.len());
    for (source, base) in src_worlds.iter().zip(&native) {
        let mut local = base.clone();
        let mut world = Vec::with_capacity(local.len());
        for (i, map) in mappings.iter().enumerate() {
            let parent = parent_world(er.parents, &world, i);
            if let Some(j) = *map {
                let desired =
                    reflect_rotation(source[j].q * ff.world[j].q.conjugate()) * er.world[i].q;
                let q = parent.q.conjugate() * desired;
                local[i].q = if er.names[i] == "Pelvis" && kind == PoseKind::Locomotion {
                    local[i].q.slerp(q, 0.20)
                } else {
                    q
                };
            }
            world.push(parent.compose(local[i]));
        }
        for (i, name) in er.names.iter().enumerate() {
            if let Some(k) = twist_parent(&er, name) {
                let delta = er.local[k].q.conjugate() * local[k].q;
                local[i] = er.local[i];
                local[i].q *= DQuat::from_rotation_x(-twist(delta, DVec3::X));
            }
        }
        output.push(local);
    }

    for side in ["L", "R"] {
        ik::pose_leg(&er, &mut output, &native, &native_world, side, kind)?;
    }
    for (i, name) in er.names.iter().enumerate() {
        if !root_bone(name) {
            output[last][i] = output[0][i];
        }
    }
    if let Some(calibration) = weapon {
        weapon::calibrate(&ff, &er, &src_worlds, &mut output, calibration, true)?;
    }
    Ok(finish(output, native_root_motion.to_vec()))
}

fn root_bone(name: &str) -> bool {
    matches!(name, "Master" | "RootPos" | "RootRotY" | "RootRotXZ")
}

fn close_source_cycle(cycle: &mut [Vec<Joint>]) {
    let last = cycle.len() - 1;
    let first_frame = cycle[0].clone();
    let deltas: Vec<_> = cycle[last]
        .iter()
        .zip(&first_frame)
        .map(|(end, first)| Joint {
            p: (end.q.conjugate() * (first.p - end.p)) / end.s,
            q: end.q.conjugate() * first.q,
            s: first.s / end.s,
        })
        .collect();
    for (i, frame) in cycle.iter_mut().enumerate().take(last).skip(1) {
        let phase = i as f64 / last as f64;
        for (joint, delta) in frame.iter_mut().zip(&deltas) {
            *joint = joint.compose(Joint::ID.interpolate(*delta, phase));
        }
    }
    cycle[last] = first_frame;
}

fn cyclic_sample(period: usize, phase: f64) -> (usize, usize, f64) {
    let position = phase.rem_euclid(1.0) * period as f64;
    let floor = position.floor();
    let index = floor as usize % period;
    (index, (index + 1) % period, position - floor)
}

fn best_phase(
    ff: &Rig<'_>,
    er: &Rig<'_>,
    cycle: &[Vec<Joint>],
    native: &[Vec<Joint>],
) -> Result<f64, String> {
    fn toes(world: &[Joint], left: usize, right: usize, hip: usize, sign: f64) -> [f64; 4] {
        let (l, r, p) = (world[left].p, world[right].p, world[hip].p);
        [(l.z - p.z) * sign, (r.z - p.z) * sign, l.y, r.y]
    }
    let (fl, fr, fp) = (
        ff.bone("j_asi_e_l")?,
        ff.bone("j_asi_e_r")?,
        ff.bone("j_kosi")?,
    );
    let (el, eright, ep) = (er.bone("L_Toe0")?, er.bone("R_Toe0")?, er.bone("Pelvis")?);
    let src: Vec<_> = cycle
        .iter()
        .map(|row| toes(&fk(ff.parents, row), fl, fr, fp, 1.0))
        .collect();
    let dst: Vec<_> = native
        .iter()
        .map(|row| toes(row, el, eright, ep, -1.0))
        .collect();
    let mut best = (f64::INFINITY, 0.0);
    for step in 0..200 {
        let phase = step as f64 / 200.0;
        let mut error = 0.0;
        for (i, target) in dst.iter().enumerate() {
            let (a, b, weight) =
                cyclic_sample(src.len() - 1, i as f64 / (dst.len() - 1) as f64 + phase);
            for (axis, target) in target.iter().enumerate() {
                let value = src[a][axis] + weight * (src[b][axis] - src[a][axis]);
                error += (value - target).powi(2);
            }
        }
        if error < best.0 {
            best = (error, phase);
        }
    }
    Ok(best.1)
}
