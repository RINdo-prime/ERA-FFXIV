//! Zero-MinHook read-only Enemy `TAE + BehaviorParam + AtkParam_Npc/BulletParam + Havok Sweep`
//! exact real-time AOE telegraph engine (`W04b` -> `W06b` -> `W06d`).
//!
//! Verified directly against Elden Ring 1.16 (`eldenring.exe` SHA-256 `f9118fea...`):
//! - `CSChrTimeActModule + 0x10` (`hvk_anim`):
//!   - `+0x98`: `entry_count: u32` (sorted ascending by `anim_id`, verified from `RVA 0x1b4350`)
//!   - `+0xa0`: `entries_ptr: *const TaeAnimEntry` (72-byte `0x48` stride):
//!     - `+0x00`: `anim_id: u32`
//!     - `+0x08`: `hka_binding: *const hkaAnimationBinding` (`RVA 0x3c4abf`)
//!     - `+0x10`: `tae_track: *const TaeTrack`
//! - `TaeTrack` (`RVA 0x26523d0`): `+0x08 groups_ptr`, `+0x24 group_count`
//! - `TAE Action 1` (`InvokeAttackBehavior`): `+0x08 behavior_judge_id: i32`
//! - `TAE Action 2` (`InvokeBulletBehavior`): `+0x00 launch_dmy_poly: i32`, `+0x08 behavior_judge_id: i32`
//! - `TAE Action 304` (`InvokeThrow`): `+0x04 behavior_judge_id: i32`
//! - `ATK_PARAM_ST`: all 16 hitbox slots (`hit0..15`), filtering `hit_type == 3 (Map Collision)`.
//! - `BULLET_PARAM_ST`: full ballistic integration (velocity, accel, gravity ground-clip, spread
//!   radius, multi-shot fan, and 1-hop `hit_bullet_id` explosion circle).
//! - Real-time `[start_time, end_time]` swept capsule envelope via `havok_sweep` (`hkaAnimation`
//!   zero-TLS `vtable[5]` + `hkaDefaultAnimatedReferenceFrame` root motion), with runtime
//!   self-observation fallback for quantized tracks — ZERO hardcoded boss shape overrides.
//!
//! Strictly read-only, zero MinHooks, zero D3D12 hooks, null- & bounds-guarded at every hop,
//! wrapped in `std::panic::catch_unwind`, capped at `<= 8` nearby hostile enemies, and independently
//! timed via QPC (`telegraph_scan_cpu_p95_us < 100 us` hard budget).

use std::collections::HashMap;
use std::panic::{self, AssertUnwindSafe};
use std::ptr;

use eldenring::cs::{
    AtkParam_Npc, BehaviorParam, Bullet, ChrIns, ChrSet, ChrSetEntry, NpcParam,
    SoloParamRepository, ThrowNodeState, WorldChrMan,
};
use eldenring::param::{ATK_PARAM_ST, BEHAVIOR_PARAM_ST, BULLET_PARAM_ST, NPC_PARAM_ST};
use fromsoftware_shared::{FromStatic, OwnedPtr};
use glam::{Vec2, Vec3};

use crate::combat::boss_telegraph_table::{
    generic_telegraph_danger, generic_telegraph_label, lookup_boss_move_metadata,
    TelegraphDangerTier,
};
use crate::combat::havok_sweep::{
    self, CachedSweepTrack, ExtractedRootMotion, LiveBoneCalibrationCache, LocalSweptCapsule,
    ModelSpaceCapsuleSample, SweepSourceKind,
};
use crate::combat::target::{
    is_valid_user_ptr, resolve_chr_display_name, safe_opt_owned_ref, safe_owned_ref,
    safe_resolve_chr_ins, LockedTargetSnapshot, TargetHandleKey,
};
use crate::combat::world_scan::{passes_target_safety_filter, TargetSafetyInput};
use crate::game_state::{forward_from_orientation_xyzw, is_hit_stagger_anim};
use crate::logging;
use crate::metrics::{qpc_now, qpc_ticks_to_ms};
use crate::skeleton::{self, EnemyHitboxReach, LiveHitCapsuleWorld};
use crate::weapon_detect::safe_solo_param_file;

/// Hard upper bound on active hostile enemies inspected per frame.
pub const MAX_TELEGRAPH_SCAN_ENEMIES: usize = 8;
/// Maximum world distance (meters) from player to scan non-locked hostile enemies.
pub const MAX_TELEGRAPH_SCAN_DIST_M: f32 = 25.0;
/// Maximum composite ground Omen shapes emitted per single enemy attack (e.g. slam + volley).
pub const MAX_SHAPES_PER_ATTACK: usize = 4;
/// Maximum active damage hitbox slots kept per `ATK_PARAM_ST` row (out of 16 ER slots).
pub const MAX_ATK_CAPSULE_SLOTS: usize = 8;
/// Maximum `ChrSet` slots inspected per frame by the round-robin discovery cursor.
const DISCOVERY_SLOTS_PER_FRAME: usize = 64;
/// Verified Elden Ring 1.16 `TaeAnimEntry` stride in `hvk_anim` (`RVA 0x1b43ad`: `9 * 8 = 0x48`).
const TAE_ANIM_ENTRY_STRIDE: usize = 0x48;
/// Bounded TAE cache capacity (cleared on world change / overflow).
const MAX_TAE_CACHE_ENTRIES: usize = 256;
/// Rolling QPC timing window for independent `telegraph_scan_cpu_p95_us`.
const TIMING_WINDOW_SIZE: usize = 256;

/// TAE Action IDs representing enemy attacks & native turning control (`TAE.Template.ER.xml`).
pub const TAE_ACTION_JUMP_TABLE: u32 = 0;
pub const TAE_JUMP_TABLE_DISABLE_TURNING: i32 = 7;
pub const TAE_ACTION_ATTACK_BEHAVIOR: u32 = 1;
pub const TAE_ACTION_BULLET_BEHAVIOR: u32 = 2;
pub const TAE_ACTION_SET_TURN_SPEED: u32 = 224;
pub const TAE_ACTION_INVOKE_THROW: u32 = 304;

/// Parsed native TAE turning-control event (`Action 0 JumpTable=7 Disable Turning` or
/// `Action 224 Set Turn Speed`) used to determine the exact turn-lock timestamp (`t_lock_tae`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TaeTurnEvent {
    pub start_time: f32,
    pub end_time: f32,
    pub is_disable: bool,
    pub turn_speed_deg_s: f32,
}

/// Pure turn-lock timing & in-swing widening plan computed from a skill's TAE turning events.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TurnLockPlan {
    /// Earliest animation timestamp when TAE turning ends (`0.0` = stamp immediately on cast start!).
    pub t_lock_tae: f32,
    /// Reaction-budget hard cap honoring the full TAE turning window up to `window_start - 0.38s`.
    pub t_lock_max: f32,
    /// Pre-computed angular half-width widening (radians) for residual in-window tracking (`SetTurnSpeed > 0`).
    pub in_window_turn_rad: f32,
}

/// Pure solver computing `(t_lock_tae, t_lock_max, in_window_turn_rad)` from parsed ER TAE turn events.
pub fn compute_turn_lock_plan(
    turn_events: &[TaeTurnEvent],
    window_start: f32,
    window_end: f32,
) -> TurnLockPlan {
    if !window_start.is_finite() || window_start <= 0.0 {
        return TurnLockPlan {
            t_lock_tae: 0.0,
            t_lock_max: 0.0,
            in_window_turn_rad: 0.0,
        };
    }
    // Fast windups (<= 0.55s) stamp immediately; longer windups honor full TAE tracking up to
    // `window_start - 0.38s` so late horse/boss turns (e.g. c3251 anim=3009/3019) never lock 40°-75° early!
    let t_lock_max = if window_start <= 0.55 {
        0.0
    } else {
        (window_start - 0.38).max(0.0)
    };

    let mut earliest_disable_into_hit: Option<f32> = None;
    let mut latest_pos_turn_end: Option<f32> = None;
    let mut in_window_turn_deg = 0.0f32;

    for ev in turn_events {
        if !(ev.start_time.is_finite() && ev.end_time.is_finite() && ev.end_time > ev.start_time) {
            continue;
        }
        if ev.is_disable {
            if ev.start_time < window_start && ev.end_time >= window_start - 0.15 {
                earliest_disable_into_hit = Some(match earliest_disable_into_hit {
                    Some(prev) => prev.min(ev.start_time),
                    None => ev.start_time,
                });
            }
        } else if ev.turn_speed_deg_s > 1.0 {
            if ev.start_time < window_start {
                let end_c = ev.end_time.min(window_start);
                latest_pos_turn_end = Some(match latest_pos_turn_end {
                    Some(prev) => prev.max(end_c),
                    None => end_c,
                });
            }
            if window_end.is_finite() && window_end > window_start {
                let ov0 = ev.start_time.max(window_start);
                let ov1 = ev.end_time.min(window_end);
                if ov1 > ov0 {
                    in_window_turn_deg += ev.turn_speed_deg_s * (ov1 - ov0);
                }
            }
        }
    }

    let raw_lock = if let Some(t_dis) = earliest_disable_into_hit {
        t_dis
    } else if let Some(t_end) = latest_pos_turn_end {
        t_end
    } else {
        0.0
    };

    TurnLockPlan {
        t_lock_tae: raw_lock.clamp(0.0, t_lock_max),
        t_lock_max,
        in_window_turn_rad: (in_window_turn_deg * 0.5).clamp(0.0, 35.0).to_radians(),
    }
}

/// Apply one-shot static angular widening (`in_window_turn_rad`) to baked `ConeFan` parts so
/// in-swing residual tracking stays safely covered while the ground Omen stays 100% motionless.
#[inline]
pub fn apply_in_window_turn_widening(parts: &mut [FittedTelegraphPart], in_window_turn_rad: f32) {
    if !in_window_turn_rad.is_finite() || in_window_turn_rad <= 1e-3 {
        return;
    }
    for part in parts {
        if let TelegraphShape::ConeFan { half_angle_rad, .. } = &mut part.shape {
            *half_angle_rad = (*half_angle_rad + in_window_turn_rad).min(std::f32::consts::PI * 0.94);
        }
    }
}

/// Clamp excessive raw Havok forward root-motion lunges to actual AI/collision braking distance near
/// the target (`target_dist_m - body_r * 0.35`, floor `3.2m`) so moves like Tree Sentinel `anim=3009`
/// (`18.2m` raw root motion vs `9.8m` actual player distance) stamp directly on the real impact zone
/// instead of overshooting `~8m` behind the player.
pub fn clamp_forward_lunge_samples(
    samples: &mut [LocalSweptCapsule],
    root_travel_m: &mut f32,
    root_disp_canon: &mut Vec3,
    pivot_xz: &mut Vec2,
    target_dist_m: f32,
    body_r: f32,
) {
    if samples.is_empty()
        || !target_dist_m.is_finite()
        || !pivot_xz.y.is_finite()
        || pivot_xz.y <= 3.8
    {
        return;
    }
    let max_fwd_root = (target_dist_m - (body_r * 0.35).clamp(0.20, 0.85)).max(3.2);
    if pivot_xz.y <= max_fwd_root + 0.35 {
        return;
    }
    let mut min_z = f32::MAX;
    for s in samples.iter() {
        min_z = min_z.min(s.p1.z.min(s.p2.z));
    }
    if min_z >= pivot_xz.y * 0.55 {
        // End-of-lunge impact strike: translate forward Z rigidly so weapon blade arc/radius stays 1:1!
        let excess_fwd = pivot_xz.y - max_fwd_root;
        for s in samples.iter_mut() {
            s.p1.z -= excess_fwd;
            s.p2.z -= excess_fwd;
        }
        pivot_xz.y = max_fwd_root;
        if root_disp_canon.z > max_fwd_root {
            root_disp_canon.z = max_fwd_root;
        }
    } else {
        // Continuous rush corridor active from origin through lunge: scale positive forward Z proportionally.
        let ratio = (max_fwd_root / pivot_xz.y).clamp(0.25, 1.0);
        for s in samples.iter_mut() {
            if s.p1.z > 1.2 {
                s.p1.z = 1.2 + (s.p1.z - 1.2) * ratio;
            }
            if s.p2.z > 1.2 {
                s.p2.z = 1.2 + (s.p2.z - 1.2) * ratio;
            }
        }
        pivot_xz.y *= ratio;
        root_disp_canon.z *= ratio;
        *root_travel_m *= ratio;
    }
}

/// Deduplicate concentric/overlapping secondary `Circle` & `ConeFan` sub-shapes (eliminating
/// `[ConeFanx2]` double-circle visual clutter while preserving `LineRect + impact Circle` mortars
/// and multi-shot angled `LineRect` fans).
pub fn deduplicate_overlapping_parts(parts: &mut Vec<FittedTelegraphPart>) {
    if parts.len() <= 1 {
        return;
    }
    let mut kept: Vec<FittedTelegraphPart> = Vec::with_capacity(parts.len());
    for cand in parts.drain(..) {
        let cand_is_radial = matches!(
            cand.shape,
            TelegraphShape::Circle { .. } | TelegraphShape::ConeFan { .. }
        );
        let mut merged = false;
        if cand_is_radial {
            let cand_c = Vec2::new(cand.offset_right, cand.offset_fwd);
            let cand_r = cand.shape.outer_extent_m();
            for ex in &mut kept {
                let ex_is_radial = matches!(
                    ex.shape,
                    TelegraphShape::Circle { .. } | TelegraphShape::ConeFan { .. }
                );
                if !ex_is_radial {
                    continue;
                }
                let ex_c = Vec2::new(ex.offset_right, ex.offset_fwd);
                let ex_r = ex.shape.outer_extent_m();
                let dist = (cand_c - ex_c).length();
                if dist <= ex_r.max(cand_r) * 0.65 {
                    if cand_r > ex_r * 1.05 {
                        *ex = cand;
                    }
                    merged = true;
                    break;
                }
            }
        }
        if !merged && kept.len() < MAX_SHAPES_PER_ATTACK {
            kept.push(cand);
        }
    }
    *parts = kept;
}

/// `ATK_PARAM_HIT_TYPE == 3`: Map Collision Detection (non-damaging to players, filtered out).
pub const ATK_HIT_TYPE_MAP_COLLISION: u8 = 3;

/// Attack source kind derived from TAE + BehaviorParam.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TelegraphSourceKind {
    MeleeAtkParam,
    BulletParam,
    ThrowGrab,
    TaeFallback,
}

impl TelegraphSourceKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::MeleeAtkParam => "TAE+AtkParam",
            Self::BulletParam => "TAE+Bullet",
            Self::ThrowGrab => "TAE+Throw",
            Self::TaeFallback => "TAE(Fallback)",
        }
    }
}

/// Phase of an active enemy attack telegraph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TelegraphPhase {
    /// Wind-up cast before hitbox opens (`0.0..1.0`).
    Windup,
    /// Hitbox currently active (`1.0`).
    ActiveHit,
}

/// Full parsed `BULLET_PARAM_ST` kinematic & geometric specification (`W06d` Gate a/b).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BulletKinematics {
    pub launch_dmy_poly: i32,
    pub init_velocity: f32,
    pub accel_in_range: f32,
    pub accel_out_range: f32,
    pub max_velocity: f32,
    pub min_velocity: f32,
    pub accel_time: f32,
    pub life: f32,
    pub dist: f32,
    pub gravity_in_range: f32,
    pub gravity_out_range: f32,
    pub hit_radius: f32,
    pub hit_radius_max: f32,
    pub spread_time: f32,
    pub num_shoot: u16,
    pub shoot_angle_deg: i16,
    pub shoot_angle_interval_deg: i16,
    pub shoot_angle_xz_deg: i8,
    pub ballistic_calc_type: u8,
    pub follow_type: u8,
    pub emitte_pos_type: u8,
    pub random_create_radius: f32,
    pub follow_offset_radius: f32,
    /// 1-hop damaging child explosion radius (`hit_bullet_id`), `0.0` if none.
    pub child_explosion_radius: f32,
}

/// Cached summary of one attack event inside a `(hvk_anim_ptr, anim_id)` TAE track.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CachedTaeAttackEvent {
    pub start_time: f32,
    pub end_time: f32,
    pub action_type: u32,
    pub behavior_judge_id: i32,
    pub ref_param_id: i32,
    /// Exact `ATK_PARAM_ST` row IDs belonging to this event (for `MeleeAtkParam`: `[atk_id]`;
    /// for `BulletParam`: `[bul.atk_id_bullet, sub_bul.atk_id_bullet]`).
    pub associated_atk_ids: [i32; 4],
    pub associated_atk_id_count: u8,
    pub launch_dmy_poly: i32,
    pub hit_source_type: u8,
    pub atk_super_armor: f32,
    pub atk_total_damage: u32,
    pub atk_damage_level: u8,
    pub atk_knockback_dist: f32,
    pub max_hit_radius: f32,
    pub bullet_kinematics: Option<BulletKinematics>,
    /// True when `AtkParam_Npc` contains at least one two-point weapon blade capsule (`dmy1 != dmy2`).
    pub has_weapon_capsule: bool,
    /// Up to 8 active `(hit_dmy_poly1, hit_dmy_poly2, hit_radius)` entries from `ATK_PARAM_ST`
    /// (`hit_type == 3` Map Collision already filtered out).
    pub hit_capsules: [(i16, i16, f32); MAX_ATK_CAPSULE_SLOTS],
    pub hit_capsule_count: u8,
    pub source_kind: TelegraphSourceKind,
    pub is_bullet: bool,
    pub is_throw: bool,
}

/// Unified multi-shape ground AOE telegraph geometry (`W06b` -> `W06d` exact inner/outer + eccentric + asymmetric).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TelegraphShape {
    /// Full circular ground AOE (`general_1bf` / `msk_grd1bf.atex`); eccentric center carried in `ring.center`.
    Circle { radius: f32 },
    /// Hollow ring / donut AOE (`gl_sircle_*` / `msk_grd1bf.atex` dual-rim).
    Donut { inner_radius: f32, outer_radius: f32 },
    /// Oriented cone / sector sweep (`gl_fan*_1bf` / `msk_grd1bf.atex`) centered along `ring.forward`
    /// (which may be rotated by asymmetric `yaw_offset_rad`) with optional hollow `inner_radius`.
    ConeFan {
        inner_radius: f32,
        radius: f32,
        half_angle_rad: f32,
    },
    /// Oriented line / thrust / charge / bullet corridor (`general02f` / `squa_s001df` + `squa_s001bf`).
    LineRect { half_width: f32, length: f32 },
}

impl TelegraphShape {
    /// Maximum outer ground radius / half-extent.
    #[inline]
    pub fn outer_extent_m(self) -> f32 {
        match self {
            Self::Circle { radius } => radius,
            Self::Donut { outer_radius, .. } => outer_radius,
            Self::ConeFan { radius, .. } => radius,
            Self::LineRect { half_width, length } => half_width.max(length * 0.5),
        }
    }

    #[inline]
    pub const fn short_tag(self) -> &'static str {
        match self {
            Self::Circle { .. } => "Circle",
            Self::Donut { .. } => "Donut",
            Self::ConeFan { .. } => "ConeFan",
            Self::LineRect { .. } => "LineRect",
        }
    }
}

/// Single fitted local-space warning shape emitted by the exact geometric solver (`+X=right, +Z=fwd`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FittedTelegraphPart {
    /// Eccentric center offset along enemy horizontal right (`+X`) and forward (`+Z`).
    pub offset_right: f32,
    pub offset_fwd: f32,
    /// Center yaw offset in radians around world `+Y` (`+` = toward `enemy_right`, `-` = toward `-enemy_right`).
    pub yaw_offset_rad: f32,
    pub shape: TelegraphShape,
}

/// Oriented capsule / OBB body exclusion volume for eliminating ground decal bleed onto
/// mounted bosses (e.g. Tree Sentinel's ~3.4m warhorse) and tall/wide enemies.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EnemyExclusionVolume {
    /// Enemy/mount ground root position in world space (NEVER shifted to eccentric AOE center!).
    pub root_pos: Vec3,
    /// Normalized horizontal forward direction (`orientation * -Z`, NEVER rotated by asymmetric fan yaw!).
    pub forward: Vec3,
    /// Lateral horizontal exclusion radius (meters).
    pub radius: f32,
    /// Longitudinal half-length along `forward` (`0.0` = upright cylinder, `~1.65m` = mounted steed).
    pub half_length: f32,
    /// Center shift along `forward` relative to `root_pos` (meters).
    pub fwd_shift: f32,
    /// Maximum vertical exclusion height above `root_pos.y` (meters).
    pub height_max: f32,
}

impl Default for EnemyExclusionVolume {
    fn default() -> Self {
        Self {
            root_pos: Vec3::ZERO,
            forward: Vec3::NEG_Z,
            radius: 0.75,
            half_length: 0.0,
            fwd_shift: 0.0,
            height_max: 2.8,
        }
    }
}

/// Pure resolved ground AOE warning geometry for 1 Omen decal (supports eccentric center,
/// asymmetric rotated forward, hollow ConeFan/Donut, and per-caster mount exclusion).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EnemyTelegraphRing {
    pub center: Vec3,
    pub forward: Vec3,
    pub radius: f32,
    pub shape: TelegraphShape,
    pub danger: TelegraphDangerTier,
    pub exclusion: EnemyExclusionVolume,
    pub progress: f32,
    pub is_active_hit: bool,
    pub fade_alpha: f32,
}

/// Live enemy castbar + composite ground AOE telegraph snapshot for 1 active enemy.
#[derive(Debug, Clone)]
pub struct ActiveEnemyTelegraph {
    pub handle: TargetHandleKey,
    pub npc_id: i32,
    pub npc_param_id: i32,
    pub is_locked: bool,
    pub display_name: String,
    pub action_label: String,
    pub danger: TelegraphDangerTier,
    pub has_name_metadata: bool,
    pub sweep_source: SweepSourceKind,
    pub anim_id: i32,
    pub anim_time: f32,
    pub anim_length: f32,
    pub window_start: f32,
    pub window_end: f32,
    pub progress: f32,
    pub phase: TelegraphPhase,
    pub action_type: u32,
    pub behavior_judge_id: i32,
    pub ref_param_id: i32,
    /// All exact `ATK_PARAM_ST` IDs merged into this rendered Omen (primary hit + concurrent hits +
    /// bullet/child-explosion `atk_id_bullet`) so `combat_pacing` matches with zero cross-move misfires.
    pub associated_atk_ids: [i32; 4],
    pub associated_atk_id_count: u8,
    pub source_kind: TelegraphSourceKind,
    /// Primary ground warning shape (always `rings[0]`).
    pub ring: EnemyTelegraphRing,
    /// All composite ground warning shapes for this attack (`1..=MAX_SHAPES_PER_ATTACK`).
    pub rings: Vec<EnemyTelegraphRing>,
    /// Primary shape eccentric `(right, fwd)` offset (meters) for `[F10]` telemetry.
    pub offset_xz_m: [f32; 2],
    /// Primary shape asymmetric yaw offset (degrees) for `[F10]` telemetry.
    pub yaw_offset_deg: f32,
    /// Live world-space `AtkParam_Npc` hitbox capsules (populated when diagnostic enabled).
    pub live_hit_capsules: Vec<LiveHitCapsuleWorld>,
    /// Live world-space `BulletParam` launch rays `(origin, end, radius)` for diagnostic mode.
    pub live_bullet_rays: Vec<(Vec3, Vec3, f32)>,
    pub distance_m: f32,
    pub body_radius_m: f32,
    pub raw_hit_radius_m: f32,
    pub measured_reach_m: f32,
    pub resolved_dmy_count: u32,
    pub fwd_offset_m: f32,
}

/// Independent telemetry & CPU cost metrics.
#[derive(Debug, Clone, Copy, Default)]
pub struct TelegraphProbeStats {
    pub enabled: bool,
    pub enemies_scanned: usize,
    pub active_telegraphs: usize,
    pub tae_cache_size: usize,
    pub tae_cache_hits: u64,
    pub tae_cache_misses: u64,
    pub tae_track_hits: u64,
    pub tae_track_misses: u64,
    pub havok_sweep_hits: u64,
    pub live_obs_sweep_hits: u64,
    pub fallback_sweep_hits: u64,
    pub param_atk_hits: u64,
    pub param_bullet_hits: u64,
    pub param_misses: u64,
    pub zero_damage_filtered: u64,
    pub stagger_or_death_clears: u64,
    pub total_telegraphs_seen: u64,
    pub scan_last_us: f64,
    pub scan_p95_us: f64,
    pub scan_max_us: f64,
}

struct UsRollingWindow {
    buf: [f64; TIMING_WINDOW_SIZE],
    len: usize,
    cursor: usize,
    max_us: f64,
}

impl UsRollingWindow {
    fn new() -> Self {
        Self {
            buf: [0.0; TIMING_WINDOW_SIZE],
            len: 0,
            cursor: 0,
            max_us: 0.0,
        }
    }

    fn push(&mut self, us: f64) {
        if !us.is_finite() || us < 0.0 {
            return;
        }
        self.buf[self.cursor] = us;
        self.cursor = (self.cursor + 1) % TIMING_WINDOW_SIZE;
        if self.len < TIMING_WINDOW_SIZE {
            self.len += 1;
        }
        if us > self.max_us {
            self.max_us = us;
        }
    }

    fn p95(&self) -> f64 {
        if self.len == 0 {
            return 0.0;
        }
        let mut scratch = [0.0f64; TIMING_WINDOW_SIZE];
        scratch[..self.len].copy_from_slice(&self.buf[..self.len]);
        scratch[..self.len].sort_by(|a, b| a.total_cmp(b));
        let idx = (((self.len as f64) * 0.95).ceil() as usize)
            .saturating_sub(1)
            .min(self.len - 1);
        scratch[idx]
    }
}

