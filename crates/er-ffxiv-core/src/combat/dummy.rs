//! Zero-MinHook Stationary 50,000 HP Training Dummy & Built-In Cross-Job DPS Calibration Meter (`W07c` Gate c).
//!
//! Runs strictly on the main simulation thread inside `damage_bridge`'s single
//! `CSTaskGroupIndex::ChrIns_PreBehaviorSafe` barrier:
//! - Press `[F7]` or click the `[F10]` Training Dummy button:
//!   - If locked onto an enemy, converts it into a stationary 50,000 HP Training Dummy (and pulls it
//!     3.2m in front of the player if currently > 5.0m away).
//!   - If unlocked, finds the nearest hostile humanoid enemy within 65m (respecting the 5-point safety
//!     filter so merchants/Melina/Torrent/Spirit Ashes are NEVER touched!), pulls it 3.2m directly
//!     in front of the player, freezes its movement & AI attacks (`disabled_movement` +
//!     `disabled_secondary_actions`), and boosts HP to `50,000 / 50,000`.
//! - Monitors the frozen dummy's REAL post-defense `CSChrDataModule::hp` delta and
//!   `CSChrToughnessModule::toughness` stance breaks every simulation tick — works 100% identically
//!   for BOTH **Vanilla Elden Ring attacks** (`VanillaFallback`) and **Active Job skills** (`Samurai`,
//!   future `Caster`) with ZERO new MinHooks and ZERO new dummy models!

mod calibration;
pub use calibration::DpsTarget;
pub(crate) use calibration::RunContext;

use std::collections::VecDeque;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::time::Instant;

use eldenring::cs::{
    ChrDebugSpawnRequest, ChrIns, ChrInsModuleContainer, ChrSet, ChrSetEntry, WorldChrMan,
};
use eldenring::position::HavokPosition;
use eldenring::rotation::Quaternion as ErQuaternion;
use fromsoftware_shared::FromStatic;
use glam::Vec3;
use parking_lot::Mutex;

use crate::anim_bridge::orientation_facing_dir_xz;
use crate::combat::target::{
    is_valid_user_ptr, resolve_chr_display_name, safe_opt_owned_ref, safe_owned_mut,
    safe_owned_ref, safe_resolve_chr_ins_mut, TargetHandleKey,
};
use crate::combat::world_scan::{self, is_explicit_friendly_or_neutral_team};
use crate::logging;

/// Minimum realistic HP floor for the `[F7]` training dummy (`2,000 HP`).
///
/// Preserves native HP for Limgrave bosses (e.g. Tree Sentinel `~3,200`, Margit `~4,174`) and
/// late-game bosses up to `18,000 HP` verbatim, while keeping regular soldiers safely immortal via
/// proactive 75% auto-refill without inflating Elden Ring's `%MaxHP` Bleed / Frostbite procs!
pub const DUMMY_MIN_MAX_HP: i32 = 2_000;
/// Upper realistic cap for the `[F7]` training dummy HP (`18,000 HP`, endgame boss tier).
pub const DUMMY_CAP_MAX_HP: i32 = 18_000;
pub const DUMMY_PULL_DISTANCE_M: f32 = 3.2;
/// Minimum seconds between counted stance breaks so kneel recovery frames never double-count.
pub const STANCE_BREAK_DEBOUNCE_SECS: f64 = 1.0;
/// Super-armor cushion (`+5,000` poise) added to the active `[F7]` training dummy so Elden Ring's
/// native `CSChrSuperArmorModule::sa_durability` NEVER hits `0` (eliminating 100% of hit flinch and
/// stance-break knockdown animations) while `DummyDpsMeter` still tracks exact poise drops against
/// the dummy's native `orig_sa_max` (`65.0` on `c4351`).
pub const DUMMY_SA_CUSHION: f32 = 5_000.0;

/// Compute the realistic boss-scale HP cap for a `[F7]` training dummy from the target enemy's
/// native `max_hp` so `%MaxHP` status procs (Bleed / Frostbite) match real Elden Ring combat.
#[inline]
pub const fn compute_realistic_dummy_max_hp(original_max_hp: i32) -> i32 {
    if original_max_hp < DUMMY_MIN_MAX_HP {
        DUMMY_MIN_MAX_HP
    } else if original_max_hp > DUMMY_CAP_MAX_HP {
        DUMMY_CAP_MAX_HP
    } else {
        original_max_hp
    }
}

#[derive(Debug, Clone, Copy)]
enum DummyCommand {
    ConvertOrPull {
        preferred_handle: TargetHandleKey,
        player_pos: Vec3,
        player_fwd: Vec3,
    },
    RefillHp,
    Release,
}

#[derive(Debug, Clone)]
pub struct DummyDiagnostics {
    pub active: bool,
    pub auto_refill: bool,
    pub npc_id: i32,
    pub display_name: String,
    pub hp: i32,
    pub max_hp: i32,
    pub toughness: f32,
    pub toughness_max: f32,
    pub last_message: String,
}

/// Read-only snapshot of the built-in `[F7]` DPS Calibration Meter (`W07c` Gate c).
#[derive(Debug, Clone, PartialEq)]
pub struct DummyDpsSnapshot {
    pub active: bool,
    pub display_name: String,
    pub hp: i32,
    pub max_hp: i32,
    pub toughness: f32,
    pub toughness_max: f32,
    pub elapsed_secs: f32,
    pub total_damage: u64,
    pub hit_count: u64,
    pub max_single_hit: i32,
    pub stance_break_count: u32,
    /// Cumulative average DPS (`total_damage / elapsed_secs`) since the first hit.
    pub live_dps: f32,
    /// Rolling 30-second window average DPS.
    pub window_30s_dps: f32,
    /// Rolling 60-second window average DPS.
    pub window_60s_dps: f32,
    /// Saved Vanilla Katana (or baseline weapon) DPS reference for live ratio calibration.
    pub vanilla_baseline_dps: Option<f32>,
    pub baseline_secs: f32,
    pub target: Option<DpsTarget>,
    /// Ratio of rolling 30s windows. Short samples are previews only.
    pub ratio_vs_vanilla: Option<f32>,
}

impl Default for DummyDpsSnapshot {
    fn default() -> Self {
        Self {
            active: false,
            display_name: String::new(),
            hp: 0,
            max_hp: DUMMY_MIN_MAX_HP,
            toughness: 0.0,
            toughness_max: 0.0,
            elapsed_secs: 0.0,
            total_damage: 0,
            hit_count: 0,
            max_single_hit: 0,
            stance_break_count: 0,
            live_dps: 0.0,
            window_30s_dps: 0.0,
            window_60s_dps: 0.0,
            vanilla_baseline_dps: None,
            baseline_secs: 0.0,
            target: None,
            ratio_vs_vanilla: None,
        }
    }
}

/// Pure, unit-testable DPS & stance-break accumulator for the active `[F7]` training dummy.
#[derive(Debug, Clone)]
pub struct DummyDpsMeter {
    display_name: String,
    started: bool,
    elapsed_secs: f64,
    total_damage: u64,
    hit_count: u64,
    max_single_hit: i32,
    stance_break_count: u32,
    last_observed_hp: Option<i32>,
    last_max_hp: i32,
    last_toughness: Option<f32>,
    last_toughness_max: f32,
    last_stance_break_time: f64,
    /// `(timestamp_secs_since_first_hit, damage)` entries retained up to 60s for rolling windows.
    recent_hits: VecDeque<(f64, i32)>,
    /// Saved vanilla baseline DPS (persists across Reset & job hot-switches for instant A/B calibration).
    vanilla_baseline_dps: Option<f32>,
    base_secs: f32,
    run: Option<RunContext>,
    reference: Option<RunContext>,
    logged_30s: bool,
    logged_60s: bool,
}

impl Default for DummyDpsMeter {
    fn default() -> Self {
        Self::new()
    }
}

impl DummyDpsMeter {
    pub fn new() -> Self {
        Self {
            display_name: String::new(),
            started: false,
            elapsed_secs: 0.0,
            total_damage: 0,
            hit_count: 0,
            max_single_hit: 0,
            stance_break_count: 0,
            last_observed_hp: None,
            last_max_hp: DUMMY_MIN_MAX_HP,
            last_toughness: None,
            last_toughness_max: 0.0,
            last_stance_break_time: -10.0,
            recent_hits: VecDeque::with_capacity(256),
            vanilla_baseline_dps: None,
            base_secs: 0.0,
            run: None,
            reference: None,
            logged_30s: false,
            logged_60s: false,
        }
    }

    /// Reset combat timer & counters while keeping `vanilla_baseline_dps` & `display_name` intact.
    pub fn reset_metrics(&mut self, current_hp: Option<i32>) {
        self.started = false;
        self.elapsed_secs = 0.0;
        self.total_damage = 0;
        self.hit_count = 0;
        self.max_single_hit = 0;
        self.stance_break_count = 0;
        self.last_observed_hp = current_hp;
        self.last_toughness = if self.last_toughness_max > 0.5 {
            Some(self.last_toughness_max)
        } else {
            None
        };
        self.last_stance_break_time = -10.0;
        self.recent_hits.clear();
        self.logged_30s = false;
        self.logged_60s = false;
    }

