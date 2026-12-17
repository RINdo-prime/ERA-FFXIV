//! Gate d: Zero-MinHook Third Eye (心眼) 4s hit-mitigation & +10 Kenki proc bridge.
//!
//! Runs strictly on the simulation thread inside `damage_bridge`'s single-threaded
//! `CSTaskGroupIndex::ChrIns_PreBehaviorSafe` barrier:
//! - Monitors player HP drop (`prev_hp - cur_hp > 0`) while `third_eye_remaining > 0.0`.
//! - Double-filters against false triggers (falls, poison/rot ticks, self-damage) by validating:
//!   1. `PlayerIns::chr_ins.last_hit_by` resolves to a valid hostile enemy (`is_handle_hostile_enemy`),
//!   2. player is not currently falling (`!physics.is_falling`),
//!   3. excludes small pure poison/rot ticks when no enemy hit reaction occurred.
//! - On the first valid hostile hit during one Third Eye window:
//!   - Applies 10% mitigation by restoring `ceil(hp_drop * 0.10)` HP (clamped to `max_hp`) in-place
//!     inside the safe barrier (single-proc per Third Eye cast — never double-procs!).
//!   - Signals `overlay.rs` to invoke `SamuraiStateMachine::trigger_third_eye_proc()` (+10 Kenki).

use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use eldenring::cs::{GameDataMan, WorldChrMan};
use fromsoftware_shared::FromStatic;
use parking_lot::Mutex;

use er_ffxiv_core::combat::combat_pacing::{self, ActiveJobMitigation};
use er_ffxiv_core::combat::damage_bridge;
use er_ffxiv_core::combat::target::{safe_opt_owned_mut, safe_owned_mut, safe_owned_ref};
use er_ffxiv_core::combat::world_scan;
use er_ffxiv_core::logging;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThirdEyeSample {
    pub third_eye_active: bool,
    pub cur_hp: i32,
    pub max_hp: i32,
    pub last_hit_by_hostile: bool,
    pub is_falling: bool,
    pub poison_or_rot_active: bool,
    pub has_hit_reaction: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThirdEyeProcEvent {
    pub damage_taken: i32,
    pub mitigated_hp: i32,
    pub restored_hp: i32,
}

/// Pure, deterministic Third Eye hit monitor (100% unit-testable offline).
#[derive(Debug, Default)]
pub struct ThirdEyeMonitor {
    was_active: bool,
    armed: bool,
    prev_hp: Option<i32>,
}

impl ThirdEyeMonitor {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.was_active = false;
        self.armed = false;
        self.prev_hp = None;
    }

    pub fn step(&mut self, sample: ThirdEyeSample) -> Option<ThirdEyeProcEvent> {
        // Arm strictly once on the rising edge of each Third Eye cast
        if sample.third_eye_active && !self.was_active {
            self.armed = true;
        } else if !sample.third_eye_active {
            self.armed = false;
        }
        self.was_active = sample.third_eye_active;

        let prev = self.prev_hp;
        self.prev_hp = Some(sample.cur_hp);

        if !sample.third_eye_active || !self.armed || sample.cur_hp <= 0 || sample.max_hp <= 0 {
            return None;
        }
        let prev_hp = prev?;
        let hp_drop = prev_hp - sample.cur_hp;
        if hp_drop <= 0 {
            return None;
        }

        // Strict non-hostile source exclusion (falls, self-damage, poison/rot ticks without enemy hit).
        if sample.is_falling {
            return None;
        }
        if sample.poison_or_rot_active && !sample.has_hit_reaction && hp_drop <= 25 {
            return None;
        }
        // Require either a resolved hostile `last_hit_by` enemy OR an active combat hit reaction
        // (covers enemy AoEs/projectiles that update `last_hit_by` 1 frame late while still blocking
        // falls, poison ticks, and unprovoked self-damage).
        if !sample.last_hit_by_hostile && !sample.has_hit_reaction {
            return None;
        }

        // Valid hostile hit during Third Eye 4s window: grant 10% mitigation and disarm immediately!
        let heal = ((hp_drop as f32) * 0.10).ceil().max(1.0) as i32;
        let restored_hp = (sample.cur_hp + heal).min(sample.max_hp);
        let mitigated_hp = (restored_hp - sample.cur_hp).max(0);
        self.armed = false;
        // Update prev_hp to restored_hp so next frame doesn't see a spurious delta
        self.prev_hp = Some(restored_hp);

        Some(ThirdEyeProcEvent {
            damage_taken: hp_drop,
            mitigated_hp,
            restored_hp,
        })
    }
}

static WINDOW_ACTIVE: AtomicBool = AtomicBool::new(false);
static TENGENTSU_UPGRADED: AtomicBool = AtomicBool::new(true);
static TOTAL_PROCS: AtomicU64 = AtomicU64::new(0);
static MONITOR: Mutex<ThirdEyeMonitor> = Mutex::new(ThirdEyeMonitor {
    was_active: false,
    armed: false,
    prev_hp: None,
});
static PENDING_PROC: Mutex<Option<ThirdEyeProcEvent>> = Mutex::new(None);

