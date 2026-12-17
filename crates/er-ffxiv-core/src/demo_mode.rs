//! Non-persistent demo presets and safe undefeated-boss intro cutscene replay (`W14p`).
//!
//! - Zero writes to `PlayerGameData` or save files (RAM-only `CSChrDataModule` vitals floor,
//!   virtual baseline AR floor, incoming damage multiplier, and optional `1 HP` floor).
//! - Zero new D3D12/MinHook detours: vitals & event-flag replay step on the existing
//!   `ChrIns_PreBehaviorSafe` simulation barrier; damage scaling & `1 HP` lock reuse
//!   `combat_pacing`'s `ApplyAttackImpl` hook.

use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

use eldenring::cs::{CSChrDataModule, CSEventFlagMan, WorldChrMan};
use fromsoftware_shared::FromStatic;
use imgui::{StyleColor, Ui};
use parking_lot::Mutex;

use crate::combat::build_stats::PlayerBuildSnapshot;
use crate::combat::target::{is_valid_user_ptr, safe_opt_owned_ref, safe_owned_ref};
use crate::logging;

const BOSS_REPLAY_POLL_INTERVAL: Duration = Duration::from_millis(500);
const ISOLATED_SAVE_NAME: &str = "ER0000.ff14_samurai_native.sl2";
const BACKUP_SUFFIX: &str = ".w14p.bak";

/// Non-persistent runtime demo preset (always resets to `Off` on process launch).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum DemoPreset {
    #[default]
    Off = 0,
    MidGameRl60 = 1,
    EndgameRl150 = 2,
    ImmortalRl150 = 3,
}

/// Minimum runtime stat floors enforced while a non-`Off` demo preset is active.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DemoStatTargets {
    pub min_hp: i32,
    pub min_fp: i32,
    pub min_sp: i32,
    pub min_ar: f32,
}

impl DemoPreset {
    pub const ALL: [Self; 4] = [
        Self::Off,
        Self::MidGameRl60,
        Self::EndgameRl150,
        Self::ImmortalRl150,
    ];

    pub const fn label_cn(self) -> &'static str {
        match self {
            Self::Off => "关闭(原版)",
            Self::MidGameRl60 => "前中期(RL60)",
            Self::EndgameRl150 => "后期+DLC(RL150)",
            Self::ImmortalRl150 => "不死演示(RL150+1HP)",
        }
    }

    pub const fn is_active(self) -> bool {
        !matches!(self, Self::Off)
    }

    pub const fn targets(self) -> Option<DemoStatTargets> {
        match self {
            Self::Off => None,
            Self::MidGameRl60 => Some(DemoStatTargets {
                min_hp: 1400,
                min_fp: 180,
                min_sp: 120,
                min_ar: 320.0,
            }),
            Self::EndgameRl150 | Self::ImmortalRl150 => Some(DemoStatTargets {
                min_hp: 2200,
                min_fp: 260,
                min_sp: 150,
                min_ar: 620.0,
            }),
        }
    }

    pub const fn min_ar(self) -> f32 {
        match self.targets() {
            Some(t) => t.min_ar,
            None => 0.0,
        }
    }

    pub const fn incoming_damage_mult(self) -> f32 {
        match self {
            Self::Off => 1.0,
            Self::MidGameRl60 => 0.60,
            Self::EndgameRl150 => 0.45,
            Self::ImmortalRl150 => 0.35,
        }
    }

    pub const fn immortal_1hp(self) -> bool {
        matches!(self, Self::ImmortalRl150)
    }

    pub const fn progression_settings(self) -> Option<(bool, u32)> {
        match self {
            Self::Off => None,
            Self::MidGameRl60 => Some((false, 60)),
            Self::EndgameRl150 | Self::ImmortalRl150 => Some((true, 120)),
        }
    }

    const fn from_u8(raw: u8) -> Self {
        match raw {
            1 => Self::MidGameRl60,
            2 => Self::EndgameRl150,
            3 => Self::ImmortalRl150,
            _ => Self::Off,
        }
    }
}

/// Snapshot of user progression overrides captured before entering any non-`Off` demo preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedProgression {
    pub unlock_all_skills: bool,
    pub sim_rl_override: u32,
}

