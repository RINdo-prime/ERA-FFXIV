#[path = "retarget/mapping.rs"]
mod mapping;
#[path = "retarget/pose.rs"]
mod pose;
#[path = "retarget/weapon.rs"]
mod weapon;

use crate::havok::{BoneTrs, ParsedSkeleton};
use glam::{DMat3, DQuat, DVec3};
use std::collections::HashMap;

pub use pose::{retarget_pose, PoseKind};
pub use weapon::{ScabbardWindow, Side, WeaponCalibration};

pub struct Retargeted {
    pub frames: Vec<Vec<BoneTrs>>,
    pub root_motion: Vec<[f32; 4]>,
}

pub struct Options {
    pub in_place: bool,
    pub max_xz_excursion: f64,
    pub root_motion: bool,
    pub rm_scale: f64,
    pub synthetic_rm_z: Option<(usize, usize, f64)>,
    pub authored_rm_z: Option<Vec<f32>>,
    pub scabbard: Option<ScabbardWindow>,
    pub weapon: Option<WeaponCalibration>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            in_place: true,
            max_xz_excursion: 0.35,
            root_motion: false,
            rm_scale: 1.0,
            synthetic_rm_z: None,
            authored_rm_z: None,
            scabbard: None,
            weapon: None,
        }
    }
}

const REFLECT_Z: DMat3 = DMat3::from_cols(DVec3::X, DVec3::Y, DVec3::NEG_Z);

#[derive(Clone, Copy)]
struct Joint {
    p: DVec3,
    q: DQuat,
    s: DVec3,
}

impl Joint {
    const ID: Self = Self {
        p: DVec3::ZERO,
        q: DQuat::IDENTITY,
        s: DVec3::ONE,
    };

    fn from_bone(trs: &BoneTrs) -> Self {
        Self {
            p: trs.translation.as_dvec3(),
            q: trs.rotation.as_dquat().normalize(),
            s: trs.scale.as_dvec3(),
        }
    }

    fn into_bone(self) -> BoneTrs {
        BoneTrs {
            translation: self.p.as_vec3(),
            rotation: self.q.normalize().as_quat(),
            scale: self.s.as_vec3(),
        }
    }

    fn compose(self, child: Self) -> Self {
        Self {
            p: self.p + self.q * (self.s * child.p),
            q: (self.q * child.q).normalize(),
            s: self.s * child.s,
        }
    }

    fn rigid_inverse(self) -> Self {
        let q = self.q.conjugate();
        Self {
            p: q * -self.p,
            q,
            s: DVec3::ONE,
        }
    }

    fn interpolate(self, rhs: Self, alpha: f64) -> Self {
        Self {
            p: self.p.lerp(rhs.p, alpha),
            q: self.q.slerp(rhs.q, alpha),
            s: self.s.lerp(rhs.s, alpha),
        }
    }
}

struct Rig<'a> {
    names: &'a [String],
    index: HashMap<&'a str, usize>,
    parents: &'a [i16],
    local: Vec<Joint>,
    world: Vec<Joint>,
}

impl<'a> Rig<'a> {
    fn new(skeleton: &'a ParsedSkeleton, scaled: bool) -> Result<Self, String> {
        let names = &skeleton.bone_names;
        let parents = &skeleton.parent_indices;
        let index: HashMap<_, _> = names
            .iter()
            .enumerate()
            .map(|(i, name)| (name.as_str(), i))
            .collect();
        if names.is_empty()
            || names.len() != index.len()
            || names.len() != parents.len()
            || names.len() != skeleton.reference_pose.len()
            || parents
                .iter()
                .enumerate()
                .any(|(i, &p)| p < -1 || (p >= 0 && p as usize >= i))
        {
            return Err(format!("Invalid parent-first skeleton {}", skeleton.name));
        }
        let local = joints(&skeleton.reference_pose, names.len(), scaled)?;
        let world = fk(parents, &local);
        Ok(Self {
            names,
            index,
            parents,
            local,
            world,
        })
    }

    fn bone(&self, name: &str) -> Result<usize, String> {
        self.index
            .get(name)
            .copied()
            .ok_or_else(|| format!("Missing bone {name}"))
    }
}