/// Candidate `BehaviorParam` row IDs for an Elden Ring NPC `(behavior_variation_id, behavior_judge_id)`.
#[inline]
pub fn behavior_param_candidate_ids(
    behavior_variation_id: i32,
    behavior_judge_id: i32,
) -> [Option<u32>; 3] {
    if behavior_variation_id < 0 || behavior_judge_id < 0 || behavior_judge_id >= 1000 {
        return [None, None, None];
    }
    let var = behavior_variation_id as u64;
    let judge = behavior_judge_id as u64;
    let base = var.checked_mul(1000).and_then(|v| v.checked_add(judge));
    let id_200m = base
        .and_then(|v| 200_000_000u64.checked_add(v))
        .and_then(|v| u32::try_from(v).ok());
    let id_raw = base.and_then(|v| u32::try_from(v).ok());
    let id_300m = base
        .and_then(|v| 300_000_000u64.checked_add(v))
        .and_then(|v| u32::try_from(v).ok());
    [id_200m, id_raw, id_300m]
}

/// Pure helper: detect short non-weapon auxiliary body-bump / mount-shove windows (e.g. a horse
/// rearing/turning bump before the rider's actual weapon strike in the same animation) that would
/// otherwise paint a transient foot circle and teleport to the real attack's landing zone (`W06d-R2`).
///
/// 100% generic & data-driven (zero boss/judge ID hardcoding):
/// - Must be a short (`dur < 0.75s`) low-stagger small-radius melee body-hit
///   (`!is_bullet && !is_throw && !has_weapon_capsule && atk_damage_level < 4 && max_hit_radius < 1.75`);
/// - Genuine heavy stomps / shockwaves (`atk_damage_level >= 4 || max_hit_radius >= 1.75`) and
///   sustained charges (`dur >= 0.75s`, e.g. warhorse gallop) are NEVER suppressed;
/// - Must have a later or overlapping primary attack window within `<= 1.00s` in the same animation
///   that either uses a real weapon capsule/bullet/throw (and is at least as damaging/threatening)
///   OR deals significantly higher damage/knockback (`ev.dmg <= 0.70 * other.dmg`).
pub fn is_auxiliary_body_bump_window(events: &[CachedTaeAttackEvent], idx: usize) -> bool {
    let Some(ev) = events.get(idx) else {
        return false;
    };
    if ev.is_bullet || ev.is_throw || ev.has_weapon_capsule {
        return false;
    }
    if ev.atk_damage_level >= 4 || ev.max_hit_radius >= 1.75 {
        return false;
    }
    let dur = (ev.end_time - ev.start_time).max(0.0);
    if dur >= 0.75 {
        return false;
    }
    for (j, other) in events.iter().enumerate() {
        if j == idx || !other.start_time.is_finite() || !other.end_time.is_finite() || other.end_time <= other.start_time {
            continue;
        }
        let dt_start = other.start_time - ev.start_time;
        if dt_start < -0.05 || dt_start > 1.00 {
            continue;
        }
        // Only suppress when the primary window is later or starts with it and is clearly the real attack
        let other_is_primary_delivery =
            other.has_weapon_capsule || other.is_bullet || other.is_throw;
        if other_is_primary_delivery
            && (other.atk_total_damage >= ev.atk_total_damage
                || other.atk_damage_level >= ev.atk_damage_level
                || other.atk_super_armor >= ev.atk_super_armor)
        {
            return true;
        }
        if other.atk_total_damage > 0
            && (ev.atk_total_damage as u64) * 100 <= (other.atk_total_damage as u64) * 70
            && other.atk_damage_level >= ev.atk_damage_level
        {
            return true;
        }
    }
    false
}

/// Pure selector picking the next upcoming or currently active TAE attack window for `anim_time`.
/// Automatically suppresses frame-0 ambient body-shove / mount-trample collision windows
/// (`start_time <= 0.06s`) and short auxiliary body-bump windows preceding a main weapon strike
/// so ground Omens lock cleanly onto the true threat without foot-to-impact teleporting.
pub fn select_active_telegraph_window(
    events: &[CachedTaeAttackEvent],
    anim_time: f32,
    anim_length: f32,
) -> Option<(usize, CachedTaeAttackEvent, f32, TelegraphPhase)> {
    if events.is_empty() || !anim_time.is_finite() || anim_time < 0.0 {
        return None;
    }
    if anim_length.is_finite() && anim_length > 0.05 && anim_time > anim_length + 0.05 {
        return None;
    }

    let has_later_windup = events.iter().any(|o| o.start_time > 0.15);
    let mut prev_end = 0.0f32;
    for (ev_idx, &ev) in events.iter().enumerate() {
        if !ev.start_time.is_finite() || !ev.end_time.is_finite() || ev.end_time <= ev.start_time {
            continue;
        }
        // Reject pathological instant 0-frame ambient triggers that span the whole idle loop
        if ev.start_time <= 0.02
            && anim_length > 0.5
            && (ev.end_time - ev.start_time) > anim_length * 0.85
        {
            continue;
        }
        // Suppress frame-0 melee body-collision/trample shoves (e.g., mounted boss turning/gallop
        // body bumps with `start_time == 0.00s` — 0ms windup cannot be telegraphed and causes flicker).
        if !ev.is_bullet
            && !ev.is_throw
            && ev.start_time <= 0.06
            && (!ev.has_weapon_capsule || has_later_windup)
        {
            continue;
        }
        // Suppress short non-weapon auxiliary body/mount bump windows that precede a real weapon/main hit
        if is_auxiliary_body_bump_window(events, ev_idx) {
            continue;
        }
        if anim_time <= ev.end_time {
            if anim_time < ev.start_time {
                let span = (ev.start_time - prev_end).max(0.05);
                let progress = ((anim_time - prev_end) / span).clamp(0.0, 1.0);
                return Some((ev_idx, ev, progress, TelegraphPhase::Windup));
            } else {
                return Some((ev_idx, ev, 1.0, TelegraphPhase::ActiveHit));
            }
        }
        prev_end = ev.end_time;
    }
    None
}

/// Windup progress fraction (`70%`) at which an enemy Omen transitions from smooth tracking
/// to a fixed FFXIV world-space ground snapshot.
pub const TELEGRAPH_SNAPSHOT_LOCK_PROGRESS: f32 = 0.70;
/// Remaining time before hitbox opens (`0.25s`) at which an enemy Omen locks on the ground.
pub const TELEGRAPH_SNAPSHOT_LOCK_REMAINING_S: f32 = 0.25;

/// Option B generic FFXIV Omen threat filter (`W06d-R2`):
/// Suppresses ordinary non-mechanic weapon swings (including wide Boss polearm auto-attacks `dl <= 4`
/// without shockwaves/long-charges) so ONLY true FFXIV-class mechanics (heavy crushing slams `dl >= 6`
/// or `super_armor >= 55`, radial ground shockwaves/Donuts, sustained charges `>= 5.5m`, bullets/spells,
/// and throws/grabs) paint yellow ground Omen carpets.
/// 100% generic & data-driven from ER TAE / AtkParam / BulletParam / Havok sweep geometry.
pub fn should_emit_ffxiv_omen(
    ev: &CachedTaeAttackEvent,
    primary_shape: TelegraphShape,
    root_travel_m: f32,
    danger: TelegraphDangerTier,
    windup_s: f32,
) -> bool {
    // 1. Throws/grabs, projectiles/spells, and explicit uninterruptible mechanics ALWAYS emit an Omen
    if ev.is_throw
        || ev.is_bullet
        || matches!(
            ev.source_kind,
            TelegraphSourceKind::ThrowGrab | TelegraphSourceKind::BulletParam
        )
        || matches!(
            danger,
            TelegraphDangerTier::ThrowGrab | TelegraphDangerTier::Uninterruptible
        )
    {
        return true;
    }
    // 2. Genuine sustained long charges / mounted rushes
    if root_travel_m >= 5.5 {
        return true;
    }
    // 3. Genuine radial shockwaves, Donuts, long thrust corridors, and 360° heavy spins
    match primary_shape {
        TelegraphShape::Donut { .. } => return true,
        TelegraphShape::LineRect { length, .. } if length >= 6.5 => return true,
        TelegraphShape::Circle { radius }
            if radius >= 2.2
                && (!ev.has_weapon_capsule
                    || ev.atk_damage_level >= 5
                    || ev.atk_super_armor >= 55.0) =>
        {
            return true;
        }
        TelegraphShape::ConeFan {
            half_angle_rad, ..
        } if half_angle_rad >= 130.0f32.to_radians()
            && (ev.atk_damage_level >= 5 || ev.atk_super_armor >= 55.0) =>
        {
            return true;
        }
        _ => {}
    }
    // 4. Heavy Boss finishers / crushing tankbuster slams (`windup >= 0.70s` + high poise/knockback)
    if windup_s >= 0.70
        && (ev.atk_damage_level >= 6
            || ev.atk_super_armor >= 55.0
            || (ev.atk_damage_level >= 4
                && matches!(primary_shape, TelegraphShape::Circle { .. })))
    {
        return true;
    }
    false
}

/// Per-enemy zero-drift static-stamp world anchor (`W06d-R2` Opus 5.5 architecture):
/// - **`Windup` (pre-lock aiming)**: enemy castbar renders cleanly while ground stays clean (ZERO drifting Omen!).
///   Waits until TAE turning finishes (`anim_time >= t_lock_tae`) AND enemy yaw settles (`|Δyaw| <= 1.5°/frame`
///   for 2 consecutive frames), or immediately on `t_lock_max <= 0.02` / `anim_time >= t_lock_max` / `ActiveHit`.
/// - **`Stamped` (post-lock)**: snapshots `(world_pos, world_fwd, locked_anim_time)` and bakes `locked_parts`
///   ONCE — thereafter 100% immutable, 0.000m drift, 0° rotation, 0 shape morphing!
#[derive(Debug, Clone, PartialEq)]
pub struct TelegraphWorldAnchor {
    pub anim_id: i32,
    pub ev_idx: usize,
    pub prev_fwd: Vec3,
    pub calm_frames: u8,
    pub locked_world: Option<(Vec3, Vec3)>,
    pub locked_anim_time: Option<f32>,
    pub locked_parts: Option<(Vec<FittedTelegraphPart>, f32)>,
}

impl TelegraphWorldAnchor {
    pub fn new(anim_id: i32, ev_idx: usize, initial_fwd: Vec3) -> Self {
        let f = Vec3::new(initial_fwd.x, 0.0, initial_fwd.z).normalize_or_zero();
        let f = if f.length_squared() < 1e-4 {
            Vec3::NEG_Z
        } else {
            f
        };
        Self {
            anim_id,
            ev_idx,
            prev_fwd: f,
            calm_frames: 0,
            locked_world: None,
            locked_anim_time: None,
            locked_parts: None,
        }
    }

    #[inline]
    pub fn locked_anim_time(&self) -> Option<f32> {
        self.locked_anim_time
    }

    /// Update state machine for the current frame and return `(world_pos, world_fwd, is_stamped)`.
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        anim_id: i32,
        ev_idx: usize,
        live_pos: Vec3,
        live_fwd: Vec3,
        anim_time: f32,
        t_lock_tae: f32,
        t_lock_max: f32,
        phase: TelegraphPhase,
    ) -> (Vec3, Vec3, bool) {
        let f = Vec3::new(live_fwd.x, 0.0, live_fwd.z).normalize_or_zero();
        let f = if f.length_squared() < 1e-4 {
            self.prev_fwd
        } else {
            f
        };

        if self.anim_id != anim_id || self.ev_idx != ev_idx {
            self.anim_id = anim_id;
            self.ev_idx = ev_idx;
            self.prev_fwd = f;
            self.calm_frames = 0;
            self.locked_world = None;
            self.locked_anim_time = None;
            self.locked_parts = None;
        }

        if let Some((lpos, lfwd)) = self.locked_world {
            return (lpos, lfwd, true);
        }

        let dyaw = self.prev_fwd.dot(f).clamp(-1.0, 1.0).acos();
        if dyaw <= 1.5f32.to_radians() {
            self.calm_frames = self.calm_frames.saturating_add(1);
        } else {
            self.calm_frames = 0;
        }
        self.prev_fwd = f;

        let should_stamp = phase == TelegraphPhase::ActiveHit
            || t_lock_max <= 0.02
            || anim_time >= t_lock_max
            || (anim_time >= t_lock_tae && self.calm_frames >= 2);

        if should_stamp {
            self.locked_world = Some((live_pos, f));
            self.locked_anim_time = Some(anim_time);
            return (live_pos, f, true);
        }

        (live_pos, f, false)
    }
}

/// Derive a slope-safe oriented capsule / OBB exclusion volume from an enemy's physics radius,
/// live FLVER body/mount bone extents, and mount status (zero per-boss hardcoding!).
pub fn derive_enemy_exclusion_volume(
    enemy_pos: Vec3,
    enemy_fwd: Vec3,
    chr_hit_radius: f32,
    reach: EnemyHitboxReach,
    is_mounted: bool,
) -> EnemyExclusionVolume {
    let fwd = Vec3::new(enemy_fwd.x, 0.0, enemy_fwd.z).normalize_or_zero();
    let fwd = if fwd.length_squared() < 1e-4 {
        Vec3::NEG_Z
    } else {
        fwd
    };
    let body_r = chr_hit_radius.clamp(0.35, 6.0);

    let mut radius = (body_r * 1.10).clamp(0.55, 2.40);
    let mut half_length = (body_r * 0.25).clamp(0.0, 0.45);
    let mut fwd_shift = 0.0f32;
    let mut height_max = (body_r * 2.5 + 1.1).clamp(2.5, 4.5);

    if reach.body_bones_sampled >= 3 {
        let span_fwd = (reach.body_max_fwd_m - reach.body_min_fwd_m).max(0.0);
        if reach.body_half_width_m.is_finite() && reach.body_half_width_m > 0.2 {
            radius = radius
                .max((reach.body_half_width_m + 0.22).clamp(0.55, 2.35))
                .min(2.60);
        }
        if span_fwd > body_r * 1.65 {
            let total_half = (span_fwd * 0.5 + 0.30).clamp(0.45, 3.80);
            half_length = (total_half - radius * 0.42).clamp(0.35, 2.80);
            fwd_shift = ((reach.body_min_fwd_m + reach.body_max_fwd_m) * 0.5).clamp(-1.0, 1.0);
        }
        if reach.body_max_height_m.is_finite() && reach.body_max_height_m > 0.8 {
            height_max = (reach.body_max_height_m + 0.65).clamp(2.5, 7.5);
        }
    }

    if is_mounted || body_r >= 1.15 {
        let min_mount_half_len = if is_mounted {
            1.45
        } else {
            (body_r * 0.85).clamp(0.6, 1.65)
        };
        half_length = half_length.max(min_mount_half_len);
        radius = radius.max(if is_mounted { 1.08 } else { body_r * 1.02 });
        height_max = height_max.max(if is_mounted { 3.90 } else { 3.40 });
    }

    EnemyExclusionVolume {
        root_pos: enemy_pos,
        forward: fwd,
        radius,
        half_length,
        fwd_shift,
        height_max,
    }
}

/// Rotate horizontal forward vector `fwd` toward ER left-handed world `right = Y × fwd` by `yaw_offset_rad`.
#[inline]
pub fn rotate_forward_toward_right(fwd: Vec3, yaw_offset_rad: f32) -> Vec3 {
    let f = Vec3::new(fwd.x, 0.0, fwd.z).normalize_or_zero();
    let f = if f.length_squared() < 1e-4 {
        Vec3::NEG_Z
    } else {
        f
    };
    if !yaw_offset_rad.is_finite() || yaw_offset_rad.abs() < 1e-5 {
        return f;
    }
    let right = havok_sweep::er_horizontal_right(f);
    let (s, c) = yaw_offset_rad.sin_cos();
    (f * c + right * s).normalize_or_zero()
}

/// Pure exact `BULLET_PARAM_ST` kinematic & spread solver (`W06d` Gate b).
///
/// Integrates initial speed, in/out-range acceleration after `accel_time`, velocity clamps,
/// gravity ground impact, radius spread (`hit_radius -> hit_radius_max`), multi-shot fan
/// (`num_shoot`, `shoot_angle_interval_deg`), and 1-hop child explosion (`child_explosion_radius`).
pub fn solve_bullet_kinematics_shapes(
    k: &BulletKinematics,
    launch_right: f32,
    launch_fwd: f32,
    launch_height_m: f32,
    body_r: f32,
) -> Vec<FittedTelegraphPart> {
    let mut out = Vec::with_capacity(MAX_SHAPES_PER_ATTACK);
    let r0 = if k.hit_radius.is_finite() && k.hit_radius > 0.0 {
        k.hit_radius
    } else {
        0.25
    };
    let r_max = if k.hit_radius_max.is_finite() && k.hit_radius_max > r0 {
        k.hit_radius_max
    } else {
        r0
    };
    let life = if k.life.is_finite() && k.life > 0.05 {
        k.life.min(4.0)
    } else {
        1.5
    };
    // Final effective hit radius by end of flight/spread
    let r_eff = if k.spread_time.is_finite() && k.spread_time > 1e-3 {
        let frac = (life / k.spread_time).clamp(0.0, 1.0);
        (r0 + (r_max - r0) * frac).clamp(0.25, 18.0)
    } else {
        r_max.clamp(0.25, 18.0)
    };

    // Base horizontal launch yaw (`ballistic_calc_type == 1` emits backwards)
    let mut base_yaw = (k.shoot_angle_xz_deg as f32).to_radians();
    if k.ballistic_calc_type == 1 {
        base_yaw += std::f32::consts::PI;
    }

    // 1. Stationary / caster-following / expanding ground wave bullet
    let v0 = if k.init_velocity.is_finite() {
        k.init_velocity.max(0.0)
    } else {
        0.0
    };
    let accel_in = if k.accel_in_range.is_finite() {
        k.accel_in_range
    } else {
        0.0
    };
    let stationary_or_caster_aoe =
        (v0 <= 0.45 && accel_in <= 0.45) || ((k.follow_type == 1 || k.follow_type == 2) && v0 <= 1.0);
    if stationary_or_caster_aoe {
        let extra_r = if k.random_create_radius.is_finite() && k.random_create_radius > 0.0 {
            k.random_create_radius.min(10.0)
        } else {
            0.0
        };
        let eff_r = (r_eff.max(k.child_explosion_radius) + extra_r).clamp(0.8, 18.0);
        let follow_r = if k.follow_offset_radius.is_finite() && k.follow_offset_radius > 0.0 {
            k.follow_offset_radius
        } else {
            0.0
        };
        if follow_r >= 1.2 && follow_r > r_eff * 1.35 {
            out.push(FittedTelegraphPart {
                offset_right: launch_right,
                offset_fwd: launch_fwd,
                yaw_offset_rad: 0.0,
                shape: TelegraphShape::Donut {
                    inner_radius: (follow_r - r_eff).max(0.5),
                    outer_radius: (follow_r + r_eff).min(18.0),
                },
            });
        } else {
            out.push(FittedTelegraphPart {
                offset_right: launch_right,
                offset_fwd: launch_fwd,
                yaw_offset_rad: 0.0,
                shape: TelegraphShape::Circle { radius: eff_r },
            });
        }
        return out;
    }

    // 2. Exact 16-step kinematic ballistic integration `(s_horiz, y_height)`
    let pitch_rad = (k.shoot_angle_deg as f32).clamp(-75.0, 75.0).to_radians();
    let (sp, cp) = pitch_rad.sin_cos();
    let mut v_horiz = v0 * cp.max(0.15);
    let mut v_vert = v0 * sp;
    let mut s = 0.0f32;
    let mut y = launch_height_m.clamp(0.3, 6.0);
    let atten_dist = if k.dist.is_finite() && k.dist > 0.1 {
        k.dist
    } else {
        f32::MAX
    };
    let accel_out = if k.accel_out_range.is_finite() {
        k.accel_out_range
    } else {
        0.0
    };
    let g_in = if k.gravity_in_range.is_finite() {
        k.gravity_in_range.max(0.0)
    } else {
        0.0
    };
    let g_out = if k.gravity_out_range.is_finite() {
        k.gravity_out_range.max(0.0)
    } else {
        0.0
    };
    let v_max = if k.max_velocity.is_finite() && k.max_velocity > 0.1 {
        k.max_velocity
    } else {
        100.0
    };
    let v_min = if k.min_velocity.is_finite() && k.min_velocity >= 0.0 {
        k.min_velocity
    } else {
        0.0
    };
    let accel_delay = if k.accel_time.is_finite() && k.accel_time > 0.0 {
        k.accel_time
    } else {
        0.0
    };

    const STEPS: usize = 16;
    let dt = life / (STEPS as f32);
    let mut hit_ground = false;
    let mut t = 0.0f32;
    for _ in 0..STEPS {
        let out_of_range = s >= atten_dist;
        if t >= accel_delay {
            let a = if out_of_range { accel_out } else { accel_in };
            v_horiz = (v_horiz + a * dt).clamp(v_min, v_max);
        }
        // `follow_type == 4` slides along ground (never falls below terrain)
        if k.follow_type != 4 {
            let g = if out_of_range { g_out } else { g_in };
            v_vert -= g * dt;
            y += v_vert * dt;
        }
        s += v_horiz * dt;
        t += dt;
        if k.follow_type != 4 && y <= 0.0 {
            hit_ground = true;
            break;
        }
        if s >= 22.0 {
            s = 22.0;
            break;
        }
    }

    let travel_dist = if s.is_finite() && s > 1.2 {
        s.clamp(1.8, 22.0)
    } else if k.dist.is_finite() && k.dist > 1.5 {
        k.dist.clamp(2.5, 20.0)
    } else {
        10.0
    };
    let half_w = r_eff.clamp(0.45, 4.5);

    let num_shoot = k.num_shoot.max(1);
    let interval_deg = k.shoot_angle_interval_deg.abs() as f32;

    if num_shoot >= 2 && interval_deg >= 3.0 {
        let total_span_deg = ((num_shoot - 1) as f32) * interval_deg;
        if num_shoot <= 4 && interval_deg >= 14.0 && total_span_deg <= 160.0 {
            // Discrete wide-spaced multi-shot beams/arrows -> composite individual corridors!
            let start_deg = -total_span_deg * 0.5;
            for i in 0..(num_shoot as usize).min(MAX_SHAPES_PER_ATTACK) {
                let yaw = base_yaw + (start_deg + (i as f32) * interval_deg).to_radians();
                let (sy, cy) = yaw.sin_cos();
                let mid_r = launch_right + sy * (travel_dist * 0.5);
                let mid_f = launch_fwd + cy * (travel_dist * 0.5);
                out.push(FittedTelegraphPart {
                    offset_right: mid_r,
                    offset_fwd: mid_f,
                    yaw_offset_rad: yaw,
                    shape: TelegraphShape::LineRect {
                        half_width: half_w,
                        length: travel_dist,
                    },
                });
            }
        } else {
            // Dense volley fan -> exact ConeFan covering full angular spread + outer bullet radius
            let edge_pad = (half_w / travel_dist.max(1.0)).atan();
            let half_ang = ((total_span_deg * 0.5).to_radians() + edge_pad)
                .clamp(0.18, std::f32::consts::PI * 0.96);
            out.push(FittedTelegraphPart {
                offset_right: launch_right,
                offset_fwd: launch_fwd,
                yaw_offset_rad: base_yaw,
                shape: TelegraphShape::ConeFan {
                    inner_radius: 0.0,
                    radius: travel_dist.min(20.0),
                    half_angle_rad: half_ang,
                },
            });
        }
    } else {
        // Single linear projectile / crossbow bolt / glintstone shard / firepot arc
        let (sy, cy) = base_yaw.sin_cos();
        let start_shift = if launch_fwd.abs() < 0.05 && launch_right.abs() < 0.05 {
            (body_r * 0.35).clamp(0.15, 1.0)
        } else {
            0.0
        };
        let off_r = launch_right + sy * (start_shift + travel_dist * 0.5);
        let off_f = launch_fwd + cy * (start_shift + travel_dist * 0.5);
        out.push(FittedTelegraphPart {
            offset_right: off_r,
            offset_fwd: off_f,
            yaw_offset_rad: base_yaw,
            shape: TelegraphShape::LineRect {
                half_width: half_w,
                length: travel_dist,
            },
        });

        // Composite child impact explosion circle (e.g. gravity-arcing firepot / spell mortar!)
        if k.child_explosion_radius.is_finite()
            && k.child_explosion_radius >= 1.0
            && (hit_ground || travel_dist <= 18.0)
            && out.len() < MAX_SHAPES_PER_ATTACK
        {
            let imp_r = launch_right + sy * (start_shift + travel_dist);
            let imp_f = launch_fwd + cy * (start_shift + travel_dist);
            out.push(FittedTelegraphPart {
                offset_right: imp_r,
                offset_fwd: imp_f,
                yaw_offset_rad: 0.0,
                shape: TelegraphShape::Circle {
                    radius: k.child_explosion_radius.clamp(1.0, 16.0),
                },
            });
        }
    }

    out
}

/// Helper: wrap an angle in radians into `(-PI, PI]`.
#[inline]
fn wrap_pi(mut a: f32) -> f32 {
    while a > std::f32::consts::PI {
        a -= std::f32::consts::TAU;
    }
    while a <= -std::f32::consts::PI {
        a += std::f32::consts::TAU;
    }
    a
}