/// Pure controller handling preset switches and restoring pre-demo progression settings on `Off`.
#[derive(Debug, Default)]
pub struct DemoProgressionController {
    preset: DemoPreset,
    saved_before_demo: Option<SavedProgression>,
}

impl DemoProgressionController {
    pub const fn preset(&self) -> DemoPreset {
        self.preset
    }

    /// Switch to `next`, updating `unlock_all_skills` / `sim_rl_override` and returning
    /// `(changed, should_refill_vitals)`.
    pub fn select(
        &mut self,
        next: DemoPreset,
        unlock_all_skills: &mut bool,
        sim_rl_override: &mut u32,
    ) -> (bool, bool) {
        if next == self.preset {
            return (false, false);
        }
        match next.progression_settings() {
            Some((unlock, sim_rl)) => {
                if self.saved_before_demo.is_none() {
                    self.saved_before_demo = Some(SavedProgression {
                        unlock_all_skills: *unlock_all_skills,
                        sim_rl_override: *sim_rl_override,
                    });
                }
                *unlock_all_skills = unlock;
                *sim_rl_override = sim_rl;
                self.preset = next;
                (true, true)
            }
            None => {
                if let Some(saved) = self.saved_before_demo.take() {
                    *unlock_all_skills = saved.unlock_all_skills;
                    *sim_rl_override = saved.sim_rl_override;
                }
                self.preset = DemoPreset::Off;
                (true, false)
            }
        }
    }
}

/// Plain-data mirror of `CSChrDataModule` HP/FP/Stamina fields for pure zero-drift tracking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VitalsState {
    pub hp: i32,
    pub max_hp: i32,
    pub max_uncapped_hp: i32,
    pub base_hp: i32,
    pub fp: i32,
    pub max_fp: i32,
    pub base_fp: i32,
    pub stamina: i32,
    pub max_stamina: i32,
    pub base_stamina: i32,
}

impl VitalsState {
    fn from_data(data: &CSChrDataModule) -> Self {
        Self {
            hp: data.hp,
            max_hp: data.max_hp,
            max_uncapped_hp: data.max_uncapped_hp,
            base_hp: data.base_hp,
            fp: data.fp,
            max_fp: data.max_fp,
            base_fp: data.base_fp,
            stamina: data.stamina,
            max_stamina: data.max_stamina,
            base_stamina: data.base_stamina,
        }
    }

