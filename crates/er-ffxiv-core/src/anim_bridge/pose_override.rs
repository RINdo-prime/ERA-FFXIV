//! W09d · Multi-Job Auto-Pose Runtime (`ChrIns_PreBehaviorSafe`, 0 new hooks).
//!
//! Resolves the local player's active `hkbBehaviorGraph` (`c0000.hkb` / `Root`), maps all 8
//! `FFXIV_Samurai*` Havok variables dynamically via `name -> externalId -> instanceSlot`,
//! validates declared Havok types (`INT16` / `INT32`) and bounds, and writes verified 32-bit
//! words into `variableValueSet` with readback confirmation for 3-state live hot-swap
//! (`Vanilla <-> Samurai <-> RedMage`).
//!
//! - Silently marks unsupported graphs (e.g. W09b stable profile) with zero errors/log spam.
//! - Reverts cleanly to native Elden Ring anim IDs for non-supported weapons, bare hands,
//!   left-hand 2H, mounted/mounting/unreadable ride state, or when `[F10]` toggle is off.
//! - Applies an anti-mid-run rescan gate (defers up to 300 ms while any of the 12 RunFront /
//!   DashFront CMSG nodes is active, then commits immediately on settle or timeout).
//! - Never writes through cached pointers after graph/player identity invalidation.

use std::ffi::c_void;
use std::mem::{offset_of, size_of, MaybeUninit};
use std::panic::{self, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

use eldenring::cs::{
    CSChrBehaviorModule, CSChrRideModule, CSRideNode, ChrIns, ChrInsModuleContainer, ChrType,
    FieldInsHandle, FieldInsType, GameDataMan, PlayerIns, WorldChrMan,
};
use fromsoftware_shared::FromStatic;
use parking_lot::Mutex;
use windows::Win32::System::Threading::GetCurrentProcess;

use crate::logging;
use crate::weapon_detect::{self, PredictedJob, RawWeaponSample};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn ReadProcessMemory(
        process: *mut c_void,
        address: *const c_void,
        buffer: *mut c_void,
        len: usize,
        read_len: *mut usize,
    ) -> i32;

    fn WriteProcessMemory(
        process: *mut c_void,
        address: *mut c_void,
        buffer: *const c_void,
        len: usize,
        written_len: *mut usize,
    ) -> i32;
}

// Verified Elden Ring 1.16 (`eldenring.exe` SHA-256 `f9118fea...`) RVAs & RTTI vtables.
const HKB_MANAGER: usize = 0x3d7cbc8;
const HKB_WORLD_OWNER: usize = 0x3d7c358;
const CHARACTER_VTABLE: usize = 0x2d3fcf0;
const GRAPH_VTABLE: usize = 0x2d15fa0;
const VALUES_VTABLE: usize = 0x2d15f60;
const CMSG_VTABLE: usize = 0x2f016e0;

pub(crate) const HAVOK_TYPE_INT16: u8 = 2;
pub(crate) const HAVOK_TYPE_INT32: u8 = 3;
pub(crate) const DEFER_TIMEOUT: Duration = Duration::from_millis(300);

/// Active ground pose job mode mapped onto the 8 shared Havok behavior variables.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PoseJobMode {
    Vanilla = 0,
    Samurai = 1,
    RedMage = 2,
    Scholar = 3,
    DarkKnight = 4,
}

impl PoseJobMode {
    #[inline]
    pub(crate) const fn status_code(self) -> u8 {
        match self {
            Self::Vanilla => 2,
            Self::Samurai => 1,
            Self::RedMage => 6,
            Self::Scholar => 7,
            Self::DarkKnight => 8,
        }
    }

    #[inline]
    pub(crate) const fn log_name(self) -> &'static str {
        match self {
            Self::Vanilla => "native",
            Self::Samurai => "samurai",
            Self::RedMage => "redmage",
            Self::Scholar => "scholar",
            Self::DarkKnight => "darkknight",
        }
    }
}

/// Specification for one Havok behavior variable participating in multi-job auto-pose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PoseVarSpec {
    pub name: &'static str,
    pub havok_type: u8,
    pub native_value: i32,
    pub samurai_value: i32,
    pub redmage_value: i32,
    pub scholar_value: i32,
    pub dark_knight_value: i32,
}

impl PoseVarSpec {
    #[inline]
    pub(crate) const fn value_for(self, mode: PoseJobMode) -> i32 {
        match mode {
            PoseJobMode::Vanilla => self.native_value,
            PoseJobMode::Samurai => self.samurai_value,
            PoseJobMode::RedMage => self.redmage_value,
            PoseJobMode::Scholar => self.scholar_value,
            PoseJobMode::DarkKnight => self.dark_knight_value,
        }
    }
}

pub(crate) const POSE_VAR_COUNT: usize = 8;

/// Exact 8 verified W09d variables (`variableNameId.txt` ext 642..649) and
/// Native / Samurai / RedMage / Scholar anim IDs.
pub(crate) const POSE_VAR_SPECS: [PoseVarSpec; POSE_VAR_COUNT] = [
    PoseVarSpec {
        name: "FFXIV_SamuraiGroundPose",
        havok_type: HAVOK_TYPE_INT16,
        native_value: 0,
        samurai_value: 1,
        redmage_value: 2,
        scholar_value: 3,
        dark_knight_value: 4,
    },
    PoseVarSpec {
        name: "FFXIV_SamuraiIdleAnimId",
        havok_type: HAVOK_TYPE_INT32,
        native_value: 0,
        samurai_value: 701_046,
        redmage_value: 702_070,
        scholar_value: 703_051,
        dark_knight_value: 704_051,
    },
    PoseVarSpec {
        name: "FFXIV_SamuraiRunFrontLightAnimId",
        havok_type: HAVOK_TYPE_INT32,
        native_value: 20_100,
        samurai_value: 701_060,
        redmage_value: 702_071,
        scholar_value: 703_052,
        dark_knight_value: 704_052,
    },
    PoseVarSpec {
        name: "FFXIV_SamuraiRunFrontHeavyAnimId",
        havok_type: HAVOK_TYPE_INT32,
        native_value: 20_110,
        samurai_value: 701_061,
        redmage_value: 702_072,
        scholar_value: 703_053,
        dark_knight_value: 704_053,
    },
    PoseVarSpec {
        name: "FFXIV_SamuraiRunFrontOverAnimId",
        havok_type: HAVOK_TYPE_INT32,
        native_value: 20_120,
        samurai_value: 701_062,
        redmage_value: 702_073,
        scholar_value: 703_054,
        dark_knight_value: 704_054,
    },
    PoseVarSpec {
        name: "FFXIV_SamuraiDashFrontLightAnimId",
        havok_type: HAVOK_TYPE_INT32,
        native_value: 20_200,
        samurai_value: 701_050,
        redmage_value: 702_074,
        scholar_value: 703_055,
        dark_knight_value: 704_055,
    },
    PoseVarSpec {
        name: "FFXIV_SamuraiDashFrontHeavyAnimId",
        havok_type: HAVOK_TYPE_INT32,
        native_value: 20_210,
        samurai_value: 701_051,
        redmage_value: 702_075,
        scholar_value: 703_056,
        dark_knight_value: 704_056,
    },
    PoseVarSpec {
        name: "FFXIV_SamuraiDashFrontOverAnimId",
        havok_type: HAVOK_TYPE_INT32,
        native_value: 20_220,
        samurai_value: 701_052,
        redmage_value: 702_076,
        scholar_value: 703_057,
        dark_knight_value: 704_057,
    },
];

