//! W02b Gate a: Zero-MinHook Elden Ring animation playback bridge (`CSTaskImp` + Havok Behavior HKB).
//!
//! - **Zero binary modifications in Gate a**, **0 new MinHooks**, **0 new D3D12 Hooks** (maintains `3/4`).
//! - Uses verified, SHA-256-locked (`f9118fea...`) + 8-byte prologue-checked RVAs for Elden Ring 1.16's
//!   un-obfuscated Havok Behavior event dispatchers inside `CSTaskGroupIndex::ChrIns_PreBehaviorSafe`
//!   (single-threaded safe barrier immediately before `HavokBehavior`):
//!   - `0x41b4b0`: `CSChrBehaviorModule::GetHkbWrapper(behavior, &mut wrapper)`
//!   - `0xc15b40`: `HkbLookupEventId(&mut out_id, utf16_event_name)` (read-only startup probe)
//!   - `0xc15fc0`: `HkbWrapper::FireEventById(&wrapper, event_id)`
//! - Also retains `CSChrEventModule::request_animation_id` (`W_Event%04d`) as a diagnostic fallback path.
//! - Dynamically binds the live `CSChrTimeActModule::anim_id` started by the triggered event to
//!   `AvfxPlayer` / `ActionTimeline::sync_external_anim` and monitors native roll cancellation.

use std::mem::{self, align_of};
use std::panic;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};

use eldenring::cs::{
    CSCamera, CSChrBehaviorModule, CSChrPhysicsModule, CSHavokMan, CSTaskGroupIndex, CSTaskImp, ChrIns,
    EquipParamProtector, PlayerIns, SoloParamRepository, ThrowNodeState, WepAbsorpPosParam, WorldChrMan,
};
use eldenring::fd4::FD4TaskData;
use eldenring::param::{EQUIP_PARAM_PROTECTOR_ST, WEP_ABSORP_POS_PARAM_ST};
use eldenring::position::{HavokPosition, PositionDelta};
use eldenring::rotation::Quaternion as ErQuaternion;
use fromsoftware_shared::{FromStatic, OwnedPtr, SharedTaskImpExt};
use glam::{Quat, Vec2, Vec3};
use parking_lot::Mutex;
use windows::core::PCSTR;
use windows::Win32::System::LibraryLoader::GetModuleHandleA;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};

use crate::combat::geometry::{StartupHitBinding, StartupHitProbe};
use crate::combat::ground_aim::{self, GroundRay};
use crate::combat::profile::SkillHitProfile;
use crate::combat::target::TargetHandleKey;
use crate::combat_config::{SkillMoveMode, SKILL_SHORT_STOP_DEFAULT_MS, SKILL_SHORT_STOP_MAX_MS};
use crate::game_state;
use crate::logging;
use crate::overlay;
use crate::plugin::ActionSource;
use crate::weapon_detect::{read_active_weapon_absorp_param_id, safe_solo_param_file_mut};

mod mmo_attack;
mod pose_override;
mod seal_sfx;
use mmo_attack::{MmoAttackRequest, MMO_ATTACK};
pub use seal_sfx::restore_scholar_seal_sfx_on_detach;
pub use crate::appearance::restore_greatsword_on_detach;
pub(crate) use seal_sfx::set_scholar_seal_sfx_active;

/// Live `[F10]` toggle for W09d automatic job ground pose override (default `true`).
pub fn set_auto_job_pose_enabled(enabled: bool) {
    pose_override::set_enabled(enabled);
}

/// Compact runtime status label for W09d automatic job ground pose override.
pub fn pose_override_status_label() -> &'static str {
    pose_override::status_label()
}

/// Verified Elden Ring 1.16 (`eldenring.exe` SHA-256 `f9118fea...`) RVAs & 8-byte prologues.
const RVA_GET_HKB_WRAPPER: usize = 0x41b4b0;
const PROLOGUE_GET_HKB_WRAPPER: [u8; 8] = [0x40, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x8b];

const RVA_LOOKUP_HKB_EVENT_ID: usize = 0xc15b40;
const PROLOGUE_LOOKUP_HKB_EVENT_ID: [u8; 8] = [0x40, 0x55, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55];

const RVA_FIRE_HKB_EVENT_BY_ID: usize = 0xc15fc0;
const PROLOGUE_FIRE_HKB_EVENT_BY_ID: [u8; 8] = [0x48, 0x83, 0xec, 0x48, 0x48, 0x8b, 0x09, 0x48];

// ER 1.16's behavior scene generates motion, runs the proxy solver, then
// publishes the result before BehaviorSafe. Its writeback clears +0x160.
// Add world-space velocity here for the next scene's generator at 0x467427.
const RVA_ADD_WORLD_VELOCITY: usize = 0x45c8b0;
const ADD_WORLD_VELOCITY_PROLOGUE: [u8; 12] = [
    0xf3, 0x0f, 0x10, 0x02, 0xf3, 0x0f, 0x58, 0x81, 0x60, 0x01, 0x00, 0x00,
];
const RVA_READ_ADDITIONAL_VELOCITY: usize = 0x467427;
const READ_ADDITIONAL_VELOCITY: [u8; 7] = [0x0f, 0x28, 0x87, 0x60, 0x01, 0x00, 0x00];
const RVA_RESET_ADDITIONAL_VELOCITY: usize = 0x461654;
const RESET_ADDITIONAL_VELOCITY: [u8; 7] = [0x0f, 0x11, 0x83, 0x60, 0x01, 0x00, 0x00];
const PHYSICS_ADDITIONAL_VELOCITY: usize = 0x160;
const PHYSICS_GENERATED_VELOCITY: usize = 0x120;
const PHYSICS_PROXY_MODE: usize = 0x388;
const PHYSICS_CHARACTER_PROXIES: [usize; 2] = [0x98, 0xa0];
const PROXY_CAPSULE: usize = 0x88;
const PROXY_VELOCITY_REQUEST: usize = 0xa0;
const CAPSULE_POSITION: usize = 0x80;
const RVA_DEFERRED_PROXY_INTEGRATION: usize = 0x3b1f00c;
// The native PadManipulator caches the two input axes before rotating them
// into character-local space (0x3dc46e..0x3dc52d).
const RVA_PAD_MANIPULATOR_VTABLE: usize = 0x2a30798;
const PAD_MANIPULATOR_INPUT_AXES: usize = 0xc0;
const CHR_CTRL_MANIPULATOR_OVERRIDE: usize = 0x3b0;
const RVA_PAD_INPUT_AXES_WRITE: usize = 0x3dc52d;
const PAD_INPUT_AXES_WRITE: [u8; 7] = [0x44, 0x0f, 0x11, 0x87, 0xc0, 0x00, 0x00];
const SKILL_GLIDE_RUN_SPEED: f32 = 5.0;
const SKILL_GLIDE_DEAD_ZONE: f32 = 0.20;
const SKILL_GLIDE_ACCELERATION: f32 = 48.0;
static GLIDE_FACE_INPUT: AtomicBool = AtomicBool::new(false);
static SKILL_GLIDE_INPUT_ALLOWED: AtomicBool = AtomicBool::new(false);
static CAST_SLIDECAST_GLIDE_ALLOWED: AtomicBool = AtomicBool::new(false);
// Bit 0 is the mode, with the duration in the remaining bits for a coherent hot update.
static SKILL_MOVE_CONFIG: AtomicU32 = AtomicU32::new(SKILL_SHORT_STOP_DEFAULT_MS << 1);

pub(crate) fn set_skill_move_config(mode: SkillMoveMode, short_stop_ms: u32) {
    let config = (short_stop_ms.min(SKILL_SHORT_STOP_MAX_MS) << 1)
        | u32::from(mode == SkillMoveMode::Glide);
    SKILL_MOVE_CONFIG.store(config, Ordering::Release);
}

fn skill_move_config() -> (SkillMoveMode, u32) {
    let config = SKILL_MOVE_CONFIG.load(Ordering::Acquire);
    let mode = if config & 1 == 0 {
        SkillMoveMode::HardLock
    } else {
        SkillMoveMode::Glide
    };
    (mode, config >> 1)
}

pub(crate) fn set_skill_glide_input_allowed(allowed: bool, mmo_mode: bool, locked: bool) {
    GLIDE_FACE_INPUT.store(allowed && !locked, Ordering::Release);
    SKILL_GLIDE_INPUT_ALLOWED.store(allowed, Ordering::Release);
    mmo_attack::set_allowed(allowed && mmo_mode);
}

/// Enable/disable W08c camera-relative horizontal glide during an active job's cast animation
/// exclusively inside the verified slidecast tail window (`W09b`).
pub fn set_cast_slidecast_glide_allowed(allowed: bool) {
    CAST_SLIDECAST_GLIDE_ALLOWED.store(allowed, Ordering::Release);
}

type GetHkbWrapperFn =
    unsafe extern "C" fn(behavior: *const CSChrBehaviorModule, out_wrapper: *mut usize) -> *mut usize;
type LookupHkbEventIdFn =
    unsafe extern "C" fn(out_id: *mut i32, name_utf16_nul: *const u16) -> *mut i32;
type FireHkbEventByIdFn = unsafe extern "C" fn(hkb_wrapper: *const usize, event_id: i32);
type AddWorldVelocityFn = unsafe extern "C" fn(physics: *mut CSChrPhysicsModule, velocity: *const [f32; 4]);

#[derive(Clone, Copy)]
struct SkillGlideNative {
    base: usize,
    add_world_velocity: AddWorldVelocityFn,
}

/// Max simulation frames to wait for `time_act` to transition to a new attack animation after firing.
const START_TIMEOUT_FRAMES: u32 = 30;
/// Max simulation frames to wait for `W_Idle` bounce to exit an active `W_Event` before re-firing it.
const MAX_BOUNCE_WAIT_FRAMES: u32 = 15;
/// Hard safety cap on observation duration (10 seconds @ 60 Hz — covers LB3 8.833s cleanly).
const MAX_OBSERVE_FRAMES: u32 = 600;

/// Extensible pure data-table entry mapping a job Action ID to its verified `c0000.hkb`
/// event & live `CSChrTimeActModule::anim_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SkillAnimBinding {
    pub action_id: u32,
    pub hkb_event: &'static str,
    pub expected_anim_id: i32,
    pub label: &'static str,
}

/// Root-motion mobility shaping strategy for `ChrIns_BehaviorSafe`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MobilityMotionKind {
    /// Forward gap-closer toward locked target with melee brake (`baked_root_motion_m` e.g. 8.5m),
    /// and configurable unlocked dash multiplier (`unlocked_multiplier`, e.g. `1.35` so unlocked
    /// gap-closers match full locked dash range instead of stalling short).
    DashToTarget {
        baked_root_motion_m: f32,
        unlocked_multiplier: f32,
    },
    /// Face locked target during opening `face_window_sec`, then run native Havok backstep.
    Backstep { face_window_sec: f32 },
}

/// Per-action root-motion mobility descriptor supplied by the active `JobPlugin`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MobilityMotionConfig {
    pub action_id: u32,
    pub expected_anim_id: i32,
    pub kind: MobilityMotionKind,
}

/// Complete animation binding table registered by the active `JobPlugin`.
#[derive(Debug, Clone, Copy)]
pub struct JobAnimConfig {
    pub bindings: &'static [SkillAnimBinding],
    pub candidate_hkb_events: &'static [(&'static str, &'static str)],
    pub mobility_configs: &'static [MobilityMotionConfig],
    /// Custom animation IDs representing looping/cast stances (e.g. Iaijutsu cast `701011`,
    /// LB3 cast `701038`, Melee LB1/2 cast `701045`) that should immediately return to `W_Idle`
    /// when a cast is interrupted by non-roll movement.
    pub cast_anim_ids: &'static [i32],
    pub probe_override_action_id: Option<u32>,
    /// Optional custom animation IDs (e.g. Samurai LB3 `701037`) whose TAE `Action 712 (RH[1]=1)`
    /// temporarily moves the weapon scabbard (`Model 1`) into Left Hand `DummyPoly 21` (`L_Weapon`)
    /// via a live RAM-only `WepAbsorpPosParam.left_1 = 21` toggle (zero `regulation.bin` edits).
    pub left_hand_scabbard_anim_ids: &'static [i32],
    /// Optional `EquipParamProtector` row IDs (e.g. `870_000` Land of Reeds Helm when paired with a
    /// bundled FFXIV head+hair helm `.partsbnd.dcx`) whose vanilla face/eye/hair/neck hide masks
    /// should be enabled in RAM ONLY while this job is active and restored bit-for-bit on dormancy,
    /// fault, or exit (zero disk `regulation.bin` / `fg_*` / `fc_*` modifications).
    pub full_head_replace_protector_ids: &'static [u32],
}

static ACTIVE_JOB_CONFIG: Mutex<Option<&'static JobAnimConfig>> = Mutex::new(None);
static LAST_PROBED_CANDIDATES_PTR: AtomicUsize = AtomicUsize::new(0);

/// Exact snapshot of vanilla `EQUIP_PARAM_PROTECTOR_ST` head/face/eye/hair/neck hide masks and
/// `use_face_scale` for reversible RAM-only full-head replacement helms (including `#60#..#69#`,
/// `#75#`, `#76#`, `#78#..#80#`, `#95#` vanilla `hr_*` hair/ponytail submesh hide masks that
/// `Row 10000` leaves unset in `regulation.bin`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FullHeadMaskFields {
    pub flag00_upper_face: u8,
    pub flag01_lower_jaw: u8,
    pub flag02_ears: u8,
    pub flag03_head_back: u8,
    pub flag04_neck: u8,
    pub flag17_face_overlay: u8,
    pub flag23_head_acc: u8,
    pub flag32_hair: u8,
    pub flag33_eyes: u8,
    pub flag34_beard: u8,
    pub flag37_brows_fringe: u8,
    /// Vanilla `hr_*` hair/ponytail/bun/braid submesh hide flags (`#60#..#69#`, `#75#`, `#76#`,
    /// `#78#`, `#79#`, `#80#`, `#95#`), matching vanilla `Row 870000` / full-face helms.
    pub hair_flags_60_95: [u8; 16],
    pub use_face_scale: bool,
}

impl FullHeadMaskFields {
    /// Target mask configuration hiding 100% of vanilla face/jaw/ears/back-head/eyes/brows/beard
    /// AND all `hr_*` hair/ponytail submeshes, while intentionally keeping vanilla ER `#04#` neck
    /// (`flag04_neck = 0`) visible so ER renders the lower neck natively with `P[ChrCustomize][Skin]`
    /// (seamless bare-chest and armor-collar match with zero baked beige collar seam).
    pub const FULL_HEAD_REPLACE: Self = Self {
        flag00_upper_face: 1,
        flag01_lower_jaw: 1,
        flag02_ears: 1,
        flag03_head_back: 1,
        flag04_neck: 0,
        flag17_face_overlay: 1,
        flag23_head_acc: 1,
        flag32_hair: 1,
        flag33_eyes: 1,
        flag34_beard: 1,
        flag37_brows_fringe: 1,
        hair_flags_60_95: [1; 16],
        use_face_scale: false,
    };

    fn read_from_param(row: &EQUIP_PARAM_PROTECTOR_ST) -> Self {
        Self {
            flag00_upper_face: row.invisible_flag_sex_ver00(),
            flag01_lower_jaw: row.invisible_flag_sex_ver01(),
            flag02_ears: row.invisible_flag_sex_ver02(),
            flag03_head_back: row.invisible_flag_sex_ver03(),
            flag04_neck: row.invisible_flag_sex_ver04(),
            flag17_face_overlay: row.invisible_flag_sex_ver17(),
            flag23_head_acc: row.invisible_flag_sex_ver23(),
            flag32_hair: row.invisible_flag_sex_ver32(),
            flag33_eyes: row.invisible_flag_sex_ver33(),
            flag34_beard: row.invisible_flag_sex_ver34(),
            flag37_brows_fringe: row.invisible_flag_sex_ver37(),
            hair_flags_60_95: [
                row.invisible_flag_sex_ver60(),
                row.invisible_flag_sex_ver61(),
                row.invisible_flag_sex_ver62(),
                row.invisible_flag_sex_ver63(),
                row.invisible_flag_sex_ver64(),
                row.invisible_flag_sex_ver65(),
                row.invisible_flag_sex_ver66(),
                row.invisible_flag_sex_ver67(),
                row.invisible_flag_sex_ver68(),
                row.invisible_flag_sex_ver69(),
                row.invisible_flag_sex_ver75(),
                row.invisible_flag_sex_ver76(),
                row.invisible_flag_sex_ver78(),
                row.invisible_flag_sex_ver79(),
                row.invisible_flag_sex_ver80(),
                row.invisible_flag_sex_ver95(),
            ],
            use_face_scale: row.use_face_scale(),
        }
    }

    fn write_to_param(self, row: &mut EQUIP_PARAM_PROTECTOR_ST) {
        row.set_invisible_flag_sex_ver00(self.flag00_upper_face);
        row.set_invisible_flag_sex_ver01(self.flag01_lower_jaw);
        row.set_invisible_flag_sex_ver02(self.flag02_ears);
        row.set_invisible_flag_sex_ver03(self.flag03_head_back);
        row.set_invisible_flag_sex_ver04(self.flag04_neck);
        row.set_invisible_flag_sex_ver17(self.flag17_face_overlay);
        row.set_invisible_flag_sex_ver23(self.flag23_head_acc);
        row.set_invisible_flag_sex_ver32(self.flag32_hair);
        row.set_invisible_flag_sex_ver33(self.flag33_eyes);
        row.set_invisible_flag_sex_ver34(self.flag34_beard);
        row.set_invisible_flag_sex_ver37(self.flag37_brows_fringe);
        row.set_invisible_flag_sex_ver60(self.hair_flags_60_95[0]);
        row.set_invisible_flag_sex_ver61(self.hair_flags_60_95[1]);
        row.set_invisible_flag_sex_ver62(self.hair_flags_60_95[2]);
        row.set_invisible_flag_sex_ver63(self.hair_flags_60_95[3]);
        row.set_invisible_flag_sex_ver64(self.hair_flags_60_95[4]);
        row.set_invisible_flag_sex_ver65(self.hair_flags_60_95[5]);
        row.set_invisible_flag_sex_ver66(self.hair_flags_60_95[6]);
        row.set_invisible_flag_sex_ver67(self.hair_flags_60_95[7]);
        row.set_invisible_flag_sex_ver68(self.hair_flags_60_95[8]);
        row.set_invisible_flag_sex_ver69(self.hair_flags_60_95[9]);
        row.set_invisible_flag_sex_ver75(self.hair_flags_60_95[10]);
        row.set_invisible_flag_sex_ver76(self.hair_flags_60_95[11]);
        row.set_invisible_flag_sex_ver78(self.hair_flags_60_95[12]);
        row.set_invisible_flag_sex_ver79(self.hair_flags_60_95[13]);
        row.set_invisible_flag_sex_ver80(self.hair_flags_60_95[14]);
        row.set_invisible_flag_sex_ver95(self.hair_flags_60_95[15]);
        row.set_use_face_scale(self.use_face_scale);
    }
}