    fn write_to_data(&self, data: &mut CSChrDataModule) {
        data.hp = self.hp;
        data.max_hp = self.max_hp;
        data.max_uncapped_hp = self.max_uncapped_hp;
        data.base_hp = self.base_hp;
        data.fp = self.fp;
        data.max_fp = self.max_fp;
        data.base_fp = self.base_fp;
        data.stamina = self.stamina;
        data.max_stamina = self.max_stamina;
        data.base_stamina = self.base_stamina;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct VitalsMaxSnapshot {
    max_hp: i32,
    max_uncapped_hp: i32,
    base_hp: i32,
    max_fp: i32,
    base_fp: i32,
    max_stamina: i32,
    base_stamina: i32,
}

/// Zero-drift tracker coordinating RAM-only vitals floors with Elden Ring native recalculations
/// and Scholar `update_fortify` (`+10%` max HP).
#[derive(Debug, Default)]
pub struct DemoVitalsTracker {
    tracked_addr: usize,
    native: Option<VitalsMaxSnapshot>,
    applied: Option<VitalsMaxSnapshot>,
}

impl DemoVitalsTracker {
    pub fn clear(&mut self) {
        self.tracked_addr = 0;
        self.native = None;
        self.applied = None;
    }

    pub fn has_applied_override(&self) -> bool {
        self.applied.is_some()
    }

    /// Synchronize `vitals` with `preset`, accounting for any active `update_fortify` pair
    /// `Some((pre_fortify_max_hp, boosted_max_hp))`. Returns `true` if a one-shot refill ran.
    pub fn step(
        &mut self,
        data_addr: usize,
        vitals: &mut VitalsState,
        preset: DemoPreset,
        fortify_pair: Option<(i32, i32)>,
        refill_requested: bool,
    ) -> bool {
        if data_addr == 0 || vitals.max_hp <= 0 {
            self.clear();
            return false;
        }
        if self.tracked_addr != data_addr {
            self.tracked_addr = data_addr;
            self.native = None;
            self.applied = None;
        }

        let unfortified_max_hp = fortify_pair
            .filter(|&(_, boosted)| vitals.max_hp == boosted)
            .map_or(vitals.max_hp, |(pre, _)| pre);

        match preset.targets() {
            Some(targets) => {
                let mut native = self.native.unwrap_or(VitalsMaxSnapshot {
                    max_hp: unfortified_max_hp,
                    max_uncapped_hp: vitals.max_uncapped_hp,
                    base_hp: vitals.base_hp,
                    max_fp: vitals.max_fp,
                    base_fp: vitals.base_fp,
                    max_stamina: vitals.max_stamina,
                    base_stamina: vitals.base_stamina,
                });
                if let Some(applied) = self.applied {
                    if unfortified_max_hp != applied.max_hp {
                        native.max_hp = unfortified_max_hp;
                    }
                    if vitals.max_uncapped_hp != applied.max_uncapped_hp {
                        native.max_uncapped_hp = vitals.max_uncapped_hp;
                    }
                    if vitals.base_hp != applied.base_hp {
                        native.base_hp = vitals.base_hp;
                    }
                    if vitals.max_fp != applied.max_fp {
                        native.max_fp = vitals.max_fp;
                    }
                    if vitals.base_fp != applied.base_fp {
                        native.base_fp = vitals.base_fp;
                    }
                    if vitals.max_stamina != applied.max_stamina {
                        native.max_stamina = vitals.max_stamina;
                    }
                    if vitals.base_stamina != applied.base_stamina {
                        native.base_stamina = vitals.base_stamina;
                    }
                }

                let next = VitalsMaxSnapshot {
                    max_hp: native.max_hp.max(targets.min_hp),
                    max_uncapped_hp: native.max_uncapped_hp.max(targets.min_hp),
                    base_hp: native.base_hp.max(targets.min_hp),
                    max_fp: native.max_fp.max(targets.min_fp),
                    base_fp: native.base_fp.max(targets.min_fp),
                    max_stamina: native.max_stamina.max(targets.min_sp),
                    base_stamina: native.base_stamina.max(targets.min_sp),
                };

                // Preserve active fortify's boosted `max_hp` when the underlying floor is unchanged.
                if unfortified_max_hp != next.max_hp {
                    vitals.max_hp = next.max_hp;
                }
                if vitals.max_uncapped_hp != next.max_uncapped_hp {
                    vitals.max_uncapped_hp = next.max_uncapped_hp;
                }
                if vitals.base_hp != next.base_hp {
                    vitals.base_hp = next.base_hp;
                }
                if vitals.max_fp != next.max_fp {
                    vitals.max_fp = next.max_fp;
                }
                if vitals.base_fp != next.base_fp {
                    vitals.base_fp = next.base_fp;
                }
                if vitals.max_stamina != next.max_stamina {
                    vitals.max_stamina = next.max_stamina;
                }
                if vitals.base_stamina != next.base_stamina {
                    vitals.base_stamina = next.base_stamina;
                }

                self.native = Some(native);
                self.applied = Some(next);

                if refill_requested && vitals.hp > 0 {
                    vitals.hp = vitals.max_hp;
                    vitals.fp = vitals.max_fp;
                    vitals.stamina = vitals.max_stamina;
                    true
                } else {
                    vitals.hp = vitals.hp.min(vitals.max_hp);
                    vitals.fp = vitals.fp.min(vitals.max_fp);
                    vitals.stamina = vitals.stamina.min(vitals.max_stamina);
                    false
                }
            }
            None => {
                if let (Some(native), Some(applied)) = (self.native.take(), self.applied.take()) {
                    if unfortified_max_hp == applied.max_hp && unfortified_max_hp != native.max_hp {
                        vitals.max_hp = native.max_hp;
                    }
                    if vitals.max_uncapped_hp == applied.max_uncapped_hp {
                        vitals.max_uncapped_hp = native.max_uncapped_hp;
                    }
                    if vitals.base_hp == applied.base_hp {
                        vitals.base_hp = native.base_hp;
                    }
                    if vitals.max_fp == applied.max_fp {
                        vitals.max_fp = native.max_fp;
                    }
                    if vitals.base_fp == applied.base_fp {
                        vitals.base_fp = native.base_fp;
                    }
                    if vitals.max_stamina == applied.max_stamina {
                        vitals.max_stamina = native.max_stamina;
                    }
                    if vitals.base_stamina == applied.base_stamina {
                        vitals.base_stamina = native.base_stamina;
                    }
                    vitals.hp = vitals.hp.min(vitals.max_hp);
                    vitals.fp = vitals.fp.min(vitals.max_fp);
                    vitals.stamina = vitals.stamina.min(vitals.max_stamina);
                } else {
                    self.native = None;
                    self.applied = None;
                }
                false
            }
        }
    }
}

/// Empirically EMEVD-verified `(defeated_flag, seen_intro_flag)` entry for safe intro replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BossIntroFlag {
    pub name_cn: &'static str,
    pub defeated_flag: u32,
    pub seen_intro_flag: u32,
}

/// All 12 empirically verified base-game + Shadow of the Erdtree bosses with safe, side-effect-free
/// first-encounter intro cutscene flags.
/// (Starscourge Radahn's festival flag `9411` is intentionally excluded because it gates festival
/// courtyard progression; other DLC remembrance bosses have no EMEVD Bank `2002` intro cutscene.)
pub const BOSS_INTRO_WHITELIST: &[BossIntroFlag] = &[
    BossIntroFlag { name_cn: "接肢葛瑞克", defeated_flag: 10000800, seen_intro_flag: 10000801 },
    BossIntroFlag { name_cn: "恶兆妖鬼玛尔基特", defeated_flag: 10000850, seen_intro_flag: 10000851 },
    BossIntroFlag { name_cn: "恶兆王蒙葛特", defeated_flag: 11000800, seen_intro_flag: 11000801 },
    BossIntroFlag { name_cn: "初始之王葛孚雷", defeated_flag: 11050800, seen_intro_flag: 11050801 },
    BossIntroFlag { name_cn: "鲜血君王蒙格", defeated_flag: 12050800, seen_intro_flag: 12050801 },
    BossIntroFlag { name_cn: "满月女王蕾娜拉", defeated_flag: 14000800, seen_intro_flag: 14000801 },
    BossIntroFlag { name_cn: "米凯拉的锋刃玛莲妮亚", defeated_flag: 15000800, seen_intro_flag: 15000801 },
    BossIntroFlag { name_cn: "黄金律法拉达冈", defeated_flag: 19000800, seen_intro_flag: 19002500 },
    BossIntroFlag { name_cn: "神兽舞狮", defeated_flag: 20000800, seen_intro_flag: 20000801 },
    BossIntroFlag { name_cn: "约定之王拉塔恩", defeated_flag: 20010800, seen_intro_flag: 20010801 },
    BossIntroFlag { name_cn: "穿刺者梅瑟莫", defeated_flag: 21010800, seen_intro_flag: 21010801 },
    BossIntroFlag { name_cn: "癫火之王梅德拉", defeated_flag: 28000800, seen_intro_flag: 28003811 },
];

#[inline]
pub const fn should_reset_boss_intro(defeated: bool, seen_intro: bool) -> bool {
    !defeated && seen_intro
}

/// Evaluate `BOSS_INTRO_WHITELIST` against arbitrary flag accessors and reset eligible intro flags.
pub fn scan_boss_intro_flags(
    mut get_flag: impl FnMut(u32) -> bool,
    mut on_reset: impl FnMut(&BossIntroFlag),
) -> usize {
    let mut resets = 0;
    for entry in BOSS_INTRO_WHITELIST {
        if should_reset_boss_intro(get_flag(entry.defeated_flag), get_flag(entry.seen_intro_flag)) {
            on_reset(entry);
            resets += 1;
        }
    }
    resets
}

/// Pure settlement for party-protected player hits: preserves Dark Knight's `LivingDead` ->
/// `WalkingDead` state transition before applying `DemoPreset::ImmortalRl150`'s `1 HP` floor.
pub fn settle_protected_hp(
    hp: i32,
    tank_protected: bool,
    demo_immortal: bool,
    tank_clamp: impl FnOnce(i32) -> i32,
) -> i32 {
    let after_tank = if tank_protected { tank_clamp(hp) } else { hp };
    if demo_immortal {
        after_tank.max(1)
    } else {
        after_tank
    }
}

/// Pure `1 HP` lock settlement for non-party jobs (Samurai, Red Mage, VanillaFallback).
#[inline]
pub const fn settle_demo_immortal_hp(current_hp: i32, final_damage: i32) -> i32 {
    if current_hp <= 0 {
        return current_hp;
    }
    let dmg = if final_damage > 0 { final_damage } else { 0 };
    let next = current_hp.saturating_sub(dmg);
    if next < 1 { 1 } else { next }
}

/// Best-effort single backup of `ER0000.ff14_samurai_native.sl2` inside each SteamID subdirectory
/// of `elden_ring_appdata_root` before the first event-flag write in this process.
pub fn backup_isolated_saves_in_root(elden_ring_appdata_root: &Path) -> usize {
    let Ok(entries) = fs::read_dir(elden_ring_appdata_root) else {
        return 0;
    };
    let mut backed_up = 0;
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let save = dir.join(ISOLATED_SAVE_NAME);
        if !save.is_file() {
            continue;
        }
        let backup = dir.join(format!("{ISOLATED_SAVE_NAME}{BACKUP_SUFFIX}"));
        if backup.exists() {
            continue;
        }
        if fs::copy(&save, &backup).is_ok() {
            backed_up += 1;
            logging::log_info(&format!(
                "DemoMode: created safety backup {}",
                backup.display()
            ));
        }
    }
    backed_up
}

