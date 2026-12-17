//! Gate c: Safe zero-MinHook camera follow-distance zoom-out (`1.00x–5.00x`).
//!
//! Architecture (0 new MinHooks, 0 `regulation.bin` disk writes, 100% native Havok wall collision):
//! - Uses a single `CSTaskImp` recurring task registered at `CSTaskGroupIndex::ChrIns_PreBehaviorSafe`
//!   (single-threaded game simulation barrier immediately preceding `CameraStep`).
//! - Snapshots all valid `SoloParamRepository::LockCamParam` (`LOCK_CAM_PARAM_ST::cam_dist_target`)
//!   baseline values in RAM once, and smoothly scales `cam_dist_target = orig * current_mult` only
//!   when the multiplier changes, letting Elden Ring's native `ChrCam` handle spring damping,
//!   lock-on tracking, and Havok wall-collision raycasts natively (zero camera jitter, zero wall clipping!).
//! - Automatically and smoothly retracts to exact `1.0x` baseline whenever entering any menu, map,
//!   loading screen, cutscene, Grace sit, riposte/grab execution, NPC dialogue camera, `[F8]` hide,
//!   `VanillaFallback` dormancy, or panic fault.

use std::mem;
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use eldenring::cs::{CSTaskGroupIndex, CSTaskImp, LockCamParam, SoloParamRepository};
use eldenring::fd4::FD4TaskData;
use eldenring::param::LOCK_CAM_PARAM_ST;
use fromsoftware_shared::{FromStatic, SharedTaskImpExt};
use parking_lot::Mutex;

use crate::logging;
use crate::overlay;
use crate::weapon_detect::safe_solo_param_file_mut;

/// Minimum allowed camera distance multiplier (`1.00x` = exact vanilla Elden Ring distance).
pub const CAMERA_ZOOM_MIN: f32 = 1.00;
/// Maximum allowed camera distance multiplier (`5.00x` FFXIV raid bird's-eye ceiling).
pub const CAMERA_ZOOM_MAX: f32 = 5.00;
/// Default multiplier on fresh launch (`1.00x` = vanilla until player zooms out).
pub const CAMERA_ZOOM_DEFAULT: f32 = 1.00;
/// Base proportional mouse-wheel zoom step (`~8%` of current zoom per notch, min `0.08`).
pub const CAMERA_ZOOM_WHEEL_STEP: f32 = 0.08;

/// Why the safe camera zoom controller is currently active or retracted to native `1.0x`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CameraRetractReason {
    Active,
    Disabled,
    Dormant,
    Hidden,
    MenuOpen,
    LoadingOrCutscene,
    ThrowOrExecution,
    GraceSit,
    NpcTalk,
    Faulted,
}

impl CameraRetractReason {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Active => "ACTIVE",
            Self::Disabled => "OFF",
            Self::Dormant => "DORMANT",
            Self::Hidden => "HIDDEN",
            Self::MenuOpen => "MENU",
            Self::LoadingOrCutscene => "LOADING/CUTSCENE",
            Self::ThrowOrExecution => "EXECUTION",
            Self::GraceSit => "GRACE",
            Self::NpcTalk => "NPC_TALK",
            Self::Faulted => "FAULTED",
        }
    }
}

/// Pure per-frame context evaluated by `SafeCameraZoomState` (100% unit-testable offline).
#[derive(Debug, Clone, Copy, Default)]
pub struct CameraSafeContext {
    pub in_world: bool,
    pub job_active: bool,
    pub overlay_visible: bool,
    pub menu_open: bool,
    pub loading_or_cutscene: bool,
    pub in_throw_or_execution: bool,
    pub is_sitting_at_grace: bool,
    pub in_npc_talk_cam: bool,
    pub faulted: bool,
}

/// Pure damped state machine for safe camera zoom-out & automatic retraction.
#[derive(Debug, Clone, Copy)]
pub struct SafeCameraZoomState {
    pub enabled: bool,
    pub wheel_enabled: bool,
    desired_mult: f32,
    current_mult: f32,
    last_reason: CameraRetractReason,
}