/// Sync the live `SamuraiStateMachine::third_eye_active()` flag to the simulation-thread monitor.
pub fn set_window_active(active: bool) {
    WINDOW_ACTIVE.store(active, Ordering::Release);
}

/// Sync whether `Third Eye (7498)` is upgraded to 7.0 `Tengentsu / 天眼通 (36962)`.
pub fn set_tengentsu_upgraded(upgraded: bool) {
    TENGENTSU_UPGRADED.store(upgraded, Ordering::Release);
}

#[inline]
pub fn active_label() -> &'static str {
    if TENGENTSU_UPGRADED.load(Ordering::Acquire) {
        "天眼通"
    } else {
        "心眼"
    }
}

/// Consume the latest Third Eye proc event (if any) on `overlay.rs::before_render` to award +10 Kenki.
pub fn take_pending_proc() -> Option<ThirdEyeProcEvent> {
    PENDING_PROC.lock().take()
}

pub fn total_procs() -> u64 {
    TOTAL_PROCS.load(Ordering::Relaxed)
}

/// Cross-job pre-hit mitigation peek callback (`W06e` Gate c):
/// exposes active Third Eye (`心眼`, 10% mitigation = `0.90x`) directly to `combat_pacing`'s
/// `ApplyAttackImpl` settlement so mitigation applies BEFORE HP deduction & death check
/// (zero lethal bypass, zero post-hit fake heal, works cleanly on poise-resisted light hits).
fn peek_pre_hit_mitigation() -> Option<ActiveJobMitigation> {
    if WINDOW_ACTIVE.load(Ordering::Acquire) {
        Some(ActiveJobMitigation {
            label: active_label(),
            damage_mult: 0.90,
        })
    } else {
        None
    }
}

/// Cross-job pre-hit mitigation commit callback (`W06e` Gate c):
/// disarms Third Eye atomically on the first damaging hostile hit and queues +10 Kenki.
fn commit_pre_hit_mitigation(final_damage_taken: i32, mitigated_hp: i32) {
    if WINDOW_ACTIVE
        .compare_exchange(true, false, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        TOTAL_PROCS.fetch_add(1, Ordering::Relaxed);
        *PENDING_PROC.lock() = Some(ThirdEyeProcEvent {
            damage_taken: final_damage_taken,
            mitigated_hp,
            restored_hp: 0,
        });
        logging::log_info(&format!(
            "ThirdEye PROC (pre-hit ApplyAttackImpl): settled_dmg={} mitigated={}HP -> +10 Kenki queued (0 fake heal)",
            final_damage_taken, mitigated_hp
        ));
    }
}

/// Install both the `W06e` pre-hit mitigation hook AND the zero-MinHook safe-frame fallback
/// (used automatically whenever `combat_pacing` is in `VanillaSouls` passthrough or unhooked).
pub fn install_safe_frame_hook() {
    combat_pacing::register_job_mitigation_hooks(
        peek_pre_hit_mitigation,
        commit_pre_hit_mitigation,
    );
    damage_bridge::register_safe_tick_hook(step_third_eye_safe_frame);
}