static ACTIVE_PRESET: AtomicU8 = AtomicU8::new(0);
static PENDING_REFILL: AtomicBool = AtomicBool::new(false);
static REPLAY_BOSS_INTRO: AtomicBool = AtomicBool::new(false);
static REPLAY_IMMEDIATE: AtomicBool = AtomicBool::new(false);
static SAVE_BACKUP_ATTEMPTED: AtomicBool = AtomicBool::new(false);

static PROGRESSION: Mutex<DemoProgressionController> = Mutex::new(DemoProgressionController {
    preset: DemoPreset::Off,
    saved_before_demo: None,
});
static VITALS_TRACKER: Mutex<DemoVitalsTracker> = Mutex::new(DemoVitalsTracker {
    tracked_addr: 0,
    native: None,
    applied: None,
});
static LAST_REPLAY_POLL: Mutex<Option<Instant>> = Mutex::new(None);

#[inline]
pub fn current_preset() -> DemoPreset {
    DemoPreset::from_u8(ACTIVE_PRESET.load(Ordering::Acquire))
}

#[inline]
pub fn is_active() -> bool {
    current_preset().is_active()
}

#[inline]
pub fn incoming_damage_multiplier() -> f32 {
    current_preset().incoming_damage_mult()
}

#[inline]
pub fn immortal_1hp_enabled() -> bool {
    current_preset().immortal_1hp()
}