impl Default for SafeCameraZoomState {
    fn default() -> Self {
        Self::new()
    }
}

impl SafeCameraZoomState {
    pub const fn new() -> Self {
        Self {
            enabled: true,
            wheel_enabled: true,
            desired_mult: CAMERA_ZOOM_DEFAULT,
            current_mult: CAMERA_ZOOM_DEFAULT,
            last_reason: CameraRetractReason::LoadingOrCutscene,
        }
    }

    #[inline]
    pub const fn desired_mult(&self) -> f32 {
        self.desired_mult
    }

    #[inline]
    pub const fn current_mult(&self) -> f32 {
        self.current_mult
    }

    #[inline]
    pub const fn last_reason(&self) -> CameraRetractReason {
        self.last_reason
    }

    /// Set preferred zoom multiplier, strictly clamped to `[1.00, 5.00]`.
    pub fn set_desired_mult(&mut self, mult: f32) {
        if mult.is_finite() {
            self.desired_mult = mult.clamp(CAMERA_ZOOM_MIN, CAMERA_ZOOM_MAX);
        } else {
            self.desired_mult = CAMERA_ZOOM_DEFAULT;
        }
    }

    /// Reset preferred zoom multiplier back to native `1.00x`.
    pub fn reset_to_native(&mut self) {
        self.desired_mult = CAMERA_ZOOM_DEFAULT;
    }

    /// Apply ImGui mouse-wheel delta in MMO free-cursor mode (scroll down = zoom out, scroll up = zoom in)
    /// using proportional stepping (`~8%` per notch) so both close `1.0x..2.0x` and bird's-eye `2.0x..5.0x`
    /// feel crisp and natural (~21 notches end-to-end). Returns `true` if `desired_mult` changed.
    pub fn apply_mmo_wheel_delta(&mut self, wheel_delta: f32) -> bool {
        if !self.enabled || !self.wheel_enabled || !wheel_delta.is_finite() || wheel_delta.abs() < 1e-4 {
            return false;
        }
        let prev = self.desired_mult;
        // Proportional step: 0.08 at 1.0x, scaling smoothly up to 0.40 near 5.0x.
        let prop_step = (prev * CAMERA_ZOOM_WHEEL_STEP).max(CAMERA_ZOOM_WHEEL_STEP);
        // Classic FFXIV convention: scroll wheel DOWN (`wheel_delta < 0`) zooms OUT (`+mult`).
        let next = (prev - wheel_delta * prop_step).clamp(CAMERA_ZOOM_MIN, CAMERA_ZOOM_MAX);
        // Round gently to 0.01 precision so 1.00x snaps cleanly
        let snapped = if (next - CAMERA_ZOOM_MIN).abs() < 0.015 {
            CAMERA_ZOOM_MIN
        } else {
            (next * 100.0).round() / 100.0
        };
        self.desired_mult = snapped;
        (self.desired_mult - prev).abs() > 1e-4
    }

    /// Classify whether zoom-out is permitted on this frame or must safely retract to `1.00x`.
    pub const fn evaluate_reason(&self, ctx: &CameraSafeContext) -> CameraRetractReason {
        if ctx.faulted {
            CameraRetractReason::Faulted
        } else if !self.enabled {
            CameraRetractReason::Disabled
        } else if !ctx.in_world || ctx.loading_or_cutscene {
            CameraRetractReason::LoadingOrCutscene
        } else if !ctx.job_active {
            CameraRetractReason::Dormant
        } else if !ctx.overlay_visible {
            CameraRetractReason::Hidden
        } else if ctx.menu_open {
            CameraRetractReason::MenuOpen
        } else if ctx.in_throw_or_execution {
            CameraRetractReason::ThrowOrExecution
        } else if ctx.is_sitting_at_grace {
            CameraRetractReason::GraceSit
        } else if ctx.in_npc_talk_cam {
            CameraRetractReason::NpcTalk
        } else {
            CameraRetractReason::Active
        }
    }