/// Exact 12 RunFront/DashFront CMSG node names (6 lower + 6 upper; note native `DashFrontHeavy`
/// omits the `_CMSG` suffix in `c0000.hkb`). `Idle_CMSG` is intentionally NOT in this list so
/// transitions while standing/walking commit immediately.
const TARGET_LOCOMOTION_CMSG_NAMES: &[&str] = &[
    "RunFrontLight_CMSG",
    "RunFrontHeavy_CMSG",
    "RunFrontOver_CMSG",
    "DashFrontLight_CMSG",
    "DashFrontHeavy",
    "DashFrontOver_CMSG",
    "RunFrontLight_Upper_CMSG",
    "RunFrontHeavy_Upper_CMSG",
    "RunFrontOver_Upper_CMSG",
    "DashFrontLight_Upper_CMSG",
    "DashFrontHeavy_Upper_CMSG",
    "DashFrontOver_Upper_CMSG",
];

#[inline]
pub(crate) fn is_target_locomotion_cmsg_name(name: &str) -> bool {
    TARGET_LOCOMOTION_CMSG_NAMES.contains(&name)
}

/// Encode a typed variable value into its 32-bit Havok `variableValueSet` word, matching native
/// `0xc1e6a9` (sign-extended `i16` -> 32-bit word) and `0xc1e6c0` (full 32-bit `i32` word).
#[inline]
pub(crate) fn encode_variable_word(havok_type: u8, value: i32) -> Option<u32> {
    match havok_type {
        HAVOK_TYPE_INT16 => {
            let short = i16::try_from(value).ok()?;
            Some((short as i32) as u32)
        }
        HAVOK_TYPE_INT32 => Some(value as u32),
        _ => None,
    }
}

