use super::{attach, fk, smoothstep, Joint, Rig};
use glam::{DMat3, DQuat, DVec3};

/// Inclusive frame indices for the five-stage LB3 scabbard handoff.
#[derive(Clone, Copy)]
pub struct ScabbardWindow {
    pub blend_in_start: usize,
    pub slide_start: usize,
    pub lock: usize,
    pub slide_end: usize,
    pub blend_out_end: usize,
}

pub(in crate::retarget) fn scabbard(
    er: &Rig<'_>,
    frames: &mut [Vec<Joint>],
    window: ScabbardWindow,
) -> Result<(), String> {
    let ScabbardWindow {
        blend_in_start,
        slide_start,
        lock,
        slide_end,
        blend_out_end,
    } = window;
    let last = frames.len() - 1;
    if !(blend_in_start <= slide_start
        && slide_start <= lock
        && lock <= slide_end
        && slide_end <= blend_out_end)
        || slide_start > last
        || blend_out_end > last
    {
        return Err("Scabbard window is outside the animation or out of order".into());
    }
    let guard = if blend_in_start < slide_start || blend_out_end > slide_end {
        2
    } else {
        0
    };
    let start = blend_in_start.saturating_sub(guard);
    let end = (blend_out_end + guard).min(last);
    let (lh, lw, rw, pelvis) = (
        er.bone("L_Hand")?,
        er.bone("L_Weapon")?,
        er.bone("R_Weapon")?,
        er.bone("Pelvis")?,
    );
    if er.parents[lw] != lh as i16 {
        return Err("Expected L_Hand to parent L_Weapon".into());
    }

    // DummyPoly 20/21/69 c0000 local calibration and WP_A_0550 blade curvature.
    let blade = attach(
        DVec3::new(-0.00054, -0.00605, 0.00036),
        DQuat::from_rotation_z(std::f64::consts::PI),
    );
    let sheath_inverse = attach(
        DVec3::new(-0.00057, 0.00957, 0.00030),
        DQuat::from_rotation_y(std::f64::consts::PI),
    )
    .rigid_inverse();
    let hip_basis = DMat3::from_cols(
        DVec3::new(-0.81847, 0.28056, 0.50139),
        DVec3::new(0.51042, -0.04558, 0.85872),
        DVec3::new(0.26377, 0.95875, -0.10590),
    );
    // Polar iteration projects the rounded calibration onto the nearest rotation.
    let mut rotation = hip_basis;
    for _ in 0..4 {
        rotation = (rotation + rotation.inverse().transpose()) * 0.5;
    }
    let hip = attach(
        DVec3::new(0.05367, 0.20925, 0.12320),
        DQuat::from_mat3(&rotation),
    );
    let anchors: Vec<_> = frames[start..=end]
        .iter()
        .map(|frame| {
            let world = fk(er.parents, frame);
            (
                world[lh],
                world[rw].compose(blade),
                world[pelvis].compose(hip),
            )
        })
        .collect();

    let coords: Vec<_> = anchors[slide_start - start..=slide_end - start]
        .iter()
        .map(|&(hand, blade, _)| (blade.q.conjugate() * (hand.p - blade.p)).y)
        .collect();
    let closed_y = coords[lock - slide_start];
    let mut depth: Vec<_> = coords.iter().map(|&y| (closed_y - y).max(0.0)).collect();
    let closed = depth
        .iter()
        .position(|&d| d <= 0.015)
        .unwrap_or(lock - slide_start);
    depth[closed..].fill(0.0);
    for i in (0..closed).rev() {
        depth[i] = depth[i].max(depth[i + 1]);
    }
    let mut smooth = depth.clone();
    for i in 2..closed.saturating_sub(1) {
        smooth[i] = depth[i - 2..=i + 2]
            .iter()
            .zip([0.1, 0.2, 0.4, 0.2, 0.1])
            .map(|(x, w)| x * w)
            .sum();
    }
    smooth.iter_mut().for_each(|d| *d = d.clamp(0.0, 0.86));
    let arc = |frame: usize, distance: f64| {
        let center = DVec3::new(4.7099, -0.3510, 0.0);
        let rotation = DQuat::from_rotation_z(distance / 4.7152);
        anchors[frame - start]
            .1
            .compose(attach(center - rotation * center, rotation))
    };
    let entry = arc(slide_start, smooth[0]);
    let exit = arc(slide_end, smooth[smooth.len() - 1]);

    for (f, frame) in frames.iter_mut().enumerate().take(end + 1).skip(start) {
        let (hand, _, hip_target) = anchors[f - start];
        let target = if f <= blend_in_start {
            hip_target
        } else if f < slide_start {
            let alpha =
                smoothstep((f - blend_in_start) as f64 / (slide_start - blend_in_start) as f64);
            hip_target.interpolate(entry.interpolate(arc(f, smooth[0]), alpha), alpha)
        } else if f <= slide_end {
            arc(f, smooth[f - slide_start])
        } else if f < blend_out_end {
            let alpha = smoothstep((f - slide_end) as f64 / (blend_out_end - slide_end) as f64);
            exit.interpolate(hip_target, alpha)
        } else {
            hip_target
        };
        frame[lw] = hand.rigid_inverse().compose(target).compose(sheath_inverse);
    }
    Ok(())
}
