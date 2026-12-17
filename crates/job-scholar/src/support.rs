use std::time::{Duration, Instant};

use er_ffxiv_core::combat::damage_bridge::{enqueue_party_heal, PartyEffect, PartyHealRequest};
use er_ffxiv_core::combat::party::{self, PartyMemberSnapshot, PartyTarget, PARTY_SIZE};
use er_ffxiv_core::hud::party_list::selected_heal_target;
use er_ffxiv_core::input_mode::ControlMode;
use glam::Vec3;

use super::actions::Skill;
use super::state::{ResolvedUse, ScholarPreset};

// Action[188].EffectRange in W12a-scholar-source.tsv. Dome mesh spans 30 m.
pub const SOIL_RADIUS: f32 = 15.0;
pub const SOIL_RANGE: f32 = 30.0;
pub const SOIL_DURATION: Duration = Duration::from_secs(15);
const SHIELD_DURATION: Duration = Duration::from_secs(30);
const EXCOG_DURATION: Duration = Duration::from_secs(45);
const EXPEDIENT_MOVEMENT: Duration = Duration::from_secs(10);
const EXPEDIENT_MITIGATION: Duration = Duration::from_secs(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Recovery {
    pub heal: i32,
    pub base_shield: i32,
    pub catalyze: i32,
}

pub(super) fn recovery(
    action: u32,
    use_state: ResolvedUse,
    crit: bool,
    ally_multiplier: f32,
) -> Option<Recovery> {
    let (potency, shield) = match action {
        167 => (100, false),
        190 => (450, false),
        185 => (300, true),
        186 | 37013 => (200, true),
        37015 => (360, true),
        37016 => (240, true),
        189 => (600, false),
        3583 => (400, false),
        7434 => (800, false),
        _ => return None,
    };
    let magic_multiplier = if is_healing_magic(action) {
        use_state.healing_magic_multiplier
    } else {
        1.0
    };
    let critical_multiplier = if crit { 1.5 } else { 1.0 };
    // Stage 1 uses one HP per point of healing potency. W12d owns build calibration.
    let effective = potency as f32 * magic_multiplier * critical_multiplier * ally_multiplier;
    let heal = effective.round() as i32;
    let base_shield = if shield {
        (effective * 1.8).round() as i32
    } else {
        0
    };
    let catalyze = if crit && matches!(action, 185 | 37015) {
        base_shield
    } else {
        0
    };
    Some(if use_state.emergency {
        Recovery {
            heal: heal + base_shield + catalyze,
            base_shield: 0,
            catalyze: 0,
        }
    } else {
        Recovery {
            heal,
            base_shield,
            catalyze,
        }
    })
}

fn is_healing_magic(id: u32) -> bool {
    matches!(id, 190 | 185 | 186 | 37013 | 37015 | 37016)
}

pub(super) fn lb_effects(action: u32) -> Option<(f32, bool)> {
    match action {
        206 => Some((0.25, false)),
        207 => Some((0.60, true)),
        4247 => Some((1.0, false)),
        _ => None,
    }
}

pub(super) fn lb_tier(action: u32) -> Option<u8> {
    match action {
        206 => Some(1),
        207 => Some(2),
        4247 => Some(3),
        _ => None,
    }
}

pub(super) struct SupportCast {
    roster: [Option<PartyMemberSnapshot>; PARTY_SIZE],
    selected: Option<PartyTarget>,
    position: Vec3,
    preset: ScholarPreset,
}

impl SupportCast {
    pub(super) fn new(_mode: ControlMode, position: Vec3, preset: ScholarPreset) -> Self {
        Self {
            roster: party::party_snapshot(),
            selected: selected_heal_target(),
            position,
            preset,
        }
    }

    fn player(&self) -> Option<PartyMemberSnapshot> {
        self.roster[0].filter(|m| m.is_alive())
    }

    fn target(&self) -> Option<PartyMemberSnapshot> {
        party::choose_heal_target(&self.roster, self.selected)
    }

    fn nearby(&self, center: Vec3, radius: f32) -> impl Iterator<Item = PartyMemberSnapshot> + '_ {
        self.roster
            .iter()
            .flatten()
            .copied()
            .filter(move |member| in_range(*member, center, radius))
    }

    pub(super) fn soil_center(&self) -> Vec3 {
        self.selected
            .and_then(|target| self.roster.iter().flatten().find(|m| m.target == target))
            .filter(|m| in_range(**m, self.position, SOIL_RANGE))
            .map_or(self.position, |m| m.position)
    }

    pub(super) fn place_soil(&self, point: Vec3) {
        party::set_field(
            point,
            SOIL_RADIUS,
            SOIL_DURATION,
            [
                100,
                (100.0 * self.preset.ally_support_multiplier()).round() as i32,
            ],
        );
    }

    pub(super) fn execute(
        &self,
        skill: &Skill,
        use_state: ResolvedUse,
        crit: bool,
    ) -> Option<Vec3> {
        let id = skill.id;
        let now = Instant::now();
        if let Some((pct, cleanse)) = lb_effects(id) {
            for m in self
                .roster
                .iter()
                .flatten()
                .copied()
                .filter(|m| m.is_alive())
            {
                send(
                    m,
                    skill.label,
                    PartyEffect::Heal {
                        flat_hp: 0,
                        pct_of_max_hp: pct,
                    },
                );
                if cleanse {
                    send(m, skill.label, PartyEffect::Cleanse);
                }
            }
            return None;
        }
        match id {
            186 | 37013 | 37016 | 3583 => {
                for m in self.nearby(self.position, 20.0) {
                    self.recover(m, skill, use_state, crit, now);
                }
            }
            190 | 185 | 37015 | 189 | 7434 => {
                let m = self.target()?;
                self.recover(m, skill, use_state, crit, now);
                return Some(m.position);
            }
            7568 => {
                let m = self.target()?;
                send(m, skill.label, PartyEffect::Cleanse);
                return Some(m.position);
            }
            25867 => {
                let m = self.target()?;
                send(
                    m,
                    skill.label,
                    PartyEffect::Protraction {
                        expires: now + Duration::from_secs(10),
                    },
                );
                return Some(m.position);
            }
            3585 => {
                let m = self.target()?;
                if let Some((base_hp, expires)) = party::galvanize_for(m.target) {
                    for recipient in self
                        .nearby(m.position, 30.0)
                        .filter(|r| r.target != m.target)
                    {
                        let base_hp =
                            spread_shield(base_hp, m.is_player, recipient.is_player, self.preset);
                        send(
                            recipient,
                            skill.label,
                            PartyEffect::Shield {
                                base_hp,
                                catalyze_hp: 0,
                                expires,
                            },
                        );
                    }
                }
                return Some(m.position);
            }
            25868 => party::set_party_defense(EXPEDIENT_MITIGATION, EXPEDIENT_MOVEMENT),
            _ => {}
        }
        None
    }

    pub(super) fn energy_drain_heal(&self) {
        if let Some(m) = self.player() {
            send(
                m,
                "能量吸收",
                PartyEffect::Heal {
                    flat_hp: 100,
                    pct_of_max_hp: 0.0,
                },
            );
        }
    }

    fn recover(
        &self,
        member: PartyMemberSnapshot,
        skill: &Skill,
        mut use_state: ResolvedUse,
        crit: bool,
        now: Instant,
    ) {
        let ally_multiplier = if member.is_player {
            1.0
        } else {
            self.preset.ally_support_multiplier()
        };
        if is_healing_magic(skill.id) {
            use_state.healing_magic_multiplier *= member.healing_magic_multiplier();
        }
        let Some(r) = recovery(skill.id, use_state, crit, ally_multiplier) else {
            return;
        };
        if skill.id == 7434 {
            send(
                member,
                skill.label,
                PartyEffect::Excogitation {
                    hp: r.heal,
                    expires: now + EXCOG_DURATION,
                },
            );
            return;
        }
        let effect = if r.base_shield > 0 {
            PartyEffect::ShieldedHeal {
                flat_hp: r.heal,
                base_hp: r.base_shield,
                catalyze_hp: r.catalyze,
                expires: now + SHIELD_DURATION,
            }
        } else {
            PartyEffect::Heal {
                flat_hp: r.heal,
                pct_of_max_hp: 0.0,
            }
        };
        send(member, skill.label, effect);
    }
}

fn in_range(member: PartyMemberSnapshot, center: Vec3, radius: f32) -> bool {
    member.is_alive() && member.position.distance_squared(center) <= radius * radius
}

fn spread_shield(
    base: i32,
    source_player: bool,
    recipient_player: bool,
    preset: ScholarPreset,
) -> i32 {
    let multiplier = |player| {
        if player {
            1.0
        } else {
            preset.ally_support_multiplier()
        }
    };
    (base as f32 * multiplier(recipient_player) / multiplier(source_player)).round() as i32
}

fn send(member: PartyMemberSnapshot, label: &'static str, effect: PartyEffect) {
    let _ = enqueue_party_heal(PartyHealRequest {
        target: member.target,
        effect,
        source_label: label,
    });
}

#[cfg(test)]
mod tests;