    /// Attach to a newly pulled/converted dummy (never compare different targets).
    pub fn attach_dummy(&mut self, name: String, initial_hp: i32, toughness: f32, toughness_max: f32) {
        self.run = None;
        self.clear_vanilla_baseline();
        self.display_name = name;
        self.last_max_hp = initial_hp.max(1);
        self.reset_metrics(Some(initial_hp));
        self.last_toughness = Some(toughness);
        self.last_toughness_max = toughness_max;
    }

    /// Notify meter that dummy HP was refilled (manual or auto-refill) so the upward jump is NEVER counted.
    pub fn notify_hp_refilled(&mut self, new_hp: i32) {
        self.last_observed_hp = Some(new_hp);
    }

    /// The live entry point also requires an observed vanilla run.
    pub fn save_current_as_vanilla_baseline(&mut self) -> Option<f32> {
        if self.run.is_some_and(|r| r.job.is_active_job()) {
            return None;
        }
        let candidate = self.window_dps(30.0);
        if candidate.is_finite() && candidate > 0.5 {
            self.reference = self.run;
            self.base_secs = self.elapsed_secs.min(30.0) as f32;
            self.vanilla_baseline_dps = Some(candidate);
            Some(candidate)
        } else {
            None
        }
    }

    pub fn clear_vanilla_baseline(&mut self) {
        self.reference = None;
        self.base_secs = 0.0;
        self.vanilla_baseline_dps = None;
    }

    /// Immediately observe a post-attack stance sample on the exact same simulation frame as
    /// `ApplyAttack` (so even if the engine resets `sa_durability` during `ChrIns_Behavior` before
    /// the next tick, a drop to `<= 0.05` is NEVER missed!).
    pub fn observe_stance(&mut self, cur: f32, max: f32) {
        if !cur.is_finite() || !max.is_finite() || max <= 0.5 {
            return;
        }
        let c = cur.max(0.0);
        let m = max.max(0.0);
        self.last_toughness_max = m;
        if let Some(prev) = self.last_toughness {
            if prev > 0.5
                && c <= 0.05
                && (self.elapsed_secs - self.last_stance_break_time) >= STANCE_BREAK_DEBOUNCE_SECS
            {
                if !self.started {
                    self.started = true;
                    self.elapsed_secs = 1.0 / 60.0;
                }
                self.stance_break_count = self.stance_break_count.saturating_add(1);
                self.last_stance_break_time = self.elapsed_secs;
            }
        }
        self.last_toughness = Some(c);
    }

    /// Accumulate a real poise drop (`cushioned_max - sa_durability`) onto the virtual native stance
    /// gauge (`orig_max`, e.g. `65.0` on `c4351`). When virtual stance reaches `<= 0.05`, increments
    /// `stance_break_count` (with debounce) and wraps back to `orig_max` so repeated stance breaks
    /// are measured cleanly while the dummy stays 100% motionless!
    pub fn record_poise_drop(&mut self, drop: f32, orig_max: f32) {
        if !drop.is_finite() || !orig_max.is_finite() || orig_max <= 0.5 {
            return;
        }
        let m = orig_max.max(0.0);
        self.last_toughness_max = m;
        if drop <= 1e-3 {
            if self.last_toughness.is_none() {
                self.last_toughness = Some(m);
            }
            return;
        }
        let prev = self.last_toughness.unwrap_or(m).clamp(0.0, m);
        let next = (prev - drop).max(0.0);
        if next <= 0.05 {
            if (self.elapsed_secs - self.last_stance_break_time) >= STANCE_BREAK_DEBOUNCE_SECS {
                if !self.started {
                    self.started = true;
                    self.elapsed_secs = 1.0 / 60.0;
                }
                self.stance_break_count = self.stance_break_count.saturating_add(1);
                self.last_stance_break_time = self.elapsed_secs;
            }
            self.last_toughness = Some(m);
        } else {
            self.last_toughness = Some(next);
        }
    }

    /// Advance one simulation tick (`dt_secs`) with the dummy's live HP, live `max_hp`, and stance.
    /// Returns optional milestone summary log strings when crossing the 30s / 60s calibration marks.
    pub fn step_sample(
        &mut self,
        dt_secs: f64,
        cur_hp: i32,
        cur_max_hp: i32,
        cur_toughness: Option<(f32, f32)>,
    ) -> Option<String> {
        let dt = if dt_secs.is_finite() && dt_secs > 0.0 {
            dt_secs.min(0.5)
        } else {
            0.0
        };

        if self.started {
            self.elapsed_secs += dt;
        }

        let live_max = cur_max_hp.max(1);
        // Only ignore an HP drop if the engine shrank `max_hp` and clamped `cur_hp == cur_max_hp`
        // (e.g. wildlife state reload clamping 4000 -> 511); never skip normal combat hits!
        let max_hp_clamped_shrink = live_max < self.last_max_hp && cur_hp == live_max;
        self.last_max_hp = live_max;

        // 1. Observe real post-defense HP drop (captures BOTH Vanilla Katana & Active Job skills!)
        if !max_hp_clamped_shrink {
            if let Some(prev_hp) = self.last_observed_hp {
                if prev_hp > cur_hp {
                    let dmg = prev_hp - cur_hp;
                    if dmg > 0 && dmg < 200_000 {
                        if !self.started {
                            self.started = true;
                            self.elapsed_secs = dt.max(1.0 / 60.0);
                        }
                        self.total_damage = self.total_damage.saturating_add(dmg as u64);
                        self.hit_count = self.hit_count.saturating_add(1);
                        if dmg > self.max_single_hit {
                            self.max_single_hit = dmg;
                        }
                        self.recent_hits.push_back((self.elapsed_secs, dmg));
                    }
                }
            }
        }
        self.last_observed_hp = Some(cur_hp);

        // 2. Observe real Elden Ring `CSChrToughnessModule` stance breaks (`> 0.5 -> <= 0.05`)
        if let Some((t_cur, t_max)) = cur_toughness {
            if t_max.is_finite() && t_max > 0.0 {
                self.last_toughness_max = t_max;
            }
            if let Some(t_prev) = self.last_toughness {
                if self.started
                    && t_prev > 0.5
                    && t_cur <= 0.05
                    && (self.elapsed_secs - self.last_stance_break_time) >= STANCE_BREAK_DEBOUNCE_SECS
                {
                    self.stance_break_count = self.stance_break_count.saturating_add(1);
                    self.last_stance_break_time = self.elapsed_secs;
                }
            }
            self.last_toughness = Some(t_cur);
        }

        // Prune hits older than 60s
        let cutoff_60 = self.elapsed_secs - 60.0;
        while let Some(&(ts, _)) = self.recent_hits.front() {
            if ts < cutoff_60 {
                self.recent_hits.pop_front();
            } else {
                break;
            }
        }

        // Emit structured calibration milestone summaries at 30s and 60s
        if self.started && !self.logged_30s && self.elapsed_secs >= 30.0 {
            self.logged_30s = true;
            let s = self.snapshot(true, cur_hp, self.last_max_hp.max(1));
            return Some(format!(
                "DummyDPS [30s MARK] target='{}' total={} hits={} max={} breaks={} live_dps={:.1} avg30={:.1} baseline={:?} ratio30={:?} {}",
                s.display_name, s.total_damage, s.hit_count, s.max_single_hit, s.stance_break_count,
                s.live_dps, s.window_30s_dps, s.vanilla_baseline_dps, s.ratio_vs_vanilla, self.run_log()
            ));
        }
        if self.started && !self.logged_60s && self.elapsed_secs >= 60.0 {
            self.logged_60s = true;
            let s = self.snapshot(true, cur_hp, self.last_max_hp.max(1));
            return Some(format!(
                "DummyDPS [60s MARK] target='{}' total={} hits={} max={} breaks={} live_dps={:.1} avg30={:.1} avg60={:.1} baseline={:?} ratio30={:?} {}",
                s.display_name, s.total_damage, s.hit_count, s.max_single_hit, s.stance_break_count,
                s.live_dps, s.window_30s_dps, s.window_60s_dps, s.vanilla_baseline_dps, s.ratio_vs_vanilla, self.run_log()
            ));
        }
        None
    }

    fn window_dps(&self, window_secs: f64) -> f32 {
        if !self.started || self.elapsed_secs <= 0.05 {
            return 0.0;
        }
        let cutoff = self.elapsed_secs - window_secs;
        let sum: u64 = self
            .recent_hits
            .iter()
            .filter(|&&(ts, _)| ts > cutoff)
            .map(|&(_, d)| d as u64)
            .sum();
        let denom = self.elapsed_secs.min(window_secs).max(0.25);
        (sum as f64 / denom) as f32
    }