/// Pure helper resolving which `EquipParamProtector` rows should have RAM full-head hide masks
/// enabled this simulation tick (persistent mod-loaded rows + active job rows; always empty on fault).
pub fn resolve_active_head_mask_rows(
    is_faulted: bool,
    persistent_rows: &[u32],
    active_job_rows: &[u32],
) -> Vec<u32> {
    if is_faulted {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(persistent_rows.len() + active_job_rows.len());
    for &id in persistent_rows.iter().chain(active_job_rows.iter()) {
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// Pure testable round-trip helper applying `FULL_HEAD_REPLACE` to a `FullHeadMaskFields` snapshot.
pub fn apply_full_head_mask_override(orig: FullHeadMaskFields) -> (FullHeadMaskFields, FullHeadMaskFields) {
    (orig, FullHeadMaskFields::FULL_HEAD_REPLACE)
}

#[derive(Debug, Clone, Copy)]
struct HeadMaskParamSnapshot {
    row_id: u32,
    param_file_ptr: usize,
    orig: FullHeadMaskFields,
}

static PERSISTENT_HEAD_MASK_ROWS: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static ACTIVE_HEAD_MASK_OVERRIDES: Mutex<Vec<HeadMaskParamSnapshot>> = Mutex::new(Vec::new());
static HEAD_MASK_APPLIED_COUNT: AtomicU32 = AtomicU32::new(0);

/// Register `EquipParamProtector` row IDs (e.g. bare head `10_000` + Jingasa `870_000`) whose
/// RAM-only full-head hide masks should stay active across weapon switches while this mod is loaded
/// (still restored bit-for-bit on fault or game exit, with zero disk edits).
pub fn register_persistent_head_replace_protectors(rows: &[u32]) {
    if rows.is_empty() {
        return;
    }
    let mut guard = PERSISTENT_HEAD_MASK_ROWS.lock();
    for &row_id in rows {
        if !guard.contains(&row_id) {
            guard.push(row_id);
        }
    }
}

/// Safely synchronize RAM-only `EquipParamProtector[row_id]` face/eye/hair/neck hide masks inside
/// `ChrIns_PreBehaviorSafe`: enables masks only while the active job requests them, and immediately
/// restores the exact vanilla snapshot on dormancy, job switch, or fault.
unsafe fn sync_full_head_protector_masks(desired_rows: &[u32]) {
    if desired_rows.is_empty() && HEAD_MASK_APPLIED_COUNT.load(Ordering::Acquire) == 0 {
        return;
    }

    let mut guard = ACTIVE_HEAD_MASK_OVERRIDES.lock();
    // Fast-path when steady: exact same row set already applied.
    if guard.len() == desired_rows.len()
        && guard.iter().all(|s| desired_rows.contains(&s.row_id))
    {
        return;
    }

    let Ok(repo) = SoloParamRepository::instance_mut() else {
        return;
    };
    let Some(param_file) = safe_solo_param_file_mut::<EquipParamProtector>(repo) else {
        return;
    };
    let pf_ptr = param_file as *const _ as usize;

    // 1. Restore any previously overridden rows that are no longer desired (or if ParamFile changed).
    let mut i = 0;
    while i < guard.len() {
        let snap = guard[i];
        if !desired_rows.contains(&snap.row_id) || snap.param_file_ptr != pf_ptr {
            if snap.param_file_ptr == pf_ptr {
                if let Some(row) = param_file.get_row_by_id_mut::<EQUIP_PARAM_PROTECTOR_ST>(snap.row_id) {
                    snap.orig.write_to_param(row);
                    logging::log_info(&format!(
                        "AnimBridge HeadMask RESTORED: EquipParamProtector[{}] #00#={} #02#={} #04#={} #17#={} #23#={} #33#={} use_face_scale={}",
                        snap.row_id,
                        snap.orig.flag00_upper_face,
                        snap.orig.flag02_ears,
                        snap.orig.flag04_neck,
                        snap.orig.flag17_face_overlay,
                        snap.orig.flag23_head_acc,
                        snap.orig.flag33_eyes,
                        snap.orig.use_face_scale,
                    ));
                }
            }
            guard.swap_remove(i);
        } else {
            i += 1;
        }
    }

    // 2. Apply full-head hide masks for any newly desired rows.
    for &row_id in desired_rows {
        if guard.iter().any(|s| s.row_id == row_id) {
            continue;
        }
        if let Some(row) = param_file.get_row_by_id_mut::<EQUIP_PARAM_PROTECTOR_ST>(row_id) {
            let orig = FullHeadMaskFields::read_from_param(row);
            FullHeadMaskFields::FULL_HEAD_REPLACE.write_to_param(row);
            guard.push(HeadMaskParamSnapshot {
                row_id,
                param_file_ptr: pf_ptr,
                orig,
            });
            logging::log_info(&format!(
                "AnimBridge HeadMask ACTIVE: EquipParamProtector[{row_id}] hidden vanilla face/eye/hair (#00#..#03#,#17#,#23#,#32#..#34#,#37#,#60#..#95#=1, #04#=0 native neck kept, use_face_scale=false; orig #00#={} #02#={} #04#={} #17#={} #23#={} #33#={})",
                orig.flag00_upper_face,
                orig.flag02_ears,
                orig.flag04_neck,
                orig.flag17_face_overlay,
                orig.flag23_head_acc,
                orig.flag33_eyes,
            ));
        }
    }

    HEAD_MASK_APPLIED_COUNT.store(guard.len() as u32, Ordering::Release);
}

#[derive(Debug, Clone, Copy)]
struct ScabbardParamSnapshot {
    row_id: u32,
    orig_left_1: i16,
    orig_disp_left_1: u8,
}

static ACTIVE_SCABBARD_OVERRIDE: Mutex<Option<ScabbardParamSnapshot>> = Mutex::new(None);
static ACTIVE_RDM_CRYSTAL_OVERRIDE: Mutex<pose_override::RdmCrystalAttachState> =
    Mutex::new(pose_override::RdmCrystalAttachState::new());
static ACTIVE_SCHOLAR_BOOK_OVERRIDE: Mutex<pose_override::ScholarBookAttachState> =
    Mutex::new(pose_override::ScholarBookAttachState::new());

/// Pure predicate deciding whether `WepAbsorpPosParam.left_1 = 21` should be active this frame.
pub fn should_enable_left_hand_scabbard_param(
    cur_anim_id: i32,
    configured_anim_ids: &[i32],
) -> bool {
    !configured_anim_ids.is_empty() && cur_anim_id > 0 && configured_anim_ids.contains(&cur_anim_id)
}

/// Safely toggle `WepAbsorpPosParam[row_id].left_1 = 21` + `disp_pos_type_left_1 = 1` (Left Hand
/// `L_Weapon`, verified from vanilla paired weapons `WepAbsorpPosParam[261]`!) in RAM ONLY while
/// a configured left-hand-scabbard animation (e.g. Samurai LB3) is active, restoring exact vanilla
/// values on the very first frame it exits, rolls, staggers, or deactivates.
unsafe fn sync_left_hand_scabbard_param(want_active: bool) {
    let mut guard = ACTIVE_SCABBARD_OVERRIDE.lock();
    if want_active {
        let Some(row_id) = read_active_weapon_absorp_param_id() else {
            return;
        };
        if let Some(snap) = *guard {
            if snap.row_id == row_id {
                return;
            }
            // Weapon absorp row changed while active: restore previous row before overriding new row.
            if let Ok(repo) = SoloParamRepository::instance_mut() {
                if let Some(param_file) = safe_solo_param_file_mut::<WepAbsorpPosParam>(repo) {
                    if let Some(prev) = param_file.get_row_by_id_mut::<WEP_ABSORP_POS_PARAM_ST>(snap.row_id) {
                        prev.set_left_1(snap.orig_left_1);
                        prev.set_disp_pos_type_left_1(snap.orig_disp_left_1);
                    }
                }
            }
            *guard = None;
        }
        let Ok(repo) = SoloParamRepository::instance_mut() else {
            return;
        };
        let Some(param_file) = safe_solo_param_file_mut::<WepAbsorpPosParam>(repo) else {
            return;
        };
        let Some(row) = param_file.get_row_by_id_mut::<WEP_ABSORP_POS_PARAM_ST>(row_id) else {
            return;
        };
        let orig_left_1 = row.left_1();
        let orig_disp_left_1 = row.disp_pos_type_left_1();
        let inv1 = row.wep_invisible_type_1();
        let orig_right_1 = row.right_1();
        row.set_left_1(21);
        row.set_disp_pos_type_left_1(1);
        *guard = Some(ScabbardParamSnapshot {
            row_id,
            orig_left_1,
            orig_disp_left_1,
        });
        logging::log_info(&format!(
            "AnimBridge LH-Scabbard ACTIVE: WepAbsorpPosParam[{row_id}] left_1 {orig_left_1}->21, disp_left_1 {orig_disp_left_1}->1 (inv1={inv1}, right_1={orig_right_1})"
        ));
    } else if let Some(snap) = guard.take() {
        if let Ok(repo) = SoloParamRepository::instance_mut() {
            if let Some(param_file) = safe_solo_param_file_mut::<WepAbsorpPosParam>(repo) {
                if let Some(row) = param_file.get_row_by_id_mut::<WEP_ABSORP_POS_PARAM_ST>(snap.row_id) {
                    row.set_left_1(snap.orig_left_1);
                    row.set_disp_pos_type_left_1(snap.orig_disp_left_1);
                    logging::log_info(&format!(
                        "AnimBridge LH-Scabbard RESTORED: WepAbsorpPosParam[{}] left_1={}, disp_left_1={}",
                        snap.row_id, snap.orig_left_1, snap.orig_disp_left_1
                    ));
                }
            }
        }
    }
}

/// Safely keep the Red Mage Focus Crystal (`wp_a_9250_1`, sub-model 1) attached to Left Hand
/// (`Dummy 21` / `L_Weapon`) across Idle/Walk/Strafe/Run/Sprint/Stop/Turn while
/// `PoseJobMode::RedMage` is active by patching ONLY `right_1`, `disp_pos_type_right_1`,
/// `both_1`, and `disp_pos_type_right_both_1` in RAM (`WepAbsorpPosParam`), disjoint from
/// `left_1` / `disp_pos_type_left_1` managed by `sync_left_hand_scabbard_param`.
/// Restores exact original bytes immediately on any exit from `PoseJobMode::RedMage`.
unsafe fn sync_red_mage_crystal_hand_param(want_active: bool) {
    let _ = panic::catch_unwind(panic::AssertUnwindSafe(|| {
        let mut guard = ACTIVE_RDM_CRYSTAL_OVERRIDE.lock();
        if !want_active && !guard.is_active() {
            return;
        }
        let target_row = if want_active {
            read_active_weapon_absorp_param_id()
        } else {
            None
        };
        if !guard.needs_sync(target_row) {
            return;
        }
        let Ok(repo) = SoloParamRepository::instance_mut() else {
            return;
        };
        let Some(param_file) = safe_solo_param_file_mut::<WepAbsorpPosParam>(repo) else {
            return;
        };
        let event = guard.sync_with(target_row, |row_id, write_fields| {
            let row = param_file.get_row_by_id_mut::<WEP_ABSORP_POS_PARAM_ST>(row_id)?;
            if let Some(fields) = write_fields {
                row.set_right_1(fields.right_1);
                row.set_disp_pos_type_right_1(fields.disp_pos_type_right_1);
                row.set_both_1(fields.both_1);
                row.set_disp_pos_type_right_both_1(fields.disp_pos_type_right_both_1);
                Some(fields)
            } else {
                Some(pose_override::CrystalParamFields {
                    right_1: row.right_1(),
                    disp_pos_type_right_1: row.disp_pos_type_right_1(),
                    both_1: row.both_1(),
                    disp_pos_type_right_both_1: row.disp_pos_type_right_both_1(),
                })
            }
        });
        drop(guard);

        match event {
            pose_override::CrystalSyncEvent::NoOp => {}
            pose_override::CrystalSyncEvent::Patched { row_id, original } => {
                logging::log_info(&format!(
                    "W09d RDM crystal hand attach: row={row_id} right_1=21 both_1=21 (orig right_1={} disp_r1={} both_1={} disp_b1={})",
                    original.right_1,
                    original.disp_pos_type_right_1,
                    original.both_1,
                    original.disp_pos_type_right_both_1,
                ));
            }
            pose_override::CrystalSyncEvent::Switched {
                restored_row_id,
                restored,
                patched_row_id,
                original,
            } => {
                logging::log_info(&format!(
                    "W09d RDM crystal hand attach: restored row={restored_row_id} (right_1={} disp_r1={} both_1={} disp_b1={})",
                    restored.right_1,
                    restored.disp_pos_type_right_1,
                    restored.both_1,
                    restored.disp_pos_type_right_both_1,
                ));
                logging::log_info(&format!(
                    "W09d RDM crystal hand attach: row={patched_row_id} right_1=21 both_1=21 (orig right_1={} disp_r1={} both_1={} disp_b1={})",
                    original.right_1,
                    original.disp_pos_type_right_1,
                    original.both_1,
                    original.disp_pos_type_right_both_1,
                ));
            }
            pose_override::CrystalSyncEvent::Restored { row_id, restored } => {
                logging::log_info(&format!(
                    "W09d RDM crystal hand attach: restored row={row_id} (right_1={} disp_r1={} both_1={} disp_b1={})",
                    restored.right_1,
                    restored.disp_pos_type_right_1,
                    restored.both_1,
                    restored.disp_pos_type_right_both_1,
                ));
            }
        }
    }));
}

/// Safely manage the Scholar dual-state codex (`wp_a_9330`) in RAM via `WepAbsorpPosParam`:
/// - `Open`: Model 0 (180° open codex) on right hand `DummyPoly 20`, Model 1 hidden (`-1`),
///   `right_hang_0 = -1`, `right_hang_1 = 2030` (native sheathe -> closed book on left waist).
/// - `ClosedWaist`: Model 0 hidden (`-1`), Model 1 (0° closed codex) on left waist `2030`.
/// Calls verified `UpdateSlotAttach (0x9eef30)` on state transition and restores original bytes
/// 100% verbatim on weapon switch / world exit / fault.
unsafe fn sync_scholar_book_attach_param(mode: Option<pose_override::ScholarBookMode>) {
    let _ = panic::catch_unwind(panic::AssertUnwindSafe(|| {
        let mut guard = ACTIVE_SCHOLAR_BOOK_OVERRIDE.lock();
        if mode.is_none() && !guard.is_active() {
            return;
        }
        let target = mode.and_then(|m| read_active_weapon_absorp_param_id().map(|id| (id, m)));
        if !guard.needs_sync(target) {
            return;
        }
        let Ok(repo) = SoloParamRepository::instance_mut() else {
            return;
        };
        let Some(param_file) = safe_solo_param_file_mut::<WepAbsorpPosParam>(repo) else {
            return;
        };
        let event = guard.sync_with(target, |row_id, write_fields| {
            let row = param_file.get_row_by_id_mut::<WEP_ABSORP_POS_PARAM_ST>(row_id)?;
            if let Some(f) = write_fields {
                row.set_right_0(f.right_0);
                row.set_disp_pos_type_right_0(f.disp_pos_type_right_0);
                row.set_both_0(f.both_0);
                row.set_disp_pos_type_right_both_0(f.disp_pos_type_right_both_0);
                row.set_right_hang_0(f.right_hang_0);
                row.set_disp_pos_type_right_hang_0(f.disp_pos_type_right_hang_0);
                row.set_right_1(f.right_1);
                row.set_disp_pos_type_right_1(f.disp_pos_type_right_1);
                row.set_both_1(f.both_1);
                row.set_disp_pos_type_right_both_1(f.disp_pos_type_right_both_1);
                row.set_right_hang_1(f.right_hang_1);
                row.set_disp_pos_type_right_hang_1(f.disp_pos_type_right_hang_1);
                Some(f)
            } else {
                Some(pose_override::ScholarBookParamFields {
                    right_0: row.right_0(),
                    disp_pos_type_right_0: row.disp_pos_type_right_0(),
                    both_0: row.both_0(),
                    disp_pos_type_right_both_0: row.disp_pos_type_right_both_0(),
                    right_hang_0: row.right_hang_0(),
                    disp_pos_type_right_hang_0: row.disp_pos_type_right_hang_0(),
                    right_1: row.right_1(),
                    disp_pos_type_right_1: row.disp_pos_type_right_1(),
                    both_1: row.both_1(),
                    disp_pos_type_right_both_1: row.disp_pos_type_right_both_1(),
                    right_hang_1: row.right_hang_1(),
                    disp_pos_type_right_hang_1: row.disp_pos_type_right_hang_1(),
                })
            }
        });
        drop(guard);

        match event {
            pose_override::ScholarBookSyncEvent::NoOp => {}
            pose_override::ScholarBookSyncEvent::Patched { row_id, mode } => {
                let refreshed = crate::appearance::refresh_weapon_attach();
                logging::log_info(&format!(
                    "W12a SCH codex attach: row={row_id} mode={mode:?} refreshed={refreshed}"
                ));
            }
            pose_override::ScholarBookSyncEvent::ModeChanged { row_id, from, to } => {
                let refreshed = crate::appearance::refresh_weapon_attach();
                logging::log_info(&format!(
                    "W12a SCH codex attach: row={row_id} {from:?}->{to:?} refreshed={refreshed}"
                ));
            }
            pose_override::ScholarBookSyncEvent::Switched {
                restored_row_id,
                patched_row_id,
                mode,
            } => {
                let refreshed = crate::appearance::refresh_weapon_attach();
                logging::log_info(&format!(
                    "W12a SCH codex attach: restored row={restored_row_id}, patched row={patched_row_id} mode={mode:?} refreshed={refreshed}"
                ));
            }
            pose_override::ScholarBookSyncEvent::Restored { row_id } => {
                let refreshed = crate::appearance::refresh_weapon_attach();
                logging::log_info(&format!(
                    "W12a SCH codex attach: restored row={row_id} refreshed={refreshed}"
                ));
            }
        }
    }));
}

/// Install the active job's animation binding table (called from `JobPlugin::on_activate`).
pub fn set_active_job_config(cfg: Option<&'static JobAnimConfig>) {
    let mut guard = ACTIVE_JOB_CONFIG.lock();
    *guard = cfg;
    if let Some(c) = cfg {
        let ptr = c.candidate_hkb_events.as_ptr() as usize;
        let prev = LAST_PROBED_CANDIDATES_PTR.swap(ptr, Ordering::AcqRel);
        if prev != ptr {
            HKB_PROBED.store(false, Ordering::Release);
        }
    } else {
        drop(guard);
        CAST_SLIDECAST_GLIDE_ALLOWED.store(false, Ordering::Release);
        let _ = panic::catch_unwind(|| unsafe {
            sync_left_hand_scabbard_param(false);
            sync_red_mage_crystal_hand_param(false);
            sync_scholar_book_attach_param(None);
        });
        cancel_mobility();
        cancel_auto_face();
        MMO_ATTACK.lock().cancel("job-dormant");
    }
}

/// Clear active job animation config & pending mobility when entering dormancy.
pub fn clear_active_job_config() {
    set_active_job_config(None);
}

#[derive(Debug, Clone)]
pub struct ResolvedHkbEvent {
    pub name: &'static str,
    pub label: &'static str,
    pub event_id: i32,
}

#[cfg(feature = "w09a-probe")]
pub const W09A_PROBES: [(&str, u32, i32, &str); 7] = [
    ("摇荡", 7503, 702_001, "W_FfxivRdmCastProbe"),
    ("回刺", 7504, 702_008, "W_FfxivRdm702008"),
    ("交击斩", 7512, 702_013, "W_FfxivRdm702013"),
    ("连攻", 7516, 702_017, "W_FfxivRdm702017"),
    ("短兵相接", 7506, 702_010, "W_FfxivRdm702010"),
    ("移转", 7515, 702_016, "W_FfxivRdm702016"),
    ("交剑", 16527, 702_036, "W_FfxivRdm702036"),
];
#[cfg(feature = "w09a-probe")]
static W09A_EVENT_IDS: [AtomicI32; W09A_PROBES.len()] =
    [const { AtomicI32::new(-1) }; W09A_PROBES.len()];

#[cfg(feature = "w09a-probe")]
fn is_w09a_probe_anim(anim_id: i32) -> bool {
    W09A_PROBES.iter().any(|&(_, _, slot, _)| slot == anim_id)
}

#[cfg(feature = "w09a-probe")]
fn is_w09a_rapier() -> bool {
    w09a_rapier_matches(crate::weapon_detect::read_live_main_hand_weapon())
}

#[cfg(feature = "w09a-probe")]
fn w09a_rapier_matches(weapon: crate::weapon_detect::RawWeaponSample) -> bool {
    weapon.valid
        && !weapon.is_mounted
        && !weapon.is_unarmed
        && weapon.arm_style_raw == 1
        && weapon.wep_type == crate::weapon_detect::WEP_TYPE_THRUSTING_SWORD
        && weapon.normalized_param_id / 10_000 == 502
}

#[cfg(feature = "w09a-probe")]
pub fn request_w09a_probe(index: usize) -> Result<(), &'static str> {
    let &(_, action, anim, event) = W09A_PROBES.get(index).ok_or("W09a 探针槽位无效")?;
    if !is_enabled() || !is_w09a_rapier() {
        return Err("请在地面右手单持普通刺剑（Rapier），并启用动作桥");
    }
    let id = W09A_EVENT_IDS[index].load(Ordering::Acquire);
    if id < 0 {
        return Err("W09a 动作事件尚未解析");
    }
    queue_resolved_play(action, event, id, anim, None);
    Ok(())
}

#[cfg(all(test, feature = "w09a-probe"))]
#[test]
fn w09a_probe_only_accepts_one_handed_main_rapier() {
    use crate::weapon_detect::{RawWeaponSample, WEP_TYPE_STAFF, WEP_TYPE_THRUSTING_SWORD};
    let rapier = RawWeaponSample {
        valid: true,
        is_unarmed: false,
        arm_style_raw: 1,
        wep_type: WEP_TYPE_THRUSTING_SWORD,
        normalized_param_id: 5_020_000,
        ..RawWeaponSample::default()
    };
    assert!(w09a_rapier_matches(rapier));
    assert!(w09a_rapier_matches(RawWeaponSample { normalized_param_id: 5_021_225, ..rapier }));
    assert!(!w09a_rapier_matches(RawWeaponSample { normalized_param_id: 5_030_000, ..rapier }));
    assert!(!w09a_rapier_matches(RawWeaponSample { wep_type: WEP_TYPE_STAFF, ..rapier }));
    assert!(!w09a_rapier_matches(RawWeaponSample { arm_style_raw: 3, ..rapier }));
    assert!(!w09a_rapier_matches(RawWeaponSample { is_mounted: true, ..rapier }));
    assert!(!w09a_rapier_matches(RawWeaponSample::default()));
}

#[derive(Debug, Clone, Copy)]
struct HkbDispatchFns {
    get_hkb_wrapper: GetHkbWrapperFn,
    lookup_event_id: LookupHkbEventIdFn,
    fire_event_by_id: FireHkbEventByIdFn,
}

#[inline]
fn is_valid_user_ptr<T>(addr: usize) -> bool {
    let align = align_of::<T>().clamp(1, 8);
    addr >= 0x10000 && addr < 0x0000_7FFF_FFFF_0000 && (addr % align) == 0
}

#[inline]
unsafe fn safe_owned_ref<'a, T>(field_ptr: *const OwnedPtr<T>) -> Option<&'a T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_ptr::<T>(raw) {
        return None;
    }
    Some(&*(raw as *const T))
}

#[inline]
unsafe fn safe_owned_mut<'a, T>(field_ptr: *mut OwnedPtr<T>) -> Option<&'a mut T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_ptr::<T>(raw) {
        return None;
    }
    Some(&mut *(raw as *mut T))
}