#[inline]
pub fn effective_baseline_ar(native_ar: f32) -> f32 {
    let floor = current_preset().min_ar();
    if floor > 0.0 {
        native_ar.max(floor)
    } else {
        native_ar
    }
}

#[inline]
pub fn replay_boss_intro_enabled() -> bool {
    REPLAY_BOSS_INTRO.load(Ordering::Acquire)
}

pub fn set_replay_boss_intro(enabled: bool) {
    let prev = REPLAY_BOSS_INTRO.swap(enabled, Ordering::AcqRel);
    if enabled {
        REPLAY_IMMEDIATE.store(true, Ordering::Release);
    } else {
        REPLAY_IMMEDIATE.store(false, Ordering::Release);
    }
    if prev != enabled {
        logging::log_info(&format!(
            "DemoMode: replay_boss_intro -> {enabled} (whitelist={} bosses)",
            BOSS_INTRO_WHITELIST.len()
        ));
    }
}

/// Switch the active runtime demo preset from the console UI, syncing `unlock_all_skills`,
/// `sim_rl_override`, and `last_build` without persisting to `er_ffxiv_combat.toml`.
pub fn select_preset(
    next: DemoPreset,
    unlock_all_skills: &mut bool,
    sim_rl_override: &mut u32,
    last_build: &mut PlayerBuildSnapshot,
) -> bool {
    let (changed, refill) = PROGRESSION
        .lock()
        .select(next, unlock_all_skills, sim_rl_override);
    if !changed {
        return false;
    }
    ACTIVE_PRESET.store(next as u8, Ordering::Release);
    if refill {
        PENDING_REFILL.store(true, Ordering::Release);
    } else {
        PENDING_REFILL.store(false, Ordering::Release);
    }
    last_build.unlock_all_skills = *unlock_all_skills;
    last_build.sim_rl_override = *sim_rl_override;
    logging::log_info(&format!(
        "DemoMode: preset -> {:?} ({}) | unlock_all={} sim_rl={} min_ar={:.0} dmg_mult={:.2}x immortal_1hp={}",
        next,
        next.label_cn(),
        *unlock_all_skills,
        *sim_rl_override,
        next.min_ar(),
        next.incoming_damage_mult(),
        next.immortal_1hp()
    ));
    true
}