    pub fn snapshot(&self, active: bool, hp: i32, max_hp: i32) -> DummyDpsSnapshot {
        let live_dps = if self.started && self.elapsed_secs > 0.05 {
            (self.total_damage as f64 / self.elapsed_secs.max(0.25)) as f32
        } else {
            0.0
        };
        let window_30s_dps = self.window_dps(30.0);
        let window_60s_dps = self.window_dps(60.0);
        let ratio_vs_vanilla = self.vanilla_baseline_dps
            .filter(|_| self.started && self.elapsed_secs > 0.05)
            .map(|base| window_30s_dps / base);
        DummyDpsSnapshot {
            active,
            display_name: self.display_name.clone(),
            hp,
            max_hp,
            toughness: self.last_toughness.unwrap_or(0.0).max(0.0),
            toughness_max: self.last_toughness_max.max(0.0),
            elapsed_secs: self.elapsed_secs as f32,
            total_damage: self.total_damage,
            hit_count: self.hit_count,
            max_single_hit: self.max_single_hit,
            stance_break_count: self.stance_break_count,
            live_dps,
            window_30s_dps,
            window_60s_dps,
            vanilla_baseline_dps: self.vanilla_baseline_dps,
            baseline_secs: self.base_secs,
            target: self.run.and_then(|r| r.target),
            ratio_vs_vanilla,
        }
    }
}

static DUMMY_AUTO_REFILL: AtomicBool = AtomicBool::new(true);
static DUMMY_ACTIVE: AtomicBool = AtomicBool::new(false);
static DUMMY_NPC_ID: AtomicI32 = AtomicI32::new(0);
static DUMMY_HP: AtomicI32 = AtomicI32::new(0);
static DUMMY_MAX_HP_LIVE: AtomicI32 = AtomicI32::new(DUMMY_MIN_MAX_HP);
static ACTIVE_DUMMY_TARGET_MAX_HP: AtomicI32 = AtomicI32::new(DUMMY_MIN_MAX_HP);
static ACTIVE_DUMMY_ORIG_MAX_HP: AtomicI32 = AtomicI32::new(0);

#[derive(Debug, Clone, Copy)]
struct PendingDummySpawn {
    prev_handle: TargetHandleKey,
    player_pos: Vec3,
    player_fwd: Vec3,
    ticks_left: u16,
}

static ACTIVE_DUMMY_HANDLE: Mutex<TargetHandleKey> = Mutex::new(TargetHandleKey::EMPTY);
static ACTIVE_DUMMY_ANCHOR: Mutex<Option<(Vec3, ErQuaternion)>> = Mutex::new(None);
static ACTIVE_DUMMY_ORIG_SA_MAX: Mutex<Option<f32>> = Mutex::new(None);
static PENDING_CMD: Mutex<Option<DummyCommand>> = Mutex::new(None);
static PENDING_SPAWN: Mutex<Option<PendingDummySpawn>> = Mutex::new(None);
static NEWLY_READY_DUMMY_HANDLE: Mutex<Option<TargetHandleKey>> = Mutex::new(None);
static LAST_MSG: Mutex<Option<String>> = Mutex::new(None);
static DPS_METER: Mutex<DummyDpsMeter> = Mutex::new(DummyDpsMeter {
    display_name: String::new(),
    started: false,
    elapsed_secs: 0.0,
    total_damage: 0,
    hit_count: 0,
    max_single_hit: 0,
    stance_break_count: 0,
    last_observed_hp: None,
    last_max_hp: DUMMY_MIN_MAX_HP,
    last_toughness: None,
    last_toughness_max: 0.0,
    last_stance_break_time: -10.0,
    recent_hits: VecDeque::new(),
    vanilla_baseline_dps: None,
    base_secs: 0.0,
    run: None,
    reference: None,
    logged_30s: false,
    logged_60s: false,
});
static LAST_STEP_INSTANT: Mutex<Option<Instant>> = Mutex::new(None);

fn set_msg(msg: String) {
    *LAST_MSG.lock() = Some(msg);
}

pub fn set_auto_refill(enabled: bool) {
    DUMMY_AUTO_REFILL.store(enabled, Ordering::Release);
}

pub fn is_auto_refill() -> bool {
    DUMMY_AUTO_REFILL.load(Ordering::Acquire)
}

pub fn is_active() -> bool {
    DUMMY_ACTIVE.load(Ordering::Acquire)
}

/// Returns `true` if `handle` currently belongs to the active `[F7]` training dummy.
pub fn is_active_dummy_handle(handle: TargetHandleKey) -> bool {
    handle.is_valid()
        && DUMMY_ACTIVE.load(Ordering::Acquire)
        && *ACTIVE_DUMMY_HANDLE.lock() == handle
}

pub fn diagnostics() -> DummyDiagnostics {
    let meter = DPS_METER.lock();
    DummyDiagnostics {
        active: DUMMY_ACTIVE.load(Ordering::Acquire),
        auto_refill: DUMMY_AUTO_REFILL.load(Ordering::Acquire),
        npc_id: DUMMY_NPC_ID.load(Ordering::Relaxed),
        display_name: meter.display_name.clone(),
        hp: DUMMY_HP.load(Ordering::Relaxed),
        max_hp: DUMMY_MAX_HP_LIVE.load(Ordering::Relaxed),
        toughness: meter.last_toughness.unwrap_or(0.0).max(0.0),
        toughness_max: meter.last_toughness_max.max(0.0),
        last_message: LAST_MSG
            .lock()
            .clone()
            .unwrap_or_else(|| "按 [F7] 直接在身前生成 FFXIV 东方木人（锁定强敌按 [F7] 可转为校准桩）".to_string()),
    }
}

/// Take a one-shot handle of a newly spawned/activated `[F7]` dummy so `overlay` automatically
/// soft-selects it (showing the 3D Target Ring & FFXIV `"东方木人"` Target Bar immediately).
pub fn take_newly_ready_dummy_handle() -> Option<TargetHandleKey> {
    NEWLY_READY_DUMMY_HANDLE.lock().take()
}

/// Read current built-in `[F7]` DPS Calibration Meter snapshot (safe from render thread).
pub fn dps_snapshot() -> DummyDpsSnapshot {
    let active = DUMMY_ACTIVE.load(Ordering::Acquire);
    let hp = DUMMY_HP.load(Ordering::Relaxed);
    let max_hp = DUMMY_MAX_HP_LIVE.load(Ordering::Relaxed).max(1);
    DPS_METER.lock().snapshot(active, hp, max_hp)
}

/// Reset current DPS meter run (keeps saved Vanilla Baseline intact).
pub fn reset_dps_meter() {
    let cur_hp = if DUMMY_ACTIVE.load(Ordering::Acquire) {
        Some(DUMMY_HP.load(Ordering::Relaxed))
    } else {
        None
    };
    DPS_METER.lock().reset_metrics(cur_hp);
    logging::log_info("DummyDPS: metrics reset by user");
}

pub(crate) fn sync_dps_run(run: RunContext) {
    if DPS_METER.lock().change_run(run) {
        logging::log_info(&format!("DummyDPS: new run {}", run.description()));
    }
}

/// Save current dummy DPS reading as the Vanilla Baseline reference for live ratio calculation.
pub fn save_current_as_vanilla_baseline() -> Option<f32> {
    if !is_active() {
        return None;
    }
    let (saved, context) = {
        let mut meter = DPS_METER.lock();
        meter.run?;
        (meter.save_current_as_vanilla_baseline(), meter.run_log())
    };
    if let Some(v) = saved {
        logging::log_info(&format!("DummyDPS: saved Vanilla Baseline = {v:.1} DPS {context}"));
        set_msg(format!("已保存原版基线: {v:.1} DPS（可切换职业开始对照校准）"));
    } else {
        set_msg("需在原版模式产生有效伤害后保存基线".into());
    }
    saved
}

pub fn clear_vanilla_baseline() {
    DPS_METER.lock().clear_vanilla_baseline();
}

/// Queue converting the currently locked enemy (or nearest hostile enemy within 65m) into a
/// stationary 50,000 HP Training Dummy right in front of the player.
pub fn request_make_dummy(preferred_handle: TargetHandleKey, player_pos: Vec3, player_fwd: Vec3) {
    *PENDING_CMD.lock() = Some(DummyCommand::ConvertOrPull {
        preferred_handle,
        player_pos,
        player_fwd,
    });
}

/// Queue refilling the active dummy back to 50,000 HP.
pub fn request_refill_dummy() {
    *PENDING_CMD.lock() = Some(DummyCommand::RefillHp);
}

/// Queue releasing the active dummy (unfreezes movement & AI actions).
pub fn request_release_dummy() {
    *PENDING_CMD.lock() = Some(DummyCommand::Release);
}