#[inline]
unsafe fn safe_opt_owned_mut<'a, T>(field_ptr: *mut Option<OwnedPtr<T>>) -> Option<&'a mut T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_ptr::<T>(raw) {
        return None;
    }
    Some(&mut *(raw as *mut T))
}

/// Encode an ASCII/UTF-8 event name to NUL-terminated UTF-16LE for `0xc15b40`.
pub fn encode_utf16_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0u16)).collect()
}

/// Resolve and prologue-verify the 3 un-obfuscated Elden Ring 1.16 HKB helper functions.
unsafe fn resolve_hkb_dispatch_fns() -> Option<HkbDispatchFns> {
    let base = GetModuleHandleA(PCSTR(ptr::null())).ok()?.0 as usize;
    if base < 0x10000 {
        return None;
    }

    let check = |rva: usize, expected: [u8; 8], name: &str| -> Option<usize> {
        let va = base.checked_add(rva)?;
        let actual = ptr::read_unaligned(va as *const [u8; 8]);
        if actual != expected {
            logging::log_error(&format!(
                "AnimBridge RVA prologue mismatch for {name} (rva={rva:#x}): expected={expected:02x?} actual={actual:02x?}"
            ));
            return None;
        }
        Some(va)
    };

    let va_get = check(RVA_GET_HKB_WRAPPER, PROLOGUE_GET_HKB_WRAPPER, "GetHkbWrapper")?;
    let va_lookup = check(
        RVA_LOOKUP_HKB_EVENT_ID,
        PROLOGUE_LOOKUP_HKB_EVENT_ID,
        "LookupHkbEventId",
    )?;
    let va_fire = check(
        RVA_FIRE_HKB_EVENT_BY_ID,
        PROLOGUE_FIRE_HKB_EVENT_BY_ID,
        "FireHkbEventById",
    )?;

    Some(HkbDispatchFns {
        get_hkb_wrapper: mem::transmute::<usize, GetHkbWrapperFn>(va_get),
        lookup_event_id: mem::transmute::<usize, LookupHkbEventIdFn>(va_lookup),
        fire_event_by_id: mem::transmute::<usize, FireHkbEventByIdFn>(va_fire),
    })
}

/// Look up the authoritative `SkillAnimBinding` in the currently active job's animation table.
pub fn lookup_skill_anim_binding(effective_action_id: u32) -> Option<&'static SkillAnimBinding> {
    let cfg = (*ACTIVE_JOB_CONFIG.lock())?;
    cfg.bindings
        .iter()
        .find(|b| b.action_id == effective_action_id)
}

/// Active job action_id -> pre-wired `c0000.hkb` event mapping (pure data-table lookup).
pub fn skill_hkb_event_name(effective_action_id: u32) -> Option<&'static str> {
    lookup_skill_anim_binding(effective_action_id).map(|b| b.hkb_event)
}

/// Pure skill -> bridge-enabled check against the currently active job's bindings.
pub fn skill_uses_anim_probe(effective_action_id: u32, bridge_enabled: bool) -> bool {
    bridge_enabled && skill_hkb_event_name(effective_action_id).is_some()
}

/// Build an Elden Ring `CSChrPhysicsModule::orientation` quaternion `(x, y, z, w)` whose forward
/// vector (`q * Vec3::NEG_Z`) faces horizontal direction `(dx, dz)`.
pub fn orientation_facing_dir_xz(dx: f32, dz: f32) -> Option<(f32, f32, f32, f32)> {
    let len_sq = dx * dx + dz * dz;
    if !len_sq.is_finite() || len_sq < 1e-6 {
        return None;
    }
    let inv = len_sq.sqrt().recip();
    let nx = dx * inv;
    let nz = dz * inv;
    // Quat::from_rotation_y(yaw) * (0, 0, -1) = (-sin(yaw), 0, -cos(yaw))
    let yaw = (-nx).atan2(-nz);
    let q = Quat::from_rotation_y(yaw);
    Some((q.x, q.y, q.z, q.w))
}

/// Pure math for unlocked forward gap-closer root-motion scaling (e.g. `必杀剑·晓天 7492` with no target).
/// Clamps into safe Havok collision bounds `[0.50, 1.45]` so unlocked dashes cover full range without wall clipping.
pub fn compute_dash_unlocked_multiplier(unlocked_multiplier: f32) -> f32 {
    if !unlocked_multiplier.is_finite() || unlocked_multiplier <= 0.0 {
        return 1.35;
    }
    unlocked_multiplier.clamp(0.50, 1.45)
}

/// Compute safe dynamic Havok `motion_multiplier` for `必杀剑·晓天` (`7492`) so its baked
/// forward root motion (`base_dash_m = 8.5m`) lands cleanly at `stop_dist_m` in front of a locked
/// target and brakes to `0.0` once inside melee range (zero enemy clipping, zero wall bypass).
pub fn compute_gyoten_motion_multiplier(dist_m: f32, stop_dist_m: f32, base_dash_m: f32) -> f32 {
    if !dist_m.is_finite() || !stop_dist_m.is_finite() || base_dash_m <= 0.1 {
        return 1.35;
    }
    if dist_m <= stop_dist_m {
        return 0.0;
    }
    ((dist_m - stop_dist_m) / base_dash_m).clamp(0.0, 1.45)
}

/// Only trigger custom animation playback for explicit player/UI skill commands, never when
/// echoing a native Souls LMB light attack (`ActionSource::SoulsAnim`).
pub const fn should_trigger_bridge_for_source(source: ActionSource) -> bool {
    match source {
        ActionSource::Hotkey | ActionSource::MmoHotbar | ActionSource::DebugUi => true,
        ActionSource::SoulsAnim => false,
    }
}

fn is_registered_job_anim(anim_id: i32) -> bool {
    if anim_id <= 0 {
        return false;
    }
    ACTIVE_JOB_CONFIG
        .lock()
        .map(|cfg| cfg.bindings.iter().any(|b| b.expected_anim_id == anim_id))
        .unwrap_or(false)
}

/// Returns true if `anim_id` looks like a real gameplay action animation (non-idle, non-locomotion, non-roll).
pub fn is_action_anim_candidate(anim_id: i32) -> bool {
    if anim_id <= 0 || game_state::is_roll_anim(anim_id) {
        return false;
    }
    if game_state::is_ffxiv_custom_anim(anim_id) || is_registered_job_anim(anim_id) {
        return true;
    }
    let local = anim_id % 100_000;
    // Exclude neutral idle (0) and generic idle/locomotion (1..=22_999),
    // except verified clean Event slots registered below 23_000 (e.g. a000_006002).
    local >= 23_000 || local == 6_002
}

/// Returns true when firing a `W_EventXXXXX` while Havok Behavior is already inside that exact
/// same `EventXXXXX` state (e.g. `7488 天下五剑` -> immediate `16485 回返五剑` on `W_Event65012`,
/// or `36965 天道五剑` -> `36967 天道回返五剑` on `W_Event60220`). Because vanilla `c0000.hkx`
/// `EventXXXXX` states ignore self-transitions, we bounce through `W_Idle` first so the retrigger
/// starts cleanly from frame 0.
pub fn needs_w_event_idle_bounce(
    event_name: &str,
    expected_anim_id: i32,
    cur_anim_id: i32,
    idle_event_id: i32,
) -> bool {
    idle_event_id >= 0
        && expected_anim_id > 0
        && cur_anim_id == expected_anim_id
        && event_name.starts_with("W_Event")
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimTriggerPhase {
    Idle = 0,
    SubmitRequest = 1,
    Observing = 2,
    BounceToIdle = 3,
}

impl AnimTriggerPhase {
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::SubmitRequest,
            2 => Self::Observing,
            3 => Self::BounceToIdle,
            _ => Self::Idle,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::SubmitRequest => "Submitting",
            Self::Observing => "Observing",
            Self::BounceToIdle => "BouncingIdle",
        }
    }
}

/// Snapshot of relevant simulation-frame state fed into the pure observer state machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct ObserveSample {
    pub live_anim_id: i32,
    pub play_time: f32,
    pub anim_length: f32,
    pub is_dodging: bool,
    pub sp_move_pressed: bool,
    pub possible_cancel_sp_move: bool,
    pub possible_cancel_rolling: bool,
    pub cancel_disable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ObserveDecision {
    Continue,
    Started {
        observed_anim_id: i32,
        latency_frames: u32,
        anim_length: f32,
    },
    RollCancelled {
        from_anim_id: i32,
        roll_anim_id: i32,
        at_time_sec: f32,
    },
    Ended {
        from_anim_id: i32,
        next_anim_id: i32,
        max_play_time: f32,
        anim_length: f32,
    },
    TimedOut {
        last_seen_anim_id: i32,
    },
}

/// Pure testable state tracker for one HKB-event-triggered animation lifecycle.
/// Supports dynamic discovery of the exact `CSChrTimeActModule::anim_id` (e.g. `29033000` -> `29033005`)
/// so `ActionTimeline::sync_external_anim` binds automatically to the live clip!
#[derive(Debug, Clone, Copy)]
pub struct AnimObserveTracker {
    pub pre_submit_anim_id: i32,
    pub pre_submit_play_time: f32,
    pub pre_start_max_play_time: f32,
    pub observed_anim_id: Option<i32>,
    pub frames_elapsed: u32,
    pub max_play_time: f32,
    pub observed_length: f32,
}

impl AnimObserveTracker {
    pub fn new(pre_submit_anim_id: i32, pre_submit_play_time: f32) -> Self {
        Self {
            pre_submit_anim_id,
            pre_submit_play_time,
            pre_start_max_play_time: pre_submit_play_time.max(0.0),
            observed_anim_id: None,
            frames_elapsed: 0,
            max_play_time: 0.0,
            observed_length: 0.0,
        }
    }

    pub fn step(&mut self, s: ObserveSample) -> ObserveDecision {
        self.frames_elapsed = self.frames_elapsed.saturating_add(1);
        let is_roll_now = s.is_dodging || game_state::is_roll_anim(s.live_anim_id);

        if let Some(active_id) = self.observed_anim_id {
            // Check roll cancel first!
            if is_roll_now {
                return ObserveDecision::RollCancelled {
                    from_anim_id: active_id,
                    roll_anim_id: s.live_anim_id,
                    at_time_sec: self.max_play_time,
                };
            }

            // Still inside our triggered animation (or chained phase like R2 Start -> R2 Release in same 33xxx family)
            let same_clip = s.live_anim_id == active_id;
            let chained_action = !same_clip
                && is_action_anim_candidate(s.live_anim_id)
                && (s.live_anim_id / 1000 == active_id / 1000);

            if same_clip || chained_action {
                if chained_action {
                    self.observed_anim_id = Some(s.live_anim_id);
                    self.max_play_time = s.play_time.max(0.0);
                    self.observed_length = s.anim_length.max(0.0);
                    return ObserveDecision::Started {
                        observed_anim_id: s.live_anim_id,
                        latency_frames: self.frames_elapsed,
                        anim_length: self.observed_length,
                    };
                }
                if s.play_time.is_finite() && s.play_time > self.max_play_time {
                    self.max_play_time = s.play_time;
                }
                if s.anim_length.is_finite() && s.anim_length > self.observed_length {
                    self.observed_length = s.anim_length;
                }
                if self.frames_elapsed >= MAX_OBSERVE_FRAMES {
                    return ObserveDecision::Ended {
                        from_anim_id: active_id,
                        next_anim_id: s.live_anim_id,
                        max_play_time: self.max_play_time,
                        anim_length: self.observed_length,
                    };
                }
                return ObserveDecision::Continue;
            }

            // Returned to idle / locomotion / other state
            return ObserveDecision::Ended {
                from_anim_id: active_id,
                next_anim_id: s.live_anim_id,
                max_play_time: self.max_play_time,
                anim_length: self.observed_length,
            };
        }

        // Not started yet: detect transition into a new action animation (or restart of same action animation).
        // Track peak play_time observed while waiting for Havok's ~10f transition latency so even 5Hz
        // rapid same-state re-triggers (when pre_submit_play_time was ~0.000..0.033s) reliably see the drop back to 0.000s!
        let changed_to_action =
            s.live_anim_id != self.pre_submit_anim_id && is_action_anim_candidate(s.live_anim_id);
        let peak_same_time = self.pre_submit_play_time.max(self.pre_start_max_play_time);
        let restarted_same_action = s.live_anim_id == self.pre_submit_anim_id
            && is_action_anim_candidate(s.live_anim_id)
            && (s.play_time + 0.025 < peak_same_time);

        if s.live_anim_id == self.pre_submit_anim_id && s.play_time.is_finite() {
            if s.play_time > self.pre_start_max_play_time {
                self.pre_start_max_play_time = s.play_time;
            }
        }

        if changed_to_action || restarted_same_action {
            self.observed_anim_id = Some(s.live_anim_id);
            self.max_play_time = s.play_time.max(0.0);
            self.observed_length = s.anim_length.max(0.0);
            return ObserveDecision::Started {
                observed_anim_id: s.live_anim_id,
                latency_frames: self.frames_elapsed,
                anim_length: self.observed_length,
            };
        }

        if self.frames_elapsed >= START_TIMEOUT_FRAMES {
            return ObserveDecision::TimedOut {
                last_seen_anim_id: s.live_anim_id,
            };
        }

        ObserveDecision::Continue
    }
}

static TASK_REGISTERED: AtomicBool = AtomicBool::new(false);
static HKB_PROBED: AtomicBool = AtomicBool::new(false);
static BRIDGE_ENABLED: AtomicBool = AtomicBool::new(true);

static TRIGGER_PHASE: AtomicU8 = AtomicU8::new(AnimTriggerPhase::Idle as u8);
static SELECTED_EVENT_IDX: AtomicUsize = AtomicUsize::new(0);
static PENDING_EVENT_ID: AtomicI32 = AtomicI32::new(-1);
static PENDING_EXPECTED_ANIM_ID: AtomicI32 = AtomicI32::new(-1);
static PENDING_SKILL_ACTION_ID: AtomicU32 = AtomicU32::new(7480);
static BOUNCE_WAIT_FRAMES: AtomicU32 = AtomicU32::new(0);
static ACTIVE_OWNED_ANIM_ID: AtomicI32 = AtomicI32::new(-1);
static NEWLY_OBSERVED_ANIM_ID: AtomicI32 = AtomicI32::new(-1);
static NEWLY_OBSERVED_SKILL_ACTION_ID: AtomicU32 = AtomicU32::new(7480);

static REQUEST_COUNT: AtomicU64 = AtomicU64::new(0);
static STARTED_COUNT: AtomicU64 = AtomicU64::new(0);
static ROLL_CANCEL_COUNT: AtomicU64 = AtomicU64::new(0);
static TIMEOUT_COUNT: AtomicU64 = AtomicU64::new(0);
static IDLE_EVENT_ID: AtomicI32 = AtomicI32::new(-1);
static PENDING_CANCEL_CAST_TO_IDLE: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy)]
struct ActiveMobilityState {
    action_id: u32,
    expected_anim_id: i32,
    kind: MobilityMotionKind,
    target_pos: Option<Vec3>,
    target_handle: Option<TargetHandleKey>,
    stop_dist: f32,
    latched_scale: Option<f32>,
    seen_anim: bool,
    miss_frames: u32,
    frames_alive: u32,
}

