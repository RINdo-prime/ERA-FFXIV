use er_ffxiv_core::combat::damage_bridge::{enqueue_damage, DamageRequest};
use er_ffxiv_core::combat::events::HitEmphasis;
use er_ffxiv_core::combat::profile::{compute_canonical_hit_params, HitGeometry, HitSegment};
use er_ffxiv_core::combat::target::{resolve_live_dot_target, TargetHandleKey};
use er_ffxiv_core::ffxiv_assets::DamageType;
use glam::Vec3;

use super::state::{ScholarState, StatusSnapshot};
use super::status;
pub(super) use er_ffxiv_core::combat::profile::SkillHitProfile as Profile;

pub(super) const BROIL: Profile = Profile {
    action_id: 25865,
    label: "极炎法",
    shape: HitGeometry::TargetPoint {
        max_range: 25.0,
        aoe_radius: 0.0,
    },
    bound_anim_segments: None,
    default_segments: &[HitSegment::new(20.0, 23.0, 1.0, 1)],
    y_min_offset: -2.0,
    y_max_offset: 3.0,
    base_potency: 310,
    combo_potency: 310,
    max_targets: 1,
    poise_damage: 4.0,
    applies_dot: false,
};

pub(super) const BIO: Profile = Profile {
    action_id: 16540,
    label: "蛊毒法",
    default_segments: &[HitSegment::new(12.0, 15.0, 1.0, 0)],
    base_potency: 0,
    combo_potency: 0,
    applies_dot: true,
    ..BROIL
};

const STRIKE_SEGMENTS: &[HitSegment] = &[HitSegment::new(12.0, 15.0, 1.0, 1)];

const fn strike(action_id: u32, label: &'static str, potency: u32) -> Profile {
    Profile {
        action_id,
        label,
        base_potency: potency,
        combo_potency: potency,
        default_segments: STRIKE_SEGMENTS,
        ..BROIL
    }
}

const fn poison(action_id: u32, label: &'static str) -> Profile {
    Profile {
        action_id,
        label,
        ..BIO
    }
}

const fn area(action_id: u32, label: &'static str, potency: u32) -> Profile {
    Profile {
        shape: HitGeometry::CircleAoe { radius: 5.0 },
        max_targets: 16,
        ..strike(action_id, label, potency)
    }
}

const OFFENSE: &[Profile] = &[
    BROIL,
    BIO,
    strike(17869, "毁灭", 150),
    strike(3584, "气炎法", 220),
    strike(7435, "魔炎法", 240),
    strike(16541, "死炎法", 255),
    strike(17870, "毁坏", 220),
    poison(17864, "毒菌"),
    poison(17865, "猛毒菌"),
    area(16539, "破阵法", 165),
    area(25866, "裂阵法", 180),
    strike(167, "能量吸收", 100),
    Profile {
        shape: HitGeometry::TargetPoint {
            max_range: 25.0,
            aoe_radius: 5.0,
        },
        max_targets: 16,
        ..poison(37012, "埋伏之毒")
    },
];

pub(super) fn profile(action_id: u32) -> Option<&'static Profile> {
    OFFENSE.iter().find(|p| p.action_id == action_id)
}

#[derive(Clone, Copy)]
struct DotSpec {
    action_id: u32,
    status: StatusSnapshot,
    potency: u32,
    duration: f64,
}

fn dot_spec(action_id: u32) -> Option<DotSpec> {
    let (status, potency, duration) = match action_id {
        17864 => (status::BIO, 20, 30.0),
        17865 => (status::BIO_II, 40, 30.0),
        16540 => (status::BIOLYSIS, 75, 30.0),
        37012 => (status::BANEFUL, 140, 15.0),
        _ => return None,
    };
    Some(DotSpec {
        action_id,
        status,
        potency,
        duration,
    })
}

const TICK_INTERVAL: f64 = 3.0;
const BASE_CRIT_PERCENT: u32 = 5;
const CHAIN_CRIT_BONUS: u32 = 10;
const CRIT_MULTIPLIER: f32 = 1.5;

#[derive(Clone, Copy)]
struct Dot {
    target: TargetHandleKey,
    remaining: f64,
    elapsed_since_tick: f64,
    ar: f32,
    mult: f32,
    spec: DotSpec,
}