/// Read an enemy or Tarnished NPC's live stance (`(cur, max)`).
///
/// Verified via ER 1.16 disassembly (`0x44A127..0x44A15F`, `0x47E4E0`, `0x487230`):
/// - All regular enemies & bosses (Godrick Soldiers, Knights, Tree Sentinel, Margit, Malenia, etc.)
///   store stance in `modules.super_armor` (`CSChrSuperArmorModule`, `+0x40`).
/// - Tarnished / NPC invaders with armor toughness use `modules.toughness` (`CSChrToughnessModule`, `+0x48`).
pub(crate) unsafe fn read_chr_stance(modules: &ChrInsModuleContainer) -> Option<(f32, f32)> {
    if let Some(sa) = safe_owned_ref(ptr::addr_of!(modules.super_armor)) {
        if sa.sa_durability.is_finite()
            && sa.sa_durability_max.is_finite()
            && sa.sa_durability_max > 0.5
        {
            return Some((sa.sa_durability.max(0.0), sa.sa_durability_max));
        }
    }
    if let Some(t) = safe_owned_ref(ptr::addr_of!(modules.toughness)) {
        if t.toughness.is_finite() && t.toughness_max.is_finite() && t.toughness_max > 0.5 {
            return Some((t.toughness.max(0.0), t.toughness_max));
        }
    }
    None
}

/// Freeze HKB animation (`animation_speed = 0.0` -> zero idle breathing, zero hit flinch, zero
/// knockdown), suppress additive part hit-jiggle (`part_damage_additive_blend_invalid = true`,
/// `super_armor = true`, `damage_level = 0`), and consume any poise drop against the `+5,000`
/// `DUMMY_SA_CUSHION` buffer while immediately refilling `sa_durability` to `orig_sa_max + 5,000`.
unsafe fn freeze_dummy_motion_and_cushion_poise(
    modules: &mut ChrInsModuleContainer,
    orig_sa_max: Option<f32>,
) -> Option<(f32, f32)> {
    if let Some(beh) = safe_owned_mut(ptr::addr_of_mut!(modules.behavior)) {
        beh.animation_speed = 0.0;
    }
    if let Some(af) = safe_owned_mut(ptr::addr_of_mut!(modules.action_flag)) {
        af.damage_level = 0;
        af.action_modifiers_flags.set_super_armor(true);
        af.action_modifiers_flags
            .set_part_damage_additive_blend_invalid(true);
    }
    if let Some(orig_sa) = orig_sa_max.filter(|&v| v.is_finite() && v > 0.5) {
        if let Some(sa) = safe_owned_mut(ptr::addr_of_mut!(modules.super_armor)) {
            let cushioned_max = orig_sa + DUMMY_SA_CUSHION;
            let drop = if sa.sa_durability.is_finite()
                && (sa.sa_durability_max - cushioned_max).abs() < 1.0
            {
                (cushioned_max - sa.sa_durability).max(0.0)
            } else {
                0.0
            };
            sa.sa_durability_max = cushioned_max;
            sa.sa_durability = cushioned_max;
            sa.poise_broken_state = false;
            return Some((drop, orig_sa));
        }
    }
    None
}

unsafe fn restore_dummy_motion_and_poise(modules: &mut ChrInsModuleContainer, orig_sa_max: Option<f32>) {
    if let Some(beh) = safe_owned_mut(ptr::addr_of_mut!(modules.behavior)) {
        beh.animation_speed = 1.0;
    }
    if let Some(af) = safe_owned_mut(ptr::addr_of_mut!(modules.action_flag)) {
        af.action_modifiers_flags.set_super_armor(false);
        af.action_modifiers_flags
            .set_part_damage_additive_blend_invalid(false);
    }
    if let Some(orig_sa) = orig_sa_max.filter(|&v| v.is_finite() && v > 0.5) {
        if let Some(sa) = safe_owned_mut(ptr::addr_of_mut!(modules.super_armor)) {
            sa.sa_durability_max = orig_sa;
            sa.sa_durability = orig_sa;
            sa.poise_broken_state = false;
        }
    }
}

/// Immediately consume and refill post-attack cushioned poise right after `ApplyAttack` on the
/// active dummy so `sa_durability` never drops near `0` and `[F7]`'s virtual stance gauge updates
/// on the exact hit frame without double-counting on the next tick.
pub(crate) unsafe fn consume_post_attack_dummy_stance(
    target_handle: TargetHandleKey,
    modules: &mut ChrInsModuleContainer,
) {
    if !is_active_dummy_handle(target_handle) {
        return;
    }
    let orig_sa = *ACTIVE_DUMMY_ORIG_SA_MAX.lock();
    if let Some((drop, max)) = freeze_dummy_motion_and_cushion_poise(modules, orig_sa) {
        if drop > 1e-3 {
            DPS_METER.lock().record_poise_drop(drop, max);
        }
    } else if let Some((st_cur, st_max)) = read_chr_stance(modules) {
        DPS_METER.lock().observe_stance(st_cur, st_max);
    }
}

/// Pure helper deciding whether the stationary `[F7]` training dummy has been pushed away from its
/// anchor (either by knockback or hit slide) and should snap cleanly back in place.
#[inline]
pub fn should_snap_dummy_to_anchor(cur: Vec3, anchor: Vec3) -> bool {
    if !cur.is_finite() || !anchor.is_finite() {
        return false;
    }
    let dx = cur.x - anchor.x;
    let dz = cur.z - anchor.z;
    let horiz_sq = dx * dx + dz * dz;
    horiz_sq > (0.02 * 0.02) || (cur.y - anchor.y).abs() > 0.50
}

/// Clear tracked handle on loading screen / world exit.
pub fn clear_on_world_exit() {
    *ACTIVE_DUMMY_HANDLE.lock() = TargetHandleKey::EMPTY;
    *ACTIVE_DUMMY_ANCHOR.lock() = None;
    *ACTIVE_DUMMY_ORIG_SA_MAX.lock() = None;
    *PENDING_CMD.lock() = None;
    *PENDING_SPAWN.lock() = None;
    *NEWLY_READY_DUMMY_HANDLE.lock() = None;
    *LAST_STEP_INSTANT.lock() = None;
    DUMMY_ACTIVE.store(false, Ordering::Release);
    DUMMY_HP.store(0, Ordering::Relaxed);
    ACTIVE_DUMMY_ORIG_MAX_HP.store(0, Ordering::Relaxed);
    ACTIVE_DUMMY_TARGET_MAX_HP.store(DUMMY_MIN_MAX_HP, Ordering::Relaxed);
    DPS_METER.lock().reset_metrics(None);
}

/// Pure helper deciding whether a dummy's HP should auto-refill back to its realistic boss-scale
/// `max_hp` (`hp < 75% * max_hp` keeps the dummy safe from lethal bursts while preserving authentic
/// Elden Ring `%MaxHP` Bleed / Frostbite procs).
#[inline]
pub const fn should_auto_refill(auto_refill: bool, hp: i32, max_hp: i32) -> bool {
    if !auto_refill || hp <= 0 || max_hp <= 1 {
        return false;
    }
    let threshold = (max_hp / 4) * 3;
    hp < threshold
}

/// Returns `true` for Elden Ring passive/critter wildlife (`c6000..=c6999`: deer, sheep, goats, birds, turtles)
/// that should never be picked as an unlocked `[F7]` training dummy when real combat enemies are nearby.
#[inline]
pub const fn is_wildlife_npc_id(npc_id: i32) -> bool {
    npc_id >= 6000 && npc_id <= 6999
}

/// Standalone enemy model ID replaced by the clean-room FFXIV Oriental Striking Dummy (`东方木人`, `W08b` Gate c).
/// `c4351` is the lone Godrick Knight patrolling Gatefront Ruins (`m60_42_37_00`, count=1).
pub const FFXIV_ORIENTAL_DUMMY_NPC_ID: i32 = 4351;
/// Verified vanilla `m60_42_37_00.msb.dcx` `c4351_9000` parameters (`NPCParamID=43511010`, `ThinkParamID=43511000`):
/// gives realistic Godrick Knight physical/elemental defenses and `65` SuperArmor poise for authentic DPS & stance-break testing!
pub const FFXIV_ORIENTAL_DUMMY_NPC_PARAM_ID: i32 = 43511010;
pub const FFXIV_ORIENTAL_DUMMY_THINK_PARAM_ID: i32 = 43511000;
/// Bounded tick budget (`3.0s @ 60Hz`) while `CSDebugChrCreator` streams `c4351.chrbnd.dcx` into `debug_chr_set`.
pub const DUMMY_SPAWN_TIMEOUT_TICKS: u16 = 180;
/// Extended scan radius (meters) when searching for an already-loaded `c4351` Oriental Striking Dummy.
pub const DUMMY_PRIORITY_SCAN_RADIUS_M: f32 = 160.0;
/// Default scan radius (meters) for generic fallback enemies when `CSDebugChrCreator` is unavailable.
pub const DUMMY_FALLBACK_SCAN_RADIUS_M: f32 = 65.0;

