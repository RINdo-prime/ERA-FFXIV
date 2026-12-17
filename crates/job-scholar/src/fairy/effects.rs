use std::time::Duration;

use er_ffxiv_core::combat::damage_bridge::{PartyEffect, PartyHealRequest};
use er_ffxiv_core::combat::party::{HealingWard, PartyMemberSnapshot, PartyTarget};
use er_ffxiv_core::combat::shield_pool::ShieldKind;

use crate::state::StatusSnapshot;
use crate::status;

use super::{FairyFrame, PartySink, PET_TICK};

#[derive(Clone, Copy)]
struct Regen {
    target: PartyTarget,
    status: StatusSnapshot,
    expires: f64,
    next_tick: f64,
    potency: u16,
}

#[derive(Default)]
pub(super) struct Effects {
    regens: Vec<Regen>,
}

impl Effects {
    fn regen(&mut self, frame: &FairyFrame, target: PartyTarget, data: (StatusSnapshot, u16, f64)) {
        let (status, potency, duration) = data;
        let next = Regen {
            target,
            status,
            expires: frame.clock + duration,
            next_tick: frame.clock + PET_TICK,
            potency,
        };
        if let Some(previous) = self.regens.iter_mut().find(|r| {
            r.target == target
                && (r.status.status_id == crate::status::SERAPHIC_LIGHT.status_id)
                    == (status.status_id == crate::status::SERAPHIC_LIGHT.status_id)
        }) {
            *previous = next;
        } else {
            self.regens.push(next);
        }
    }

    pub fn resolve(
        &mut self,
        frame: &FairyFrame,
        action: u32,
        label: &'static str,
        member: PartyMemberSnapshot,
        sink: &mut PartySink<'_>,
    ) {
        match action {
            802 | 806 => heal(frame, member, label, 180, false, sink),
            16548 => heal(frame, member, label, 180, true, sink),
            16544 => heal(frame, member, label, 300, false, sink),
            16547 => heal(frame, member, label, 250, true, sink),
            803 => self.regen(frame, member.target, (status::WHISPER, 80, 21.0)),
            16550 => self.regen(frame, member.target, (status::ANGEL_WHISPER, 80, 21.0)),
            37014 => self.regen(frame, member.target, (status::SERAPHIC_LIGHT, 100, 20.0)),
            805 | 16551 => sink(PartyHealRequest {
                target: member.target,
                effect: PartyEffect::HealingWard(HealingWard {
                    status_id: if action == 805 {
                        status::ILLUMINATION
                    } else {
                        status::SERAPHIC_ILLUMINATION
                    }
                    .status_id,
                    expires: frame.now + Duration::from_secs(20),
                    healing_magic_multiplier: 1.10,
                    magic_damage_multiplier: 0.95,
                }),
                source_label: label,
            }),
            _ => unreachable!("unknown Scholar companion effect {action}"),
        }
    }

    pub fn tick(&mut self, frame: &FairyFrame, sink: &mut PartySink<'_>) {
        self.regens.retain_mut(|regen| {
            let Some(member) = frame.member(regen.target) else {
                return false;
            };
            while regen.next_tick <= frame.clock && regen.next_tick <= regen.expires {
                heal(
                    frame,
                    member,
                    regen.status.label_cn,
                    regen.potency,
                    false,
                    sink,
                );
                regen.next_tick += PET_TICK;
            }
            frame.clock < regen.expires
        });
    }

    pub fn buffs(
        &self,
        target: PartyTarget,
        clock: f64,
    ) -> impl Iterator<Item = StatusSnapshot> + '_ {
        self.regens.iter().filter_map(move |r| {
            (r.target == target && r.expires > clock)
                .then(|| r.status.with_remaining((r.expires - clock) as f32))
        })
    }
}

pub(super) fn heal(
    frame: &FairyFrame,
    member: PartyMemberSnapshot,
    label: &'static str,
    potency: u16,
    shield: bool,
    sink: &mut PartySink<'_>,
) {
    let multiplier = if member.is_player {
        1.0
    } else {
        frame.preset.ally_support_multiplier()
    };
    let flat_hp = (f32::from(potency) * multiplier).round() as i32;
    let effect = if shield {
        PartyEffect::BarrierHeal {
            flat_hp,
            kind: ShieldKind::Seraphic,
            expires: frame.now + Duration::from_secs(30),
        }
    } else {
        PartyEffect::Heal {
            flat_hp,
            pct_of_max_hp: 0.0,
        }
    };
    sink(PartyHealRequest {
        target: member.target,
        effect,
        source_label: label,
    });
}