fn joints(row: &[BoneTrs], n: usize, scaled: bool) -> Result<Vec<Joint>, String> {
    if row.len() != n
        || row.iter().any(|b| {
            !b.translation.is_finite()
                || !b.rotation.is_finite()
                || !b.scale.is_finite()
                || b.rotation.length_squared() < 1e-10
        })
    {
        return Err(format!("Expected {n} finite local bone transforms"));
    }
    Ok(row
        .iter()
        .map(|b| {
            let mut joint = Joint::from_bone(b);
            if !scaled {
                joint.s = DVec3::ONE;
            }
            joint
        })
        .collect())
}

fn parent_world(parents: &[i16], world: &[Joint], i: usize) -> Joint {
    world.get(parents[i] as usize).copied().unwrap_or(Joint::ID)
}

fn fk(parents: &[i16], local: &[Joint]) -> Vec<Joint> {
    let mut world = Vec::with_capacity(local.len());
    for (i, &joint) in local.iter().enumerate() {
        world.push(parent_world(parents, &world, i).compose(joint));
    }
    world
}

fn reflect_rotation(q: DQuat) -> DQuat {
    DQuat::from_xyzw(-q.x, -q.y, q.z, q.w)
}

fn twist(q: DQuat, axis: DVec3) -> f64 {
    let sin = q.xyz().dot(axis);
    if sin.abs() + q.w.abs() <= 1e-8 {
        return 0.0;
    }
    let angle = 2.0 * sin.atan2(q.w);
    (angle + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI
}

fn finish(frames: Vec<Vec<Joint>>, root_motion: Vec<[f32; 4]>) -> Retargeted {
    let mut previous = vec![DQuat::IDENTITY; frames[0].len()];
    let frames = frames
        .into_iter()
        .map(|row| {
            row.into_iter()
                .zip(&mut previous)
                .map(|(mut b, last)| {
                    if b.q.dot(*last) < 0.0 {
                        b.q = -b.q;
                    }
                    *last = b.q;
                    b.into_bone()
                })
                .collect()
        })
        .collect();
    Retargeted {
        frames,
        root_motion,
    }
}

pub fn retarget(
    ff: &ParsedSkeleton,
    er: &ParsedSkeleton,
    frames: &[Vec<BoneTrs>],
    options: &Options,
) -> Result<Retargeted, String> {
    if frames.is_empty() {
        return Err("Cannot retarget an empty animation".into());
    }
    let ff = Rig::new(ff, false)?;
    let er = Rig::new(er, false)?;
    let hara = ff.bone("n_hara")?;
    let root = er.bone("RootPos")?;
    let yaw = er.bone("RootRotY")?;
    let tilt = er.bone("RootRotXZ")?;
    let scale = er.world[root].p.y / ff.world[hara].p.y.max(0.0001);
    let mappings: Vec<_> = er.names.iter().map(|name| source_bone(&ff, name)).collect();
    let twists: Vec<_> = er
        .names
        .iter()
        .map(|name| twist_parent(&er, name))
        .collect();
    let hands: Vec<_> = er
        .names
        .iter()
        .map(|name| match name.as_str() {
            "L_Weapon" if er.index.contains_key("L_Hand") => ff.index.get("j_te_l").copied(),
            "R_Weapon" if er.index.contains_key("R_Hand") => ff.index.get("j_te_r").copied(),
            _ => None,
        })
        .collect();

    let source_worlds = frames
        .iter()
        .map(|row| Ok(fk(ff.parents, &joints(row, ff.names.len(), false)?)))
        .collect::<Result<Vec<_>, String>>()?;
    let raw: Vec<_> = source_worlds
        .iter()
        .map(|w| REFLECT_Z * (w[hara].p - ff.world[hara].p) * scale)
        .collect();
    let (offsets, root_motion) = root_motion::build(&raw, options)?;

    let mut output = Vec::with_capacity(frames.len());
    for (source, offset) in source_worlds.iter().zip(offsets) {
        let delta = |i: usize| reflect_rotation(source[i].q * ff.world[i].q.conjugate());
        let mut local: Vec<Joint> = Vec::with_capacity(er.names.len());
        let mut world = Vec::with_capacity(er.names.len());
        for i in 0..er.names.len() {
            let parent = parent_world(er.parents, &world, i);
            let mut joint = er.local[i];
            if i == root {
                joint.q = parent.q.conjugate() * er.world[i].q;
                joint.p += parent.q.conjugate() * offset;
            } else if i == yaw || i == tilt {
                let mut d = delta(hara);
                if i == yaw {
                    d = DQuat::from_rotation_y(twist(d, DVec3::Y));
                }
                joint.q = parent.q.conjugate() * d * er.world[i].q;
            } else if let Some(k) = twists[i] {
                let d = er.local[k].q.conjugate() * local[k].q;
                joint.q *= DQuat::from_rotation_x(-twist(d, DVec3::X));
            } else if let Some(k) = mappings[i] {
                joint.q = parent.q.conjugate() * delta(k) * er.world[i].q;
                if let Some(hand) = hands[i] {
                    let rigid = (source[hand].q * ff.world[hand].q.conjugate())
                        * (ff.world[k].p - ff.world[hand].p);
                    let slide = source[k].p - source[hand].p - rigid;
                    joint.p += parent.q.conjugate() * (REFLECT_Z * slide * scale);
                }
            }
            local.push(joint);
            world.push(parent.compose(joint));
        }
        output.push(local);
    }

    if let Some(window) = options.scabbard {
        weapon::scabbard(&er, &mut output, window)?;
    }
    if let Some(calibration) = options.weapon {
        weapon::calibrate(&ff, &er, &source_worlds, &mut output, calibration, false)?;
    }
    Ok(finish(output, root_motion))
}

fn source_bone(ff: &Rig<'_>, name: &str) -> Option<usize> {
    mapping::BONES
        .iter()
        .find(|(er, _)| *er == name)
        .and_then(|(_, name)| ff.index.get(name).copied())
}

fn twist_parent(er: &Rig<'_>, name: &str) -> Option<usize> {
    let prefix = match name {
        "L_UpArmTwist" => "L_UpperArm",
        "R_UpArmTwist" => "R_UpperArm",
        _ => return None,
    };
    er.index.get(prefix).copied()
}

#[path = "retarget/root_motion.rs"]
mod root_motion;
/// Use the decoded parent transforms to compensate for the two long chains
/// between the rapier and the crystal, or a displaced right-hand attachment.
pub fn refit(
    ff: &ParsedSkeleton,
    er: &ParsedSkeleton,
    source: &[Vec<BoneTrs>],
    decoded: &[Vec<BoneTrs>],
    out: &mut [Vec<BoneTrs>],
    calibration: WeaponCalibration,
) -> Result<(), String> {
    let ff = Rig::new(ff, false)?;
    let er = Rig::new(er, false)?;
    let src = source
        .iter()
        .map(|row| Ok(fk(ff.parents, &joints(row, ff.names.len(), false)?)))
        .collect::<Result<Vec<_>, String>>()?;
    let mut adjusted = decoded
        .iter()
        .map(|row| joints(row, er.names.len(), false))
        .collect::<Result<Vec<_>, String>>()?;
    let k = match calibration {
        WeaponCalibration::Rapier { .. } => {
            weapon::calibrate(&ff, &er, &src, &mut adjusted, calibration, false)?;
            er.bone("L_Weapon")?
        }
        WeaponCalibration::Hand {
            side: Side::Right,
            dummy,
        } => {
            let k = er.bone("R_Weapon")?;
            let parent = er.bone("R_Hand")?;
            let anchor = Joint::from_bone(&dummy);
            let rest = Joint::from_bone(&out[0][k]);
            let mut peak = 0f64;
            for (row, raw) in adjusted.iter_mut().zip(out.iter()) {
                let ideal = Joint::from_bone(&raw[k]);
                let desired = fk(er.parents, &joints(raw, er.names.len(), false)?)[parent].q;
                let actual = fk(er.parents, row)[parent].q;
                let correction = actual.conjugate() * desired;
                let tip = ideal.compose(anchor);
                peak = peak.max((correction * tip.p - row[k].compose(anchor).p).length());
                row[k] = Joint {
                    p: correction * tip.p,
                    q: correction * tip.q,
                    s: rest.s,
                }
                .compose(anchor.rigid_inverse());
            }
            if peak <= 0.004 {
                return Ok(());
            }
            k
        }
        _ => return Ok(()),
    };
    for (frame, corrected) in out.iter_mut().zip(finish(adjusted, vec![]).frames) {
        frame[k] = corrected[k];
    }
    Ok(())
}