/// Priority tier for unlocked `[F7]` training dummy selection (lower is better):
/// - `0`: dedicated FFXIV Oriental Striking Dummy (`c4351`)
/// - `1`: standard humanoid combat enemy (non-wildlife, height `1.1..=2.8m`, e.g. Godrick Soldier)
/// - `2`: other non-wildlife combat enemy (e.g. larger/mounted enemies)
/// - `3`: wildlife fallback (`c6000..=c6999`, only if zero real enemies exist within 65m)
#[inline]
pub fn dummy_target_priority_tier(npc_id: i32, height: f32) -> u8 {
    if npc_id == FFXIV_ORIENTAL_DUMMY_NPC_ID {
        0
    } else if is_wildlife_npc_id(npc_id) {
        3
    } else if (1.1..=2.8).contains(&height) {
        1
    } else {
        2
    }
}

/// Compute clean teleport target `3.2m` directly ahead of the player on ground level.
pub fn compute_dummy_pull_position(player_pos: Vec3, player_fwd: Vec3) -> Vec3 {
    let mut fwd = Vec3::new(player_fwd.x, 0.0, player_fwd.z).normalize_or_zero();
    if fwd.length_squared() < 1e-4 {
        fwd = Vec3::Z;
    }
    player_pos + fwd * DUMMY_PULL_DISTANCE_M + Vec3::Y * 0.15
}

/// Safely search `chr_set` (e.g. `world.debug_chr_set`) for a live `c4351` Oriental Striking Dummy
/// (including one previously dismissed via `character_disabled = true`), freezing its AI immediately
/// even while `max_hp` is still streaming in.
unsafe fn find_oriental_dummy_in_set(
    chr_set: &ChrSet<ChrIns>,
    allow_disabled: bool,
) -> Option<TargetHandleKey> {
    let cap = chr_set.capacity as usize;
    if cap == 0 || cap > 4096 {
        return None;
    }
    let entries_raw = ptr::read_unaligned(ptr::addr_of!(chr_set.entries) as *const usize);
    if !is_valid_user_ptr::<ChrSetEntry<ChrIns>>(entries_raw) {
        return None;
    }
    let entries = std::slice::from_raw_parts(entries_raw as *const ChrSetEntry<ChrIns>, cap);
    for entry in entries {
        let chr_raw = ptr::read_unaligned(ptr::addr_of!(entry.chr_ins) as *const usize);
        if !is_valid_user_ptr::<ChrIns>(chr_raw) {
            continue;
        }
        let chr = &mut *(chr_raw as *mut ChrIns);
        if chr.npc_id != FFXIV_ORIENTAL_DUMMY_NPC_ID
            || super::test_spirit::is_test_spirit(chr)
            || chr.chr_flags1c5.death_flag()
        {
            continue;
        }
        if !allow_disabled && chr.debug_flags.character_disabled() {
            continue;
        }
        // Freeze movement & AI immediately on sight so a newly streaming `c4351` never swings once!
        chr.debug_flags.set_disabled_movement(true);
        chr.debug_flags.set_disabled_secondary_actions(true);

        let key = TargetHandleKey::from_handle(chr.field_ins_handle);
        if !key.is_valid() {
            continue;
        }
        let Some(modules) = safe_owned_ref(ptr::addr_of!(chr.modules)) else {
            continue;
        };
        let Some(data) = safe_owned_ref(ptr::addr_of!(modules.data)) else {
            continue;
        };
        if safe_owned_ref(ptr::addr_of!(modules.physics)).is_none() {
            continue;
        }
        if data.max_hp > 0 && data.hp > 0 {
            return Some(key);
        }
    }
    None
}

/// Submit a c4351 through the existing engine-owned debug streaming path.
pub(super) unsafe fn spawn_debug_dummy(world: &mut WorldChrMan, pos: Vec3, entity_id: i32) -> bool {
    let Some(creator) = safe_owned_ref(ptr::addr_of!(world.debug_chr_creator)) else {
        return false;
    };
    if creator.spawn || !pos.is_finite() {
        return false;
    }
    world.spawn_debug_character(&ChrDebugSpawnRequest {
        chr_id: FFXIV_ORIENTAL_DUMMY_NPC_ID,
        chara_init_param_id: -1,
        npc_param_id: FFXIV_ORIENTAL_DUMMY_NPC_PARAM_ID,
        npc_think_param_id: FFXIV_ORIENTAL_DUMMY_THINK_PARAM_ID,
        event_entity_id: entity_id,
        talk_id: 0,
        pos_x: pos.x,
        pos_y: pos.y,
        pos_z: pos.z,
    });
    true
}

/// Drop the test spirit's published identity when the DLL detaches.
pub fn clear_test_spirit_on_detach() {
    super::test_spirit::clear_on_detach();
}

unsafe fn release_previous_dummy(world: &mut WorldChrMan, prev_h: TargetHandleKey) {
    if !prev_h.is_valid() {
        return;
    }
    let prev_orig_max = ACTIVE_DUMMY_ORIG_MAX_HP.swap(0, Ordering::Relaxed);
    let prev_orig_sa = ACTIVE_DUMMY_ORIG_SA_MAX.lock().take();
    let in_debug_set = find_oriental_dummy_in_set(&world.debug_chr_set, true) == Some(prev_h);
    if let Some(old_chr) = safe_resolve_chr_ins_mut(world, prev_h.to_handle()) {
        if in_debug_set && old_chr.npc_id == FFXIV_ORIENTAL_DUMMY_NPC_ID {
            // Spawned standalone wooden dummy: restore native SA max, keep AI frozen, and hide cleanly until next `[F7]`!
            if let Some(modules) = safe_owned_mut(ptr::addr_of_mut!(old_chr.modules)) {
                restore_dummy_motion_and_poise(modules, prev_orig_sa);
            }
            old_chr.debug_flags.set_disabled_movement(true);
            old_chr.debug_flags.set_disabled_secondary_actions(true);
            old_chr.debug_flags.set_disabled_hit(true);
            old_chr.debug_flags.set_character_disabled(true);
        } else {
            old_chr.debug_flags.set_disabled_movement(false);
            old_chr.debug_flags.set_disabled_secondary_actions(false);
            if let Some(modules) = safe_owned_mut(ptr::addr_of_mut!(old_chr.modules)) {
                restore_dummy_motion_and_poise(modules, prev_orig_sa);
                if prev_orig_max > 0 {
                    if let Some(data) = safe_owned_mut(ptr::addr_of_mut!(modules.data)) {
                        data.base_hp = prev_orig_max;
                        data.max_hp = prev_orig_max;
                        data.max_uncapped_hp = prev_orig_max;
                        data.hp = data.hp.min(prev_orig_max).max(1);
                    }
                }
            }
        }
    }
}