/// Default simulation frames (~133ms @ 60Hz) to hold Frame-0 target facing while Havok
/// transitions into the cast/attack clip; cancelled immediately on roll/stagger/death/menu.
pub const DEFAULT_AUTO_FACE_FRAMES: u32 = 8;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AutoFaceRequest {
    pub target_pos: Vec3,
    pub frames_remaining: u32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum AutoFaceStep {
    Idle,
    ApplyOrientation(f32, f32, f32, f32),
    Cancelled,
}

/// Returns `true` if `anim_id` belongs to Elden Ring `c0000` hitstun/stagger/guard-break/death
/// animation families (`10000..=14999` or `17000..=17999`).
pub const fn is_stagger_or_death_anim(anim_id: i32) -> bool {
    if anim_id <= 0 {
        return false;
    }
    let local = anim_id % 100_000;
    (local >= 10_000 && local <= 14_999) || (local >= 17_000 && local <= 17_999)
}

/// Pure, unit-testable step function for the zero-MinHook auto-face state machine (`W06a-R1` Gate c).
///
/// Immediately cancels and returns `AutoFaceStep::Cancelled` on dodge roll, hitstun/stagger, or death.
/// Otherwise computes the exact ER `-Z`-forward quaternion facing `(target_pos - player_pos)` in XZ.
pub fn step_auto_face_state(
    state: &mut Option<AutoFaceRequest>,
    player_pos: Vec3,
    is_dodging: bool,
    cur_anim_id: i32,
    player_hp: i32,
    decrement: bool,
) -> AutoFaceStep {
    let Some(mut req) = *state else {
        return AutoFaceStep::Idle;
    };
    if is_dodging
        || game_state::is_roll_anim(cur_anim_id)
        || player_hp <= 0
        || is_stagger_or_death_anim(cur_anim_id)
    {
        *state = None;
        return AutoFaceStep::Cancelled;
    }
    if req.frames_remaining == 0 {
        *state = None;
        return AutoFaceStep::Idle;
    }
    let dx = req.target_pos.x - player_pos.x;
    let dz = req.target_pos.z - player_pos.z;
    let Some((qx, qy, qz, qw)) = orientation_facing_dir_xz(dx, dz) else {
        *state = None;
        return AutoFaceStep::Idle;
    };
    if decrement {
        req.frames_remaining = req.frames_remaining.saturating_sub(1);
        if req.frames_remaining == 0 {
            *state = None;
        } else {
            *state = Some(req);
        }
    }
    AutoFaceStep::ApplyOrientation(qx, qy, qz, qw)
}

static AUTO_FACE_ACTIVE: AtomicBool = AtomicBool::new(false);
static AUTO_FACE_STATE: Mutex<Option<AutoFaceRequest>> = Mutex::new(None);
static AUTO_FACE_REQUESTS: AtomicU64 = AtomicU64::new(0);
static AUTO_FACE_CANCELS: AtomicU64 = AtomicU64::new(0);

/// Cross-job generic zero-MinHook request to snap/hold the player model's horizontal facing toward
/// `target_pos` on Frame 0 of a skill cast (`W06a-R1` Gate c).
///
/// Executed inside existing `ChrIns_PreBehaviorSafe` & `ChrIns_BehaviorSafe` barriers with full
/// `catch_unwind` and pointer validation. Automatically yields immediately on roll, stagger, death,
/// menu open, or job dormancy.
pub fn request_face_target_pos(target_pos: Vec3, duration_frames: u32) {
    if !(target_pos.x.is_finite() && target_pos.z.is_finite()) {
        return;
    }
    let frames = if duration_frames == 0 {
        DEFAULT_AUTO_FACE_FRAMES
    } else {
        duration_frames.clamp(1, 30)
    };
    *AUTO_FACE_STATE.lock() = Some(AutoFaceRequest {
        target_pos,
        frames_remaining: frames,
    });
    AUTO_FACE_ACTIVE.store(true, Ordering::Release);
    AUTO_FACE_REQUESTS.fetch_add(1, Ordering::Relaxed);
}

/// Immediately cancel any active auto-face request and return 100% orientation control to vanilla.
pub fn cancel_auto_face() {
    if AUTO_FACE_ACTIVE.swap(false, Ordering::AcqRel) {
        *AUTO_FACE_STATE.lock() = None;
        AUTO_FACE_CANCELS.fetch_add(1, Ordering::Relaxed);
    } else {
        *AUTO_FACE_STATE.lock() = None;
    }
}

/// Return `(total_requests, total_cancels)` for `[F10]` & telemetry logs.
pub fn auto_face_diagnostics() -> (u64, u64) {
    (
        AUTO_FACE_REQUESTS.load(Ordering::Relaxed),
        AUTO_FACE_CANCELS.load(Ordering::Relaxed),
    )
}

/// Apply pending auto-face orientation inside a single-threaded safe `CSTaskImp` barrier.
unsafe fn apply_pending_auto_face_in_task(decrement: bool) {
    if !AUTO_FACE_ACTIVE.load(Ordering::Acquire) {
        return;
    }
    if overlay::is_faulted() {
        cancel_auto_face();
        return;
    }
    let Ok(world) = WorldChrMan::instance_mut() else {
        return;
    };
    let Some(player) = safe_opt_owned_mut(ptr::addr_of_mut!(world.main_player)) else {
        return;
    };
    let Some(modules) = safe_owned_mut(ptr::addr_of_mut!(player.chr_ins.modules)) else {
        return;
    };
    let Some(physics) = safe_owned_mut(ptr::addr_of_mut!(modules.physics)) else {
        return;
    };
    let cur_anim_id = safe_owned_ref(ptr::addr_of!(modules.time_act))
        .map(|ta| {
            let idx = (ta.read_idx as usize).min(ta.anim_queue.len() - 1);
            ta.anim_queue[idx].anim_id
        })
        .unwrap_or(-1);
    let is_dodging = safe_owned_ref(ptr::addr_of!(modules.action_flag))
        .map(|af| af.action_modifiers_flags.dodging())
        .unwrap_or(false);
    let player_hp = safe_owned_ref(ptr::addr_of!(modules.data))
        .map(|d| d.hp)
        .unwrap_or(1);
    let player_pos = Vec3::new(physics.position.0, physics.position.1, physics.position.2);
    if !player_pos.is_finite() {
        return;
    }

    let mut guard = AUTO_FACE_STATE.lock();
    let step = step_auto_face_state(
        &mut *guard,
        player_pos,
        is_dodging,
        cur_anim_id,
        player_hp,
        decrement,
    );
    let still_active = guard.is_some();
    drop(guard);

    match step {
        AutoFaceStep::ApplyOrientation(qx, qy, qz, qw) => {
            let q = ErQuaternion(qx, qy, qz, qw);
            physics.orientation = q;
            physics.interpolated_orientation = q;
            if !still_active {
                AUTO_FACE_ACTIVE.store(false, Ordering::Release);
            }
        }
        AutoFaceStep::Cancelled => {
            AUTO_FACE_ACTIVE.store(false, Ordering::Release);
            AUTO_FACE_CANCELS.fetch_add(1, Ordering::Relaxed);
        }
        AutoFaceStep::Idle => {
            AUTO_FACE_ACTIVE.store(false, Ordering::Release);
        }
    }
}

static MOBILITY_ACTIVE: AtomicBool = AtomicBool::new(false);
static MOBILITY_STATE: Mutex<Option<ActiveMobilityState>> = Mutex::new(None);

/// Notify the zero-MinHook `ChrIns_BehaviorSafe` mobility controller when a mobility skill
/// declared in the active job's `JobAnimConfig::mobility_configs` is cast.
pub fn notify_mobility_cast(action_id: u32, target_pos: Option<Vec3>, target_radius: f32) {
    arm_mobility(action_id, target_pos, None, target_radius);
}

/// Keep the motion locked to the same target that owns the combat hit.
pub fn notify_targeted_mobility_cast(
    action_id: u32,
    target_handle: TargetHandleKey,
    target_pos: Vec3,
    target_radius: f32,
) {
    arm_mobility(action_id, Some(target_pos), Some(target_handle), target_radius);
}

fn arm_mobility(
    action_id: u32,
    target_pos: Option<Vec3>,
    target_handle: Option<TargetHandleKey>,
    target_radius: f32,
) {
    let mob_cfg = {
        let guard = ACTIVE_JOB_CONFIG.lock();
        guard.and_then(|c| c.mobility_configs.iter().find(|m| m.action_id == action_id).copied())
    };
    let Some(mob) = mob_cfg else {
        return;
    };
    let stop_dist = (target_radius.clamp(0.3, 2.0) + 1.25).clamp(1.75, 3.25);
    *MOBILITY_STATE.lock() = Some(ActiveMobilityState {
        action_id,
        expected_anim_id: mob.expected_anim_id,
        kind: mob.kind,
        target_pos,
        target_handle,
        stop_dist,
        latched_scale: None,
        seen_anim: false,
        miss_frames: 0,
        frames_alive: 0,
    });
    MOBILITY_ACTIVE.store(true, Ordering::Release);
    logging::log_info(&format!(
        "MobilityBridge armed: action={action_id} anim={} locked={} stop_dist={stop_dist:.2}m",
        mob.expected_anim_id,
        target_pos.is_some()
    ));
}

/// Refresh locked target position each frame while a mobility dash is active.
pub fn update_mobility_target_pos(target: Option<(TargetHandleKey, Vec3)>) {
    if !MOBILITY_ACTIVE.load(Ordering::Acquire) {
        return;
    }
    if let Some(ref mut st) = *MOBILITY_STATE.lock() {
        if let Some((handle, pos)) = target {
            if st.target_handle.is_none() || st.target_handle == Some(handle) {
                st.target_pos = Some(pos);
            }
        }
    }
}

/// Clear pending movement while leaving the simulation task armed to restore the multiplier.
pub fn cancel_mobility() {
    *MOBILITY_STATE.lock() = None;
}

/// Request immediate return to `W_Idle` if the player is currently in Iaijutsu Phase-1 cast sheathe
/// (`60525`) and interrupted cast via movement (non-roll).
pub fn request_cancel_cast_anim() {
    if IDLE_EVENT_ID.load(Ordering::Acquire) >= 0 {
        PENDING_CANCEL_CAST_TO_IDLE.store(true, Ordering::Release);
    }
}

static HKB_FNS: Mutex<Option<HkbDispatchFns>> = Mutex::new(None);
static RESOLVED_EVENTS: Mutex<Vec<ResolvedHkbEvent>> = Mutex::new(Vec::new());
static PENDING_EVENT_NAME: Mutex<Option<&'static str>> = Mutex::new(None);
static OBSERVE_STATE: Mutex<Option<AnimObserveTracker>> = Mutex::new(None);
static LAST_MSG: Mutex<Option<String>> = Mutex::new(None);

#[derive(Debug, Clone)]
pub struct AnimBridgeDiagnostics {
    pub task_registered: bool,
    pub hkb_probed: bool,
    pub hkb_fns_ready: bool,
    pub enabled: bool,
    pub phase: AnimTriggerPhase,
    pub selected_event_idx: usize,
    pub resolved_events: Vec<ResolvedHkbEvent>,
    pub active_owned_anim_id: i32,
    pub requests: u64,
    pub started_count: u64,
    pub roll_cancel_count: u64,
    pub timeout_count: u64,
    pub last_message: String,
}

pub fn diagnostics() -> AnimBridgeDiagnostics {
    AnimBridgeDiagnostics {
        task_registered: TASK_REGISTERED.load(Ordering::Acquire),
        hkb_probed: HKB_PROBED.load(Ordering::Acquire),
        hkb_fns_ready: HKB_FNS.lock().is_some(),
        enabled: BRIDGE_ENABLED.load(Ordering::Acquire),
        phase: AnimTriggerPhase::from_u8(TRIGGER_PHASE.load(Ordering::Acquire)),
        selected_event_idx: SELECTED_EVENT_IDX.load(Ordering::Acquire),
        resolved_events: RESOLVED_EVENTS.lock().clone(),
        active_owned_anim_id: ACTIVE_OWNED_ANIM_ID.load(Ordering::Acquire),
        requests: REQUEST_COUNT.load(Ordering::Relaxed),
        started_count: STARTED_COUNT.load(Ordering::Relaxed),
        roll_cancel_count: ROLL_CANCEL_COUNT.load(Ordering::Relaxed),
        timeout_count: TIMEOUT_COUNT.load(Ordering::Relaxed),
        last_message: LAST_MSG
            .lock()
            .clone()
            .unwrap_or_else(|| "Idle".to_string()),
    }
}

pub fn is_enabled() -> bool {
    BRIDGE_ENABLED.load(Ordering::Acquire)
}

pub fn set_enabled(enabled: bool) {
    BRIDGE_ENABLED.store(enabled, Ordering::Release);
}

pub fn select_event_index(idx: usize) {
    let guard = RESOLVED_EVENTS.lock();
    if let Some(ev) = guard.get(idx) {
        SELECTED_EVENT_IDX.store(idx, Ordering::Release);
        logging::log_info(&format!(
            "AnimBridge selected HKB event #{idx}: '{}' (id={})",
            ev.name, ev.event_id
        ));
    }
}

/// Returns true if `anim_id` is currently owned/driven by `anim_bridge` so Souls-mode
/// `LightAttackAnimDetector` does not self-retrigger on bridge-launched animations.
pub fn is_anim_owned_by_bridge(anim_id: i32) -> bool {
    let owned = ACTIVE_OWNED_ANIM_ID.load(Ordering::Acquire);
    owned > 0 && anim_id == owned
}

/// Consume the most recently started `(skill_action_id, live_anim_id)` (if any) so `overlay.rs`
/// can bind it to the active `AvfxPlayer` cast & `ActionTimeline::sync_external_anim`.
pub fn take_newly_observed_binding() -> Option<(u32, i32)> {
    let id = NEWLY_OBSERVED_ANIM_ID.swap(-1, Ordering::AcqRel);
    if id > 0 {
        let skill_id = NEWLY_OBSERVED_SKILL_ACTION_ID.load(Ordering::Acquire);
        Some((skill_id, id))
    } else {
        None
    }
}

fn set_msg(msg: String) {
    *LAST_MSG.lock() = Some(msg);
}

/// Lazily register our single simulation-thread task at `CSTaskGroupIndex::ChrIns_PreBehaviorSafe`
/// (single-threaded safe barrier immediately before `HavokBehavior`, ZERO MinHooks, full `catch_unwind`).
pub fn ensure_task_registered() {
    if TASK_REGISTERED.load(Ordering::Acquire) {
        return;
    }
    let res = panic::catch_unwind(|| {
        if let Ok(cs_task) = unsafe { CSTaskImp::instance() } {
            if TASK_REGISTERED
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                let fns = unsafe { resolve_hkb_dispatch_fns() };
                let fns_ok = fns.is_some();
                *HKB_FNS.lock() = fns;
                let glide_native = if fns_ok {
                    unsafe { resolve_skill_glide_native() }
                } else {
                    None
                };
                let mut glide = SkillGlideState::new();
                let mut movement_cancel = MovementCancelLatch::default();
                let ground_ray_supported = unsafe { verifies_ground_raycast() };

                let handle = cs_task.run_recurring(
                    move |_task_data: &FD4TaskData| {
                        let _ = panic::catch_unwind(panic::AssertUnwindSafe(|| {
                            step_anim_bridge_task(&mut movement_cancel);
                        }));
                    },
                    CSTaskGroupIndex::ChrIns_PreBehaviorSafe,
                );
                mem::forget(handle);

                // The character task may stop running after returning to the title menu.
                let title_handle = cs_task.run_recurring(
                    move |_task_data: &FD4TaskData| {
                        let _ = panic::catch_unwind(|| {
                            if !seal_sfx::scholar_active() || overlay::is_faulted() {
                                seal_sfx::sync_in_simulation(false);
                            }
                        });
                    },
                    CSTaskGroupIndex::TaskLineIdx_InGame_TitleMenuStep,
                );
                mem::forget(title_handle);

                let mob_handle = cs_task.run_recurring(
                    move |_task_data: &FD4TaskData| {
                        let result = panic::catch_unwind(panic::AssertUnwindSafe(|| {
                            if ground_ray_supported {
                                ground_aim::step(cast_ground_ray);
                            }
                            step_mobility_behavior_safe();
                            if let Some(native) = glide_native {
                                glide.step += 1;
                                mmo_attack::step_in_task(glide.step);
                                if skill_glide_behavior_safe(native, &mut glide).is_none() {
                                    glide.stop();
                                }
                            }
                        }));
                        if let Err(payload) = result {
                            glide.stop();
                            MMO_ATTACK.lock().cancel("barrier-fault");
                            overlay::trip_fault("anim_bridge::BehaviorSafe", payload);
                        }
                    },
                    CSTaskGroupIndex::ChrIns_BehaviorSafe,
                );
                mem::forget(mob_handle);
                crate::appearance::register(cs_task);

                let glide_supported = glide_native.is_some();
                mmo_attack::GLIDE_READY.store(glide_supported, Ordering::Release);
                logging::log_info(&format!(
                    "AnimBridge registered CSTaskImp recurring tasks at ChrIns_PreBehaviorSafe + ChrIns_BehaviorSafe (0 MinHooks, hkb_fns_ready={fns_ok}, skill_glide_r5={glide_supported}, entry=0x45c8b0)"
                ));
                set_msg(format!(
                    "CSTask registered (ChrIns_PreBehaviorSafe, hkb_fns={fns_ok})"
                ));
            }
        }
    });
    if let Err(e) = res {
        overlay::trip_fault("anim_bridge::ensure_task_registered", e);
    }
}

unsafe fn verifies_ground_raycast() -> bool {
    // The existing executable SHA gate runs before task registration. The pinned
    // 1.16 RVA and entry bytes match CSPhysWorld::cast_ray in fromsoftware-rs.
    const RVA: usize = 0xc722c0;
    const ENTRY: [u8; 12] = [0x40, 0x55, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55, 0x41, 0x56, 0x41, 0x57];
    let module = GetModuleHandleA(PCSTR(ptr::null())).ok();
    let verified = module.is_some_and(|base| {
        let entry = (base.0 as usize + RVA) as *const u8;
        std::slice::from_raw_parts(entry, ENTRY.len()) == ENTRY
    });
    if !verified {
        logging::log_warn("Ground targeting disabled: CSPhysWorld::cast_ray signature mismatch");
    }
    verified
}

fn cast_ground_ray(ray: GroundRay) -> Option<Vec3> {
    if overlay::is_faulted() {
        return None;
    }
    unsafe {
        let world = WorldChrMan::instance().ok()?;
        let player = safe_owned_ref(ptr::addr_of!(world.main_player).cast::<OwnedPtr<PlayerIns>>())?;
        let modules = safe_owned_ref(ptr::addr_of!(player.chr_ins.modules))?;
        let physics = safe_owned_ref(ptr::addr_of!(modules.physics))?;
        let p = physics.position;
        if !(Vec3::new(p.0, p.1, p.2).distance_squared(ray.player) <= 4.0) {
            return None;
        }
        let havok = CSHavokMan::instance().ok()?;
        let physics_world = safe_owned_ref(ptr::addr_of!(havok.phys_world))?;
        ray.cast(|origin, delta| {
            // Native terrain/camera collision call at 0x3fbcc9 with PlayerIns excluded.
            const WORLD_COLLISION_FILTER: u32 = 0x0200_0058;
            let hit = physics_world.cast_ray(
                WORLD_COLLISION_FILTER,
                &HavokPosition::from_xyz(origin.x, origin.y, origin.z),
                PositionDelta(delta.x, delta.y, delta.z),
                player,
            )?;
            Some(Vec3::new(hit.0, hit.1, hit.2))
        })
    }
}

