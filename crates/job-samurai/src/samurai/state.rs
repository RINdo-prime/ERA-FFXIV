//! Pure Rust FFXIV Samurai combat state machine (Single Source of Truth, W01a–W07b).
//!
//! Zero DX12 or Elden Ring memory dependencies; fully deterministic and unit-tested offline.

use super::actions::{
    resolve_limit_break_tier, ActiveCastKind, IaijutsuVariant, SamSkill, SamuraiUnlockCaps,
};
use super::snapshot::{CastBarSnapshot, QuickBarSnapshot, SamuraiHudSnapshot, SkillSlotSnapshot};

pub const KENKI_MAX: u8 = 100;
pub const MEDITATION_MAX: u8 = 3;
pub const BASE_GCD_SECS: f32 = 2.50;
/// Fuka (风花) 13% weaponskill haste: 2.50 * (1 - 0.13) = 2.175s (~2.17s).
pub const FUKA_GCD_SECS: f32 = 2.17;
pub const COMBO_TIMEOUT_SECS: f32 = 30.0;
pub const BUFF_DURATION_SECS: f32 = 40.0;
pub const MEIKYO_DURATION_SECS: f32 = 15.0;
pub const ENHANCED_ENPI_DURATION_SECS: f32 = 15.0;
pub const THIRD_EYE_DURATION_SECS: f32 = 4.0;
pub const THIRD_EYE_PROC_DURATION_SECS: f32 = 10.0;
pub const TENGENTSU_HOT_DURATION_SECS: f32 = 9.0;
pub const TENGENTSU_HOT_TICK_SECS: f32 = 3.0;
pub const HIGANBANA_DOT_SECS: f32 = 60.0;
pub const IAIJUTSU_CAST_SECS: f32 = 1.30;
pub const OGI_NAMIKIRI_CAST_SECS: f32 = 1.30;
pub const KAITEN_DURATION_SECS: f32 = 10.0;
/// Authentic FFXIV 7.0 `燕回返预备` (`Status[3852]`) duration granted by Tenka Goken / Midare Setsugekka / Tendo.
pub const TSUBAME_READY_DURATION_SECS: f32 = 30.0;
pub const OGI_READY_DURATION_SECS: f32 = 30.0;
pub const KAESHI_NAMIKIRI_DURATION_SECS: f32 = 30.0;
pub const ZANSHIN_READY_DURATION_SECS: f32 = 30.0;
pub const TENDO_DURATION_SECS: f32 = 30.0;
pub const BLOODBATH_DURATION_SECS: f32 = 20.0;
pub const TRUE_NORTH_DURATION_SECS: f32 = 10.0;
pub const ARMS_LENGTH_DURATION_SECS: f32 = 6.0;
pub const ACTION_QUEUE_WINDOW_SECS: f32 = 0.50;
pub const OGCD_LOCK_SECS: f32 = 0.35;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SenFlags {
    pub setsu: bool,
    pub getsu: bool,
    pub ka: bool,
}

impl SenFlags {
    pub const fn count(self) -> u8 {
        (self.setsu as u8) + (self.getsu as u8) + (self.ka as u8)
    }