unsafe fn activate_and_anchor_dummy(
    world: &mut WorldChrMan,
    prev_h: TargetHandleKey,
    target_key: TargetHandleKey,
    player_pos: Vec3,
    player_fwd: Vec3,
    force_snap_front: bool,
) -> bool {
    if prev_h.is_valid() && prev_h != target_key {
        release_previous_dummy(world, prev_h);
    }

    let live_player_pos = safe_opt_owned_ref(ptr::addr_of!(world.main_player))
        .and_then(|p| safe_owned_ref(ptr::addr_of!(p.chr_ins.modules)))
        .and_then(|m| safe_owned_ref(ptr::addr_of!(m.physics)))
        .map(|ph| Vec3::new(ph.position.0, ph.position.1, ph.position.2))
        .filter(|v| v.is_finite())
        .unwrap_or(player_pos);

    let Some(chr) = safe_resolve_chr_ins_mut(world, target_key.to_handle()) else {
        set_msg("目标句柄解析失败，请重试 [F7]".to_string());
        return false;
    };

    let npc_id = chr.npc_id;
    // Ensure a debug-spawned `c4351` Oriental Striking Dummy always has a hostile Enemy `team_type` (`6`)
    // so `passes_target_safety_filter`, `Tab` targeting, 3D Target Ring, and `damage_bridge` hit it 100%!
    if npc_id == FFXIV_ORIENTAL_DUMMY_NPC_ID && is_explicit_friendly_or_neutral_team(chr.team_type) {
        chr.team_type = 6;
    }
    chr.chr_flags1c8.set_is_active(true);
    chr.debug_flags.set_character_disabled(false);
    chr.debug_flags.set_disabled_movement(true);
    chr.debug_flags.set_disabled_secondary_actions(true);
    chr.debug_flags.set_disabled_hit(false);

    let display_name = if npc_id == FFXIV_ORIENTAL_DUMMY_NPC_ID {
        "东方木人".to_string()
    } else {
        resolve_chr_display_name(chr.field_ins_handle, chr.npc_id, chr.npc_param_id)
    };

    let mut pulled = false;
    let mut init_tough = 0.0f32;
    let mut init_tough_max = 0.0f32;
    let mut detected_orig_sa: Option<f32> = None;
    let mut target_max_hp = DUMMY_MIN_MAX_HP;
    let mut anchor_snap: Option<(Vec3, ErQuaternion)> = None;
    if let Some(modules) = safe_owned_mut(ptr::addr_of_mut!(chr.modules)) {
        if let Some(data) = safe_owned_mut(ptr::addr_of_mut!(modules.data)) {
            let orig_max = if prev_h == target_key {
                let saved = ACTIVE_DUMMY_ORIG_MAX_HP.load(Ordering::Relaxed);
                if saved > 0 { saved } else { data.max_hp }
            } else {
                data.max_hp
            };
            target_max_hp = compute_realistic_dummy_max_hp(orig_max);
            if orig_max < DUMMY_MIN_MAX_HP {
                ACTIVE_DUMMY_ORIG_MAX_HP.store(orig_max.max(1), Ordering::Relaxed);
                data.base_hp = target_max_hp;
                data.max_hp = target_max_hp;
                data.max_uncapped_hp = target_max_hp;
                data.hp = target_max_hp;
            } else {
                ACTIVE_DUMMY_ORIG_MAX_HP.store(0, Ordering::Relaxed);
                target_max_hp = data.max_hp.max(1);
                data.hp = target_max_hp;
            }
        }
        detected_orig_sa = if prev_h == target_key {
            (*ACTIVE_DUMMY_ORIG_SA_MAX.lock()).or_else(|| {
                safe_owned_ref(ptr::addr_of!(modules.super_armor))
                    .map(|sa| sa.sa_durability_max)
                    .filter(|&m| m.is_finite() && m > 0.5 && m < DUMMY_SA_CUSHION)
            })
        } else {
            safe_owned_ref(ptr::addr_of!(modules.super_armor))
                .map(|sa| sa.sa_durability_max)
                .filter(|&m| m.is_finite() && m > 0.5 && m < DUMMY_SA_CUSHION)
        };
        if let Some((_, orig_sa)) = freeze_dummy_motion_and_cushion_poise(modules, detected_orig_sa)
        {
            init_tough = orig_sa;
            init_tough_max = orig_sa;
        } else if let Some((st_cur, st_max)) = read_chr_stance(modules) {
            init_tough = st_cur;
            init_tough_max = st_max;
        }
        if let Some(phys) = safe_owned_mut(ptr::addr_of_mut!(modules.physics)) {
            let cur = Vec3::new(phys.position.0, phys.position.1, phys.position.2);
            if force_snap_front || !cur.is_finite() || cur.distance(live_player_pos) > 5.0 {
                let mut dst = compute_dummy_pull_position(live_player_pos, player_fwd);
                if npc_id == FFXIV_ORIENTAL_DUMMY_NPC_ID {
                    dst.y = live_player_pos.y + 0.04;
                }
                phys.position = HavokPosition(dst.x, dst.y, dst.z, 0.0);
                if let Some((qx, qy, qz, qw)) =
                    orientation_facing_dir_xz(live_player_pos.x - dst.x, live_player_pos.z - dst.z)
                {
                    let q = ErQuaternion(qx, qy, qz, qw);
                    phys.orientation = q;
                    phys.interpolated_orientation = q;
                }
                phys.chr_proxy_pos_update_requested = true;
                pulled = true;
            }
            let final_pos = Vec3::new(phys.position.0, phys.position.1, phys.position.2);
            if final_pos.is_finite() {
                anchor_snap = Some((final_pos, phys.orientation));
            }
        }
    }

    *ACTIVE_DUMMY_HANDLE.lock() = target_key;
    *ACTIVE_DUMMY_ANCHOR.lock() = anchor_snap;
    *ACTIVE_DUMMY_ORIG_SA_MAX.lock() = detected_orig_sa;
    *NEWLY_READY_DUMMY_HANDLE.lock() = Some(target_key);
    DUMMY_ACTIVE.store(true, Ordering::Release);
    DUMMY_NPC_ID.store(npc_id, Ordering::Relaxed);
    ACTIVE_DUMMY_TARGET_MAX_HP.store(target_max_hp, Ordering::Relaxed);
    DUMMY_HP.store(target_max_hp, Ordering::Relaxed);
    DUMMY_MAX_HP_LIVE.store(target_max_hp, Ordering::Relaxed);
    DPS_METER
        .lock()
        .attach_dummy(display_name.clone(), target_max_hp, init_tough, init_tough_max);

    let msg = format!(
        "木桩就绪 {display_name} c{:04} (真实量级HP={}/{}, 韧性={:.0}, 静止不反击{})",
        npc_id.max(0),
        target_max_hp,
        target_max_hp,
        init_tough_max,
        if pulled { ", 已置于身前 3.2m" } else { ", 原地定身" }
    );
    logging::log_info(&format!("TrainingDummy READY: {msg}"));
    set_msg(msg);
    true
}

