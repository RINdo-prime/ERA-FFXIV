#[path = "weapon/scabbard.rs"]
mod scabbard;

use super::{fk, Joint, Rig, REFLECT_Z};
use crate::havok::BoneTrs;
use glam::{DMat3, DQuat, DVec3};

pub(super) use scabbard::scabbard;
pub use scabbard::ScabbardWindow;

const MODEL_BASIS: DMat3 = DMat3::from_cols(DVec3::X, DVec3::NEG_Y, DVec3::Z);
const MODEL_SCALE: f64 = 0.9008;

#[derive(Clone, Copy)]
pub enum Side {
    Left,
    Right,
}

#[derive(Clone, Copy)]
pub enum WeaponCalibration {
    Hand {
        side: Side,
        dummy: BoneTrs,
    },
    Rapier {
        right_dummy: BoneTrs,
        left_dummy: BoneTrs,
        hip_dummy: BoneTrs,
        park_start: bool,
        park_end: bool,
    },
}

fn attach(p: DVec3, q: DQuat) -> Joint {
    Joint {
        p,
        q,
        s: DVec3::ONE,
    }
}

pub(super) fn calibrate(
    ff: &Rig<'_>,
    er: &Rig<'_>,
    source_world: &[Vec<Joint>],
    output: &mut [Vec<Joint>],
    calibration: WeaponCalibration,
    looping: bool,
) -> Result<(), String> {
    let last = output.len() - 1;
    let calibrated_bone = match calibration {
        WeaponCalibration::Hand { side, dummy } => {
            let (hand, weapon, ff_hand, ff_weapon) = match side {
                Side::Left => ("L_Hand", "L_Weapon", "j_te_l", "n_buki_l"),
                Side::Right => ("R_Hand", "R_Weapon", "j_te_r", "n_buki_r"),
            };
            let (ei, wi) = (er.bone(hand)?, er.bone(weapon)?);
            let (fi, fwi) = (ff.bone(ff_hand)?, ff.bone(ff_weapon)?);
            if er.parents[wi] != ei as i16 {
                return Err(format!("Expected {hand} to parent {weapon}"));
            }
            let dummy_inverse = inverse_dummy(dummy)?;
            let basis = DMat3::from_quat(er.world[ei].q.conjugate())
                * REFLECT_Z
                * DMat3::from_quat(ff.world[fi].q);
            for (frame, source) in output.iter_mut().zip(source_world) {
                let ff_hand_inv = source[fi].q.conjugate();
                let relative_pos = ff_hand_inv * (source[fwi].p - source[fi].p);
                let relative_rot = ff_hand_inv * source[fwi].q;
                let target_in_hand = attach(
                    (basis * relative_pos) * MODEL_SCALE,
                    DQuat::from_mat3(&(basis * DMat3::from_quat(relative_rot) * MODEL_BASIS)),
                );
                frame[wi] = target_in_hand.compose(dummy_inverse);
            }
            wi
        }
        WeaponCalibration::Rapier {
            right_dummy,
            left_dummy,
            hip_dummy,
            park_start,
            park_end,
        } => {
            let (right, left, pelvis) = (
                er.bone("R_Weapon")?,
                er.bone("L_Weapon")?,
                er.bone("Pelvis")?,
            );
            let (fr, fl) = (ff.bone("n_buki_r")?, ff.bone("n_buki_l")?);
            let left_inv = inverse_dummy(left_dummy)?;
            let right_dummy = inverse_dummy(right_dummy)?.rigid_inverse();
            let hip_dummy = inverse_dummy(hip_dummy)?.rigid_inverse();
            for (i, (frame, source)) in output.iter_mut().zip(source_world).enumerate() {
                let world = fk(er.parents, frame);
                let rapier = world[right].compose(right_dummy);
                let hip = world[pelvis].compose(hip_dummy);
                let ff_relative = source[fr].rigid_inverse().compose(source[fl]);
                let target = rapier.compose(attach(
                    MODEL_BASIS * ff_relative.p * MODEL_SCALE,
                    DQuat::from_mat3(
                        &(MODEL_BASIS * DMat3::from_quat(ff_relative.q) * MODEL_BASIS),
                    ),
                ));
                let enter = if park_start {
                    smoothstep((i as f64 - 2.0) / 10.0)
                } else {
                    1.0
                };
                let exit = if park_end {
                    smoothstep(((last - i) as f64 - 2.0) / 14.0)
                } else {
                    1.0
                };
                let target = hip.interpolate(target, enter.min(exit));
                let parent = super::parent_world(er.parents, &world, left);
                frame[left] = parent.rigid_inverse().compose(target).compose(left_inv);
            }
            left
        }
    };
    if looping {
        output[last][calibrated_bone] = output[0][calibrated_bone];
    }
    Ok(())
}

fn inverse_dummy(dummy: BoneTrs) -> Result<Joint, String> {
    let local = super::joints(&[dummy], 1, false)?[0];
    Ok(local.rigid_inverse())
}

fn smoothstep(u: f64) -> f64 {
    let u = u.clamp(0.0, 1.0);
    u * u * (3.0 - 2.0 * u)
}