/// Pure eligibility gate for multi-job ground pose override.
///
/// Requires `[F10]` toggle enabled, readable non-mounted ride module (`Some(false)`), valid
/// right-hand weapon sample (1H or 2H-R, non-unarmed, non-mounted), and maps `Samurai`/`RedMage`
/// to their respective `PoseJobMode` (anything else falls back to `PoseJobMode::Vanilla`).
#[inline]
pub(crate) fn desired_pose_mode(
    auto_job_pose: bool,
    weapon: &RawWeaponSample,
    ride_mounted: Option<bool>,
) -> PoseJobMode {
    if !auto_job_pose
        || ride_mounted != Some(false)
        || !weapon.valid
        || weapon.is_unarmed
        || weapon.is_mounted
        || !matches!(weapon.arm_style_raw, 1 | 3)
    {
        return PoseJobMode::Vanilla;
    }
    match weapon.raw_job {
        PredictedJob::Samurai => PoseJobMode::Samurai,
        PredictedJob::RedMage => PoseJobMode::RedMage,
        // Scholar 1H holds the open codex in right hand; 2H-R sheaths closed codex on left waist.
        PredictedJob::Scholar if weapon.arm_style_raw == 1 => PoseJobMode::Scholar,
        PredictedJob::DarkKnight => PoseJobMode::DarkKnight,
        _ => PoseJobMode::Vanilla,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedSlot {
    pub external_id: usize,
    pub instance_slot: usize,
    pub havok_type: u8,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ResolveOutcome {
    Bound([ResolvedSlot; POSE_VAR_COUNT]),
    Unsupported,
    Error(&'static str),
}

pub(crate) trait SymbolResolver {
    fn lookup_external_id(&self, name: &str) -> Option<usize>;
    fn lookup_instance_slot(&self, external_id: usize) -> Option<usize>;
    fn word_count(&self) -> usize;
    fn slot_name(&self, slot: usize) -> Option<String>;
    fn slot_type(&self, slot: usize) -> Option<u8>;
}

pub(crate) trait WordStore {
    fn read_word(&self, slot: usize) -> Option<u32>;
    fn write_word(&mut self, slot: usize, word: u32) -> Result<(), &'static str>;
}

/// Resolve all 8 `FFXIV_Samurai*` variables via `name -> externalId -> instanceSlot`, validating
/// bounds, slot name match, Havok variable type, and slot uniqueness.
pub(crate) fn resolve_pose_slots(resolver: &impl SymbolResolver) -> ResolveOutcome {
    let word_count = resolver.word_count();
    if word_count == 0 {
        return ResolveOutcome::Error("empty_word_table");
    }
    let mut resolved = [ResolvedSlot {
        external_id: 0,
        instance_slot: 0,
        havok_type: 0,
    }; POSE_VAR_COUNT];

    for (idx, spec) in POSE_VAR_SPECS.iter().enumerate() {
        let Some(external_id) = resolver.lookup_external_id(spec.name) else {
            return ResolveOutcome::Unsupported;
        };
        let Some(instance_slot) = resolver.lookup_instance_slot(external_id) else {
            return ResolveOutcome::Unsupported;
        };
        if instance_slot >= word_count {
            return ResolveOutcome::Error("slot_out_of_word_bounds");
        }
        if resolver.slot_name(instance_slot).as_deref() != Some(spec.name) {
            return ResolveOutcome::Error("slot_name_mismatch");
        }
        if resolver.slot_type(instance_slot) != Some(spec.havok_type) {
            return ResolveOutcome::Error("slot_type_mismatch");
        }
        if resolved[..idx]
            .iter()
            .any(|prev| prev.instance_slot == instance_slot)
        {
            return ResolveOutcome::Error("duplicate_instance_slot");
        }
        resolved[idx] = ResolvedSlot {
            external_id,
            instance_slot,
            havok_type: spec.havok_type,
        };
    }

    ResolveOutcome::Bound(resolved)
}

/// Write all 8 32-bit words into the variable value set and confirm each via readback.
///
/// Order: when switching to a non-Vanilla job (`Samurai` or `RedMage`), populate the 7 `*AnimId`
/// INT32 slots first and set `FFXIV_SamuraiGroundPose` (`1` or `2`) last; when reverting to
/// `Vanilla`, clear `GroundPose = 0` first and restore all 7 native anim IDs immediately after.
pub(crate) fn write_pose_values(
    slots: &[ResolvedSlot; POSE_VAR_COUNT],
    mode: PoseJobMode,
    store: &mut impl WordStore,
) -> Result<(), &'static str> {
    const ACTIVATE_ORDER: [usize; POSE_VAR_COUNT] = [1, 2, 3, 4, 5, 6, 7, 0];
    const REVERT_ORDER: [usize; POSE_VAR_COUNT] = [0, 1, 2, 3, 4, 5, 6, 7];
    let order = match mode {
        PoseJobMode::Vanilla => &REVERT_ORDER,
        PoseJobMode::Samurai | PoseJobMode::RedMage | PoseJobMode::Scholar | PoseJobMode::DarkKnight => {
            &ACTIVATE_ORDER
        }
    };

    for &idx in order {
        let spec = POSE_VAR_SPECS[idx];
        let slot = slots[idx];
        let value = spec.value_for(mode);
        let expected_word =
            encode_variable_word(slot.havok_type, value).ok_or("value_encode_failed")?;
        store.write_word(slot.instance_slot, expected_word)?;
        let readback = store
            .read_word(slot.instance_slot)
            .ok_or("readback_unreadable")?;
        if readback != expected_word {
            return Err("readback_mismatch");
        }
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TransitionDecision {
    NoOp,
    Defer,
    Commit {
        deferred_ms: u64,
        reason: &'static str,
    },
}

/// Pure anti-mid-run rescan gate decision across all `PoseJobMode` transitions.
pub(crate) fn decide_transition<F: FnOnce() -> bool>(
    last_applied: Option<PoseJobMode>,
    desired_mode: PoseJobMode,
    pending_since: &mut Option<Instant>,
    now: Instant,
    is_locomotion_busy: F,
) -> TransitionDecision {
    let Some(prev) = last_applied else {
        *pending_since = None;
        return TransitionDecision::Commit {
            deferred_ms: 0,
            reason: "epoch_bind",
        };
    };
    if prev == desired_mode {
        *pending_since = None;
        return TransitionDecision::NoOp;
    }
    if !is_locomotion_busy() {
        let deferred_ms = pending_since
            .take()
            .map(|started| now.saturating_duration_since(started).as_millis() as u64)
            .unwrap_or(0);
        return TransitionDecision::Commit {
            deferred_ms,
            reason: if deferred_ms > 0 {
                "settled"
            } else {
                "immediate"
            },
        };
    }
    let started = *pending_since.get_or_insert(now);
    let elapsed = now.saturating_duration_since(started);
    if elapsed >= DEFER_TIMEOUT {
        *pending_since = None;
        TransitionDecision::Commit {
            deferred_ms: elapsed.as_millis() as u64,
            reason: "timeout_300ms",
        }
    } else {
        TransitionDecision::Defer
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EpochState<Id: Copy + Eq> {
    None,
    Unsupported(Id),
    Bound {
        id: Id,
        epoch: u64,
        slots: [ResolvedSlot; POSE_VAR_COUNT],
        last_applied: Option<PoseJobMode>,
        pending_since: Option<Instant>,
        last_error: Option<&'static str>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StepEvent {
    Idle,
    UnsupportedSilent,
    Invalidated {
        epoch: u64,
        reason: &'static str,
    },
    BoundAndApplied {
        epoch: u64,
        mode: PoseJobMode,
        slots: [ResolvedSlot; POSE_VAR_COUNT],
    },
    TransitionApplied {
        epoch: u64,
        mode: PoseJobMode,
        deferred_ms: u64,
        reason: &'static str,
    },
    Deferred {
        epoch: u64,
    },
    Error {
        epoch: u64,
        reason: &'static str,
    },
}

/// Deterministic epoch-aware controller shared verbatim between live runtime and unit tests.
pub(crate) struct PoseController<Id: Copy + Eq> {
    pub(crate) state: EpochState<Id>,
    pub(crate) next_epoch: u64,
}

impl<Id: Copy + Eq> Default for PoseController<Id> {
    fn default() -> Self {
        Self {
            state: EpochState::None,
            next_epoch: 0,
        }
    }
}

impl<Id: Copy + Eq> PoseController<Id> {
    pub(crate) fn invalidate(&mut self, reason: &'static str) -> Option<(u64, &'static str)> {
        let prev = std::mem::replace(&mut self.state, EpochState::None);
        match prev {
            EpochState::Bound { epoch, .. } => Some((epoch, reason)),
            EpochState::None | EpochState::Unsupported(_) => None,
        }
    }

    /// True ONLY when this controller is bound to a W09d graph with `PoseJobMode::RedMage`
    /// currently applied AND `desired_mode` is still `PoseJobMode::RedMage` (so any exit such as
    /// Samurai/Vanilla/Mounted/Unarmed/ToggleOff restores immediately even if HKB transition is
    /// deferred mid-run).
    #[inline]
    pub(crate) fn is_red_mage_active(&self, desired_mode: PoseJobMode) -> bool {
        desired_mode == PoseJobMode::RedMage
            && matches!(
                self.state,
                EpochState::Bound {
                    last_applied: Some(PoseJobMode::RedMage),
                    ..
                }
            )
    }

    pub(crate) fn step_with<R, S, FBusy, FVerify>(
        &mut self,
        live_id: Result<Id, &'static str>,
        desired_mode: PoseJobMode,
        now: Instant,
        resolve_fn: impl FnOnce(Id) -> Option<R>,
        is_locomotion_busy: FBusy,
        reverify_id: FVerify,
        store_fn: impl FnOnce(Id) -> S,
    ) -> StepEvent
    where
        R: SymbolResolver,
        S: WordStore,
        FBusy: FnOnce(Id) -> bool,
        FVerify: FnOnce(Id) -> bool,
    {
        let id = match live_id {
            Ok(id) => id,
            Err(reason) => {
                return match self.invalidate(reason) {
                    Some((epoch, reason)) => StepEvent::Invalidated { epoch, reason },
                    None => StepEvent::Idle,
                };
            }
        };

        // Handle epoch match or invalidation on identity change.
        match self.state {
            EpochState::Unsupported(cached) if cached == id => {
                return StepEvent::UnsupportedSilent;
            }
            EpochState::Bound { id: cached, .. } if cached == id => {}
            EpochState::None | EpochState::Unsupported(_) | EpochState::Bound { .. } => {
                // New or changed graph identity: drop stale pointers before rebinding.
                let _ = self.invalidate("identity_changed");
                let Some(resolver) = resolve_fn(id) else {
                    return StepEvent::Idle;
                };
                match resolve_pose_slots(&resolver) {
                    ResolveOutcome::Unsupported => {
                        self.state = EpochState::Unsupported(id);
                        return StepEvent::UnsupportedSilent;
                    }
                    ResolveOutcome::Error(reason) => {
                        // Do not spam logs; treat broken metadata for this graph instance as unsupported.
                        self.state = EpochState::Unsupported(id);
                        return StepEvent::Error {
                            epoch: self.next_epoch,
                            reason,
                        };
                    }
                    ResolveOutcome::Bound(slots) => {
                        self.next_epoch += 1;
                        let epoch = self.next_epoch;
                        self.state = EpochState::Bound {
                            id,
                            epoch,
                            slots,
                            last_applied: None,
                            pending_since: None,
                            last_error: None,
                        };
                    }
                }
            }
        }

        let EpochState::Bound {
            id: bound_id,
            epoch,
            slots,
            ref mut last_applied,
            ref mut pending_since,
            ref mut last_error,
        } = self.state
        else {
            return StepEvent::Idle;
        };

        let is_initial_bind = last_applied.is_none();
        let decision = decide_transition(
            *last_applied,
            desired_mode,
            pending_since,
            now,
            || is_locomotion_busy(bound_id),
        );

        match decision {
            TransitionDecision::NoOp => StepEvent::Idle,
            TransitionDecision::Defer => StepEvent::Deferred { epoch },
            TransitionDecision::Commit {
                deferred_ms,
                reason,
            } => {
                if !reverify_id(bound_id) {
                    let invalidated = self.invalidate("identity_changed_before_write");
                    return match invalidated {
                        Some((ep, r)) => StepEvent::Invalidated {
                            epoch: ep,
                            reason: r,
                        },
                        None => StepEvent::Idle,
                    };
                }
                let mut store = store_fn(bound_id);
                match write_pose_values(&slots, desired_mode, &mut store) {
                    Ok(()) => {
                        *last_applied = Some(desired_mode);
                        *last_error = None;
                        if is_initial_bind {
                            StepEvent::BoundAndApplied {
                                epoch,
                                mode: desired_mode,
                                slots,
                            }
                        } else {
                            StepEvent::TransitionApplied {
                                epoch,
                                mode: desired_mode,
                                deferred_ms,
                                reason,
                            }
                        }
                    }
                    Err(err) => {
                        let first_time = *last_error != Some(err);
                        *last_error = Some(err);
                        if first_time {
                            StepEvent::Error { epoch, reason: err }
                        } else {
                            StepEvent::Idle
                        }
                    }
                }
            }
        }
    }
}

/// Target Left Hand (`L_Weapon`, Dummy 21) attach values for Red Mage Focus Crystal (`wp_a_9250_1`).
pub(crate) const RDM_CRYSTAL_LEFT_HAND_DUMMY: i16 = 21;
pub(crate) const RDM_CRYSTAL_DISP_POS_TYPE_HAND: u8 = 1;

/// Subset of `WepAbsorpPosParam` fields controlled by W09d Red Mage crystal runtime sync.
/// Disjoint from `left_1` / `disp_pos_type_left_1` used by `sync_left_hand_scabbard_param`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CrystalParamFields {
    pub right_1: i16,
    pub disp_pos_type_right_1: u8,
    pub both_1: i16,
    pub disp_pos_type_right_both_1: u8,
}

impl CrystalParamFields {
    pub(crate) const LEFT_HAND_ATTACH: Self = Self {
        right_1: RDM_CRYSTAL_LEFT_HAND_DUMMY,
        disp_pos_type_right_1: RDM_CRYSTAL_DISP_POS_TYPE_HAND,
        both_1: RDM_CRYSTAL_LEFT_HAND_DUMMY,
        disp_pos_type_right_both_1: RDM_CRYSTAL_DISP_POS_TYPE_HAND,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CrystalParamSnapshot {
    pub row_id: u32,
    pub original: CrystalParamFields,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CrystalSyncEvent {
    NoOp,
    Patched {
        row_id: u32,
        original: CrystalParamFields,
    },
    Switched {
        restored_row_id: u32,
        restored: CrystalParamFields,
        patched_row_id: u32,
        original: CrystalParamFields,
    },
    Restored {
        row_id: u32,
        restored: CrystalParamFields,
    },
}

/// Pure RAM-only patch/restore state machine for Red Mage `WepAbsorpPosParam` crystal attachment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RdmCrystalAttachState {
    active: Option<CrystalParamSnapshot>,
}

impl RdmCrystalAttachState {
    pub(crate) const fn new() -> Self {
        Self { active: None }
    }

    #[inline]
    pub(crate) const fn is_active(&self) -> bool {
        self.active.is_some()
    }

    #[cfg(test)]
    #[inline]
    pub(crate) const fn active_snapshot(&self) -> Option<CrystalParamSnapshot> {
        self.active
    }

    #[inline]
    pub(crate) const fn needs_sync(&self, target_row: Option<u32>) -> bool {
        match (self.active, target_row) {
            (None, None) => false,
            (Some(snap), Some(row_id)) => snap.row_id != row_id,
            _ => true,
        }
    }

    /// Synchronize the patched `WepAbsorpPosParam` row against `target_row`.
    ///
    /// `access_row(row_id, None)` reads the current `CrystalParamFields`;
    /// `access_row(row_id, Some(fields))` writes `fields` and returns `Some(fields)` on success.
    pub(crate) fn sync_with<F>(
        &mut self,
        target_row: Option<u32>,
        mut access_row: F,
    ) -> CrystalSyncEvent
    where
        F: FnMut(u32, Option<CrystalParamFields>) -> Option<CrystalParamFields>,
    {
        if !self.needs_sync(target_row) {
            return CrystalSyncEvent::NoOp;
        }

        match (self.active, target_row) {
            (None, None) => CrystalSyncEvent::NoOp,
            (Some(snap), Some(row_id)) if snap.row_id == row_id => CrystalSyncEvent::NoOp,
            (Some(prev), None) => {
                if access_row(prev.row_id, Some(prev.original)).is_some() {
                    self.active = None;
                    CrystalSyncEvent::Restored {
                        row_id: prev.row_id,
                        restored: prev.original,
                    }
                } else {
                    CrystalSyncEvent::NoOp
                }
            }
            (Some(prev), Some(row_id)) => {
                // Always restore the previous row's exact snapshot BEFORE patching the new row.
                if access_row(prev.row_id, Some(prev.original)).is_none() {
                    return CrystalSyncEvent::NoOp;
                }
                self.active = None;

                let Some(original) = access_row(row_id, None) else {
                    return CrystalSyncEvent::Restored {
                        row_id: prev.row_id,
                        restored: prev.original,
                    };
                };
                if access_row(row_id, Some(CrystalParamFields::LEFT_HAND_ATTACH)).is_none() {
                    return CrystalSyncEvent::Restored {
                        row_id: prev.row_id,
                        restored: prev.original,
                    };
                }
                self.active = Some(CrystalParamSnapshot { row_id, original });
                CrystalSyncEvent::Switched {
                    restored_row_id: prev.row_id,
                    restored: prev.original,
                    patched_row_id: row_id,
                    original,
                }
            }
            (None, Some(row_id)) => {
                let Some(original) = access_row(row_id, None) else {
                    return CrystalSyncEvent::NoOp;
                };
                if access_row(row_id, Some(CrystalParamFields::LEFT_HAND_ATTACH)).is_none() {
                    return CrystalSyncEvent::NoOp;
                }
                self.active = Some(CrystalParamSnapshot { row_id, original });
                CrystalSyncEvent::Patched { row_id, original }
            }
        }
    }
}

pub(crate) const SCHOLAR_OPEN_HAND_DUMMY: i16 = 20;
pub(crate) const SCHOLAR_CLOSED_WAIST_DUMMY: i16 = 2030;
pub(crate) const SCHOLAR_DISP_RIGHT_HAND: u8 = 0;
pub(crate) const SCHOLAR_DISP_WAIST: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScholarBookMode {
    Open,
    ClosedWaist,
}

#[inline]
pub(crate) fn desired_scholar_book_mode(
    auto_job_pose: bool,
    weapon: &RawWeaponSample,
    ride_mounted: Option<bool>,
    scholar_action_active: bool,
) -> Option<ScholarBookMode> {
    if !weapon.valid
        || weapon.is_unarmed
        || weapon.is_mounted
        || ride_mounted != Some(false)
        || weapon.raw_job != PredictedJob::Scholar
        || !matches!(weapon.arm_style_raw, 1 | 3)
    {
        return None;
    }
    if scholar_action_active || (auto_job_pose && weapon.arm_style_raw == 1) {
        Some(ScholarBookMode::Open)
    } else {
        Some(ScholarBookMode::ClosedWaist)
    }
}

/// Subset of `WepAbsorpPosParam` fields controlled by W12a Scholar dual-state codex sync
/// (Model 0 = 180° open book in right hand `Dummy 20`; Model 1 = 0° closed book on left waist `2030`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ScholarBookParamFields {
    pub right_0: i16,
    pub disp_pos_type_right_0: u8,
    pub both_0: i16,
    pub disp_pos_type_right_both_0: u8,
    pub right_hang_0: i16,
    pub disp_pos_type_right_hang_0: u8,
    pub right_1: i16,
    pub disp_pos_type_right_1: u8,
    pub both_1: i16,
    pub disp_pos_type_right_both_1: u8,
    pub right_hang_1: i16,
    pub disp_pos_type_right_hang_1: u8,
}

impl ScholarBookParamFields {
    pub(crate) const OPEN_IN_HAND: Self = Self {
        right_0: SCHOLAR_OPEN_HAND_DUMMY,
        disp_pos_type_right_0: SCHOLAR_DISP_RIGHT_HAND,
        both_0: SCHOLAR_OPEN_HAND_DUMMY,
        disp_pos_type_right_both_0: SCHOLAR_DISP_RIGHT_HAND,
        right_hang_0: -1,
        disp_pos_type_right_hang_0: SCHOLAR_DISP_WAIST,
        right_1: -1,
        disp_pos_type_right_1: SCHOLAR_DISP_WAIST,
        both_1: -1,
        disp_pos_type_right_both_1: SCHOLAR_DISP_WAIST,
        right_hang_1: SCHOLAR_CLOSED_WAIST_DUMMY,
        disp_pos_type_right_hang_1: SCHOLAR_DISP_WAIST,
    };

    pub(crate) const CLOSED_ON_WAIST: Self = Self {
        right_0: -1,
        disp_pos_type_right_0: SCHOLAR_DISP_WAIST,
        both_0: -1,
        disp_pos_type_right_both_0: SCHOLAR_DISP_WAIST,
        right_hang_0: -1,
        disp_pos_type_right_hang_0: SCHOLAR_DISP_WAIST,
        right_1: SCHOLAR_CLOSED_WAIST_DUMMY,
        disp_pos_type_right_1: SCHOLAR_DISP_WAIST,
        both_1: SCHOLAR_CLOSED_WAIST_DUMMY,
        disp_pos_type_right_both_1: SCHOLAR_DISP_WAIST,
        right_hang_1: SCHOLAR_CLOSED_WAIST_DUMMY,
        disp_pos_type_right_hang_1: SCHOLAR_DISP_WAIST,
    };

    #[inline]
    pub(crate) const fn for_mode(mode: ScholarBookMode) -> Self {
        match mode {
            ScholarBookMode::Open => Self::OPEN_IN_HAND,
            ScholarBookMode::ClosedWaist => Self::CLOSED_ON_WAIST,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ScholarBookSnapshot {
    pub row_id: u32,
    pub mode: ScholarBookMode,
    pub original: ScholarBookParamFields,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScholarBookSyncEvent {
    NoOp,
    Patched {
        row_id: u32,
        mode: ScholarBookMode,
    },
    ModeChanged {
        row_id: u32,
        from: ScholarBookMode,
        to: ScholarBookMode,
    },
    Switched {
        restored_row_id: u32,
        patched_row_id: u32,
        mode: ScholarBookMode,
    },
    Restored {
        row_id: u32,
    },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ScholarBookAttachState {
    active: Option<ScholarBookSnapshot>,
}

impl ScholarBookAttachState {
    pub(crate) const fn new() -> Self {
        Self { active: None }
    }

    #[inline]
    pub(crate) const fn is_active(&self) -> bool {
        self.active.is_some()
    }

    #[cfg(test)]
    #[inline]
    pub(crate) const fn active_snapshot(&self) -> Option<ScholarBookSnapshot> {
        self.active
    }

    #[inline]
    pub(crate) const fn needs_sync(&self, target: Option<(u32, ScholarBookMode)>) -> bool {
        match (self.active, target) {
            (None, None) => false,
            (Some(snap), Some((row_id, mode))) => {
                snap.row_id != row_id || (snap.mode as u8) != (mode as u8)
            }
            _ => true,
        }
    }

    pub(crate) fn sync_with<F>(
        &mut self,
        target: Option<(u32, ScholarBookMode)>,
        mut access_row: F,
    ) -> ScholarBookSyncEvent
    where
        F: FnMut(u32, Option<ScholarBookParamFields>) -> Option<ScholarBookParamFields>,
    {
        if !self.needs_sync(target) {
            return ScholarBookSyncEvent::NoOp;
        }
        match (self.active, target) {
            (None, None) => ScholarBookSyncEvent::NoOp,
            (Some(prev), None) => {
                if access_row(prev.row_id, Some(prev.original)).is_some() {
                    self.active = None;
                    ScholarBookSyncEvent::Restored {
                        row_id: prev.row_id,
                    }
                } else {
                    ScholarBookSyncEvent::NoOp
                }
            }
            (Some(prev), Some((row_id, mode))) if prev.row_id == row_id => {
                let desired = ScholarBookParamFields::for_mode(mode);
                if access_row(row_id, Some(desired)).is_some() {
                    let from = prev.mode;
                    self.active = Some(ScholarBookSnapshot {
                        row_id,
                        mode,
                        original: prev.original,
                    });
                    ScholarBookSyncEvent::ModeChanged {
                        row_id,
                        from,
                        to: mode,
                    }
                } else {
                    ScholarBookSyncEvent::NoOp
                }
            }
            (Some(prev), Some((row_id, mode))) => {
                if access_row(prev.row_id, Some(prev.original)).is_none() {
                    return ScholarBookSyncEvent::NoOp;
                }
                self.active = None;
                let Some(original) = access_row(row_id, None) else {
                    return ScholarBookSyncEvent::Restored {
                        row_id: prev.row_id,
                    };
                };
                if access_row(row_id, Some(ScholarBookParamFields::for_mode(mode))).is_none() {
                    return ScholarBookSyncEvent::Restored {
                        row_id: prev.row_id,
                    };
                }
                self.active = Some(ScholarBookSnapshot {
                    row_id,
                    mode,
                    original,
                });
                ScholarBookSyncEvent::Switched {
                    restored_row_id: prev.row_id,
                    patched_row_id: row_id,
                    mode,
                }
            }
            (None, Some((row_id, mode))) => {
                let Some(original) = access_row(row_id, None) else {
                    return ScholarBookSyncEvent::NoOp;
                };
                if access_row(row_id, Some(ScholarBookParamFields::for_mode(mode))).is_none() {
                    return ScholarBookSyncEvent::NoOp;
                }
                self.active = Some(ScholarBookSnapshot {
                    row_id,
                    mode,
                    original,
                });
                ScholarBookSyncEvent::Patched { row_id, mode }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct PoseStepOutput {
    pub rdm_crystal_active: bool,
    pub scholar_book_mode: Option<ScholarBookMode>,
}

// ============================================================================
// Live Elden Ring 1.16 Win32 / Havok Memory Bridge
// ============================================================================

static AUTO_JOB_POSE_ENABLED: AtomicBool = AtomicBool::new(true);
static POSE_STATUS: AtomicU8 = AtomicU8::new(0);
static CONTROLLER: Mutex<PoseController<LiveIdentity>> = Mutex::new(PoseController {
    state: EpochState::None,
    next_epoch: 0,
});

/// Update the live `[F10]` auto-pose toggle (default `true`).
pub fn set_enabled(enabled: bool) {
    AUTO_JOB_POSE_ENABLED.store(enabled, Ordering::Release);
}

/// Compact Chinese status label shown beside the `[F10]` checkbox.
pub fn status_label() -> &'static str {
    status_label_for_code(POSE_STATUS.load(Ordering::Acquire))
}

#[inline]
pub(crate) fn status_label_for_code(code: u8) -> &'static str {
    match code {
        1 => "武士姿势已生效",
        6 => "赤魔姿势已生效",
        7 => "学者持书姿势已生效",
        8 => "暗黑骑士扛剑姿势已生效",
        2 => "原生姿势",
        3 => "姿势切换等待落步",
        4 => "当前配置未挂载姿势图",
        5 => "姿势写入校验失败",
        _ => "等待进入世界",
    }
}

/// Clear all cached graph pointers immediately when overlay faults (never dereferences memory).
pub(super) fn reset_on_fault() {
    if let Some(mut ctrl) = CONTROLLER.try_lock() {
        let _ = ctrl.invalidate("overlay_fault");
    }
    POSE_STATUS.store(0, Ordering::Release);
}

trait Bits: Copy {}
impl Bits for usize {}
impl Bits for u8 {}
impl Bits for u16 {}
impl Bits for u32 {}
impl Bits for i16 {}
impl Bits for i32 {}
impl Bits for FieldInsHandle {}
impl<const N: usize> Bits for [u8; N] {}
impl<const N: usize> Bits for [usize; N] {}

fn copy_bytes(address: usize, output: *mut c_void, len: usize) -> Option<()> {
    if len == 0
        || !super::is_valid_user_ptr::<u8>(address)
        || !super::is_valid_user_ptr::<u8>(address.checked_add(len - 1)?)
    {
        return None;
    }
    let mut copied = 0;
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess().0,
            address as *const c_void,
            output,
            len,
            &mut copied,
        )
    };
    (ok != 0 && copied == len).then_some(())
}

fn read<T: Bits>(base: usize, offset: usize) -> Option<T> {
    if base == 0 {
        return None;
    }
    let mut value = MaybeUninit::<T>::uninit();
    copy_bytes(
        base.checked_add(offset)?,
        value.as_mut_ptr().cast(),
        size_of::<T>(),
    )?;
    Some(unsafe { value.assume_init() })
}

fn write_u32_checked(address: usize, word: u32) -> Result<(), &'static str> {
    if !super::is_valid_user_ptr::<u32>(address) {
        return Err("write_addr_invalid");
    }
    let end = address.checked_add(size_of::<u32>() - 1).ok_or("write_addr_overflow")?;
    if !super::is_valid_user_ptr::<u8>(end) {
        return Err("write_addr_invalid");
    }
    // Probe readability before writing so we never touch unmapped pages.
    let mut probe = 0u32;
    copy_bytes(address, (&mut probe as *mut u32).cast(), size_of::<u32>())
        .ok_or("write_target_unreadable")?;
    let mut written = 0usize;
    let ok = unsafe {
        WriteProcessMemory(
            GetCurrentProcess().0,
            address as *mut c_void,
            (&word as *const u32).cast(),
            size_of::<u32>(),
            &mut written,
        )
    };
    if ok != 0 && written == size_of::<u32>() {
        Ok(())
    } else {
        Err("write_process_memory_failed")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HavokArray {
    data: usize,
    count: usize,
}

fn array(base: usize, offset: usize, limit: usize) -> Option<HavokArray> {
    let [data, size_and_capacity] = read::<[usize; 2]>(base, offset)?;
    let count = size_and_capacity as u32 as usize;
    let capacity = (size_and_capacity >> 32) as u32 as usize & 0x3fff_ffff;
    (count <= limit && count <= capacity && (count == 0 || data != 0))
        .then_some(HavokArray { data, count })
}

fn c_string(ptr: usize) -> Option<String> {
    let bytes = read::<[u8; 64]>(ptr, 0)?;
    let end = bytes.iter().position(|&b| b == 0)?;
    Some(std::str::from_utf8(&bytes[..end]).ok()?.to_owned())
}

fn string_at(base: usize, offset: usize) -> Option<String> {
    c_string(read::<usize>(base, offset)? & !1)
}

fn has_type(object: usize, image: usize, rva: usize) -> bool {
    read::<usize>(object, 0) == image.checked_add(rva)
}

fn mask(base: usize, offset: usize) -> Option<usize> {
    let mask = read::<u32>(base, offset)?;
    (mask > 0 && mask < 32768 && (mask + 1).is_power_of_two()).then_some(mask as usize)
}

fn native_name_hash(bytes: &[u8]) -> usize {
    bytes.iter().fold(0x811c9dc5u32, |hash, &b| {
        (hash ^ (b as i8 as i32 as u32)).wrapping_mul(0x01000193)
    }) as usize
}

fn native_key_hash(key: usize) -> usize {
    let lo = (key as u32).wrapping_mul(0x9e3779b1).swap_bytes();
    let hi = ((key >> 32) as u32).wrapping_mul(0x9e3779b1).swap_bytes();
    ((hi << 6)
        .wrapping_add(lo)
        .wrapping_add(lo >> 2)
        .wrapping_add(0x9e3779b9)
        ^ hi) as usize
}

// 0xc21ac0 / 0xc15ec0: case-sensitive world variable symbol table lookup.
fn lookup_name(table: usize, name: &str) -> Option<usize> {
    let mask = mask(table, 0x18)?;
    let entries: usize = read(table, 0)?;
    let buckets: usize = read(table, 0x10)?;
    let hash = native_name_hash(name.as_bytes());
    for displacement in 0..=mask {
        let bucket = (hash + displacement) & mask;
        let index: i32 = read(buckets, bucket * 8 + 4)?;
        if index < 0 {
            return None;
        }
        let index = index as usize;
        if index > mask {
            return None;
        }
        if c_string(read(entries, index * 16)?)?.as_str() == name {
            return usize::try_from(read::<i32>(entries, index * 16 + 8)?).ok();
        }
    }
    None
}

// 0x141a950: Havok graph external-ID -> instance-slot hash map (16-byte buckets).
fn lookup_key(table: usize, key: usize) -> Option<usize> {
    let mask = mask(table, 0x0c)?;
    let buckets: usize = read(table, 0)?;
    let hash = native_key_hash(key);
    for displacement in 0..=mask {
        let [found, value] = read::<[usize; 2]>(buckets, ((hash + displacement) & mask) * 16)?;
        if found == usize::MAX {
            return None;
        }
        if found == key {
            return Some(value);
        }
    }
    None
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LiveIdentity {
    player: usize,
    modules: usize,
    handle: FieldInsHandle,
    behavior: usize,
    character: usize,
    graph: usize,
    template: usize,
    root: usize,
    data: usize,
    map: usize,
    values: usize,
    words: HavokArray,
    active: usize,
}

fn local_player() -> Option<(usize, FieldInsHandle)> {
    let world = WorldChrMan::instance_ptr().ok()? as usize;
    let game_data = GameDataMan::instance_ptr().ok()? as usize;
    let player: usize = read(world, offset_of!(WorldChrMan, main_player))?;
    let owner: usize = read(game_data, offset_of!(GameDataMan, main_player_game_data))?;
    let handle: FieldInsHandle = read(player, offset_of!(ChrIns, field_ins_handle))?;
    (read::<i32>(player, offset_of!(ChrIns, chr_type))? == ChrType::Local as i32
        && owner != 0
        && read::<usize>(player, offset_of!(PlayerIns, player_game_data))? == owner
        && handle.selector.field_ins_type() == Some(FieldInsType::Chr))
    .then_some((player, handle))
}

fn read_live_identity(image: usize) -> Result<LiveIdentity, &'static str> {
    let (player, handle) = local_player().ok_or("local_identity_unresolved")?;
    let modules: usize = read(player, offset_of!(ChrIns, modules)).ok_or("modules_unreadable")?;
    let behavior: usize =
        read(modules, offset_of!(ChrInsModuleContainer, behavior)).ok_or("behavior_unreadable")?;
    if read::<usize>(behavior, offset_of!(CSChrBehaviorModule, owner)) != Some(player)
        || read::<usize>(image, HKB_MANAGER).unwrap_or(0) == 0
    {
        return Err("behavior_owner_or_manager_unavailable");
    }
    let holder: usize = read(behavior, 0x10).ok_or("behavior_holder_unreadable")?;
    let character: usize = read(holder, 0x30).ok_or("wrapper_unavailable")?;
    if !has_type(character, image, CHARACTER_VTABLE)
        || read::<usize>(character, 0x28) != Some(player)
    {
        return Err("wrapper_type_or_userdata_mismatch");
    }
    let graph: usize = read(character, 0x98).ok_or("character_main_graph_unreadable")?;
    if !has_type(graph, image, GRAPH_VTABLE) || read::<[u8; 2]>(graph, 0x1b2) != Some([1, 1]) {
        return Err("main_graph_not_active_linked");
    }
    let [root, data, template, active] =
        read::<[usize; 4]>(graph, 0xc8).ok_or("graph_identity_unreadable")?;
    if !has_type(template, image, GRAPH_VTABLE) || read::<usize>(template, 0xd0) != Some(data) {
        return Err("main_graph_template_mismatch");
    }
    let graph_name = string_at(template, 0x48);
    let root_name = read::<usize>(template, 0xc8).and_then(|r| string_at(r, 0x48));
    if graph_name.as_deref() != Some("c0000.hkb") || root_name.as_deref() != Some("Root") {
        return Err("unexpected_main_graph_template");
    }
    let map: usize = read(graph, 0x100).ok_or("variable_map_unreadable")?;
    let values: usize = read(graph, 0x118).ok_or("values_unreadable")?;
    if !has_type(values, image, VALUES_VTABLE) || map == 0 || root == 0 || active == 0 {
        return Err("main_graph_storage_unavailable");
    }
    let words = array(values, 0x18, 4096)
        .filter(|a| a.count != 0)
        .ok_or("word_slots_unavailable")?;
    Ok(LiveIdentity {
        player,
        modules,
        handle,
        behavior,
        character,
        graph,
        template,
        root,
        data,
        map,
        values,
        words,
        active,
    })
}

/// Safely read the local player's mounted/mounting state via `ReadProcessMemory`.
/// Returns `None` if the ride module cannot be verified — callers treat `None` as ineligible.
fn read_ride_mounted(id: LiveIdentity) -> Option<bool> {
    let ride: usize = read(id.modules, offset_of!(ChrInsModuleContainer, ride))?;
    if read::<usize>(ride, offset_of!(CSChrRideModule, owner)) != Some(id.player) {
        return None;
    }
    let is_mounting: u8 = read(ride, offset_of!(CSChrRideModule, is_mounting))?;
    let is_mounted: u8 = read(ride, offset_of!(CSChrRideModule, is_mounted))?;
    let ride_node: usize = read(ride, offset_of!(CSChrRideModule, ride_node))?;
    let ride_state_active = if ride_node != 0 {
        let state: u32 = read(ride_node, offset_of!(CSRideNode, ride_state))?;
        state != 0
    } else {
        false
    };
    Some(is_mounting != 0 || is_mounted != 0 || ride_state_active)
}

/// Check whether any of the 12 RunFront/DashFront CMSG nodes is currently active in `id.active`.
fn is_target_locomotion_active(image: usize, id: LiveIdentity) -> bool {
    let Some(nodes) = array(id.active, 0, 2048) else {
        return false;
    };
    if nodes.count == 0 {
        return false;
    }
    let mut infos = vec![0usize; nodes.count];
    if copy_bytes(
        nodes.data,
        infos.as_mut_ptr().cast(),
        infos.len() * size_of::<usize>(),
    )
    .is_none()
    {
        return false;
    }
    for info in infos {
        let Some(node) = read::<usize>(info, 8) else {
            continue;
        };
        if !has_type(node, image, CMSG_VTABLE) {
            continue;
        }
        if let Some(name) = string_at(node, 0x48) {
            if is_target_locomotion_cmsg_name(&name) {
                return true;
            }
        }
    }
    false
}

struct LiveSymbolResolver {
    world_symbols: usize,
    slot_map: usize,
    names: HavokArray,
    infos: HavokArray,
    word_count: usize,
}

impl LiveSymbolResolver {
    fn open(image: usize, id: LiveIdentity) -> Option<Self> {
        let world_symbols = read::<usize>(image, HKB_WORLD_OWNER)
            .and_then(|owner| read::<usize>(owner, 8))
            .and_then(|world| read::<usize>(world, 0x80))
            .and_then(|linker| read::<usize>(linker, 0x20))
            .and_then(|symbols| symbols.checked_add(0x28))?;
        let slot_map = id.map.checked_add(0x28)?;
        let strings: usize = read(id.data, 0x70)?;
        let names = array(strings, 0x38, 4096)?;
        let infos = array(id.data, 0x28, 4096)?;
        if names.count != infos.count {
            return None;
        }
        Some(Self {
            world_symbols,
            slot_map,
            names,
            infos,
            word_count: id.words.count,
        })
    }
}

impl SymbolResolver for LiveSymbolResolver {
    fn lookup_external_id(&self, name: &str) -> Option<usize> {
        lookup_name(self.world_symbols, name)
    }

    fn lookup_instance_slot(&self, external_id: usize) -> Option<usize> {
        lookup_key(self.slot_map, external_id).map(|v| v as u32 as usize)
    }

    fn word_count(&self) -> usize {
        self.word_count
    }

    fn slot_name(&self, slot: usize) -> Option<String> {
        (slot < self.names.count)
            .then_some(slot)
            .and_then(|s| string_at(self.names.data, s * 8))
    }

    fn slot_type(&self, slot: usize) -> Option<u8> {
        (slot < self.infos.count)
            .then_some(slot)
            .and_then(|s| read::<u8>(self.infos.data, s * 6 + 4))
    }
}

struct LiveWordStore {
    words: HavokArray,
}

impl WordStore for LiveWordStore {
    fn read_word(&self, slot: usize) -> Option<u32> {
        if slot >= self.words.count {
            return None;
        }
        read::<u32>(self.words.data, slot.checked_mul(4)?)
    }

    fn write_word(&mut self, slot: usize, word: u32) -> Result<(), &'static str> {
        if slot >= self.words.count {
            return Err("slot_out_of_word_bounds");
        }
        let offset = slot.checked_mul(4).ok_or("slot_offset_overflow")?;
        let addr = self
            .words
            .data
            .checked_add(offset)
            .ok_or("word_addr_overflow")?;
        write_u32_checked(addr, word)
    }
}

/// Single simulation-thread tick invoked inside existing `ChrIns_PreBehaviorSafe` callback.
///
/// Returns `Some(PoseStepOutput)` with active Red Mage crystal & Scholar dual-state codex
/// attachment targets, or `None` on transient lock contention.
pub(super) fn step(scholar_action_active: bool) -> Option<PoseStepOutput> {
    panic::catch_unwind(AssertUnwindSafe(|| step_inner(scholar_action_active)))
        .unwrap_or_else(|_| Some(PoseStepOutput::default()))
}

fn step_inner(scholar_action_active: bool) -> Option<PoseStepOutput> {
    let Some(mut ctrl) = CONTROLLER.try_lock() else {
        return None;
    };
    let Some(image) = super::HKB_FNS
        .lock()
        .as_ref()
        .map(|fns| fns.get_hkb_wrapper as usize - super::RVA_GET_HKB_WRAPPER)
    else {
        if let Some((epoch, reason)) = ctrl.invalidate("pinned_hkb_gate_unavailable") {
            logging::log_info(&format!(
                "W09d POSE epoch={epoch} invalidated reason={reason}"
            ));
        }
        POSE_STATUS.store(0, Ordering::Release);
        return Some(PoseStepOutput::default());
    };

    let live_id = read_live_identity(image);
    let (desired_mode, scholar_book_mode) = match live_id {
        Ok(id) => {
            let toggle = AUTO_JOB_POSE_ENABLED.load(Ordering::Acquire);
            let weapon = weapon_detect::read_live_main_hand_weapon();
            let ride_mounted = read_ride_mounted(id);
            let mode = if !toggle {
                PoseJobMode::Vanilla
            } else {
                desired_pose_mode(toggle, &weapon, ride_mounted)
            };
            let book = desired_scholar_book_mode(toggle, &weapon, ride_mounted, scholar_action_active);
            (mode, book)
        }
        Err(_) => (PoseJobMode::Vanilla, None),
    };

    let now = Instant::now();
    let event = ctrl.step_with(
        live_id,
        desired_mode,
        now,
        |id| LiveSymbolResolver::open(image, id),
        |id| is_target_locomotion_active(image, id),
        |expected| read_live_identity(image) == Ok(expected),
        |id| LiveWordStore { words: id.words },
    );

    match event {
        StepEvent::Idle => {
            if let EpochState::Bound {
                last_applied: Some(mode),
                ..
            } = ctrl.state
            {
                POSE_STATUS.store(mode.status_code(), Ordering::Release);
            } else if matches!(ctrl.state, EpochState::None) {
                POSE_STATUS.store(0, Ordering::Release);
            }
        }
        StepEvent::UnsupportedSilent => {
            POSE_STATUS.store(4, Ordering::Release);
        }
        StepEvent::Invalidated { epoch, reason } => {
            POSE_STATUS.store(0, Ordering::Release);
            logging::log_info(&format!(
                "W09d POSE epoch={epoch} invalidated reason={reason}"
            ));
        }
        StepEvent::BoundAndApplied { epoch, mode, slots } => {
            POSE_STATUS.store(mode.status_code(), Ordering::Release);
            let slot_ids: [usize; POSE_VAR_COUNT] = slots.map(|s| s.instance_slot);
            let mode_name = mode.log_name();
            logging::log_info(&format!(
                "W09d POSE epoch={epoch} bound mode={mode_name} slots={slot_ids:?} verified=8/8"
            ));
        }
        StepEvent::TransitionApplied {
            epoch,
            mode,
            deferred_ms,
            reason,
        } => {
            POSE_STATUS.store(mode.status_code(), Ordering::Release);
            let mode_name = mode.log_name();
            logging::log_info(&format!(
                "W09d POSE epoch={epoch} transition mode={mode_name} reason={reason} deferred_ms={deferred_ms} verified=8/8"
            ));
        }
        StepEvent::Deferred { .. } => {
            POSE_STATUS.store(3, Ordering::Release);
        }
        StepEvent::Error { epoch, reason } => {
            POSE_STATUS.store(5, Ordering::Release);
            logging::log_warn(&format!("W09d POSE epoch={epoch} error={reason}"));
        }
    }

    Some(PoseStepOutput {
        rdm_crystal_active: ctrl.is_red_mage_active(desired_mode),
        scholar_book_mode,
    })
}

#[cfg(test)]
#[path = "pose_override_tests.rs"]
mod tests;