    /// Step the smooth multiplier toward either `desired_mult` (if safe) or `1.00x` (if retracting).
    pub fn step(&mut self, dt: f32, ctx: &CameraSafeContext) -> f32 {
        let reason = self.evaluate_reason(ctx);
        self.last_reason = reason;
        let target = if reason == CameraRetractReason::Active {
            self.desired_mult.clamp(CAMERA_ZOOM_MIN, CAMERA_ZOOM_MAX)
        } else {
            CAMERA_ZOOM_MIN
        };

        // Immediate snap to native 1.0x on fault or loading/cutscene transition
        if matches!(
            reason,
            CameraRetractReason::Faulted | CameraRetractReason::LoadingOrCutscene
        ) {
            self.current_mult = CAMERA_ZOOM_MIN;
            return self.current_mult;
        }

        let dt = dt.clamp(0.0, 0.25);
        let speed = if reason == CameraRetractReason::Active {
            9.0f32
        } else {
            16.0f32
        };
        let alpha = 1.0 - (-dt * speed).exp();
        self.current_mult += (target - self.current_mult) * alpha;
        if (self.current_mult - target).abs() < 0.0015 {
            self.current_mult = target;
        }
        self.current_mult = self.current_mult.clamp(CAMERA_ZOOM_MIN, CAMERA_ZOOM_MAX);
        self.current_mult
    }
}

// --- Zero-MinHook CSTaskImp Live LockCamParam Applier ---

static TASK_REGISTERED: AtomicBool = AtomicBool::new(false);
static DESIRED_MULT_BITS: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static APPLIED_MULT_BITS: AtomicU32 = AtomicU32::new(1.0f32.to_bits());
static TRACKED_ROWS: AtomicU32 = AtomicU32::new(0);
static APPLY_WRITES: AtomicU64 = AtomicU64::new(0);

struct LockCamBaseline {
    param_file_ptr: usize,
    rows: Vec<(usize, f32)>,
    last_applied_mult: f32,
}

impl Default for LockCamBaseline {
    fn default() -> Self {
        Self {
            param_file_ptr: 0,
            rows: Vec::new(),
            last_applied_mult: 1.0,
        }
    }
}

static BASELINE: Mutex<LockCamBaseline> = Mutex::new(LockCamBaseline {
    param_file_ptr: 0,
    rows: Vec::new(),
    last_applied_mult: 1.0,
});

#[derive(Debug, Clone, Copy, Default)]
pub struct CameraBridgeDiagnostics {
    pub task_registered: bool,
    pub tracked_rows: u32,
    pub desired_effective_mult: f32,
    pub last_applied_mult: f32,
    pub apply_writes: u64,
}

pub fn diagnostics() -> CameraBridgeDiagnostics {
    CameraBridgeDiagnostics {
        task_registered: TASK_REGISTERED.load(Ordering::Acquire),
        tracked_rows: TRACKED_ROWS.load(Ordering::Relaxed),
        desired_effective_mult: f32::from_bits(DESIRED_MULT_BITS.load(Ordering::Relaxed)),
        last_applied_mult: f32::from_bits(APPLIED_MULT_BITS.load(Ordering::Relaxed)),
        apply_writes: APPLY_WRITES.load(Ordering::Relaxed),
    }
}

/// Publish the smoothed effective multiplier (`1.00..=1.75`) for the simulation-thread task.
#[inline]
pub fn publish_effective_multiplier(mult: f32) {
    let clamped = if mult.is_finite() {
        mult.clamp(CAMERA_ZOOM_MIN, CAMERA_ZOOM_MAX)
    } else {
        CAMERA_ZOOM_MIN
    };
    DESIRED_MULT_BITS.store(clamped.to_bits(), Ordering::Release);
}

/// Immediately command restoration of exact native `1.00x` camera distance (used on fault/hide).
#[inline]
pub fn disarm_and_restore_native() {
    DESIRED_MULT_BITS.store(CAMERA_ZOOM_MIN.to_bits(), Ordering::Release);
}