/// Queue a specific resolved `c0000.hkb` event for the given Samurai skill action_id.
/// For `雪风 (7480)`, honors the `[F10]` selected probe event (defaulting to `W_AttackRightHeavySpecial1End`
/// = `29030605`) so live diagnostics can compare primary/backup slots without recompiling.
pub fn request_play_for_skill(effective_action_id: u32) -> Result<(&'static str, i32), &'static str> {
    queue_skill_play(effective_action_id, None)
}

pub fn request_play_for_mmo_attack(
    effective_action_id: u32,
    target: TargetHandleKey,
    startup_profile: Option<&'static SkillHitProfile>,
) -> Result<(&'static str, i32, Option<StartupHitBinding>), &'static str> {
    let (probe, binding) = startup_profile
        .map(|profile| StartupHitProbe::new(profile, target))
        .unzip();
    let request = MmoAttackRequest { target, startup_hit: probe };
    let (event, id) = queue_skill_play(effective_action_id, Some(request))?;
    Ok((event, id, binding))
}

fn queue_skill_play(
    effective_action_id: u32,
    tracked_attack: Option<MmoAttackRequest>,
) -> Result<(&'static str, i32), &'static str> {
    if !TASK_REGISTERED.load(Ordering::Acquire) {
        ensure_task_registered();
        if !TASK_REGISTERED.load(Ordering::Acquire) {
            return Err("AnimBridge CSTask 尚未就绪");
        }
    }
    let guard = RESOLVED_EVENTS.lock();
    if guard.is_empty() {
        return Err("尚未探测到可用的 c0000.hkb 动作事件");
    }

    let probe_override_id = ACTIVE_JOB_CONFIG
        .lock()
        .and_then(|c| c.probe_override_action_id);
    let ev = if probe_override_id == Some(effective_action_id)
        && SELECTED_EVENT_IDX.load(Ordering::Acquire) > 0
    {
        let idx = SELECTED_EVENT_IDX.load(Ordering::Acquire).min(guard.len() - 1);
        guard[idx].clone()
    } else if let Some(target_name) = skill_hkb_event_name(effective_action_id) {
        guard
            .iter()
            .find(|e| e.name == target_name)
            .cloned()
            .ok_or("目标技能对应的 c0000.hkb 事件未解析")?
    } else {
        return Err("该技能未绑定当前职业动作槽位");
    };
    drop(guard);

    let expected_anim_id = ACTIVE_JOB_CONFIG
        .lock()
        .and_then(|cfg| {
            cfg.bindings
                .iter()
                .find(|b| b.hkb_event == ev.name)
                .map(|b| b.expected_anim_id)
        })
        .unwrap_or(-1);

    queue_resolved_play(effective_action_id, ev.name, ev.event_id, expected_anim_id, tracked_attack);
    Ok((ev.name, ev.event_id))
}

fn queue_resolved_play(
    effective_action_id: u32,
    event_name: &'static str,
    event_id: i32,
    expected_anim_id: i32,
    tracked_attack: Option<MmoAttackRequest>,
) {
    let mut mmo_attack = MMO_ATTACK.lock();
    mmo_attack.queued = tracked_attack;
    PENDING_SKILL_ACTION_ID.store(effective_action_id, Ordering::Release);
    PENDING_EVENT_ID.store(event_id, Ordering::Release);
    PENDING_EXPECTED_ANIM_ID.store(expected_anim_id, Ordering::Release);
    BOUNCE_WAIT_FRAMES.store(0, Ordering::Release);
    *PENDING_EVENT_NAME.lock() = Some(event_name);
    NEWLY_OBSERVED_ANIM_ID.store(-1, Ordering::Release);
    REQUEST_COUNT.fetch_add(1, Ordering::Relaxed);
    *OBSERVE_STATE.lock() = None;
    TRIGGER_PHASE.store(AnimTriggerPhase::SubmitRequest as u8, Ordering::Release);
}

/// Queue the currently selected verified `c0000.hkb` event (used by `[F10]` manual fire button).
pub fn request_play_selected_probe() -> Result<(&'static str, i32), &'static str> {
    let target_id = ACTIVE_JOB_CONFIG
        .lock()
        .and_then(|c| c.probe_override_action_id)
        .ok_or("当前无激活职业动作配置")?;
    request_play_for_skill(target_id)
}

/// One-time read-only probe of the active job's candidate HKB events using `0xc15b40` once in-world.
unsafe fn probe_hkb_events_once(fns: HkbDispatchFns) {
    let config = *ACTIVE_JOB_CONFIG.lock();
    #[cfg(not(feature = "w09a-probe"))]
    if config.is_none() {
        return;
    }
    let candidates = config.map_or(&[][..], |cfg| cfg.candidate_hkb_events);
    if HKB_PROBED.swap(true, Ordering::AcqRel) {
        return;
    }

    #[cfg(feature = "w09a-probe")]
    {
        for (&(_, _, _, event), target) in W09A_PROBES.iter().zip(&W09A_EVENT_IDS) {
            let name = encode_utf16_nul(event);
            let mut event_id = -1;
            let result = (fns.lookup_event_id)(&mut event_id, name.as_ptr());
            if !result.is_null() {
                event_id = *result;
            }
            target.store(event_id, Ordering::Release);
            logging::log_info(&format!("W09a HKB {event}={event_id}"));
        }
        if config.is_none() {
            return;
        }
    }

    let mut found = Vec::new();
    for &(name, label) in candidates {
        let u16_buf = encode_utf16_nul(name);
        let mut out_id: i32 = -1;
        let ptr_res = (fns.lookup_event_id)(&mut out_id as *mut i32, u16_buf.as_ptr());
        let resolved_id = if !ptr_res.is_null() { *ptr_res } else { out_id };
        if resolved_id >= 0 {
            if name == "W_Idle" {
                IDLE_EVENT_ID.store(resolved_id, Ordering::Release);
            }
            found.push(ResolvedHkbEvent {
                name,
                label,
                event_id: resolved_id,
            });
        }
    }

    let summary: Vec<String> = found
        .iter()
        .map(|e| format!("{}={}", e.name, e.event_id))
        .collect();
    logging::log_info(&format!(
        "AnimBridge HKB event probe resolved {}/{} valid events: [{}]",
        found.len(),
        candidates.len(),
        summary.join(", ")
    ));

    if let Some(first) = found.first() {
        set_msg(format!(
            "Ready: {}/{} HKB events (default '{}' id={})",
            found.len(),
            candidates.len(),
            first.name,
            first.event_id
        ));
    } else {
        set_msg("WARN: 0 candidate HKB events resolved".to_string());
    }
    SELECTED_EVENT_IDX.store(0, Ordering::Release);
    *RESOLVED_EVENTS.lock() = found;
}

/// Simulation-thread step running inside `CSTaskGroupIndex::ChrIns_PreBehaviorSafe`.
/// Idle fast-path (after one-time HKB probe) is two relaxed/acquire atomic loads (~3 ns).
fn step_anim_bridge_task(movement_cancel: &mut MovementCancelLatch) {
    if overlay::is_faulted() {
        *movement_cancel = MovementCancelLatch::default();
        TRIGGER_PHASE.store(AnimTriggerPhase::Idle as u8, Ordering::Release);
        ACTIVE_OWNED_ANIM_ID.store(-1, Ordering::Release);
        CAST_SLIDECAST_GLIDE_ALLOWED.store(false, Ordering::Release);
        cancel_auto_face();
        MMO_ATTACK.lock().cancel("overlay-fault");
        pose_override::reset_on_fault();
        seal_sfx::sync_in_simulation(false);
        unsafe {
            sync_left_hand_scabbard_param(false);
            sync_red_mage_crystal_hand_param(false);
            sync_scholar_book_attach_param(None);
            sync_full_head_protector_masks(&[]);
        }
        return;
    }

    seal_sfx::sync_in_simulation(seal_sfx::scholar_active());

    // Sync RAM-only `EquipParamProtector` full-head hide masks (persistent mod-loaded bare/helm
    // rows + active job rows; restored bit-for-bit on fault/exit, zero disk edits; ~5ns steady).
    let configured_head_rows: &'static [u32] = ACTIVE_JOB_CONFIG
        .lock()
        .map(|c| c.full_head_replace_protector_ids)
        .unwrap_or(&[]);
    let desired_head_rows = {
        let persistent = PERSISTENT_HEAD_MASK_ROWS.lock();
        resolve_active_head_mask_rows(false, &persistent, configured_head_rows)
    };
    unsafe {
        sync_full_head_protector_masks(&desired_head_rows);
    }

    // Apply Frame-0 auto-face orientation right BEFORE HKB event dispatch so animation & model face
    // the active target atomically on Frame 0 (decrement happens once per tick in ChrIns_BehaviorSafe).
    if AUTO_FACE_ACTIVE.load(Ordering::Acquire) {
        unsafe {
            apply_pending_auto_face_in_task(false);
        }
    }

    if !HKB_PROBED.load(Ordering::Acquire) {
        if let Some(fns) = *HKB_FNS.lock() {
            unsafe {
                // Only run the read-only lookup once main_player is actually loaded in-world.
                if let Ok(world) = WorldChrMan::instance_mut() {
                    if safe_opt_owned_mut(ptr::addr_of_mut!(world.main_player)).is_some() {
                        probe_hkb_events_once(fns);
                    }
                }
            }
        }
    }

    if PENDING_CANCEL_CAST_TO_IDLE.swap(false, Ordering::AcqRel) {
        let idle_id = IDLE_EVENT_ID.load(Ordering::Acquire);
        if idle_id >= 0 {
            if let Some(fns) = *HKB_FNS.lock() {
                unsafe {
                    if let Ok(world) = WorldChrMan::instance_mut() {
                        if let Some(player) = safe_opt_owned_mut(ptr::addr_of_mut!(world.main_player)) {
                            if let Some(modules) = safe_owned_mut(ptr::addr_of_mut!(player.chr_ins.modules)) {
                                let cur_id = safe_owned_ref(ptr::addr_of!(modules.time_act))
                                    .map(|ta| {
                                        let idx = (ta.read_idx as usize).min(ta.anim_queue.len() - 1);
                                        ta.anim_queue[idx].anim_id
                                    })
                                    .unwrap_or(-1);
                                let cast_anim_ids: &'static [i32] = ACTIVE_JOB_CONFIG
                                    .lock()
                                    .map(|c| c.cast_anim_ids)
                                    .unwrap_or(&[]);
                                if cur_id > 0 && cast_anim_ids.contains(&cur_id) {
                                    if let Some(behavior) = safe_owned_ref(ptr::addr_of!(modules.behavior)) {
                                        let mut hkb_wrapper: usize = 0;
                                        (fns.get_hkb_wrapper)(behavior as *const CSChrBehaviorModule, &mut hkb_wrapper);
                                        if hkb_wrapper >= 0x10000 {
                                            (fns.fire_event_by_id)(&hkb_wrapper as *const usize, idle_id);
                                            logging::log_info(&format!("AnimBridge cancelled cast anim ({cur_id}) -> W_Idle"));
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    // Sync RAM-only `WepAbsorpPosParam.left_1 = 21` override on EVERY simulation tick (even when
    // TRIGGER_PHASE == Idle) so it activates before LB3 frame 0 and restores immediately upon end/roll/stagger!
    let lh_scab_ids: &'static [i32] = ACTIVE_JOB_CONFIG
        .lock()
        .map(|c| c.left_hand_scabbard_anim_ids)
        .unwrap_or(&[]);
    let pending_expected_anim = PENDING_EXPECTED_ANIM_ID.load(Ordering::Acquire);
    let phase_non_idle = TRIGGER_PHASE.load(Ordering::Acquire) != AnimTriggerPhase::Idle as u8;
    let job_pending_lh_scab = phase_non_idle
        && should_enable_left_hand_scabbard_param(pending_expected_anim, lh_scab_ids)
        && OBSERVE_STATE
            .lock()
            .as_ref()
            .map_or(true, |tracker| tracker.observed_anim_id.is_none());
    #[cfg(feature = "w09a-probe")]
    let w09a_may_need_attachment = phase_non_idle && is_w09a_probe_anim(pending_expected_anim);
    #[cfg(not(feature = "w09a-probe"))]
    let w09a_may_need_attachment = false;
    if !lh_scab_ids.is_empty() || w09a_may_need_attachment || ACTIVE_SCABBARD_OVERRIDE.lock().is_some() {
        let live_id = unsafe {
            WorldChrMan::instance_mut()
                .ok()
                .and_then(|w| safe_opt_owned_mut(ptr::addr_of_mut!(w.main_player)))
                .and_then(|p| safe_owned_ref(ptr::addr_of!(p.chr_ins.modules)))
                .and_then(|m| safe_owned_ref(ptr::addr_of!(m.time_act)))
                .map(|ta| {
                    let idx = (ta.read_idx as usize).min(ta.anim_queue.len() - 1);
                    ta.anim_queue[idx].anim_id
                })
                .unwrap_or(-1)
        };
        let want_lh_scab =
            should_enable_left_hand_scabbard_param(live_id, lh_scab_ids) || job_pending_lh_scab;
        #[cfg(feature = "w09a-probe")]
        let want_lh_scab = want_lh_scab || {
            let awaiting_first_frame = w09a_may_need_attachment
                && OBSERVE_STATE.lock().is_some_and(|tracker| tracker.observed_anim_id.is_none());
            (is_w09a_probe_anim(live_id) || awaiting_first_frame) && is_w09a_rapier()
        };
        unsafe {
            sync_left_hand_scabbard_param(want_lh_scab);
        }
    }

    // W09d + W12a: automatic multi-job ground pose override + RDM crystal & SCH dual-state codex
    // attach sync inside existing ChrIns_PreBehaviorSafe.
    let active_owned = ACTIVE_OWNED_ANIM_ID.load(Ordering::Acquire);
    let sch_action_active = (703_001..=703_050).contains(&active_owned)
        || (phase_non_idle && (703_001..=703_050).contains(&pending_expected_anim));
    if let Some(step_out) = pose_override::step(sch_action_active) {
        unsafe {
            sync_red_mage_crystal_hand_param(step_out.rdm_crystal_active);
            sync_scholar_book_attach_param(step_out.scholar_book_mode);
        }
    }

    let phase = AnimTriggerPhase::from_u8(TRIGGER_PHASE.load(Ordering::Acquire));
    let hard_lock = skill_move_config().0 == SkillMoveMode::HardLock;
    if hard_lock || movement_cancel.last_sent.is_some() {
        let allow_cancel = hard_lock
            && matches!(phase, AnimTriggerPhase::Idle | AnimTriggerPhase::Observing);
        unsafe { step_skill_move_cancel(movement_cancel, allow_cancel) };
    }
    let mut mmo_attack = MMO_ATTACK.lock();
    if phase == AnimTriggerPhase::Idle {
        mmo_attack.queued = None;
        return;
    }

    unsafe {
        let Ok(world) = WorldChrMan::instance_mut() else {
            return;
        };
        let Some(player) = safe_opt_owned_mut(ptr::addr_of_mut!(world.main_player)) else {
            return;
        };
        let player_address = ptr::addr_of!(player.chr_ins) as usize;
        let Some(modules) = safe_owned_mut(ptr::addr_of_mut!(player.chr_ins.modules)) else {
            return;
        };

        let (cur_anim_id, cur_play_time, cur_anim_len) =
            safe_owned_ref(ptr::addr_of!(modules.time_act))
                .map(|ta| {
                    let idx = (ta.read_idx as usize).min(ta.anim_queue.len() - 1);
                    let a = &ta.anim_queue[idx];
                    (a.anim_id, a.play_time, a.anim_length)
                })
                .unwrap_or((-1, 0.0, 0.0));

        match phase {
            AnimTriggerPhase::Idle => {}
            AnimTriggerPhase::SubmitRequest => {
                let event_id = PENDING_EVENT_ID.load(Ordering::Acquire);
                let event_name = PENDING_EVENT_NAME.lock().unwrap_or("unknown");
                let expected_anim_id = PENDING_EXPECTED_ANIM_ID.load(Ordering::Acquire);
                #[cfg(feature = "w09a-probe")]
                let is_w09a = is_w09a_probe_anim(expected_anim_id);
                #[cfg(feature = "w09a-probe")]
                if is_w09a && (!is_enabled() || !is_w09a_rapier()) {
                    TRIGGER_PHASE.store(AnimTriggerPhase::Idle as u8, Ordering::Release);
                    return;
                }
                let Some(fns) = *HKB_FNS.lock() else {
                    set_msg("HKB RVAs 未就绪".to_string());
                    TRIGGER_PHASE.store(AnimTriggerPhase::Idle as u8, Ordering::Release);
                    return;
                };
                if event_id < 0 {
                    TRIGGER_PHASE.store(AnimTriggerPhase::Idle as u8, Ordering::Release);
                    return;
                }

                let Some(behavior) = safe_owned_ref(ptr::addr_of!(modules.behavior)) else {
                    set_msg("CSChrBehaviorModule 不可用".to_string());
                    TRIGGER_PHASE.store(AnimTriggerPhase::Idle as u8, Ordering::Release);
                    return;
                };

                let mut hkb_wrapper: usize = 0;
                (fns.get_hkb_wrapper)(behavior as *const CSChrBehaviorModule, &mut hkb_wrapper);
                if hkb_wrapper < 0x10000 {
                    let msg = format!(
                        "GetHkbWrapper returned null for event '{event_name}' (id={event_id})"
                    );
                    logging::log_warn(&format!("AnimBridge SubmitRequest FAILED: {msg}"));
                    set_msg(msg);
                    TRIGGER_PHASE.store(AnimTriggerPhase::Idle as u8, Ordering::Release);
                    return;
                }

                let idle_id = IDLE_EVENT_ID.load(Ordering::Acquire);
                if needs_w_event_idle_bounce(event_name, expected_anim_id, cur_anim_id, idle_id) {
                    (fns.fire_event_by_id)(&hkb_wrapper as *const usize, idle_id);
                    BOUNCE_WAIT_FRAMES.store(0, Ordering::Release);
                    let msg = format!(
                        "Self-retrigger bounce '{event_name}' (cur_anim={cur_anim_id}) -> W_Idle (id={idle_id}) first"
                    );
                    logging::log_info(&format!("AnimBridge SubmitRequest: {msg}"));
                    set_msg(msg);
                    TRIGGER_PHASE.store(AnimTriggerPhase::BounceToIdle as u8, Ordering::Release);
                    return;
                }

                if should_enable_left_hand_scabbard_param(expected_anim_id, lh_scab_ids) {
                    sync_left_hand_scabbard_param(true);
                }
                #[cfg(feature = "w09a-probe")]
                if is_w09a {
                    sync_left_hand_scabbard_param(true);
                    if ACTIVE_SCABBARD_OVERRIDE.lock().is_none() {
                        set_msg("W09a 水晶挂点未就绪".to_string());
                        TRIGGER_PHASE.store(AnimTriggerPhase::Idle as u8, Ordering::Release);
                        return;
                    }
                }
                (fns.fire_event_by_id)(&hkb_wrapper as *const usize, event_id);
                mmo_attack.fired(player_address, cur_anim_id, cur_play_time);
                *OBSERVE_STATE.lock() = Some(AnimObserveTracker::new(cur_anim_id, cur_play_time));
                let msg = format!(
                    "Fired HKB '{event_name}' (id={event_id}, hkb={hkb_wrapper:#x}, pre_anim={cur_anim_id})"
                );
                logging::log_info(&format!("AnimBridge SubmitRequest: {msg}"));
                set_msg(msg);
                TRIGGER_PHASE.store(AnimTriggerPhase::Observing as u8, Ordering::Release);
            }
            AnimTriggerPhase::BounceToIdle => {
                let expected_anim_id = PENDING_EXPECTED_ANIM_ID.load(Ordering::Acquire);
                let waited = BOUNCE_WAIT_FRAMES.fetch_add(1, Ordering::AcqRel) + 1;
                if cur_anim_id == expected_anim_id && waited < MAX_BOUNCE_WAIT_FRAMES {
                    return;
                }

                let event_id = PENDING_EVENT_ID.load(Ordering::Acquire);
                let event_name = PENDING_EVENT_NAME.lock().unwrap_or("unknown");
                let Some(fns) = *HKB_FNS.lock() else {
                    TRIGGER_PHASE.store(AnimTriggerPhase::Idle as u8, Ordering::Release);
                    return;
                };
                if event_id < 0 {
                    TRIGGER_PHASE.store(AnimTriggerPhase::Idle as u8, Ordering::Release);
                    return;
                }
                let Some(behavior) = safe_owned_ref(ptr::addr_of!(modules.behavior)) else {
                    TRIGGER_PHASE.store(AnimTriggerPhase::Idle as u8, Ordering::Release);
                    return;
                };
                let mut hkb_wrapper: usize = 0;
                (fns.get_hkb_wrapper)(behavior as *const CSChrBehaviorModule, &mut hkb_wrapper);
                if hkb_wrapper < 0x10000 {
                    TRIGGER_PHASE.store(AnimTriggerPhase::Idle as u8, Ordering::Release);
                    return;
                }

                (fns.fire_event_by_id)(&hkb_wrapper as *const usize, event_id);
                mmo_attack.fired(player_address, cur_anim_id, cur_play_time);
                *OBSERVE_STATE.lock() = Some(AnimObserveTracker::new(cur_anim_id, cur_play_time));
                let msg = format!(
                    "Fired HKB '{event_name}' after W_Idle bounce ({waited}f, id={event_id}, pre_anim={cur_anim_id})"
                );
                logging::log_info(&format!("AnimBridge BounceToIdle: {msg}"));
                set_msg(msg);
                TRIGGER_PHASE.store(AnimTriggerPhase::Observing as u8, Ordering::Release);
            }
            AnimTriggerPhase::Observing => {
                let is_dodging = safe_owned_ref(ptr::addr_of!(modules.action_flag))
                    .map(|af| af.action_modifiers_flags.dodging())
                    .unwrap_or(false);

                let (
                    sp_move_pressed,
                    possible_cancel_sp_move,
                    possible_cancel_rolling,
                    cancel_disable,
                ) = safe_owned_ref(ptr::addr_of!(modules.action_request))
                    .map(|ar| {
                        (
                            ar.new_action_presses.sp_move(),
                            ar.possible_action_cancels.sp_move(),
                            ar.possible_action_cancels.rolling(),
                            ar.tae_cancels.cancel_disable(),
                        )
                    })
                    .unwrap_or((false, false, false, false));

                let sample = ObserveSample {
                    live_anim_id: cur_anim_id,
                    play_time: cur_play_time,
                    anim_length: cur_anim_len,
                    is_dodging,
                    sp_move_pressed,
                    possible_cancel_sp_move,
                    possible_cancel_rolling,
                    cancel_disable,
                };

                if sp_move_pressed {
                    logging::log_info(&format!(
                        "AnimBridge SP_MOVE pressed during live={cur_anim_id} t={cur_play_time:.3}/{cur_anim_len:.3} cancel(sp={possible_cancel_sp_move},roll={possible_cancel_rolling},dis={cancel_disable}) dodge={is_dodging}"
                    ));
                }

                let mut guard = OBSERVE_STATE.lock();
                let Some(tracker) = guard.as_mut() else {
                    ACTIVE_OWNED_ANIM_ID.store(-1, Ordering::Release);
                    TRIGGER_PHASE.store(AnimTriggerPhase::Idle as u8, Ordering::Release);
                    return;
                };
                let decision = tracker.step(sample);
                drop(guard);

                let event_name = PENDING_EVENT_NAME.lock().unwrap_or("unknown");

                match decision {
                    ObserveDecision::Continue => {}
                    ObserveDecision::Started {
                        observed_anim_id,
                        latency_frames,
                        anim_length,
                    } => {
                        let skill_id = PENDING_SKILL_ACTION_ID.load(Ordering::Acquire);
                        STARTED_COUNT.fetch_add(1, Ordering::Relaxed);
                        ACTIVE_OWNED_ANIM_ID.store(observed_anim_id, Ordering::Release);
                        NEWLY_OBSERVED_SKILL_ACTION_ID.store(skill_id, Ordering::Release);
                        NEWLY_OBSERVED_ANIM_ID.store(observed_anim_id, Ordering::Release);
                        let msg = format!(
                            "STARTED '{event_name}' (skill={skill_id}) -> anim_id={observed_anim_id} (latency={latency_frames}f, t={cur_play_time:.3}s, len={anim_length:.3}s)"
                        );
                        logging::log_info(&format!("AnimBridge {msg}"));
                        set_msg(msg);
                    }
                    ObserveDecision::RollCancelled {
                        from_anim_id,
                        roll_anim_id,
                        at_time_sec,
                    } => {
                        ROLL_CANCEL_COUNT.fetch_add(1, Ordering::Relaxed);
                        let msg = format!(
                            "ROLL_CANCELLED (native=true) '{event_name}' anim={from_anim_id} -> roll={roll_anim_id} at t={at_time_sec:.3}s"
                        );
                        logging::log_info(&format!("AnimBridge {msg}"));
                        set_msg(msg);
                        *OBSERVE_STATE.lock() = None;
                        ACTIVE_OWNED_ANIM_ID.store(-1, Ordering::Release);
                        TRIGGER_PHASE.store(AnimTriggerPhase::Idle as u8, Ordering::Release);
                    }
                    ObserveDecision::Ended {
                        from_anim_id,
                        next_anim_id,
                        max_play_time,
                        anim_length,
                    } => {
                        let msg = format!(
                            "ENDED '{event_name}' anim={from_anim_id} -> next={next_anim_id} (max_t={max_play_time:.3}s / len={anim_length:.3}s)"
                        );
                        logging::log_info(&format!("AnimBridge {msg}"));
                        set_msg(msg);
                        *OBSERVE_STATE.lock() = None;
                        ACTIVE_OWNED_ANIM_ID.store(-1, Ordering::Release);
                        TRIGGER_PHASE.store(AnimTriggerPhase::Idle as u8, Ordering::Release);
                    }
                    ObserveDecision::TimedOut { last_seen_anim_id } => {
                        TIMEOUT_COUNT.fetch_add(1, Ordering::Relaxed);
                        let msg = format!(
                            "TIMEOUT '{event_name}' no action anim started in {START_TIMEOUT_FRAMES}f (last_seen={last_seen_anim_id})"
                        );
                        logging::log_warn(&format!("AnimBridge {msg}"));
                        set_msg(msg);
                        *OBSERVE_STATE.lock() = None;
                        ACTIVE_OWNED_ANIM_ID.store(-1, Ordering::Release);
                        TRIGGER_PHASE.store(AnimTriggerPhase::Idle as u8, Ordering::Release);
                    }
                }
            }
        }
    }
}

unsafe fn resolve_skill_glide_native() -> Option<SkillGlideNative> {
    let base = GetModuleHandleA(PCSTR(ptr::null())).ok()?.0 as usize;
    for (rva, expected) in [
        (RVA_ADD_WORLD_VELOCITY, ADD_WORLD_VELOCITY_PROLOGUE.as_slice()),
        (RVA_READ_ADDITIONAL_VELOCITY, READ_ADDITIONAL_VELOCITY.as_slice()),
        (RVA_RESET_ADDITIONAL_VELOCITY, RESET_ADDITIONAL_VELOCITY.as_slice()),
        (RVA_PAD_INPUT_AXES_WRITE, PAD_INPUT_AXES_WRITE.as_slice()),
    ] {
        let actual = std::slice::from_raw_parts((base + rva) as *const u8, expected.len());
        if actual != expected {
            logging::log_warn(&format!("W08c glide R5 native signature mismatch rva={rva:#x}"));
            return None;
        }
    }
    Some(SkillGlideNative {
        base,
        add_world_velocity: mem::transmute::<usize, AddWorldVelocityFn>(base + RVA_ADD_WORLD_VELOCITY),
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SkillClip {
    Other,
    Action,
    Cast,
}

fn skill_clip(cfg: &JobAnimConfig, anim_id: i32) -> SkillClip {
    if !matches!(
        anim_id,
        701_001..=701_045 | 702_001..=702_066 | 703_001..=703_050 | 704_001..=704_050
    ) || cfg.mobility_configs.iter().any(|motion| motion.expected_anim_id == anim_id)
    {
        SkillClip::Other
    } else if cfg.cast_anim_ids.contains(&anim_id) {
        SkillClip::Cast
    } else {
        SkillClip::Action
    }
}

fn can_slidecast(clip: SkillClip, anim_id: i32, slidecast_allowed: bool) -> bool {
    clip == SkillClip::Cast
        && matches!(anim_id, 702_002 | 702_003 | 703_003 | 703_004)
        && slidecast_allowed
}

#[derive(Debug, PartialEq, Eq)]
enum SkillGlideDecision {
    Ineligible,
    HardLock,
    ShortStop,
    Allow,
}

fn skill_glide_decision(
    clip: SkillClip,
    anim_id: i32,
    mode: SkillMoveMode,
    short_stop_ms: u32,
    play_time: f32,
    slidecast_allowed: bool,
) -> SkillGlideDecision {
    use SkillGlideDecision::*;
    if clip == SkillClip::Other {
        return Ineligible;
    }
    if can_slidecast(clip, anim_id, slidecast_allowed) {
        return Allow;
    }
    match (mode, clip) {
        (SkillMoveMode::HardLock, _) => HardLock,
        (SkillMoveMode::Glide, SkillClip::Cast) => Ineligible,
        (SkillMoveMode::Glide, _) if short_stop_ms > 0 && play_time < short_stop_ms as f32 / 1000.0 => {
            ShortStop
        }
        (SkillMoveMode::Glide, _) => Allow,
    }
}

fn movement_cancel_sec(anim_length: f32) -> f32 {
    if anim_length > 0.05 {
        1.133_f32.min(anim_length * 0.70).max(0.15)
    } else {
        1.133
    }
}

fn can_cancel_skill_for_movement(
    clip: SkillClip,
    play_time: f32,
    anim_length: f32,
    raw_input: bool,
    input_duration: f32,
) -> bool {
    clip == SkillClip::Action
        && play_time.is_finite()
        && play_time >= movement_cancel_sec(anim_length)
        && raw_input
        && input_duration.is_finite()
        && input_duration >= 0.025
}

#[derive(Default)]
struct MovementCancelLatch {
    last_sent: Option<(usize, i32, f32)>,
}

impl MovementCancelLatch {
    fn already_sent(&mut self, player: usize, anim_id: i32, time: f32) -> bool {
        if self.last_sent.is_some_and(|(p, id, t)| p == player && id == anim_id && time >= t) {
            self.last_sent = Some((player, anim_id, time));
            true
        } else {
            self.last_sent = None;
            false
        }
    }
}

/// Runs in PreBehaviorSafe, even after the action observer has stopped tracking a clip.
unsafe fn step_skill_move_cancel(latch: &mut MovementCancelLatch, allow_cancel: bool) {
    let config = *ACTIVE_JOB_CONFIG.lock();
    let result = (|| {
        let cfg = config.filter(|_| is_enabled())?;
        let world = WorldChrMan::instance_mut().ok()?;
        let player = safe_opt_owned_mut(ptr::addr_of_mut!(world.main_player))?;
        let player_addr = ptr::addr_of!(player.chr_ins) as usize;
        let modules = safe_owned_ref(ptr::addr_of!(player.chr_ins.modules))?;
        let time_act = safe_owned_ref(ptr::addr_of!(modules.time_act))?;
        let anim = time_act.anim_queue.get(time_act.read_idx as usize)?;
        let (anim_id, play_time, anim_length) = (anim.anim_id, anim.play_time, anim.anim_length);
        if latch.already_sent(player_addr, anim_id, play_time)
            || !allow_cancel
            || !SKILL_GLIDE_INPUT_ALLOWED.load(Ordering::Acquire)
            || MOBILITY_ACTIVE.load(Ordering::Acquire)
        {
            return Some(());
        }
        let clip = skill_clip(cfg, anim_id);
        if clip != SkillClip::Action {
            return Some(());
        }
        let action = safe_owned_ref(ptr::addr_of!(modules.action_request))?;
        if !can_cancel_skill_for_movement(
            clip,
            play_time,
            anim_length,
            action.movement_request_flags.raw_input(),
            action.movement_request_duration,
        ) || action.new_action_presses.rolling()
            || action.cancel_ready_actions.rolling()
            || safe_owned_ref(ptr::addr_of!(modules.action_flag))?.action_modifiers_flags.dodging()
            || safe_owned_ref(ptr::addr_of!(modules.data))?.hp <= 0
        {
            return Some(());
        }

        let idle_id = IDLE_EVENT_ID.load(Ordering::Acquire);
        if idle_id < 0 {
            return Some(());
        }
        let fns = (*HKB_FNS.lock())?;
        let behavior = safe_owned_ref(ptr::addr_of!(modules.behavior))?;
        let mut wrapper = 0;
        (fns.get_hkb_wrapper)(behavior, &mut wrapper);
        if wrapper >= 0x10000 {
            (fns.fire_event_by_id)(&wrapper, idle_id);
            latch.last_sent = Some((player_addr, anim_id, play_time));
            logging::log_info(&format!(
                "AnimBridge movement-cancel anim={anim_id} t={play_time:.3}s -> W_Idle",
            ));
        }
        Some(())
    })();
    if result.is_none() {
        latch.last_sent = None;
    }
}

pub(crate) fn supports_mmo_attack(action_id: u32) -> bool {
    is_enabled() && mmo_attack::GLIDE_READY.load(Ordering::Acquire)
        && ACTIVE_JOB_CONFIG.lock().is_some_and(|cfg| {
            let probe_override = cfg.probe_override_action_id == Some(action_id)
                && SELECTED_EVENT_IDX.load(Ordering::Acquire) > 0;
            !probe_override
                && cfg.bindings.iter().any(|binding| {
                    let anim_id = binding.expected_anim_id;
                    let clip = skill_clip(cfg, anim_id);
                    binding.action_id == action_id
                        && (clip == SkillClip::Action
                            || can_slidecast(clip, anim_id, CAST_SLIDECAST_GLIDE_ALLOWED.load(Ordering::Acquire)))
                })
        })
}

fn camera_relative_skill_velocity(input: Vec2, camera_forward: Vec3) -> Vec3 {
    let forward = Vec3::new(camera_forward.x, 0.0, camera_forward.z).normalize_or_zero();
    if !input.is_finite() || forward == Vec3::ZERO {
        return Vec3::ZERO;
    }
    let magnitude = input.length();
    if magnitude <= SKILL_GLIDE_DEAD_ZONE {
        return Vec3::ZERO;
    }
    let speed = (magnitude.min(1.0) - SKILL_GLIDE_DEAD_ZONE)
        / (1.0 - SKILL_GLIDE_DEAD_ZONE) * SKILL_GLIDE_RUN_SPEED;
    let right = Vec3::Y.cross(forward);
    let axes = input / magnitude;
    (right * axes.x + forward * axes.y) * speed
}

struct SkillGlideState {
    step: u64,
    velocity: Vec3,
    animation: Option<(usize, i32, f32)>,
    last_submission: Option<(u64, usize)>,
    short_stopping: bool,
    walk_samples: u8,
    skill_samples: u16,
}

impl SkillGlideState {
    fn new() -> Self {
        Self {
            step: 0,
            velocity: Vec3::ZERO,
            animation: None,
            last_submission: None,
            short_stopping: false,
            walk_samples: 32,
            skill_samples: 420,
        }
    }

    fn stop(&mut self) {
        self.velocity = Vec3::ZERO;
        self.animation = None;
        self.short_stopping = false;
    }

    fn observe_animation(&mut self, physics: usize, anim_id: i32, time: f32) -> bool {
        let changed = !self.animation.is_some_and(|(previous_physics, previous_anim, previous_time)| {
            previous_physics == physics && previous_anim == anim_id && time >= previous_time
        });
        if changed {
            self.velocity = Vec3::ZERO;
        }
        self.animation = Some((physics, anim_id, time));
        changed
    }

    fn sample(&mut self, skill: bool, walking: bool) -> bool {
        if skill && self.skill_samples != 0 {
            self.skill_samples -= 1;
            return true;
        }
        if walking && self.walk_samples != 0 {
            self.walk_samples -= 1;
            return true;
        }
        false
    }
}

unsafe fn read_native_glide_axes(base: usize, chr: &ChrIns) -> Option<Vec2> {
    let ctrl = safe_owned_ref(ptr::addr_of!(chr.chr_ctrl))?;
    let bytes = ptr::from_ref(ctrl).cast::<u8>();
    let override_pad = ptr::read_unaligned(bytes.add(CHR_CTRL_MANIPULATOR_OVERRIDE).cast::<usize>());
    let pad = if override_pad == 0 { ctrl.manipulator } else { override_pad };
    if !is_valid_user_ptr::<usize>(pad)
        || ptr::read_unaligned(pad as *const usize) != base + RVA_PAD_MANIPULATOR_VTABLE
    {
        return None;
    }
    let axes = ptr::read_unaligned((pad + PAD_MANIPULATOR_INPUT_AXES) as *const [f32; 4]);
    pad_axes_to_glide_input(axes[0], axes[2])
}

fn pad_axes_to_glide_input(stored_x: f32, stored_z: f32) -> Option<Vec2> {
    // 0x3dc44b and 0x3dc465 read input Y and X, respectively, then invert both
    // before storing them in character convention (X left, -Z forward).
    let axes = Vec2::new(-stored_x, -stored_z);
    axes.is_finite().then_some(axes)
}

fn glide_orientation(target: Vec3, free: bool) -> Option<ErQuaternion> {
    if !free {
        return None;
    }
    let (x, y, z, w) = orientation_facing_dir_xz(target.x, target.z)?;
    Some(ErQuaternion(x, y, z, w))
}

fn skill_glide_behavior_safe(native: SkillGlideNative, state: &mut SkillGlideState) -> Option<()> {
    let previous_submission = state.last_submission.take();
    if !is_enabled() || overlay::is_faulted()
        || !SKILL_GLIDE_INPUT_ALLOWED.load(Ordering::Acquire)
    {
        return None;
    }
    let cfg = (*ACTIVE_JOB_CONFIG.lock())?;
    unsafe {
        let world = WorldChrMan::instance_mut().ok()?;
        let player = safe_opt_owned_mut(ptr::addr_of_mut!(world.main_player))?;
        let chr = &mut player.chr_ins;
        let chr_addr = ptr::from_mut(chr) as usize;
        let modules = safe_owned_mut(ptr::addr_of_mut!(chr.modules))?;
        let time_act = safe_owned_ref(ptr::addr_of!(modules.time_act))?;
        let anim = time_act.anim_queue.get(time_act.read_idx as usize)?;
        let anim_id = anim.anim_id;
        let (move_mode, short_stop_ms) = skill_move_config();
        let decision = skill_glide_decision(
            skill_clip(cfg, anim_id), anim_id, move_mode, short_stop_ms, anim.play_time,
            CAST_SLIDECAST_GLIDE_ALLOWED.load(Ordering::Acquire),
        );
        if decision == SkillGlideDecision::HardLock {
            state.stop();
            return None;
        }
        let eligible = decision != SkillGlideDecision::Ineligible;
        if !eligible && previous_submission.is_none() && state.walk_samples == 0 {
            return None;
        }
        let physics = safe_owned_mut(ptr::addr_of_mut!(modules.physics))?;
        if ptr::from_mut(chr) != physics.owner.as_ptr()
            || safe_owned_ref(ptr::addr_of!(modules.data))?.hp <= 0
        {
            return None;
        }
        let physics = ptr::from_mut(physics);
        let pos = Vec3::new((*physics).position.0, (*physics).position.1, (*physics).position.2);
        if !pos.is_finite() {
            return None;
        }
        let mut foreground_pid = 0;
        GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut foreground_pid));
        if foreground_pid != GetCurrentProcessId() {
            return None;
        }
        if decision == SkillGlideDecision::ShortStop {
            let changed = state.observe_animation(physics as usize, anim_id, anim.play_time);
            state.velocity = Vec3::ZERO;
            if changed || !state.short_stopping {
                logging::log_info(&format!(
                    "AnimBridge glide stage=short-stop anim={anim_id} t={:.3}s duration={short_stop_ms}ms",
                    anim.play_time,
                ));
            }
            state.short_stopping = true;
            return Some(());
        }
        state.short_stopping = false;
        let dt = chr.chr_update_delta_time;
        let held = |key: u8| i32::from(GetAsyncKeyState(i32::from(key)) < 0) as f32;
        let keyboard = Vec2::new(held(b'D') - held(b'A'), held(b'W') - held(b'S'));
        let previous_step = previous_submission
            .filter(|(_, owner)| *owner == physics as usize)
            .map(|(step, _)| step);
        let sample = state.sample(eligible || previous_step.is_some(), !eligible && keyboard != Vec2::ZERO);
        if !eligible && !sample {
            return None;
        }
        let (input, source) = if keyboard != Vec2::ZERO {
            (keyboard, "wasd")
        } else if let Some(axes) = read_native_glide_axes(native.base, chr) {
            (axes, "pad")
        } else {
            (Vec2::ZERO, "pad-unavailable")
        };

        let mode = ptr::read(physics.cast::<u8>().add(PHYSICS_PROXY_MODE).cast::<u32>());
        let additional = physics.cast::<u8>().add(PHYSICS_ADDITIONAL_VELOCITY).cast::<[f32; 4]>();
        let before = ptr::read_unaligned(additional);
        let mut stage = "baseline";
        if eligible {
            let action = safe_owned_ref(ptr::addr_of!(modules.action_request))?;
            stage = if !dt.is_finite() || dt <= 0.0 {
                "paused"
            } else if !anim.play_time.is_finite() || !anim.anim_length.is_finite()
                || anim.play_time <= 0.0 || anim.play_time + dt >= anim.anim_length
            {
                "animation-boundary"
            } else if (*physics).is_falling || (*physics).gravity_disabled
                || !((*physics).standing_on_solid_ground || (*physics).is_touching_ground)
            {
                "ground-blocked"
            } else if MOBILITY_ACTIVE.load(Ordering::Acquire)
                || action.new_action_presses.sp_move() || action.cancel_ready_actions.rolling()
                || safe_owned_ref(ptr::addr_of!(modules.action_flag))?.action_modifiers_flags.dodging()
                || safe_owned_ref(ptr::addr_of!(modules.ride))
                    .is_some_and(|ride| ride.is_mounted || ride.is_mounting)
                || safe_owned_ref(ptr::addr_of!(modules.throw))
                    .and_then(|throw| safe_owned_ref(ptr::addr_of!(throw.throw_node)))
                    .is_some_and(|node| matches!(node.throw_state, ThrowNodeState::InThrowAttacker
                        | ThrowNodeState::InThrowTarget | ThrowNodeState::DeathAttacker | ThrowNodeState::DeathTarget))
            {
                "action-blocked"
            } else if !matches!(mode, 2..=4) {
                "outside-ground-controller-mode"
            } else if before[0] != 0.0 || before[2] != 0.0 {
                // No empty horizontal accumulator observed. Never stack a second submission.
                "accumulator-busy"
            } else {
                state.observe_animation(physics as usize, anim_id, anim.play_time);
                let target = if input.length_squared() > SKILL_GLIDE_DEAD_ZONE * SKILL_GLIDE_DEAD_ZONE {
                    let cam = CSCamera::instance().ok()?;
                    let perspective = safe_owned_ref(ptr::addr_of!(cam.pers_cam_1))?;
                    let m = perspective.matrix;
                    let mut forward = Vec3::new(m.2.0, m.2.1, m.2.2);
                    let cam_pos = Vec3::new(m.3.0, m.3.1, m.3.2);
                    if (pos - cam_pos).dot(forward) < -0.05 {
                        forward = -forward;
                    }
                    camera_relative_skill_velocity(input, forward)
                } else {
                    Vec3::ZERO
                };
                let velocity = smooth_skill_glide_velocity(state.velocity, target, dt);
                state.velocity = velocity;
                if velocity == Vec3::ZERO {
                    "idle-input"
                } else {
                    // Use current input, never deceleration or residual velocity after release.
                    if let Some(q) = glide_orientation(target, GLIDE_FACE_INPUT.load(Ordering::Acquire)) {
                        (*physics).orientation = q;
                        (*physics).interpolated_orientation = q;
                    }
                    (native.add_world_velocity)(physics, &[velocity.x, 0.0, velocity.z, 0.0]);
                    state.last_submission = Some((state.step, physics as usize));
                    "submitted"
                }
            };
        }

        if sample {
            let after = ptr::read_unaligned(additional);
            let generated = ptr::read_unaligned(
                physics.cast::<u8>().add(PHYSICS_GENERATED_VELOCITY).cast::<[f32; 4]>(),
            );
            let deferred = ptr::read_volatile((native.base + RVA_DEFERRED_PROXY_INTEGRATION) as *const u8);
            let [primary, secondary] = PHYSICS_CHARACTER_PROXIES.map(|offset| read_glide_proxy(physics, offset));
            let motion_multiplier = (*physics).motion_multiplier;
            logging::log_info(&format!(
                "W08c glide R5 step={} previous_submit={previous_step:?} stage={stage} anim={anim_id} t={:.3}/{:.3} source={source} input={input:?} dt={dt:.5} chr={chr_addr:#x} physics={physics:p} mode={mode} deferred={deferred} accum={additional:p} before={before:?} after={after:?} generated={generated:?} primary={primary:x?} secondary={secondary:x?} physics_pos={pos:?} motion_multiplier={motion_multiplier:.3}",
                state.step, anim.play_time, anim.anim_length
            ));
        }
        // Native writeback consumes and resets the vector. A lost eligibility
        // only drops local interpolation state, which never carries over to another clip.
        matches!(stage, "submitted" | "idle-input").then_some(())
    }
}

fn smooth_skill_glide_velocity(previous: Vec3, target: Vec3, dt: f32) -> Vec3 {
    let max_change = SKILL_GLIDE_ACCELERATION * dt.min(0.05);
    let difference = target - previous;
    if difference.length_squared() <= max_change * max_change {
        target
    } else {
        previous + difference.clamp_length_max(max_change)
    }
}

// The log records (proxy, capsule, capsule position, request address, request
// velocity). These are post-scene snapshots, including when both slots alias.
type GlideProxySnapshot = (usize, usize, Option<[f32; 4]>, usize, Option<[f32; 4]>);

unsafe fn read_glide_proxy(physics: *const CSChrPhysicsModule, offset: usize) -> GlideProxySnapshot {
    let proxy = ptr::read_unaligned(physics.cast::<u8>().add(offset).cast::<usize>());
    if !is_valid_user_ptr::<usize>(proxy) {
        return (proxy, 0, None, 0, None);
    }
    let capsule = ptr::read_unaligned((proxy + PROXY_CAPSULE) as *const usize);
    let request = ptr::read_unaligned((proxy + PROXY_VELOCITY_REQUEST) as *const usize);
    let read_vector = |address: usize| {
        is_valid_user_ptr::<usize>(address)
            .then(|| ptr::read_unaligned(address as *const [f32; 4]))
    };
    let pos = is_valid_user_ptr::<usize>(capsule)
        .then(|| read_vector(capsule + CAPSULE_POSITION))
        .flatten();
    (proxy, capsule, pos, request, read_vector(request))
}

/// Simulation-thread mobility controller running at `CSTaskGroupIndex::ChrIns_BehaviorSafe`
/// (single-threaded safe barrier right after `HavokBehavior`, right before `ChrIns_PrePhysics`).
/// Zero new MinHooks, zero wall clipping: shapes native Havok `root_motion_array` via
/// `CSChrPhysicsModule::motion_multiplier` & `orientation`.
fn step_mobility_behavior_safe() {
    let mob_active = MOBILITY_ACTIVE.load(Ordering::Acquire);
    let face_active = AUTO_FACE_ACTIVE.load(Ordering::Acquire);
    if !mob_active && !face_active {
        return;
    }
    if overlay::is_faulted() {
        MOBILITY_ACTIVE.store(false, Ordering::Release);
        *MOBILITY_STATE.lock() = None;
        cancel_auto_face();
        return;
    }

    if !mob_active {
        // Regular skill auto-face: reinforce Frame 0..N orientation after HavokBehavior and decrement.
        unsafe {
            apply_pending_auto_face_in_task(true);
        }
        return;
    }

    unsafe {
        let Ok(world) = WorldChrMan::instance_mut() else {
            return;
        };
        let Some(player) = safe_opt_owned_mut(ptr::addr_of_mut!(world.main_player)) else {
            return;
        };
        let Some(modules) = safe_owned_mut(ptr::addr_of_mut!(player.chr_ins.modules)) else {
            return;
        };
        let Some(physics) = safe_owned_mut(ptr::addr_of_mut!(modules.physics)) else {
            return;
        };
        let (cur_anim_id, cur_play_time) = safe_owned_ref(ptr::addr_of!(modules.time_act))
            .map(|ta| {
                let idx = (ta.read_idx as usize).min(ta.anim_queue.len() - 1);
                let a = &ta.anim_queue[idx];
                (a.anim_id, a.play_time)
            })
            .unwrap_or((-1, 0.0));

        let mut guard = MOBILITY_STATE.lock();
        let Some(st) = guard.as_mut() else {
            physics.motion_multiplier = 1.0;
            MOBILITY_ACTIVE.store(false, Ordering::Release);
            return;
        };

        st.frames_alive = st.frames_alive.saturating_add(1);
        let in_anim = cur_anim_id == st.expected_anim_id;
        if in_anim {
            st.seen_anim = true;
            st.miss_frames = 0;
        } else if st.seen_anim {
            st.miss_frames = st.miss_frames.saturating_add(1);
        }

        // End condition: animation finished / roll-cancelled (3-frame cross-fade grace), or safety cap exceeded.
        let timed_out = (!st.seen_anim && st.frames_alive > 24) || st.frames_alive > 90;
        if (st.seen_anim && st.miss_frames >= 3) || timed_out {
            physics.motion_multiplier = 1.0;
            logging::log_info(&format!(
                "MobilityBridge finished: action={} seen={} frames={} scale={:?} end_anim={cur_anim_id}",
                st.action_id, st.seen_anim, st.frames_alive, st.latched_scale
            ));
            *guard = None;
            MOBILITY_ACTIVE.store(false, Ordering::Release);
            return;
        }

        if !in_anim {
            return;
        }

        let px = physics.position.0;
        let pz = physics.position.2;
        if !(px.is_finite() && pz.is_finite()) {
            return;
        }

        match st.kind {
            MobilityMotionKind::DashToTarget {
                baked_root_motion_m,
                unlocked_multiplier,
            } => {
                if let Some(tpos) = st.target_pos {
                    let dx = tpos.x - px;
                    let dz = tpos.z - pz;
                    let dist = dx.hypot(dz);
                    if let Some((qx, qy, qz, qw)) = orientation_facing_dir_xz(dx, dz) {
                        let q = ErQuaternion(qx, qy, qz, qw);
                        physics.orientation = q;
                        physics.interpolated_orientation = q;
                    }
                    let latched = *st.latched_scale.get_or_insert_with(|| {
                        compute_gyoten_motion_multiplier(dist, st.stop_dist, baked_root_motion_m)
                    });
                    if dist <= st.stop_dist {
                        physics.motion_multiplier = 0.0;
                    } else {
                        physics.motion_multiplier = latched;
                    }
                } else {
                    let mult = *st
                        .latched_scale
                        .get_or_insert_with(|| compute_dash_unlocked_multiplier(unlocked_multiplier));
                    physics.motion_multiplier = mult;
                }
            }
            MobilityMotionKind::Backstep { face_window_sec } => {
                if cur_play_time < face_window_sec {
                    if let Some(tpos) = st.target_pos {
                        let dx = tpos.x - px;
                        let dz = tpos.z - pz;
                        if let Some((qx, qy, qz, qw)) = orientation_facing_dir_xz(dx, dz) {
                            let q = ErQuaternion(qx, qy, qz, qw);
                            physics.orientation = q;
                            physics.interpolated_orientation = q;
                        }
                    }
                }
                physics.motion_multiplier = 1.0;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn r3_same_slot_playback_waits_for_reset_and_ends_on_the_next_reset() {
        use mmo_attack::{MmoAttackFrame, MmoAttackPlayback};
        let mut clip = MmoAttackPlayback::new(701030, 701030, 0.65);
        assert_eq!(clip.observe(701030, 0.67, 1.5), MmoAttackFrame::Waiting);
        assert_eq!(clip.observe(701030, 0.0, 1.5), MmoAttackFrame::Started);
        assert_eq!(clip.observe(701030, 0.0, 1.5), MmoAttackFrame::Playing);
        assert_eq!(clip.observe(701030, 0.125, 1.5), MmoAttackFrame::Playing);
        assert_eq!(clip.observe(701030, 0.0, 1.5), MmoAttackFrame::Ended);
    }

    #[test]
    fn mmo_startup_hit_window_closes_before_playback_ends() {
        use mmo_attack::{MmoAttackFrame, MmoAttackPlayback};

        let mut clip = MmoAttackPlayback::new(701030, 0, 0.0);
        assert!(!clip.startup_hit_in_window());
        assert_eq!(clip.observe(701030, 0.0, 2.0), MmoAttackFrame::Started);
        assert!(clip.startup_hit_in_window());
        assert_eq!(clip.observe(701030, 0.124, 2.0), MmoAttackFrame::Playing);
        assert!(clip.startup_hit_in_window());
        assert_eq!(clip.observe(701030, 0.125, 2.0), MmoAttackFrame::Playing);
        assert!(!clip.startup_hit_in_window());
        assert_eq!(clip.observe(701030, 2.0, 2.0), MmoAttackFrame::Ended);
    }

    #[test]
    fn glide_uses_horizontal_camera_axes_and_limits_stick_and_diagonal_speed() {
        let forward = Vec3::new(0.0, -0.8, 0.6);
        assert_eq!(camera_relative_skill_velocity(Vec2::new(0.0, 1.0), forward), Vec3::Z * 5.0);
        assert_eq!(camera_relative_skill_velocity(Vec2::new(1.0, 0.0), forward), Vec3::X * 5.0);
        assert_eq!(camera_relative_skill_velocity(Vec2::splat(0.1), forward), Vec3::ZERO);
        let diagonal = camera_relative_skill_velocity(Vec2::ONE, forward);
        assert!((diagonal.length() - 5.0).abs() < 1e-5);
        assert_eq!(diagonal.y, 0.0);
        assert_eq!(camera_relative_skill_velocity(Vec2::Y, Vec3::Y), Vec3::ZERO);
    }

    #[test]
    fn free_glide_turns_with_input_but_preserves_target_and_idle_facing() {
        for camera in [Vec3::NEG_Z, Vec3::X] {
            for input in [Vec2::X, -Vec2::Y, Vec2::ONE] {
                let target = camera_relative_skill_velocity(input, camera);
                let q = glide_orientation(target, true).unwrap();
                let facing = Quat::from_xyzw(q.0, q.1, q.2, q.3) * Vec3::NEG_Z;
                assert!(facing.dot(target.normalize()) > 0.9999);
                assert!(glide_orientation(target, false).is_none());
            }
        }
        assert!(glide_orientation(Vec3::ZERO, true).is_none());
        assert!(glide_orientation(Vec3::NAN, true).is_none());
    }

    #[test]
    fn glide_accepts_the_native_pad_axes_with_camera_relative_polarity() {
        assert_eq!(pad_axes_to_glide_input(-0.25, -0.75), Some(Vec2::new(0.25, 0.75)));
        assert_eq!(pad_axes_to_glide_input(f32::NAN, 1.0), None);
        let input = pad_axes_to_glide_input(0.0, -1.0).unwrap();
        assert_eq!(camera_relative_skill_velocity(input, Vec3::NEG_X), Vec3::NEG_X * 5.0);
    }

    #[test]
    fn glide_accelerates_reverses_and_releases_without_residual_velocity() {
        let dt = 1.0 / 60.0;
        let forward = Vec3::Z * SKILL_GLIDE_RUN_SPEED;
        let mut velocity = smooth_skill_glide_velocity(Vec3::ZERO, forward, dt);
        assert!((velocity.z - 0.8).abs() < 1e-5);
        for _ in 0..10 {
            velocity = smooth_skill_glide_velocity(velocity, forward, dt);
        }
        assert_eq!(velocity, forward);
        velocity = smooth_skill_glide_velocity(velocity, -forward, dt);
        assert!(velocity.z > 0.0 && velocity.z < forward.z);
        for _ in 0..15 {
            velocity = smooth_skill_glide_velocity(velocity, -forward, dt);
        }
        assert_eq!(velocity, -forward);
        for _ in 0..10 {
            velocity = smooth_skill_glide_velocity(velocity, Vec3::ZERO, dt);
        }
        assert_eq!(velocity, Vec3::ZERO);
    }

    #[test]
    fn glide_drops_velocity_on_clip_change_retrigger_and_player_change() {
        let mut state = SkillGlideState::new();
        state.observe_animation(0x10000, 701030, 0.2);
        state.velocity = Vec3::Z;
        state.observe_animation(0x10000, 701030, 0.3);
        assert_eq!(state.velocity, Vec3::Z);
        state.observe_animation(0x10000, 701030, 0.1);
        assert_eq!(state.velocity, Vec3::ZERO);
        state.velocity = Vec3::Z;
        state.observe_animation(0x10000, 701004, 0.1);
        assert_eq!(state.velocity, Vec3::ZERO);
        state.velocity = Vec3::Z;
        state.observe_animation(0x20000, 701004, 0.2);
        assert_eq!(state.velocity, Vec3::ZERO);
    }

    #[test]
    fn skill_probe_filter_and_utf16_encoding_work() {
        static TEST_BINDINGS: [SkillAnimBinding; 2] = [
            SkillAnimBinding {
                action_id: 1001,
                hkb_event: "W_AttackRightHeavySpecial1End",
                expected_anim_id: 29_030_605,
                label: "test_a",
            },
            SkillAnimBinding {
                action_id: 1002,
                hkb_event: "W_Event60525",
                expected_anim_id: 60_525,
                label: "test_cast",
            },
        ];
        static TEST_CONFIG: JobAnimConfig = JobAnimConfig {
            bindings: &TEST_BINDINGS,
            candidate_hkb_events: &[("W_AttackRightHeavySpecial1End", "test_a"), ("W_Idle", "idle")],
            mobility_configs: &[],
            cast_anim_ids: &[60_525],
            probe_override_action_id: Some(1001),
            left_hand_scabbard_anim_ids: &[701_037],
            full_head_replace_protector_ids: &[870_000],
        };
        set_active_job_config(Some(&TEST_CONFIG));
        assert!(should_enable_left_hand_scabbard_param(701_037, TEST_CONFIG.left_hand_scabbard_anim_ids));
        assert!(!should_enable_left_hand_scabbard_param(0, TEST_CONFIG.left_hand_scabbard_anim_ids));
        assert!(!should_enable_left_hand_scabbard_param(27_110, TEST_CONFIG.left_hand_scabbard_anim_ids));
        assert_eq!(
            resolve_active_head_mask_rows(false, &[10_000, 870_000], TEST_CONFIG.full_head_replace_protector_ids),
            vec![10_000, 870_000]
        );
        // Persistent bare-head / Jingasa masks stay active even when active job is dormant (&[])!
        assert_eq!(
            resolve_active_head_mask_rows(false, &[10_000, 870_000], &[]),
            vec![10_000, 870_000]
        );
        assert!(resolve_active_head_mask_rows(true, &[10_000, 870_000], TEST_CONFIG.full_head_replace_protector_ids).is_empty());
        // Verify vanilla Row 10000 (Bare Head) mask snapshot round-trips bit-for-bit including #60#..#95# hair flags
        let vanilla_10000 = FullHeadMaskFields {
            flag00_upper_face: 0,
            flag01_lower_jaw: 0,
            flag02_ears: 0,
            flag03_head_back: 0,
            flag04_neck: 0,
            flag17_face_overlay: 0,
            flag23_head_acc: 1,
            flag32_hair: 0,
            flag33_eyes: 1,
            flag34_beard: 0,
            flag37_brows_fringe: 1,
            hair_flags_60_95: [1, 1, 1, 1, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0],
            use_face_scale: false,
        };
        let (saved, overridden) = apply_full_head_mask_override(vanilla_10000);
        assert_eq!(saved, vanilla_10000);
        assert_eq!(overridden.flag00_upper_face, 1);
        assert_eq!(overridden.flag02_ears, 1);
        assert_eq!(overridden.flag04_neck, 0);
        assert_eq!(overridden.flag17_face_overlay, 1);
        assert_eq!(overridden.flag23_head_acc, 1);
        assert_eq!(overridden.flag32_hair, 1);
        assert_eq!(overridden.flag33_eyes, 1);
        assert_eq!(overridden.hair_flags_60_95, [1; 16]);
        assert!(!overridden.use_face_scale);
        assert!(skill_uses_anim_probe(1001, true));
        assert!(!skill_uses_anim_probe(1001, false));
        assert!(skill_uses_anim_probe(1002, true));
        assert!(!skill_uses_anim_probe(9999, true));
        assert_eq!(skill_hkb_event_name(1001), Some("W_AttackRightHeavySpecial1End"));
        assert_eq!(skill_hkb_event_name(1002), Some("W_Event60525"));
        clear_active_job_config();
        assert!(!skill_uses_anim_probe(1001, true));

        // Verify mobility math: orientation_facing_dir_xz matches game_state::forward_from_orientation_xyzw!
        for (dx, dz) in [(0.0f32, -1.0), (1.0, 0.0), (0.0, 1.0), (-0.6, 0.8)] {
            let (qx, qy, qz, qw) = orientation_facing_dir_xz(dx, dz).unwrap();
            let fwd = game_state::forward_from_orientation_xyzw(qx, qy, qz, qw).unwrap();
            let exp = Vec3::new(dx, 0.0, dz).normalize();
            assert!((fwd - exp).length() < 1e-4, "facing mismatch for ({dx},{dz}): got {fwd:?}");
        }
        assert_eq!(compute_gyoten_motion_multiplier(1.5, 1.8, 8.5), 0.0);
        let mid = compute_gyoten_motion_multiplier(6.05, 1.8, 8.5);
        assert!((mid - 0.5).abs() < 1e-3);
        assert!(compute_gyoten_motion_multiplier(20.0, 1.8, 8.5) <= 1.45);
        // W07c Gate 0: unlocked gap-closer covers full range (aligned with locked 1.20..1.45) and clamps safely.
        assert!((compute_dash_unlocked_multiplier(1.35) - 1.35).abs() < 1e-5);
        assert!(compute_dash_unlocked_multiplier(1.35) >= 1.20);
        assert!((compute_dash_unlocked_multiplier(2.5) - 1.45).abs() < 1e-5);
        assert!((compute_dash_unlocked_multiplier(f32::NAN) - 1.35).abs() < 1e-5);

        assert!(should_trigger_bridge_for_source(ActionSource::Hotkey));
        assert!(should_trigger_bridge_for_source(ActionSource::MmoHotbar));
        assert!(should_trigger_bridge_for_source(ActionSource::DebugUi));
        assert!(!should_trigger_bridge_for_source(ActionSource::SoulsAnim));

        let buf = encode_utf16_nul("W_Attack");
        assert_eq!(buf.len(), 9);
        assert_eq!(*buf.last().unwrap(), 0);
        assert_eq!(buf[0], b'W' as u16);

        assert!(!is_action_anim_candidate(0));
        assert!(!is_action_anim_candidate(22_100)); // locomotion
        assert!(!is_action_anim_candidate(27_110)); // roll
        assert!(!is_action_anim_candidate(60_000)); // roll
        assert!(is_action_anim_candidate(29_033_000)); // katana 1H R2
        assert!(is_action_anim_candidate(29_040_000)); // katana 2H R1
        assert!(is_action_anim_candidate(60_503)); // W02d1 a000 W_Event60503 (non-roll!)
        assert!(is_action_anim_candidate(60_470)); // W07a LB3 W_Event60470 (non-roll!)
        assert!(is_action_anim_candidate(6_002)); // W07a Feint W_Event6002
        assert!(is_action_anim_candidate(701_001)); // Gate-0 FFXIV_Action_SM custom slot
        assert!(!needs_w_event_idle_bounce("W_FFXIV_ProbeA", 701_001, 701_001, 1241));
        assert!(is_action_anim_candidate(68_000)); // gesture

        // W_Event self-retrigger bounce checks (e.g. Tenka Goken 7488 -> Kaeshi Goken 16485 on W_Event65012)
        assert!(needs_w_event_idle_bounce("W_Event65012", 65012, 65012, 1241));
        assert!(needs_w_event_idle_bounce("W_Event60220", 60220, 60220, 1241));
        assert!(!needs_w_event_idle_bounce("W_Event65012", 65012, 0, 1241));
        assert!(!needs_w_event_idle_bounce("W_Event65012", 65012, 60525, 1241));
        assert!(!needs_w_event_idle_bounce("W_Event65012", 65012, 65012, -1));
        assert!(!needs_w_event_idle_bounce("W_AttackBothHeavySpecial2End", 29032615, 29032615, 1241));
        assert_eq!(AnimTriggerPhase::from_u8(3), AnimTriggerPhase::BounceToIdle);
    }

    #[test]
    fn observe_tracker_discovers_live_anim_tracks_r2_chain_and_native_roll_cancel() {
        let mut tr = AnimObserveTracker::new(0, 0.0);
        // Frame 1: still idle
        assert_eq!(
            tr.step(ObserveSample {
                live_anim_id: 0,
                ..Default::default()
            }),
            ObserveDecision::Continue
        );
        // Frame 2: R2 start clip begins
        assert_eq!(
            tr.step(ObserveSample {
                live_anim_id: 29_033_000,
                play_time: 0.016,
                anim_length: 0.45,
                ..Default::default()
            }),
            ObserveDecision::Started {
                observed_anim_id: 29_033_000,
                latency_frames: 2,
                anim_length: 0.45,
            }
        );
        // Frame 3: R2 chains into R2 release clip (same 29033xxx family)
        assert_eq!(
            tr.step(ObserveSample {
                live_anim_id: 29_033_005,
                play_time: 0.02,
                anim_length: 1.10,
                ..Default::default()
            }),
            ObserveDecision::Started {
                observed_anim_id: 29_033_005,
                latency_frames: 3,
                anim_length: 1.10,
            }
        );
        // Frame 4: advancing inside R2 release
        assert_eq!(
            tr.step(ObserveSample {
                live_anim_id: 29_033_005,
                play_time: 0.35,
                anim_length: 1.10,
                possible_cancel_sp_move: true,
                ..Default::default()
            }),
            ObserveDecision::Continue
        );
        // Frame 5: native dodge roll cancels the attack
        assert_eq!(
            tr.step(ObserveSample {
                live_anim_id: 27_110,
                is_dodging: true,
                ..Default::default()
            }),
            ObserveDecision::RollCancelled {
                from_anim_id: 29_033_005,
                roll_anim_id: 27_110,
                at_time_sec: 0.35,
            }
        );
    }

    #[test]
    fn observe_tracker_detects_natural_end_and_timeout() {
        let mut tr = AnimObserveTracker::new(0, 0.0);
        let _ = tr.step(ObserveSample {
            live_anim_id: 29_032_000,
            play_time: 0.02,
            anim_length: 0.85,
            ..Default::default()
        });
        let _ = tr.step(ObserveSample {
            live_anim_id: 29_032_000,
            play_time: 0.80,
            anim_length: 0.85,
            ..Default::default()
        });
        assert_eq!(
            tr.step(ObserveSample {
                live_anim_id: 0,
                ..Default::default()
            }),
            ObserveDecision::Ended {
                from_anim_id: 29_032_000,
                next_anim_id: 0,
                max_play_time: 0.80,
                anim_length: 0.85,
            }
        );

        let mut tr_to = AnimObserveTracker::new(0, 0.0);
        let mut last = ObserveDecision::Continue;
        for _ in 0..START_TIMEOUT_FRAMES {
            last = tr_to.step(ObserveSample {
                live_anim_id: 0,
                ..Default::default()
            });
        }
        assert_eq!(last, ObserveDecision::TimedOut { last_seen_anim_id: 0 });
    }

    #[test]
    fn observe_tracker_detects_rapid_same_state_retrigger_even_near_zero_play_time() {
        // Simulate rapid 5Hz spam on FFXIV_Action_SM (`701013` Tenka Goken) when pre_submit_play_time was 0.000s:
        // during Havok's 10-frame latency the previous clip advances to ~0.150s, then resets to 0.000s!
        let mut tr = AnimObserveTracker::new(701_013, 0.0);
        for f in 1..=9 {
            let d = tr.step(ObserveSample {
                live_anim_id: 701_013,
                play_time: f as f32 * (1.0 / 60.0),
                anim_length: 1.833,
                ..Default::default()
            });
            assert_eq!(d, ObserveDecision::Continue);
        }
        assert_eq!(
            tr.step(ObserveSample {
                live_anim_id: 701_013,
                play_time: 0.0,
                anim_length: 1.833,
                ..Default::default()
            }),
            ObserveDecision::Started {
                observed_anim_id: 701_013,
                latency_frames: 10,
                anim_length: 1.833,
            }
        );
    }

    #[test]
    fn auto_face_matches_er_neg_z_forward_for_all_directions_and_cancels_on_roll_stagger_death() {
        let player_pos = Vec3::new(10.0, 0.0, 20.0);
        // Test N (-Z), S (+Z), E (+X), W (-X), and oblique diagonals
        for (dx, dz) in [
            (0.0f32, -5.0),
            (0.0, 5.0),
            (5.0, 0.0),
            (-5.0, 0.0),
            (3.0, -4.0),
            (-4.0, 3.0),
            (-3.0, -3.0),
            (4.0, 4.0),
        ] {
            let mut st = Some(AutoFaceRequest {
                target_pos: Vec3::new(player_pos.x + dx, 0.0, player_pos.z + dz),
                frames_remaining: 3,
            });
            let step = step_auto_face_state(&mut st, player_pos, false, 29_030_605, 1000, true);
            let AutoFaceStep::ApplyOrientation(qx, qy, qz, qw) = step else {
                panic!("expected ApplyOrientation for ({dx},{dz}), got {step:?}");
            };
            let fwd = game_state::forward_from_orientation_xyzw(qx, qy, qz, qw).unwrap();
            let expected = Vec3::new(dx, 0.0, dz).normalize();
            assert!(
                (fwd - expected).length() < 1e-4,
                "ER -Z facing mismatch for ({dx},{dz}): got {fwd:?} expected {expected:?}"
            );
            assert_eq!(st.unwrap().frames_remaining, 2);
        }

        // Countdown expires cleanly after remaining frames
        let mut st = Some(AutoFaceRequest {
            target_pos: Vec3::new(15.0, 0.0, 20.0),
            frames_remaining: 2,
        });
        assert!(matches!(
            step_auto_face_state(&mut st, player_pos, false, 0, 1000, true),
            AutoFaceStep::ApplyOrientation(..)
        ));
        assert!(matches!(
            step_auto_face_state(&mut st, player_pos, false, 0, 1000, true),
            AutoFaceStep::ApplyOrientation(..)
        ));
        assert!(st.is_none());
        assert_eq!(
            step_auto_face_state(&mut st, player_pos, false, 0, 1000, true),
            AutoFaceStep::Idle
        );

        // Immediate cancel on dodge roll, roll anim_id, stagger anim_id, and death (hp <= 0)
        for (dodging, anim_id, hp) in [
            (true, 0, 1000),
            (false, 27_110, 1000),
            (false, 10_050, 1000),
            (false, 17_000, 1000),
            (false, 0, 0),
        ] {
            let mut st = Some(AutoFaceRequest {
                target_pos: Vec3::new(15.0, 0.0, 20.0),
                frames_remaining: 8,
            });
            assert_eq!(
                step_auto_face_state(&mut st, player_pos, dodging, anim_id, hp, true),
                AutoFaceStep::Cancelled,
                "must cancel immediately for dodging={dodging} anim={anim_id} hp={hp}"
            );
            assert!(st.is_none());
        }
    }

    const SKILL_MOVE_TEST_CONFIG: JobAnimConfig = JobAnimConfig {
        bindings: &[],
        candidate_hkb_events: &[],
        mobility_configs: &[
            MobilityMotionConfig {
                action_id: 7492,
                expected_anim_id: 701_017,
                kind: MobilityMotionKind::DashToTarget { baked_root_motion_m: 8.5, unlocked_multiplier: 1.35 },
            },
            MobilityMotionConfig {
                action_id: 36926,
                expected_anim_id: 704_023,
                kind: MobilityMotionKind::DashToTarget { baked_root_motion_m: 8.5, unlocked_multiplier: 1.0 },
            },
        ],
        cast_anim_ids: &[701_011, 702_002, 702_003, 703_003, 703_004],
        probe_override_action_id: None,
        left_hand_scabbard_anim_ids: &[],
        full_head_replace_protector_ids: &[],
    };

    #[test]
    fn glide_short_stop_covers_all_jobs_and_preserves_slidecast_and_mobility() {
        use SkillGlideDecision::*;
        let decide = |id, mode, ms, time, tail| {
            skill_glide_decision(skill_clip(&SKILL_MOVE_TEST_CONFIG, id), id, mode, ms, time, tail)
        };
        for id in [701_030, 702_007, 703_001, 703_002, 704_001, 704_012] {
            assert_eq!(decide(id, SkillMoveMode::Glide, 0, 0.0, false), Allow);
            assert_eq!(decide(id, SkillMoveMode::Glide, 125, 0.124, false), ShortStop);
            assert_eq!(decide(id, SkillMoveMode::Glide, 125, 0.125, false), Allow);
            assert_eq!(decide(id, SkillMoveMode::HardLock, 0, 1.2, true), HardLock);
        }
        for (mode, blocked) in [(SkillMoveMode::Glide, Ineligible), (SkillMoveMode::HardLock, HardLock)] {
            for id in [702_002, 702_003, 703_003, 703_004] {
                assert_eq!(decide(id, mode, 125, 0.0, false), blocked);
                assert_eq!(decide(id, mode, 125, 0.0, true), Allow);
            }
            assert_eq!(decide(701_011, mode, 125, 0.0, true), blocked);
            for id in [701_017, 701_046, 701_062, 702_070, 702_076, 703_051, 704_023, 704_051] {
                assert_eq!(decide(id, mode, 125, 0.0, true), Ineligible);
            }
        }
    }

    #[test]
    fn movement_cancel_requires_recovery_and_sustained_input() {
        let allowed = |id, play_time, length, raw, duration| {
            can_cancel_skill_for_movement(
                skill_clip(&SKILL_MOVE_TEST_CONFIG, id), play_time, length, raw, duration,
            )
        };
        assert!((movement_cancel_sec(0.6) - 0.42).abs() < 1e-6);
        assert_eq!(movement_cancel_sec(0.1), 0.15);
        assert_eq!(movement_cancel_sec(0.05), 1.133);
        assert_eq!(movement_cancel_sec(2.0), 1.133);
        for id in [701_030, 702_007, 703_001, 703_002, 704_001, 704_012] {
            assert!(!allowed(id, 0.419, 0.6, true, 0.1));
            assert!(allowed(id, 0.421, 0.6, true, 0.025));
            assert!(!allowed(id, 1.132, 2.0, true, 0.1));
            assert!(!allowed(id, 1.133, 2.0, true, 0.024));
            assert!(!allowed(id, 1.133, 2.0, false, 0.1));
            assert!(allowed(id, 1.133, 2.0, true, 0.025));
        }
        for id in [701_011, 701_017, 701_060, 702_002, 702_003, 702_076, 703_003, 703_004, 703_051, 704_023, 704_051] {
            assert!(!allowed(id, 1.3, 2.0, true, 0.1));
        }
    }

    #[test]
    fn movement_cancel_dispatch_latch_rearms_on_animation_restart() {
        let mut latch = MovementCancelLatch { last_sent: Some((1, 701_030, 0.42)) };
        assert!(latch.already_sent(1, 701_030, 0.42));
        assert!(latch.already_sent(1, 701_030, 0.55));
        assert!(!latch.already_sent(1, 701_030, 0.50));
        latch.last_sent = Some((1, 701_030, 0.42));
        assert!(!latch.already_sent(1, 702_007, 0.6));
        latch.last_sent = Some((1, 702_007, 0.42));
        assert!(!latch.already_sent(2, 702_007, 0.6));
    }
}