/// Returns `true` while `party::step_roster` needs to step player vitals even if no party job is active.
pub(crate) fn needs_vitals_step() -> bool {
    is_active() || VITALS_TRACKER.lock().has_applied_override()
}

pub(crate) fn on_player_unloaded() {
    VITALS_TRACKER.lock().clear();
}

/// Apply or restore `CSChrDataModule` HP/FP/Stamina floors for the main player on the simulation
/// thread (`ChrIns_PreBehaviorSafe`), right before `party::update_fortify`.
/// Returns `true` if a one-shot vitals refill occurred on this tick.
pub(crate) fn step_player_vitals(
    data_addr: usize,
    data: &mut CSChrDataModule,
    fortify_pair: Option<(i32, i32)>,
) -> bool {
    let preset = current_preset();
    let refill = if preset.is_active() {
        PENDING_REFILL.swap(false, Ordering::AcqRel)
    } else {
        PENDING_REFILL.store(false, Ordering::Release);
        false
    };
    let mut vitals = VitalsState::from_data(data);
    let refilled = VITALS_TRACKER
        .lock()
        .step(data_addr, &mut vitals, preset, fortify_pair, refill);
    vitals.write_to_data(data);
    refilled
}

/// Read live `(hp, max_hp, fp, max_fp, stamina, max_stamina)` from `WorldChrMan::main_player`'s
/// `CSChrDataModule` (100% read-only, full pointer validation).
pub(crate) unsafe fn read_main_player_live_vitals() -> Option<(u32, u32, u32, u32, u32, u32)> {
    let world = WorldChrMan::instance().ok()?;
    let player = safe_opt_owned_ref(ptr::addr_of!(world.main_player))?;
    let mods = safe_owned_ref(ptr::addr_of!(player.chr_ins.modules))?;
    let data_addr = ptr::read_unaligned(ptr::addr_of!(mods.data).cast::<usize>());
    if !is_valid_user_ptr::<CSChrDataModule>(data_addr) {
        return None;
    }
    let data = &*(data_addr as *const CSChrDataModule);
    if data.max_hp <= 0 {
        return None;
    }
    Some((
        data.hp.max(0) as u32,
        data.max_hp.max(0) as u32,
        data.fp.max(0) as u32,
        data.max_fp.max(0) as u32,
        data.stamina.max(0) as u32,
        data.max_stamina.max(0) as u32,
    ))
}

fn backup_isolated_save_once() {
    if SAVE_BACKUP_ATTEMPTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = panic::catch_unwind(|| {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            let root = Path::new(&appdata).join("EldenRing");
            let _ = backup_isolated_saves_in_root(&root);
        }
    });
}