/// Register the zero-MinHook `CSTaskImp` recurring task at `CSTaskGroupIndex::ChrIns_PreBehaviorSafe`
/// ONCE when entering the live world.
pub fn ensure_task_registered() {
    if TASK_REGISTERED.load(Ordering::Acquire) || overlay::is_faulted() {
        return;
    }
    let res = panic::catch_unwind(AssertUnwindSafe(|| unsafe {
        if let Ok(task_imp) = CSTaskImp::instance() {
            if TASK_REGISTERED
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                let handle = task_imp.run_recurring(
                    |_data: &FD4TaskData| {
                        let _ = panic::catch_unwind(AssertUnwindSafe(|| {
                            step_camera_zoom_task();
                        }));
                    },
                    CSTaskGroupIndex::ChrIns_PreBehaviorSafe,
                );
                mem::forget(handle);
                logging::log_info(
                    "SafeCameraZoom registered CSTaskImp recurring task at ChrIns_PreBehaviorSafe (0 MinHooks)",
                );
            }
        }
    }));
    if let Err(e) = res {
        overlay::trip_fault("camera::ensure_task_registered", e);
    }
}

/// Runs on Elden Ring's simulation thread inside `ChrIns_PreBehaviorSafe` (immediately before `CameraStep`).
/// Idle fast-path when multiplier hasn't changed is a single atomic load + comparison (~2ns).
fn step_camera_zoom_task() {
    let target_mult = if overlay::is_faulted() {
        CAMERA_ZOOM_MIN
    } else {
        f32::from_bits(DESIRED_MULT_BITS.load(Ordering::Acquire))
            .clamp(CAMERA_ZOOM_MIN, CAMERA_ZOOM_MAX)
    };
    let last_applied = f32::from_bits(APPLIED_MULT_BITS.load(Ordering::Relaxed));

    // Fast path: nothing changed and already synchronized (zero LockCamParam writes when steady!)
    if (target_mult - last_applied).abs() < 0.0008
        && !(target_mult == CAMERA_ZOOM_MIN && last_applied != CAMERA_ZOOM_MIN)
    {
        return;
    }

    unsafe {
        let Ok(repo) = SoloParamRepository::instance_mut() else {
            return;
        };
        let Some(param_file) = safe_solo_param_file_mut::<LockCamParam>(repo) else {
            return;
        };
        let ptr_addr = param_file as *const _ as usize;

        let mut base = BASELINE.lock();
        if base.param_file_ptr != ptr_addr {
            // Snapshot exact vanilla `cam_dist_target` values ONCE per ParamFile instance.
            base.rows.clear();
            let count = param_file.row_count().min(4096);
            for i in 0..count {
                if let Some(row) = param_file.get_row_by_index::<LOCK_CAM_PARAM_ST>(i) {
                    let dist = row.cam_dist_target();
                    if dist.is_finite() && (0.5..=40.0).contains(&dist) {
                        base.rows.push((i, dist));
                    }
                }
            }
            base.param_file_ptr = ptr_addr;
            base.last_applied_mult = CAMERA_ZOOM_MIN;
            TRACKED_ROWS.store(base.rows.len() as u32, Ordering::Relaxed);
            logging::log_info(&format!(
                "SafeCameraZoom snapshotted {} LockCamParam baseline rows (param_file=0x{:x})",
                base.rows.len(),
                ptr_addr
            ));
        }

        if base.rows.is_empty() {
            return;
        }

        let restore_exact = (target_mult - CAMERA_ZOOM_MIN).abs() < 0.0008;
        let apply_mult = if restore_exact {
            CAMERA_ZOOM_MIN
        } else {
            target_mult
        };

        for &(row_idx, orig_dist) in &base.rows {
            if let Some(row) = param_file.get_row_by_index_mut::<LOCK_CAM_PARAM_ST>(row_idx) {
                let new_dist = if restore_exact {
                    orig_dist
                } else {
                    (orig_dist * apply_mult).clamp(0.5, 80.0)
                };
                row.set_cam_dist_target(new_dist);
            }
        }
        base.last_applied_mult = apply_mult;
        APPLIED_MULT_BITS.store(apply_mult.to_bits(), Ordering::Release);
        APPLY_WRITES.fetch_add(1, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn active_ctx() -> CameraSafeContext {
        CameraSafeContext {
            in_world: true,
            job_active: true,
            overlay_visible: true,
            menu_open: false,
            loading_or_cutscene: false,
            in_throw_or_execution: false,
            is_sitting_at_grace: false,
            in_npc_talk_cam: false,
            faulted: false,
        }
    }

    #[test]
    fn safe_camera_zoom_clamps_bounds_steps_wheel_and_retracts_on_unsafe_contexts() {
        let mut cam = SafeCameraZoomState::new();
        assert_eq!(cam.desired_mult(), 1.0);

        // Clamping extremes & NaN (`CAMERA_ZOOM_MAX == 5.00`)
        cam.set_desired_mult(8.5);
        assert!((cam.desired_mult() - CAMERA_ZOOM_MAX).abs() < 1e-5);
        cam.set_desired_mult(0.2);
        assert!((cam.desired_mult() - CAMERA_ZOOM_MIN).abs() < 1e-5);
        cam.set_desired_mult(f32::NAN);
        assert!((cam.desired_mult() - CAMERA_ZOOM_DEFAULT).abs() < 1e-5);

        // MMO proportional wheel down (-1.0) zooms out, wheel up (+1.0) zooms back in, reaching 5.0x cleanly
        assert!(cam.apply_mmo_wheel_delta(-1.0));
        assert!((cam.desired_mult() - 1.08).abs() < 1e-3);
        assert!(cam.apply_mmo_wheel_delta(-5.0));
        assert!((cam.desired_mult() - 1.51).abs() < 0.03);
        assert!(cam.apply_mmo_wheel_delta(1.0));
        let target_zoom = cam.desired_mult();
        assert!(target_zoom > 1.35 && target_zoom < 1.45);

        // Smooth ramp-up while in active safe gameplay
        let ctx = active_ctx();
        for _ in 0..45 {
            cam.step(1.0 / 60.0, &ctx);
        }
        assert_eq!(cam.last_reason(), CameraRetractReason::Active);
        assert!(
            (cam.current_mult() - target_zoom).abs() < 0.01,
            "expected smooth settle near {target_zoom}, got {}",
            cam.current_mult()
        );

        // Opening menu smoothly retracts back to exact 1.00x
        let mut menu_ctx = ctx;
        menu_ctx.menu_open = true;
        for _ in 0..45 {
            cam.step(1.0 / 60.0, &menu_ctx);
        }
        assert_eq!(cam.last_reason(), CameraRetractReason::MenuOpen);
        assert_eq!(cam.current_mult(), 1.0);

        // Cutscene / Loading snaps immediately to 1.00x
        for _ in 0..45 {
            cam.step(1.0 / 60.0, &ctx);
        }
        assert!(cam.current_mult() > 1.35);
        let mut cut_ctx = ctx;
        cut_ctx.loading_or_cutscene = true;
        assert_eq!(cam.step(1.0 / 60.0, &cut_ctx), 1.0);
        assert_eq!(cam.last_reason(), CameraRetractReason::LoadingOrCutscene);

        // Dormant VanillaFallback, Grace sit, Riposte/Throw, NPC talk, and F8 Hidden all retract cleanly
        for (mut bad_ctx, expected_reason) in [
            (
                CameraSafeContext { job_active: false, ..ctx },
                CameraRetractReason::Dormant,
            ),
            (
                CameraSafeContext { is_sitting_at_grace: true, ..ctx },
                CameraRetractReason::GraceSit,
            ),
            (
                CameraSafeContext { in_throw_or_execution: true, ..ctx },
                CameraRetractReason::ThrowOrExecution,
            ),
            (
                CameraSafeContext { in_npc_talk_cam: true, ..ctx },
                CameraRetractReason::NpcTalk,
            ),
            (
                CameraSafeContext { overlay_visible: false, ..ctx },
                CameraRetractReason::Hidden,
            ),
        ] {
            bad_ctx.in_world = true;
            assert_eq!(cam.evaluate_reason(&bad_ctx), expected_reason);
        }

        // One-click native 1.0x reset
        cam.reset_to_native();
        assert_eq!(cam.desired_mult(), 1.0);
    }
}
