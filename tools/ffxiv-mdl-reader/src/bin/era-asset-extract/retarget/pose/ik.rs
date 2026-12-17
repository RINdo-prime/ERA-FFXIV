use super::{fk, Joint, PoseKind, Rig};
use glam::{DMat3, DQuat, DVec3};

struct Leg {
    thigh: usize,
    calf: usize,
    foot: usize,
    toe: usize,
    root: usize,
}

pub(super) fn pose_leg(
    rig: &Rig<'_>,
    output: &mut [Vec<Joint>],
    native: &[Vec<Joint>],
    native_world: &[Vec<Joint>],
    side: &str,
    kind: PoseKind,
) -> Result<(), String> {
    let index = |suffix: &str| rig.bone(&format!("{side}_{suffix}"));
    let leg = Leg {
        thigh: index("Thigh")?,
        calf: index("Calf")?,
        foot: index("Foot")?,
        toe: index("Toe0")?,
        root: rig.bone("RootRotY")?,
    };
    let skirt = index("Thigh_Skirt")?;
    let idle = kind == PoseKind::Idle;
    let helper = if idle { Some(index("Knee")?) } else { None };
    let targets: Vec<_> = if idle {
        output.iter().map(|row| fk(rig.parents, row)).collect()
    } else {
        native_world.to_vec()
    };
    let mut plant = DVec3::ZERO;
    if idle {
        plant = targets[..targets.len() - 1]
            .iter()
            .map(|w| w[leg.toe].p)
            .sum::<DVec3>()
            / (targets.len() - 1) as f64;
        plant.y = native_world
            .iter()
            .map(|w| w[leg.toe].p.y)
            .fold(f64::INFINITY, f64::min);
    }
    for ((frame, target), base) in output.iter_mut().zip(&targets).zip(native) {
        let hip = target[leg.thigh].p;
        let axis = (target[leg.foot].p - hip).normalize_or_zero();
        let knee = target[leg.calf].p - hip;
        let pole = knee - axis * knee.dot(axis);
        let toe = if idle { plant } else { target[leg.toe].p };
        if !idle {
            frame[leg.toe] = base[leg.toe];
        }
        let angle = solve(
            rig,
            frame,
            &leg,
            toe,
            target[leg.foot].q,
            pole,
            if idle { (5.0, 90.0) } else { (6.0, 145.0) },
        )?;
        if let Some(helper) = helper {
            frame[helper] = rig.local[helper];
            frame[helper].q = DQuat::from_rotation_y(angle * 0.5);
        }
        frame[skirt] = rig.local[skirt];
        frame[skirt].q = frame[leg.thigh].q.conjugate() * (base[leg.thigh].q * base[skirt].q);
    }
    Ok(())
}

fn solve(
    rig: &Rig<'_>,
    local: &mut [Joint],
    leg: &Leg,
    toe: DVec3,
    foot_rotation: DQuat,
    pole: DVec3,
    knee_bounds: (f64, f64),
) -> Result<f64, String> {
    let world = fk(rig.parents, local);
    let hip = world[leg.thigh].p;
    let a = rig.local[leg.calf].p.length();
    let b = rig.local[leg.foot].p.length();
    if a <= 1e-6 || b <= 1e-6 {
        return Err("Leg IK requires nonzero thigh and calf lengths".into());
    }
    let ankle_target = toe - foot_rotation * local[leg.toe].p;
    let char_forward = (world[leg.root].q * rig.world[leg.root].q.conjugate()) * DVec3::NEG_Z;
    let foot_forward = foot_rotation * DVec3::Z;
    let horizontal = DVec3::new(foot_forward.x, 0.0, foot_forward.z);
    let guard = if horizontal.length() > 0.1 && horizontal.normalize().dot(char_forward) > -0.2 {
        horizontal.normalize()
    } else {
        char_forward
    };
    let mut reference = if pole.length() > 1e-6 {
        pole.normalize()
    } else {
        guard
    };
    if reference.dot(guard) < 0.35 || reference.dot(char_forward) < -0.1 {
        let perp = reference - guard * reference.dot(guard);
        reference = if perp.length() > 1e-6 {
            (guard * 0.85 + perp.normalize() * 0.52).normalize()
        } else {
            guard
        };
    }
    let line = ankle_target - hip;
    let raw_distance = line.length();
    let axis = if raw_distance > 1e-6 {
        line / raw_distance
    } else {
        DVec3::NEG_Y
    };
    let (min_knee, max_knee) = (knee_bounds.0.to_radians(), knee_bounds.1.to_radians());
    let chord = |angle: f64| (a * a + b * b + 2.0 * a * b * angle.cos()).sqrt();
    let distance = raw_distance.clamp(chord(max_knee), chord(min_knee));

    let project = |v: DVec3| v - axis * v.dot(axis);
    let normal = [reference, guard, DVec3::NEG_Z, DVec3::X]
        .into_iter()
        .map(project)
        .find(|v| v.length() >= 1e-5)
        .expect("nonparallel cardinal axes");
    let p = normal.normalize();
    let along = (a * a - b * b + distance * distance) / (2.0 * distance);
    let bend = (a * a - along * along).max(0.0).sqrt();
    let knee = along * axis + bend * p;
    let ankle = distance * axis;
    let thigh = knee.normalize();
    let shin = (ankle - knee).normalize();
    let z = (p - thigh * p.dot(thigh)).normalize();
    let y = z.cross(thigh).normalize();
    let z = thigh.cross(y).normalize();
    let thigh_world = DQuat::from_mat3(&DMat3::from_cols(thigh, y, z));
    let angle = (-shin.dot(z))
        .atan2(shin.dot(thigh))
        .clamp(min_knee, max_knee);
    let calf_local = DQuat::from_rotation_y(angle);
    let hip_world = super::super::parent_world(rig.parents, &world, leg.thigh);
    for (bone, orientation) in [
        (leg.thigh, hip_world.q.conjugate() * thigh_world),
        (leg.calf, calf_local),
        (
            leg.foot,
            (thigh_world * calf_local).conjugate() * foot_rotation,
        ),
    ] {
        local[bone] = rig.local[bone];
        local[bone].q = orientation;
    }
    Ok(angle)
}