/// Simulation-thread (`ChrIns_PreBehaviorSafe`) throttled scanner resetting `seen_intro_flag`
/// for undefeated whitelisted bosses when `replay_boss_intro` is enabled and the player is loaded.
pub(crate) fn step_boss_intro_replay(has_live_player: bool, now: Instant) {
    if !has_live_player || !REPLAY_BOSS_INTRO.load(Ordering::Acquire) {
        return;
    }
    let immediate = REPLAY_IMMEDIATE.swap(false, Ordering::AcqRel);
    if !immediate {
        let mut last = LAST_REPLAY_POLL.lock();
        if last.is_some_and(|t| now.saturating_duration_since(t) < BOSS_REPLAY_POLL_INTERVAL) {
            return;
        }
        *last = Some(now);
    } else {
        *LAST_REPLAY_POLL.lock() = Some(now);
    }

    let _ = panic::catch_unwind(AssertUnwindSafe(|| unsafe {
        let Ok(flag_man) = CSEventFlagMan::instance_mut() else {
            return;
        };
        let vmf = &mut flag_man.virtual_memory_flag;
        if vmf.flag_blocks.is_null() || vmf.event_flag_holder_count == 0 {
            return;
        }
        for entry in BOSS_INTRO_WHITELIST {
            let defeated = vmf.get_flag(entry.defeated_flag);
            let seen = vmf.get_flag(entry.seen_intro_flag);
            if should_reset_boss_intro(defeated, seen) {
                backup_isolated_save_once();
                vmf.set_flag(entry.seen_intro_flag, false);
                logging::log_info(&format!(
                    "DemoMode BossIntroReplay: reset {} seen_intro_flag={} (defeated_flag={} is false)",
                    entry.name_cn, entry.seen_intro_flag, entry.defeated_flag
                ));
            }
        }
    }));
}

/// Render the compact 1-row 4-preset strip + undefeated-boss intro replay checkbox in the console.
pub fn render_controls(
    ui: &Ui,
    unlock_all_skills: &mut bool,
    sim_rl_override: &mut u32,
    last_build: &mut PlayerBuildSnapshot,
) {
    let active = current_preset();
    ui.text_colored([0.96, 0.84, 0.48, 1.0], "一键演示档位（纯内存·不改存档）");
    for (idx, preset) in DemoPreset::ALL.iter().copied().enumerate() {
        if idx > 0 {
            ui.same_line();
        }
        let is_selected = preset == active;
        let (btn, hov, act) = if is_selected {
            match preset {
                DemoPreset::Off => ([0.26, 0.44, 0.34, 0.98], [0.32, 0.54, 0.42, 1.0], [0.22, 0.38, 0.30, 1.0]),
                DemoPreset::MidGameRl60 => ([0.18, 0.46, 0.72, 0.98], [0.24, 0.56, 0.84, 1.0], [0.14, 0.38, 0.62, 1.0]),
                DemoPreset::EndgameRl150 => ([0.68, 0.44, 0.14, 0.98], [0.80, 0.54, 0.20, 1.0], [0.58, 0.36, 0.10, 1.0]),
                DemoPreset::ImmortalRl150 => ([0.64, 0.18, 0.46, 0.98], [0.76, 0.24, 0.56, 1.0], [0.54, 0.14, 0.38, 1.0]),
            }
        } else {
            ([0.19, 0.20, 0.24, 0.88], [0.28, 0.30, 0.36, 0.95], [0.22, 0.24, 0.29, 0.95])
        };
        let _c1 = ui.push_style_color(StyleColor::Button, btn);
        let _c2 = ui.push_style_color(StyleColor::ButtonHovered, hov);
        let _c3 = ui.push_style_color(StyleColor::ButtonActive, act);
        let label = format!("{}##w14p_preset_{}", preset.label_cn(), idx);
        if ui.small_button(&label) {
            select_preset(preset, unlock_all_skills, sim_rl_override, last_build);
        }
    }

    let mut replay = replay_boss_intro_enabled();
    if ui.checkbox("重复播放未击败 BOSS 登场动画##w14p_boss_intro", &mut replay) {
        set_replay_boss_intro(replay);
    }
    ui.text_disabled("（未死Boss每次坐赐福/死亡/传送重进必重播开场；P2过场原生必播）");
    ui.separator();
}

#[cfg(test)]
#[path = "demo_mode_tests.rs"]
mod tests;