/// Compute the tightest eccentric bounding circle `(center_xz, radius)` enclosing all discs `(pt, r)`
/// using centroid initialization + 10-iteration subgradient minimax refinement (`< 0.5 us`).
fn fit_minimax_bounding_circle(discs: &[(Vec2, f32)]) -> (Vec2, f32) {
    if discs.is_empty() {
        return (Vec2::ZERO, 1.0);
    }
    if discs.len() == 1 {
        return (discs[0].0, discs[0].1.max(0.35));
    }

    // Start from bounding-box midpoint of disc centers
    let mut min_x = f32::MAX;
    let mut max_x = f32::MIN;
    let mut min_y = f32::MAX;
    let mut max_y = f32::MIN;
    for &(p, _) in discs {
        min_x = min_x.min(p.x);
        max_x = max_x.max(p.x);
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
    }
    let mut c = Vec2::new((min_x + max_x) * 0.5, (min_y + max_y) * 0.5);
    let mut best_c = c;
    let mut best_r = f32::MAX;

    for iter in 0..12 {
        let mut far_idx = 0usize;
        let mut far_val = -1.0f32;
        for (i, &(p, r)) in discs.iter().enumerate() {
            let v = (p - c).length() + r;
            if v > far_val {
                far_val = v;
                far_idx = i;
            }
        }
        if far_val < best_r {
            best_r = far_val;
            best_c = c;
        }
        let (fp, fr) = discs[far_idx];
        let d = fp - c;
        let dl = d.length();
        if dl < 1e-4 {
            break;
        }
        let step = ((dl + fr) - best_r * 0.5).max(0.0) * (0.45 / ((iter + 2) as f32));
        c += (d / dl) * step.min(dl * 0.5);
    }

    // Exact final radius from `best_c`
    let mut exact_r = 0.0f32;
    for &(p, r) in discs {
        exact_r = exact_r.max((p - best_c).length() + r);
    }
    (best_c, exact_r.clamp(0.45, 20.0))
}

/// Compute the minimum covering angular interval `(yaw_offset_rad, half_angle_rad, total_arc_rad)`
/// on `S^1` enclosing all angular intervals `[theta_i - dtheta_i, theta_i + dtheta_i]`, where
/// `theta = atan2(right, fwd)` (`0` = straight ahead `+fwd`, `+PI/2` = right, `-PI/2` = left).
fn fit_min_covering_arc(discs: &[(Vec2, f32)]) -> (f32, f32, f32) {
    // Represent covered intervals in `[0, TAU)` (splitting intervals that cross `0`/`TAU`).
    let mut segs: Vec<(f32, f32)> = Vec::with_capacity(discs.len() * 2);
    for &(p, r) in discs {
        let d = p.length();
        if d <= r + 0.02 {
            // Disc covers origin -> full 360° angular span
            return (0.0, std::f32::consts::PI, std::f32::consts::TAU);
        }
        let center_ang = p.x.atan2(p.y).rem_euclid(std::f32::consts::TAU);
        let half_ang = (r / d).clamp(-1.0, 1.0).asin();
        let a0 = center_ang - half_ang;
        let a1 = center_ang + half_ang;
        if a0 < 0.0 {
            segs.push((0.0, a1.min(std::f32::consts::TAU)));
            segs.push(((a0 + std::f32::consts::TAU).max(0.0), std::f32::consts::TAU));
        } else if a1 > std::f32::consts::TAU {
            segs.push((a0.max(0.0), std::f32::consts::TAU));
            segs.push((0.0, (a1 - std::f32::consts::TAU).min(std::f32::consts::TAU)));
        } else {
            segs.push((a0, a1));
        }
    }
    if segs.is_empty() {
        return (0.0, std::f32::consts::FRAC_PI_3, std::f32::consts::TAU / 3.0);
    }

    segs.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f32, f32)> = Vec::with_capacity(segs.len());
    for (s0, s1) in segs {
        if let Some(last) = merged.last_mut() {
            if s0 <= last.1 + 1e-4 {
                last.1 = last.1.max(s1);
                continue;
            }
        }
        merged.push((s0, s1));
    }

    // Find the largest uncovered gap between consecutive merged intervals (including wrap-around gap)
    let mut best_gap = 0.0f32;
    let mut best_gap_end = 0.0f32;
    for i in 0..merged.len() {
        let cur_end = merged[i].1;
        let next_start = if i + 1 < merged.len() {
            merged[i + 1].0
        } else {
            merged[0].0 + std::f32::consts::TAU
        };
        let gap = (next_start - cur_end).max(0.0);
        if gap > best_gap {
            best_gap = gap;
            best_gap_end = next_start.rem_euclid(std::f32::consts::TAU);
        }
    }

    let total_arc = (std::f32::consts::TAU - best_gap).clamp(0.15, std::f32::consts::TAU);
    let half_angle = (total_arc * 0.5).clamp(0.15, std::f32::consts::PI);
    let yaw_offset = wrap_pi(best_gap_end + half_angle);
    (yaw_offset, half_angle, total_arc)
}

/// Pure mathematical swept-capsule ground envelope fitter (`W06d` Gate b).
///
/// Consumes `[start_time, end_time]` swept capsules in canonical horizontal enemy space
/// (`+X = right, +Y = up, +Z = fwd`) and fits the tightest exact FFXIV Omen shape:
/// - **Oriented `LineRect`** for charges (`root_travel >= 2.2m`) and narrow linear thrusts;
/// - **Asymmetric `ConeFan`** (`yaw_offset_rad`, `half_angle_rad`, `inner_radius`, `radius`)
///   for curved weapon sweeps/cleaves;
/// - **Eccentric `Circle` or hollow `Donut`** for slams, stomps, and 360° spins.
pub fn fit_swept_capsules_to_shapes(
    samples: &[LocalSweptCapsule],
    root_travel_m: f32,
    root_disp_xz: Vec3,
    pivot_xz: Vec2,
    pivot_yaw: f32,
    body_r: f32,
) -> Vec<FittedTelegraphPart> {
    if samples.is_empty() {
        return Vec::new();
    }

    let pivot_xz = if pivot_xz.x.is_finite() && pivot_xz.y.is_finite() {
        pivot_xz
    } else {
        Vec2::ZERO
    };
    let pivot_yaw = if pivot_yaw.is_finite() {
        pivot_yaw
    } else {
        0.0
    };
    let (piv_s, piv_c) = pivot_yaw.sin_cos();

    // 1. Ground-threat height filter: adapt ceiling for tall / mounted enemies so overhead
    //    weapon arcs (e.g. mounted halberd vertical chops) are NOT clipped into tiny dots!
    let ground_y_ceil = (body_r * 1.4 + 2.2).clamp(2.6, 4.2);
    let mut ground_samples: Vec<&LocalSweptCapsule> = samples
        .iter()
        .filter(|s| s.p1.y.min(s.p2.y) - s.radius <= ground_y_ceil)
        .collect();
    if ground_samples.is_empty() {
        ground_samples = samples.iter().collect();
    }

    // 2. Discretize every capsule segment on XZ plane into discs `(Vec2(right, fwd), radius)`
    let mut discs: Vec<(Vec2, f32)> = Vec::with_capacity(ground_samples.len() * 5);
    let mut max_single_r = 0.0f32;
    let mut max_cap_len = 0.0f32;
    let mut min_x = f32::MAX;
    let mut max_x = f32::MIN;
    let mut min_z = f32::MAX;
    let mut max_z = f32::MIN;

    for s in &ground_samples {
        let r = s.radius.clamp(0.15, 18.0);
        max_single_r = max_single_r.max(r);
        let a = Vec2::new(s.p1.x, s.p1.z);
        let b = Vec2::new(s.p2.x, s.p2.z);
        let seg_len = (b - a).length();
        max_cap_len = max_cap_len.max(seg_len);
        let steps: usize = if seg_len > 0.20 { 5 } else { 1 };
        for i in 0..steps {
            let u = if steps > 1 {
                (i as f32) / ((steps - 1) as f32)
            } else {
                0.0
            };
            let pt = a.lerp(b, u);
            min_x = min_x.min(pt.x);
            max_x = max_x.max(pt.x);
            min_z = min_z.min(pt.y);
            max_z = max_z.max(pt.y);
            discs.push((pt, r));
        }
    }

    if discs.is_empty() {
        return Vec::new();
    }

    let center_spread = ((max_x - min_x).hypot(max_z - min_z)).max(0.0);

    // 3. Fit all 3 candidate geometric primitives exactly:
    // (A) Eccentric minimax Circle `(c_circ, r_circ)`
    let (c_circ, r_circ) = fit_minimax_bounding_circle(&discs);
    let circle_area = std::f32::consts::PI * r_circ * r_circ;

    // (B) Window-midpoint local Polar envelope (Asymmetric ConeFan / Donut around `(pivot_xz, pivot_yaw)`)
    let mut local_discs: Vec<(Vec2, f32)> = Vec::with_capacity(discs.len());
    let mut r_outer = 0.0f32;
    let mut r_inner = f32::MAX;
    for &(pt, r) in &discs {
        let d = pt - pivot_xz;
        let p_local = Vec2::new(d.x * piv_c - d.y * piv_s, d.x * piv_s + d.y * piv_c);
        let dist = p_local.length();
        r_outer = r_outer.max(dist + r);
        r_inner = r_inner.min((dist - r).max(0.0));
        local_discs.push((p_local, r));
    }
    r_outer = r_outer.clamp(0.55, 20.0);
    let r_inner_clean = if r_inner.is_finite() && r_inner >= 0.80 && r_inner < r_outer * 0.76 {
        r_inner
    } else {
        0.0
    };
    let (fan_yaw, fan_half_ang, total_arc) = fit_min_covering_arc(&local_discs);
    let fan_area = fan_half_ang * (r_outer * r_outer - r_inner_clean * r_inner_clean);

    // (C) Principal-axis oriented LineRect (using root-motion axis for charges, else 2D PCA!)
    let dir_u = if root_travel_m >= 1.5
        && (root_disp_xz.x * root_disp_xz.x + root_disp_xz.z * root_disp_xz.z) > 0.25
    {
        Vec2::new(root_disp_xz.x, root_disp_xz.z).normalize()
    } else {
        // Compute 2D covariance major eigenvector of disc centers
        let mean = discs.iter().fold(Vec2::ZERO, |acc, &(p, _)| acc + p) / (discs.len() as f32);
        let mut sxx = 0.0f32;
        let mut sxy = 0.0f32;
        let mut syy = 0.0f32;
        for &(p, _) in &discs {
            let d = p - mean;
            sxx += d.x * d.x;
            sxy += d.x * d.y;
            syy += d.y * d.y;
        }
        let theta = 0.5 * (2.0 * sxy).atan2(sxx - syy);
        let mut axis = Vec2::new(theta.cos(), theta.sin());
        // Orient axis consistently toward the forward hemisphere when roughly forward-aligned
        if axis.y < -0.15 {
            axis = -axis;
        }
        if axis.length_squared() < 1e-4 {
            Vec2::new(0.0, 1.0)
        } else {
            axis.normalize()
        }
    };
    let dir_v = Vec2::new(dir_u.y, -dir_u.x);
    let mut u_min = f32::MAX;
    let mut u_max = f32::MIN;
    let mut v_min = f32::MAX;
    let mut v_max = f32::MIN;
    for &(pt, r) in &discs {
        let pu = pt.dot(dir_u);
        let pv = pt.dot(dir_v);
        u_min = u_min.min(pu - r);
        u_max = u_max.max(pu + r);
        v_min = v_min.min(pv - r);
        v_max = v_max.max(pv + r);
    }
    let rect_len = (u_max - u_min).clamp(0.8, 24.0);
    let rect_hw = ((v_max - v_min) * 0.5).clamp(0.35, 8.0);
    let rect_center = dir_u * ((u_min + u_max) * 0.5) + dir_v * ((v_min + v_max) * 0.5);
    let rect_yaw = dir_u.x.atan2(dir_u.y);
    let rect_area = rect_len * (rect_hw * 2.0);

    // Measure whether the PCA major axis points radially away from the window-midpoint pivot
    // (thrust/overhead chop) vs tangentially across the front (curved cleave/slash -> ConeFan!).
    let mean_pt = discs.iter().fold(Vec2::ZERO, |acc, &(p, _)| acc + p) / (discs.len() as f32);
    let mean_rel = mean_pt - pivot_xz;
    let radial_dir = if mean_rel.length_squared() > 0.04 {
        mean_rel.normalize()
    } else {
        Vec2::new(0.0, 1.0)
    };
    let radial_alignment = dir_u.dot(radial_dir).abs();
    // Prevent microscopic < 1.05m dots on distant overhead weapon impact slams
    let clean_circle_r = if (c_circ - pivot_xz).length() >= 1.8 && max_cap_len >= 0.35 {
        r_circ.max(1.05)
    } else {
        r_circ
    };

    // 4. Pure FFXIV-readable geometric classification (`W06d-R2` Gate 2, ZERO boss IDs!):
    //    - `LineRect` is STRICTLY reserved for genuine sustained charges (`root_travel >= 3.8m` &
    //      `rect_len >= 5.8m`) or genuine long narrow thrusts (`rect_len >= 5.2m`, aspect >= 3.0,
    //      `total_arc <= 38deg`, AND weapon actually advances along its axis beyond static blade length).
    //      When a moderate-travel lunge (`root_travel < 5.5m`) has a wide lateral weapon cleave whose
    //      pivoted ConeFan is materially tighter than the bounding LineRect, prefer pivoted ConeFan!
    let is_sustained_charge =
        root_travel_m >= 3.8 && rect_len >= 5.8 && rect_len >= rect_hw * 2.4;
    let prefer_pivoted_fan_over_charge = is_sustained_charge
        && max_cap_len >= 1.6
        && rect_hw >= 1.6
        && root_travel_m < 5.5
        && fan_area < rect_area * 0.85
        && total_arc >= 55.0f32.to_radians();
    let is_true_linear_thrust = radial_alignment >= 0.85
        && rect_len >= 5.2
        && rect_len >= rect_hw * 3.0
        && total_arc <= 38.0f32.to_radians()
        && rect_area <= fan_area * 0.78
        && rect_area <= circle_area * 0.78
        && (root_travel_m >= 1.8 || rect_len >= max_cap_len * 1.45);

    let make_pivoted_cone_fan = || {
        let cone_inner = if r_inner_clean >= (body_r * 0.85).max(1.00)
            && total_arc >= 70.0f32.to_radians()
        {
            r_inner_clean
        } else {
            0.0
        };
        FittedTelegraphPart {
            offset_right: pivot_xz.x,
            offset_fwd: pivot_xz.y,
            yaw_offset_rad: wrap_pi(pivot_yaw + fan_yaw),
            shape: TelegraphShape::ConeFan {
                inner_radius: cone_inner,
                radius: r_outer,
                half_angle_rad: fan_half_ang.clamp(0.18, std::f32::consts::PI * 0.94),
            },
        }
    };

    let chosen = if prefer_pivoted_fan_over_charge {
        make_pivoted_cone_fan()
    } else if is_sustained_charge || is_true_linear_thrust {
        // Genuine sustained charge / mounted rush / long linear thrust -> exact LineRect corridor
        FittedTelegraphPart {
            offset_right: rect_center.x,
            offset_fwd: rect_center.y,
            yaw_offset_rad: rect_yaw,
            shape: TelegraphShape::LineRect {
                half_width: rect_hw,
                length: rect_len,
            },
        }
    } else if center_spread <= (max_single_r * 0.55).max(0.45) && max_cap_len < 0.65 {
        // Stationary / point-sphere slam, stomp, or shield bash -> exact eccentric Circle
        FittedTelegraphPart {
            offset_right: c_circ.x,
            offset_fwd: c_circ.y,
            yaw_offset_rad: 0.0,
            shape: TelegraphShape::Circle {
                radius: clean_circle_r,
            },
        }
    } else if total_arc > 285.0f32.to_radians() {
        // Full 360° spin / shockwave around pivot -> Donut if safe inner core, else eccentric Circle
        if r_inner_clean >= 0.80 && r_inner_clean < r_outer * 0.76 {
            FittedTelegraphPart {
                offset_right: pivot_xz.x,
                offset_fwd: pivot_xz.y,
                yaw_offset_rad: 0.0,
                shape: TelegraphShape::Donut {
                    inner_radius: r_inner_clean,
                    outer_radius: r_outer,
                },
            }
        } else {
            FittedTelegraphPart {
                offset_right: c_circ.x,
                offset_fwd: c_circ.y,
                yaw_offset_rad: 0.0,
                shape: TelegraphShape::Circle {
                    radius: clean_circle_r,
                },
            }
        }
    } else if total_arc >= 38.0f32.to_radians()
        && total_arc <= 285.0f32.to_radians()
        && fan_area <= circle_area * 1.35
    {
        // Curved weapon slash / halberd cleave -> exact asymmetric pivoted ConeFan
        make_pivoted_cone_fan()
    } else {
        // Compact localized overhead chop / vertical slam / grab -> crisp eccentric Circle at impact zone
        FittedTelegraphPart {
            offset_right: c_circ.x,
            offset_fwd: c_circ.y,
            yaw_offset_rad: 0.0,
            shape: TelegraphShape::Circle {
                radius: clean_circle_r,
            },
        }
    };

    vec![chosen]
}

/// Convert local `FittedTelegraphPart` list into world-space `EnemyTelegraphRing`s anchored
/// on `(enemy_pos, enemy_fwd)` while keeping `exclusion` strictly pinned to the enemy's real root!
#[allow(clippy::too_many_arguments)]
pub fn materialize_fitted_rings(
    parts: &[FittedTelegraphPart],
    enemy_pos: Vec3,
    enemy_fwd: Vec3,
    exclusion: EnemyExclusionVolume,
    danger: TelegraphDangerTier,
    progress: f32,
    phase: TelegraphPhase,
) -> Vec<EnemyTelegraphRing> {
    let fwd = Vec3::new(enemy_fwd.x, 0.0, enemy_fwd.z).normalize_or_zero();
    let fwd = if fwd.length_squared() < 1e-4 {
        Vec3::NEG_Z
    } else {
        fwd
    };
    let right = havok_sweep::er_horizontal_right(fwd);
    let clamped_prog = progress.clamp(0.0, 1.0);
    let fade_alpha = if phase == TelegraphPhase::ActiveHit {
        1.0
    } else {
        (0.35 + (clamped_prog / 0.12).clamp(0.0, 1.0) * 0.65).clamp(0.35, 1.0)
    };

    let mut out = Vec::with_capacity(parts.len().min(MAX_SHAPES_PER_ATTACK));
    for part in parts.iter().take(MAX_SHAPES_PER_ATTACK) {
        let center = enemy_pos + right * part.offset_right + fwd * part.offset_fwd;
        let shape_fwd = rotate_forward_toward_right(fwd, part.yaw_offset_rad);
        out.push(EnemyTelegraphRing {
            center,
            forward: shape_fwd,
            radius: part.shape.outer_extent_m(),
            shape: part.shape,
            danger,
            exclusion,
            progress: clamped_prog,
            is_active_hit: phase == TelegraphPhase::ActiveHit,
            fade_alpha,
        });
    }
    out
}