    pub fn clear(&mut self) {
        self.setsu = false;
        self.getsu = false;
        self.ka = false;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComboStep {
    None,
    AfterHakaze,
    AfterJinpu,
    AfterShifu,
    AfterFuga,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ChargeCooldown {
    charges: u8,
    max_charges: u8,
    recharge_secs: f32,
    /// Seconds remaining until next charge finishes recharging (`0.0` when at `max_charges`).
    recharge_remaining: f32,
}

impl ChargeCooldown {
    const fn new(max_charges: u8, recharge_secs: f32) -> Self {
        Self {
            charges: max_charges,
            max_charges,
            recharge_secs,
            recharge_remaining: 0.0,
        }
    }

    #[inline]
    fn has_charge(&self) -> bool {
        self.charges > 0
    }

    /// Time until at least 1 charge is available (`0.0` if already usable).
    #[inline]
    fn time_until_usable(&self) -> f32 {
        if self.charges > 0 {
            0.0
        } else {
            self.recharge_remaining
        }
    }

    fn consume(&mut self) {
        if self.charges == 0 {
            return;
        }
        let was_full = self.charges == self.max_charges;
        self.charges -= 1;
        if was_full && self.recharge_secs > 0.0 {
            self.recharge_remaining = self.recharge_secs;
        }
    }

    fn tick(&mut self, mut dt: f32) {
        if self.recharge_secs <= 0.0 || self.charges >= self.max_charges {
            self.recharge_remaining = 0.0;
            return;
        }
        while dt > 0.0 && self.charges < self.max_charges {
            if dt >= self.recharge_remaining {
                dt -= self.recharge_remaining;
                self.charges += 1;
                if self.charges < self.max_charges {
                    self.recharge_remaining = self.recharge_secs;
                } else {
                    self.recharge_remaining = 0.0;
                }
            } else {
                self.recharge_remaining -= dt;
                dt = 0.0;
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ActiveCast {
    kind: ActiveCastKind,
    elapsed: f32,
    duration: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct QueuedAction {
    skill: SamSkill,
    ttl: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    OnGcd,
    OnCooldown,
    Casting,
    AnimationLocked,
    InsufficientKenki,
    NoSen,
    NoTsubameTarget,
    InsufficientMeditation,
    MissingProc,
    InsufficientLimitBreak,
    LockedByUnlockCap,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExecutedSkill {
    pub skill: SamSkill,
    pub effective_action_id: u32,
    pub effective_name_cn: &'static str,
    pub combo_hit: bool,
    pub enhanced: bool,
    pub kenki_delta: i8,
    /// `true` when `必杀剑·回天 (7494)` was consumed by this Iaijutsu or Ogi Namikiri (`x1.50` potency!).
    pub kaiten_buffed: bool,
    /// `Some(tier)` (`1..=3`) when a Limit Break cast completed and must consume the host LB gauge.
    pub consumed_lb_tier: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StartedCast {
    pub kind: ActiveCastKind,
    pub variant: Option<IaijutsuVariant>,
    pub action_id: u32,
    pub name_cn: &'static str,
    pub duration: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CastOutcome {
    Executed(ExecutedSkill),
    CastStarted(StartedCast),
    Queued(SamSkill),
    Rejected(RejectReason),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TickEvents {
    pub cast_interrupted: Option<ActiveCastKind>,
    pub completed_cast: Option<ExecutedSkill>,
    pub dequeued_execution: Option<ExecutedSkill>,
    pub dequeued_cast_start: Option<StartedCast>,
    /// Number of `通天眼` HoT heal pulses emitted on this tick (up to 3 across 9s).
    pub tengentsu_hot_ticks: u8,
}

pub struct SamuraiStateMachine {
    caps: SamuraiUnlockCaps,
    sen: SenFlags,
    kenki: u8,
    meditation: u8,
    fugetsu_remaining: f32,
    fuka_remaining: f32,
    meikyo_stacks: u8,
    meikyo_remaining: f32,
    enhanced_enpi_remaining: f32,
    third_eye_remaining: f32,
    third_eye_procced_remaining: f32,
    tengentsu_hot_remaining: f32,
    tengentsu_hot_tick_accum: f32,
    higanbana_dot_remaining: f32,
    // W07b/W07c 6.0/7.0 + Kaiten + Role Action buffs
    kaiten_remaining: f32,
    tsubame_ready_remaining: f32,
    ogi_ready_remaining: f32,
    kaeshi_namikiri_remaining: f32,
    zanshin_ready_remaining: f32,
    tendo_remaining: f32,
    bloodbath_remaining: f32,
    true_north_remaining: f32,
    arms_length_remaining: f32,
    // Combo, GCD, Cast & Queue
    combo_step: ComboStep,
    combo_remaining: f32,
    gcd_remaining: f32,
    gcd_total: f32,
    ogcd_lock_remaining: f32,
    cast: Option<ActiveCast>,
    interrupt_flash_remaining: f32,
    last_interrupt_kind: Option<ActiveCastKind>,
    last_iaijutsu: Option<IaijutsuVariant>,
    last_iaijutsu_was_tendo: bool,
    cooldowns: [ChargeCooldown; SamSkill::ALL.len()],
    queued: Option<QueuedAction>,
}

impl Default for SamuraiStateMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl SamuraiStateMachine {
    pub fn new() -> Self {
        Self::with_caps(SamuraiUnlockCaps::max_level())
    }

    pub fn with_caps(caps: SamuraiUnlockCaps) -> Self {
        let mut cooldowns = [ChargeCooldown::new(1, 0.0); SamSkill::ALL.len()];
        for skill in SamSkill::ALL {
            let m = skill.meta();
            cooldowns[skill.index()] = ChargeCooldown::new(m.max_charges, m.cooldown_secs);
        }
        Self {
            caps,
            sen: SenFlags::default(),
            kenki: 0,
            meditation: 0,
            fugetsu_remaining: 0.0,
            fuka_remaining: 0.0,
            meikyo_stacks: 0,
            meikyo_remaining: 0.0,
            enhanced_enpi_remaining: 0.0,
            third_eye_remaining: 0.0,
            third_eye_procced_remaining: 0.0,
            tengentsu_hot_remaining: 0.0,
            tengentsu_hot_tick_accum: 0.0,
            higanbana_dot_remaining: 0.0,
            kaiten_remaining: 0.0,
            tsubame_ready_remaining: 0.0,
            ogi_ready_remaining: 0.0,
            kaeshi_namikiri_remaining: 0.0,
            zanshin_ready_remaining: 0.0,
            tendo_remaining: 0.0,
            bloodbath_remaining: 0.0,
            true_north_remaining: 0.0,
            arms_length_remaining: 0.0,
            combo_step: ComboStep::None,
            combo_remaining: 0.0,
            gcd_remaining: 0.0,
            gcd_total: BASE_GCD_SECS,
            ogcd_lock_remaining: 0.0,
            cast: None,
            interrupt_flash_remaining: 0.0,
            last_interrupt_kind: None,
            last_iaijutsu: None,
            last_iaijutsu_was_tendo: false,
            cooldowns,
            queued: None,
        }
    }

    #[inline]
    pub fn caps(&self) -> SamuraiUnlockCaps {
        self.caps
    }

    pub fn set_caps(&mut self, caps: SamuraiUnlockCaps) {
        self.caps = caps;
    }

    pub fn sen(&self) -> SenFlags {
        self.sen
    }

    pub fn kenki(&self) -> u8 {
        self.kenki
    }

    pub fn meditation(&self) -> u8 {
        self.meditation
    }

    pub fn current_gcd_duration(&self) -> f32 {
        if self.fuka_remaining > 0.0 {
            FUKA_GCD_SECS
        } else {
            BASE_GCD_SECS
        }
    }

    pub fn is_casting(&self) -> bool {
        self.cast.is_some()
    }

    pub(crate) fn clear_queued_action(&mut self) {
        self.queued = None;
    }

    pub fn combo_step(&self) -> ComboStep {
        self.combo_step
    }

    pub fn last_iaijutsu(&self) -> Option<IaijutsuVariant> {
        self.last_iaijutsu
    }

    pub fn last_iaijutsu_was_tendo(&self) -> bool {
        self.last_iaijutsu_was_tendo
    }

    pub fn meikyo_stacks(&self) -> u8 {
        self.meikyo_stacks
    }

    pub fn fugetsu_remaining(&self) -> f32 {
        self.fugetsu_remaining
    }

    pub fn fuka_remaining(&self) -> f32 {
        self.fuka_remaining
    }

    pub fn enhanced_enpi_active(&self) -> bool {
        self.enhanced_enpi_remaining > 0.0
    }

    pub fn third_eye_active(&self) -> bool {
        self.third_eye_remaining > 0.0
    }

    pub fn third_eye_procced(&self) -> bool {
        self.third_eye_procced_remaining > 0.0
    }

    pub fn tengentsu_hot_remaining(&self) -> f32 {
        self.tengentsu_hot_remaining
    }

    pub fn higanbana_dot_remaining(&self) -> f32 {
        self.higanbana_dot_remaining
    }

    pub fn kaiten_remaining(&self) -> f32 {
        self.kaiten_remaining
    }

    pub fn tsubame_ready_remaining(&self) -> f32 {
        self.tsubame_ready_remaining
    }

    pub fn ogi_ready_remaining(&self) -> f32 {
        self.ogi_ready_remaining
    }

    pub fn kaeshi_namikiri_remaining(&self) -> f32 {
        self.kaeshi_namikiri_remaining
    }

    pub fn zanshin_ready_remaining(&self) -> f32 {
        self.zanshin_ready_remaining
    }

    pub fn tendo_remaining(&self) -> f32 {
        self.tendo_remaining
    }

    pub fn bloodbath_remaining(&self) -> f32 {
        self.bloodbath_remaining
    }

    pub fn true_north_remaining(&self) -> f32 {
        self.true_north_remaining
    }

    pub fn arms_length_remaining(&self) -> f32 {
        self.arms_length_remaining
    }

    /// Synchronize the live target-bound `HiganbanaDotTracker` duration into the HUD snapshot.
    pub fn sync_higanbana_dot_remaining(&mut self, remaining_secs: f32) {
        self.higanbana_dot_remaining = if remaining_secs.is_finite() {
            remaining_secs.max(0.0)
        } else {
            0.0
        };
    }

    /// Notify that player absorbed a hit during the active Third Eye / Tengentsu window.
    /// Grants +10 Kenki (clamped to 100) and starts 9s `通天眼` HoT when 7.0 upgrade is active.
    pub fn trigger_third_eye_proc(&mut self) -> bool {
        if self.third_eye_remaining <= 0.0 {
            return false;
        }
        self.consume_verified_third_eye_proc();
        true
    }

    /// Consume a simulation-thread verified Third Eye / Tengentsu proc.
    /// Always clears the active window, awards +10 Kenki, and arms `通天眼` 9s HoT if upgraded.
    pub fn consume_verified_third_eye_proc(&mut self) {
        self.third_eye_remaining = 0.0;
        self.third_eye_procced_remaining = THIRD_EYE_PROC_DURATION_SECS;
        if self.caps.upgrade_third_eye_to_tengentsu {
            self.tengentsu_hot_remaining = TENGENTSU_HOT_DURATION_SECS;
            self.tengentsu_hot_tick_accum = 0.0;
        }
        self.add_kenki(10);
    }

    /// Reset all gauges, buffs, and cooldowns while preserving `caps`.
    pub fn reset(&mut self) {
        let caps = self.caps;
        *self = Self::with_caps(caps);
    }

    /// Immediately cancel any in-flight cast (preserving Sen/procs/LB), drop any queued pre-input,
    /// and clear temporary defensive/utility buffs on weapon-swap dormancy (`VanillaFallback`).
    pub fn cancel_cast_and_clear_queue(&mut self) -> bool {
        let had_cast = self.cast.take().is_some();
        let had_queue = self.queued.take().is_some();
        self.interrupt_flash_remaining = 0.0;
        self.last_interrupt_kind = None;
        self.third_eye_remaining = 0.0;
        self.tengentsu_hot_remaining = 0.0;
        self.tengentsu_hot_tick_accum = 0.0;
        self.arms_length_remaining = 0.0;
        self.bloodbath_remaining = 0.0;
        self.true_north_remaining = 0.0;
        self.kaiten_remaining = 0.0;
        had_cast || had_queue
    }

    /// Testing helper (`[F10]`): instantly fill 3 Sen (雪/月/花), 100 Kenki, 3 Meditation,
    /// 40s Fugetsu/Fuka, and ready all charges/cooldowns for rapid Training Dummy verification.
    pub fn debug_fill_resources(&mut self) {
        self.sen.setsu = true;
        self.sen.getsu = true;
        self.sen.ka = true;
        self.kenki = KENKI_MAX;
        self.meditation = MEDITATION_MAX;
        self.fugetsu_remaining = 40.0;
        self.fuka_remaining = 40.0;
        self.gcd_remaining = 0.0;
        self.ogcd_lock_remaining = 0.0;
        for cd in &mut self.cooldowns {
            cd.charges = cd.max_charges;
            cd.recharge_remaining = 0.0;
        }
    }

    /// Testing helper (`[F10]`): also grant 7.0 burst procs (`天道` + `奥义斩浪预备` + `残心预备`).
    pub fn debug_fill_70_procs(&mut self) {
        self.debug_fill_resources();
        if self.caps.enable_tendo {
            self.tendo_remaining = TENDO_DURATION_SECS;
        }
        if self.caps.enable_ogi_namikiri {
            self.ogi_ready_remaining = OGI_READY_DURATION_SECS;
            self.kaeshi_namikiri_remaining = 0.0;
        }
        if self.caps.enable_zanshin {
            self.zanshin_ready_remaining = ZANSHIN_READY_DURATION_SECS;
        }
    }

    fn add_kenki(&mut self, amount: u8) {
        self.kenki = self.kenki.saturating_add(amount).min(KENKI_MAX);
    }

    #[inline]
    pub fn is_skill_unlocked(&self, skill: SamSkill) -> bool {
        self.caps.is_skill_unlocked(skill)
    }

    #[inline]
    fn effective_lb_tier(&self, lb_tier: u8) -> u8 {
        lb_tier.min(self.caps.max_lb_tier)
    }

    fn resolve_skill_identity(&self, skill: SamSkill, lb_tier: u8) -> (u32, &'static str) {
        match skill {
            SamSkill::Hakaze if self.caps.upgrade_hakaze_to_gyofu => (36963, "晓风"),
            SamSkill::Fuga if self.caps.upgrade_fuga_to_fuko => (25780, "风光"),
            SamSkill::ThirdEye if self.caps.upgrade_third_eye_to_tengentsu => (36962, "天眼通"),
            SamSkill::Iaijutsu => match IaijutsuVariant::from_sen_count(self.sen.count()) {
                Some(v) => {
                    let is_tendo =
                        self.caps.enable_tendo && self.tendo_remaining > 0.0 && v.supports_tendo();
                    (
                        v.resolved_iaijutsu_action_id(is_tendo),
                        v.resolved_iaijutsu_name_cn(is_tendo),
                    )
                }
                None => (
                    SamSkill::Iaijutsu.meta().action_id,
                    SamSkill::Iaijutsu.meta().name_cn,
                ),
            },
            SamSkill::TsubameGaeshi => {
                if self.tsubame_ready_remaining > 0.0 {
                    match self.last_iaijutsu {
                        Some(v) if v.supports_tsubame_ready() => {
                            let is_tendo = self.last_iaijutsu_was_tendo && v.supports_tendo();
                            (
                                v.resolved_kaeshi_action_id(is_tendo),
                                v.resolved_kaeshi_name_cn(is_tendo),
                            )
                        }
                        _ => (
                            SamSkill::TsubameGaeshi.meta().action_id,
                            SamSkill::TsubameGaeshi.meta().name_cn,
                        ),
                    }
                } else {
                    (
                        SamSkill::TsubameGaeshi.meta().action_id,
                        SamSkill::TsubameGaeshi.meta().name_cn,
                    )
                }
            }
            SamSkill::OgiNamikiri => {
                if self.kaeshi_namikiri_remaining > 0.0 {
                    (25782, "回返斩浪")
                } else {
                    (25781, "奥义斩浪")
                }
            }
            SamSkill::LimitBreak => match resolve_limit_break_tier(self.effective_lb_tier(lb_tier)) {
                Some((aid, name, _)) => (aid, name),
                None => (
                    SamSkill::LimitBreak.meta().action_id,
                    SamSkill::LimitBreak.meta().name_cn,
                ),
            },
            _ => {
                let m = skill.meta();
                (m.action_id, m.name_cn)
            }
        }
    }

    fn check_resource_requirements(&self, skill: SamSkill, lb_tier: u8) -> Result<(), RejectReason> {
        if !self.is_skill_unlocked(skill) {
            return Err(RejectReason::LockedByUnlockCap);
        }
        let meta = skill.meta();
        if self.kenki < meta.kenki_cost {
            return Err(RejectReason::InsufficientKenki);
        }
        match skill {
            SamSkill::Iaijutsu => {
                if self.sen.count() == 0 {
                    return Err(RejectReason::NoSen);
                }
            }
            SamSkill::TsubameGaeshi => {
                if self.tsubame_ready_remaining <= 0.0
                    || !self
                        .last_iaijutsu
                        .map_or(false, IaijutsuVariant::supports_tsubame_ready)
                {
                    return Err(RejectReason::NoTsubameTarget);
                }
            }
            SamSkill::Shoha => {
                if self.meditation < MEDITATION_MAX {
                    return Err(RejectReason::InsufficientMeditation);
                }
            }
            SamSkill::OgiNamikiri => {
                if self.kaeshi_namikiri_remaining <= 0.0 && self.ogi_ready_remaining <= 0.0 {
                    return Err(RejectReason::MissingProc);
                }
            }
            SamSkill::Zanshin => {
                if self.zanshin_ready_remaining <= 0.0 {
                    return Err(RejectReason::MissingProc);
                }
            }
            SamSkill::LimitBreak => {
                if self.effective_lb_tier(lb_tier) == 0 {
                    return Err(RejectReason::InsufficientLimitBreak);
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Time until this skill becomes runnable with respect to cast/GCD/cooldown/lock,
    /// assuming its resource requirements are met.
    fn time_until_ready(&self, skill: SamSkill) -> f32 {
        let meta = skill.meta();
        let cast_rem = self
            .cast
            .map(|c| (c.duration - c.elapsed).max(0.0))
            .unwrap_or(0.0);
        let cd_rem = self.cooldowns[skill.index()].time_until_usable();
        let gcd_rem = if meta.is_gcd { self.gcd_remaining } else { 0.0 };
        cast_rem.max(cd_rem).max(gcd_rem).max(self.ogcd_lock_remaining)
    }

    /// Attempt to cast/use `skill` with `lb_tier = 0` (backwards-compatible wrapper).
    pub fn try_cast(&mut self, skill: SamSkill) -> CastOutcome {
        self.try_cast_with_lb(skill, 0)
    }

    /// Attempt to cast/use `skill` immediately, or enqueue into the 0.5s pre-input buffer.
    pub fn try_cast_with_lb(&mut self, skill: SamSkill, lb_tier: u8) -> CastOutcome {
        if let Err(reason) = self.check_resource_requirements(skill, lb_tier) {
            return CastOutcome::Rejected(reason);
        }

        let wait = self.time_until_ready(skill);
        if wait <= 1e-5 {
            self.queued = None;
            return self.execute_now(skill, lb_tier);
        }

        if wait <= ACTION_QUEUE_WINDOW_SECS {
            self.queued = Some(QueuedAction {
                skill,
                ttl: ACTION_QUEUE_WINDOW_SECS,
            });
            return CastOutcome::Queued(skill);
        }

        if self.cast.is_some() {
            CastOutcome::Rejected(RejectReason::Casting)
        } else if !self.cooldowns[skill.index()].has_charge() {
            CastOutcome::Rejected(RejectReason::OnCooldown)
        } else if skill.meta().is_gcd && self.gcd_remaining > 0.0 {
            CastOutcome::Rejected(RejectReason::OnGcd)
        } else {
            CastOutcome::Rejected(RejectReason::AnimationLocked)
        }
    }

    fn execute_now(&mut self, skill: SamSkill, lb_tier: u8) -> CastOutcome {
        let meta = skill.meta();

        // 1. Casted Iaijutsu: starts 1.3s cast; Sen/Tendo/Kaiten NOT consumed until cast completes.
        if skill == SamSkill::Iaijutsu {
            let Some(variant) = IaijutsuVariant::from_sen_count(self.sen.count()) else {
                return CastOutcome::Rejected(RejectReason::NoSen);
            };
            let is_tendo =
                self.caps.enable_tendo && self.tendo_remaining > 0.0 && variant.supports_tendo();
            let kind = ActiveCastKind::Iaijutsu { variant, is_tendo };
            let gcd = self.current_gcd_duration();
            self.gcd_total = gcd;
            self.gcd_remaining = gcd;
            self.cast = Some(ActiveCast {
                kind,
                elapsed: 0.0,
                duration: IAIJUTSU_CAST_SECS,
            });
            return CastOutcome::CastStarted(StartedCast {
                kind,
                variant: Some(variant),
                action_id: kind.action_id(),
                name_cn: kind.name_cn(),
                duration: IAIJUTSU_CAST_SECS,
            });
        }

        // 2. Casted Ogi Namikiri (when not morphed to instant Kaeshi: Namikiri).
        if skill == SamSkill::OgiNamikiri && self.kaeshi_namikiri_remaining <= 0.0 {
            if self.ogi_ready_remaining <= 0.0 {
                return CastOutcome::Rejected(RejectReason::MissingProc);
            }
            let kind = ActiveCastKind::OgiNamikiri;
            let gcd = self.current_gcd_duration();
            self.gcd_total = gcd;
            self.gcd_remaining = gcd;
            self.cast = Some(ActiveCast {
                kind,
                elapsed: 0.0,
                duration: OGI_NAMIKIRI_CAST_SECS,
            });
            return CastOutcome::CastStarted(StartedCast {
                kind,
                variant: None,
                action_id: kind.action_id(),
                name_cn: kind.name_cn(),
                duration: OGI_NAMIKIRI_CAST_SECS,
            });
        }

        // 3. Casted Single-Player Limit Break (LB1 2.0s / LB2 3.0s / LB3 4.0s).
        //    LB gauge is NEVER consumed until cast completes!
        if skill == SamSkill::LimitBreak {
            let eff_tier = self.effective_lb_tier(lb_tier);
            let Some((action_id, name_cn, cast_secs)) = resolve_limit_break_tier(eff_tier) else {
                return CastOutcome::Rejected(RejectReason::InsufficientLimitBreak);
            };
            let kind = ActiveCastKind::LimitBreak {
                tier: eff_tier,
                action_id,
                name_cn,
            };
            self.gcd_total = cast_secs;
            self.gcd_remaining = cast_secs;
            self.cast = Some(ActiveCast {
                kind,
                elapsed: 0.0,
                duration: cast_secs,
            });
            return CastOutcome::CastStarted(StartedCast {
                kind,
                variant: None,
                action_id,
                name_cn,
                duration: cast_secs,
            });
        }

        // 4. Instant GCD / oGCD execution
        if meta.is_gcd {
            let gcd = self.current_gcd_duration();
            self.gcd_total = gcd;
            self.gcd_remaining = gcd;
            self.ogcd_lock_remaining = OGCD_LOCK_SECS;
        } else {
            self.ogcd_lock_remaining = OGCD_LOCK_SECS;
        }
        if meta.cooldown_secs > 0.0 {
            self.cooldowns[skill.index()].consume();
        }

        let mut combo_hit = false;
        let mut enhanced = false;
        let mut kenki_delta: i8 = 0;
        let (mut effective_action_id, mut effective_name_cn) =
            self.resolve_skill_identity(skill, lb_tier);

        if meta.kenki_cost > 0 {
            self.kenki = self.kenki.saturating_sub(meta.kenki_cost);
            kenki_delta = -(meta.kenki_cost as i8);
        }

        let has_meikyo = self.meikyo_stacks > 0;

        match skill {
            SamSkill::Hakaze => {
                self.add_kenki(5);
                kenki_delta = 5;
                self.set_combo(ComboStep::AfterHakaze);
                self.consume_meikyo_if_active();
            }
            SamSkill::Jinpu => {
                combo_hit = self.combo_step == ComboStep::AfterHakaze || has_meikyo;
                if combo_hit {
                    self.add_kenki(5);
                    kenki_delta = 5;
                    self.fugetsu_remaining = BUFF_DURATION_SECS;
                    self.set_combo(ComboStep::AfterJinpu);
                } else {
                    self.clear_combo();
                }
                self.consume_meikyo_if_active();
            }
            SamSkill::Gekko => {
                combo_hit = self.combo_step == ComboStep::AfterJinpu || has_meikyo;
                if combo_hit {
                    self.add_kenki(10);
                    kenki_delta = 10;
                    self.sen.getsu = true;
                    if has_meikyo {
                        self.fugetsu_remaining = BUFF_DURATION_SECS;
                    }
                }
                self.clear_combo();
                self.consume_meikyo_if_active();
            }
            SamSkill::Shifu => {
                combo_hit = self.combo_step == ComboStep::AfterHakaze || has_meikyo;
                if combo_hit {
                    self.add_kenki(5);
                    kenki_delta = 5;
                    self.fuka_remaining = BUFF_DURATION_SECS;
                    self.set_combo(ComboStep::AfterShifu);
                } else {
                    self.clear_combo();
                }
                self.consume_meikyo_if_active();
            }
            SamSkill::Kasha => {
                combo_hit = self.combo_step == ComboStep::AfterShifu || has_meikyo;
                if combo_hit {
                    self.add_kenki(10);
                    kenki_delta = 10;
                    self.sen.ka = true;
                    if has_meikyo {
                        self.fuka_remaining = BUFF_DURATION_SECS;
                    }
                }
                self.clear_combo();
                self.consume_meikyo_if_active();
            }
            SamSkill::Yukikaze => {
                combo_hit = self.combo_step == ComboStep::AfterHakaze || has_meikyo;
                if combo_hit {
                    self.add_kenki(15);
                    kenki_delta = 15;
                    self.sen.setsu = true;
                }
                self.clear_combo();
                self.consume_meikyo_if_active();
            }
            SamSkill::Fuga => {
                self.add_kenki(10);
                kenki_delta = 10;
                self.set_combo(ComboStep::AfterFuga);
                self.consume_meikyo_if_active();
            }
            SamSkill::Mangetsu => {
                combo_hit = self.combo_step == ComboStep::AfterFuga || has_meikyo;
                if combo_hit {
                    self.add_kenki(10);
                    kenki_delta = 10;
                    self.sen.getsu = true;
                    self.fugetsu_remaining = BUFF_DURATION_SECS;
                }
                self.clear_combo();
                self.consume_meikyo_if_active();
            }
            SamSkill::Oka => {
                combo_hit = self.combo_step == ComboStep::AfterFuga || has_meikyo;
                if combo_hit {
                    self.add_kenki(10);
                    kenki_delta = 10;
                    self.sen.ka = true;
                    self.fuka_remaining = BUFF_DURATION_SECS;
                }
                self.clear_combo();
                self.consume_meikyo_if_active();
            }
            SamSkill::Enpi => {
                // Authentic FFXIV 6.08+: Enpi does NOT break active combo or consume Meikyo.
                self.add_kenki(10);
                kenki_delta = 10;
                if self.enhanced_enpi_remaining > 0.0 {
                    enhanced = true;
                    self.enhanced_enpi_remaining = 0.0;
                }
            }
            SamSkill::TsubameGaeshi => {
                if let Some(variant) = self.last_iaijutsu.filter(|v| v.supports_tsubame_ready()) {
                    let is_tendo = self.last_iaijutsu_was_tendo && variant.supports_tendo();
                    effective_action_id = variant.resolved_kaeshi_action_id(is_tendo);
                    effective_name_cn = variant.resolved_kaeshi_name_cn(is_tendo);
                    combo_hit = true;
                    enhanced = is_tendo;
                }
                // Authentic 7.0: consuming `燕回返预备` (does NOT consume `回天`, which applies only to casted Iaijutsu / Ogi).
                self.tsubame_ready_remaining = 0.0;
                self.last_iaijutsu = None;
                self.last_iaijutsu_was_tendo = false;
            }
            SamSkill::OgiNamikiri => {
                // Instant Kaeshi: Namikiri (`25782`) follow-up!
                effective_action_id = 25782;
                effective_name_cn = "回返斩浪";
                combo_hit = true;
                self.kaeshi_namikiri_remaining = 0.0;
            }
            SamSkill::HissatsuKaiten => {
                self.kaiten_remaining = KAITEN_DURATION_SECS;
            }
            SamSkill::Zanshin => {
                self.zanshin_ready_remaining = 0.0;
                combo_hit = true;
            }
            SamSkill::HissatsuYaten => {
                self.enhanced_enpi_remaining = ENHANCED_ENPI_DURATION_SECS;
            }
            SamSkill::HissatsuShinten
            | SamSkill::HissatsuKyuten
            | SamSkill::HissatsuGyoten
            | SamSkill::HissatsuGuren
            | SamSkill::HissatsuSenei
            | SamSkill::SecondWind
            | SamSkill::Feint
            | SamSkill::LegSweep => {}
            SamSkill::Bloodbath => {
                self.bloodbath_remaining = BLOODBATH_DURATION_SECS;
            }
            SamSkill::TrueNorth => {
                self.true_north_remaining = TRUE_NORTH_DURATION_SECS;
            }
            SamSkill::ArmsLength => {
                self.arms_length_remaining = ARMS_LENGTH_DURATION_SECS;
            }
            SamSkill::Shoha => {
                self.meditation = 0;
            }
            SamSkill::MeikyoShisui => {
                self.meikyo_stacks = 3;
                self.meikyo_remaining = MEIKYO_DURATION_SECS;
                if self.caps.enable_tendo {
                    self.tendo_remaining = TENDO_DURATION_SECS;
                }
            }
            SamSkill::Ikishoten => {
                let before = self.kenki;
                self.add_kenki(50);
                kenki_delta = (self.kenki - before) as i8;
                if self.caps.enable_ogi_namikiri {
                    self.ogi_ready_remaining = OGI_READY_DURATION_SECS;
                }
                if self.caps.enable_zanshin {
                    self.zanshin_ready_remaining = ZANSHIN_READY_DURATION_SECS;
                }
            }
            SamSkill::ThirdEye => {
                self.third_eye_remaining = THIRD_EYE_DURATION_SECS;
                self.third_eye_procced_remaining = 0.0;
            }
            SamSkill::Iaijutsu | SamSkill::LimitBreak => unreachable!(),
        }

        CastOutcome::Executed(ExecutedSkill {
            skill,
            effective_action_id,
            effective_name_cn,
            combo_hit,
            enhanced,
            kenki_delta,
            kaiten_buffed: false,
            consumed_lb_tier: None,
        })
    }

    fn set_combo(&mut self, step: ComboStep) {
        self.combo_step = step;
        self.combo_remaining = COMBO_TIMEOUT_SECS;
    }

    fn clear_combo(&mut self) {
        self.combo_step = ComboStep::None;
        self.combo_remaining = 0.0;
    }

    fn consume_meikyo_if_active(&mut self) {
        if self.meikyo_stacks > 0 {
            self.meikyo_stacks -= 1;
            if self.meikyo_stacks == 0 {
                self.meikyo_remaining = 0.0;
            }
        }
    }

    /// Backwards-compatible `tick` wrapper (`lb_tier = 0`).
    pub fn tick(&mut self, dt: f32, is_moving: bool, is_rolling: bool) -> TickEvents {
        self.tick_with_lb(dt, is_moving, is_rolling, 0)
    }

    /// Advance all timers, cooldowns, cast bar, interrupt checks, HoT ticks, and pre-input queue.
    pub fn tick_with_lb(
        &mut self,
        dt: f32,
        interrupt_cast: bool,
        is_rolling: bool,
        lb_tier: u8,
    ) -> TickEvents {
        let dt = if dt.is_finite() && dt > 0.0 { dt } else { 0.0 };
        let mut events = TickEvents::default();

        // 1. Timers & buffs
        self.gcd_remaining = (self.gcd_remaining - dt).max(0.0);
        self.ogcd_lock_remaining = (self.ogcd_lock_remaining - dt).max(0.0);
        self.fugetsu_remaining = (self.fugetsu_remaining - dt).max(0.0);
        self.fuka_remaining = (self.fuka_remaining - dt).max(0.0);
        self.enhanced_enpi_remaining = (self.enhanced_enpi_remaining - dt).max(0.0);
        self.third_eye_remaining = (self.third_eye_remaining - dt).max(0.0);
        self.third_eye_procced_remaining = (self.third_eye_procced_remaining - dt).max(0.0);
        self.higanbana_dot_remaining = (self.higanbana_dot_remaining - dt).max(0.0);
        self.kaiten_remaining = (self.kaiten_remaining - dt).max(0.0);
        self.tsubame_ready_remaining = (self.tsubame_ready_remaining - dt).max(0.0);
        if self.tsubame_ready_remaining <= 0.0 {
            self.last_iaijutsu = None;
            self.last_iaijutsu_was_tendo = false;
        }
        self.ogi_ready_remaining = (self.ogi_ready_remaining - dt).max(0.0);
        self.kaeshi_namikiri_remaining = (self.kaeshi_namikiri_remaining - dt).max(0.0);
        self.zanshin_ready_remaining = (self.zanshin_ready_remaining - dt).max(0.0);
        self.tendo_remaining = (self.tendo_remaining - dt).max(0.0);
        self.bloodbath_remaining = (self.bloodbath_remaining - dt).max(0.0);
        self.true_north_remaining = (self.true_north_remaining - dt).max(0.0);
        self.arms_length_remaining = (self.arms_length_remaining - dt).max(0.0);
        self.interrupt_flash_remaining = (self.interrupt_flash_remaining - dt).max(0.0);
        if self.interrupt_flash_remaining <= 0.0 {
            self.last_interrupt_kind = None;
        }

        // `通天眼` 9s HoT ticks every 3.0s (3 total ticks).
        if self.tengentsu_hot_remaining > 0.0 && dt > 0.0 {
            let eff_dt = dt.min(self.tengentsu_hot_remaining);
            self.tengentsu_hot_remaining = (self.tengentsu_hot_remaining - eff_dt).max(0.0);
            self.tengentsu_hot_tick_accum += eff_dt;
            while self.tengentsu_hot_tick_accum + 1e-4 >= TENGENTSU_HOT_TICK_SECS {
                self.tengentsu_hot_tick_accum =
                    (self.tengentsu_hot_tick_accum - TENGENTSU_HOT_TICK_SECS).max(0.0);
                events.tengentsu_hot_ticks = events.tengentsu_hot_ticks.saturating_add(1);
            }
            if self.tengentsu_hot_remaining <= 0.0 {
                self.tengentsu_hot_tick_accum = 0.0;
            }
        }

        if self.meikyo_stacks > 0 {
            self.meikyo_remaining = (self.meikyo_remaining - dt).max(0.0);
            if self.meikyo_remaining <= 0.0 {
                self.meikyo_stacks = 0;
            }
        }

        if self.combo_step != ComboStep::None {
            self.combo_remaining = (self.combo_remaining - dt).max(0.0);
            if self.combo_remaining <= 0.0 {
                self.combo_step = ComboStep::None;
            }
        }

        for cd in &mut self.cooldowns {
            cd.tick(dt);
        }

        // 2. Active cast progress & interruption
        if let Some(mut active) = self.cast {
            if interrupt_cast || is_rolling {
                // Interrupt immediately: preserve Sen, Kaiten, OgiReady, Tendo, AND Limit Break gauge!
                self.cast = None;
                self.gcd_remaining = 0.0;
                self.interrupt_flash_remaining = 1.2;
                self.last_interrupt_kind = Some(active.kind);
                events.cast_interrupted = Some(active.kind);
            } else {
                active.elapsed += dt;
                if active.elapsed >= active.duration {
                    self.cast = None;
                    self.ogcd_lock_remaining = OGCD_LOCK_SECS;
                    match active.kind {
                        ActiveCastKind::Iaijutsu { variant, is_tendo } => {
                            let kaiten_buffed = self.kaiten_remaining > 0.0;
                            if kaiten_buffed {
                                self.kaiten_remaining = 0.0;
                            }
                            self.sen.clear();
                            if is_tendo {
                                self.tendo_remaining = 0.0;
                            }
                            self.meditation = (self.meditation + 1).min(MEDITATION_MAX);
                            if variant.supports_tsubame_ready() && self.caps.enable_tsubame {
                                // Authentic 7.0 (`Action[7487/7488/36965/36966]`): grants 30s `燕回返预备`!
                                // `彼岸花 (7489)` neither grants nor clears an existing `燕回返预备`!
                                self.tsubame_ready_remaining = TSUBAME_READY_DURATION_SECS;
                                self.last_iaijutsu = Some(variant);
                                self.last_iaijutsu_was_tendo = is_tendo;
                            } else if variant == IaijutsuVariant::Higanbana {
                                self.higanbana_dot_remaining = HIGANBANA_DOT_SECS;
                            }
                            events.completed_cast = Some(ExecutedSkill {
                                skill: SamSkill::Iaijutsu,
                                effective_action_id: active.kind.action_id(),
                                effective_name_cn: active.kind.name_cn(),
                                combo_hit: true,
                                enhanced: is_tendo,
                                kenki_delta: 0,
                                kaiten_buffed,
                                consumed_lb_tier: None,
                            });
                        }
                        ActiveCastKind::OgiNamikiri => {
                            let kaiten_buffed = self.kaiten_remaining > 0.0;
                            if kaiten_buffed {
                                self.kaiten_remaining = 0.0;
                            }
                            self.ogi_ready_remaining = 0.0;
                            self.kaeshi_namikiri_remaining = KAESHI_NAMIKIRI_DURATION_SECS;
                            self.meditation = (self.meditation + 1).min(MEDITATION_MAX);
                            events.completed_cast = Some(ExecutedSkill {
                                skill: SamSkill::OgiNamikiri,
                                effective_action_id: 25781,
                                effective_name_cn: "奥义斩浪",
                                combo_hit: true,
                                enhanced: false,
                                kenki_delta: 0,
                                kaiten_buffed,
                                consumed_lb_tier: None,
                            });
                        }
                        ActiveCastKind::LimitBreak {
                            tier,
                            action_id,
                            name_cn,
                        } => {
                            events.completed_cast = Some(ExecutedSkill {
                                skill: SamSkill::LimitBreak,
                                effective_action_id: action_id,
                                effective_name_cn: name_cn,
                                combo_hit: true,
                                enhanced: tier >= 3,
                                kenki_delta: 0,
                                kaiten_buffed: false,
                                consumed_lb_tier: Some(tier),
                            });
                        }
                    }
                } else {
                    self.cast = Some(active);
                }
            }
        }

        // 3. Pre-input action queue drain
        if let Some(mut q) = self.queued {
            q.ttl -= dt;
            if q.ttl <= 0.0 {
                self.queued = None;
            } else if self.check_resource_requirements(q.skill, lb_tier).is_ok()
                && self.time_until_ready(q.skill) <= 1e-5
            {
                self.queued = None;
                match self.execute_now(q.skill, lb_tier) {
                    CastOutcome::Executed(exec) => events.dequeued_execution = Some(exec),
                    CastOutcome::CastStarted(start) => events.dequeued_cast_start = Some(start),
                    _ => {}
                }
            } else {
                self.queued = Some(q);
            }
        }

        events
    }

    fn is_combo_highlighted(&self, skill: SamSkill) -> bool {
        if self.meikyo_stacks > 0 {
            return matches!(
                skill,
                SamSkill::Gekko
                    | SamSkill::Kasha
                    | SamSkill::Yukikaze
                    | SamSkill::Mangetsu
                    | SamSkill::Oka
            );
        }
        match self.combo_step {
            ComboStep::AfterHakaze => {
                matches!(skill, SamSkill::Jinpu | SamSkill::Shifu | SamSkill::Yukikaze)
            }
            ComboStep::AfterJinpu => skill == SamSkill::Gekko,
            ComboStep::AfterShifu => skill == SamSkill::Kasha,
            ComboStep::AfterFuga => matches!(skill, SamSkill::Mangetsu | SamSkill::Oka),
            ComboStep::None => false,
        }
    }

    fn is_proc_highlighted(&self, skill: SamSkill, lb_tier: u8) -> bool {
        match skill {
            SamSkill::Enpi => self.enhanced_enpi_remaining > 0.0,
            SamSkill::Iaijutsu => self.sen.count() > 0,
            SamSkill::TsubameGaeshi => {
                self.tsubame_ready_remaining > 0.0
                    && self
                        .last_iaijutsu
                        .map_or(false, IaijutsuVariant::supports_tsubame_ready)
            }
            SamSkill::Shoha => {
                self.meditation >= MEDITATION_MAX
                    && self.cooldowns[SamSkill::Shoha.index()].has_charge()
            }
            SamSkill::HissatsuKaiten => {
                self.caps.enable_kaiten
                    && self.kaiten_remaining <= 0.0
                    && self.kenki >= SamSkill::HissatsuKaiten.meta().kenki_cost
                    && (self.sen.count() >= 2 || self.ogi_ready_remaining > 0.0)
            }
            SamSkill::OgiNamikiri => {
                self.caps.enable_ogi_namikiri
                    && (self.ogi_ready_remaining > 0.0 || self.kaeshi_namikiri_remaining > 0.0)
            }
            SamSkill::Zanshin => {
                self.caps.enable_zanshin
                    && self.zanshin_ready_remaining > 0.0
                    && self.kenki >= SamSkill::Zanshin.meta().kenki_cost
            }
            SamSkill::LimitBreak => self.effective_lb_tier(lb_tier) > 0,
            _ => false,
        }
    }

    /// Backwards-compatible `snapshot` wrapper (`lb_tier = 0`).
    pub fn snapshot(&self, quick_items: QuickBarSnapshot) -> SamuraiHudSnapshot {
        self.snapshot_with_lb(quick_items, 0)
    }

    /// Build a complete read-only `SamuraiHudSnapshot` for debug UI & authentic FFXIV `.tex` HUD.
    pub fn snapshot_with_lb(
        &self,
        quick_items: QuickBarSnapshot,
        lb_tier: u8,
    ) -> SamuraiHudSnapshot {
        let sen_count = self.sen.count();
        let iaijutsu_variant = IaijutsuVariant::from_sen_count(sen_count);
        let (iaijutsu_action_id, iaijutsu_name_cn) =
            self.resolve_skill_identity(SamSkill::Iaijutsu, lb_tier);
        let (tsubame_action_id, tsubame_name_cn) =
            self.resolve_skill_identity(SamSkill::TsubameGaeshi, lb_tier);

        let mut combo_highlighted = Vec::new();
        let mut skills = Vec::with_capacity(SamSkill::ALL.len());

        for skill in SamSkill::ALL {
            let meta = skill.meta();
            let cd = &self.cooldowns[skill.index()];
            let (effective_action_id, effective_name_cn) =
                self.resolve_skill_identity(skill, lb_tier);

            let (cooldown_remaining, cooldown_total) = if meta.cooldown_secs > 0.0 {
                let rem = if meta.is_gcd && cd.has_charge() {
                    self.gcd_remaining
                } else {
                    cd.recharge_remaining
                };
                let tot = if meta.is_gcd && cd.has_charge() {
                    self.gcd_total
                } else {
                    cd.recharge_secs
                };
                (rem, tot)
            } else if meta.is_gcd {
                (self.gcd_remaining, self.gcd_total)
            } else {
                (0.0, 0.0)
            };

            let locked = !self.is_skill_unlocked(skill);
            let required_rl = SamuraiUnlockCaps::required_rune_level(skill);
            let usable = !locked
                && self.check_resource_requirements(skill, lb_tier).is_ok()
                && cd.has_charge()
                && (!meta.is_gcd || self.gcd_remaining <= 1e-5)
                && self.cast.is_none();

            let combo_hl = !locked && self.is_combo_highlighted(skill);
            if combo_hl {
                combo_highlighted.push(skill);
            }
            let proc_hl = !locked && self.is_proc_highlighted(skill, lb_tier);

            skills.push(SkillSlotSnapshot {
                skill,
                effective_action_id,
                effective_name_cn,
                is_gcd: meta.is_gcd,
                kenki_cost: meta.kenki_cost,
                cooldown_remaining,
                cooldown_total,
                charges: cd.charges,
                max_charges: cd.max_charges,
                usable,
                combo_highlighted: combo_hl,
                proc_highlighted: proc_hl,
                locked,
                required_rl,
            });
        }

        let cast = self.cast.map(|c| CastBarSnapshot {
            kind: c.kind,
            variant: c.kind.iaijutsu_variant(),
            action_id: c.kind.action_id(),
            name_cn: c.kind.name_cn(),
            elapsed: c.elapsed,
            duration: c.duration,
            progress: (c.elapsed / c.duration).clamp(0.0, 1.0),
        });

        SamuraiHudSnapshot {
            sen_setsu: self.sen.setsu,
            sen_getsu: self.sen.getsu,
            sen_ka: self.sen.ka,
            sen_count,
            kenki: self.kenki,
            kenki_max: KENKI_MAX,
            meditation: self.meditation,
            meditation_max: MEDITATION_MAX,
            fugetsu_remaining: self.fugetsu_remaining,
            fuka_remaining: self.fuka_remaining,
            meikyo_stacks: self.meikyo_stacks,
            meikyo_remaining: self.meikyo_remaining,
            enhanced_enpi_remaining: self.enhanced_enpi_remaining,
            third_eye_remaining: self.third_eye_remaining,
            third_eye_procced: self.third_eye_procced_remaining > 0.0,
            higanbana_dot_remaining: self.higanbana_dot_remaining,
            kaiten_remaining: self.kaiten_remaining,
            tsubame_ready_remaining: self.tsubame_ready_remaining,
            ogi_ready_remaining: self.ogi_ready_remaining,
            kaeshi_namikiri_remaining: self.kaeshi_namikiri_remaining,
            zanshin_ready_remaining: self.zanshin_ready_remaining,
            tendo_remaining: self.tendo_remaining,
            tengentsu_upgraded: self.caps.upgrade_third_eye_to_tengentsu,
            tengentsu_hot_remaining: self.tengentsu_hot_remaining,
            bloodbath_remaining: self.bloodbath_remaining,
            true_north_remaining: self.true_north_remaining,
            arms_length_remaining: self.arms_length_remaining,
            combo_remaining: self.combo_remaining,
            gcd_remaining: self.gcd_remaining,
            gcd_total: self.gcd_total,
            iaijutsu_variant,
            iaijutsu_action_id,
            iaijutsu_name_cn,
            tsubame_variant: self.last_iaijutsu,
            tsubame_action_id,
            tsubame_name_cn,
            lb_tier,
            cast,
            interrupt_flash_remaining: self.interrupt_flash_remaining,
            last_interrupt_kind: self.last_interrupt_kind,
            queued_skill: self.queued.map(|q| q.skill),
            combo_highlighted,
            skills,
            quick_items,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_gcd(sm: &mut SamuraiStateMachine) {
        sm.tick(3.0, false, false);
    }

    #[test]
    fn single_target_three_sen_combos_buffs_and_kenki() {
        let mut sm = SamuraiStateMachine::new();

        // 1. Hakaze (upgraded to Gyofu 36963 in default 7.0 caps) -> Jinpu (Fugetsu) -> Gekko (Getsu)
        assert!(matches!(
            sm.try_cast(SamSkill::Hakaze),
            CastOutcome::Executed(e) if e.kenki_delta == 5 && e.effective_action_id == 36963
        ));
        assert_eq!(sm.combo_step(), ComboStep::AfterHakaze);
        wait_gcd(&mut sm);

        assert!(matches!(sm.try_cast(SamSkill::Jinpu), CastOutcome::Executed(e) if e.combo_hit && e.kenki_delta == 5));
        assert!(sm.fugetsu_remaining() > 35.0);
        wait_gcd(&mut sm);

        assert!(matches!(sm.try_cast(SamSkill::Gekko), CastOutcome::Executed(e) if e.combo_hit && e.kenki_delta == 10));
        assert!(sm.sen().getsu);
        assert_eq!(sm.kenki(), 20);
        assert_eq!(sm.combo_step(), ComboStep::None);
        wait_gcd(&mut sm);

        // 2. Gyofu -> Shifu (Fuka haste) -> Kasha (Ka)
        assert!(matches!(sm.try_cast(SamSkill::Hakaze), CastOutcome::Executed(_)));
        wait_gcd(&mut sm);
        assert!(matches!(sm.try_cast(SamSkill::Shifu), CastOutcome::Executed(e) if e.combo_hit));
        assert!(sm.fuka_remaining() > 35.0);
        assert!((sm.current_gcd_duration() - FUKA_GCD_SECS).abs() < 1e-4);
        wait_gcd(&mut sm);
        assert!(matches!(sm.try_cast(SamSkill::Kasha), CastOutcome::Executed(e) if e.combo_hit));
        assert!(sm.sen().ka);
        assert_eq!(sm.kenki(), 40);
        wait_gcd(&mut sm);

        // 3. Gyofu -> Yukikaze (Setsu, +15 kenki)
        assert!(matches!(sm.try_cast(SamSkill::Hakaze), CastOutcome::Executed(_)));
        wait_gcd(&mut sm);
        assert!(matches!(sm.try_cast(SamSkill::Yukikaze), CastOutcome::Executed(e) if e.combo_hit && e.kenki_delta == 15));
        assert!(sm.sen().setsu);
        assert_eq!(sm.sen().count(), 3);
        assert_eq!(sm.kenki(), 60);
    }

    #[test]
    fn aoe_combo_and_combo_timeout_and_broken_combo() {
        let mut sm = SamuraiStateMachine::new();

        // Fuga (upgraded to Fuko 25780 in default 7.0 caps) -> Mangetsu (Getsu + Fugetsu)
        assert!(matches!(
            sm.try_cast(SamSkill::Fuga),
            CastOutcome::Executed(e) if e.effective_action_id == 25780
        ));
        assert_eq!(sm.combo_step(), ComboStep::AfterFuga);
        wait_gcd(&mut sm);
        assert!(matches!(sm.try_cast(SamSkill::Mangetsu), CastOutcome::Executed(e) if e.combo_hit));
        assert!(sm.sen().getsu);
        assert!(sm.fugetsu_remaining() > 35.0);
        wait_gcd(&mut sm);

        // Fuko -> Oka (Ka + Fuka)
        assert!(matches!(sm.try_cast(SamSkill::Fuga), CastOutcome::Executed(_)));
        wait_gcd(&mut sm);
        assert!(matches!(sm.try_cast(SamSkill::Oka), CastOutcome::Executed(e) if e.combo_hit));
        assert!(sm.sen().ka);
        assert!(sm.fuka_remaining() > 35.0);
        wait_gcd(&mut sm);

        // Combo 30s timeout breaks Hakaze -> Yukikaze
        assert!(matches!(sm.try_cast(SamSkill::Hakaze), CastOutcome::Executed(_)));
        sm.tick(30.1, false, false);
        assert_eq!(sm.combo_step(), ComboStep::None);
        assert!(matches!(sm.try_cast(SamSkill::Yukikaze), CastOutcome::Executed(e) if !e.combo_hit));
        assert!(!sm.sen().setsu);
    }

    #[test]
    fn iaijutsu_three_tiers_cast_interrupt_preserves_sen_and_tsubame_charges() {
        let mut sm = SamuraiStateMachine::new();

        assert_eq!(sm.try_cast(SamSkill::Iaijutsu), CastOutcome::Rejected(RejectReason::NoSen));
        assert_eq!(sm.try_cast(SamSkill::TsubameGaeshi), CastOutcome::Rejected(RejectReason::NoTsubameTarget));

        // Light 1 Sen (Setsu) -> Higanbana
        sm.try_cast(SamSkill::Hakaze);
        wait_gcd(&mut sm);
        sm.try_cast(SamSkill::Yukikaze);
        wait_gcd(&mut sm);
        assert_eq!(sm.sen().count(), 1);

        // Start 1.3s cast -> interrupt by movement -> Sen preserved, GCD cleared!
        assert!(matches!(
            sm.try_cast(SamSkill::Iaijutsu),
            CastOutcome::CastStarted(s) if s.variant == Some(IaijutsuVariant::Higanbana) && s.action_id == 7489
        ));
        let ev1 = sm.tick(0.6, false, false);
        assert!(ev1.cast_interrupted.is_none());
        assert!(sm.is_casting());

        let ev_move = sm.tick(0.05, true, false);
        assert_eq!(
            ev_move.cast_interrupted,
            Some(ActiveCastKind::Iaijutsu {
                variant: IaijutsuVariant::Higanbana,
                is_tendo: false
            })
        );
        assert!(!sm.is_casting());
        assert_eq!(sm.sen().count(), 1, "moving interrupt must NOT consume Sen");

        // Recast immediately (GCD refunded on interrupt) and interrupt via roll
        assert!(matches!(sm.try_cast(SamSkill::Iaijutsu), CastOutcome::CastStarted(_)));
        let ev_roll = sm.tick(0.2, false, true);
        assert!(ev_roll.cast_interrupted.is_some());
        assert_eq!(sm.sen().count(), 1, "roll interrupt must NOT consume Sen");

        // Stand still for 1.3s -> completes Higanbana, clears Sen, +1 Meditation.
        // Authentic 7.0: Higanbana (7489) does NOT grant `燕回返预备`!
        assert!(matches!(sm.try_cast(SamSkill::Iaijutsu), CastOutcome::CastStarted(_)));
        let ev_done = sm.tick(1.35, false, false);
        assert!(matches!(ev_done.completed_cast, Some(e) if e.effective_action_id == 7489));
        assert_eq!(sm.sen().count(), 0);
        assert_eq!(sm.meditation(), 1);
        assert_eq!(sm.tsubame_ready_remaining(), 0.0);
        assert_eq!(sm.last_iaijutsu(), None);
        assert!(sm.higanbana_dot_remaining() > 55.0);
        wait_gcd(&mut sm);
        assert_eq!(
            sm.try_cast(SamSkill::TsubameGaeshi),
            CastOutcome::Rejected(RejectReason::NoTsubameTarget),
            "Higanbana must NOT enable Tsubame-gaeshi in 7.0"
        );

        // Build 3 Sen (via debug helper) -> cast Midare Setsugekka (7487) -> grants 30s `燕回返预备`!
        sm.debug_fill_resources();
        assert!(matches!(
            sm.try_cast(SamSkill::Iaijutsu),
            CastOutcome::CastStarted(s) if s.action_id == 7487
        ));
        let ev_mid = sm.tick(1.35, false, false);
        assert!(matches!(ev_mid.completed_cast, Some(e) if e.effective_action_id == 7487));
        assert!((sm.tsubame_ready_remaining() - TSUBAME_READY_DURATION_SECS).abs() < 0.01);
        assert_eq!(sm.last_iaijutsu(), Some(IaijutsuVariant::MidareSetsugekka));

        // Intermediate GCDs, oGCDs, movement, AND even casting 1-Sen Higanbana must NOT clear `燕回返预备`!
        wait_gcd(&mut sm);
        assert!(matches!(sm.try_cast(SamSkill::Hakaze), CastOutcome::Executed(_)));
        sm.tick(0.5, true, false); // moving + weaving oGCD
        assert!(matches!(sm.try_cast(SamSkill::HissatsuShinten), CastOutcome::Executed(_)));
        wait_gcd(&mut sm);
        assert!(matches!(sm.try_cast(SamSkill::Yukikaze), CastOutcome::Executed(_)));
        wait_gcd(&mut sm);
        assert!(matches!(sm.try_cast(SamSkill::Iaijutsu), CastOutcome::CastStarted(s) if s.action_id == 7489));
        let ev_hig2 = sm.tick(1.35, false, false);
        assert!(matches!(ev_hig2.completed_cast, Some(e) if e.effective_action_id == 7489));
        assert!(
            sm.tsubame_ready_remaining() > 15.0,
            "intermediate GCDs/oGCDs/movement/Higanbana must preserve 燕回返预备"
        );
        assert_eq!(sm.last_iaijutsu(), Some(IaijutsuVariant::MidareSetsugekka));

        // Pre-pop Kaiten (7494) before Tsubame-gaeshi: Tsubame-gaeshi must NOT consume Kaiten!
        sm.tick(0.4, false, false);
        assert!(matches!(sm.try_cast(SamSkill::HissatsuKaiten), CastOutcome::Executed(_)));
        assert!(sm.kaiten_remaining() > 9.0);
        wait_gcd(&mut sm);

        // Execute Tsubame-gaeshi -> instant Kaeshi: Setsugekka (16486), 0 independent CD, consumes 燕回返预备, keeps Kaiten!
        let snap_before = sm.snapshot(QuickBarSnapshot::default());
        let ts_slot = snap_before.skill_slot(SamSkill::TsubameGaeshi).unwrap();
        assert_eq!(ts_slot.effective_action_id, 16486);
        assert!(ts_slot.proc_highlighted);
        assert_eq!(ts_slot.max_charges, 1);

        assert!(matches!(
            sm.try_cast(SamSkill::TsubameGaeshi),
            CastOutcome::Executed(e) if e.effective_action_id == 16486 && !e.kaiten_buffed
        ));
        assert_eq!(sm.tsubame_ready_remaining(), 0.0, "casting Tsubame consumes 燕回返预备");
        assert!(sm.kaiten_remaining() > 6.0, "Tsubame must NOT consume Kaiten");
        wait_gcd(&mut sm);
        assert_eq!(
            sm.try_cast(SamSkill::TsubameGaeshi),
            CastOutcome::Rejected(RejectReason::NoTsubameTarget),
            "Tsubame is greyed out with 0 independent CD once 燕回返预备 is consumed"
        );

        // Immediately cast another 2-Sen Tenka Goken (7488) -> grants fresh 30s 燕回返预备 with ZERO 60s CD!
        // And verify 30s expiry cleanly greys it out again.
        sm.try_cast(SamSkill::MeikyoShisui);
        sm.set_caps(SamuraiUnlockCaps::classic_v1()); // disable Tendo to test standard 7488 -> 16485
        sm.tick(0.4, false, false);
        sm.try_cast(SamSkill::Gekko);
        wait_gcd(&mut sm);
        sm.try_cast(SamSkill::Kasha);
        wait_gcd(&mut sm);
        assert!(matches!(sm.try_cast(SamSkill::Iaijutsu), CastOutcome::CastStarted(s) if s.action_id == 7488));
        sm.tick(1.35, false, false);
        assert!((sm.tsubame_ready_remaining() - TSUBAME_READY_DURATION_SECS).abs() < 0.01);
        assert_eq!(
            sm.snapshot(QuickBarSnapshot::default()).tsubame_action_id,
            16485
        );
        // Expire after 30.1s -> resets cleanly back to 16483 & NoTsubameTarget
        sm.tick(30.1, false, false);
        assert_eq!(sm.tsubame_ready_remaining(), 0.0);
        assert_eq!(
            sm.snapshot(QuickBarSnapshot::default()).tsubame_action_id,
            16483
        );
        assert_eq!(
            sm.try_cast(SamSkill::TsubameGaeshi),
            CastOutcome::Rejected(RejectReason::NoTsubameTarget)
        );
    }

    #[test]
    fn meikyo_shisui_unlocks_tendo_iaijutsu_in_70_and_classic_iaijutsu_in_classic_caps() {
        // 1. Default 7.0 caps: Meikyo -> Tendo (30s) -> 2-Sen Tendo Goken (36965) & 3-Sen Tendo Setsugekka (36966)
        let mut sm = SamuraiStateMachine::new();
        assert!(matches!(sm.try_cast(SamSkill::MeikyoShisui), CastOutcome::Executed(_)));
        assert_eq!(sm.meikyo_stacks(), 3);
        assert!(sm.tendo_remaining() > 25.0);
        sm.tick(0.4, false, false);

        assert!(matches!(sm.try_cast(SamSkill::Gekko), CastOutcome::Executed(e) if e.combo_hit));
        assert!(sm.sen().getsu && sm.fugetsu_remaining() > 35.0);
        wait_gcd(&mut sm);

        assert!(matches!(sm.try_cast(SamSkill::Kasha), CastOutcome::Executed(e) if e.combo_hit));
        assert!(sm.sen().ka && sm.fuka_remaining() > 35.0);
        wait_gcd(&mut sm);

        // 2 Sen + Tendo -> Tendo Goken (36965) -> Tsubame morphs to Tendo Kaeshi Goken (36967)!
        assert!(matches!(
            sm.try_cast(SamSkill::Iaijutsu),
            CastOutcome::CastStarted(s) if s.variant == Some(IaijutsuVariant::TenkaGoken) && s.action_id == 36965
        ));
        let done_goken = sm.tick(1.35, false, false);
        assert!(matches!(done_goken.completed_cast, Some(e) if e.effective_action_id == 36965));
        assert_eq!(sm.tendo_remaining(), 0.0, "completing Tendo Goken consumes Tendo");
        assert_eq!(sm.meditation(), 1);
        assert_eq!(sm.meikyo_stacks(), 1, "Iaijutsu must not consume Meikyo stack");
        wait_gcd(&mut sm);
        assert!(matches!(
            sm.try_cast(SamSkill::TsubameGaeshi),
            CastOutcome::Executed(e) if e.effective_action_id == 36967
        ));
        wait_gcd(&mut sm);

        // Consume last stack on Yukikaze (1 Sen), then Meikyo #2 -> Gekko + Kasha -> 3 Sen + Tendo!
        sm.try_cast(SamSkill::Yukikaze);
        assert_eq!(sm.meikyo_stacks(), 0);
        sm.tick(0.4, false, false);
        assert!(matches!(sm.try_cast(SamSkill::MeikyoShisui), CastOutcome::Executed(_)));
        assert!(sm.tendo_remaining() > 25.0);
        wait_gcd(&mut sm);
        sm.try_cast(SamSkill::Gekko);
        wait_gcd(&mut sm);
        sm.try_cast(SamSkill::Kasha);
        wait_gcd(&mut sm);
        assert_eq!(sm.sen().count(), 3);

        // 3 Sen + Tendo -> Tendo Setsugekka (36966) -> Tsubame morphs to Tendo Kaeshi Setsugekka (36968)!
        assert!(matches!(
            sm.try_cast(SamSkill::Iaijutsu),
            CastOutcome::CastStarted(s) if s.variant == Some(IaijutsuVariant::MidareSetsugekka) && s.action_id == 36966
        ));
        let done_midare = sm.tick(1.35, false, false);
        assert!(matches!(done_midare.completed_cast, Some(e) if e.effective_action_id == 36966));
        assert_eq!(sm.meditation(), 2);
        wait_gcd(&mut sm);
        assert!(matches!(
            sm.try_cast(SamSkill::TsubameGaeshi),
            CastOutcome::Executed(e) if e.effective_action_id == 36968
        ));
        wait_gcd(&mut sm);

        // 3rd Iaijutsu (1 Sen via Hakaze -> Yukikaze) -> Meditation 3 -> Shoha!
        sm.try_cast(SamSkill::Hakaze);
        wait_gcd(&mut sm);
        sm.try_cast(SamSkill::Yukikaze);
        wait_gcd(&mut sm);
        sm.try_cast(SamSkill::Iaijutsu);
        sm.tick(1.35, false, false);
        assert_eq!(sm.meditation(), 3);
        sm.tick(0.4, false, false);
        assert!(matches!(sm.try_cast(SamSkill::Shoha), CastOutcome::Executed(e) if e.effective_action_id == 16487));
        assert_eq!(sm.meditation(), 0);

        // 2. Classic v1 caps: Meikyo does NOT grant Tendo -> 2-Sen stays Tenka Goken (7488), Hakaze stays 7477
        let mut classic = SamuraiStateMachine::with_caps(SamuraiUnlockCaps::classic_v1());
        assert!(matches!(
            classic.try_cast(SamSkill::Hakaze),
            CastOutcome::Executed(e) if e.effective_action_id == 7477
        ));
        wait_gcd(&mut classic);
        classic.try_cast(SamSkill::MeikyoShisui);
        assert_eq!(classic.tendo_remaining(), 0.0);
        classic.tick(0.4, false, false);
        classic.try_cast(SamSkill::Gekko);
        wait_gcd(&mut classic);
        classic.try_cast(SamSkill::Kasha);
        wait_gcd(&mut classic);
        assert!(matches!(
            classic.try_cast(SamSkill::Iaijutsu),
            CastOutcome::CastStarted(s) if s.action_id == 7488
        ));
        assert_eq!(
            classic.try_cast(SamSkill::HissatsuKaiten),
            CastOutcome::Rejected(RejectReason::LockedByUnlockCap)
        );
    }

    #[test]
    fn kaiten_ogi_namikiri_zanshin_and_tengentsu_hot_full_70_burst_loop() {
        let mut sm = SamuraiStateMachine::new();

        // Ikishoten (+50 Kenki + Ogi Ready 30s + Zanshin Ready 30s)
        assert!(matches!(
            sm.try_cast(SamSkill::Ikishoten),
            CastOutcome::Executed(e) if e.kenki_delta == 50
        ));
        assert_eq!(sm.kenki(), 50);
        assert!(sm.ogi_ready_remaining() > 25.0);
        assert!(sm.zanshin_ready_remaining() > 25.0);
        sm.tick(0.4, false, false);

        // Kaiten (20 Kenki -> 30 left) + Ogi Namikiri (1.3s cast)
        assert!(matches!(
            sm.try_cast(SamSkill::HissatsuKaiten),
            CastOutcome::Executed(e) if e.effective_action_id == 7494 && e.kenki_delta == -20
        ));
        assert!(sm.kaiten_remaining() > 9.0);
        assert_eq!(sm.kenki(), 30);
        sm.tick(0.4, false, false);

        // Moving mid-cast interrupts Ogi Namikiri WITHOUT consuming Ogi Ready OR Kaiten!
        assert!(matches!(
            sm.try_cast(SamSkill::OgiNamikiri),
            CastOutcome::CastStarted(s) if s.action_id == 25781 && s.kind == ActiveCastKind::OgiNamikiri
        ));
        let intr = sm.tick(0.5, true, false);
        assert_eq!(intr.cast_interrupted, Some(ActiveCastKind::OgiNamikiri));
        assert!(sm.ogi_ready_remaining() > 20.0);
        assert!(sm.kaiten_remaining() > 5.0, "interrupted cast must preserve Kaiten");

        // Recast & complete Ogi Namikiri -> consumes Kaiten (kaiten_buffed=true!), +1 Meditation, morphs to Kaeshi: Namikiri!
        assert!(matches!(sm.try_cast(SamSkill::OgiNamikiri), CastOutcome::CastStarted(_)));
        let done_ogi = sm.tick(1.35, false, false);
        assert!(matches!(
            done_ogi.completed_cast,
            Some(e) if e.effective_action_id == 25781 && e.kaiten_buffed
        ));
        assert_eq!(sm.kaiten_remaining(), 0.0);
        assert_eq!(sm.ogi_ready_remaining(), 0.0);
        assert!(sm.kaeshi_namikiri_remaining() > 25.0);
        assert_eq!(sm.meditation(), 1);

        // Weave Zanshin (30 Kenki -> 0 left) between Ogi & Kaeshi: Namikiri!
        sm.tick(0.4, false, false);
        assert!(matches!(
            sm.try_cast(SamSkill::Zanshin),
            CastOutcome::Executed(e) if e.effective_action_id == 36964 && e.kenki_delta == -30
        ));
        assert_eq!(sm.kenki(), 0);
        assert_eq!(sm.zanshin_ready_remaining(), 0.0);
        wait_gcd(&mut sm);

        // Execute instant Kaeshi: Namikiri (25782) from same slot!
        assert!(matches!(
            sm.try_cast(SamSkill::OgiNamikiri),
            CastOutcome::Executed(e) if e.effective_action_id == 25782
        ));
        assert_eq!(sm.kaeshi_namikiri_remaining(), 0.0);
        wait_gcd(&mut sm);
        assert_eq!(
            sm.try_cast(SamSkill::OgiNamikiri),
            CastOutcome::Rejected(RejectReason::MissingProc)
        );

        // Tengentsu (36962) proc -> +10 Kenki + 9s HoT emitting 3 ticks across 9s!
        assert!(matches!(
            sm.try_cast(SamSkill::ThirdEye),
            CastOutcome::Executed(e) if e.effective_action_id == 36962
        ));
        assert!(sm.trigger_third_eye_proc());
        assert_eq!(sm.kenki(), 10);
        assert!((sm.tengentsu_hot_remaining() - 9.0).abs() < 1e-4);
        let mut total_hot_ticks = 0u8;
        for _ in 0..91 {
            let ev = sm.tick(0.1, false, false);
            total_hot_ticks += ev.tengentsu_hot_ticks;
        }
        assert_eq!(total_hot_ticks, 3, "Tengentsu HoT must emit exactly 3 ticks over 9s");
        assert_eq!(sm.tengentsu_hot_remaining(), 0.0);
    }

    #[test]
    fn single_player_limit_break_tiers_cast_interrupt_and_role_actions() {
        let mut sm = SamuraiStateMachine::new();

        // Tier 0 -> rejected
        assert_eq!(
            sm.try_cast_with_lb(SamSkill::LimitBreak, 0),
            CastOutcome::Rejected(RejectReason::InsufficientLimitBreak)
        );

        // Tier 1 (2.0s), Tier 2 (3.0s), Tier 3 (4.0s)
        assert!(matches!(
            sm.try_cast_with_lb(SamSkill::LimitBreak, 1),
            CastOutcome::CastStarted(s) if s.action_id == 200 && (s.duration - 2.0).abs() < 1e-4
        ));
        // Roll-cancel -> interrupts cleanly without consuming LB!
        let ev_intr = sm.tick_with_lb(0.5, false, true, 1);
        assert!(matches!(
            ev_intr.cast_interrupted,
            Some(ActiveCastKind::LimitBreak { tier: 1, action_id: 200, .. })
        ));
        assert!(ev_intr.completed_cast.is_none());

        // LB3 (4.0s) completes -> emits consumed_lb_tier = Some(3)
        assert!(matches!(
            sm.try_cast_with_lb(SamSkill::LimitBreak, 3),
            CastOutcome::CastStarted(s) if s.action_id == 7861 && (s.duration - 4.0).abs() < 1e-4
        ));
        let ev_mid = sm.tick_with_lb(2.0, false, false, 3);
        assert!(ev_mid.completed_cast.is_none());
        let ev_done = sm.tick_with_lb(2.1, false, false, 3);
        assert!(matches!(
            ev_done.completed_cast,
            Some(e) if e.effective_action_id == 7861 && e.consumed_lb_tier == Some(3)
        ));

        // 6 Melee Role Actions
        sm.tick(0.5, false, false);
        assert!(matches!(sm.try_cast(SamSkill::SecondWind), CastOutcome::Executed(e) if e.effective_action_id == 7541));
        sm.tick(0.4, false, false);
        assert!(matches!(sm.try_cast(SamSkill::Bloodbath), CastOutcome::Executed(e) if e.effective_action_id == 7542));
        assert!(sm.bloodbath_remaining() > 19.0);
        sm.tick(0.4, false, false);
        assert!(matches!(sm.try_cast(SamSkill::TrueNorth), CastOutcome::Executed(e) if e.effective_action_id == 7546));
        assert!(sm.true_north_remaining() > 9.0);
        sm.tick(0.4, false, false);
        // True North has 2 charges!
        assert!(matches!(sm.try_cast(SamSkill::TrueNorth), CastOutcome::Executed(e) if e.effective_action_id == 7546));
        sm.tick(0.4, false, false);
        assert!(matches!(sm.try_cast(SamSkill::ArmsLength), CastOutcome::Executed(e) if e.effective_action_id == 7548));
        assert!(sm.arms_length_remaining() > 5.0);
        sm.tick(0.4, false, false);
        assert!(matches!(sm.try_cast(SamSkill::Feint), CastOutcome::Executed(e) if e.effective_action_id == 7549));
        sm.tick(0.4, false, false);
        assert!(matches!(sm.try_cast(SamSkill::LegSweep), CastOutcome::Executed(e) if e.effective_action_id == 7863));
    }

    #[test]
    fn kenki_clamping_spenders_yaten_enhanced_enpi_third_eye_and_independent_guren_senei() {
        let mut sm = SamuraiStateMachine::new();

        // Ikishoten (+50) + combo -> clamp at 100
        assert!(matches!(sm.try_cast(SamSkill::Ikishoten), CastOutcome::Executed(e) if e.kenki_delta == 50));
        assert_eq!(sm.kenki(), 50);
        sm.tick(125.0, false, false);
        sm.try_cast(SamSkill::Ikishoten);
        assert_eq!(sm.kenki(), 100);
        sm.tick(0.4, false, false);
        sm.try_cast(SamSkill::Hakaze);
        assert_eq!(sm.kenki(), 100, "Kenki must clamp at 100");
        sm.tick(0.4, false, false);

        // Guren (25) and Senei (25) have INDEPENDENT cooldowns
        assert!(matches!(sm.try_cast(SamSkill::HissatsuGuren), CastOutcome::Executed(e) if e.kenki_delta == -25));
        assert_eq!(sm.kenki(), 75);
        sm.tick(0.4, false, false);
        assert!(matches!(sm.try_cast(SamSkill::HissatsuSenei), CastOutcome::Executed(e) if e.kenki_delta == -25));
        assert_eq!(sm.kenki(), 50);
        sm.tick(0.4, false, false);
        assert_eq!(sm.try_cast(SamSkill::HissatsuGuren), CastOutcome::Rejected(RejectReason::OnCooldown));
        assert_eq!(sm.try_cast(SamSkill::HissatsuSenei), CastOutcome::Rejected(RejectReason::OnCooldown));

        // Shinten (25), Kyuten (25 -> 0), then insufficient kenki
        assert!(matches!(sm.try_cast(SamSkill::HissatsuShinten), CastOutcome::Executed(_)));
        sm.tick(0.4, false, false);
        assert!(matches!(sm.try_cast(SamSkill::HissatsuKyuten), CastOutcome::Executed(_)));
        assert_eq!(sm.kenki(), 0);
        sm.tick(1.5, false, false);
        assert_eq!(sm.try_cast(SamSkill::HissatsuShinten), CastOutcome::Rejected(RejectReason::InsufficientKenki));

        // Third Eye / Tengentsu proc grants +10 Kenki -> spend on Yaten (10) -> Enhanced Enpi (does not break combo!)
        assert!(matches!(sm.try_cast(SamSkill::ThirdEye), CastOutcome::Executed(_)));
        assert!(sm.third_eye_active());
        assert!(sm.trigger_third_eye_proc());
        assert!(sm.third_eye_procced());
        assert_eq!(sm.kenki(), 10);

        wait_gcd(&mut sm);
        sm.try_cast(SamSkill::Hakaze); // combo = AfterHakaze, kenki = 15
        sm.tick(0.4, false, false);
        assert!(matches!(sm.try_cast(SamSkill::HissatsuYaten), CastOutcome::Executed(_)));
        assert!(sm.enhanced_enpi_active());
        assert_eq!(sm.kenki(), 5);
        wait_gcd(&mut sm);

        assert!(matches!(sm.try_cast(SamSkill::Enpi), CastOutcome::Executed(e) if e.enhanced));
        assert!(!sm.enhanced_enpi_active());
        assert_eq!(sm.combo_step(), ComboStep::AfterHakaze, "Enpi must preserve active combo");
        assert_eq!(sm.kenki(), 15);

        // Gyoten upgraded for Elden Ring high-mobility bosses: 2 charges, 5s CD, 5 Kenki!
        sm.tick(0.4, false, false);
        assert_eq!(
            sm.snapshot(QuickBarSnapshot::default())
                .skill_slot(SamSkill::HissatsuGyoten)
                .unwrap()
                .charges,
            2
        );
        assert!(matches!(sm.try_cast(SamSkill::HissatsuGyoten), CastOutcome::Executed(e) if e.kenki_delta == -5));
        assert_eq!(sm.kenki(), 10);
        sm.tick(0.4, false, false);
        assert!(matches!(sm.try_cast(SamSkill::HissatsuGyoten), CastOutcome::Executed(e) if e.kenki_delta == -5));
        assert_eq!(sm.kenki(), 5);
    }

    #[test]
    fn pre_input_queue_buffers_within_500ms_and_fires_automatically() {
        let mut sm = SamuraiStateMachine::new();
        assert!(matches!(sm.try_cast(SamSkill::Hakaze), CastOutcome::Executed(_)));

        // Advance to 2.20s (0.30s left on 2.50s GCD -> within 0.50s queue window)
        sm.tick(2.20, false, false);
        assert_eq!(sm.try_cast(SamSkill::Yukikaze), CastOutcome::Queued(SamSkill::Yukikaze));

        // 0.15s later -> still waiting
        let ev1 = sm.tick(0.15, false, false);
        assert!(ev1.dequeued_execution.is_none());

        // 0.20s later -> GCD expires -> Yukikaze auto-fires and lights Setsu!
        let ev2 = sm.tick(0.20, false, false);
        assert!(matches!(
            ev2.dequeued_execution,
            Some(e) if e.skill == SamSkill::Yukikaze && e.combo_hit
        ));
        assert!(sm.sen().setsu);
    }

    #[test]
    fn hud_snapshot_reflects_combo_highlights_dynamic_morphs_cast_bar_and_clamps() {
        let mut sm = SamuraiStateMachine::new();
        let snap0 = sm.snapshot(QuickBarSnapshot::default());
        assert_eq!(snap0.iaijutsu_action_id, 7867);
        assert_eq!(snap0.tsubame_action_id, 16483);
        assert!(!snap0.skill_slot(SamSkill::Iaijutsu).unwrap().usable);
        assert!(snap0.combo_highlighted.is_empty());

        // Hakaze highlights Jinpu, Shifu, Yukikaze
        sm.try_cast(SamSkill::Hakaze);
        let snap1 = sm.snapshot(QuickBarSnapshot::default());
        assert!(snap1.combo_highlighted.contains(&SamSkill::Jinpu));
        assert!(snap1.combo_highlighted.contains(&SamSkill::Shifu));
        assert!(snap1.combo_highlighted.contains(&SamSkill::Yukikaze));

        // Meikyo expiry after 15s + 55s charge recovery
        sm.tick(3.0, false, false);
        sm.try_cast(SamSkill::MeikyoShisui);
        let snap_mk = sm.snapshot(QuickBarSnapshot::default());
        assert_eq!(snap_mk.meikyo_stacks, 3);
        assert!(snap_mk.combo_highlighted.contains(&SamSkill::Gekko));
        assert!(snap_mk.combo_highlighted.contains(&SamSkill::Kasha));
        assert_eq!(snap_mk.skill_slot(SamSkill::MeikyoShisui).unwrap().charges, 1);

        sm.tick(15.5, false, false);
        assert_eq!(sm.meikyo_stacks(), 0, "Meikyo must expire after 15s");
        sm.tick(40.0, false, false);
        assert_eq!(
            sm.snapshot(QuickBarSnapshot::default())
                .skill_slot(SamSkill::MeikyoShisui)
                .unwrap()
                .charges,
            2,
            "Meikyo charge must recover after 55s total"
        );

        // Build Sen -> cast Iaijutsu -> check CastBarSnapshot progress + Meditation clamp at 3
        for _ in 0..4 {
            sm.try_cast(SamSkill::MeikyoShisui);
            sm.tick(0.5, false, false);
            sm.try_cast(SamSkill::Yukikaze);
            sm.tick(3.0, false, false);
            sm.try_cast(SamSkill::Iaijutsu);
            let mid_cast = sm.tick(0.65, false, false);
            assert!(mid_cast.completed_cast.is_none());
            let snap_c = sm.snapshot(QuickBarSnapshot::default());
            let cb = snap_c.cast.expect("should expose cast bar while casting");
            assert!((cb.progress - 0.5).abs() < 0.02);
            sm.tick(0.70, false, false);
            sm.tick(56.0, false, false);
        }
        assert_eq!(sm.meditation(), MEDITATION_MAX, "Meditation must clamp at 3");
    }

    #[test]
    fn rl_progression_curve_is_monotonic_gates_lb_tiers_and_falls_back_upgrades() {
        // 1. Strict monotonicity across RL 1..=120
        let mut prev_count = 0usize;
        let mut prev_lb = 0u8;
        for rl in 1..=120 {
            let caps = SamuraiUnlockCaps::from_rune_level(rl);
            let cnt = caps.unlocked_skill_count();
            assert!(
                cnt >= prev_count,
                "unlocked skill count must be monotonic at RL {rl}: {cnt} < {prev_count}"
            );
            assert!(
                caps.max_lb_tier >= prev_lb,
                "max_lb_tier must be monotonic at RL {rl}"
            );
            prev_count = cnt;
            prev_lb = caps.max_lb_tier;
        }
        assert_eq!(SamuraiUnlockCaps::from_rune_level(120).unlocked_skill_count(), SamSkill::ALL.len());
        assert_eq!(SamuraiUnlockCaps::from_rune_level(120), SamuraiUnlockCaps::max_level());

        // 2. RL 1 playable core: full 3-Sen single-target combo + 1/2/3-Sen Iaijutsu + Second Wind
        let mut sm = SamuraiStateMachine::with_caps(SamuraiUnlockCaps::from_rune_level(1));
        assert!(sm.is_skill_unlocked(SamSkill::Hakaze));
        assert!(sm.is_skill_unlocked(SamSkill::Gekko));
        assert!(sm.is_skill_unlocked(SamSkill::Kasha));
        assert!(sm.is_skill_unlocked(SamSkill::Yukikaze));
        assert!(sm.is_skill_unlocked(SamSkill::Iaijutsu));
        assert!(sm.is_skill_unlocked(SamSkill::SecondWind));
        assert!(!sm.is_skill_unlocked(SamSkill::Enpi));
        assert!(!sm.is_skill_unlocked(SamSkill::TsubameGaeshi));
        assert!(!sm.is_skill_unlocked(SamSkill::HissatsuKaiten));
        // Upgrades smoothly fall back to base skills at RL 1!
        assert!(matches!(
            sm.try_cast(SamSkill::Hakaze),
            CastOutcome::Executed(e) if e.effective_action_id == 7477
        ));
        assert_eq!(
            sm.try_cast(SamSkill::Enpi),
            CastOutcome::Rejected(RejectReason::LockedByUnlockCap)
        );
        // RL 1 Midare Setsugekka (7487) does NOT grant 燕回返预备 before RL 76!
        sm.debug_fill_resources();
        assert!(matches!(sm.try_cast(SamSkill::Iaijutsu), CastOutcome::CastStarted(s) if s.action_id == 7487));
        sm.tick(1.35, false, false);
        assert_eq!(sm.tsubame_ready_remaining(), 0.0);

        // 3. LB tier gating: RL 35 -> LB1 (200), RL 70 -> LB2 (201), RL 82 -> LB3 (7861)
        wait_gcd(&mut sm);
        sm.set_caps(SamuraiUnlockCaps::from_rune_level(35));
        assert!(matches!(
            sm.try_cast_with_lb(SamSkill::LimitBreak, 3),
            CastOutcome::CastStarted(s) if s.action_id == 200
        ));
        sm.cancel_cast_and_clear_queue();
        sm.tick(5.0, false, false);
        sm.set_caps(SamuraiUnlockCaps::from_rune_level(70));
        assert!(matches!(
            sm.try_cast_with_lb(SamSkill::LimitBreak, 3),
            CastOutcome::CastStarted(s) if s.action_id == 201
        ));
        sm.cancel_cast_and_clear_queue();
        sm.tick(5.0, false, false);
        sm.set_caps(SamuraiUnlockCaps::from_rune_level(82));
        assert!(matches!(
            sm.try_cast_with_lb(SamSkill::LimitBreak, 3),
            CastOutcome::CastStarted(s) if s.action_id == 7861
        ));
        sm.cancel_cast_and_clear_queue();

        // 4. Snapshot exposes locked + required_rl cleanly
        sm.set_caps(SamuraiUnlockCaps::from_rune_level(50));
        let snap50 = sm.snapshot(QuickBarSnapshot::default());
        assert!(!snap50.skill_slot(SamSkill::HissatsuKaiten).unwrap().locked);
        let ts = snap50.skill_slot(SamSkill::TsubameGaeshi).unwrap();
        assert!(ts.locked);
        assert_eq!(ts.required_rl, 76);
        assert!(!ts.usable);
    }
}