fn step_third_eye_safe_frame() {
    // When `W06e` pre-hit `ApplyAttackImpl` settlement is live, Third Eye is already mitigated
    // cleanly pre-HP-deduction — keep the fallback monitor reset so it never double-procs or
    // writes post-hit HP!
    if combat_pacing::is_pre_hit_settlement_active() {
        MONITOR.lock().reset();
        return;
    }

    let active = WINDOW_ACTIVE.load(Ordering::Acquire);

    unsafe {
        let Ok(world) = WorldChrMan::instance_mut() else {
            MONITOR.lock().reset();
            return;
        };
        let Some(player) = safe_opt_owned_mut(ptr::addr_of_mut!(world.main_player)) else {
            MONITOR.lock().reset();
            return;
        };
        let last_hit_by = player.chr_ins.last_hit_by;
        let Some(modules) = safe_owned_mut(ptr::addr_of_mut!(player.chr_ins.modules)) else {
            return;
        };

        let is_falling = safe_owned_ref(ptr::addr_of!(modules.physics))
            .map(|ph| ph.is_falling)
            .unwrap_or(false);
        let mut has_hit_reaction = safe_owned_ref(ptr::addr_of!(modules.action_flag))
            .map(|af| af.damage_level > 0)
            .unwrap_or(false);
        if !has_hit_reaction {
            if let Some(time_act) = safe_owned_ref(ptr::addr_of!(modules.time_act)) {
                let idx = (time_act.read_idx as usize).min(time_act.anim_queue.len() - 1);
                let cur_anim_id = time_act.anim_queue[idx].anim_id;
                if er_ffxiv_core::game_state::is_hit_stagger_anim(cur_anim_id) {
                    has_hit_reaction = true;
                }
            }
        }

        let poison_or_rot_active = GameDataMan::instance()
            .ok()
            .and_then(|gdm| safe_owned_ref(ptr::addr_of!(gdm.main_player_game_data)))
            .map(|pgd| pgd.proc_status_timers[0] > 0.0 || pgd.proc_status_timers[1] > 0.0)
            .unwrap_or(false);

        let Some(data_mod) = safe_owned_mut(ptr::addr_of_mut!(modules.data)) else {
            return;
        };
        let cur_hp = data_mod.hp;
        let max_hp = data_mod.max_hp;

        // Only resolve `last_hit_by` when Third Eye is actually active (zero overhead on idle frames).
        let last_hit_by_hostile = if active {
            world_scan::is_handle_hostile_enemy(last_hit_by)
        } else {
            false
        };

        let sample = ThirdEyeSample {
            third_eye_active: active,
            cur_hp,
            max_hp,
            last_hit_by_hostile,
            is_falling,
            poison_or_rot_active,
            has_hit_reaction,
        };

        let (maybe_proc, prev_hp_snap) = {
            let mut guard = MONITOR.lock();
            let prev = guard.prev_hp;
            let res = guard.step(sample);
            (res, prev)
        };
        if let Some(ev) = maybe_proc {
            data_mod.hp = ev.restored_hp;
            WINDOW_ACTIVE.store(false, Ordering::Release);
            TOTAL_PROCS.fetch_add(1, Ordering::Relaxed);
            *PENDING_PROC.lock() = Some(ev);
            logging::log_info(&format!(
                "ThirdEye PROC (zero-MinHook safe barrier): dmg_taken={} mitigated=+{}HP ({}->{}/{}) hostile={} hit_react={} -> +10 Kenki queued",
                ev.damage_taken,
                ev.mitigated_hp,
                cur_hp,
                ev.restored_hp,
                max_hp,
                last_hit_by_hostile,
                has_hit_reaction
            ));
        } else if active {
            if let Some(prev_hp) = prev_hp_snap {
                if prev_hp - cur_hp > 0 {
                    logging::log_info(&format!(
                        "ThirdEye HP drop ignored: drop={} hostile={} hit_react={} fall={} poison={} last_hit_by=(c={},idx={})",
                        prev_hp - cur_hp,
                        last_hit_by_hostile,
                        has_hit_reaction,
                        is_falling,
                        poison_or_rot_active,
                        last_hit_by.selector.container(),
                        last_hit_by.selector.index(),
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn third_eye_procs_once_on_hostile_hit_and_rejects_falls_poison_and_double_proc() {
        let mut mon = ThirdEyeMonitor::new();

        // Baseline idle frame (HP=1000)
        assert!(mon
            .step(ThirdEyeSample {
                third_eye_active: false,
                cur_hp: 1000,
                max_hp: 1000,
                last_hit_by_hostile: false,
                is_falling: false,
                poison_or_rot_active: false,
                has_hit_reaction: false,
            })
            .is_none());

        // Activate Third Eye (4s window)
        assert!(mon
            .step(ThirdEyeSample {
                third_eye_active: true,
                cur_hp: 1000,
                max_hp: 1000,
                last_hit_by_hostile: false,
                is_falling: false,
                poison_or_rot_active: false,
                has_hit_reaction: false,
            })
            .is_none());

        // 1. Fall damage -> rejected even if last_hit_by_hostile were stale!
        assert!(mon
            .step(ThirdEyeSample {
                third_eye_active: true,
                cur_hp: 900,
                max_hp: 1000,
                last_hit_by_hostile: true,
                is_falling: true,
                poison_or_rot_active: false,
                has_hit_reaction: false,
            })
            .is_none());

        // 2. Small poison tick without hit reaction -> rejected!
        assert!(mon
            .step(ThirdEyeSample {
                third_eye_active: true,
                cur_hp: 890,
                max_hp: 1000,
                last_hit_by_hostile: true,
                is_falling: false,
                poison_or_rot_active: true,
                has_hit_reaction: false,
            })
            .is_none());

        // 3. Genuine hostile strike (-150 HP) -> procs ONCE with +15 HP (10% mitigation)!
        let ev = mon
            .step(ThirdEyeSample {
                third_eye_active: true,
                cur_hp: 740,
                max_hp: 1000,
                last_hit_by_hostile: true,
                is_falling: false,
                poison_or_rot_active: false,
                has_hit_reaction: true,
            })
            .expect("hostile hit during Third Eye must proc");
        assert_eq!(ev.damage_taken, 150);
        assert_eq!(ev.mitigated_hp, 15);
        assert_eq!(ev.restored_hp, 755);

        // 4. Second hostile hit in same window -> MUST NOT double-proc!
        assert!(mon
            .step(ThirdEyeSample {
                third_eye_active: true,
                cur_hp: 600,
                max_hp: 1000,
                last_hit_by_hostile: true,
                is_falling: false,
                poison_or_rot_active: false,
                has_hit_reaction: true,
            })
            .is_none());
    }
}
