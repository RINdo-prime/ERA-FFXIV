//! Dark Knight effects shared by the render-side job and the native combat settlement.

use parking_lot::Mutex;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::party::PartyTarget;
use super::target::TargetHandleKey;

mod native;
pub(crate) use native::{attacker_effects, read_animation, step_native, sync_interruptible_casts};
pub use native::{can_interrupt, enemy_control_remaining, interrupt, stun};

const LIVING_DEAD_DURATION: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DarkKnightPreset {
    #[default]
    Solo,
    MainTank,
}

impl DarkKnightPreset {
    pub const fn damage_multiplier(self) -> f32 {
        match self {
            Self::Solo => 1.0,
            Self::MainTank => 0.80,
        }
    }

    pub const fn enmity_multiplier(self) -> f32 {
        match self {
            Self::Solo => 1.0,
            Self::MainTank => 1.5,
        }
    }

    pub const fn incoming_damage_multiplier(self) -> f32 {
        match self {
            Self::Solo => 1.0,
            Self::MainTank => 0.85,
        }
    }

    pub const fn tbn_hp_fraction(self) -> f32 {
        match self {
            Self::Solo => 0.25,
            Self::MainTank => 0.35,
        }
    }

    pub const fn poise_damage_multiplier(self, guard_active: bool) -> f32 {
        match (self, guard_active) {
            (Self::Solo, false) => 1.0,
            (Self::Solo, true) => 0.50,
            (Self::MainTank, false) => 0.75,
            (Self::MainTank, true) => 0.35,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DarkKnightStatusSnapshot {
    pub status_id: u32,
    /// Numeric icon ID resolved to the `_hr1` texture by the atlas.
    pub icon_id: u32,
    /// `None` denotes an indefinite status.
    pub remaining_secs: Option<f32>,
    pub stacks: u8,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DarkKnightHudSnapshot {
    pub darkside_remaining_ms: u32,
    pub dark_arts_active: bool,
    pub living_shadow_remaining_ms: u32,
    pub blood: u8,
    pub grit_active: bool,
    pub preset_mode: DarkKnightPreset,
    pub player_buffs: Vec<DarkKnightStatusSnapshot>,
    pub target_debuffs: Vec<DarkKnightStatusSnapshot>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LivingDeadPhase {
    LivingDead,
    WalkingDead,
    UndeadRebirth,
}

#[derive(Debug, Clone, Copy)]
struct LivingDead {
    target: PartyTarget,
    phase: LivingDeadPhase,
    until: Instant,
    healing_quarters: u8,
}

impl LivingDead {
    fn protects(self, now: Instant) -> bool {
        now < self.until && self.phase != LivingDeadPhase::UndeadRebirth
    }

    fn expired_lethally(self, now: Instant) -> bool {
        now >= self.until && self.phase == LivingDeadPhase::WalkingDead
    }

    fn clamp_hit(&mut self, hp: i32, now: Instant) -> i32 {
        if hp > 0 || !self.protects(now) {
            return hp;
        }
        if self.phase == LivingDeadPhase::LivingDead {
            self.phase = LivingDeadPhase::WalkingDead;
            self.until = now + LIVING_DEAD_DURATION;
        }
        1
    }

    fn heal_on_hit(&mut self, max_hp: i32, now: Instant) -> i32 {
        if max_hp <= 0 || now >= self.until || self.phase != LivingDeadPhase::WalkingDead {
            return 0;
        }
        // Difference between consecutive quarters preserves exact total healing for any max HP.
        // Credit earned healing, including overheal, so four confirmed hits always cleanse it.
        let before = i64::from(max_hp) * i64::from(self.healing_quarters) / 4;
        self.healing_quarters += 1;
        let after = i64::from(max_hp) * i64::from(self.healing_quarters) / 4;
        if self.healing_quarters == 4 {
            self.phase = LivingDeadPhase::UndeadRebirth;
        }
        (after - before) as i32
    }
}

#[derive(Clone, Copy)]
struct TankCombat {
    active: bool,
    preset: DarkKnightPreset,
    dark_arts: bool,
    living_dead: Option<LivingDead>,
    sustain_actions: &'static [u32],
    grit: bool,
    enmity: f32,
    guard_until: Option<Instant>,
    arms_length_until: Option<Instant>,
}

const EMPTY: TankCombat = TankCombat {
    active: false,
    preset: DarkKnightPreset::Solo,
    dark_arts: false,
    living_dead: None,
    sustain_actions: &[],
    grit: false,
    enmity: 1.0,
    guard_until: None,
    arms_length_until: None,
};

static TANK: Mutex<TankCombat> = Mutex::new(EMPTY);
static TANK_ACTIVE: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy, Debug, Default)]
pub struct TankHitReward {
    pub mp: u32,
    pub blood: u8,
    pub dash_reduction_ms: u32,
    pub heal_fraction: f32,
    pub enmity_multiplier: f32,
    pub blood_weapon: bool,
}

static ARMED_HITS: Mutex<VecDeque<(u64, Instant, TankHitReward)>> = Mutex::new(VecDeque::new());
static CONFIRMED_HITS: Mutex<Vec<TankHitReward>> = Mutex::new(Vec::new());

pub fn activate(sustain_actions: &'static [u32]) {
    let _hit = super::party::lock_hit();
    *TANK.lock() = TankCombat {
        active: true,
        sustain_actions,
        ..EMPTY
    };
    TANK_ACTIVE.store(true, Ordering::Release);
}

pub fn clear() {
    if !TANK_ACTIVE.swap(false, Ordering::AcqRel) {
        return;
    }
    let _hit = super::party::lock_hit();
    *TANK.lock() = EMPTY;
    ARMED_HITS.lock().clear();
    CONFIRMED_HITS.lock().clear();
    native::clear_controls();
}

pub fn is_active() -> bool {
    TANK_ACTIVE.load(Ordering::Acquire)
}

pub fn arm_hit_reward(cast_id: u64, reward: TankHitReward, now: Instant) {
    let _hit = super::party::lock_hit();
    if !is_active() {
        return;
    }
    let mut pending = ARMED_HITS.lock();
    pending.retain(|(_, until, _)| *until > now);
    if pending.len() >= 32 {
        pending.pop_front();
    }
    pending.push_back((cast_id, now + Duration::from_secs(5), reward));
}

pub(crate) fn take_hit_reward(cast_id: u64, now: Instant) -> Option<TankHitReward> {
    let mut pending = ARMED_HITS.lock();
    pending.retain(|(_, until, _)| *until > now);
    let index = pending.iter().position(|(id, _, _)| *id == cast_id)?;
    let (_, _, reward) = pending.remove(index)?;
    Some(reward)
}

pub(crate) fn confirm_hit_reward(reward: TankHitReward) {
    let mut confirmed = CONFIRMED_HITS.lock();
    if confirmed.len() < 32 {
        confirmed.push(reward);
    }
}

pub fn drain_hit_rewards() -> Vec<TankHitReward> {
    std::mem::take(&mut *CONFIRMED_HITS.lock())
}

pub fn dark_arts_active() -> bool {
    TANK.lock().dark_arts
}

pub fn consume_dark_arts() -> bool {
    std::mem::take(&mut TANK.lock().dark_arts)
}

pub(crate) fn on_blackest_night_broken() {
    let mut state = TANK.lock();
    state.dark_arts |= state.active;
}

pub fn start_living_dead(target: PartyTarget, now: Instant) {
    let mut state = TANK.lock();
    if state.active {
        state.living_dead = Some(LivingDead {
            target,
            phase: LivingDeadPhase::LivingDead,
            until: now + LIVING_DEAD_DURATION,
            healing_quarters: 0,
        });
    }
}

pub fn living_dead_status(now: Instant) -> Option<(LivingDeadPhase, Duration)> {
    let status = TANK.lock().living_dead?;
    (now < status.until).then(|| (status.phase, status.until - now))
}

pub(crate) fn protects(target: PartyTarget, now: Instant) -> bool {
    TANK.lock()
        .living_dead
        .is_some_and(|s| s.target == target && s.protects(now))
}

pub(crate) fn clamp_hit(target: PartyTarget, hp: i32, now: Instant) -> i32 {
    TANK.lock()
        .living_dead
        .as_mut()
        .filter(|s| s.target == target)
        .map_or(hp, |s| s.clamp_hit(hp, now))
}

pub(crate) fn take_death_at_safe_tick(target: PartyTarget, now: Instant) -> bool {
    let mut tank = TANK.lock();
    let Some(status) = tank.living_dead else {
        return false;
    };
    if status.target != target || now >= status.until {
        tank.living_dead = None;
    }
    status.target == target && status.expired_lethally(now)
}

pub(crate) fn heal_on_confirmed_hit(
    action: u32,
    target: PartyTarget,
    max_hp: i32,
    now: Instant,
) -> i32 {
    let mut tank = TANK.lock();
    if !tank.sustain_actions.contains(&action) {
        return 0;
    }
    tank.living_dead
        .as_mut()
        .filter(|s| s.target == target)
        .map_or(0, |status| status.heal_on_hit(max_hp, now))
}

pub fn set_preset(preset: DarkKnightPreset) {
    let mut tank = TANK.lock();
    if tank.active {
        tank.preset = preset;
        tank.enmity = preset.enmity_multiplier();
    }
}

pub fn set_grit_with_enmity(active: bool, multiplier: f32) {
    let mut tank = TANK.lock();
    tank.grit = active && tank.active;
    tank.enmity = multiplier;
}

pub fn provoke(target: TargetHandleKey, multiplier: f32, now: Instant) {
    let mut tank = TANK.lock();
    if tank.active && target.is_valid() {
        tank.enmity = tank.enmity.max(multiplier);
        tank.guard_until = Some(now + Duration::from_secs_f32(3.0 * multiplier.clamp(1.0, 2.0)));
    }
}

pub fn apply_arms_length(now: Instant) {
    let mut tank = TANK.lock();
    if tank.active {
        tank.arms_length_until = Some(now + Duration::from_secs(6));
    }
}

pub fn arms_length_remaining(now: Instant) -> f32 {
    TANK.lock().arms_length_until.map_or(0.0, |until| {
        until.saturating_duration_since(now).as_secs_f32()
    })
}

pub(crate) fn incoming_damage_multiplier() -> f32 {
    if !is_active() {
        return 1.0;
    }
    TANK.lock().preset.incoming_damage_multiplier()
}

pub(crate) fn incoming_poise_multiplier(now: Instant) -> f32 {
    if !is_active() {
        return 1.0;
    }
    let state = TANK.lock();
    let guard = state.grit || state.guard_until.is_some_and(|until| until > now);
    state.preset.poise_damage_multiplier(guard)
}

#[cfg(test)]
mod tests;