/// Called once per simulation tick inside `damage_bridge`'s single `ChrIns_PreBehaviorSafe` barrier.
pub(crate) fn step_dummy_safe_frame() {
    let cmd = PENDING_CMD.lock().take();
    let now = Instant::now();
    let dt_secs = {
        let mut last = LAST_STEP_INSTANT.lock();
        let dt = last
            .map(|prev| now.saturating_duration_since(prev).as_secs_f64())
            .unwrap_or(1.0 / 60.0);
        *last = Some(now);
        dt
    };

    unsafe {
        let Ok(world) = WorldChrMan::instance_mut() else {
            return;
        };

        // 1. Handle user command (Convert/Spawn, Refill, Release)
        if let Some(cmd) = cmd {
            match cmd {
                DummyCommand::Release => {
                    *PENDING_SPAWN.lock() = None;
                    let prev_h = *ACTIVE_DUMMY_HANDLE.lock();
                    release_previous_dummy(world, prev_h);
                    *ACTIVE_DUMMY_HANDLE.lock() = TargetHandleKey::EMPTY;
                    *ACTIVE_DUMMY_ANCHOR.lock() = None;
                    DUMMY_ACTIVE.store(false, Ordering::Release);
                    DUMMY_HP.store(0, Ordering::Relaxed);
                    ACTIVE_DUMMY_TARGET_MAX_HP.store(DUMMY_MIN_MAX_HP, Ordering::Relaxed);
                    DPS_METER.lock().reset_metrics(None);
                    let msg = "已解除当前训练木桩".to_string();
                    logging::log_info(&format!("TrainingDummy: {msg}"));
                    set_msg(msg);
                }
                DummyCommand::RefillHp => {
                    let h = *ACTIVE_DUMMY_HANDLE.lock();
                    let target_max_hp =
                        ACTIVE_DUMMY_TARGET_MAX_HP.load(Ordering::Relaxed).max(DUMMY_MIN_MAX_HP);
                    if h.is_valid() {
                        if let Some(chr) = safe_resolve_chr_ins_mut(world, h.to_handle()) {
                            if let Some(modules) = safe_owned_mut(ptr::addr_of_mut!(chr.modules)) {
                                if let Some(data) = safe_owned_mut(ptr::addr_of_mut!(modules.data)) {
                                    let refill_hp = if ACTIVE_DUMMY_ORIG_MAX_HP.load(Ordering::Relaxed) > 0 {
                                        data.base_hp = target_max_hp;
                                        data.max_hp = target_max_hp;
                                        data.max_uncapped_hp = target_max_hp;
                                        target_max_hp
                                    } else {
                                        data.max_hp.max(1)
                                    };
                                    data.hp = refill_hp;
                                    DUMMY_HP.store(refill_hp, Ordering::Relaxed);
                                    DUMMY_MAX_HP_LIVE.store(refill_hp, Ordering::Relaxed);
                                    DPS_METER.lock().notify_hp_refilled(refill_hp);
                                    set_msg(format!("木桩血量已回满 {refill_hp}/{refill_hp}"));
                                }
                            }
                        }
                    } else {
                        set_msg("当前没有激活的木桩（先按 [F7] 创建）".to_string());
                    }
                }
                DummyCommand::ConvertOrPull {
                    preferred_handle,
                    player_pos,
                    player_fwd,
                } => {
                    *PENDING_SPAWN.lock() = None;
                    let prev_h = *ACTIVE_DUMMY_HANDLE.lock();
                    let live_player_pos = safe_opt_owned_ref(ptr::addr_of!(world.main_player))
                        .and_then(|p| safe_owned_ref(ptr::addr_of!(p.chr_ins.modules)))
                        .and_then(|m| safe_owned_ref(ptr::addr_of!(m.physics)))
                        .map(|ph| Vec3::new(ph.position.0, ph.position.1, ph.position.2))
                        .filter(|v| v.is_finite())
                        .unwrap_or(player_pos);

                    // A. Explicit camera HardLock onto a real non-wildlife boss/enemy (e.g. Tree Sentinel c3251):
                    //    convert that locked enemy so Boss A/B calibration continues to work seamlessly!
                    let explicit_hard_lock = if preferred_handle.is_valid()
                        && preferred_handle != prev_h
                        && world_scan::is_handle_hostile_enemy(preferred_handle.to_handle())
                    {
                        safe_resolve_chr_ins_mut(world, preferred_handle.to_handle())
                            .filter(|c| {
                                !is_wildlife_npc_id(c.npc_id)
                                    && c.npc_id != FFXIV_ORIENTAL_DUMMY_NPC_ID
                            })
                            .map(|_| preferred_handle)
                    } else {
                        None
                    };

                    if let Some(locked_key) = explicit_hard_lock {
                        activate_and_anchor_dummy(
                            world,
                            prev_h,
                            locked_key,
                            live_player_pos,
                            player_fwd,
                            false,
                        );
                        return;
                    }

                    // B. Default `[F7]` anywhere in the world: reuse an existing `c4351` Oriental Striking Dummy
                    //    in `debug_chr_set` (instant 0ms reposition!) or nearby `open_field_chr_set`.
                    if let Some(existing_dbg) = find_oriental_dummy_in_set(&world.debug_chr_set, true)
                    {
                        activate_and_anchor_dummy(
                            world,
                            prev_h,
                            existing_dbg,
                            live_player_pos,
                            player_fwd,
                            true,
                        );
                        return;
                    }
                    if let Some(existing_open) =
                        find_oriental_dummy_in_set(&world.open_field_chr_set.base, false)
                    {
                        let near_enough = safe_resolve_chr_ins_mut(world, existing_open.to_handle())
                            .and_then(|c| safe_owned_ref(ptr::addr_of!(c.modules)))
                            .and_then(|m| safe_owned_ref(ptr::addr_of!(m.physics)))
                            .map(|ph| {
                                Vec3::new(ph.position.0, ph.position.1, ph.position.2)
                                    .distance(live_player_pos)
                                    <= DUMMY_PRIORITY_SCAN_RADIUS_M
                            })
                            .unwrap_or(false);
                        if near_enough {
                            activate_and_anchor_dummy(
                                world,
                                prev_h,
                                existing_open,
                                live_player_pos,
                                player_fwd,
                                true,
                            );
                            return;
                        }
                    }

                    // C. Directly spawn a brand-new standalone FFXIV Oriental Striking Dummy (`c4351`)
                    //    `3.2m` in front of the player via `WorldChrMan::spawn_debug_character`!
                    let mut dst = compute_dummy_pull_position(live_player_pos, player_fwd);
                    dst.y = live_player_pos.y + 0.04;
                    if spawn_debug_dummy(world, dst, 0) {
                        *PENDING_SPAWN.lock() = Some(PendingDummySpawn {
                            prev_handle: prev_h,
                            player_pos: live_player_pos,
                            player_fwd,
                            ticks_left: DUMMY_SPAWN_TIMEOUT_TICKS,
                        });
                        let msg = "正在身前 3.2m 创建 FFXIV 东方木人 (c4351)...".to_string();
                        logging::log_info(&format!(
                            "TrainingDummy: spawning standalone Oriental Striking Dummy c4351 at ({:.2}, {:.2}, {:.2})",
                            dst.x, dst.y, dst.z
                        ));
                        set_msg(msg);
                        return;
                    }

                    // D. Ultimate fallback only if `debug_chr_creator` pointer was unavailable
                    let (_, mount_h) = world_scan::read_player_combat_baseline();
                    let fallback = world_scan::scan_hostile_targets(
                        live_player_pos,
                        DUMMY_FALLBACK_SCAN_RADIUS_M,
                        TargetHandleKey::EMPTY,
                        mount_h,
                    )
                    .into_iter()
                    .filter_map(|t| {
                        let npc_id = safe_resolve_chr_ins_mut(world, t.handle.to_handle())
                            .map(|c| c.npc_id)
                            .unwrap_or(0);
                        if is_wildlife_npc_id(npc_id) {
                            return None;
                        }
                        let d2 = t.pos.distance_squared(live_player_pos);
                        Some((t, npc_id, d2))
                    })
                    .min_by(|(a, npc_a, da), (b, npc_b, db)| {
                        let ta = dummy_target_priority_tier(*npc_a, a.height);
                        let tb = dummy_target_priority_tier(*npc_b, b.height);
                        ta.cmp(&tb).then_with(|| da.total_cmp(db))
                    })
                    .map(|(t, _, _)| t.handle);

                    if let Some(fb_key) = fallback {
                        activate_and_anchor_dummy(
                            world,
                            prev_h,
                            fb_key,
                            live_player_pos,
                            player_fwd,
                            true,
                        );
                    } else {
                        set_msg("无法创建东方木人且附近无可用敌对目标".to_string());
                    }
                }
            }
        }

        // 1b. Poll pending `CSDebugChrCreator` `c4351` Oriental Striking Dummy spawn as soon as it streams in!
        let completed_spawn = {
            let mut guard = PENDING_SPAWN.lock();
            if let Some(mut ps) = *guard {
                if let Some(spawned_key) = find_oriental_dummy_in_set(&world.debug_chr_set, true) {
                    *guard = None;
                    Some((ps, Some(spawned_key)))
                } else if ps.ticks_left <= 1 {
                    *guard = None;
                    Some((ps, None))
                } else {
                    ps.ticks_left -= 1;
                    *guard = Some(ps);
                    None
                }
            } else {
                None
            }
        };
        if let Some((ps, maybe_key)) = completed_spawn {
            if let Some(spawned_key) = maybe_key {
                activate_and_anchor_dummy(
                    world,
                    ps.prev_handle,
                    spawned_key,
                    ps.player_pos,
                    ps.player_fwd,
                    true,
                );
            } else {
                let msg = "东方木人 (c4351) 流式加载超时，请再按一次 [F7]".to_string();
                logging::log_warn(&format!("TrainingDummy: {msg}"));
                set_msg(msg);
            }
        }

        // 2. Maintain active dummy every simulation tick (measure real HP delta & stance breaks + auto-refill)
        let active_h = *ACTIVE_DUMMY_HANDLE.lock();
        if !active_h.is_valid() {
            return;
        }
        let Some(chr) = safe_resolve_chr_ins_mut(world, active_h.to_handle()) else {
            *ACTIVE_DUMMY_HANDLE.lock() = TargetHandleKey::EMPTY;
            *ACTIVE_DUMMY_ANCHOR.lock() = None;
            DUMMY_ACTIVE.store(false, Ordering::Release);
            DUMMY_HP.store(0, Ordering::Relaxed);
            return;
        };

        if chr.chr_flags1c5.death_flag() {
            *ACTIVE_DUMMY_HANDLE.lock() = TargetHandleKey::EMPTY;
            *ACTIVE_DUMMY_ANCHOR.lock() = None;
            DUMMY_ACTIVE.store(false, Ordering::Release);
            DUMMY_HP.store(0, Ordering::Relaxed);
            set_msg("木桩已阵亡，按 [F7] 可重新拉取新木桩".to_string());
            return;
        }

        chr.debug_flags.set_disabled_movement(true);
        chr.debug_flags.set_disabled_secondary_actions(true);

        if let Some(modules) = safe_owned_mut(ptr::addr_of_mut!(chr.modules)) {
            // Keep the stationary dummy anchored in place so neither Vanilla Katana nor Job skills
            // can knock it back or slide it out of melee reach.
            if let Some((anchor_pos, anchor_q)) = *ACTIVE_DUMMY_ANCHOR.lock() {
                if let Some(phys) = safe_owned_mut(ptr::addr_of_mut!(modules.physics)) {
                    let cur = Vec3::new(phys.position.0, phys.position.1, phys.position.2);
                    if should_snap_dummy_to_anchor(cur, anchor_pos) {
                        let y = if (cur.y - anchor_pos.y).abs() <= 0.50 {
                            cur.y
                        } else {
                            anchor_pos.y
                        };
                        phys.position = HavokPosition(anchor_pos.x, y, anchor_pos.z, 0.0);
                        phys.orientation = anchor_q;
                        phys.interpolated_orientation = anchor_q;
                        phys.chr_proxy_pos_update_requested = true;
                    }
                }
            }
            let orig_sa = *ACTIVE_DUMMY_ORIG_SA_MAX.lock();
            let cushioned_poise = freeze_dummy_motion_and_cushion_poise(modules, orig_sa);
            let toughness_sample = if cushioned_poise.is_some() {
                None
            } else {
                read_chr_stance(modules)
            };
            let target_max_hp =
                ACTIVE_DUMMY_TARGET_MAX_HP.load(Ordering::Relaxed).max(DUMMY_MIN_MAX_HP);
            if let Some(data) = safe_owned_mut(ptr::addr_of_mut!(modules.data)) {
                let live_hp = data.hp;
                let live_max_hp = data.max_hp.max(1);
                let mark_log = {
                    let mut meter = DPS_METER.lock();
                    let log_msg =
                        meter.step_sample(dt_secs, live_hp, live_max_hp, toughness_sample);
                    if let Some((drop, max)) = cushioned_poise {
                        if drop > 1e-3 {
                            meter.record_poise_drop(drop, max);
                        }
                    }
                    if should_auto_refill(
                        DUMMY_AUTO_REFILL.load(Ordering::Acquire),
                        data.hp,
                        live_max_hp,
                    ) {
                        let refill_hp = if ACTIVE_DUMMY_ORIG_MAX_HP.load(Ordering::Relaxed) > 0 {
                            data.base_hp = target_max_hp;
                            data.max_hp = target_max_hp;
                            data.max_uncapped_hp = target_max_hp;
                            target_max_hp
                        } else {
                            live_max_hp
                        };
                        data.hp = refill_hp;
                        meter.notify_hp_refilled(refill_hp);
                    }
                    log_msg
                };
                if let Some(line) = mark_log {
                    logging::log_info(&line);
                }
                DUMMY_HP.store(data.hp, Ordering::Relaxed);
                DUMMY_MAX_HP_LIVE.store(data.max_hp.max(1), Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dummy_pull_position_and_auto_refill_thresholds_work() {
        let p = Vec3::new(10.0, 2.0, -5.0);
        let fwd = Vec3::new(0.0, 0.5, 1.0); // non-unit with Y pitch -> must flatten XZ
        let dst = compute_dummy_pull_position(p, fwd);
        assert!((dst.x - 10.0).abs() < 1e-4);
        assert!((dst.z - (-5.0 + DUMMY_PULL_DISTANCE_M)).abs() < 1e-4);
        assert!((dst.y - 2.15).abs() < 1e-4);

        // Realistic boss-scale HP preserves Tree Sentinel (3,200) & endgame bosses verbatim
        assert_eq!(compute_realistic_dummy_max_hp(320), DUMMY_MIN_MAX_HP);
        assert_eq!(compute_realistic_dummy_max_hp(3_200), 3_200);
        assert_eq!(compute_realistic_dummy_max_hp(10_500), 10_500);
        assert_eq!(compute_realistic_dummy_max_hp(35_000), DUMMY_CAP_MAX_HP);

        // Proactive 75% auto-refill threshold keeps realistic-HP dummy immortal against heavy bursts
        assert!(should_auto_refill(true, 1_499, 2_000));
        assert!(!should_auto_refill(true, 1_500, 2_000));
        assert!(should_auto_refill(true, 2_399, 3_200));
        assert!(!should_auto_refill(true, 2_400, 3_200));
        assert!(!should_auto_refill(true, 0, 2_000));
        assert!(!should_auto_refill(false, 100, 2_000));
    }

    #[test]
    fn dummy_dps_meter_tracks_hits_refills_stance_breaks_and_vanilla_ratio() {
        let mut meter = DummyDpsMeter::new();
        meter.attach_dummy("葛瑞克士兵".to_string(), 4_000, 65.0, 65.0);

        // Idle ticks before first hit must NOT start timer!
        for _ in 0..60 {
            assert!(meter.step_sample(1.0 / 60.0, 4_000, 4_000, Some((65.0, 65.0))).is_none());
        }
        let s0 = meter.snapshot(true, 4_000, 4_000);
        assert_eq!(s0.elapsed_secs, 0.0);
        assert_eq!(s0.hit_count, 0);

        // Simulate 10 seconds of Vanilla Katana hitting 120 dmg every 1.0s (120 DPS) + 1 stance break
        let mut hp = 4_000i32;
        for sec in 0..10 {
            hp -= 120;
            let tough = if sec == 5 { 0.0 } else { 40.0 };
            meter.step_sample(0.5, hp, 4_000, Some((tough, 65.0)));
            meter.step_sample(0.5, hp, 4_000, Some((if sec == 5 { 0.0 } else { 40.0 }, 65.0)));
        }
        let sv = meter.snapshot(true, hp, 4_000);
        assert_eq!(sv.total_damage, 1200);
        assert_eq!(sv.hit_count, 10);
        assert_eq!(sv.max_single_hit, 120);
        assert_eq!(sv.stance_break_count, 1, "debounce must count 65->0->0 as 1 break");
        assert!((sv.live_dps - 120.0).abs() < 8.0, "got {}", sv.live_dps);

        // Engine shrinking max_hp & clamping hp (e.g. 4000 -> 511) must NOT count as a fake hit!
        meter.step_sample(0.016, 511, 511, Some((65.0, 65.0)));
        assert_eq!(meter.snapshot(true, 511, 511).total_damage, 1200);

        // Auto-refill jump (hp -> 4_000) must NOT distort total_damage or hit_count!
        meter.notify_hp_refilled(4_000);
        meter.step_sample(0.1, 4_000, 4_000, Some((65.0, 65.0)));
        assert_eq!(meter.snapshot(true, 4_000, 4_000).total_damage, 1200);

        // Save Vanilla Baseline, reset metrics, run Samurai at ~144 DPS -> ratio ~1.20x (inside 1.10..1.30!)
        let base = meter.save_current_as_vanilla_baseline().expect("baseline saved");
        meter.reset_metrics(Some(4_000));
        let mut shp = 4_000i32;
        for _ in 0..10 {
            shp -= 144;
            meter.step_sample(0.5, shp, 4_000, Some((50.0, 65.0)));
            meter.step_sample(0.5, shp, 4_000, Some((50.0, 65.0)));
        }
        let ss = meter.snapshot(true, shp, 4_000);
        assert_eq!(ss.vanilla_baseline_dps, Some(base));
        let ratio = ss.ratio_vs_vanilla.expect("ratio available");
        assert!(
            ratio >= 1.10 && ratio <= 1.30,
            "expected ~1.20x ratio vs vanilla baseline, got {ratio:.3}"
        );

        // Verify post-attack instant stance observation catches single-frame 80 -> 0 breaks
        let mut st_meter = DummyDpsMeter::new();
        st_meter.attach_dummy("大树守卫".to_string(), 4_000, 80.0, 80.0);
        st_meter.observe_stance(52.0, 80.0);
        assert_eq!(st_meter.snapshot(true, 3_500, 4_000).stance_break_count, 0);
        st_meter.observe_stance(0.0, 80.0);
        assert_eq!(st_meter.snapshot(true, 3_000, 4_000).stance_break_count, 1);

        // Verify dedicated FFXIV Oriental Striking Dummy (c4351) strictly outranks generic soldiers & wildlife
        assert_eq!(dummy_target_priority_tier(FFXIV_ORIENTAL_DUMMY_NPC_ID, 2.35), 0);
        assert!(dummy_target_priority_tier(FFXIV_ORIENTAL_DUMMY_NPC_ID, 2.35) < dummy_target_priority_tier(4311, 1.8));
        assert!(dummy_target_priority_tier(4311, 1.8) < dummy_target_priority_tier(6001, 1.2));

        // Verify stationary dummy anchor snap threshold (zero knockback / slide)
        let anchor = Vec3::new(10.0, 2.0, 5.0);
        assert!(!should_snap_dummy_to_anchor(Vec3::new(10.01, 2.0, 5.0), anchor));
        assert!(should_snap_dummy_to_anchor(Vec3::new(10.08, 2.0, 5.0), anchor));
        assert!(should_snap_dummy_to_anchor(Vec3::new(10.0, 2.8, 5.0), anchor));
    }

    #[test]
    fn cushioned_virtual_stance_tracks_breaks_and_resets_without_knockdown() {
        let mut meter = DummyDpsMeter::new();
        meter.attach_dummy("东方木人".to_string(), 2_282, 65.0, 65.0);

        // Two hits of 25 poise each -> virtual stance drops 65 -> 40 -> 15 (0 breaks)
        meter.step_sample(0.2, 2_100, 2_282, None);
        meter.record_poise_drop(25.0, 65.0);
        assert!((meter.snapshot(true, 2_100, 2_282).toughness - 40.0).abs() < 1e-3);
        meter.step_sample(0.5, 1_900, 2_282, None);
        meter.record_poise_drop(25.0, 65.0);
        assert!((meter.snapshot(true, 1_900, 2_282).toughness - 15.0).abs() < 1e-3);
        assert_eq!(meter.snapshot(true, 1_900, 2_282).stance_break_count, 0);

        // Third hit of 25 poise crosses 0 -> counts 1 break and wraps virtual stance cleanly to 65.0!
        meter.step_sample(0.6, 1_700, 2_282, None);
        meter.record_poise_drop(25.0, 65.0);
        let s1 = meter.snapshot(true, 1_700, 2_282);
        assert_eq!(s1.stance_break_count, 1);
        assert!((s1.toughness - 65.0).abs() < 1e-3);
        assert!((s1.toughness_max - 65.0).abs() < 1e-3);

        // Reset metrics preserves 65.0 / 65.0 stance gauge display
        meter.reset_metrics(Some(2_282));
        let sr = meter.snapshot(true, 2_282, 2_282);
        assert_eq!(sr.stance_break_count, 0);
        assert!((sr.toughness - 65.0).abs() < 1e-3);
        assert!((sr.toughness_max - 65.0).abs() < 1e-3);
    }
}