impl Dot {
    fn advance(&mut self, dt: f32) -> u32 {
        let dt = f64::from(dt);
        self.elapsed_since_tick += dt.min(self.remaining);
        self.remaining = (self.remaining - dt).max(0.0);
        let ticks = ((self.elapsed_since_tick + 1e-9) / TICK_INTERVAL).floor() as u32;
        self.elapsed_since_tick =
            (self.elapsed_since_tick - TICK_INTERVAL * f64::from(ticks)).max(0.0);
        ticks
    }
}

#[derive(Default)]
pub(super) struct Dots(Vec<Dot>);

impl Dots {
    pub(super) fn apply(&mut self, target: TargetHandleKey, ar: f32, mult: f32, action_id: u32) {
        let Some(spec) = dot_spec(action_id) else {
            return;
        };
        if !target.is_valid() {
            return;
        }
        let is_bio = |s: DotSpec| s.status.status_id != status::BANEFUL.status_id;
        if let Some(dot) = self
            .0
            .iter_mut()
            .find(|d| d.target == target && is_bio(d.spec) == is_bio(spec))
        {
            dot.remaining = spec.duration;
            dot.spec = spec;
            dot.ar = ar;
            dot.mult = mult;
        } else {
            self.0.push(Dot {
                target,
                remaining: spec.duration,
                elapsed_since_tick: 0.0,
                ar,
                mult,
                spec,
            });
        }
    }

    pub(super) fn tick(&mut self, dt: f32, chain: &Chain, state: &mut ScholarState) {
        self.0.retain_mut(|dot| {
            let Some(hit_pos) = resolve_live_dot_target(dot.target) else {
                return false;
            };
            for _ in 0..dot.advance(dt) {
                let crit = state.roll_crit(chain.crit_percent(dot.target));
                let multiplier = dot.mult * if crit { CRIT_MULTIPLIER } else { 1.0 };
                let (phys_damage, post_defense_weight) =
                    compute_canonical_hit_params(dot.spec.potency, dot.ar, multiplier, 1.0);
                let _ = enqueue_damage(DamageRequest {
                    target_handle: dot.target,
                    phys_damage,
                    post_defense_weight,
                    poise_damage: 0.0,
                    damage_level: 0,
                    hit_pos,
                    hit_dir: Vec3::Z,
                    is_dot: true,
                    action_id: dot.spec.action_id,
                    damage_type: DamageType::None,
                    hit_emphasis: HitEmphasis::Normal,
                    source_label: dot.spec.status.label_cn,
                });
            }
            dot.remaining > 0.0
        });
    }

    pub(super) fn remaining(&self, target: TargetHandleKey) -> f32 {
        self.0
            .iter()
            .filter(|dot| dot.target == target)
            .map(|dot| dot.remaining as f32)
            .fold(0.0, f32::max)
    }

    pub(super) fn statuses(
        &self,
        target: TargetHandleKey,
    ) -> impl Iterator<Item = StatusSnapshot> + '_ {
        self.0
            .iter()
            .filter(move |dot| dot.target == target)
            .map(|dot| dot.spec.status.with_remaining(dot.remaining as f32))
    }
}

#[derive(Default)]
pub(super) struct Chain {
    target: TargetHandleKey,
    remaining: f32,
}

impl Chain {
    pub(super) fn apply(&mut self, target: TargetHandleKey) {
        self.target = target;
        self.remaining = 15.0;
    }

    pub(super) fn tick(&mut self, dt: f32) {
        self.remaining = (self.remaining - dt).max(0.0);
    }

    pub(super) fn remaining(&self, target: TargetHandleKey) -> f32 {
        if self.target == target {
            self.remaining
        } else {
            0.0
        }
    }

    pub(super) fn crit_percent(&self, target: TargetHandleKey) -> u32 {
        BASE_CRIT_PERCENT
            + if self.remaining(target) > 0.0 {
                CHAIN_CRIT_BONUS
            } else {
                0
            }
    }

    pub(super) fn apply_to_damage(&self, damage: &mut DamageRequest, state: &mut ScholarState) {
        if state.roll_crit(self.crit_percent(damage.target_handle)) {
            damage.post_defense_weight *= CRIT_MULTIPLIER;
        }
    }
}

#[cfg(test)]
mod tests;