/// Conservative live-DummyPoly fallback used ONLY when neither Havok FK sweep nor prior
/// live-observed sweep is available (e.g., first frame of an `hkaQuantizedAnimation` move).
pub fn fallback_instant_fitted_part(
    chr_hit_radius: f32,
    max_hit_radius: f32,
    has_weapon_capsule: bool,
    window_duration_s: f32,
    measured_reach: EnemyHitboxReach,
    enemy_fwd: Vec3,
    is_throw: bool,
) -> FittedTelegraphPart {
    let fwd = Vec3::new(enemy_fwd.x, 0.0, enemy_fwd.z).normalize_or_zero();
    let fwd = if fwd.length_squared() < 1e-4 {
        Vec3::NEG_Z
    } else {
        fwd
    };
    let right = havok_sweep::er_horizontal_right(fwd);
    let body_r = chr_hit_radius.clamp(0.3, 6.0);
    let hit_r = if max_hit_radius.is_finite() && max_hit_radius > 0.05 {
        max_hit_radius.clamp(0.2, 20.0)
    } else {
        (body_r * 1.25).clamp(0.75, 3.2)
    };
    let win_dur = if window_duration_s.is_finite() && window_duration_s > 0.0 {
        window_duration_s
    } else {
        0.15
    };
    let has_live = measured_reach.resolved_count > 0
        && measured_reach.max_reach_m.is_finite()
        && measured_reach.max_reach_m > 0.4;
    let live_reach = if has_live {
        measured_reach.max_reach_m.clamp(body_r + 0.5, 14.0)
    } else {
        0.0
    };

    if is_throw {
        let reach = live_reach.max(body_r + hit_r + 0.6);
        let off = (reach * 0.48).clamp(0.6, 3.2);
        let rad = (reach * 0.55).clamp(1.1, 3.8);
        return FittedTelegraphPart {
            offset_right: 0.0,
            offset_fwd: off,
            yaw_offset_rad: 0.0,
            shape: TelegraphShape::Circle { radius: rad },
        };
    }

    if win_dur >= 0.85 && hit_r < 2.4 {
        let len = (live_reach.max(body_r * 2.2) + win_dur * 3.8).clamp(5.0, 14.0);
        let hw = (body_r * 1.1 + hit_r * 0.6).clamp(1.0, 3.2);
        let start_off = (body_r * 0.2).clamp(0.0, 0.8);
        return FittedTelegraphPart {
            offset_right: 0.0,
            offset_fwd: start_off + len * 0.5,
            yaw_offset_rad: 0.0,
            shape: TelegraphShape::LineRect {
                half_width: hw,
                length: len,
            },
        };
    }

    if !has_weapon_capsule && hit_r >= 1.4 && measured_reach.max_capsule_len_m < 0.5 {
        let off_r = if has_live {
            measured_reach.avg_dmy_xz_offset.dot(right).clamp(-4.0, 4.0)
        } else {
            0.0
        };
        let off_f = if has_live {
            measured_reach.avg_dmy_xz_offset.dot(fwd).clamp(-2.0, 6.0)
        } else {
            0.0
        };
        return FittedTelegraphPart {
            offset_right: off_r,
            offset_fwd: off_f,
            yaw_offset_rad: 0.0,
            shape: TelegraphShape::Circle {
                radius: hit_r.clamp(1.4, 16.0),
            },
        };
    }

    let rad = if has_live {
        (live_reach + hit_r * 0.25).clamp(1.6, 11.0)
    } else {
        (body_r * 2.0 + hit_r * 1.2).clamp(1.6, 6.5)
    };
    FittedTelegraphPart {
        offset_right: 0.0,
        offset_fwd: 0.0,
        yaw_offset_rad: 0.0,
        shape: TelegraphShape::ConeFan {
            inner_radius: 0.0,
            radius: rad,
            half_angle_rad: 55.0f32.to_radians(),
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct TaeCacheKey {
    hvk_anim_addr: usize,
    anim_id: i32,
    behavior_variation_id: i32,
}

#[derive(Debug, Clone)]
struct TaeCacheValue {
    hka_binding_addr: usize,
    events: Vec<CachedTaeAttackEvent>,
    /// Native TAE turning-control events (`Action 0 JumpTable=7` & `Action 224 SetTurnSpeed`).
    turn_events: Vec<TaeTurnEvent>,
    /// Decoupled `hkaDefaultAnimatedReferenceFrame` root-motion curve (independent of bone FK!).
    extracted_rm: Option<ExtractedRootMotion>,
    rm_attempted: bool,
    /// Lazily populated Havok FK or live-observed sweep track per event index.
    sweeps: Vec<Option<CachedSweepTrack>>,
    /// Generation of `LiveBoneCalibrationCache` when Havok FK was last attempted (`u32::MAX` = never).
    havok_attempt_gen: Vec<u32>,
    /// One-shot guard for `[F10]` HavokFK vs live-capsule ground-truth comparison logging per `ev_idx`.
    diag_compared: Vec<bool>,
}

struct CandidateEnemy {
    chr_addr: usize,
    handle: TargetHandleKey,
    pos: Vec3,
    fwd: Vec3,
    chr_hit_radius: f32,
    is_mounted: bool,
    npc_id: i32,
    npc_param_id: i32,
    is_locked: bool,
    dist_sq: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CachedEnemySlot {
    handle: TargetHandleKey,
    set_id: u16,
    slot_idx: u16,
}

/// Stateful read-only enemy TAE/AtkParam/BulletParam/Havok-Sweep telegraph engine.
pub struct EnemyTelegraphProbe {
    enabled: bool,
    hitbox_diag_enabled: bool,
    cache: HashMap<TaeCacheKey, TaeCacheValue>,
    timing: UsRollingWindow,
    stats: TelegraphProbeStats,
    active: Vec<ActiveEnemyTelegraph>,
    known_slots: Vec<CachedEnemySlot>,
    discovery_set_id: usize,
    discovery_slot_idx: usize,
    candidates: Vec<CandidateEnemy>,
    seen_handles: Vec<TargetHandleKey>,
    eval_scratch: Vec<LocalSweptCapsule>,
    live_cap_scratch: Vec<LiveHitCapsuleWorld>,
    active_anchors: HashMap<TargetHandleKey, TelegraphWorldAnchor>,
    bone_calib_cache: LiveBoneCalibrationCache,
    last_logged_signature: Option<(TargetHandleKey, i32)>,
    prev_primary_handle: Option<TargetHandleKey>,
    diagnostic_tae_logs: u32,
}

impl EnemyTelegraphProbe {
    pub fn new() -> Self {
        Self {
            enabled: true,
            hitbox_diag_enabled: false,
            cache: HashMap::with_capacity(128),
            timing: UsRollingWindow::new(),
            stats: TelegraphProbeStats {
                enabled: true,
                ..TelegraphProbeStats::default()
            },
            active: Vec::with_capacity(MAX_TELEGRAPH_SCAN_ENEMIES),
            known_slots: Vec::with_capacity(16),
            discovery_set_id: 0,
            discovery_slot_idx: 0,
            candidates: Vec::with_capacity(16),
            seen_handles: Vec::with_capacity(32),
            eval_scratch: Vec::with_capacity(64),
            live_cap_scratch: Vec::with_capacity(16),
            active_anchors: HashMap::with_capacity(16),
            bone_calib_cache: LiveBoneCalibrationCache::default(),
            last_logged_signature: None,
            prev_primary_handle: None,
            diagnostic_tae_logs: 0,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        self.stats.enabled = enabled;
        if !enabled {
            self.active.clear();
            self.active_anchors.clear();
            self.stats.active_telegraphs = 0;
        }
    }

    pub fn set_hitbox_diag_enabled(&mut self, enabled: bool) {
        if enabled && !self.hitbox_diag_enabled {
            // Reset TAE/Havok cache on OFF -> ON toggle so HavokCalib, TaeEvents, and HandednessCheck
            // fire fresh immediately for the next enemy attack!
            self.cache.clear();
            self.stats.tae_cache_size = 0;
        }
        self.hitbox_diag_enabled = enabled;
    }

    pub fn clear_cache(&mut self) {
        self.cache.clear();
        self.known_slots.clear();
        self.discovery_set_id = 0;
        self.discovery_slot_idx = 0;
        self.active.clear();
        self.active_anchors.clear();
        self.bone_calib_cache.clear();
        self.prev_primary_handle = None;
        self.stats.tae_cache_size = 0;
        self.stats.active_telegraphs = 0;
    }

    pub fn primary_telegraph(&self) -> Option<&ActiveEnemyTelegraph> {
        self.active.first()
    }

    pub fn active_telegraphs(&self) -> &[ActiveEnemyTelegraph] {
        &self.active
    }

    pub fn telegraph_for_handle(&self, handle: TargetHandleKey) -> Option<&ActiveEnemyTelegraph> {
        if !handle.is_valid() {
            return None;
        }
        self.active.iter().find(|t| t.handle == handle)
    }

    pub fn stats(&self) -> TelegraphProbeStats {
        self.stats
    }

    /// Run 1 bounded read-only frame scan (independently QPC-timed in microseconds).
    pub fn poll_live(
        &mut self,
        in_world: bool,
        loading_or_cutscene: bool,
        player_pos: Vec3,
        locked_target: &LockedTargetSnapshot,
        mount_handle: TargetHandleKey,
    ) {
        self.stats.enabled = self.enabled;
        if !self.enabled || !in_world || loading_or_cutscene {
            if !in_world && !self.cache.is_empty() {
                self.cache.clear();
                self.stats.tae_cache_size = 0;
            }
            self.active.clear();
            self.active_anchors.clear();
            self.prev_primary_handle = None;
            self.stats.enemies_scanned = 0;
            self.stats.active_telegraphs = 0;
            return;
        }

        let t0 = qpc_now();
        let res = panic::catch_unwind(AssertUnwindSafe(|| unsafe {
            self.poll_live_inner(player_pos, locked_target, mount_handle);
        }));
        let t1 = qpc_now();
        let us = qpc_ticks_to_ms(t1.saturating_sub(t0) as u64) * 1000.0;
        self.timing.push(us);
        self.stats.scan_last_us = us;
        self.stats.scan_p95_us = self.timing.p95();
        self.stats.scan_max_us = self.timing.max_us;
        self.stats.tae_cache_size = self.cache.len();

        if res.is_err() {
            self.active.clear();
            self.stats.active_telegraphs = 0;
        }
    }

    unsafe fn poll_live_inner(
        &mut self,
        player_pos: Vec3,
        locked_target: &LockedTargetSnapshot,
        mount_handle: TargetHandleKey,
    ) {
        self.candidates.clear();
        self.seen_handles.clear();
        self.active.clear();

        let Ok(world) = WorldChrMan::instance() else {
            self.stats.enemies_scanned = 0;
            self.stats.active_telegraphs = 0;
            return;
        };
        let Some(player) = safe_opt_owned_ref(ptr::addr_of!(world.main_player)) else {
            self.stats.enemies_scanned = 0;
            self.stats.active_telegraphs = 0;
            return;
        };
        let player_handle = TargetHandleKey::from_handle(player.chr_ins.field_ins_handle);
        self.seen_handles.push(player_handle);
        if mount_handle.is_valid() {
            self.seen_handles.push(mount_handle);
        }

        // 1. Collect locked-on hostile enemy first (O(1) priority slot).
        let locked_key = if locked_target.locked_on && locked_target.handle.is_valid() {
            locked_target.handle
        } else {
            TargetHandleKey::EMPTY
        };
        let max_dist_sq = MAX_TELEGRAPH_SCAN_DIST_M * MAX_TELEGRAPH_SCAN_DIST_M;

        if locked_key.is_valid() {
            if let Some(chr) = safe_resolve_chr_ins(world, locked_key.to_handle()) {
                if let Some(cand) = try_extract_candidate(
                    chr,
                    player_pos,
                    max_dist_sq * 2.25,
                    player_handle,
                    mount_handle,
                    locked_key,
                ) {
                    self.seen_handles.push(cand.handle);
                    self.candidates.push(cand);
                }
            }
        }

        // 2. O(1) re-validation of previously discovered nearby enemy slots (`<= 16`).
        let mut s_idx = 0usize;
        while s_idx < self.known_slots.len() {
            let slot = self.known_slots[s_idx];
            if self.seen_handles.contains(&slot.handle) {
                s_idx += 1;
                continue;
            }
            if let Some(chr) = resolve_cached_slot(world, slot) {
                if let Some(cand) = try_extract_candidate(
                    chr,
                    player_pos,
                    max_dist_sq,
                    player_handle,
                    mount_handle,
                    locked_key,
                ) {
                    self.seen_handles.push(cand.handle);
                    self.candidates.push(cand);
                    s_idx += 1;
                    continue;
                }
            }
            self.known_slots.swap_remove(s_idx);
        }

        // 3. Time-sliced round-robin discovery (`<= 64` slots/frame).
        self.step_incremental_discovery(
            world,
            player_pos,
            max_dist_sq,
            player_handle,
            mount_handle,
            locked_key,
        );

        self.candidates.sort_by(|a, b| {
            b.is_locked
                .cmp(&a.is_locked)
                .then_with(|| a.dist_sq.total_cmp(&b.dist_sq))
        });
        if self.candidates.len() > MAX_TELEGRAPH_SCAN_ENEMIES {
            self.candidates.truncate(MAX_TELEGRAPH_SCAN_ENEMIES);
        }
        self.stats.enemies_scanned = self.candidates.len();

        let repo_opt = SoloParamRepository::instance().ok();

        for idx in 0..self.candidates.len() {
            let cand_chr_addr = self.candidates[idx].chr_addr;
            let cand_handle = self.candidates[idx].handle;
            let cand_pos = self.candidates[idx].pos;
            let cand_fwd = self.candidates[idx].fwd;
            let cand_body_r = self.candidates[idx].chr_hit_radius;
            let cand_is_mounted = self.candidates[idx].is_mounted;
            let cand_npc_id = self.candidates[idx].npc_id;
            let cand_npc_param_id = self.candidates[idx].npc_param_id;
            let cand_is_locked = self.candidates[idx].is_locked;
            let cand_dist = self.candidates[idx].dist_sq.sqrt();

            let chr = &*(cand_chr_addr as *const ChrIns);
            let Some(modules) = safe_owned_ref(ptr::addr_of!(chr.modules)) else {
                continue;
            };
            let Some(time_act) = safe_owned_ref(ptr::addr_of!(modules.time_act)) else {
                continue;
            };
            let read_idx = (time_act.read_idx as usize).min(time_act.anim_queue.len() - 1);
            let prev_write_idx = (time_act.write_idx as usize + time_act.anim_queue.len() - 1)
                % time_act.anim_queue.len();
            let slot_indices = if prev_write_idx != read_idx {
                [Some(read_idx), Some(prev_write_idx)]
            } else {
                [Some(read_idx), None]
            };

            let time_act_addr = time_act as *const _ as usize;
            let Some(hvk_anim_addr) = read_ptr_at(time_act_addr, 0x10) else {
                self.stats.tae_track_misses = self.stats.tae_track_misses.saturating_add(1);
                continue;
            };
            let behavior_var_id = resolve_npc_behavior_variation(chr, repo_opt);

            struct MatchedWindow {
                key: TaeCacheKey,
                ev_idx: usize,
                anchor_group_idx: usize,
                anim_id: i32,
                anim_time: f32,
                anim_length: f32,
                ev: CachedTaeAttackEvent,
                merged_caps: [(i16, i16, f32); 16],
                cap_len: usize,
                union_hit_r: f32,
                union_super_armor: f32,
                concurrent_bullets: [Option<(BulletKinematics, i32)>; 2],
                concurrent_bullet_len: usize,
                progress: f32,
                phase: TelegraphPhase,
            }

            let mut matched: Option<MatchedWindow> = None;
            let mut saw_stagger = false;

            for slot_opt in slot_indices {
                let Some(q_idx) = slot_opt else {
                    continue;
                };
                let cur_anim = &time_act.anim_queue[q_idx];
                let anim_id = cur_anim.anim_id;
                let anim_time = cur_anim.play_time;
                let anim_length = cur_anim.anim_length;

                if anim_id <= 0 || !anim_time.is_finite() {
                    continue;
                }
                if is_hit_stagger_anim(anim_id) {
                    saw_stagger = true;
                    break;
                }

                let key = TaeCacheKey {
                    hvk_anim_addr,
                    anim_id,
                    behavior_variation_id: behavior_var_id,
                };

                if self.cache.contains_key(&key) {
                    self.stats.tae_cache_hits = self.stats.tae_cache_hits.saturating_add(1);
                } else {
                    self.stats.tae_cache_misses = self.stats.tae_cache_misses.saturating_add(1);
                    let (hka_binding_addr, parsed, turn_events) = self.extract_tae_attack_events(
                        hvk_anim_addr,
                        anim_id,
                        behavior_var_id,
                        cand_npc_id,
                        repo_opt,
                    );
                    if self.cache.len() >= MAX_TAE_CACHE_ENTRIES {
                        self.cache.clear();
                    }
                    let n = parsed.len();
                    self.cache.insert(
                        key,
                        TaeCacheValue {
                            hka_binding_addr,
                            events: parsed,
                            turn_events,
                            extracted_rm: None,
                            rm_attempted: false,
                            sweeps: vec![None; n],
                            havok_attempt_gen: vec![u32::MAX; n],
                            diag_compared: vec![false; n],
                        },
                    );
                }

                let events_ref: &[CachedTaeAttackEvent] = &self.cache[&key].events;
                if let Some((ev_idx, ev, progress, phase)) =
                    select_active_telegraph_window(events_ref, anim_time, anim_length)
                {
                    let has_later_windup = events_ref.iter().any(|o| o.start_time > 0.15);
                    let mut anchor_group_idx = ev_idx;
                    let mut merged_caps = [(-1i16, -1i16, 0.0f32); 16];
                    let mut cap_len = 0usize;
                    let mut merged_atk_ids = [0i32; 4];
                    let mut merged_atk_id_len = 0usize;
                    let mut push_atk_id = |id: i32| {
                        if id > 0
                            && merged_atk_id_len < merged_atk_ids.len()
                            && !merged_atk_ids[..merged_atk_id_len].contains(&id)
                        {
                            merged_atk_ids[merged_atk_id_len] = id;
                            merged_atk_id_len += 1;
                        }
                    };
                    let mut union_hit_r = ev.max_hit_radius;
                    let mut union_has_wep_cap = ev.has_weapon_capsule;
                    let mut union_super_armor = ev.atk_super_armor;
                    let mut union_total_dmg = ev.atk_total_damage;
                    let mut union_dmg_level = ev.atk_damage_level;
                    let mut union_knockback = ev.atk_knockback_dist;
                    let mut concurrent_bullets = [None; 2];
                    let mut concurrent_bullet_len = 0usize;

                    for (other_idx, other) in events_ref.iter().enumerate() {
                        if !other.start_time.is_finite()
                            || !other.end_time.is_finite()
                            || other.end_time <= other.start_time
                        {
                            continue;
                        }
                        if other.start_time <= 0.02
                            && anim_length > 0.5
                            && (other.end_time - other.start_time) > anim_length * 0.85
                        {
                            continue;
                        }
                        // Mirror `select_active_telegraph_window` filters so suppressed frame-0
                        // body shoves & auxiliary bumps never pollute `merged_caps` or `anchor_group_idx`.
                        if !other.is_bullet
                            && !other.is_throw
                            && other.start_time <= 0.06
                            && (!other.has_weapon_capsule || has_later_windup)
                        {
                            continue;
                        }
                        if is_auxiliary_body_bump_window(events_ref, other_idx) {
                            continue;
                        }
                        if (other.start_time - ev.start_time).abs() <= 0.25
                            || (other.start_time <= ev.end_time && other.end_time >= ev.start_time)
                        {
                            anchor_group_idx = anchor_group_idx.min(other_idx);
                            let an = (other.associated_atk_id_count as usize)
                                .min(other.associated_atk_ids.len());
                            for &aid in &other.associated_atk_ids[..an] {
                                push_atk_id(aid);
                            }
                            if other.source_kind == TelegraphSourceKind::MeleeAtkParam
                                || other.source_kind == TelegraphSourceKind::ThrowGrab
                            {
                                push_atk_id(other.ref_param_id);
                            }
                            union_hit_r = union_hit_r.max(other.max_hit_radius);
                            union_has_wep_cap |= other.has_weapon_capsule;
                            union_super_armor = union_super_armor.max(other.atk_super_armor);
                            union_total_dmg = union_total_dmg.max(other.atk_total_damage);
                            union_dmg_level = union_dmg_level.max(other.atk_damage_level);
                            union_knockback = union_knockback.max(other.atk_knockback_dist);
                            let n = (other.hit_capsule_count as usize).min(other.hit_capsules.len());
                            for c in &other.hit_capsules[..n] {
                                if cap_len < merged_caps.len()
                                    && !merged_caps[..cap_len].contains(c)
                                {
                                    merged_caps[cap_len] = *c;
                                    cap_len += 1;
                                }
                            }
                            if let Some(bk) = other.bullet_kinematics {
                                if concurrent_bullet_len < concurrent_bullets.len() {
                                    concurrent_bullets[concurrent_bullet_len] =
                                        Some((bk, other.launch_dmy_poly));
                                    concurrent_bullet_len += 1;
                                }
                            }
                        }
                    }

                    let mut ev_merged = ev;
                    ev_merged.associated_atk_ids = merged_atk_ids;
                    ev_merged.associated_atk_id_count = merged_atk_id_len as u8;
                    ev_merged.has_weapon_capsule = union_has_wep_cap;
                    ev_merged.atk_super_armor = union_super_armor;
                    ev_merged.atk_total_damage = union_total_dmg;
                    ev_merged.atk_damage_level = union_dmg_level;
                    ev_merged.atk_knockback_dist = union_knockback;
                    ev_merged.max_hit_radius = union_hit_r;
                    matched = Some(MatchedWindow {
                        key,
                        ev_idx,
                        anchor_group_idx,
                        anim_id,
                        anim_time,
                        anim_length,
                        ev: ev_merged,
                        merged_caps,
                        cap_len,
                        union_hit_r,
                        union_super_armor,
                        concurrent_bullets,
                        concurrent_bullet_len,
                        progress,
                        phase,
                    });
                    break;
                }
            }

            if saw_stagger {
                if self.prev_primary_handle == Some(cand_handle) {
                    self.stats.stagger_or_death_clears =
                        self.stats.stagger_or_death_clears.saturating_add(1);
                }
                continue;
            }

            let Some(m) = matched else {
                continue;
            };

            let fwd = Vec3::new(cand_fwd.x, 0.0, cand_fwd.z).normalize_or_zero();
            let fwd = if fwd.length_squared() < 1e-4 {
                Vec3::NEG_Z
            } else {
                fwd
            };
            let right = havok_sweep::er_horizontal_right(fwd);

            // Sample body/mount extents + live FLVER DummyPoly reach (needed for oriented mount exclusion!)
            let measured_reach = skeleton::sample_enemy_hitbox_reach(
                chr,
                cand_pos,
                fwd,
                &m.merged_caps[..m.cap_len],
            );
            let exclusion = derive_enemy_exclusion_volume(
                cand_pos,
                fwd,
                cand_body_r,
                measured_reach,
                cand_is_mounted,
            );

            // Compute TAE turn-lock plan (`Action 0 JumpTable=7` / `Action 224 SetTurnSpeed`) and
            // run Opus 5.5 zero-drift state machine (`Windup [castbar only] -> Stamped [immutable ground Omen]`):
            let turn_plan = self
                .cache
                .get(&m.key)
                .map(|e| compute_turn_lock_plan(&e.turn_events, m.ev.start_time, m.ev.end_time))
                .unwrap_or(TurnLockPlan {
                    t_lock_tae: 0.0,
                    t_lock_max: 0.0,
                    in_window_turn_rad: 0.0,
                });
            let (anchor_pos, anchor_fwd, is_world_locked, locked_anim_time) = {
                let anchor = self
                    .active_anchors
                    .entry(cand_handle)
                    .or_insert_with(|| TelegraphWorldAnchor::new(m.anim_id, m.anchor_group_idx, fwd));
                let (apos, afwd, stamped) = anchor.update(
                    m.anim_id,
                    m.anchor_group_idx,
                    cand_pos,
                    fwd,
                    m.anim_time,
                    turn_plan.t_lock_tae,
                    turn_plan.t_lock_max,
                    m.phase,
                );
                (apos, afwd, stamped, anchor.locked_anim_time())
            };

            let mut sweep_source = SweepSourceKind::InstantFallback;
            let mut fitted_parts: Vec<FittedTelegraphPart> = Vec::with_capacity(MAX_SHAPES_PER_ATTACK);
            let mut solved_root_travel_m = 0.0f32;
            let mut decoupled_rm_opt: Option<ExtractedRootMotion> = None;

            if let Some(entry) = self.cache.get_mut(&m.key) {
                // P0: Decouple `hkaDefaultAnimatedReferenceFrame` root-motion extraction from bone FK
                // so charge/lunge displacement (e.g. 10.9m) is NEVER lost even if a bone falls back!
                if !entry.rm_attempted && entry.hka_binding_addr != 0 {
                    entry.rm_attempted = true;
                    entry.extracted_rm = havok_sweep::extract_havok_root_motion_only(
                        chr,
                        entry.hka_binding_addr,
                        fwd,
                    );
                }
                decoupled_rm_opt = entry.extracted_rm.clone();

                if m.cap_len > 0 && m.ev_idx < entry.sweeps.len() {
                    let is_havok_ready = entry.sweeps[m.ev_idx]
                        .as_ref()
                        .is_some_and(|tr| tr.source == SweepSourceKind::HavokRealTime);

                    // Feed live 3D pose calibrator ONLY while an animation hasn't achieved `HavokRealTime`
                    if !is_havok_ready && entry.hka_binding_addr != 0 {
                        let _ = havok_sweep::tick_live_bone_calibration(
                            chr,
                            cand_pos,
                            &m.merged_caps[..m.cap_len],
                            &mut self.bone_calib_cache,
                        );
                    }

                    let cur_cal_gen = self.bone_calib_cache.generation();
                    if !is_havok_ready
                        && entry.havok_attempt_gen[m.ev_idx] != cur_cal_gen
                        && entry.hka_binding_addr != 0
                    {
                        entry.havok_attempt_gen[m.ev_idx] = cur_cal_gen;
                        let sampled = havok_sweep::sample_havok_sweep_track(
                            chr,
                            entry.hka_binding_addr,
                            cand_pos,
                            fwd,
                            m.ev.start_time,
                            m.ev.end_time,
                            &m.merged_caps[..m.cap_len],
                            &mut self.bone_calib_cache,
                            self.hitbox_diag_enabled,
                            m.anim_id,
                        );
                        if sampled.is_some() {
                            entry.sweeps[m.ev_idx] = sampled;
                        }
                    }

                    // Runtime self-observation fallback for quantized/unavailable Havok tracks:
                    // attaches decoupled `extracted_rm` so LiveObserved tracks STILL preserve root motion!
                    let needs_live_obs = match entry.sweeps[m.ev_idx].as_ref() {
                        None => true,
                        Some(tr) => {
                            tr.source == SweepSourceKind::LiveObserved && tr.samples.len() < 16
                        }
                    };
                    if needs_live_obs && m.phase == TelegraphPhase::ActiveHit {
                        skeleton::sample_enemy_live_capsules(
                            chr,
                            cand_pos,
                            &m.merged_caps[..m.cap_len],
                            &mut self.live_cap_scratch,
                        );
                        if !self.live_cap_scratch.is_empty() {
                            let rm_ref = entry.extracted_rm.as_ref();
                            let tr = entry.sweeps[m.ev_idx].get_or_insert_with(|| {
                                if let Some(rm) = rm_ref {
                                    CachedSweepTrack {
                                        source: SweepSourceKind::LiveObserved,
                                        window_start: m.ev.start_time,
                                        window_end: m.ev.end_time,
                                        model_to_canon: rm.model_to_canon,
                                        samples: Vec::with_capacity(16),
                                        root_motion_samples: rm.samples.clone(),
                                        root_motion_duration: rm.duration,
                                        root_motion_up: rm.up,
                                        root_motion_forward: rm.forward,
                                    }
                                } else {
                                    CachedSweepTrack {
                                        source: SweepSourceKind::LiveObserved,
                                        window_start: m.ev.start_time,
                                        window_end: m.ev.end_time,
                                        model_to_canon: glam::Mat3::IDENTITY,
                                        samples: Vec::with_capacity(16),
                                        root_motion_samples: Vec::new(),
                                        root_motion_duration: 0.0,
                                        root_motion_up: Vec3::Y,
                                        root_motion_forward: Vec3::NEG_Z,
                                    }
                                }
                            });
                            let inv_m2c = if tr.model_to_canon.determinant().abs() > 1e-4 {
                                tr.model_to_canon.inverse()
                            } else {
                                glam::Mat3::IDENTITY
                            };
                            let s_idx = tr.samples.len() as u8;
                            for (slot_i, lc) in self.live_cap_scratch.iter().enumerate() {
                                if tr.samples.len() >= 24 {
                                    break;
                                }
                                let d1 = lc.p1 - cand_pos;
                                let d2 = lc.p2 - cand_pos;
                                let p1_c = Vec3::new(d1.dot(right), d1.y, d1.dot(fwd));
                                let p2_c = Vec3::new(d2.dot(right), d2.y, d2.dot(fwd));
                                tr.samples.push(ModelSpaceCapsuleSample {
                                    time_s: m.anim_time,
                                    sample_idx: s_idx,
                                    capsule_slot: slot_i as u8,
                                    p1_model: inv_m2c * p1_c,
                                    p2_model: inv_m2c * p2_c,
                                    radius: lc.radius,
                                });
                            }
                        }
                    }

                    if let Some(ref track) = entry.sweeps[m.ev_idx] {
                        sweep_source = track.source;
                        let already_frozen = is_world_locked
                            && self
                                .active_anchors
                                .get(&cand_handle)
                                .is_some_and(|a| a.locked_parts.is_some());
                        if !already_frozen {
                            let eval_t = if is_world_locked {
                                locked_anim_time.unwrap_or(m.anim_time)
                            } else {
                                turn_plan.t_lock_tae.min(m.ev.start_time)
                            };
                            let eval = track.evaluate_at_time(eval_t, &mut self.eval_scratch);
                            if !self.eval_scratch.is_empty() {
                                let mut adj_travel = eval.root_travel_m;
                                let mut adj_disp = eval.root_disp_canon;
                                let mut adj_pivot = eval.pivot_xz;
                                clamp_forward_lunge_samples(
                                    &mut self.eval_scratch,
                                    &mut adj_travel,
                                    &mut adj_disp,
                                    &mut adj_pivot,
                                    cand_dist,
                                    cand_body_r,
                                );
                                let mut parts = fit_swept_capsules_to_shapes(
                                    &self.eval_scratch,
                                    adj_travel,
                                    adj_disp,
                                    adj_pivot,
                                    eval.pivot_yaw,
                                    cand_body_r,
                                );
                                apply_in_window_turn_widening(
                                    &mut parts,
                                    turn_plan.in_window_turn_rad,
                                );
                                if !parts.is_empty() {
                                    fitted_parts.extend_from_slice(&parts);
                                    solved_root_travel_m = adj_travel;
                                }
                            }
                        } else if let Some((ref frozen, r_travel)) = self
                            .active_anchors
                            .get(&cand_handle)
                            .and_then(|a| a.locked_parts.as_ref())
                        {
                            fitted_parts.extend_from_slice(frozen);
                            solved_root_travel_m = *r_travel;
                        }
                    }
                }
            }

            // Solve concurrent `BulletParam` shapes (frozen inside `anchor.locked_parts` once stamped!)
            let anchor_already_frozen = is_world_locked
                && self
                    .active_anchors
                    .get(&cand_handle)
                    .is_some_and(|a| a.locked_parts.is_some());
            let ref_pos = if is_world_locked { anchor_pos } else { cand_pos };
            let ref_fwd = if is_world_locked { anchor_fwd } else { fwd };
            let ref_right = havok_sweep::er_horizontal_right(ref_fwd);
            let mut live_bullet_rays = Vec::new();
            if !anchor_already_frozen || self.hitbox_diag_enabled {
                for bi in 0..m.concurrent_bullet_len {
                    if let Some((bk, launch_dmy)) = m.concurrent_bullets[bi] {
                        let launch_world = if launch_dmy >= 0 {
                            skeleton::sample_enemy_single_dmy_world_pos(chr, cand_pos, launch_dmy)
                        } else {
                            None
                        };
                        let (lr, lf, lh) = if let Some(lw) = launch_world {
                            let d = lw - ref_pos;
                            (
                                d.dot(ref_right).clamp(-4.0, 4.0),
                                d.dot(ref_fwd).clamp(-2.0, 5.0),
                                d.y.clamp(0.3, 6.0),
                            )
                        } else {
                            (0.0, 0.0, 1.35)
                        };
                        let b_parts = solve_bullet_kinematics_shapes(&bk, lr, lf, lh, cand_body_r);
                        if self.hitbox_diag_enabled {
                            let origin = launch_world.unwrap_or(cand_pos + Vec3::new(0.0, lh, 0.0));
                            for bp in &b_parts {
                                if let TelegraphShape::LineRect { half_width, length } = bp.shape {
                                    let dir = rotate_forward_toward_right(fwd, bp.yaw_offset_rad);
                                    live_bullet_rays.push((origin, origin + dir * length, half_width));
                                }
                            }
                        }
                        if !anchor_already_frozen {
                            for bp in b_parts {
                                if fitted_parts.len() < MAX_SHAPES_PER_ATTACK {
                                    fitted_parts.push(bp);
                                }
                            }
                        }
                    }
                }
            }

            // Fallback when neither Havok sweep nor bullet solver produced a shape — still applies
            // decoupled `extracted_rm` shift (clamped by live target braking distance)!
            if fitted_parts.is_empty() {
                sweep_source = SweepSourceKind::InstantFallback;
                let mut fb_part = fallback_instant_fitted_part(
                    cand_body_r,
                    m.union_hit_r,
                    m.ev.has_weapon_capsule,
                    (m.ev.end_time - m.ev.start_time).max(0.0),
                    measured_reach,
                    fwd,
                    m.ev.is_throw,
                );
                if let Some(ref rm) = decoupled_rm_opt {
                    let t_ref = locked_anim_time.unwrap_or(m.anim_time);
                    let t_mid = 0.5 * (m.ev.start_time + m.ev.end_time);
                    let (p_ref, y_ref) =
                        havok_sweep::sample_default_ref_frame(&rm.samples, rm.duration, t_ref);
                    let (p_mid, _) =
                        havok_sweep::sample_default_ref_frame(&rm.samples, rm.duration, t_mid);
                    let (p_s, _) = havok_sweep::sample_default_ref_frame(
                        &rm.samples,
                        rm.duration,
                        m.ev.start_time,
                    );
                    let (p_e, _) = havok_sweep::sample_default_ref_frame(
                        &rm.samples,
                        rm.duration,
                        m.ev.end_time,
                    );
                    let rm_up = if rm.up.is_finite() && rm.up.length_squared() > 0.25 {
                        rm.up.normalize()
                    } else {
                        Vec3::Y
                    };
                    let inv_rot = glam::Quat::from_axis_angle(rm_up, -y_ref);
                    let shift_c = rm.model_to_canon * (inv_rot * (p_mid - p_ref));
                    let max_fb_fwd = (cand_dist + 1.2).max(3.5);
                    if shift_c.x.is_finite() && shift_c.z.is_finite() {
                        fb_part.offset_right += shift_c.x;
                        fb_part.offset_fwd = (fb_part.offset_fwd + shift_c.z).min(max_fb_fwd);
                    }
                    let win_c = rm.model_to_canon * (inv_rot * (p_e - p_s));
                    let tr_m = win_c.x.hypot(win_c.z);
                    if tr_m.is_finite() {
                        solved_root_travel_m = solved_root_travel_m.max(tr_m);
                    }
                }
                fitted_parts.push(fb_part);
            }

            // Deduplicate concentric/overlapping radial sub-shapes (eliminates `[ConeFanx2]`) and
            // freeze the composite `fitted_parts` ONCE into `anchor.locked_parts` when world-locked!
            deduplicate_overlapping_parts(&mut fitted_parts);
            if is_world_locked && !anchor_already_frozen && !fitted_parts.is_empty() {
                if let Some(anchor) = self.active_anchors.get_mut(&cand_handle) {
                    anchor.locked_parts = Some((fitted_parts.clone(), solved_root_travel_m));
                }
            }

            // Pure metadata lookup (localized Chinese name & danger tier ONLY — ZERO geometric overrides!)
            let meta = lookup_boss_move_metadata(
                cand_npc_id,
                cand_npc_param_id,
                m.anim_id,
                m.ev.behavior_judge_id,
            );
            let primary_part = fitted_parts[0];
            let danger = meta.map(|md| md.danger).unwrap_or_else(|| {
                generic_telegraph_danger(
                    primary_part.shape,
                    m.ev.source_kind,
                    m.union_super_armor,
                )
            });

            // Option B FFXIV threat gate: suppress low-threat body bumps & fast ordinary light auto-attacks
            // so only meaningful heavy hits, AOE slams/cleaves, charges, bullets, and throws paint Omens!
            let windup_s = m.ev.start_time.max(0.0);
            if !should_emit_ffxiv_omen(
                &m.ev,
                primary_part.shape,
                solved_root_travel_m,
                danger,
                windup_s,
            ) {
                self.active_anchors.remove(&cand_handle);
                continue;
            }

            match sweep_source {
                SweepSourceKind::HavokRealTime => {
                    self.stats.havok_sweep_hits = self.stats.havok_sweep_hits.saturating_add(1);
                }
                SweepSourceKind::LiveObserved => {
                    self.stats.live_obs_sweep_hits =
                        self.stats.live_obs_sweep_hits.saturating_add(1);
                }
                SweepSourceKind::InstantFallback => {
                    self.stats.fallback_sweep_hits =
                        self.stats.fallback_sweep_hits.saturating_add(1);
                }
            }

            let mut all_rings = materialize_fitted_rings(
                &fitted_parts,
                anchor_pos,
                anchor_fwd,
                exclusion,
                danger,
                m.progress,
                m.phase,
            );
            // Slope-aware vertical box centering: interpolate `ring.center.y` along the terrain
            // gradient between `anchor_pos` and `player_pos` so downhill/uphill lunge Omens center
            // their `±7m` drape box directly on the sloped ground!
            let to_player_xz = Vec2::new(player_pos.x - anchor_pos.x, player_pos.z - anchor_pos.z);
            let to_player_len_sq = to_player_xz.length_squared();
            let dy_terrain = (player_pos.y - anchor_pos.y).clamp(-6.0, 6.0);
            if to_player_len_sq >= 2.25 && dy_terrain.abs() > 0.05 {
                for r in &mut all_rings {
                    let off_xz = Vec2::new(r.center.x - anchor_pos.x, r.center.z - anchor_pos.z);
                    let t_slope = (off_xz.dot(to_player_xz) / to_player_len_sq).clamp(0.0, 1.25);
                    r.center.y = anchor_pos.y + dy_terrain * t_slope;
                }
            }
            let primary_ring = all_rings[0];
            // Zero-drift ground Omen gate (Opus 5.5): during pre-lock `Windup` (`!is_world_locked`),
            // cast bar renders cleanly while `rings` stays empty (ZERO drifting ground carpet!).
            // The instant turn-lock fires (`is_world_locked`), immutable stamped `rings` appear on ground!
            let rings = if is_world_locked {
                all_rings
            } else {
                Vec::new()
            };
            let fwd_offset_m = (primary_ring.center - anchor_pos).length();
            let display_name = if cand_is_locked && !locked_target.display_name.is_empty() {
                locked_target.display_name.clone()
            } else {
                resolve_chr_display_name(
                    cand_handle.to_handle(),
                    cand_npc_id,
                    cand_npc_param_id,
                )
            };
            let action_label = meta
                .map(|md| md.name_cn)
                .unwrap_or_else(|| generic_telegraph_label(primary_ring.shape, m.ev.source_kind))
                .to_string();

            // Capture live world hitbox capsules ONLY when `[F10]` alignment diagnostic is enabled
            let mut live_hit_capsules = Vec::new();
            if self.hitbox_diag_enabled && m.cap_len > 0 {
                skeleton::sample_enemy_live_capsules(
                    chr,
                    cand_pos,
                    &m.merged_caps[..m.cap_len],
                    &mut live_hit_capsules,
                );
                // One-shot ground-truth comparison (`W06d-R1`/`R2`): compare HavokFK predicted capsule
                // endpoints vs live FLVER world capsules during ActiveHit using exact `locked_anim_time`!
                if m.phase == TelegraphPhase::ActiveHit && !live_hit_capsules.is_empty() {
                    if let Some(entry) = self.cache.get_mut(&m.key) {
                        if m.ev_idx < entry.diag_compared.len() && !entry.diag_compared[m.ev_idx] {
                            if let Some(ref track) = entry.sweeps[m.ev_idx] {
                                entry.diag_compared[m.ev_idx] = true;
                                let lc = live_hit_capsules[0];
                                let d1_live = lc.p1 - cand_pos;
                                let d2_live = lc.p2 - cand_pos;
                                let live_c1 = Vec3::new(d1_live.dot(right), d1_live.y, d1_live.dot(fwd));
                                let live_c2 = Vec3::new(d2_live.dot(right), d2_live.y, d2_live.dot(fwd));
                                let t_lock_ref = locked_anim_time.unwrap_or(m.anim_time);
                                let raw_m = track.evaluate_slot_raw_model_at_query_time(m.anim_time, 0);
                                let inst = track.evaluate_slot_at_query_time(m.anim_time, m.anim_time, 0);
                                let locked = track.evaluate_slot_at_query_time(m.anim_time, t_lock_ref, 0);
                                if let Some((fk1, fk2, _)) = inst {
                                    let (raw_m1, raw_m2) = raw_m
                                        .map(|(a, b, _)| (a, b))
                                        .unwrap_or((Vec3::ZERO, Vec3::ZERO));
                                    let fk_err = ((fk1 - live_c1).length() + (fk2 - live_c2).length()) * 0.5;
                                    let fk_mir_x_err = ((Vec3::new(-fk1.x, fk1.y, fk1.z) - live_c1).length()
                                        + (Vec3::new(-fk2.x, fk2.y, fk2.z) - live_c2).length())
                                        * 0.5;
                                    let fk_mir_z_err = ((Vec3::new(fk1.x, fk1.y, -fk1.z) - live_c1).length()
                                        + (Vec3::new(fk2.x, fk2.y, -fk2.z) - live_c2).length())
                                        * 0.5;
                                    let fk_mir_xz_err = ((Vec3::new(-fk1.x, fk1.y, -fk1.z) - live_c1).length()
                                        + (Vec3::new(-fk2.x, fk2.y, -fk2.z) - live_c2).length())
                                        * 0.5;
                                    let (lock_err, lock_mir_err, lk1_str) = if let Some((lk1, lk2, _)) = locked {
                                        let a_right = havok_sweep::er_horizontal_right(anchor_fwd);
                                        let to_w = |c: Vec3| {
                                            anchor_pos + a_right * c.x + Vec3::Y * c.y + anchor_fwd * c.z
                                        };
                                        let to_w_mir = |c: Vec3| {
                                            anchor_pos - a_right * c.x + Vec3::Y * c.y + anchor_fwd * c.z
                                        };
                                        let le = ((to_w(lk1) - lc.p1).length() + (to_w(lk2) - lc.p2).length()) * 0.5;
                                        let lme = ((to_w_mir(lk1) - lc.p1).length()
                                            + (to_w_mir(lk2) - lc.p2).length())
                                            * 0.5;
                                        (le, lme, format!("({:+.2},{:+.2},{:+.2})", lk1.x, lk1.y, lk1.z))
                                    } else {
                                        (-1.0, -1.0, "none".to_string())
                                    };
                                    let anc_d = anchor_pos - cand_pos;
                                    let anc_r = anc_d.dot(right);
                                    let anc_f = anc_d.dot(fwd);
                                    let anc_yaw_deg = anchor_fwd.dot(right).atan2(anchor_fwd.dot(fwd)).to_degrees();
                                    let (rm_now_p, rm_now_y) = havok_sweep::sample_default_ref_frame(
                                        &track.root_motion_samples,
                                        track.root_motion_duration,
                                        m.anim_time,
                                    );
                                    let (rm_lk_p, rm_lk_y) = havok_sweep::sample_default_ref_frame(
                                        &track.root_motion_samples,
                                        track.root_motion_duration,
                                        t_lock_ref,
                                    );
                                    logging::log_info(&format!(
                                        "W06d-R1 HandednessCheck: npc=c{:04} anim={} ev={} t={:.2}s t_lock={:.2}s src={} dmy=({},{}) live_c1=({:+.2},{:+.2},{:+.2}) live_c2=({:+.2},{:+.2},{:+.2}) fk_m1=({:+.2},{:+.2},{:+.2}) fk_m2=({:+.2},{:+.2},{:+.2}) fk_c1=({:+.2},{:+.2},{:+.2}) fk_c2=({:+.2},{:+.2},{:+.2}) err(ok={:.3} mirX={:.3} mirZ={:.3} mirXZ={:.3}) locked_c1={} lock_err={:.3}m lock_mirX_err={:.3}m anc_d=({:+.2},{:+.2},dyaw={:+.1}deg) rm_lk=({:+.2},{:+.2},yaw={:+.1}deg) rm_now=({:+.2},{:+.2},yaw={:+.1}deg)",
                                        cand_npc_id,
                                        m.anim_id,
                                        m.ev_idx,
                                        m.anim_time,
                                        t_lock_ref,
                                        track.source.short_tag(),
                                        lc.dmy1, lc.dmy2,
                                        live_c1.x, live_c1.y, live_c1.z,
                                        live_c2.x, live_c2.y, live_c2.z,
                                        raw_m1.x, raw_m1.y, raw_m1.z,
                                        raw_m2.x, raw_m2.y, raw_m2.z,
                                        fk1.x, fk1.y, fk1.z,
                                        fk2.x, fk2.y, fk2.z,
                                        fk_err,
                                        fk_mir_x_err,
                                        fk_mir_z_err,
                                        fk_mir_xz_err,
                                        lk1_str,
                                        lock_err,
                                        lock_mir_err,
                                        anc_r, anc_f, anc_yaw_deg,
                                        rm_lk_p.x, rm_lk_p.z, rm_lk_y.to_degrees(),
                                        rm_now_p.x, rm_now_p.z, rm_now_y.to_degrees(),
                                    ));
                                    if entry.hka_binding_addr != 0 && lc.dmy1 >= 0 {
                                        havok_sweep::log_live_fk_bisection(
                                            chr,
                                            entry.hka_binding_addr,
                                            cand_pos,
                                            fwd,
                                            m.anim_id,
                                            m.anim_time,
                                            lc.dmy1 as i32,
                                            lc.p1,
                                        );
                                    }
                                }
                            }
                        }
                    }
                }
            }

            self.active.push(ActiveEnemyTelegraph {
                handle: cand_handle,
                npc_id: cand_npc_id,
                npc_param_id: cand_npc_param_id,
                is_locked: cand_is_locked,
                display_name,
                action_label,
                danger,
                has_name_metadata: meta.is_some(),
                sweep_source,
                anim_id: m.anim_id,
                anim_time: m.anim_time,
                anim_length: m.anim_length,
                window_start: m.ev.start_time,
                window_end: m.ev.end_time,
                progress: m.progress,
                phase: m.phase,
                action_type: m.ev.action_type,
                behavior_judge_id: m.ev.behavior_judge_id,
                ref_param_id: m.ev.ref_param_id,
                associated_atk_ids: m.ev.associated_atk_ids,
                associated_atk_id_count: m.ev.associated_atk_id_count,
                source_kind: m.ev.source_kind,
                ring: primary_ring,
                rings,
                offset_xz_m: [primary_part.offset_right, primary_part.offset_fwd],
                yaw_offset_deg: primary_part.yaw_offset_rad.to_degrees(),
                live_hit_capsules,
                live_bullet_rays,
                distance_m: cand_dist,
                body_radius_m: cand_body_r,
                raw_hit_radius_m: m.union_hit_r,
                measured_reach_m: measured_reach.max_reach_m,
                resolved_dmy_count: measured_reach.resolved_count,
                fwd_offset_m,
            });
        }

        // Prune world anchors for enemies that finished attacking, staggered, died, or left range
        if !self.active_anchors.is_empty() {
            let active_ref = &self.active;
            self.active_anchors
                .retain(|h, _| active_ref.iter().any(|t| t.handle == *h));
        }

        if self.active.is_empty() && self.prev_primary_handle.is_some() {
            let still_alive = self
                .candidates
                .iter()
                .any(|c| Some(c.handle) == self.prev_primary_handle);
            if !still_alive {
                self.stats.stagger_or_death_clears =
                    self.stats.stagger_or_death_clears.saturating_add(1);
            }
        }

        if let Some(active) = self.active.first() {
            let sig = (active.handle, active.anim_id);
            if self.last_logged_signature != Some(sig) {
                self.last_logged_signature = Some(sig);
                self.stats.total_telegraphs_seen =
                    self.stats.total_telegraphs_seen.saturating_add(1);
                logging::log_info(&format!(
                    "W06d TelegraphSolved: npc=c{:04} (param={}) locked={} anim={} t={:.2}/{:.2}s win=[{:.2},{:.2}]s act={} judge={} ref={} src={} sweep={} shapes={} primary={} off=({:+.2},{:+.2})m yaw={:+.1}deg r={:.2}m name='{}' dist={:.1}m",
                    active.npc_id,
                    active.npc_param_id,
                    active.is_locked,
                    active.anim_id,
                    active.anim_time,
                    active.anim_length,
                    active.window_start,
                    active.window_end,
                    active.action_type,
                    active.behavior_judge_id,
                    active.ref_param_id,
                    active.source_kind.label(),
                    active.sweep_source.short_tag(),
                    active.rings.len(),
                    active.ring.shape.short_tag(),
                    active.offset_xz_m[0],
                    active.offset_xz_m[1],
                    active.yaw_offset_deg,
                    active.ring.radius,
                    active.action_label,
                    active.distance_m,
                ));
            }
            self.prev_primary_handle = Some(active.handle);
        } else {
            self.prev_primary_handle = None;
        }

        self.stats.active_telegraphs = self.active.len();
    }

    unsafe fn step_incremental_discovery(
        &mut self,
        world: &WorldChrMan,
        player_pos: Vec3,
        max_dist_sq: f32,
        player_handle: TargetHandleKey,
        mount_handle: TargetHandleKey,
        locked_key: TargetHandleKey,
    ) {
        let total_sets = 1 + world.chr_sets.len();
        let mut budget = DISCOVERY_SLOTS_PER_FRAME;
        let mut sets_visited = 0usize;

        while budget > 0 && sets_visited < total_sets {
            let set_id = self.discovery_set_id % total_sets;
            let chr_set_opt: Option<&ChrSet<ChrIns>> = if set_id == 0 {
                Some(&world.open_field_chr_set.base)
            } else {
                safe_opt_owned_ref(
                    &world.chr_sets[set_id - 1] as *const Option<OwnedPtr<ChrSet<ChrIns>>>,
                )
            };

            let Some(chr_set) = chr_set_opt else {
                self.discovery_set_id = (set_id + 1) % total_sets;
                self.discovery_slot_idx = 0;
                sets_visited += 1;
                continue;
            };

            let cap = chr_set.capacity as usize;
            let entries_raw = ptr::read_unaligned(ptr::addr_of!(chr_set.entries) as *const usize);
            if cap == 0 || cap > 4096 || !is_valid_user_ptr::<ChrSetEntry<ChrIns>>(entries_raw) {
                self.discovery_set_id = (set_id + 1) % total_sets;
                self.discovery_slot_idx = 0;
                sets_visited += 1;
                continue;
            }

            let entries = std::slice::from_raw_parts(entries_raw as *const ChrSetEntry<ChrIns>, cap);
            while self.discovery_slot_idx < cap && budget > 0 {
                let slot_idx = self.discovery_slot_idx;
                self.discovery_slot_idx += 1;
                budget -= 1;

                let chr_raw =
                    ptr::read_unaligned(ptr::addr_of!(entries[slot_idx].chr_ins) as *const usize);
                if !is_valid_user_ptr::<ChrIns>(chr_raw) {
                    continue;
                }
                let chr = &*(chr_raw as *const ChrIns);
                let key = TargetHandleKey::from_handle(chr.field_ins_handle);
                if !key.is_valid() || self.seen_handles.contains(&key) {
                    continue;
                }
                if let Some(cand) = try_extract_candidate(
                    chr,
                    player_pos,
                    max_dist_sq,
                    player_handle,
                    mount_handle,
                    locked_key,
                ) {
                    self.seen_handles.push(key);
                    self.candidates.push(cand);
                    if self.known_slots.len() < MAX_TELEGRAPH_SCAN_ENEMIES * 2 {
                        let slot = CachedEnemySlot {
                            handle: key,
                            set_id: set_id as u16,
                            slot_idx: slot_idx as u16,
                        };
                        if !self.known_slots.iter().any(|s| s.handle == key) {
                            self.known_slots.push(slot);
                        }
                    }
                }
            }

            if self.discovery_slot_idx >= cap {
                self.discovery_set_id = (set_id + 1) % total_sets;
                self.discovery_slot_idx = 0;
                sets_visited += 1;
            }
        }
    }

    /// Read the active animation's `TaeTrack` and `hkaAnimationBinding` from Elden Ring 1.16 memory
    /// (`hvk_anim`) and resolve complete `BehaviorParam -> AtkParam_Npc / Bullet` geometry.
    unsafe fn extract_tae_attack_events(
        &mut self,
        hvk_anim_addr: usize,
        anim_id: i32,
        behavior_variation_id: i32,
        npc_id: i32,
        repo_opt: Option<&SoloParamRepository>,
    ) -> (usize, Vec<CachedTaeAttackEvent>, Vec<TaeTurnEvent>) {
        let mut out = Vec::new();
        let mut turn_events = Vec::new();
        let Some((tae_track_addr, hka_binding_addr)) =
            lookup_tae_entry_in_hvk_anim(hvk_anim_addr, anim_id)
        else {
            self.stats.tae_track_misses = self.stats.tae_track_misses.saturating_add(1);
            return (0, out, turn_events);
        };
        self.stats.tae_track_hits = self.stats.tae_track_hits.saturating_add(1);

        let group_count = ptr::read_unaligned((tae_track_addr + 0x24) as *const u32);
        let groups_ptr = ptr::read_unaligned((tae_track_addr + 0x08) as *const usize);
        if group_count == 0
            || group_count > 128
            || !is_valid_user_range(groups_ptr, (group_count as usize) * 0x20, 8)
        {
            return (hka_binding_addr, out, turn_events);
        }

        let mut total_events_seen = 0usize;
        for g in 0..(group_count as usize) {
            let group_addr = groups_ptr + g * 0x20;
            let event_count = ptr::read_unaligned(group_addr as *const u16) as usize;
            if event_count == 0 || event_count > 256 {
                continue;
            }
            let offsets_ptr = ptr::read_unaligned((group_addr + 0x08) as *const usize);
            let events_base = ptr::read_unaligned((group_addr + 0x18) as *const usize);
            if !is_valid_user_range(offsets_ptr, event_count * 4, 4)
                || !is_valid_user_range(events_base, 0x20, 4)
            {
                continue;
            }

            for e in 0..event_count {
                let ev_off = ptr::read_unaligned((offsets_ptr + e * 4) as *const u32) as usize;
                if ev_off > 0x4_000_000 {
                    continue;
                }
                let ev_ptr = match events_base.checked_add(ev_off) {
                    Some(p) if is_valid_user_range(p, 0x18, 4) => p,
                    _ => continue,
                };
                total_events_seen += 1;
                let start_time = ptr::read_unaligned(ev_ptr as *const f32);
                let end_time = ptr::read_unaligned((ev_ptr + 0x08) as *const f32);
                if !(start_time.is_finite()
                    && end_time.is_finite()
                    && start_time >= 0.0
                    && end_time > start_time
                    && end_time < 60.0)
                {
                    continue;
                }
                let ev_data_ptr = ptr::read_unaligned((ev_ptr + 0x10) as *const usize);
                if !is_valid_user_range(ev_data_ptr, 0x10, 8) {
                    continue;
                }
                let event_type = ptr::read_unaligned(ev_data_ptr as *const u32);
                let params_ptr = ptr::read_unaligned((ev_data_ptr + 0x08) as *const usize);
                let valid_params = is_valid_user_range(params_ptr, 0x10, 4);

                // Collect native ER TAE turning-control events (`TAE.Template.ER.xml`):
                // - Action 0 (`Jump Table`): `+0x00 s32 == 7` (`Disable Turning`)
                // - Action 224 (`Set Turn Speed`): `+0x00 f32` turn speed (deg/s; `<= 0` disables turning)
                if event_type == TAE_ACTION_JUMP_TABLE {
                    if valid_params
                        && ptr::read_unaligned(params_ptr as *const i32)
                            == TAE_JUMP_TABLE_DISABLE_TURNING
                    {
                        turn_events.push(TaeTurnEvent {
                            start_time,
                            end_time,
                            is_disable: true,
                            turn_speed_deg_s: 0.0,
                        });
                    }
                    continue;
                }
                if event_type == TAE_ACTION_SET_TURN_SPEED {
                    if valid_params {
                        let speed = ptr::read_unaligned(params_ptr as *const f32);
                        if speed.is_finite() && speed >= -1.0 && speed <= 3600.0 {
                            turn_events.push(TaeTurnEvent {
                                start_time,
                                end_time,
                                is_disable: speed <= 1e-3,
                                turn_speed_deg_s: speed.max(0.0),
                            });
                        }
                    }
                    continue;
                }

                if !matches!(
                    event_type,
                    TAE_ACTION_ATTACK_BEHAVIOR | TAE_ACTION_BULLET_BEHAVIOR | TAE_ACTION_INVOKE_THROW
                ) {
                    continue;
                }

                // Verified from `TAE.Template.ER.xml` + `eldenring.exe`:
                // - Action 1: `+0x08` = `behavior_judge_id`
                // - Action 2: `+0x00` = `launch_dmy_poly`, `+0x08` = `behavior_judge_id`
                // - Action 304: `+0x04` = `behavior_judge_id`
                let (launch_dmy_poly, judge_id) = if valid_params {
                    match event_type {
                        TAE_ACTION_BULLET_BEHAVIOR => (
                            ptr::read_unaligned(params_ptr as *const i32),
                            ptr::read_unaligned((params_ptr + 0x08) as *const i32),
                        ),
                        TAE_ACTION_INVOKE_THROW => (
                            -1,
                            ptr::read_unaligned((params_ptr + 0x04) as *const i32),
                        ),
                        _ => (
                            -1,
                            ptr::read_unaligned((params_ptr + 0x08) as *const i32),
                        ),
                    }
                } else {
                    (-1, -1)
                };

                if event_type == TAE_ACTION_INVOKE_THROW {
                    // Try resolving Throw's BehaviorParam -> AtkParam_Npc for exact grab capsules!
                    let resolved_throw = repo_opt.and_then(|repo| {
                        resolve_behavior_attack_param(repo, behavior_variation_id, judge_id, -1)
                    });
                    if let Some(ResolvedBehaviorParam::Atk {
                        atk_id,
                        max_radius,
                        has_weapon_capsule,
                        capsules,
                        capsule_count,
                        hit_source_type,
                        atk_super_armor,
                        atk_total_damage,
                        atk_damage_level,
                        atk_knockback_dist,
                    }) = resolved_throw
                    {
                        self.stats.param_atk_hits = self.stats.param_atk_hits.saturating_add(1);
                        out.push(CachedTaeAttackEvent {
                            start_time,
                            end_time,
                            action_type: event_type,
                            behavior_judge_id: judge_id,
                            ref_param_id: atk_id,
                            associated_atk_ids: [atk_id.max(0), 0, 0, 0],
                            associated_atk_id_count: u8::from(atk_id > 0),
                            launch_dmy_poly: -1,
                            hit_source_type,
                            atk_super_armor,
                            atk_total_damage,
                            atk_damage_level,
                            atk_knockback_dist,
                            max_hit_radius: max_radius.max(0.8),
                            bullet_kinematics: None,
                            has_weapon_capsule,
                            hit_capsules: capsules,
                            hit_capsule_count: capsule_count,
                            source_kind: TelegraphSourceKind::ThrowGrab,
                            is_bullet: false,
                            is_throw: true,
                        });
                    } else {
                        out.push(CachedTaeAttackEvent {
                            start_time,
                            end_time,
                            action_type: event_type,
                            behavior_judge_id: judge_id,
                            ref_param_id: -1,
                            associated_atk_ids: [0; 4],
                            associated_atk_id_count: 0,
                            launch_dmy_poly: -1,
                            hit_source_type: 1,
                            atk_super_armor: 100.0,
                            atk_total_damage: 100,
                            atk_damage_level: 4,
                            atk_knockback_dist: 0.0,
                            max_hit_radius: 1.4,
                            bullet_kinematics: None,
                            has_weapon_capsule: false,
                            hit_capsules: [(-1, -1, 0.0); MAX_ATK_CAPSULE_SLOTS],
                            hit_capsule_count: 0,
                            source_kind: TelegraphSourceKind::ThrowGrab,
                            is_bullet: false,
                            is_throw: true,
                        });
                    }
                    continue;
                }

                let resolved = repo_opt.and_then(|repo| {
                    resolve_behavior_attack_param(
                        repo,
                        behavior_variation_id,
                        judge_id,
                        launch_dmy_poly,
                    )
                });
                match resolved {
                    Some(ResolvedBehaviorParam::ZeroDamageHelper) => {
                        self.stats.zero_damage_filtered =
                            self.stats.zero_damage_filtered.saturating_add(1);
                    }
                    Some(ResolvedBehaviorParam::Atk {
                        atk_id,
                        max_radius,
                        has_weapon_capsule,
                        capsules,
                        capsule_count,
                        hit_source_type,
                        atk_super_armor,
                        atk_total_damage,
                        atk_damage_level,
                        atk_knockback_dist,
                    }) => {
                        self.stats.param_atk_hits = self.stats.param_atk_hits.saturating_add(1);
                        out.push(CachedTaeAttackEvent {
                            start_time,
                            end_time,
                            action_type: event_type,
                            behavior_judge_id: judge_id,
                            ref_param_id: atk_id,
                            associated_atk_ids: [atk_id.max(0), 0, 0, 0],
                            associated_atk_id_count: u8::from(atk_id > 0),
                            launch_dmy_poly,
                            hit_source_type,
                            atk_super_armor,
                            atk_total_damage,
                            atk_damage_level,
                            atk_knockback_dist,
                            max_hit_radius: max_radius,
                            bullet_kinematics: None,
                            has_weapon_capsule,
                            hit_capsules: capsules,
                            hit_capsule_count: capsule_count,
                            source_kind: TelegraphSourceKind::MeleeAtkParam,
                            is_bullet: event_type == TAE_ACTION_BULLET_BEHAVIOR,
                            is_throw: false,
                        });
                    }
                    Some(ResolvedBehaviorParam::Bullet {
                        bullet_id,
                        bullet_atk_ids,
                        bullet_atk_id_count,
                        max_radius,
                        kinematics,
                        has_weapon_capsule,
                        capsules,
                        capsule_count,
                        atk_super_armor,
                        atk_total_damage,
                        atk_damage_level,
                        atk_knockback_dist,
                    }) => {
                        self.stats.param_bullet_hits =
                            self.stats.param_bullet_hits.saturating_add(1);
                        out.push(CachedTaeAttackEvent {
                            start_time,
                            end_time,
                            action_type: event_type,
                            behavior_judge_id: judge_id,
                            ref_param_id: bullet_id,
                            associated_atk_ids: bullet_atk_ids,
                            associated_atk_id_count: bullet_atk_id_count,
                            launch_dmy_poly: kinematics.launch_dmy_poly,
                            hit_source_type: 1,
                            atk_super_armor,
                            atk_total_damage,
                            atk_damage_level,
                            atk_knockback_dist,
                            max_hit_radius: max_radius,
                            bullet_kinematics: Some(kinematics),
                            has_weapon_capsule,
                            hit_capsules: capsules,
                            hit_capsule_count: capsule_count,
                            source_kind: TelegraphSourceKind::BulletParam,
                            is_bullet: true,
                            is_throw: false,
                        });
                    }
                    None => {
                        self.stats.param_misses = self.stats.param_misses.saturating_add(1);
                        out.push(CachedTaeAttackEvent {
                            start_time,
                            end_time,
                            action_type: event_type,
                            behavior_judge_id: judge_id,
                            ref_param_id: -1,
                            associated_atk_ids: [0; 4],
                            associated_atk_id_count: 0,
                            launch_dmy_poly,
                            hit_source_type: 1,
                            atk_super_armor: 0.0,
                            atk_total_damage: 0,
                            atk_damage_level: 0,
                            atk_knockback_dist: 0.0,
                            max_hit_radius: 0.0,
                            bullet_kinematics: None,
                            has_weapon_capsule: false,
                            hit_capsules: [(-1, -1, 0.0); MAX_ATK_CAPSULE_SLOTS],
                            hit_capsule_count: 0,
                            source_kind: TelegraphSourceKind::TaeFallback,
                            is_bullet: event_type == TAE_ACTION_BULLET_BEHAVIOR,
                            is_throw: false,
                        });
                    }
                }
            }
        }

        out.sort_by(|a, b| a.start_time.total_cmp(&b.start_time));
        if self.hitbox_diag_enabled && !out.is_empty() {
            let mut summary = String::new();
            for (ei, ev) in out.iter().enumerate() {
                if ei > 0 {
                    summary.push_str("; ");
                }
                let _ = std::fmt::Write::write_fmt(
                    &mut summary,
                    format_args!(
                        "#{ei}[{:.2},{:.2}]s j={} ref={} dmg={} dl={} sa={:.0} wep={} src={} r={:.2} aux={}",
                        ev.start_time,
                        ev.end_time,
                        ev.behavior_judge_id,
                        ev.ref_param_id,
                        ev.atk_total_damage,
                        ev.atk_damage_level,
                        ev.atk_super_armor,
                        u8::from(ev.has_weapon_capsule),
                        ev.hit_source_type,
                        ev.max_hit_radius,
                        u8::from(is_auxiliary_body_bump_window(&out, ei)),
                    ),
                );
            }
            logging::log_info(&format!(
                "W06d-R2 TaeEvents: npc=c{:04} anim={} n={} turns={} => {}",
                npc_id.max(0),
                anim_id,
                out.len(),
                turn_events.len(),
                summary,
            ));
        }
        if self.diagnostic_tae_logs < 8 && (!out.is_empty() || total_events_seen > 0) {
            self.diagnostic_tae_logs += 1;
            logging::log_info(&format!(
                "W06d TaeDiag: npc=c{:04} anim={} var={} groups={} total_ev={} atk_ev={} hka_bind={:#x}",
                npc_id.max(0),
                anim_id,
                behavior_variation_id,
                group_count,
                total_events_seen,
                out.len(),
                hka_binding_addr,
            ));
        }
        (hka_binding_addr, out, turn_events)
    }
}

impl Default for EnemyTelegraphProbe {
    fn default() -> Self {
        Self::new()
    }
}

enum ResolvedBehaviorParam {
    Atk {
        atk_id: i32,
        max_radius: f32,
        has_weapon_capsule: bool,
        capsules: [(i16, i16, f32); MAX_ATK_CAPSULE_SLOTS],
        capsule_count: u8,
        hit_source_type: u8,
        atk_super_armor: f32,
        atk_total_damage: u32,
        atk_damage_level: u8,
        atk_knockback_dist: f32,
    },
    Bullet {
        bullet_id: i32,
        bullet_atk_ids: [i32; 4],
        bullet_atk_id_count: u8,
        max_radius: f32,
        kinematics: BulletKinematics,
        has_weapon_capsule: bool,
        capsules: [(i16, i16, f32); MAX_ATK_CAPSULE_SLOTS],
        capsule_count: u8,
        atk_super_armor: f32,
        atk_total_damage: u32,
        atk_damage_level: u8,
        atk_knockback_dist: f32,
    },
    ZeroDamageHelper,
}

unsafe fn resolve_npc_behavior_variation(
    chr: &ChrIns,
    repo_opt: Option<&SoloParamRepository>,
) -> i32 {
    if let Some(repo) = repo_opt {
        if chr.npc_param_id > 0 {
            if let Some(pf) = safe_solo_param_file::<NpcParam>(repo) {
                if let Some(row) = pf.get_row_by_id::<NPC_PARAM_ST>(chr.npc_param_id as u32) {
                    return row.behavior_variation_id();
                }
            }
        }
    }
    -1
}

/// Summary of a `BULLET_PARAM_ST` (+ optional linked `AtkParam_Npc` / child `hit_bullet_id`)
/// for generic zero-damage utility bullet filtering (pure function, 100% unit-testable).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BulletAttackSummary {
    pub atk_id_bullet: i32,
    pub hit_bullet_id: i32,
    pub hit_radius: f32,
    pub atk_total_damage: u32,
    pub atk_is_throw: bool,
    pub atk_max_radius: f32,
    pub sub_bullet_has_damage: bool,
}

pub fn is_zero_damage_utility_bullet(s: &BulletAttackSummary) -> bool {
    if s.atk_is_throw || s.atk_total_damage > 0 || s.sub_bullet_has_damage {
        return false;
    }
    if s.atk_id_bullet < 0 {
        return true;
    }
    let r = if s.hit_radius.is_finite() {
        s.hit_radius.max(0.0)
    } else {
        0.0
    };
    let ar = if s.atk_max_radius.is_finite() {
        s.atk_max_radius.max(0.0)
    } else {
        0.0
    };
    r.max(ar) <= 0.50
}

#[inline]
fn atk_param_total_damage(atk: &ATK_PARAM_ST) -> u32 {
    (atk.atk_phys() as u32)
        + (atk.atk_mag() as u32)
        + (atk.atk_fire() as u32)
        + (atk.atk_thun() as u32)
        + (atk.atk_dark() as u32)
        + (atk.atk_stam() as u32)
}

/// Pure generic filter identifying zero-damage prop/environment-destruction/push hitboxes
/// (`ATK_PARAM_ST` with `total_damage == 0`, `throw_flag == 0`, `has_sp_effect == false`,
/// `dmg_level == 0`, `super_armor <= 0`, e.g. mounted boss tree-smasher colliders like `c3251 ref=3251905`).
/// Preserves zero-direct-damage status-buildup clouds (Deathblight / Scarlet Rot / Sleep / Madness)
/// whenever any `sp_effect_id0..4 > 0`.
#[inline]
pub fn is_zero_damage_non_player_atk(
    total_dmg: u32,
    throw_flag: u8,
    dmg_level: u8,
    super_armor: f32,
    max_r: f32,
    has_sp_effect: bool,
) -> bool {
    if total_dmg > 0 || throw_flag != 0 || has_sp_effect {
        return false;
    }
    if max_r <= 0.01 {
        return true;
    }
    dmg_level == 0 && (!super_armor.is_finite() || super_armor <= 0.0)
}

unsafe fn resolve_behavior_attack_param(
    repo: &SoloParamRepository,
    behavior_variation_id: i32,
    behavior_judge_id: i32,
    tae_launch_dmy_poly: i32,
) -> Option<ResolvedBehaviorParam> {
    if behavior_variation_id < 0 || behavior_judge_id < 0 {
        return None;
    }
    let beh_file = safe_solo_param_file::<BehaviorParam>(repo)?;
    let mut matched_row: Option<&BEHAVIOR_PARAM_ST> = None;

    let base_var = (behavior_variation_id / 100) * 100;
    let var_tries = if base_var != behavior_variation_id {
        [behavior_variation_id, base_var]
    } else {
        [behavior_variation_id, -1]
    };

    'outer: for v in var_tries {
        if v < 0 {
            continue;
        }
        for cand_opt in behavior_param_candidate_ids(v, behavior_judge_id) {
            if let Some(cid) = cand_opt {
                if let Some(row) = beh_file.get_row_by_id::<BEHAVIOR_PARAM_ST>(cid) {
                    if row.behavior_judge_id() == behavior_judge_id {
                        matched_row = Some(row);
                        break 'outer;
                    }
                }
            }
        }
    }

    let beh = matched_row?;
    let ref_id = beh.ref_id();
    if ref_id < 0 {
        return None;
    }

    match beh.ref_type() {
        0 => {
            let atk_file = safe_solo_param_file::<AtkParam_Npc>(repo)?;
            let atk = atk_file.get_row_by_id::<ATK_PARAM_ST>(ref_id as u32)?;
            let total_dmg = atk_param_total_damage(atk);
            let (max_r, has_weapon_capsule, capsules, capsule_count) =
                extract_atk_hit_geometry(atk);
            let has_sp_effect = [
                atk.sp_effect_id0(),
                atk.sp_effect_id1(),
                atk.sp_effect_id2(),
                atk.sp_effect_id3(),
                atk.sp_effect_id4(),
            ]
            .into_iter()
            .any(|id| id > 0);
            if is_zero_damage_non_player_atk(
                total_dmg,
                atk.throw_flag(),
                atk.dmg_level(),
                atk.atk_super_armor(),
                max_r,
                has_sp_effect,
            ) {
                return Some(ResolvedBehaviorParam::ZeroDamageHelper);
            }
            Some(ResolvedBehaviorParam::Atk {
                atk_id: ref_id,
                max_radius: max_r,
                has_weapon_capsule,
                capsules,
                capsule_count,
                hit_source_type: atk.hit_source_type(),
                atk_super_armor: atk.atk_super_armor(),
                atk_total_damage: total_dmg,
                atk_damage_level: atk.dmg_level(),
                atk_knockback_dist: atk.knockback_dist(),
            })
        }
        1 => {
            let bul_file = safe_solo_param_file::<Bullet>(repo)?;
            let bul = bul_file.get_row_by_id::<BULLET_PARAM_ST>(ref_id as u32)?;
            let bul_r = bul.hit_radius().max(bul.hit_radius_max());
            let mut r = bul_r;
            let mut has_weapon_capsule = false;
            let mut capsules = [(-1i16, -1i16, 0.0f32); MAX_ATK_CAPSULE_SLOTS];
            let mut capsule_count = 0u8;
            let mut atk_total_damage = 0u32;
            let mut atk_is_throw = false;
            let mut atk_max_radius = 0.0f32;
            let mut atk_super_armor = 0.0f32;
            let mut atk_damage_level = 0u8;
            let mut atk_knockback_dist = 0.0f32;
            let mut bullet_atk_ids = [0i32; 4];
            let mut bullet_atk_id_count = 0usize;
            if bul.atk_id_bullet() > 0 {
                bullet_atk_ids[bullet_atk_id_count] = bul.atk_id_bullet();
                bullet_atk_id_count += 1;
            }
            let atk_file_opt = safe_solo_param_file::<AtkParam_Npc>(repo);
            if bul.atk_id_bullet() >= 0 {
                if let Some(atk_file) = atk_file_opt {
                    if let Some(atk) =
                        atk_file.get_row_by_id::<ATK_PARAM_ST>(bul.atk_id_bullet() as u32)
                    {
                        atk_total_damage = atk_param_total_damage(atk);
                        atk_is_throw = atk.throw_flag() != 0;
                        atk_super_armor = atk.atk_super_armor();
                        atk_damage_level = atk.dmg_level();
                        atk_knockback_dist = atk.knockback_dist();
                        let (ar, hwep, acaps, acnt) = extract_atk_hit_geometry(atk);
                        atk_max_radius = ar;
                        r = r.max(ar);
                        has_weapon_capsule = hwep;
                        capsules = acaps;
                        capsule_count = acnt;
                    }
                }
            }
            let mut sub_bullet_has_damage = false;
            let mut child_explosion_radius = 0.0f32;
            let hit_bul_id = bul.hit_bullet_id();
            if hit_bul_id >= 0 && hit_bul_id != ref_id {
                if let Some(sub_bul) = bul_file.get_row_by_id::<BULLET_PARAM_ST>(hit_bul_id as u32)
                {
                    if sub_bul.atk_id_bullet() >= 0 {
                        if let Some(atk_file) = atk_file_opt {
                            if let Some(sub_atk) = atk_file
                                .get_row_by_id::<ATK_PARAM_ST>(sub_bul.atk_id_bullet() as u32)
                            {
                                if atk_param_total_damage(sub_atk) > 0 || sub_atk.throw_flag() != 0
                                {
                                    sub_bullet_has_damage = true;
                                    let sub_atk_id = sub_bul.atk_id_bullet();
                                    if sub_atk_id > 0
                                        && bullet_atk_id_count < bullet_atk_ids.len()
                                        && !bullet_atk_ids[..bullet_atk_id_count].contains(&sub_atk_id)
                                    {
                                        bullet_atk_ids[bullet_atk_id_count] = sub_atk_id;
                                        bullet_atk_id_count += 1;
                                    }
                                    atk_super_armor =
                                        atk_super_armor.max(sub_atk.atk_super_armor());
                                    atk_damage_level = atk_damage_level.max(sub_atk.dmg_level());
                                    atk_knockback_dist =
                                        atk_knockback_dist.max(sub_atk.knockback_dist());
                                    let sub_r = sub_bul.hit_radius().max(sub_bul.hit_radius_max());
                                    if sub_r.is_finite() && sub_r > 0.0 {
                                        child_explosion_radius = sub_r;
                                        r = r.max(sub_r);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let summary = BulletAttackSummary {
                atk_id_bullet: bul.atk_id_bullet(),
                hit_bullet_id: hit_bul_id,
                hit_radius: bul_r,
                atk_total_damage,
                atk_is_throw,
                atk_max_radius,
                sub_bullet_has_damage,
            };
            if is_zero_damage_utility_bullet(&summary) {
                return Some(ResolvedBehaviorParam::ZeroDamageHelper);
            }

            let launch_dmy = if tae_launch_dmy_poly >= 0 {
                tae_launch_dmy_poly
            } else {
                bul.follow_dmypoly_for_sfx_pose() as i32
            };
            let kinematics = BulletKinematics {
                launch_dmy_poly: launch_dmy,
                init_velocity: bul.init_vellocity(),
                accel_in_range: bul.accel_in_range(),
                accel_out_range: bul.accel_out_range(),
                max_velocity: bul.max_vellocity(),
                min_velocity: bul.min_vellocity(),
                accel_time: bul.accel_time(),
                life: bul.life(),
                dist: bul.dist(),
                gravity_in_range: bul.gravity_in_range(),
                gravity_out_range: bul.gravity_out_range(),
                hit_radius: bul.hit_radius(),
                hit_radius_max: bul.hit_radius_max(),
                spread_time: bul.spread_time(),
                num_shoot: bul.num_shoot(),
                shoot_angle_deg: bul.shoot_angle(),
                shoot_angle_interval_deg: bul.shoot_angle_interval(),
                shoot_angle_xz_deg: bul.shoot_angle_xz(),
                ballistic_calc_type: bul.ballistic_calc_type(),
                follow_type: bul.follow_type(),
                emitte_pos_type: bul.emitte_pos_type(),
                random_create_radius: bul.random_create_radius(),
                follow_offset_radius: bul.follow_offset_radius(),
                child_explosion_radius,
            };

            Some(ResolvedBehaviorParam::Bullet {
                bullet_id: ref_id,
                bullet_atk_ids,
                bullet_atk_id_count: bullet_atk_id_count as u8,
                max_radius: if r.is_finite() && r > 0.0 { r } else { 0.5 },
                kinematics,
                has_weapon_capsule,
                capsules,
                capsule_count,
                atk_super_armor,
                atk_total_damage,
                atk_damage_level,
                atk_knockback_dist,
            })
        }
        2 => Some(ResolvedBehaviorParam::ZeroDamageHelper),
        _ => None,
    }
}

/// Pure helper extracting all active damage hitboxes from up to 16 `(dmy1, dmy2, radius, hit_type)`
/// `ATK_PARAM_ST` slots, filtering out `hit_type == 3 (Map Collision Detection)` (`W06d` Gate a/b).
pub fn filter_atk_hit_slots(
    raw_slots: &[(i16, i16, f32, u8)],
) -> (f32, bool, [(i16, i16, f32); MAX_ATK_CAPSULE_SLOTS], u8) {
    let mut max_r = 0.0f32;
    let mut has_weapon_capsule = false;
    let mut capsules = [(-1i16, -1i16, 0.0f32); MAX_ATK_CAPSULE_SLOTS];
    let mut count = 0usize;
    for &(d1, d2, r, hit_type) in raw_slots {
        if hit_type == ATK_HIT_TYPE_MAP_COLLISION {
            continue;
        }
        if r.is_finite() && r > 0.01 && r < 50.0 {
            if r > max_r {
                max_r = r;
            }
            if d1 >= 0 && d2 >= 0 && d1 != d2 {
                has_weapon_capsule = true;
            }
            if (d1 >= 0 || d2 >= 0) && count < capsules.len() {
                capsules[count] = (d1, d2, r);
                count += 1;
            }
        }
    }
    (max_r, has_weapon_capsule, capsules, count as u8)
}

fn extract_atk_hit_geometry(
    atk: &ATK_PARAM_ST,
) -> (f32, bool, [(i16, i16, f32); MAX_ATK_CAPSULE_SLOTS], u8) {
    let entries = [
        (atk.hit0_dmy_poly1(), atk.hit0_dmy_poly2(), atk.hit0_radius(), atk.hit0_hit_type()),
        (atk.hit1_dmy_poly1(), atk.hit1_dmy_poly2(), atk.hit1_radius(), atk.hit1_hit_type()),
        (atk.hit2_dmy_poly1(), atk.hit2_dmy_poly2(), atk.hit2_radius(), atk.hit2_hit_type()),
        (atk.hit3_dmy_poly1(), atk.hit3_dmy_poly2(), atk.hit3_radius(), atk.hit3_hit_type()),
        (atk.hit4_dmy_poly1(), atk.hit4_dmy_poly2(), atk.hit4_radius(), atk.hit4_hit_type()),
        (atk.hit5_dmy_poly1(), atk.hit5_dmy_poly2(), atk.hit5_radius(), atk.hit5_hit_type()),
        (atk.hit6_dmy_poly1(), atk.hit6_dmy_poly2(), atk.hit6_radius(), atk.hit6_hit_type()),
        (atk.hit7_dmy_poly1(), atk.hit7_dmy_poly2(), atk.hit7_radius(), atk.hit7_hit_type()),
        (atk.hit8_dmy_poly1(), atk.hit8_dmy_poly2(), atk.hit8_radius(), atk.hit8_hit_type()),
        (atk.hit9_dmy_poly1(), atk.hit9_dmy_poly2(), atk.hit9_radius(), atk.hit9_hit_type()),
        (atk.hit10_dmy_poly1(), atk.hit10_dmy_poly2(), atk.hit10_radius(), atk.hit10_hit_type()),
        (atk.hit11_dmy_poly1(), atk.hit11_dmy_poly2(), atk.hit11_radius(), atk.hit11_hit_type()),
        (atk.hit12_dmy_poly1(), atk.hit12_dmy_poly2(), atk.hit12_radius(), atk.hit12_hit_type()),
        (atk.hit13_dmy_poly1(), atk.hit13_dmy_poly2(), atk.hit13_radius(), atk.hit13_hit_type()),
        (atk.hit14_dmy_poly1(), atk.hit14_dmy_poly2(), atk.hit14_radius(), atk.hit14_hit_type()),
        (atk.hit15_dmy_poly1(), atk.hit15_dmy_poly2(), atk.hit15_radius(), atk.hit15_hit_type()),
    ];
    filter_atk_hit_slots(&entries)
}

/// Binary-search `hvk_anim` (`RVA 0x1b4350`) for `anim_id` -> `(tae_track_ptr, hka_binding_ptr)`.
/// Verified stride `0x48`: `+0x00 anim_id`, `+0x08 hka_binding`, `+0x10 tae_track`.
unsafe fn lookup_tae_entry_in_hvk_anim(hvk_anim_addr: usize, anim_id: i32) -> Option<(usize, usize)> {
    if !is_valid_user_range(hvk_anim_addr, 0xa8, 8) {
        return None;
    }
    let count = ptr::read_unaligned((hvk_anim_addr + 0x98) as *const u32) as usize;
    let entries_ptr = ptr::read_unaligned((hvk_anim_addr + 0xa0) as *const usize);
    let total_bytes = count.checked_mul(TAE_ANIM_ENTRY_STRIDE)?;
    if count == 0 || count > 16_384 || !is_valid_user_range(entries_ptr, total_bytes, 8) {
        return None;
    }

    let target_u32 = anim_id as u32;
    let mut low = 0usize;
    let mut high = count;
    while low < high {
        let mid = low + ((high - low) >> 1);
        let entry_addr = entries_ptr + mid * TAE_ANIM_ENTRY_STRIDE;
        let entry_id = ptr::read_unaligned(entry_addr as *const u32);
        if entry_id == target_u32 {
            let track_ptr = ptr::read_unaligned((entry_addr + 0x10) as *const usize);
            if !is_valid_user_range(track_ptr, 0x28, 8) {
                return None;
            }
            let bind_raw = ptr::read_unaligned((entry_addr + 0x08) as *const usize);
            let bind_ptr = if is_valid_user_range(bind_raw, 0x60, 8) {
                bind_raw
            } else {
                0
            };
            return Some((track_ptr, bind_ptr));
        } else if entry_id < target_u32 {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    None
}

#[inline]
fn is_valid_user_range(addr: usize, byte_len: usize, align: usize) -> bool {
    let a = align.clamp(1, 8);
    addr >= 0x10000
        && addr.saturating_add(byte_len) < 0x0000_7FFF_FFFF_0000
        && (addr % a) == 0
}

#[inline]
unsafe fn read_ptr_at(base: usize, offset: usize) -> Option<usize> {
    let addr = base.checked_add(offset)?;
    if !is_valid_user_range(addr, 8, 8) {
        return None;
    }
    let val = ptr::read_unaligned(addr as *const usize);
    is_valid_user_range(val, 16, 8).then_some(val)
}

unsafe fn try_extract_candidate(
    chr: &ChrIns,
    player_pos: Vec3,
    max_dist_sq: f32,
    player_handle: TargetHandleKey,
    mount_handle: TargetHandleKey,
    locked_key: TargetHandleKey,
) -> Option<CandidateEnemy> {
    let key = TargetHandleKey::from_handle(chr.field_ins_handle);
    if !key.is_valid() {
        return None;
    }
    let modules = safe_owned_ref(ptr::addr_of!(chr.modules))?;
    let data = safe_owned_ref(ptr::addr_of!(modules.data))?;
    let physics = safe_owned_ref(ptr::addr_of!(modules.physics))?;

    let p = physics.position;
    if !(p.0.is_finite() && p.1.is_finite() && p.2.is_finite()) {
        return None;
    }
    let pos = Vec3::new(p.0, p.1, p.2);
    let dist_sq = pos.distance_squared(player_pos);
    if dist_sq > max_dist_sq {
        return None;
    }

    let perfect_invincibility = safe_owned_ref(ptr::addr_of!(modules.action_flag))
        .map(|af| {
            let f = af.action_modifiers_flags;
            f.perfect_invincibility()
                || f.invincible_during_throw_attacker()
                || f.invincible_excluding_throw_attacks_defender()
        })
        .unwrap_or(false);
    let throw_invincible = safe_owned_ref(ptr::addr_of!(modules.throw))
        .and_then(|tm| safe_owned_ref(ptr::addr_of!(tm.throw_node)))
        .map(|tn| {
            matches!(
                tn.throw_state,
                ThrowNodeState::InThrowAttacker
                    | ThrowNodeState::InThrowTarget
                    | ThrowNodeState::DeathAttacker
                    | ThrowNodeState::DeathTarget
            )
        })
        .unwrap_or(false);

    let is_locked = locked_key.is_valid() && key == locked_key;
    let safety = TargetSafetyInput {
        handle: key,
        player_handle,
        mount_handle,
        npc_id: chr.npc_id,
        team_type: chr.team_type,
        chr_type: chr.chr_type,
        is_active: chr.chr_flags1c8.is_active(),
        hp: data.hp,
        death_flag: chr.chr_flags1c5.death_flag(),
        is_invincible: chr.chr_flags1c5.is_invincible(),
        perfect_invincibility,
        throw_invincible,
        disabled_hit: chr.debug_flags.disabled_hit(),
        character_disabled: chr.debug_flags.character_disabled(),
        is_locked_on_target: is_locked,
    };
    if !passes_target_safety_filter(&safety) {
        return None;
    }

    let q = physics.orientation;
    let fwd = forward_from_orientation_xyzw(q.0, q.1, q.2, q.3).unwrap_or(Vec3::Z);
    let body_r = if physics.chr_hit_radius.is_finite() && physics.chr_hit_radius > 0.1 {
        physics.chr_hit_radius
    } else if physics.hit_radius.is_finite() && physics.hit_radius > 0.1 {
        physics.hit_radius
    } else {
        0.55
    };
    let is_mounted = safe_owned_ref(ptr::addr_of!(modules.ride))
        .map(|rm| rm.is_mounted || rm.is_mounting || rm.is_ride_character)
        .unwrap_or(false);

    Some(CandidateEnemy {
        chr_addr: chr as *const ChrIns as usize,
        handle: key,
        pos,
        fwd,
        chr_hit_radius: body_r.clamp(0.25, 8.0),
        is_mounted,
        npc_id: chr.npc_id,
        npc_param_id: chr.npc_param_id,
        is_locked,
        dist_sq,
    })
}

unsafe fn resolve_cached_slot<'a>(
    world: &'a WorldChrMan,
    slot: CachedEnemySlot,
) -> Option<&'a ChrIns> {
    let chr_set: &ChrSet<ChrIns> = if slot.set_id == 0 {
        &world.open_field_chr_set.base
    } else {
        let idx = (slot.set_id as usize) - 1;
        let set_opt = world.chr_sets.get(idx)?;
        safe_opt_owned_ref(set_opt as *const Option<OwnedPtr<ChrSet<ChrIns>>>)?
    };
    let cap = chr_set.capacity as usize;
    let sidx = slot.slot_idx as usize;
    if sidx >= cap || cap > 4096 {
        return None;
    }
    let entries_raw = ptr::read_unaligned(ptr::addr_of!(chr_set.entries) as *const usize);
    if !is_valid_user_ptr::<ChrSetEntry<ChrIns>>(entries_raw) {
        return None;
    }
    let entry_ptr = (entries_raw as *const ChrSetEntry<ChrIns>).add(sidx);
    let chr_raw = ptr::read_unaligned(ptr::addr_of!((*entry_ptr).chr_ins) as *const usize);
    if !is_valid_user_ptr::<ChrIns>(chr_raw) {
        return None;
    }
    let chr = &*(chr_raw as *const ChrIns);
    if TargetHandleKey::from_handle(chr.field_ins_handle) == slot.handle {
        Some(chr)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_ev(start: f32, end: f32, r: f32) -> CachedTaeAttackEvent {
        CachedTaeAttackEvent {
            start_time: start,
            end_time: end,
            action_type: TAE_ACTION_ATTACK_BEHAVIOR,
            behavior_judge_id: 100,
            ref_param_id: 201_200_100,
            associated_atk_ids: [201_200_100, 0, 0, 0],
            associated_atk_id_count: 1,
            launch_dmy_poly: -1,
            hit_source_type: 1,
            atk_super_armor: 40.0,
            atk_total_damage: 120,
            atk_damage_level: 2,
            atk_knockback_dist: 0.5,
            max_hit_radius: r,
            bullet_kinematics: None,
            has_weapon_capsule: false,
            hit_capsules: [(-1, -1, 0.0); MAX_ATK_CAPSULE_SLOTS],
            hit_capsule_count: 0,
            source_kind: TelegraphSourceKind::MeleeAtkParam,
            is_bullet: false,
            is_throw: false,
        }
    }

    #[test]
    fn behavior_param_candidate_ids_match_elden_ring_npc_formula() {
        let cands = behavior_param_candidate_ids(20_100, 100);
        assert_eq!(cands[0], Some(220_100_100));
        assert_eq!(cands[1], Some(20_100_100));
        assert_eq!(behavior_param_candidate_ids(-1, 100), [None, None, None]);
        assert_eq!(behavior_param_candidate_ids(20_100, 1000), [None, None, None]);
    }

    #[test]
    fn telegraph_window_tracks_windup_active_hit_combo_and_clears_on_recovery() {
        let events = [mk_ev(0.60, 0.80, 1.4), mk_ev(1.40, 1.60, 2.5)];

        let (i1, ev1, p1, ph1) = select_active_telegraph_window(&events, 0.30, 2.2).unwrap();
        assert_eq!(i1, 0);
        assert_eq!(ph1, TelegraphPhase::Windup);
        assert!((p1 - 0.50).abs() < 1e-4);
        assert_eq!(ev1.start_time, 0.60);

        let (_, _, p_hit, ph_hit) = select_active_telegraph_window(&events, 0.70, 2.2).unwrap();
        assert_eq!(ph_hit, TelegraphPhase::ActiveHit);
        assert!((p_hit - 1.0).abs() < 1e-4);

        let (i2, ev2, p2, ph2) = select_active_telegraph_window(&events, 1.10, 2.2).unwrap();
        assert_eq!(i2, 1);
        assert_eq!(ph2, TelegraphPhase::Windup);
        assert!((p2 - 0.50).abs() < 1e-4);
        assert_eq!(ev2.start_time, 1.40);

        assert!(select_active_telegraph_window(&events, 1.65, 2.2).is_none());
    }

    #[test]
    fn atk_hit_slot_filter_reads_all_16_slots_and_excludes_map_collision_type3() {
        let raw = [
            (100, 101, 0.65, 0), // tip weapon capsule
            (102, 103, 0.55, 1), // middle weapon capsule
            (200, -1, 3.50, ATK_HIT_TYPE_MAP_COLLISION), // Map collision -> MUST SKIP!
            (104, 105, 0.70, 2), // root capsule
            (110, -1, 1.25, 0),  // slot 4 (beyond old 4-slot cap!)
            (111, 112, 0.80, 0), // slot 5
        ];
        let (max_r, has_wep, caps, cnt) = filter_atk_hit_slots(&raw);
        assert!((max_r - 1.25).abs() < 1e-4, "map collision 3.5m must not pollute max_r");
        assert!(has_wep);
        assert_eq!(cnt, 5);
        assert_eq!(caps[0], (100, 101, 0.65));
        assert_eq!(caps[3], (110, -1, 1.25));
    }

    #[test]
    fn swept_envelope_fitter_solves_asymmetric_cone_eccentric_circle_donut_and_charge_rect() {
        // 1. Asymmetric right-to-front-left halberd sweep (+115 deg -> -25 deg => center ~ +45 deg right!)
        let mut sweep = Vec::new();
        for k in 0..9 {
            let deg = 115.0 - (k as f32) * (140.0 / 8.0);
            let rad = deg.to_radians();
            let (s, c) = rad.sin_cos();
            sweep.push(LocalSweptCapsule {
                p1: Vec3::new(s * 1.6, 1.1, c * 1.6),
                p2: Vec3::new(s * 4.4, 1.0, c * 4.4),
                radius: 0.55,
                sample_idx: k as u8,
                capsule_slot: 0,
            });
        }
        let fan_parts = fit_swept_capsules_to_shapes(&sweep, 0.2, Vec3::ZERO, Vec2::ZERO, 0.0, 1.1);
        assert_eq!(fan_parts.len(), 1);
        let fp = fan_parts[0];
        assert!(
            matches!(fp.shape, TelegraphShape::ConeFan { inner_radius, radius, half_angle_rad }
                if radius >= 4.9 && radius <= 5.15 && inner_radius >= 0.9 && half_angle_rad > 1.2 && half_angle_rad < 1.65),
            "expected tight asymmetric hollow ConeFan, got {:?}",
            fp
        );
        // Center yaw must be strongly biased right (~ +45 deg = +0.785 rad), NOT symmetric 0 deg!
        assert!(
            (fp.yaw_offset_rad.to_degrees() - 45.0).abs() < 10.0,
            "expected asymmetric yaw ~ +45 deg, got {:.1} deg",
            fp.yaw_offset_rad.to_degrees()
        );

        // 2. Eccentric shield slam centered at (right = -0.9m, fwd = +2.2m) with radius = 2.6m
        let slam_samples = [
            LocalSweptCapsule {
                p1: Vec3::new(-0.9, 0.3, 2.2),
                p2: Vec3::new(-0.9, 0.3, 2.2),
                radius: 2.6,
                sample_idx: 0,
                capsule_slot: 0,
            },
            LocalSweptCapsule {
                p1: Vec3::new(-0.85, 0.2, 2.25),
                p2: Vec3::new(-0.85, 0.2, 2.25),
                radius: 2.6,
                sample_idx: 1,
                capsule_slot: 0,
            },
        ];
        let slam_parts =
            fit_swept_capsules_to_shapes(&slam_samples, 0.0, Vec3::ZERO, Vec2::ZERO, 0.0, 1.2);
        assert_eq!(slam_parts.len(), 1);
        let sp = slam_parts[0];
        assert!(matches!(sp.shape, TelegraphShape::Circle { radius } if (radius - 2.64).abs() < 0.15));
        assert!((sp.offset_right - (-0.875)).abs() < 0.15);
        assert!((sp.offset_fwd - 2.225).abs() < 0.15);

        // 3. 360-degree outer-ring shockwave spin -> Donut with exact inner & outer radius
        let mut ring_samples = Vec::new();
        for k in 0..12 {
            let a = (k as f32) * (std::f32::consts::TAU / 12.0);
            let (s, c) = a.sin_cos();
            ring_samples.push(LocalSweptCapsule {
                p1: Vec3::new(s * 3.8, 0.6, c * 3.8),
                p2: Vec3::new(s * 4.2, 0.6, c * 4.2),
                radius: 0.7,
                sample_idx: k as u8,
                capsule_slot: 0,
            });
        }
        let donut_parts =
            fit_swept_capsules_to_shapes(&ring_samples, 0.0, Vec3::ZERO, Vec2::ZERO, 0.0, 1.0);
        assert_eq!(donut_parts.len(), 1);
        assert!(
            matches!(donut_parts[0].shape, TelegraphShape::Donut { inner_radius, outer_radius }
                if (inner_radius - 3.1).abs() < 0.2 && (outer_radius - 4.9).abs() < 0.2),
            "expected exact Donut [3.1..4.9], got {:?}",
            donut_parts[0]
        );

        // 4. Mounted charge with 9.5m forward root motion -> exact LineRect corridor
        let mut charge_samples = Vec::new();
        for k in 0..9 {
            let z = 1.0 + (k as f32) * (9.5 / 8.0);
            charge_samples.push(LocalSweptCapsule {
                p1: Vec3::new(-0.4, 1.0, z),
                p2: Vec3::new(0.8, 1.0, z + 0.6),
                radius: 0.9,
                sample_idx: k as u8,
                capsule_slot: 0,
            });
        }
        let charge_parts = fit_swept_capsules_to_shapes(
            &charge_samples,
            9.5,
            Vec3::new(0.0, 0.0, 9.5),
            Vec2::new(0.0, 5.75),
            0.0,
            1.25,
        );
        assert_eq!(charge_parts.len(), 1);
        assert!(
            matches!(charge_parts[0].shape, TelegraphShape::LineRect { half_width, length }
                if (length - 11.9).abs() < 0.3 && (half_width - 1.5).abs() < 0.25),
            "expected exact charge LineRect, got {:?}",
            charge_parts[0]
        );
        assert!((charge_parts[0].offset_fwd - 6.05).abs() < 0.3);
    }

    #[test]
    fn bullet_kinematics_solver_handles_crossbow_gravity_mortar_and_multishot_volley() {
        // 1. Crossbow bolt: v0 = 28 m/s, life = 0.6s, hit_r = 0.05m -> LineRect corridor ~16.8m
        let bolt = BulletKinematics {
            init_velocity: 28.0,
            max_velocity: 28.0,
            life: 0.6,
            dist: 15.0,
            hit_radius: 0.05,
            hit_radius_max: -1.0,
            num_shoot: 1,
            ..Default::default()
        };
        let bp = solve_bullet_kinematics_shapes(&bolt, 0.2, 0.8, 1.3, 0.5);
        assert_eq!(bp.len(), 1);
        assert!(matches!(bp[0].shape, TelegraphShape::LineRect { half_width, length }
            if (length - 16.8).abs() < 0.5 && (half_width - 0.45).abs() < 1e-3));

        // 2. Gravity-arcing firepot with 3.2m child explosion bullet -> LineRect + composite impact Circle!
        let firepot = BulletKinematics {
            init_velocity: 10.0,
            max_velocity: 15.0,
            life: 3.0,
            dist: 20.0,
            gravity_in_range: 9.8,
            shoot_angle_deg: 20,
            hit_radius: 0.2,
            num_shoot: 1,
            child_explosion_radius: 3.2,
            ..Default::default()
        };
        let fp = solve_bullet_kinematics_shapes(&firepot, 0.0, 0.5, 1.4, 0.5);
        assert_eq!(fp.len(), 2, "expected LineRect trajectory + child explosion Circle");
        assert!(matches!(fp[0].shape, TelegraphShape::LineRect { .. }));
        assert!(matches!(fp[1].shape, TelegraphShape::Circle { radius } if (radius - 3.2).abs() < 1e-3));

        // 3. 3-shot wide fan (20 deg interval) -> 3 distinct LineRect beams!
        let tri_shot = BulletKinematics {
            init_velocity: 16.0,
            max_velocity: 16.0,
            life: 0.8,
            hit_radius: 0.35,
            num_shoot: 3,
            shoot_angle_interval_deg: 20,
            ..Default::default()
        };
        let tp = solve_bullet_kinematics_shapes(&tri_shot, 0.0, 0.4, 1.2, 0.6);
        assert_eq!(tp.len(), 3);
        assert!((tp[0].yaw_offset_rad.to_degrees() - (-20.0)).abs() < 0.5);
        assert!(tp[1].yaw_offset_rad.abs() < 1e-3);
        assert!((tp[2].yaw_offset_rad.to_degrees() - 20.0).abs() < 0.5);

        // 4. Dense 7-shot volley (10 deg interval) -> single exact ConeFan!
        let volley = BulletKinematics {
            init_velocity: 14.0,
            max_velocity: 14.0,
            life: 0.7,
            hit_radius: 0.3,
            num_shoot: 7,
            shoot_angle_interval_deg: 10,
            ..Default::default()
        };
        let vp = solve_bullet_kinematics_shapes(&volley, 0.0, 0.0, 1.2, 0.6);
        assert_eq!(vp.len(), 1);
        assert!(matches!(vp[0].shape, TelegraphShape::ConeFan { half_angle_rad, .. }
            if half_angle_rad.to_degrees() >= 30.0 && half_angle_rad.to_degrees() <= 36.0));
    }

    #[test]
    fn enemy_stagger_anim_clears_telegraph_with_zero_frame_latency() {
        assert!(is_hit_stagger_anim(4000));
        assert!(is_hit_stagger_anim(5210));
        assert!(!is_hit_stagger_anim(3013));
    }

    #[test]
    fn us_rolling_window_computes_accurate_p95() {
        let mut w = UsRollingWindow::new();
        for i in 1..=100 {
            w.push(i as f64);
        }
        assert!((w.p95() - 95.0).abs() < 1e-6);
        assert!((w.max_us - 100.0).abs() < 1e-6);
    }

    #[test]
    fn tae_entry_stride_and_discovery_slice_match_elden_ring_116_abi() {
        assert_eq!(TAE_ANIM_ENTRY_STRIDE, 0x48);
        assert_eq!(DISCOVERY_SLOTS_PER_FRAME, 64);
    }

    #[test]
    fn zero_damage_utility_bullet_filter_blocks_stance_helpers_and_preserves_real_projectiles() {
        assert!(is_zero_damage_utility_bullet(&BulletAttackSummary {
            atk_id_bullet: -1,
            hit_bullet_id: -1,
            hit_radius: 0.02,
            atk_total_damage: 0,
            atk_is_throw: false,
            atk_max_radius: 0.0,
            sub_bullet_has_damage: false,
        }));
        assert!(!is_zero_damage_utility_bullet(&BulletAttackSummary {
            atk_id_bullet: 4310200,
            hit_bullet_id: -1,
            hit_radius: 0.02,
            atk_total_damage: 95,
            atk_is_throw: false,
            atk_max_radius: 0.02,
            sub_bullet_has_damage: false,
        }));
        assert!(!is_zero_damage_utility_bullet(&BulletAttackSummary {
            atk_id_bullet: -1,
            hit_bullet_id: 4310411,
            hit_radius: 0.10,
            atk_total_damage: 0,
            atk_is_throw: false,
            atk_max_radius: 0.0,
            sub_bullet_has_damage: true,
        }));
    }

    #[test]
    fn frame0_body_shove_events_are_suppressed_while_real_windup_attacks_pass() {
        let mut horse_bump = mk_ev(0.0, 0.83, 1.2);
        horse_bump.has_weapon_capsule = false;
        let mut halberd_slam = mk_ev(1.17, 1.32, 1.4);
        halberd_slam.has_weapon_capsule = true;

        // Frame-0 mount bump alone -> suppressed (0ms windup cannot be telegraphed)
        assert!(select_active_telegraph_window(&[horse_bump], 0.20, 2.70).is_none());

        // Frame-0 mount bump + later halberd slam in same anim -> skips bump, tracks slam windup!
        let (idx, ev, _prog, phase) =
            select_active_telegraph_window(&[horse_bump, halberd_slam], 0.40, 3.83)
                .expect("should skip frame-0 bump and track halberd slam");
        assert_eq!(idx, 1);
        assert_eq!(ev.start_time, 1.17);
        assert_eq!(phase, TelegraphPhase::Windup);
    }

    #[test]
    fn option_b_ffxiv_threat_gate_filters_light_autos_and_keeps_heavy_aoe_charge_bullet_throw() {
        // 1. Ordinary fast light soldier slash (windup=0.40s, dmg_level=1, super_armor=20, r=2.0m) -> FILTERED
        let mut light_r1 = mk_ev(0.40, 0.52, 0.45);
        light_r1.atk_super_armor = 20.0;
        light_r1.atk_damage_level = 1;
        light_r1.atk_knockback_dist = 0.2;
        assert!(!should_emit_ffxiv_omen(
            &light_r1,
            TelegraphShape::ConeFan {
                inner_radius: 0.0,
                radius: 2.0,
                half_angle_rad: 0.7,
            },
            0.2,
            TelegraphDangerTier::Normal,
            0.40,
        ));

        // 2. Heavy boss halberd slam (windup=0.97s, dmg_level=4, super_armor=60) -> PASSES
        let mut heavy_slam = mk_ev(0.97, 1.15, 0.85);
        heavy_slam.atk_super_armor = 60.0;
        heavy_slam.atk_damage_level = 4;
        assert!(should_emit_ffxiv_omen(
            &heavy_slam,
            TelegraphShape::Circle { radius: 1.5 },
            0.3,
            TelegraphDangerTier::Normal,
            0.97,
        ));

        // 3. Warhorse charge (root_travel=8.0m) -> PASSES
        let charge = mk_ev(2.83, 4.50, 1.2);
        assert!(should_emit_ffxiv_omen(
            &charge,
            TelegraphShape::LineRect {
                half_width: 1.5,
                length: 12.0,
            },
            8.0,
            TelegraphDangerTier::HeavyAoe,
            2.83,
        ));

        // 4. Crossbow bolt (BulletParam) -> PASSES even with short windup
        let mut bolt = mk_ev(0.30, 0.45, 0.15);
        bolt.is_bullet = true;
        bolt.source_kind = TelegraphSourceKind::BulletParam;
        assert!(should_emit_ffxiv_omen(
            &bolt,
            TelegraphShape::LineRect {
                half_width: 0.45,
                length: 15.0,
            },
            0.0,
            TelegraphDangerTier::Normal,
            0.30,
        ));

        // 5. Throw grab -> PASSES
        let mut grab = mk_ev(0.60, 0.80, 1.0);
        grab.is_throw = true;
        grab.source_kind = TelegraphSourceKind::ThrowGrab;
        assert!(should_emit_ffxiv_omen(
            &grab,
            TelegraphShape::Circle { radius: 1.6 },
            0.0,
            TelegraphDangerTier::ThrowGrab,
            0.60,
        ));

        // 6. Ordinary wide mounted Boss halberd cleave (`dl=3, sa=35, ConeFan r=5.2m, root_travel=2.4m`)
        //    -> FILTERED so ordinary auto-attack swings don't spam yellow Omens every 2 seconds!
        let mut mounted_slash = mk_ev(0.85, 1.05, 0.65);
        mounted_slash.has_weapon_capsule = true;
        mounted_slash.atk_super_armor = 35.0;
        mounted_slash.atk_damage_level = 3;
        assert!(!should_emit_ffxiv_omen(
            &mounted_slash,
            TelegraphShape::ConeFan {
                inner_radius: 1.2,
                radius: 5.2,
                half_angle_rad: 55.0f32.to_radians(),
            },
            2.4,
            TelegraphDangerTier::HeavyAoe,
            0.85,
        ));
    }

    #[test]
    fn tangential_short_weapon_slash_stays_cone_fan_not_tilted_line_rect() {
        // Short 0.10s horizontal slash sweeping left-to-right at z=+2.2m (tangential to enemy!)
        let mut slash = Vec::new();
        for k in 0..5 {
            let x = -1.2 + (k as f32) * 0.6;
            slash.push(LocalSweptCapsule {
                p1: Vec3::new(x * 0.5, 1.1, 1.6),
                p2: Vec3::new(x, 1.1, 2.3),
                radius: 0.35,
                sample_idx: k as u8,
                capsule_slot: 0,
            });
        }
        let parts = fit_swept_capsules_to_shapes(&slash, 0.2, Vec3::ZERO, Vec2::ZERO, 0.0, 0.5);
        assert_eq!(parts.len(), 1);
        assert!(
            matches!(parts[0].shape, TelegraphShape::ConeFan { .. }),
            "tangential sword cleave must classify as ConeFan, not tilted LineRect: {:?}",
            parts[0]
        );
    }

    #[test]
    fn short_polearm_overhead_chop_and_mounted_mini_step_never_misclassify_as_line_rect() {
        // 1. Short 0.12s radial halberd overhead chop (2.8m blade capsule, zero lunge):
        //    Previously misclassified as a skinny floating LineRect (r=1.68m, length=3.36m).
        //    Must now produce an intuitive Circle (or ConeFan), NEVER LineRect!
        let mut chop = Vec::new();
        for k in 0..5 {
            let x = -0.25 + (k as f32) * 0.10;
            chop.push(LocalSweptCapsule {
                p1: Vec3::new(x, 1.4, 1.8),
                p2: Vec3::new(x, 0.4, 4.4),
                radius: 0.50,
                sample_idx: k as u8,
                capsule_slot: 0,
            });
        }
        let chop_parts = fit_swept_capsules_to_shapes(
            &chop,
            0.4,
            Vec3::new(0.0, 0.0, 0.4),
            Vec2::ZERO,
            0.0,
            1.2,
        );
        assert_eq!(chop_parts.len(), 1);
        assert!(
            !matches!(chop_parts[0].shape, TelegraphShape::LineRect { .. }),
            "short halberd overhead chop must NOT be a skinny LineRect, got {:?}",
            chop_parts[0]
        );

        // 2. Mounted boss halberd cleave with 2.4m horse mini-step (previously tripped root_travel >= 2.2!):
        //    Must classify as ConeFan (not LineRect)!
        let mut mounted_cleave = Vec::new();
        for k in 0..7 {
            let deg = 65.0 - (k as f32) * (100.0 / 6.0);
            let (s, c) = deg.to_radians().sin_cos();
            let step_z = (k as f32) * (2.4 / 6.0);
            mounted_cleave.push(LocalSweptCapsule {
                p1: Vec3::new(s * 1.4, 1.2, c * 1.4 + step_z),
                p2: Vec3::new(s * 3.8, 1.0, c * 3.8 + step_z),
                radius: 0.55,
                sample_idx: k as u8,
                capsule_slot: 0,
            });
        }
        let cleave_parts = fit_swept_capsules_to_shapes(
            &mounted_cleave,
            2.4,
            Vec3::new(0.0, 0.0, 2.4),
            Vec2::new(0.0, 1.2),
            0.0,
            1.25,
        );
        assert_eq!(cleave_parts.len(), 1);
        assert!(
            matches!(cleave_parts[0].shape, TelegraphShape::ConeFan { .. }),
            "mounted halberd cleave with 2.4m step must classify as ConeFan, not LineRect: {:?}",
            cleave_parts[0]
        );
    }

    #[test]
    fn auxiliary_body_bump_before_main_weapon_attack_is_suppressed_to_prevent_foot_teleport() {
        // Mirrors c3251 anim=3035/3037: short non-weapon horse body-bump (0.67..0.87s, dur=0.20s)
        // followed by main weapon halberd slam (1.15..1.35s, higher damage + weapon capsule).
        let mut body_bump = mk_ev(0.67, 0.87, 1.2);
        body_bump.behavior_judge_id = 905;
        body_bump.ref_param_id = 3251905;
        body_bump.has_weapon_capsule = false;
        body_bump.atk_total_damage = 80;
        body_bump.atk_damage_level = 2;

        let mut main_slam = mk_ev(1.15, 1.35, 1.1);
        main_slam.behavior_judge_id = 430;
        main_slam.ref_param_id = 3251430;
        main_slam.has_weapon_capsule = true;
        main_slam.atk_total_damage = 280;
        main_slam.atk_damage_level = 7;

        let events = [body_bump, main_slam];
        assert!(is_auxiliary_body_bump_window(&events, 0));
        assert!(!is_auxiliary_body_bump_window(&events, 1));

        // Even at t=0.20s (well before bump), selector locks straight onto ev_idx=1 (main_slam) — zero teleport!
        let (idx, ev, _prog, phase) =
            select_active_telegraph_window(&events, 0.20, 3.07).expect("tracks main slam");
        assert_eq!(idx, 1);
        assert_eq!(ev.ref_param_id, 3251430);
        assert_eq!(phase, TelegraphPhase::Windup);

        // Sustained warhorse charge (dur=1.67s >= 0.75s) is NOT an auxiliary bump and MUST stay active!
        let mut charge_body = mk_ev(2.83, 4.50, 1.2);
        charge_body.has_weapon_capsule = false;
        let charge_events = [charge_body, main_slam];
        assert!(!is_auxiliary_body_bump_window(&charge_events, 0));

        // Real boss stomp/shockwave (`r = 2.0m, dl = 5`) before heavy cleave MUST NOT be suppressed!
        let mut heavy_stomp = mk_ev(0.60, 0.82, 2.0);
        heavy_stomp.has_weapon_capsule = false;
        heavy_stomp.atk_total_damage = 140;
        heavy_stomp.atk_damage_level = 5;
        assert!(
            !is_auxiliary_body_bump_window(&[heavy_stomp, main_slam], 0),
            "r=2.0m dl=5 boss stomp-into-cleave combo must never be swallowed as an auxiliary body bump"
        );

        // Zero-damage prop/tree-destruction collider (`dmg=0, dl=0, sa=0, r=1.50m, has_sp_effect=false`,
        // e.g. c3251 ref=3251905) MUST be filtered generically as ZeroDamageHelper, while real attacks,
        // throws, stagger shockwaves, and zero-direct-damage SpEffect status mists (Deathblight/Rot) pass!
        assert!(is_zero_damage_non_player_atk(0, 0, 0, 0.0, 1.50, false));
        assert!(
            !is_zero_damage_non_player_atk(0, 0, 0, 0.0, 1.50, true),
            "zero-damage status-effect mist (sp_effect_id > 0) must NOT be filtered out"
        );
        assert!(!is_zero_damage_non_player_atk(300, 0, 7, 40.0, 1.20, false));
        assert!(!is_zero_damage_non_player_atk(0, 1, 0, 0.0, 1.00, false)); // throw grab
        assert!(!is_zero_damage_non_player_atk(0, 0, 4, 50.0, 1.50, false)); // pure stagger shockwave
    }

    #[test]
    fn distant_pivoted_right_side_lunge_slash_fits_cleanly_in_right_front_zone() {
        // 1. Distant right-side charging uppercut (`root_travel = 6.5m`, right-hand halberd at
        //    `x = +1.8..+2.8, z = 7.5..14.0`, `pivot_xz = (0.0, 10.5)`) -> LineRect shifted cleanly
        //    to the right-front (`offset_right > 1.5, offset_fwd > 8.0`)!
        let mut lunge_uppercut = Vec::new();
        for k in 0..7 {
            let z = 7.5 + (k as f32) * (6.5 / 6.0);
            lunge_uppercut.push(LocalSweptCapsule {
                p1: Vec3::new(1.8, 0.9, z),
                p2: Vec3::new(2.6, 1.4, z + 0.6),
                radius: 0.65,
                sample_idx: k as u8,
                capsule_slot: 0,
            });
        }
        let uppercut_parts = fit_swept_capsules_to_shapes(
            &lunge_uppercut,
            6.5,
            Vec3::new(0.0, 0.0, 6.5),
            Vec2::new(0.0, 10.5),
            0.0,
            1.25,
        );
        assert_eq!(uppercut_parts.len(), 1);
        let up = uppercut_parts[0];
        assert!(
            matches!(up.shape, TelegraphShape::LineRect { .. })
                && up.offset_right > 1.5
                && up.offset_fwd > 8.0,
            "distant right-side charging uppercut must land in right-front (offset_right > 1.5, offset_fwd > 8.0), got {:?}",
            up
        );

        // 2. Compact distant right-side impact slam around `(2.2, 10.8)` with `pivot_xz = (0.0, 10.5)`
        //    -> eccentric Circle directly at `(offset_right > 1.5, offset_fwd > 8.0)`!
        let compact_slam = [LocalSweptCapsule {
            p1: Vec3::new(2.2, 0.5, 10.8),
            p2: Vec3::new(2.3, 0.6, 11.0),
            radius: 1.1,
            sample_idx: 0,
            capsule_slot: 0,
        }];
        let slam_parts = fit_swept_capsules_to_shapes(
            &compact_slam,
            0.4,
            Vec3::new(0.0, 0.0, 0.4),
            Vec2::new(0.0, 10.5),
            0.0,
            1.25,
        );
        assert_eq!(slam_parts.len(), 1);
        let sp = slam_parts[0];
        assert!(
            matches!(sp.shape, TelegraphShape::Circle { .. })
                && sp.offset_right > 1.5
                && sp.offset_fwd > 8.0,
            "compact distant right-side slam must land in right-front, got {:?}",
            sp
        );

        // 3. Distant lunge-and-cleave around pivot_xz = (0.0, 10.5) sweeping right-front arc
        //    (+20 deg .. +90 deg relative to pivot) -> pivoted ConeFan at (0.0, 10.5) pointing right-front!
        let mut lunge_cleave = Vec::new();
        for k in 0..7 {
            let deg = 90.0 - (k as f32) * (70.0 / 6.0);
            let (s, c) = deg.to_radians().sin_cos();
            lunge_cleave.push(LocalSweptCapsule {
                p1: Vec3::new(s * 1.4, 1.0, 10.5 + c * 1.4),
                p2: Vec3::new(s * 3.8, 1.1, 10.5 + c * 3.8),
                radius: 0.55,
                sample_idx: k as u8,
                capsule_slot: 0,
            });
        }
        let fan_parts = fit_swept_capsules_to_shapes(
            &lunge_cleave,
            1.2,
            Vec3::new(0.0, 0.0, 1.2),
            Vec2::new(0.0, 10.5),
            0.0,
            1.25,
        );
        assert_eq!(fan_parts.len(), 1);
        let fp = fan_parts[0];
        match fp.shape {
            TelegraphShape::ConeFan { radius, .. } => {
                assert!((fp.offset_fwd - 10.5).abs() < 0.1, "pivot must sit at z=10.5: {:?}", fp);
                assert!(fp.yaw_offset_rad > 0.5, "fan must aim squarely right-front: {:?}", fp);
                let sector_mid = Vec2::new(fp.offset_right, fp.offset_fwd)
                    + Vec2::new(fp.yaw_offset_rad.sin(), fp.yaw_offset_rad.cos()) * (radius * 0.6);
                assert!(
                    sector_mid.x > 1.0 && sector_mid.y > 10.5,
                    "pivoted ConeFan coverage must land in right-front, got {:?}",
                    sector_mid
                );
            }
            _ => panic!("expected pivoted ConeFan around (0, 10.5), got {:?}", fp),
        }
    }

    #[test]
    fn tae_turn_lock_plan_respects_disable_turning_set_turn_speed_and_reaction_budget() {
        // 1. Fast attack (start=0.50s <= 0.55s) -> stamps IMMEDIATELY at t=0.0!
        let fast = compute_turn_lock_plan(&[], 0.50, 0.70);
        assert_eq!(fast.t_lock_tae, 0.0);
        assert_eq!(fast.t_lock_max, 0.0);

        // 2. Long attack (start=2.00s) with Disable Turning starting at t=0.70s -> t_lock_tae = 0.70s,
        //    full TAE turn window ceiling t_lock_max = 2.00 - 0.38 = 1.62s!
        let dis_events = [TaeTurnEvent {
            start_time: 0.70,
            end_time: 2.30,
            is_disable: true,
            turn_speed_deg_s: 0.0,
        }];
        let p_dis = compute_turn_lock_plan(&dis_events, 2.00, 2.20);
        assert!((p_dis.t_lock_tae - 0.70).abs() < 1e-4);
        assert!((p_dis.t_lock_max - 1.62).abs() < 1e-4);

        // 3. Long attack (start=2.00s) with SetTurnSpeed > 0 running late until 1.80s + overlapping hit window:
        //    t_lock_tae honors TAE turning up to t_lock_max (1.62s) AND in-window tracking widens fan!
        let turn_events = [
            TaeTurnEvent {
                start_time: 0.0,
                end_time: 1.80,
                is_disable: false,
                turn_speed_deg_s: 120.0,
            },
            TaeTurnEvent {
                start_time: 2.00,
                end_time: 2.20,
                is_disable: false,
                turn_speed_deg_s: 90.0,
            },
        ];
        let p_late = compute_turn_lock_plan(&turn_events, 2.00, 2.20);
        assert!((p_late.t_lock_tae - 1.62).abs() < 1e-4);
        assert!(
            (p_late.in_window_turn_rad.to_degrees() - 9.0).abs() < 0.2,
            "expected 9 deg half-widening (90 deg/s * 0.2s * 0.5), got {:.2}",
            p_late.in_window_turn_rad.to_degrees()
        );

        let mut parts = vec![
            FittedTelegraphPart {
                offset_right: 0.0,
                offset_fwd: 0.0,
                yaw_offset_rad: 0.0,
                shape: TelegraphShape::ConeFan {
                    inner_radius: 0.0,
                    radius: 4.0,
                    half_angle_rad: 45.0f32.to_radians(),
                },
            },
            FittedTelegraphPart {
                offset_right: 0.3,
                offset_fwd: 0.4,
                yaw_offset_rad: 0.1,
                shape: TelegraphShape::ConeFan {
                    inner_radius: 0.0,
                    radius: 3.8,
                    half_angle_rad: 40.0f32.to_radians(),
                },
            },
        ];
        deduplicate_overlapping_parts(&mut parts);
        assert_eq!(parts.len(), 1, "concentric ConeFanx2 must deduplicate into 1 crisp fan");
        apply_in_window_turn_widening(&mut parts, p_late.in_window_turn_rad);
        assert!(matches!(
            parts[0].shape,
            TelegraphShape::ConeFan { half_angle_rad, .. }
                if (half_angle_rad.to_degrees() - 54.0).abs() < 0.3
        ));

        // 4. AI distance-braking lunge clamp: 16.5m raw lunge vs player at 9.8m clamps cleanly to ~9.28m!
        let mut lunge_caps = vec![LocalSweptCapsule {
            p1: Vec3::new(0.5, 0.8, 16.0),
            p2: Vec3::new(1.2, 0.9, 18.2),
            radius: 0.8,
            sample_idx: 0,
            capsule_slot: 0,
        }];
        let mut tr = 16.5;
        let mut disp = Vec3::new(0.0, 0.0, 16.5);
        let mut piv = Vec2::new(0.0, 16.5);
        clamp_forward_lunge_samples(&mut lunge_caps, &mut tr, &mut disp, &mut piv, 9.8, 1.5);
        assert!((piv.y - 9.275).abs() < 0.05);
        assert!(lunge_caps[0].p2.z < 11.5 && lunge_caps[0].p1.z > 8.5);
    }

    #[test]
    fn zero_drift_stamp_anchor_holds_windup_until_calm_turn_lock_then_stays_immutable() {
        let mut anchor = TelegraphWorldAnchor::new(3006, 0, Vec3::NEG_Z);

        // 1. Boss actively turning during Windup (t=0.30s < t_lock_tae=0.60s) -> stays UNSTAMPED (0 drift!)
        let (_, _, stamped1) = anchor.update(
            3006,
            0,
            Vec3::new(1.0, 0.0, 0.0),
            Vec3::X,
            0.30,
            0.60,
            1.00,
            TelegraphPhase::Windup,
        );
        assert!(!stamped1);
        assert_eq!(anchor.locked_anim_time(), None);

        // 2. Past t_lock_tae (t=0.62s) but still rotating > 1.5 deg -> waits for yaw settle!
        let (_, _, stamped2) = anchor.update(
            3006,
            0,
            Vec3::new(1.5, 0.0, -0.5),
            Vec3::new(0.8, 0.0, -0.6).normalize(),
            0.62,
            0.60,
            1.00,
            TelegraphPhase::Windup,
        );
        assert!(!stamped2);

        // 3. Two consecutive calm frames (|dyaw| <= 1.5 deg) past t_lock_tae -> STAMPS ONCE!
        let lock_pos = Vec3::new(2.0, 0.0, -1.0);
        let lock_fwd = Vec3::new(0.8, 0.0, -0.6).normalize();
        let (_, _, stamped3a) = anchor.update(
            3006,
            0,
            Vec3::new(1.8, 0.0, -0.8),
            lock_fwd,
            0.64,
            0.60,
            1.00,
            TelegraphPhase::Windup,
        );
        assert!(!stamped3a, "first calm frame must wait for 2nd consecutive calm frame");
        let (p_lock, f_lock, stamped3b) = anchor.update(
            3006,
            0,
            lock_pos,
            lock_fwd,
            0.66,
            0.60,
            1.00,
            TelegraphPhase::Windup,
        );
        assert!(stamped3b, "2nd calm frame past t_lock_tae must stamp immediately!");
        assert_eq!(anchor.locked_anim_time(), Some(0.66));
        assert_eq!(p_lock, lock_pos);
        assert_eq!(f_lock, lock_fwd);

        // 4. Subsequent frames (even if Boss turns 90 deg and moves 5m away!) -> 100% IMMUTABLE!
        let (p_after, f_after, stamped4) = anchor.update(
            3006,
            0,
            Vec3::new(7.0, 0.0, -6.0),
            Vec3::Z,
            2.37,
            0.60,
            1.00,
            TelegraphPhase::ActiveHit,
        );
        assert!(stamped4);
        assert_eq!(anchor.locked_anim_time(), Some(0.66));
        assert_eq!(p_after, lock_pos);
        assert_eq!(f_after, lock_fwd);

        // 5. Fast/zero-turn next attack (t_lock_max == 0.0) -> resets and STAMPS IMMEDIATELY on frame 0!
        let fast_pos = Vec3::new(6.0, 0.0, -5.0);
        let (p_fast, _, stamped5) = anchor.update(
            3013,
            0,
            fast_pos,
            Vec3::Z,
            0.02,
            0.0,
            0.0,
            TelegraphPhase::Windup,
        );
        assert!(stamped5, "zero-turn / fast attack must stamp immediately on frame 0");
        assert_eq!(anchor.locked_anim_time(), Some(0.02));
        assert_eq!(p_fast, fast_pos);
    }

    #[test]
    fn end_to_end_er_left_handed_asymmetric_sweep_charge_circle_and_bullet_match_world_capsules() {
        // Verify full pipeline across multiple ER left-handed world facings (`+right = Y x fwd`):
        // - Facing -Z: right = -X
        // - Facing +X: right = -Z
        // - Oblique facing (0.6, 0, -0.8): right = (-0.8, 0, -0.6)
        let facings = [
            Vec3::NEG_Z,
            Vec3::X,
            Vec3::new(0.6, 0.0, -0.8).normalize(),
        ];
        let excl = EnemyExclusionVolume::default();

        for fwd in facings {
            let right = havok_sweep::er_horizontal_right(fwd);
            let left = -right;
            let enemy_pos = Vec3::new(25.0, 3.0, -14.0);
            // ER physics_model_matrix: +X_model = character LEFT, +Y = Up, +Z_model = -fwd
            let model_world = glam::Mat4::from_cols(
                left.extend(0.0),
                Vec3::Y.extend(0.0),
                (-fwd).extend(0.0),
                enemy_pos.extend(1.0),
            );
            let m2c = havok_sweep::calibrate_model_to_canon(Some(model_world), fwd);

            // 1. Right-biased eccentric shield/halberd slam at ER model (-1.4, 0.5, -2.5)
            //    => true world position is `enemy_pos + right * 1.4 + fwd * 2.5`!
            let slam_m = Vec3::new(-1.4, 0.5, -2.5);
            let slam_true_world = model_world.transform_point3(slam_m);
            let slam_canon = m2c * slam_m;
            let slam_parts = fit_swept_capsules_to_shapes(
                &[LocalSweptCapsule {
                    p1: slam_canon,
                    p2: slam_canon,
                    radius: 2.0,
                    sample_idx: 0,
                    capsule_slot: 0,
                }],
                0.0,
                Vec3::ZERO,
                Vec2::ZERO,
                0.0,
                1.0,
            );
            let slam_rings = materialize_fitted_rings(
                &slam_parts,
                enemy_pos,
                fwd,
                excl,
                TelegraphDangerTier::Normal,
                1.0,
                TelegraphPhase::ActiveHit,
            );
            let slam_err = Vec3::new(
                slam_rings[0].center.x - slam_true_world.x,
                0.0,
                slam_rings[0].center.z - slam_true_world.z,
            )
            .length();
            assert!(
                slam_err < 1e-3,
                "eccentric Circle must land on true ER RIGHT side, err={slam_err:.5}m"
            );
            assert!(
                (slam_rings[0].center - enemy_pos).dot(right) > 1.3,
                "eccentric Circle must sit on +right (Y x fwd), NOT mirrored left!"
            );

            // 2. Asymmetric right-side halberd sweep (from +80 deg right to +10 deg right => center ~ +45 deg right)
            let mut sweep_caps = Vec::new();
            for k in 0..9 {
                let deg = 80.0 - (k as f32) * (70.0 / 8.0);
                let rad = deg.to_radians();
                let (s, c) = rad.sin_cos();
                // True ER model point: -X_model = +right, -Z_model = +fwd
                let p1_m = Vec3::new(-s * 1.6, 1.0, -c * 1.6);
                let p2_m = Vec3::new(-s * 4.2, 1.0, -c * 4.2);
                sweep_caps.push(LocalSweptCapsule {
                    p1: m2c * p1_m,
                    p2: m2c * p2_m,
                    radius: 0.5,
                    sample_idx: k as u8,
                    capsule_slot: 0,
                });
            }
            let fan_parts =
                fit_swept_capsules_to_shapes(&sweep_caps, 0.1, Vec3::ZERO, Vec2::ZERO, 0.0, 1.0);
            let fan_rings = materialize_fitted_rings(
                &fan_parts,
                enemy_pos,
                fwd,
                excl,
                TelegraphDangerTier::Normal,
                0.8,
                TelegraphPhase::Windup,
            );
            let expected_fan_dir = (fwd * 45.0f32.to_radians().cos()
                + right * 45.0f32.to_radians().sin())
            .normalize();
            assert!(
                fan_rings[0].forward.dot(expected_fan_dir) > 0.99,
                "asymmetric ConeFan forward {:?} must match true ER +45deg right {:?}",
                fan_rings[0].forward,
                expected_fan_dir
            );

            // 3. Right-angled charge LineRect (`+25 deg` toward ER right)
            let charge_ang = 25.0f32.to_radians();
            let (cs, cc) = charge_ang.sin_cos();
            let disp_m = Vec3::new(-cs * 8.0, 0.0, -cc * 8.0);
            let disp_c = m2c * disp_m;
            let mut charge_caps = Vec::new();
            for k in 0..5 {
                let u = (k as f32) / 4.0;
                let pm = disp_m * u + Vec3::new(-0.5, 1.0, -1.5);
                let pc = m2c * pm;
                charge_caps.push(LocalSweptCapsule {
                    p1: pc,
                    p2: pc + Vec3::new(0.0, 0.0, 0.5),
                    radius: 0.8,
                    sample_idx: k as u8,
                    capsule_slot: 0,
                });
            }
            let charge_parts = fit_swept_capsules_to_shapes(
                &charge_caps,
                8.0,
                disp_c,
                Vec2::new(disp_c.x * 0.5, disp_c.z * 0.5),
                0.0,
                1.1,
            );
            let charge_rings = materialize_fitted_rings(
                &charge_parts,
                enemy_pos,
                fwd,
                excl,
                TelegraphDangerTier::HeavyAoe,
                0.9,
                TelegraphPhase::Windup,
            );
            let expected_charge_dir = (fwd * cc + right * cs).normalize();
            assert!(
                charge_rings[0].forward.dot(expected_charge_dir) > 0.999,
                "charge LineRect forward {:?} must point along true ER +25deg right {:?}",
                charge_rings[0].forward,
                expected_charge_dir
            );
            assert!(
                (charge_rings[0].center - enemy_pos).dot(right) > 1.5,
                "charge LineRect center must be shifted toward true ER +right!"
            );

            // 4. BulletParam angled right (`shoot_angle_xz_deg = +30`)
            let angled_bolt = BulletKinematics {
                init_velocity: 20.0,
                max_velocity: 20.0,
                life: 0.5,
                hit_radius: 0.3,
                num_shoot: 1,
                shoot_angle_xz_deg: 30,
                ..Default::default()
            };
            let b_parts = solve_bullet_kinematics_shapes(&angled_bolt, 0.5, 1.0, 1.2, 0.5);
            let b_rings = materialize_fitted_rings(
                &b_parts,
                enemy_pos,
                fwd,
                excl,
                TelegraphDangerTier::Normal,
                0.5,
                TelegraphPhase::Windup,
            );
            let expected_b_dir = (fwd * 30.0f32.to_radians().cos()
                + right * 30.0f32.to_radians().sin())
            .normalize();
            assert!(
                b_rings[0].forward.dot(expected_b_dir) > 0.999,
                "BulletParam +30deg must aim along ER +right"
            );
            assert!(
                (b_rings[0].center - enemy_pos).dot(right) > 2.5,
                "BulletParam center must lie along ER +right"
            );
        }
    }
}
