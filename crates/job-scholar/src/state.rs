//! Scholar resources, cooldowns and timed action preparation.

use super::actions::{self, Skill};
use super::fairy::{Fairy, FairyForm, Lifecycle};
use er_ffxiv_core::combat::build_stats::PlayerBuildSnapshot;

pub const MAX_MP: u32 = 10_000;
const GCD: f64 = 2.5;
const SERVER_TICK: f64 = 3.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScholarPreset {
    #[default]
    SoloTactician,
    AshCommander,
}

impl ScholarPreset {
    pub const fn output_multiplier(self) -> f32 {
        match self {
            Self::SoloTactician => 1.05,
            Self::AshCommander => 0.80,
        }
    }

    pub const fn ally_support_multiplier(self) -> f32 {
        match self {
            Self::SoloTactician => 1.0,
            Self::AshCommander => 1.50,
        }
    }

    pub const fn ally_damage_multiplier(self) -> f32 {
        match self {
            Self::SoloTactician => 1.0,
            Self::AshCommander => 1.25,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScholarSettings {
    pub preset: ScholarPreset,
    pub ground_aim: bool,
    pub simple_gauge: bool,
    pub fairy_appearance: FairyForm,
    pub permanent_seraphism_attire: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScholarGaugeSnapshot {
    pub aetherflow_stacks: u8,
    pub faerie_gauge: u8,
    pub dissipate_remaining_ms: u32,
    pub mp: u32,
    pub preset: ScholarPreset,
    pub faerie_suppressed: bool,
    pub fairy_summoned: bool,
    pub fairy_appearance: FairyForm,
    pub seraph_remaining_ms: u32,
    pub seraphism_remaining_ms: u32,
    pub union_active: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct StatusSnapshot {
    pub status_id: u32,
    pub icon_id: u32,
    pub label_cn: &'static str,
    pub remaining_secs: f32,
}

impl StatusSnapshot {
    pub const fn with_remaining(mut self, secs: f32) -> Self {
        self.remaining_secs = secs;
        self
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct Prepared {
    pub skill: &'static Skill,
    pub cast_secs: f32,
    pub mp_cost: u32,
    recitation: bool,
    swift: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ResolvedUse {
    pub guaranteed_crit: bool,
    pub emergency: bool,
    pub healing_magic_multiplier: f32,
}

#[derive(Default)]
pub(crate) struct Timers {
    pub recitation: f64,
    pub emergency: f64,
    pub swift: f64,
    pub surecast: f64,
    pub lucid: f64,
    pub impact_ready: f64,
}

pub(crate) struct ScholarState {
    pub mp: u32,
    pub stacks: u8,
    pub(super) gauge: u8,
    pub level: u8,
    pub(super) clock: f64,
    gcd_until: f64,
    lucid_next_tick: f64,
    next_regen: f64,
    cooldowns: [f64; actions::SKILLS.len()],
    pub timers: Timers,
    pub fairy: Fairy,
    rng: u32,
}

impl Default for ScholarState {
    fn default() -> Self {
        Self {
            mp: MAX_MP,
            stacks: 0,
            gauge: 0,
            level: 100,
            clock: 0.0,
            gcd_until: 0.0,
            lucid_next_tick: f64::INFINITY,
            next_regen: SERVER_TICK,
            cooldowns: [0.0; actions::SKILLS.len()],
            timers: Timers::default(),
            fairy: Fairy::default(),
            rng: 0x838_7031,
        }
    }
}

pub fn level_for_build(build: &PlayerBuildSnapshot) -> u8 {
    match build.resolved_unlock_rl() {
        Some(u32::MAX) | None => 100,
        Some(rl) => rl.clamp(1, 100) as u8,
    }
}

impl ScholarState {
    // Rebase deadlines onto the fresh state so switching cannot refund an ability.
    pub(super) fn restore_recasts(&mut self, previous: &Self) {
        self.gcd_until = (previous.gcd_until - previous.clock).max(0.0);
        self.cooldowns = previous.cooldowns.map(|end| (end - previous.clock).max(0.0));
    }

    pub(super) fn tick_dormant(&mut self, dt: f32) {
        let elapsed = f64::from(dt);
        self.gcd_until = (self.gcd_until - elapsed).max(0.0);
        for end in &mut self.cooldowns {
            *end = (*end - elapsed).max(0.0);
        }
    }

    pub fn remaining(&self, until: f64) -> f32 {
        (until - self.clock).max(0.0) as f32
    }

    pub fn active(&self, until: f64) -> bool {
        until > self.clock
    }

    pub fn gcd(&self) -> f32 {
        self.remaining(self.gcd_until)
    }

    pub fn cooldown(&self, skill: &Skill) -> f32 {
        let until = match skill.id {
            16546 => return 0.0,
            37037 => self.cooldowns[Self::index(actions::skill(3586).unwrap())],
            _ if skill.gcd => self.gcd_until,
            _ => self.cooldowns[Self::index(skill)],
        };
        self.remaining(until)
    }

    pub fn action(&self, slot: u32) -> Option<&'static Skill> {
        let id = match slot {
            16545 if matches!(self.fairy.lifecycle, Lifecycle::Seraph { .. }) => 16546,
            7437 if self.fairy.link().is_some() => 7869,
            185 if self.active(self.fairy.seraphism_until) => 37015,
            186 | 37013 if self.active(self.fairy.seraphism_until) => 37016,
            3586 if self.active(self.fairy.seraphism_until) => 37037,
            _ => actions::resolve_action(slot, self.level),
        };
        actions::skill(id)
    }

    fn index(skill: &Skill) -> usize {
        actions::SKILLS
            .iter()
            .position(|s| s.id == skill.id)
            .expect("registered Scholar action")
    }

    fn recitation(&self, skill: &Skill) -> bool {
        matches!(skill.id, 185 | 186 | 37013 | 37015 | 37016 | 3583 | 7434)
            && self.active(self.timers.recitation)
    }

    pub fn cost(&self, skill: &Skill) -> (u32, bool) {
        if self.recitation(skill) {
            (0, false)
        } else {
            (skill.mp, skill.aetherflow)
        }
    }

    pub fn prepare(&self, skill: &'static Skill) -> Option<Prepared> {
        let (mp_cost, stack) = self.cost(skill);
        if !skill.enabled
            || self.level < skill.level
            || self.cooldown(skill) > 0.0
            || self.mp < mp_cost
            || (stack && self.stacks == 0)
            || (skill.id == 37012 && !self.active(self.timers.impact_ready))
            || !self.fairy.permits(skill.id, self.gauge, self.clock)
        {
            return None;
        }
        let swift = skill.gcd && skill.cast_ms > 0 && self.active(self.timers.swift);
        Some(Prepared {
            skill,
            mp_cost,
            recitation: self.recitation(skill),
            swift,
            cast_secs: if swift {
                0.0
            } else {
                skill.cast_ms as f32 / 1000.0
            },
        })
    }

    pub fn start(&mut self, prepared: Prepared) {
        if prepared.skill.gcd {
            self.gcd_until = self.clock + GCD;
        }
    }

    pub fn cancel(&mut self, prepared: Prepared) {
        if prepared.skill.gcd {
            self.gcd_until = self.clock;
        }
    }

    pub fn release(&mut self, prepared: Prepared) -> ResolvedUse {
        let skill = prepared.skill;
        self.mp = self.mp.saturating_sub(prepared.mp_cost);
        if skill.aetherflow {
            if !prepared.recitation {
                self.stacks -= 1;
            }
            self.gauge = (self.gauge + 10).min(100);
        }
        if !skill.gcd && skill.id != 16546 {
            let shared = if skill.id == 37037 { actions::skill(3586).unwrap() } else { skill };
            self.cooldowns[Self::index(shared)] = self.clock + f64::from(skill.recast_ms) / 1000.0;
        }
        if prepared.recitation {
            self.timers.recitation = 0.0;
        }
        if prepared.swift {
            self.timers.swift = 0.0;
        }
        let emergency = matches!(skill.id, 185 | 186 | 37013 | 37015 | 37016)
            && self.active(self.timers.emergency);
        if emergency {
            self.timers.emergency = 0.0;
        }
        let heal_mult = if matches!(self.fairy.lifecycle, Lifecycle::Dissipated { .. }) {
            1.20
        } else {
            1.0
        };
        match skill.id {
            166 => {
                self.stacks = 3;
                self.mp = (self.mp + 2000).min(MAX_MP);
            }
            7436 if self.level >= 92 => self.timers.impact_ready = self.clock + 30.0,
            37012 => self.timers.impact_ready = 0.0,
            16542 => self.timers.recitation = self.clock + 15.0,
            3586 | 37037 => self.timers.emergency = self.clock + 15.0,
            3587 => self.stacks = 3,
            37014 => self.cooldowns[Self::index(actions::skill(3586).unwrap())] = self.clock,
            7561 => self.timers.swift = self.clock + 10.0,
            7559 => self.timers.surecast = self.clock + 6.0,
            7562 => {
                self.timers.lucid = self.clock + 21.0;
                self.lucid_next_tick = self.clock + SERVER_TICK;
            }
            _ => {}
        }
        ResolvedUse {
            guaranteed_crit: prepared.recitation,
            emergency,
            healing_magic_multiplier: heal_mult,
        }
    }

    pub fn advance(&mut self, dt: f32, in_combat: bool) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        self.clock += f64::from(dt);
        while self.next_regen <= self.clock + 1e-6 {
            self.next_regen += SERVER_TICK;
            self.mp = (self.mp + if in_combat { 200 } else { 600 }).min(MAX_MP);
        }
        while self.lucid_next_tick <= self.clock + 1e-6 && self.lucid_next_tick <= self.timers.lucid
        {
            self.lucid_next_tick += SERVER_TICK;
            self.mp = (self.mp + 550).min(MAX_MP);
        }
    }

    pub fn gauge(&self, preset: ScholarPreset) -> ScholarGaugeSnapshot {
        let remaining_ms = |until| (self.remaining(until) * 1000.0).ceil() as u32;
        let (dissipate_remaining_ms, seraph_remaining_ms) = match self.fairy.lifecycle {
            Lifecycle::Dissipated { until, .. } => (remaining_ms(until), 0),
            Lifecycle::Seraph { until, .. } => (0, remaining_ms(until)),
            _ => (0, 0),
        };
        ScholarGaugeSnapshot {
            aetherflow_stacks: self.stacks,
            faerie_gauge: self.gauge,
            dissipate_remaining_ms,
            mp: self.mp,
            preset,
            faerie_suppressed: dissipate_remaining_ms > 0,
            fairy_summoned: self.fairy.is_present(),
            fairy_appearance: FairyForm::default(),
            seraph_remaining_ms,
            seraphism_remaining_ms: remaining_ms(self.fairy.seraphism_until),
            union_active: self.fairy.link().is_some(),
        }
    }

    pub fn roll_crit(&mut self, chance_percent: u32) -> bool {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 17;
        self.rng ^= self.rng << 5;
        self.rng % 100 < chance_percent
    }
}

#[cfg(test)]
mod tests;
