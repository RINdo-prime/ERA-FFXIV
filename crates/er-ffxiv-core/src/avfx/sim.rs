//! Generic data-driven FFXIV AVFX playback simulator & batched geometry builder.
//!
//! Drives `LoadedSkillVfx` (`TMB -> AVFX -> Timeline -> Binder -> Emitter -> Particle/Model`)
//! at FFXIV's native 30fps curve clock:
//! - Attached (`BinderVariety::Point`) effects follow live player position & facing and
//!   smoothly fade out over `ROLL_FADE_DURATION_SEC` (140 ms) when the player rolls.
//! - Detached (`BinderVariety::Linear`) projectile effects snapshot launch position & facing
//!   at release time and travel along a straight world-space trajectory (~13.5 m) unaffected
//!   by subsequent player rotation, movement, or rolling.

use std::collections::HashSet;
use std::sync::Arc;

use glam::{EulerRot, Mat3, Mat4, Quat, Vec3, Vec4};

use crate::avfx::loader::{AvfxAssetStore, DecodedAvfxTexture, LoadedAvfxTrigger, LoadedSkillVfx};
use crate::avfx::parser::{
    AvfxBinder, AvfxBlendMode, AvfxDocument, AvfxEmitter, AvfxParticle, AvfxSimpleParticle,
    AvfxTimelineClip, AvfxUvSet, BinderVariety, ParticleVariety, RotDirBase, TexAlphaCalc,
    TexColorCalc,
};
use crate::avfx::renderer::{
    AvfxDecalDraw, AvfxDrawBatch, AvfxFrameSubmission, AvfxVertex, DecalUvTransform, UvAddressMode,
    MAX_AVFX_VERTICES,
};
use crate::skeleton::{BpidAnchorKind, PlayerSkeletonSnapshot};
use crate::timeline::{ActionTimeline, DEFAULT_ROLL_FADE_SEC, TIMELINE_FPS};

/// Smooth fade-out duration when the player rolls mid-cast (within 100-180 ms spec).
pub const ROLL_FADE_DURATION_SEC: f32 = DEFAULT_ROLL_FADE_SEC;
/// Minimum safe fade duration for `TmLn.Clip::Kill { fade_frames }` (prevents division by zero).
pub(super) const MIN_KILL_FADE_SEC: f32 = 1.0 / TIMELINE_FPS;
/// Default straight-line projectile range in meters (aligned with `hit_profiles.rs` 14.5m + capsule radius).
pub const PROJECTILE_RANGE_METERS: f32 = 15.5;

#[derive(Debug, Clone, Copy, Default)]
pub struct AvfxSimStats {
    pub active_skills: usize,
    pub active_effects: usize,
    pub active_particles: usize,
    pub detached_projectiles: usize,
    pub total_casts: u64,
    pub roll_interrupts: u64,
    pub timeline_sync_hits: u64,
    pub last_synced_anim_id: i32,
    pub last_synced_anim_time: f32,
}

#[derive(Clone)]
struct SimpleSubParticle {
    age_frames: f32,
    life_frames: f32,
    local_pos: Vec3,
    vel: Vec3,
    rot_z: f32,
    rot_vel_z: f32,
    scale_rand: [f32; 2],
    line_len: f32,
    uv_seed: u32,
}

#[derive(Clone, Copy)]
struct TrailSample {
    pos: Vec3,
    side_hint: Vec3,
    /// When `poly.bind_weapon` (`BdWp != 0`) is enabled, stores live `(hilt, tip)` world positions
    /// of the katana so the slash ribbon sweeps directly along the real blade tip!
    weapon_span: Option<(Vec3, Vec3)>,
    age_frames: f32,
}

struct ActiveParticleInstance {
    ptcl_idx: usize,
    /// Envelope age in 30fps frames (wrapped inside `[LpSt, LpEd)` while `hold_cast_loop` is active).
    age_frames: f32,
    /// Monotonic physical age in 30fps frames since spawn (never wrapped; drives `UvSt` & `BvPo=1/2` curves).
    continuous_age_frames: f32,
    life_frames: f32,
    /// Snapshot of emitter local transform if particle does not continuously inherit.
    spawn_pos: Vec3,
    spawn_quat: Quat,
    spawn_scl: Vec3,
    inherit_pos: bool,
    inherit_rot: bool,
    inherit_scl: bool,
    /// Optional `EVT=4/5` emitter spawn offset, orientation & radial/normal injection velocity (`IjS`).
    emit_offset: Vec3,
    emit_rot: Quat,
    emit_vel: Vec3,
    emit_vel_disp: Vec3,
    /// Per-instance quaternion offset from FFXIV `ItPr` `BIAX`/`BIAY`/`BIAZ` (`ordinal * BIA`).
    injection_quat: Quat,
    /// Per-instance signed random factors `[-1, 1]` for FFXIV `AvfxCurve3Axis` `XR/YR/ZR` curves.
    rand_pos: [f32; 3],
    rand_rot: [f32; 3],
    rand_scl: [f32; 3],
    /// Per-instance signed random factors `[-1, 1]` for FFXIV `UvSt` `AvfxCurve2Axis` `XR/YR` curves.
    rand_uv_scl: [f32; 2],
    rand_uv_scr: [f32; 2],
    /// Integrated vertical gravity velocity & displacement from AVFX `Ptcl.Gra` curve (meters).
    gravity_vel_y: f32,
    gravity_disp_y: f32,
    /// For `ParticleVariety::Polyline` (`PrVT=6`): chronological trail history (oldest -> newest).
    trail_samples: Vec<TrailSample>,
    /// For `ParticleVariety::Powder` (`Smpl`): spawned sub-particle cloud.
    sub_particles: Vec<SimpleSubParticle>,
    sub_spawned_total: i32,
    sub_spawn_accum: f32,
    rng_state: u32,
}

const MAX_EMITTERS_PER_EFFECT: usize = 128;
const MAX_EMITTER_CHILD_DEPTH: u8 = 8;
const MAX_ITEM_LIFE_FRAMES: f32 = 240.0;
const MAX_EFFECT_DURATION_SEC: f32 = 8.0;

/// True only for genuine flying caster-origin Linear/Spline projectiles (`s=0`, `BnVr=1|2` with
/// a non-empty `COF` travel curve). Stationary beams with empty `COF` or target-origin (`s=1`)
/// binders are never hijacked as flying projectiles.
#[inline]
fn is_true_projectile_binder(b: &AvfxBinder) -> bool {
    b.source_bind_type == 0
        && matches!(b.variety, BinderVariety::Linear | BinderVariety::Spline)
        && !b.carry_over_factor.keys.is_empty()
}

/// Returns `Some((t_start, t_end, is_link))` for `Linear` projectile/dash/tether binders whose
/// `COF` curve travels `0 -> ~1`:
/// - Ordinary fast bolts/dashes (`<= 6.5` frames, e.g. Verthunder `3f`/`6f`, Corps-a-corps `4f`);
/// - Endpoint-anchored continuous links (`has_linear_link_endpoints`, up to `60.0` frames, e.g.
///   `chn_m7001sp10h.avfx` `16f` Fey Union tether with `Point` anchors on both ends).
#[inline]
fn linear_binder_travel_span(doc: &AvfxDocument, b: &AvfxBinder) -> Option<(f32, f32, bool)> {
    if b.variety != BinderVariety::Linear || b.carry_over_factor.keys.len() < 2 {
        return None;
    }
    let t_start = b.carry_over_factor.keys[0].time;
    let t_end = b
        .carry_over_factor
        .keys
        .iter()
        .find(|k| k.value >= 0.95)
        .map(|k| k.time)?;
    let is_link = has_linear_link_endpoints(doc, b);
    let max_span = if is_link { 60.0 } else { 6.5 };
    if t_end > t_start && (t_end - t_start) <= max_span {
        Some((t_start, t_end, is_link))
    } else {
        None
    }
}

/// A fast linear ribbon with stationary markers at both endpoints is a link.
/// Its first particle spans the two anchors while the binder animates along it.
fn has_linear_link_endpoints(doc: &AvfxDocument, binder: &AvfxBinder) -> bool {
    let Some(goal) = &binder.goal else { return false };
    let has_point = |actor, point_type, point_id| {
        doc.binders.iter().any(|point| {
            point.variety == BinderVariety::Point
                && point.source_bind_type == actor
                && point.source_bind_point_type == point_type
                && point.source_bind_point_id == point_id
        })
    };
    binder.source_bind_type != goal.bind_type
        && binder.source_bind_point_type == 3
        && goal.point_type == 3
        && has_point(binder.source_bind_type, binder.source_bind_point_type, binder.source_bind_point_id)
        && has_point(goal.bind_type, goal.point_type, goal.point_id)
}

struct ActiveEmitterInstance {
    uid: u32,
    emit_idx: usize,
    binder_idx: i32,
    /// Timeline start frame (`TmLn.Item.StTm`) at which this emitter's binder clock begins (`0` for root f=0).
    binder_start_frame: f32,
    depth: u8,
    age_frames: f32,
    /// Monotonic total running frames since emitter spawn (used for `CrI` cadence while `age_frames`
    /// wraps inside `[LpSt, LpEd]` during active cast charging loops).
    loop_elapsed_frames: f32,
    life_frames: f32,
    /// True when spawned from a persistent `EdTm < 0` timeline item with continuous `CrTm <= 0`
    /// particle items (e.g. `ve0001.avfx` ambient shadow mist) so `hold_cast_loop` keeps it alive.
    continuous_persistent: bool,
    parent_uid: Option<u32>,
    follow_parent_pos: bool,
    follow_parent_rot: bool,
    follow_parent_scl: bool,
    follow_parent_col: bool,
    /// Optional radial azimuth angle (radians) for `EVT=4` Cylinder parent orbit (tracks parent `Rad` curve live).
    orbit_angle: Option<f32>,
    /// Optional local offset inside parent emitter frame (e.g. `EVT=4` Cylinder `DivX` + `Rad` orbit or `EVT=3` Sphere).
    orbit_local_offset: Vec3,
    /// Sample on a parent model, transformed before applying the child's orientation.
    model_emit_offset: Vec3,
    /// Parent rotation & scale applied to `orbit_local_offset` + `model_emit_offset` when
    /// `ICbP == 1` (`InfluencePosition`), even if `ICbR == 0` / `ICbS == 0` (e.g. Manafication
    /// `abi_2rp007c0h` `Emit[4]` Sphere & `Emit[1]` Model spiral orbits).
    parent_orbit_quat: Quat,
    parent_orbit_scl: Vec3,
    /// Per-instance quaternion offset from parent `ItEm` `BIAX`/`BIAY`/`BIAZ` (`child_ordinal * BIA`,
    /// e.g. Higanbana 6x130 deg crossed slashes & Tenka Goken 5x72 deg radial pillars).
    child_injection_quat: Quat,
    /// Per-instance signed random seeds `[-1, 1]` for emitter `Pos/Rot/Scl` `XR/YR/ZR` curves
    /// (e.g. LB2 Starstorm `lbk_caster_lv2_0tm` `Emit[0]` meteorite impact dispersion).
    rand_pos: [f32; 3],
    rand_rot: [f32; 3],
    rand_scl: [f32; 3],
    /// Previous world-space center & smoothed flight direction for `RBDT=3` (`MoveDirection`) emitters.
    prev_world_pos: Option<Vec3>,
    move_dir: Option<Vec3>,
    parent_pos: Vec3,
    parent_quat: Quat,
    parent_scl: Vec3,
    parent_col: [f32; 4],
    /// Latest evaluated emitter transform & color in binder-local space (updated in topological parent->child order).
    cached_pos: Vec3,
    cached_quat: Quat,
    cached_scl: Vec3,
    cached_col: [f32; 4],
    spawned_item_counts: Vec<i32>,
    spawned_child_counts: Vec<i32>,
    particles: Vec<ActiveParticleInstance>,
    /// Optional per-emitter smooth wind-down `(elapsed_sec, duration_sec)` triggered when a cast
    /// completes into `Schd.Trgr` (`TmLn[1]`): halts all new spawns/loops, smoothly fades all
    /// existing particles + `Powder` sub-particles to zero over 140ms, and drops the emitter cleanly.
    wind_down: Option<(f32, f32)>,
}

struct ActiveAvfxEffect {
    effect_path: String,
    doc: Arc<AvfxDocument>,
    /// Unified 30fps action timeline & roll fade-out clock (`W02a` Gate a).
    timeline: ActionTimeline,
    /// Delay (seconds) between parent skill start and this TMB trigger firing (`W02b` external sync offset).
    spawn_offset_sec: f32,
    /// When synced from external `anim_time` on this frame, holds the exact 30fps frame delta to avoid double-stepping.
    synced_dt_frames: Option<f32>,
    /// True when this trigger belongs to TMB Target actor (`actor_type == 2`).
    is_target_effect: bool,
    native_spell: bool,
    weapon_bind_point: i16,
    target_ground: Option<Vec3>,
    /// Scale multiplier applied to `bind_point_height_offset` for tall/short locked targets.
    target_height_scale: f32,
    /// World-space caster origin snapshot taken at spawn time (for self-cast vs distinct-target orientation).
    caster_origin: Vec3,
    /// World-space anchor snapshot taken at spawn time (authoritative for detached/target effects).
    launch_origin: Vec3,
    launch_forward: Vec3,
    launch_skeleton: PlayerSkeletonSnapshot,
    /// Latched live skeleton captured during `BnVr=2` (Spline) hover (`COF <= 0.015`, e.g. `7517`
    /// hover & `7519` `+1.5m` jump) so flight launch (`COF > 0.015`) departs from the airborne
    /// hover pose rather than teleporting back to stale `f=0` ground coordinates.
    spline_launch_skeleton: Option<PlayerSkeletonSnapshot>,
    projectile_range: f32,
    /// Exact 3D target torso destination for detached projectiles (`Enpi`) so slopes/short enemies never overshoot!
    projectile_goal_pos: Option<Vec3>,
    /// Additional TMB transform from `C012`.
    tmb_scale: Vec3,
    revision_scale: Vec3,
    tmb_pos: Vec3,
    tmb_rot: Quat,
    /// Timeline start offset normalized so main visual starts immediately without dead frames.
    timeline_time_bias: f32,
    /// Optional `[min_start_frame, max_start_frame]` filter for multi-hit `t0t` cluster partitioning
    /// so Hit 1 plays only Hit 1's impact emitters and Hit 2 plays only Hit 2's finisher emitters.
    timeline_start_window: Option<(f32, f32)>,
    /// When true (after `complete_skill_casts` fires `Schd.Trgr`), suppresses base `Schd.Item`
    /// timelines (`TmLn[0]`) so looping cast hand-glow emitters cannot spawn after draw begins.
    suppress_scheduled_timelines: bool,
    /// When true (active cast-charging VFX such as LB1/2/3 or Iaijutsu), honors `AvfxEmitter`
    /// `LpSt`/`LpEd` loop windows continuously until `complete_skill_casts` or `cancel_skill_casts`.
    hold_cast_loop: bool,
    /// When true (persistent ground-placed fields spawned via `trigger_ground_field_skill`),
    /// anchors all binders/decals strictly to `launch_origin` / `launch_skeleton` instead of
    /// following the live player skeleton and ignores `notify_player_roll()`.
    world_locked_field: bool,
    /// When true, this effect is immune to player dodge roll fade-out (companion-owned VFX,
    /// persistent links, and long-duration player status loops).
    roll_immune: bool,
    /// When true, this effect tracks the live companion skeleton via `override_source_skeleton`.
    companion_source_bound: bool,
    /// Optional dynamic source skeleton (e.g. live 3D companion bones) overriding `live_skel`.
    override_source_skeleton: Option<PlayerSkeletonSnapshot>,
    /// When true, two-ended `Linear` and `BPT=1` binders evaluate live moving source & goal
    /// anchors on every frame (instead of freezing `launch_skeleton` at spawn time).
    dynamic_endpoints: bool,
    /// Upper lifetime cap in seconds (defaults to `MAX_EFFECT_DURATION_SEC`, extended for persistent ground fields).
    max_duration_sec: f32,
    /// Event-triggered timelines (`Schd.Trgr`) activated dynamically (e.g. cast completion
    /// triggering `mgc_2kt001c1t` `TmLn[1]` expanding frost/moon decals or `TRG` clips).
    extra_triggered_timelines: Vec<(usize, f32)>,
    /// True once a `TmLn.Clip::End` item has fired on this effect.
    ended_by_clip: bool,
    timeline_item_spawned: Vec<(usize, usize)>,
    next_emitter_uid: u32,
    emitters: Vec<ActiveEmitterInstance>,
    /// Last computed world position of this effect's primary binder (useful for telemetry & unit tests).
    last_world_pos: Vec3,
}

/// Return the `(timeline_idx, sched_start_frame)` pairs enabled by `doc.schedulers` (`Schd`).
/// Honors FFXIV's scheduler gating (e.g. `mgc_2kt001c1t` `Schd[0]` enables only `TmLn[0]` ice frost
/// rings and intentionally leaves `TmLn[1]` moon decal unscheduled). Falls back to all timelines
/// when no scheduler items are present.
fn scheduled_timelines(doc: &AvfxDocument) -> Vec<(usize, f32)> {
    let mut out = Vec::new();
    for sch in &doc.schedulers {
        for it in &sch.items {
            if it.enabled && it.timeline_idx >= 0 {
                let idx = it.timeline_idx as usize;
                if idx < doc.timelines.len() {
                    out.push((idx, it.start_time.max(0) as f32));
                }
            }
        }
    }
    if out.is_empty() {
        for idx in 0..doc.timelines.len() {
            out.push((idx, 0.0));
        }
    }
    out
}

struct PendingTrigger {
    trigger: LoadedAvfxTrigger,
    fire_at_frame: f32,
    fired: bool,
    is_projectile_skill: bool,
    launch_origin: Vec3,
    launch_forward: Vec3,
    launch_skeleton: PlayerSkeletonSnapshot,
    projectile_range: f32,
    projectile_goal_pos: Option<Vec3>,
    target_world_pos: Option<Vec3>,
    target_height_scale: f32,
}

struct ActiveSkillCast {
    /// Only self-local transition bursts use the file's revision scale. World fields,
    /// target-sized hits and ordinary combat casts keep their existing sizing contracts.
    local_transition: Option<LocalTransition>,
    /// Unified 30fps action timeline driving TMB trigger dispatch (`W02a` Gate a).
    timeline: ActionTimeline,
    /// True if `sync_external_anim` already updated `timeline` on this frame (avoid double-stepping in `update`).
    synced_this_frame: bool,
    /// True while waiting (~10 frames) for `anim_bridge` HKB transition to start the real `.hkx` clip.
    awaiting_external_anim: bool,
    follow_external_anim: bool,
    /// Safety elapsed timer (seconds) while `awaiting_external_anim` is true (auto-releases after 0.6s).
    awaiting_elapsed_sec: f32,
    /// When true, preserves exact FFXIV raw `.tmb` `trigger.time` & raw `.avfx` `StTm` for `.hkx` lockstep.
    preserve_raw_tmb_timing: bool,
    /// When true (cast-charging VFX), keeps `LpSt`/`LpEd` emitters looping across full cast duration.
    hold_cast_loop: bool,
    /// When true (persistent ground fields), preserves the placed world-ground snapshot across
    /// player movement and ignores player roll interrupts.
    world_locked_field: bool,
    /// Optional uniform scale multiplier applied to persistent ground-field effects (e.g. Action `EffectRange`).
    field_scale: f32,
    roll_immune: bool,
    companion_source_bound: bool,
    override_source_skeleton: Option<PlayerSkeletonSnapshot>,
    dynamic_endpoints: bool,
    max_duration_sec: f32,
    /// A utility action with a committed target (for example, a self-heal or debuff).
    timed_target: bool,
    fixed_ground_heading: bool,
    pending_triggers: Vec<PendingTrigger>,
}

struct LocalTransition {
    tmb_path: String,
    colors: Vec<super::tmb::CasterColor>,
    peak: Option<(f32, f32)>,
}

impl LocalTransition {
    fn new(skill: &LoadedSkillVfx) -> Self {
        let colors = skill.tmb.caster_colors.clone();
        let peak = colors.iter().map(|c| {
            let gain = c.to[0].max(c.to[1]).max(c.to[2]) - 1.0;
            (c.start as f32 + c.duration as f32, gain)
        }).filter(|(_, gain)| *gain > 0.0).max_by(|a, b| a.1.total_cmp(&b.1));
        Self { tmb_path: skill.tmb_path.clone(), colors, peak }
    }

    fn light(&self, frame: f32) -> Option<[f32; 4]> {
        let (_, peak) = self.peak?;
        let mut rgba = self.colors.iter().find_map(|c| c.sample(frame))?;
        // ER's opaque character material isn't ours. Convert only the positive
        // multiplier above neutral into a depth-clipped additive SDR contribution.
        for v in &mut rgba[..3] {
            *v = ((*v - 1.0) / peak).clamp(0.0, 1.0);
        }
        (rgba[3] > 0.0 && rgba[..3].iter().any(|v| *v > 0.004)).then_some(rgba)
    }
}

/// Deterministic fast PRNG for reproducible simple particle bursts.
#[inline]
fn next_rand_01(state: &mut u32) -> f32 {
    let mut x = *state;
    if x == 0 {
        x = 0x9E37_79B9;
    }
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    (x as f32) / (u32::MAX as f32)
}

#[inline]
fn next_rand_signed(state: &mut u32) -> f32 {
    next_rand_01(state) * 2.0 - 1.0
}

/// Map FFXIV `BPID` (bind point ID) generically to an Elden Ring character body height offset (meters),
/// matching `eid_c0101b0001.eid` + `skl_c0101b0001.sklb`.
fn bind_point_height_offset(bpid: i32) -> f32 {
    match bpid {
        0 => 0.08,
        1..=5 | 25 | 26 | 27 | 43 | 44 => 1.55,
        6 | 7 => 1.38,
        8 | 9 => 1.14,
        10 | 11 => 0.24,
        16 => 1.28,
        29 | 30 => 1.045,
        32 | 33 => 1.15,
        34 | 35 => 0.10,
        42 => 1.765,
        12..=40 => 1.15,
        _ => 1.10,
    }
}

/// Build an FFXIV-local -> Elden Ring world basis matrix at `(pos, fwd)`.
///
/// FFXIV AVFX local space is right-handed (`+X = character LEFT`, `+Y = UP`, `+Z = FORWARD`),
/// while Elden Ring world space is left-handed (`up.cross(fwd) = +right = screen RIGHT`).
/// Mapping FFXIV `+X` onto `-right` (`fwd.cross(up)`) avoids left-right horizontal mirroring.
fn basis_from_pos_fwd(pos: Vec3, fwd: Vec3) -> Mat4 {
    let f = Vec3::new(fwd.x, 0.0, fwd.z).normalize_or_zero();
    let f = if f.length_squared() < 1e-4 { Vec3::Z } else { f };
    let up = Vec3::Y;
    let ffxiv_left = f.cross(up).normalize();
    Mat4::from_cols(
        Vec4::new(ffxiv_left.x, ffxiv_left.y, ffxiv_left.z, 0.0),
        Vec4::new(up.x, up.y, up.z, 0.0),
        Vec4::new(f.x, f.y, f.z, 0.0),
        Vec4::new(pos.x, pos.y, pos.z, 1.0),
    )
}

/// Build a full 3D pitched FFXIV-local -> Elden Ring world basis along arbitrary 3D unit `dir`,
/// preserving `left_hint` when `dir` is nearly vertical (`|dir.y| > 0.96`) so vertical spline
/// tangents never suffer a 90° roll jump that collapses symmetric left/right emitters.
fn basis_from_pos_dir3d_with_left(pos: Vec3, dir: Vec3, left_hint: Option<Vec3>) -> Mat4 {
    let f = dir.normalize_or_zero();
    let f = if f.length_squared() < 1e-4 { Vec3::Z } else { f };
    let ffxiv_left = if f.y.abs() > 0.96 {
        left_hint
            .and_then(|lh| (lh - f * lh.dot(f)).try_normalize())
            .unwrap_or_else(|| f.cross(Vec3::X).normalize())
    } else {
        f.cross(Vec3::Y).normalize()
    };
    let up = ffxiv_left.cross(f).normalize();
    Mat4::from_cols(
        Vec4::new(ffxiv_left.x, ffxiv_left.y, ffxiv_left.z, 0.0),
        Vec4::new(up.x, up.y, up.z, 0.0),
        Vec4::new(f.x, f.y, f.z, 0.0),
        Vec4::new(pos.x, pos.y, pos.z, 1.0),
    )
}

/// Build a full 3D pitched FFXIV-local -> Elden Ring world basis along arbitrary 3D unit `dir`
/// (used by detached `Enpi` projectiles so uphill/downhill shots align accurately with the target).
fn basis_from_pos_dir3d(pos: Vec3, dir: Vec3) -> Mat4 {
    basis_from_pos_dir3d_with_left(pos, dir, None)
}

/// Build an FFXIV-local -> Elden Ring world billboard frame with unified `det == -1.0` reflection
/// matching `basis_from_pos_fwd` & `basis_from_pos_dir3d`:
/// - `col_x`: screen-right (or blade-orthogonal right)
/// - `col_y`: screen-up / world-up / blade-up
/// - `col_z = col_y.cross(col_x)` (points TOWARD the viewer, so `(col_x x col_y) . col_z == -1.0`)
///
/// Keeping `det == -1.0` across ALL FFXIV->ER world frames guarantees that right-handed FFXIV
/// quaternions (`avfx_euler_quat`) never mirror or invert Z-rotations on billboards!
fn ffxiv_billboard_basis(
    kind: RotDirBase,
    pos: Vec3,
    cam_right: Vec3,
    cam_up: Vec3,
    local_y_opt: Option<Vec3>,
) -> Mat4 {
    let cr = cam_right.normalize_or_zero();
    let cr = if cr.length_squared() < 1e-4 { Vec3::X } else { cr };
    let cu = cam_up.normalize_or_zero();
    let cu = if cu.length_squared() < 1e-4 { Vec3::Y } else { cu };

    let (bx, by) = match kind {
        RotDirBase::BillboardCamera => (cr, cu),
        RotDirBase::BillboardY => {
            let hx = Vec3::new(cr.x, 0.0, cr.z).normalize_or_zero();
            let hx = if hx.length_squared() < 1e-4 { Vec3::X } else { hx };
            (hx, Vec3::Y)
        }
        RotDirBase::BillboardLocalY => {
            let ly = local_y_opt
                .map(|v| v.normalize_or_zero())
                .filter(|v| v.length_squared() > 1e-4)
                .unwrap_or(Vec3::Y);
            // `to_cam = cu.cross(cr)` points toward viewer in ER's LH world (`det(cr, cu, cam_fwd) = +1`).
            let to_cam = cu.cross(cr).normalize_or_zero();
            let mut rx = to_cam.cross(ly).normalize_or_zero();
            if rx.length_squared() < 1e-4 {
                rx = (cr - ly * cr.dot(ly)).normalize_or_zero();
                if rx.length_squared() < 1e-4 {
                    rx = Vec3::X;
                }
            }
            (rx, ly)
        }
        RotDirBase::Local(_) => (cr, cu),
    };
    let bz = by.cross(bx).normalize_or_zero();
    let bz = if bz.length_squared() < 1e-4 { Vec3::NEG_Z } else { bz };
    Mat4::from_cols(
        bx.extend(0.0),
        by.extend(0.0),
        bz.extend(0.0),
        pos.extend(1.0),
    )
}

/// Convert FFXIV AVFX Euler angles (radians) & `ROT`/`RoOT` order into a `glam` column-vector quaternion.
///
/// FFXIV uses DirectX row-vector convention (`v * R1 * R2 * R3`), which applies `R1` first and `R3` last.
/// In `glam`'s column-vector convention (`Q_A * Q_B * Q_C * v`), `Q_C` is applied first and `Q_A` last,
/// so the exact equivalent multiplies the same single-axis rotations in reversed order:
/// - `0 (XYZ)` -> `R_z * R_y * R_x` (`EulerRot::ZYX`)
/// - `1 (YZX)` -> `R_x * R_z * R_y` (`EulerRot::XZY`)
/// - `2 (ZXY)` -> `R_y * R_x * R_z` (`EulerRot::YXZ`)
/// - `3 (XZY)` -> `R_y * R_z * R_x` (`EulerRot::YZX`)
/// - `4 (YXZ)` -> `R_z * R_x * R_y` (`EulerRot::ZXY`)
/// - `5 (ZYX)` -> `R_x * R_y * R_z` (`EulerRot::XYZ`)
fn avfx_euler_quat(rot_rad: Vec3, rot_order: i32) -> Quat {
    match rot_order {
        0 => Quat::from_euler(EulerRot::ZYX, rot_rad.z, rot_rad.y, rot_rad.x),
        1 => Quat::from_euler(EulerRot::XZY, rot_rad.x, rot_rad.z, rot_rad.y),
        2 => Quat::from_euler(EulerRot::YXZ, rot_rad.y, rot_rad.x, rot_rad.z),
        3 => Quat::from_euler(EulerRot::YZX, rot_rad.y, rot_rad.z, rot_rad.x),
        4 => Quat::from_euler(EulerRot::ZXY, rot_rad.z, rot_rad.x, rot_rad.y),
        5 => Quat::from_euler(EulerRot::XYZ, rot_rad.x, rot_rad.y, rot_rad.z),
        _ => Quat::from_euler(EulerRot::ZXY, rot_rad.z, rot_rad.x, rot_rad.y),
    }
}

fn model_emit_sample(doc: &AvfxDocument, model_idx: i32, ordinal: usize, local_direction: i32) -> (Vec3, Quat, Vec3) {
    if let Some(model) = doc.models.get(model_idx as usize).filter(|m| !m.emit_points.is_empty()) {
        let index = ordinal % model.emit_points.len();
        let normal = model
            .emit_normals
            .get(index)
            .map(|n| Vec3::from(*n).normalize_or_zero())
            .filter(|n| n.length_squared() > 1e-4)
            .unwrap_or(Vec3::Y);
        let rotation = if local_direction != 0 {
            rot_z_to_dir(normal)
        } else {
            Quat::IDENTITY
        };
        (Vec3::from(model.emit_points[index]), rotation, normal)
    } else {
        (Vec3::ZERO, Quat::IDENTITY, Vec3::Y)
    }
}

/// Align unit `dir` onto local `+Z` (used for `EVT=5` Model emitter `ItEm` `LoDr != 0` child `Pos` offset
/// so `VEmt.normal = (0,1,0)` maps child local `+Y` offset along the horizontal `+Z` tunnel axis).
fn rot_dir_to_z(dir: Vec3) -> Quat {
    let n = dir.normalize_or_zero();
    if n.length_squared() < 1e-6 {
        return Quat::IDENTITY;
    }
    let dot = n.dot(Vec3::Z);
    if dot > 0.9999 {
        Quat::IDENTITY
    } else if dot < -0.9999 {
        Quat::from_rotation_y(std::f32::consts::PI)
    } else {
        Quat::from_rotation_arc(n, Vec3::Z)
    }
}

/// Sample `VEmt` emission point & orientation for `EVT=5` Model `ItEm` child emitters.
/// When `LoDr != 0`, aligns `VEmt.normal` onto local `+Z` (`rot_dir_to_z`) so child `+Y`
/// (e.g. `EVT=4` cylinder axis or `Pos.Y` offset) aligns along the `+Z` emission axis.
fn model_emit_sample_child_emitter(
    doc: &AvfxDocument,
    model_idx: i32,
    ordinal: usize,
    local_direction: i32,
) -> (Vec3, Quat) {
    if let Some(model) = doc.models.get(model_idx as usize).filter(|m| !m.emit_points.is_empty()) {
        let index = ordinal % model.emit_points.len();
        let rotation = if local_direction != 0 {
            model
                .emit_normals
                .get(index)
                .map_or(Quat::IDENTITY, |normal| rot_dir_to_z(Vec3::from(*normal)))
        } else {
            Quat::IDENTITY
        };
        (Vec3::from(model.emit_points[index]), rotation)
    } else {
        (Vec3::ZERO, Quat::IDENTITY)
    }
}

/// Project parent world-up onto the camera screen plane `(cam_right, cam_up)` so `RBDT=6`
/// camera-billboard models preserve authentic image-plane roll at ALL horizontal camera angles.
/// When the parent emitter itself is a `BillboardCamera` yaw-flipped 180° (`parent_z` opposes
/// `to_cam`, e.g. Zwerchhau `Emit[1]` `Rot=(0, π, +π/4)`), mirror the horizontal projection so
/// positive `Rot.Z` stays counter-clockwise `/` (bottom-left to top-right).
fn camera_billboard_roll_screen(
    parent_world_mat: Mat4,
    cam_right: Vec3,
    cam_up: Vec3,
    parent_is_cam_billboard: bool,
) -> Quat {
    let up = parent_world_mat.y_axis.truncate().normalize_or_zero();
    if up.length_squared() < 1e-6 {
        return Quat::IDENTITY;
    }
    let mut u_r = up.dot(cam_right);
    let u_u = up.dot(cam_up);
    if parent_is_cam_billboard {
        let to_cam = cam_up.cross(cam_right);
        if parent_world_mat.z_axis.truncate().dot(to_cam) < 0.0 {
            u_r = -u_r;
        }
    }
    if u_r * u_r + u_u * u_u > 1e-6 {
        Quat::from_rotation_z((-u_r).atan2(u_u))
    } else {
        Quat::IDENTITY
    }
}

/// Apply FFXIV AVFX `CCOT` (`CoordComputeOrder`: 0=SRT, 1=STR, 2=RTS, 3=TRS, 4=TSR, 5=RST)
/// to a local `(pos, quat, scl)` transform and return the resulting local origin offset.
///
/// FFXIV uses DirectX row-vector order (`v * A * B * C` == column-vector `C * B * A * v`):
/// - `0 (SRT)` / `5 (RST)`: translate last -> origin sits at `pos` (e.g. `7526` Verholy `E[1]` `Pos.Y=30->0, Scl=4.5, Rot.X=1.57`)
/// - `1 (STR)`: rotate after translate -> origin sits at `quat * pos`
/// - `2 (RTS)`: scale after translate (verified on `7517` Fleche `P[0/1]` `Pos.Z=1.5, Scl=1.5, E[0].Scl=1.5`: hilt at `+0.69m`, tip at `+3.31m` outward!) -> origin sits at `scl * pos`
/// - `3 (TRS)`: rotate then scale after translate -> origin sits at `scl * (quat * pos)`
/// - `4 (TSR)`: translate, then scale, then rotate (e.g. Tendo Setsugekka cast 3 katanas at `pos=(0,0,1.35)` rotated `0/120/240 deg`!) -> origin sits at `quat * (scl * pos)`
#[inline]
fn avfx_local_ccot_pos(pos: Vec3, quat: Quat, scl: Vec3, ccot: i32) -> Vec3 {
    match ccot {
        1 => quat * pos,
        2 => scl * pos,
        3 => scl * (quat * pos),
        4 => quat * (scl * pos),
        _ => pos,
    }
}

/// Build the exact column-vector local 4x4 matrix matching FFXIV AVFX `CCOT` (`0..=5`).
#[inline]
fn avfx_local_ccot_mat(pos: Vec3, quat: Quat, scl: Vec3, ccot: i32) -> Mat4 {
    let t = Mat4::from_translation(pos);
    let r = Mat4::from_quat(quat);
    let s = Mat4::from_scale(scl);
    match ccot {
        1 => r * t * s,
        2 => s * t * r,
        3 => s * r * t,
        4 => r * s * t,
        5 => t * s * r,
        _ => t * r * s,
    }
}

/// Align local `+Z` axis onto unit direction `dir` (used for `EVT=5` Model emitter `ItPr` `VEmt` `LoDr != 0`).
fn rot_z_to_dir(dir: Vec3) -> Quat {
    let n = dir.normalize_or_zero();
    if n.length_squared() < 1e-4 {
        return Quat::IDENTITY;
    }
    let dot = Vec3::Z.dot(n);
    if dot > 0.9999 {
        Quat::IDENTITY
    } else if dot < -0.9999 {
        Quat::from_rotation_y(std::f32::consts::PI)
    } else {
        Quat::from_rotation_arc(Vec3::Z, n)
    }
}

fn transform_uv_dual_clock_with_rand(
    raw_uv: [f32; 2],
    uv_set: Option<&AvfxUvSet>,
    envelope_frame: f32,
    continuous_frame: f32,
    rand_scl: [f32; 2],
    rand_scr: [f32; 2],
) -> [f32; 2] {
    if let Some(set) = uv_set {
        let scl = set.scale.evaluate_dual_clock_with_rand(
            envelope_frame,
            continuous_frame,
            [1.0, 1.0],
            rand_scl,
        );
        let scr = set.scroll.evaluate_dual_clock_with_rand(
            envelope_frame,
            continuous_frame,
            [0.0, 0.0],
            rand_scr,
        );
        let rot = set
            .rot
            .evaluate_dual_clock(envelope_frame, continuous_frame, 0.0);
        // Verified against CN FFXIV textures (`line_kiseki4t`, `uv_line_y1t`, `chane14h`,
        // `uv_elc512ch`): FFXIV `UvSt` rotates centered UVs (`uv - 0.5`) FIRST, then scales
        // around `(0.5, 0.5)`, then adds `Scr + 0.5`.
        let (rx, ry) = if rot.abs() > 1e-5 {
            let (s, c) = rot.sin_cos();
            (raw_uv[0] * c - raw_uv[1] * s, raw_uv[0] * s + raw_uv[1] * c)
        } else {
            (raw_uv[0], raw_uv[1])
        };
        [rx * scl[0] + scr[0] + 0.5, ry * scl[1] + scr[1] + 0.5]
    } else {
        [raw_uv[0] + 0.5, raw_uv[1] + 0.5]
    }
}

#[allow(dead_code)]
fn transform_uv_with_rand(
    raw_uv: [f32; 2],
    uv_set: Option<&AvfxUvSet>,
    frame: f32,
    rand_scl: [f32; 2],
    rand_scr: [f32; 2],
) -> [f32; 2] {
    transform_uv_dual_clock_with_rand(raw_uv, uv_set, frame, frame, rand_scl, rand_scr)
}

#[allow(dead_code)]
fn transform_uv(raw_uv: [f32; 2], uv_set: Option<&AvfxUvSet>, frame: f32) -> [f32; 2] {
    transform_uv_dual_clock_with_rand(raw_uv, uv_set, frame, frame, [0.0; 2], [0.0; 2])
}

/// Packed channel mode signifying a complete no-op (`TCCT=5 None` + `TCAT=3 None`).
pub(crate) const TEX_CHANNEL_NOOP: u8 = (5 << 2) | 3;

/// Pack VFXEditor-verified FFXIV `TCCT` (`0=Mul, 1=Add, 2=Sub, 3=Max, 4=Min, 5=None`) and
/// `TCAT` (`0=Mul, 1=Max, 2=Min, 3=None`) into `(color_op << 2) | alpha_op` consumed by
/// `apply_channel` in `renderer.rs`.
#[inline]
pub(crate) fn encode_tex_channel_mode(color_calc: TexColorCalc, alpha_calc: TexAlphaCalc) -> u8 {
    (color_calc.as_u8() << 2) | alpha_calc.as_u8()
}

fn eval_simple_color(smpl: &AvfxSimpleParticle, age: f32, life: f32) -> [f32; 4] {
    let f = if smpl.frames[3] > 0.0 {
        (age / life.max(1.0)) * smpl.frames[3]
    } else {
        age
    };
    for i in 0..3 {
        let t0 = smpl.frames[i];
        let t1 = smpl.frames[i + 1];
        if f <= t1 || i == 2 {
            let span = (t1 - t0).max(1e-4);
            let u = ((f - t0) / span).clamp(0.0, 1.0);
            let c0 = smpl.colors[i];
            let c1 = smpl.colors[i + 1];
            return [
                c0[0] + (c1[0] - c0[0]) * u,
                c0[1] + (c1[1] - c0[1]) * u,
                c0[2] + (c1[2] - c0[2]) * u,
                c0[3] + (c1[3] - c0[3]) * u,
            ];
        }
    }
    smpl.colors[3]
}

fn eval_particle_tex1_path(doc: &AvfxDocument, pt: &AvfxParticle, age_frames: f32) -> Option<String> {
    if !pt.tc1.enabled || pt.tc1.tex_indices.is_empty() {
        return None;
    }
    let list_idx = if pt.tc1.tex_indices.len() > 1 && !pt.tc1.tex_n.keys.is_empty() {
        let raw = pt.tc1.tex_n.evaluate(age_frames, 0.0).round() as isize;
        raw.clamp(0, (pt.tc1.tex_indices.len() - 1) as isize) as usize
    } else {
        0
    };
    let idx = pt.tc1.tex_indices[list_idx] as usize;
    doc.textures.get(idx).cloned()
}

fn eval_particle_tex2_path(doc: &AvfxDocument, pt: &AvfxParticle) -> Option<String> {
    if !pt.tc2.enabled || pt.tc2.tex_idx < 0 {
        return None;
    }
    doc.textures.get(pt.tc2.tex_idx as usize).cloned()
}

fn eval_particle_tex3_path(doc: &AvfxDocument, pt: &AvfxParticle) -> Option<String> {
    if !pt.tc3.enabled || pt.tc3.tex_idx < 0 {
        return None;
    }
    doc.textures.get(pt.tc3.tex_idx as usize).cloned()
}

fn eval_particle_tex4_path(doc: &AvfxDocument, pt: &AvfxParticle) -> Option<String> {
    if !pt.tc4.enabled || pt.tc4.tex_idx < 0 {
        return None;
    }
    doc.textures.get(pt.tc4.tex_idx as usize).cloned()
}

fn eval_particle_td_path(doc: &AvfxDocument, pt: &AvfxParticle) -> Option<String> {
    if !pt.td.enabled || pt.td.tex_idx < 0 {
        return None;
    }
    doc.textures.get(pt.td.tex_idx as usize).cloned()
}

fn eval_decal_uv_xform_dual_clock(
    uv_set: Option<&AvfxUvSet>,
    envelope_frame: f32,
    continuous_frame: f32,
) -> DecalUvTransform {
    if let Some(set) = uv_set {
        DecalUvTransform {
            scale: set
                .scale
                .evaluate_dual_clock(envelope_frame, continuous_frame, [1.0, 1.0]),
            scroll: set
                .scroll
                .evaluate_dual_clock(envelope_frame, continuous_frame, [0.0, 0.0]),
            rot_rad: set
                .rot
                .evaluate_dual_clock(envelope_frame, continuous_frame, 0.0),
        }
    } else {
        DecalUvTransform::IDENTITY
    }
}

#[allow(dead_code)]
fn eval_decal_uv_xform(uv_set: Option<&AvfxUvSet>, frame: f32) -> DecalUvTransform {
    eval_decal_uv_xform_dual_clock(uv_set, frame, frame)
}

/// Deterministic unit direction on a sphere for `EVT=3` Sphere emitters (`DivX` x `DivY`).
fn sphere_sample_dir(ordinal: usize, div_x: u32, div_y: u32) -> Vec3 {
    let total = (div_x.max(1) * div_y.max(1)).max(4) as usize;
    let i = ordinal % total;
    // Golden-angle Fibonacci distribution gives clean 3D spread even for small DivX*DivY (e.g. 3x2 = 6).
    let y = 1.0 - (2.0 * (i as f32 + 0.5)) / (total as f32);
    let r = (1.0 - y * y).max(0.0).sqrt();
    let theta = (i as f32) * 2.399_963_2; // golden angle (~137.5 deg)
    let (s, c) = theta.sin_cos();
    Vec3::new(c * r, y, s * r)
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct BatchKey {
    sort_order: u8,
    draw_priority: i32,
    blend_mode: AvfxBlendMode,
    tex1_path: Option<String>,
    tex2_path: Option<String>,
    tex3_path: Option<String>,
    tex4_path: Option<String>,
    td_path: Option<String>,
    c2a_1: bool,
    c2a_2: bool,
    c2a_3: bool,
    c2a_4: bool,
    tc1_color_none: bool,
    tc1_alpha_none: bool,
    uv1_mode: UvAddressMode,
    uv2_mode: UvAddressMode,
    uv3_mode: UvAddressMode,
    uv4_mode: UvAddressMode,
    td_mode: UvAddressMode,
    tc2_ch_mode: u8,
    tc3_ch_mode: u8,
    tc4_ch_mode: u8,
    td_power_q: i16,
    td_affect_mask: u8,
    td_uv1_inv_q: [u16; 2],
    td_uv2_inv_q: [u16; 2],
    soft_particle: bool,
}

fn blend_sort_order(mode: AvfxBlendMode) -> u8 {
    match mode {
        AvfxBlendMode::Multiply | AvfxBlendMode::Subtract => 0,
        AvfxBlendMode::AlphaBlend => 1,
        AvfxBlendMode::Screen => 2,
        AvfxBlendMode::Additive => 3,
    }
}

const MAX_PREWARM_UPLOADS_PER_FRAME: usize = 64;

pub struct AvfxPlayer {
    casts: Vec<ActiveSkillCast>,
    effects: Vec<ActiveAvfxEffect>,
    queued_tex_paths: HashSet<String>,
    prewarm_queue: Vec<Arc<DecodedAvfxTexture>>,
    live_skeleton: Option<PlayerSkeletonSnapshot>,
    live_target_pos: Option<Vec3>,
    live_target_center: Option<Vec3>,
    live_target_height: f32,
    /// When true (live combat in `overlay.rs`), `t0t` target impact effects fire ONLY on real
    /// `CombatHitEngine` hits (including each multi-hit segment & AoE target) instead of blindly in empty air.
    hit_driven_target_vfx: bool,
    decal_debug: bool,
    telemetry_log_enabled: bool,
    global_scale: f32,
    projectile_range: f32,
    total_casts: u64,
    roll_interrupts: u64,
    timeline_sync_hits: u64,
    last_synced_anim_id: i32,
    last_synced_anim_time: f32,
    next_seed: u32,
}

impl AvfxPlayer {
    pub fn new() -> Self {
        Self {
            casts: Vec::new(),
            effects: Vec::new(),
            queued_tex_paths: HashSet::new(),
            prewarm_queue: Vec::new(),
            live_skeleton: None,
            live_target_pos: None,
            live_target_center: None,
            live_target_height: 1.8,
            hit_driven_target_vfx: false,
            decal_debug: false,
            telemetry_log_enabled: false,
            global_scale: 1.0,
            projectile_range: PROJECTILE_RANGE_METERS,
            total_casts: 0,
            roll_interrupts: 0,
            timeline_sync_hits: 0,
            last_synced_anim_id: -1,
            last_synced_anim_time: 0.0,
            next_seed: 0x1357_9BDF,
        }
    }

    /// Update the live player skeleton/DummyPoly snapshot used for `BPID` binder resolution (`W02a` Gate b).
    pub fn set_live_skeleton(&mut self, skeleton: PlayerSkeletonSnapshot) {
        self.live_skeleton = Some(skeleton);
    }

    /// Toggle deferred decal bounding-box terrain projection debug overlay (F10 telemetry option).
    pub fn set_decal_debug(&mut self, enabled: bool) {
        self.decal_debug = enabled;
    }

    /// Toggle lightweight `[F10]` trigger trace logging (zero overhead when off).
    pub fn set_telemetry_log_enabled(&mut self, enabled: bool) {
        self.telemetry_log_enabled = enabled;
    }

    /// Returns whether `[F10]` trigger trace logging is currently active.
    pub fn telemetry_log_enabled(&self) -> bool {
        self.telemetry_log_enabled
    }

    /// Update the currently locked-on target's ground world position & capsule height (`W02c` Gate a)
    /// so `t0t` (`actor_type == 2 || Bind.PrpS.BPT == 1`) impact effects bind onto the real target.
    pub fn set_live_target(&mut self, world_pos: Option<Vec3>, capsule_height: f32) {
        let h = if capsule_height.is_finite() && capsule_height > 0.2 {
            capsule_height.clamp(0.4, 15.0)
        } else {
            1.8
        };
        let wp = world_pos.filter(|p| p.is_finite());
        self.live_target_pos = wp;
        self.live_target_center = wp.map(|p| p + Vec3::Y * (h * 0.55).clamp(0.5, 3.0));
        self.live_target_height = h;
    }

    /// Update live target with BOTH ground root position and exact 3D torso/lock-on center point
    /// (used for 3D pitched `Enpi` projectile aiming across slopes and short/tall targets).
    pub fn set_live_target_with_center(
        &mut self,
        world_pos: Option<Vec3>,
        center_pos: Option<Vec3>,
        capsule_height: f32,
    ) {
        self.set_live_target(world_pos, capsule_height);
        if let Some(cp) = center_pos.filter(|p| p.is_finite()) {
            self.live_target_center = Some(cp);
        }
    }

    /// Enable hit-driven `t0t` impact VFX mode (used in live gameplay so `t0t` fires strictly on
    /// confirmed enemy hits & multi-hit segments, never in empty air on whiffs).
    pub fn set_hit_driven_target_vfx(&mut self, enabled: bool) {
        self.hit_driven_target_vfx = enabled;
    }

    /// Partition an AVFX document's enabled emitter timeline items into time-separated burst clusters
    /// (items whose `start_time` values are within `<= 4` frames belong to the same strike burst).
    /// Returns sorted `(cluster_min_frame, cluster_max_frame, cluster_max_span)` tuples.
    fn extract_t0t_burst_clusters(doc: &AvfxDocument) -> Vec<(f32, f32, f32)> {
        let mut items: Vec<(f32, f32)> = doc
            .timelines
            .iter()
            .flat_map(|tl| tl.items.iter())
            .filter(|it| it.enabled && it.emitter_idx >= 0)
            .map(|it| {
                let st = it.start_time.max(0) as f32;
                let span = (it.end_time - it.start_time).max(12) as f32;
                (st, span)
            })
            .collect();
        if items.is_empty() {
            return Vec::new();
        }
        items.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut clusters: Vec<(f32, f32, f32)> = Vec::new();
        for (st, span) in items {
            if let Some(last) = clusters.last_mut() {
                if st - last.1 <= 4.0 {
                    last.1 = last.1.max(st);
                    last.2 = last.2.max((st - last.0) + span);
                    continue;
                }
            }
            clusters.push((st, st, span));
        }
        clusters
    }

    /// Spawn authentic FFXIV target-bound (`t0t` / `PrpS.BPT == 1`) impact VFX directly at a struck
    /// enemy's world position (falls back to `fallback_skill`'s `t0t` for AoE skills whose own `.tmb`
    /// has no dedicated `t0t` entry — 0 extra textures!).
    ///
    /// For multi-hit skills (`total_segments > 1`), partitions multi-cluster `t0t` timelines (such as
    /// `雪风 0f/22f`, `月光 0f/26f`, `花车 0f/36f`, `雪月花 5f/15f`) so Hit 1 spawns ONLY Cluster 0
    /// and Hit 2 spawns ONLY Cluster 1 immediately at `t=0`, eliminating double-echo ghost bursts!
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_hit_impact_vfx(
        &mut self,
        skill: &LoadedSkillVfx,
        fallback_skill: Option<&LoadedSkillVfx>,
        hit_ground_pos: Vec3,
        capsule_height: f32,
        attack_fwd: Vec3,
        segment_idx: usize,
        total_segments: usize,
    ) {
        if !hit_ground_pos.is_finite() {
            return;
        }
        let fwd = Vec3::new(attack_fwd.x, 0.0, attack_fwd.z).normalize_or_zero();
        let fwd = if fwd.length_squared() < 1e-4 { Vec3::Z } else { fwd };
        let height_scale = (capsule_height / 1.8).clamp(0.75, 2.2);
        let skel = PlayerSkeletonSnapshot::from_root_pose(hit_ground_pos, fwd);

        let is_target_trig = |t: &&LoadedAvfxTrigger| t.is_target_only();

        let mut target_trigs: Vec<&LoadedAvfxTrigger> =
            skill.avfx_triggers.iter().filter(is_target_trig).collect();
        if target_trigs.is_empty() {
            if let Some(fb) = fallback_skill {
                target_trigs = fb.avfx_triggers.iter().filter(is_target_trig).collect();
            }
        }

        for trig in target_trigs {
            let clusters = if total_segments > 1 {
                Self::extract_t0t_burst_clusters(&trig.doc)
            } else {
                Vec::new()
            };
            // Data-driven multi-hit guard: when a multi-segment skill's `t0t` AVFX has only 1
            // unified burst cluster (e.g. Senei `ab_2kt017t0t` items at 0/2/3/5f), spawn that full
            // burst ONCE on segment 0 instead of double-stacking the entire VFX on every segment!
            if total_segments > 1 && clusters.len() < 2 && segment_idx > 0 {
                continue;
            }
            let caster_origin = hit_ground_pos - fwd * 2.0;
            let mut eff = Self::spawn_effect(
                0,
                skill.action_id,
                trig,
                caster_origin,
                fwd,
                skel,
                false,
                0.0,
                None,
                Some(hit_ground_pos),
                height_scale,
                None,
                0.0,
                false,
                false,
            );
            if total_segments > 1 && clusters.len() >= 2 {
                let chosen = clusters[segment_idx.min(clusters.len() - 1)];
                eff.timeline_time_bias = chosen.0;
                eff.timeline_start_window = Some((chosen.0 - 0.5, chosen.1 + 0.5));
                let dur_sec = (chosen.2 / TIMELINE_FPS).clamp(0.5, 4.0);
                eff.timeline = ActionTimeline::new(0, skill.action_id, dur_sec, false);
            }
            self.effects.push(eff);
        }
    }

    pub fn global_scale_mut(&mut self) -> &mut f32 {
        &mut self.global_scale
    }

    pub fn projectile_range_mut(&mut self) -> &mut f32 {
        &mut self.projectile_range
    }

    pub fn reset_gpu_texture_tracking(&mut self) {
        self.queued_tex_paths.clear();
        self.prewarm_queue.clear();
    }

    /// Reconcile GPU SRV cache feedback so evicted, deferred, or active-miss textures are never
    /// stuck permanently blind in `queued_tex_paths`.
    pub(crate) fn reconcile_gpu_tex_feedback(
        &mut self,
        store: &AvfxAssetStore,
        reset_all: bool,
        invalidated: Vec<String>,
        urgent_reupload: Vec<String>,
        mut pending_out: Option<&mut Vec<Arc<DecodedAvfxTexture>>>,
    ) {
        if reset_all {
            self.queued_tex_paths.clear();
            self.prewarm_queue.clear();
        }
        for path in invalidated {
            self.queued_tex_paths.remove(&path);
        }
        for path in urgent_reupload {
            self.queued_tex_paths.remove(&path);
            let Some(decoded) = store.get_texture(&path) else {
                continue;
            };
            self.prewarm_queue.retain(|t| t.path != path);
            self.queued_tex_paths.insert(path);
            if let Some(out) = pending_out.as_deref_mut() {
                if !out.iter().any(|t| t.path == decoded.path) {
                    if out.len() < MAX_PREWARM_UPLOADS_PER_FRAME {
                        out.push(decoded);
                    } else {
                        self.prewarm_queue.insert(0, decoded);
                    }
                }
            } else {
                self.prewarm_queue.insert(0, decoded);
            }
        }
    }

    /// Queue all decoded textures in `store` for chunked startup D3D12 upload (up to 64 textures/frame).
    pub fn prewarm_store_textures(&mut self, store: &AvfxAssetStore) {
        let fb = crate::avfx::renderer::drain_tex_cache_feedback();
        self.reconcile_gpu_tex_feedback(
            store,
            fb.reset_all,
            fb.invalidated,
            fb.urgent_reupload,
            None,
        );
        let mut paths: Vec<&String> = store.all_textures().map(|(p, _)| p).collect();
        paths.sort();
        for path in paths {
            if !self.queued_tex_paths.contains(path) {
                if let Some(decoded) = store.get_texture(path) {
                    self.queued_tex_paths.insert(path.clone());
                    self.prewarm_queue.push(decoded);
                }
            }
        }
    }

    pub fn clear_all(&mut self) {
        self.casts.clear();
        self.effects.clear();
    }

    /// Immediately drop all companion-owned casts & effects (e.g. on player death / forced reset)
    /// without disturbing natural non-forced depop tail smoke when the companion hides on its own.
    pub fn clear_companion_effects(&mut self) {
        self.casts.retain(|c| !c.companion_source_bound);
        self.effects.retain(|e| !e.companion_source_bound);
    }

    pub fn stats(&self) -> AvfxSimStats {
        let active_particles: usize = self
            .effects
            .iter()
            .flat_map(|e| e.emitters.iter())
            .map(|em| {
                em.particles
                    .iter()
                    .map(|p| p.sub_particles.len().max(1))
                    .sum::<usize>()
            })
            .sum();
        let detached_projectiles = self
            .effects
            .iter()
            .filter(|e| e.timeline.is_detached)
            .count();
        AvfxSimStats {
            active_skills: self.casts.len(),
            active_effects: self.effects.len(),
            active_particles,
            detached_projectiles,
            total_casts: self.total_casts,
            roll_interrupts: self.roll_interrupts,
            timeline_sync_hits: self.timeline_sync_hits,
            last_synced_anim_id: self.last_synced_anim_id,
            last_synced_anim_time: self.last_synced_anim_time,
        }
    }

    /// Return the current world positions of active detached projectiles (for diagnostics & unit tests).
    pub fn detached_projectile_positions(&self) -> Vec<Vec3> {
        self.effects
            .iter()
            .filter(|e| e.timeline.is_detached)
            .map(|e| e.last_world_pos)
            .collect()
    }

    /// Return the current world positions of active `t0t` target-bound effects (for diagnostics & unit tests).
    pub fn target_effect_positions(&self) -> Vec<Vec3> {
        self.effects
            .iter()
            .filter(|e| e.is_target_effect)
            .map(|e| e.last_world_pos)
            .collect()
    }

    /// Return the current world positions of active world-locked ground-field effects (for diagnostics & unit tests).
    pub fn world_locked_field_positions(&self) -> Vec<Vec3> {
        self.effects
            .iter()
            .filter(|e| e.world_locked_field && !e.timeline.cancelled_by_roll)
            .map(|e| e.last_world_pos)
            .collect()
    }

    /// Expose read-only references to all active effect `ActionTimeline`s (`W02a` Gate a).
    pub fn active_effect_timelines(&self) -> Vec<&ActionTimeline> {
        self.effects.iter().map(|e| &e.timeline).collect()
    }

    /// Expose the unified `ActionTimeline` for a specific `cast_id` (checks pending casts first,
    /// then active effects) so `W02c` geometric hit evaluation shares the EXACT same clock.
    pub fn find_cast_timeline(&self, cast_id: u64) -> Option<&ActionTimeline> {
        if let Some(c) = self.casts.iter().find(|c| c.timeline.cast_id == cast_id) {
            return Some(&c.timeline);
        }
        self.effects
            .iter()
            .find(|e| e.timeline.cast_id == cast_id && !e.is_target_effect)
            .or_else(|| self.effects.iter().find(|e| e.timeline.cast_id == cast_id))
            .map(|e| &e.timeline)
    }

    /// On projectile collision (`W02c` Gate c): stop the flying `BinderVariety::Linear` effect for
    /// `cast_id` and immediately detonate any pending `t0t` target impact effect at `hit_ground_pos`.
    pub fn detonate_projectile_at(&mut self, cast_id: u64, hit_ground_pos: Vec3, capsule_height: f32) {
        let height_scale = (capsule_height / 1.8).clamp(0.75, 2.2);
        // Stop the flying detached projectile immediately.
        self.effects
            .retain(|e| !(e.timeline.cast_id == cast_id && e.timeline.is_detached));

        // Fire any pending `t0t` impact triggers for this cast right at the collision location.
        let mut spawned_impacts = Vec::new();
        for cast in &mut self.casts {
            if cast.timeline.cast_id != cast_id {
                continue;
            }
            for pt in &mut cast.pending_triggers {
                if pt.fired {
                    continue;
                }
                let is_target = pt.trigger.is_target_only();
                if is_target {
                    pt.fired = true;
                    let eff = Self::spawn_effect(
                        cast.timeline.cast_id,
                        cast.timeline.skill_id,
                        &pt.trigger,
                        pt.launch_origin,
                        pt.launch_forward,
                        pt.launch_skeleton,
                        pt.is_projectile_skill,
                        pt.projectile_range,
                        None,
                        Some(hit_ground_pos),
                        height_scale,
                        None,
                        0.0,
                        false,
                        false,
                    );
                    spawned_impacts.push(eff);
                }
            }
        }
        self.effects.extend(spawned_impacts);

        // Also snap any already-spawned `t0t` effect for this cast onto the exact collision point.
        for eff in &mut self.effects {
            if eff.timeline.cast_id == cast_id && eff.is_target_effect {
                eff.launch_origin = hit_ground_pos;
                eff.target_height_scale = height_scale;
            }
        }
    }

    /// Dynamically bind the most recent active cast & its attached effects for `skill_action_id`
    /// to a live Elden Ring `anim_id` discovered by `anim_bridge` (`W02b` Gate a).
    pub fn bind_active_skill_anim(&mut self, skill_action_id: u32, anim_id: i32) -> usize {
        if anim_id <= 0 {
            return 0;
        }
        let Some(cast) = self.casts.iter_mut().rev().find(|c| {
            c.timeline.skill_id == skill_action_id && !c.timeline.cancelled_by_roll
        }) else {
            return 0;
        };
        if !cast.follow_external_anim {
            return 0;
        }
        let owner = cast.timeline.cast_id;
        cast.timeline.bind_external_anim(anim_id);
        cast.awaiting_external_anim = false;
        self.claim_animation(owner, anim_id)
    }

    /// A clip ID can be reused, including by different actions. Release the old
    /// instance to its own clock before the new clip's first sample arrives.
    fn claim_animation(&mut self, owner: u64, anim_id: i32) -> usize {
        for cast in &mut self.casts {
            if cast.timeline.cast_id != owner && cast.timeline.bound_anim_id == Some(anim_id) {
                cast.timeline.bound_anim_id = None;
                cast.synced_this_frame = false;
            }
        }
        let mut bound = 1;
        for eff in &mut self.effects {
            let tl = &mut eff.timeline;
            if tl.cast_id != owner {
                if tl.bound_anim_id == Some(anim_id) {
                    tl.bound_anim_id = None;
                    eff.synced_dt_frames = None;
                }
            } else if !tl.is_detached && !eff.world_locked_field && !tl.cancelled_by_roll {
                tl.bind_external_anim(anim_id);
                bound += 1;
            }
        }
        bound
    }

    /// Synchronize bound cast/effect timelines with external Elden Ring `anim_id + anim_time` (`W02b` hook).
    pub fn sync_external_anim(&mut self, live_anim_id: i32, live_anim_time_sec: f32) -> usize {
        let mut count = 0usize;
        for cast in &mut self.casts {
            if cast
                .timeline
                .sync_external_anim(live_anim_id, live_anim_time_sec)
                .is_some()
            {
                cast.synced_this_frame = true;
                count += 1;
            }
        }
        for eff in &mut self.effects {
            let eff_local_time = (live_anim_time_sec - eff.spawn_offset_sec).max(0.0);
            if let Some(delta_frames) = eff
                .timeline
                .sync_external_anim(live_anim_id, eff_local_time)
            {
                eff.synced_dt_frames = Some(delta_frames.max(0.0));
                count += 1;
            }
        }
        if count > 0 {
            self.timeline_sync_hits = self.timeline_sync_hits.saturating_add(1);
            self.last_synced_anim_id = live_anim_id;
            self.last_synced_anim_time = live_anim_time_sec;
        }
        count
    }

    /// Trigger any data-driven FFXIV skill (`LoadedSkillVfx`) at `(player_pos, player_fwd)`.
    /// Returns the monotonic `cast_id` of the created `ActionTimeline`.
    pub fn trigger_skill(
        &mut self,
        skill: &LoadedSkillVfx,
        player_pos: Vec3,
        player_fwd: Vec3,
    ) -> u64 {
        self.trigger_skill_internal(skill, player_pos, player_fwd, None, false, false, false, None)
    }

    /// Trigger a skill paired with an external FFXIV `.hkx` animation queued via `anim_bridge` (`W02b`).
    /// Preserves raw FFXIV `.tmb` trigger frames & `.avfx` `StTm` (no premature wind-up stripping) and
    /// holds the cast clock at `t=0` during the ~10-frame HKB launch latency until `bind_active_skill_anim`
    /// locks onto the live `anim_id`.
    pub fn trigger_skill_for_anim(
        &mut self,
        skill: &LoadedSkillVfx,
        player_pos: Vec3,
        player_fwd: Vec3,
    ) -> u64 {
        self.trigger_skill_internal(skill, player_pos, player_fwd, None, true, true, false, None)
    }

    /// Play target TMB cues at a fixed point. With `await_anim = false`, the cast
    /// clock starts immediately and a later animation observation cannot reset it.
    pub fn trigger_skill_at_point(
        &mut self,
        skill: &LoadedSkillVfx,
        player_pos: Vec3,
        player_fwd: Vec3,
        target: (Vec3, f32),
        await_anim: bool,
    ) -> u64 {
        let id = self.trigger_skill_internal(
            skill, player_pos, player_fwd, None, await_anim, true, false, None,
        );
        if let Some(cast) = self.casts.last_mut() {
            cast.timed_target = true;
            cast.follow_external_anim = await_anim;
            cast.timeline.is_detached = false;
            let goal_pos = target.0 + Vec3::Y * (target.1 * 0.55);
            let dist_to_target = (goal_pos - (player_pos + Vec3::Y * 1.28)).length().max(0.25);
            for pending in &mut cast.pending_triggers {
                pending.target_world_pos = Some(target.0);
                pending.target_height_scale = (target.1 / 1.8).clamp(0.75, 2.2);
                pending.projectile_range = dist_to_target;
                pending.projectile_goal_pos = Some(goal_pos);
            }
        }
        id
    }

    /// Play world-ground cues at the confirmed point with the original authored VFX scale.
    pub fn trigger_skill_at_ground_point(
        &mut self,
        skill: &LoadedSkillVfx,
        player_pos: Vec3,
        player_fwd: Vec3,
        point: Vec3,
        await_anim: bool,
    ) -> u64 {
        self.trigger_skill_internal(
            skill, player_pos, player_fwd, None, await_anim, true, false, Some(point),
        )
    }

    /// Spawn a persistent world-ground field AVFX (e.g. a 15s protective dome) at `center`,
    /// holding infinite-life (`Life.Val < 0` / `EdTm < 0`) emitters alive up to `duration_secs`
    /// until `complete_skill_casts` or `cancel_skill_casts` is called.
    ///
    /// Anchors strictly to `center` (never following `self.live_skeleton`), ignores player roll
    /// interrupts, and smoothly fades out any prior `world_locked_field` instance of the same
    /// `skill.action_id` so re-casting replaces the field cleanly without stacking.
    pub fn trigger_ground_field_skill(
        &mut self,
        skill: &LoadedSkillVfx,
        center: Vec3,
        forward: Vec3,
        duration_secs: f32,
        scale_multiplier: f32,
    ) -> u64 {
        for cast in &mut self.casts {
            if cast.world_locked_field && cast.timeline.skill_id == skill.action_id {
                cast.hold_cast_loop = false;
                let _ = cast.timeline.notify_roll();
            }
        }
        for eff in &mut self.effects {
            if eff.world_locked_field && eff.timeline.skill_id == skill.action_id {
                eff.hold_cast_loop = false;
                let _ = eff.timeline.notify_roll();
            }
        }
        let mut safe_fwd = Vec3::new(forward.x, 0.0, forward.z).normalize_or_zero();
        if safe_fwd.length_squared() < 1e-4 {
            safe_fwd = Vec3::Z;
        }
        let field_skel = PlayerSkeletonSnapshot::from_root_pose(center, safe_fwd);
        let cap = duration_secs.clamp(1.0, 60.0);
        let field_scale = if scale_multiplier.is_finite() {
            scale_multiplier.clamp(0.05, 20.0)
        } else {
            1.0
        };
        let id = self.trigger_skill_internal(
            skill,
            center,
            safe_fwd,
            None,
            false,
            true,
            true,
            Some(center),
        );
        if let Some(cast) = self.casts.last_mut() {
            cast.world_locked_field = true;
            cast.field_scale = field_scale;
            cast.roll_immune = true;
            cast.max_duration_sec = cap;
            cast.timeline.duration_sec = cap;
            for pt in &mut cast.pending_triggers {
                pt.launch_origin = center;
                pt.launch_forward = safe_fwd;
                pt.launch_skeleton = field_skel;
            }
        }
        id
    }

    /// Spawn a persistent attached status/ambient AVFX (e.g. companion sparkles `vm0001.avfx` or
    /// player status loop `mgc_swl035_stlp01x.avfx`) immune to dodge-roll fade until completed.
    pub fn spawn_persistent_attached_vfx(
        &mut self,
        skill: &LoadedSkillVfx,
        source_skel: PlayerSkeletonSnapshot,
        companion_bound: bool,
        max_duration_sec: f32,
    ) -> u64 {
        let root = source_skel.anchor(BpidAnchorKind::CharacterRoot);
        let cap = max_duration_sec.clamp(1.0, 3600.0);
        let id = self.trigger_skill_internal(
            skill,
            root.position,
            root.forward,
            None,
            false,
            true,
            true,
            None,
        );
        if let Some(cast) = self.casts.last_mut() {
            cast.roll_immune = true;
            cast.companion_source_bound = companion_bound;
            cast.override_source_skeleton = companion_bound.then_some(source_skel);
            cast.max_duration_sec = cap;
            cast.timeline.duration_sec = cap;
            for pt in &mut cast.pending_triggers {
                pt.launch_origin = root.position;
                pt.launch_forward = root.forward;
                pt.launch_skeleton = source_skel;
            }
        }
        id
    }

    /// Spawn a persistent two-ended live link AVFX (e.g. `chn_m7001sp10h.avfx`) whose source
    /// skeleton and target anchor update dynamically every frame via `update_effect_endpoints`.
    pub fn spawn_persistent_link_vfx(
        &mut self,
        skill: &LoadedSkillVfx,
        source_skel: PlayerSkeletonSnapshot,
        target_ground: Vec3,
        max_duration_sec: f32,
    ) -> u64 {
        let root = source_skel.anchor(BpidAnchorKind::CharacterRoot);
        let dir = Vec3::new(target_ground.x - root.position.x, 0.0, target_ground.z - root.position.z)
            .normalize_or(root.forward);
        let cap = max_duration_sec.clamp(1.0, 3600.0);
        let id = self.trigger_skill_internal(
            skill,
            root.position,
            dir,
            None,
            false,
            true,
            true,
            Some(target_ground),
        );
        if let Some(cast) = self.casts.last_mut() {
            cast.roll_immune = true;
            cast.companion_source_bound = true;
            cast.override_source_skeleton = Some(source_skel);
            cast.dynamic_endpoints = true;
            cast.max_duration_sec = cap;
            cast.timeline.duration_sec = cap;
            for pt in &mut cast.pending_triggers {
                pt.launch_origin = root.position;
                pt.launch_forward = dir;
                pt.launch_skeleton = source_skel;
                pt.target_world_pos = Some(target_ground);
                pt.projectile_goal_pos = Some(target_ground + Vec3::Y * bind_point_height_offset(30));
            }
        }
        id
    }

    /// Trigger a TMB skill with explicit source skeleton and optional target world anchor
    /// (used for companion-origin casts, player-to-companion transitions like Dissipation, and
    /// multi-target friendly heals without hit-driven target suppression).
    pub fn trigger_companion_skill(
        &mut self,
        skill: &LoadedSkillVfx,
        source_skel: PlayerSkeletonSnapshot,
        target_ground: Option<Vec3>,
        companion_bound: bool,
    ) -> u64 {
        self.trigger_companion_skill_inner(skill, None, source_skel, target_ground, companion_bound)
    }

    /// Trigger a player-owned companion-transition TMB skill (e.g. Seraphism, Summon, Dissipation)
    /// bound to the player's live HKB action ID so `bind_active_skill_anim(player_action_id, anim_id)`
    /// synchronizes the TMB and spawned AVFX timelines 1:1 with Elden Ring's clip playback.
    pub fn trigger_companion_skill_for_player_anim(
        &mut self,
        skill: &LoadedSkillVfx,
        player_action_id: u32,
        source_skel: PlayerSkeletonSnapshot,
        target_ground: Option<Vec3>,
    ) -> u64 {
        self.trigger_companion_skill_inner(
            skill,
            Some(player_action_id),
            source_skel,
            target_ground,
            false,
        )
    }

    fn trigger_companion_skill_inner(
        &mut self,
        skill: &LoadedSkillVfx,
        player_anim_action_id: Option<u32>,
        source_skel: PlayerSkeletonSnapshot,
        target_ground: Option<Vec3>,
        companion_bound: bool,
    ) -> u64 {
        let root = source_skel.anchor(BpidAnchorKind::CharacterRoot);
        let dir = target_ground
            .map(|tg| Vec3::new(tg.x - root.position.x, 0.0, tg.z - root.position.z).normalize_or(root.forward))
            .unwrap_or(root.forward);
        let await_anim = player_anim_action_id.is_some() && !companion_bound;
        let id = self.trigger_skill_internal(
            skill,
            root.position,
            dir,
            None,
            await_anim,
            true,
            false,
            target_ground,
        );
        if let Some(cast) = self.casts.last_mut() {
            if let Some(action_id) = player_anim_action_id {
                cast.timeline.skill_id = action_id;
                cast.local_transition = target_ground.is_none().then(|| LocalTransition::new(skill));
            }
            cast.roll_immune = companion_bound;
            cast.companion_source_bound = companion_bound;
            cast.override_source_skeleton = companion_bound.then_some(source_skel);
            cast.timed_target = true;
            for pt in &mut cast.pending_triggers {
                pt.launch_origin = root.position;
                pt.launch_forward = dir;
                pt.launch_skeleton = source_skel;
                pt.target_world_pos = target_ground;
                pt.projectile_goal_pos = target_ground.map(|tg| tg + Vec3::Y * bind_point_height_offset(29));
            }
        }
        id
    }

    /// None when visuals are disabled, interrupted, or no color cue was authored.
    pub fn transition_reached_peak(&self, action: u32) -> Option<bool> {
        let cast = self.casts.iter().rev().find(|c| {
            c.timeline.skill_id == action && c.local_transition.is_some() && !c.timeline.cancelled_by_roll
        })?;
        let (peak, _) = cast.local_transition.as_ref()?.peak?;
        Some(!cast.awaiting_external_anim && cast.timeline.frame_30fps >= peak)
    }

    #[cfg(test)]
    pub(crate) fn debug_active_emitter_origins(&self) -> Vec<(String, usize, i32, Vec3, usize)> {
        let mut out = Vec::new();
        for eff in &self.effects {
            let skel = if eff.world_locked_field {
                &eff.launch_skeleton
            } else if let Some(ref ov) = eff.override_source_skeleton {
                ov
            } else {
                self.live_skeleton.as_ref().unwrap_or(&eff.launch_skeleton)
            };
            for em in &eff.emitters {
                let (_, pos, _) = Self::eval_binder_world_for_emitter(eff, em, skel);
                out.push((
                    eff.effect_path.clone(),
                    em.emit_idx,
                    em.binder_idx,
                    pos,
                    em.particles.len(),
                ));
            }
        }
        out
    }

    /// Drive a PAP attachment on the same animation clock as its parent's C012 effects.
    pub(crate) fn local_transition_frame(&self) -> Option<(&str, f32)> {
        self.casts.iter().rev().find_map(|c| {
            let transition = c.local_transition.as_ref()?;
            (!c.awaiting_external_anim && !c.timeline.cancelled_by_roll)
                .then_some((transition.tmb_path.as_str(), c.timeline.frame_30fps))
        })
    }

    /// Refresh the live companion skeleton on all active companion-owned effects and casts.
    pub fn update_companion_source_skeleton(&mut self, skel: PlayerSkeletonSnapshot) {
        let root = skel.anchor(BpidAnchorKind::CharacterRoot);
        for cast in &mut self.casts {
            if cast.companion_source_bound {
                cast.override_source_skeleton = Some(skel);
                for pt in &mut cast.pending_triggers {
                    pt.launch_origin = root.position;
                    pt.launch_forward = root.forward;
                    pt.launch_skeleton = skel;
                }
            }
        }
        for eff in &mut self.effects {
            if eff.companion_source_bound {
                eff.override_source_skeleton = Some(skel);
            }
        }
    }

    /// Dynamically update live source skeleton and target world anchor for a specific `cast_id`.
    pub fn update_effect_endpoints(
        &mut self,
        cast_id: u64,
        source_skel: Option<PlayerSkeletonSnapshot>,
        target_ground: Option<Vec3>,
    ) {
        for cast in &mut self.casts {
            if cast.timeline.cast_id != cast_id {
                continue;
            }
            if let Some(skel) = source_skel {
                cast.override_source_skeleton = Some(skel);
                let root = skel.anchor(BpidAnchorKind::CharacterRoot);
                for pt in &mut cast.pending_triggers {
                    pt.launch_origin = root.position;
                    pt.launch_skeleton = skel;
                }
            }
            if let Some(tg) = target_ground {
                for pt in &mut cast.pending_triggers {
                    pt.target_world_pos = Some(tg);
                    pt.projectile_goal_pos = Some(tg + Vec3::Y * bind_point_height_offset(30));
                }
            }
        }
        for eff in &mut self.effects {
            if eff.timeline.cast_id != cast_id {
                continue;
            }
            if let Some(skel) = source_skel {
                eff.override_source_skeleton = Some(skel);
                eff.launch_origin = skel.anchor(BpidAnchorKind::CharacterRoot).position;
            }
            if let Some(tg) = target_ground {
                eff.target_ground = Some(tg);
                eff.projectile_goal_pos = Some(tg + Vec3::Y * bind_point_height_offset(30));
                let delta = Vec3::new(tg.x - eff.launch_origin.x, 0.0, tg.z - eff.launch_origin.z);
                if delta.length_squared() > 1e-4 {
                    eff.launch_forward = delta.normalize();
                }
            }
        }
    }

    pub fn has_active_cast(&self, cast_id: u64) -> bool {
        self.casts.iter().any(|c| c.timeline.cast_id == cast_id)
            || self.effects.iter().any(|e| e.timeline.cast_id == cast_id)
    }

    /// Smoothly complete and wind down a single cast/effect by `cast_id` (triggering `Schd.Trgr`
    /// exit timelines like `TmLn[1]` or graceful unloop fade-out).
    pub fn complete_cast_by_id(&mut self, cast_id: u64) {
        for cast in &mut self.casts {
            if cast.timeline.cast_id == cast_id {
                cast.hold_cast_loop = false;
                let _ = cast.timeline.notify_roll();
            }
        }
        for eff in &mut self.effects {
            if eff.timeline.cast_id == cast_id {
                Self::complete_effect_instance(eff);
            }
        }
    }

    /// Trigger a cast-charging AVFX (e.g. LB1/2/3, Iaijutsu, Ogi, Tendo) that honors `LpSt`/`LpEd`
    /// emitter looping across the entire cast bar until `complete_skill_casts` or `cancel_skill_casts`.
    pub fn trigger_cast_skill(
        &mut self,
        skill: &LoadedSkillVfx,
        player_pos: Vec3,
        player_fwd: Vec3,
    ) -> u64 {
        self.trigger_skill_internal(skill, player_pos, player_fwd, None, false, false, true, None)
    }

    /// Anim-bound variant of `trigger_cast_skill` paired with a live cast-stance `.hkx` clip.
    pub fn trigger_cast_skill_for_anim(
        &mut self,
        skill: &LoadedSkillVfx,
        player_pos: Vec3,
        player_fwd: Vec3,
    ) -> u64 {
        self.trigger_skill_internal(skill, player_pos, player_fwd, None, true, true, true, None)
    }

    /// Trigger any data-driven FFXIV skill (`LoadedSkillVfx`) optionally bound to a live Elden Ring
    /// `anim_id` so its `ActionTimeline` advances in lockstep with `CSChrTimeActModule::play_time` (`W02b`).
    pub fn trigger_skill_bound(
        &mut self,
        skill: &LoadedSkillVfx,
        player_pos: Vec3,
        player_fwd: Vec3,
        bound_anim_id: Option<i32>,
    ) -> u64 {
        self.trigger_skill_internal(skill, player_pos, player_fwd, bound_anim_id, false, false, false, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn trigger_skill_internal(
        &mut self,
        skill: &LoadedSkillVfx,
        player_pos: Vec3,
        player_fwd: Vec3,
        bound_anim_id: Option<i32>,
        awaiting_external_anim: bool,
        preserve_raw_tmb_timing: bool,
        hold_cast_loop: bool,
        fixed_ground_point: Option<Vec3>,
    ) -> u64 {
        let mut fwd = Vec3::new(player_fwd.x, 0.0, player_fwd.z).normalize_or_zero();
        if fwd.length_squared() < 1e-4 {
            fwd = Vec3::Z;
        }

        // Detect generically whether this skill contains a detached Linear Binder projectile.
        let is_projectile_skill = skill
            .avfx_triggers
            .iter()
            .any(|t| t.doc.binders.iter().any(is_true_projectile_binder));

        let target_pos_snap = fixed_ground_point.or(self.live_target_pos);
        let target_center_snap = fixed_ground_point.or(self.live_target_center);
        let fixed_ground = fixed_ground_point.is_some();
        let target_height_scale = if fixed_ground { 1.0 } else {
            (self.live_target_height / 1.8).clamp(0.75, 2.2)
        };
        let native_spell = skill.avfx_triggers.iter().any(|t| t.native_spell);

        // If casting a projectile skill while locked onto a real target, aim the projectile
        // directly toward the locked target's 3D torso (`center_pos`) with accurate vertical pitch!
        let mut eff_projectile_range = self.projectile_range;
        let mut projectile_goal_pos: Option<Vec3> = None;
        if let Some(point) = fixed_ground_point {
            eff_projectile_range = (point - (player_pos + Vec3::Y * 1.28)).length().max(0.25);
            projectile_goal_pos = Some(point);
        } else if is_projectile_skill {
            if let Some(tc) = target_center_snap.or_else(|| target_pos_snap.map(|p| p + Vec3::Y * 1.0)) {
                let to_target_xz = Vec3::new(tc.x - player_pos.x, 0.0, tc.z - player_pos.z);
                let dist_xz = to_target_xz.length();
                if dist_xz > 0.25 {
                    fwd = to_target_xz / dist_xz;
                }
                let start_est = player_pos + Vec3::Y * 1.28;
                let delta_3d = tc - start_est;
                let dist_3d = delta_3d.length();
                if dist_3d > 0.25 {
                    if native_spell {
                        eff_projectile_range = dist_3d;
                        projectile_goal_pos = Some(tc);
                    } else {
                        let clamped_dist = dist_3d.clamp(1.0, self.projectile_range);
                        eff_projectile_range = clamped_dist;
                        projectile_goal_pos = Some(start_est + (delta_3d / dist_3d) * clamped_dist);
                    }
                }
            }
        }

        // For standing-still skills (no custom HKX yet), normalize earliest skill-specific trigger frame
        // so casts respond immediately. When paired with a real FFXIV `.hkx`, keep exact raw `.tmb` frames!
        let base_frame = if preserve_raw_tmb_timing || native_spell {
            0.0
        } else {
            let min_skill_frame = skill
                .avfx_triggers
                .iter()
                .filter(|t| !t.trigger.path.starts_with("vfx/common/"))
                .map(|t| t.trigger.time as f32)
                .fold(f32::MAX, f32::min);
            if min_skill_frame.is_finite() {
                min_skill_frame
            } else {
                0.0
            }
        };

        let launch_skel = self
            .live_skeleton
            .filter(|s| s.valid)
            .unwrap_or_else(|| PlayerSkeletonSnapshot::from_root_pose(player_pos, fwd));

        let mut pending = Vec::with_capacity(skill.avfx_triggers.len());
        let mut max_fire_frame = 0.0f32;
        let mut max_effect_end_frame = 0.0f32;
        for t in &skill.avfx_triggers {
            let is_target = t.is_target_only();
            let mut fire_at = ((t.trigger.time as f32) - base_frame).max(0.0);
            // If this is a Target-bound impact VFX in a projectile skill, time it with projectile arrival.
            if is_projectile_skill && is_target && !t.native_spell {
                fire_at = fire_at.max(10.0);
            }
            max_fire_frame = max_fire_frame.max(fire_at);
            let doc_end = t
                .doc
                .timelines
                .iter()
                .flat_map(|tl| tl.items.iter())
                .map(|i| i.end_time as f32)
                .fold(30.0f32, f32::max);
            max_effect_end_frame = max_effect_end_frame.max(fire_at + doc_end);
            pending.push(PendingTrigger {
                trigger: t.clone(),
                fire_at_frame: fire_at,
                fired: false,
                is_projectile_skill,
                launch_origin: player_pos,
                launch_forward: fwd,
                launch_skeleton: launch_skel,
                projectile_range: eff_projectile_range,
                projectile_goal_pos,
                target_world_pos: target_pos_snap,
                target_height_scale,
            });
        }

        self.total_casts = self.total_casts.saturating_add(1);
        let cast_id = self.total_casts;
        // Keep the authoritative unshifted `cast.timeline` alive across the entire skill & animation
        // lifetime (e.g. Kasha 3.33s / Gekko 2.60s) so `find_cast_timeline(cast_id)` never jumps to
        // a spawn-offset child effect timeline mid-combo!
        let min_dur = if is_projectile_skill { 2.2 } else { 1.2 };
        let cast_duration_sec = if hold_cast_loop {
            MAX_EFFECT_DURATION_SEC
        } else {
            (max_effect_end_frame.max(max_fire_frame + 30.0) / TIMELINE_FPS)
                .clamp(min_dur, MAX_EFFECT_DURATION_SEC)
        };
        let mut timeline = ActionTimeline::new(
            cast_id,
            skill.action_id,
            cast_duration_sec,
            is_projectile_skill && !fixed_ground,
        );
        if let Some(anim_id) = bound_anim_id {
            timeline.bind_external_anim(anim_id);
        }
        self.casts.push(ActiveSkillCast {
            local_transition: None,
            timeline,
            synced_this_frame: false,
            // Wait for HKB launch on ALL anim-bound skills (including 7486 Enpi -> 29030610) with
            // the 600ms safety fallback so projectile launch stays locked to frame 15 of the throw!
            awaiting_external_anim,
            follow_external_anim: !fixed_ground || awaiting_external_anim,
            awaiting_elapsed_sec: 0.0,
            preserve_raw_tmb_timing,
            hold_cast_loop,
            world_locked_field: false,
            field_scale: 1.0,
            roll_immune: false,
            companion_source_bound: false,
            override_source_skeleton: None,
            dynamic_endpoints: false,
            max_duration_sec: MAX_EFFECT_DURATION_SEC,
            timed_target: fixed_ground,
            fixed_ground_heading: fixed_ground,
            pending_triggers: pending,
        });
        if let Some(anim_id) = bound_anim_id {
            self.claim_animation(cast_id, anim_id);
        }
        if self.telemetry_log_enabled {
            let mut first3 = String::new();
            for (idx, t) in skill.avfx_triggers.iter().take(3).enumerate() {
                if idx > 0 {
                    first3.push(',');
                }
                first3.push_str(&t.trigger.path);
            }
            let start_to_goal_m = projectile_goal_pos
                .or(target_center_snap)
                .or(target_pos_snap)
                .map(|g| (g - player_pos).length())
                .unwrap_or(0.0);
            let active_eff = self.effects.len();
            let active_ptcl: usize = self
                .effects
                .iter()
                .flat_map(|e| e.emitters.iter())
                .map(|em| em.particles.len())
                .sum();
            crate::logging::log_info(&format!(
                "AVFX trigger: skill={} cast={} cast_loop={} triggers={} paths=[{}] start->goal={:.2}m eff={} ptcl={}",
                skill.action_id,
                cast_id,
                hold_cast_loop,
                skill.avfx_triggers.len(),
                first3,
                start_to_goal_m,
                active_eff,
                active_ptcl,
            ));
        }
        cast_id
    }

    /// Smoothly fade out all active casts and attached effects belonging to a specific `action_id`
    /// (used when cast charging is interrupted by movement/roll).
    /// Prefers authentic FFXIV `Schd.Trgr[1]` cancel timelines that schedule an immediate `KILL`
    /// (`StTm <= 0`); otherwise falls back to immediate roll fade-out (`ROLL_FADE_DURATION_SEC`).
    pub fn cancel_skill_casts(&mut self, action_id: u32) {
        for cast in &mut self.casts {
            if cast.timeline.skill_id == action_id {
                cast.hold_cast_loop = false;
                let _ = cast.timeline.notify_roll();
            }
        }
        for eff in &mut self.effects {
            if eff.timeline.skill_id != action_id {
                continue;
            }
            Self::cancel_effect_instance(eff);
        }
    }

    /// Complete a casting skill cleanly using authentic FFXIV `Schd.Trgr[0]` completion timelines
    /// and their `TmLn.Clip` commands (`ULLP`, `KILL`, `END`, `TRG`).
    pub fn complete_skill_casts(&mut self, action_id: u32) {
        for cast in &mut self.casts {
            if cast.timeline.skill_id == action_id {
                cast.hold_cast_loop = false;
                let _ = cast.timeline.notify_roll();
            }
        }
        for eff in &mut self.effects {
            if eff.timeline.skill_id != action_id {
                continue;
            }
            Self::complete_effect_instance(eff);
        }
    }

    fn apply_kill_wind_down(eff: &mut ActiveAvfxEffect, fade_frames: f32) {
        let dur = (fade_frames / TIMELINE_FPS).max(MIN_KILL_FADE_SEC);
        for em in &mut eff.emitters {
            match em.wind_down {
                None => {
                    em.wind_down = Some((0.0, dur));
                }
                Some((elapsed, cur_dur)) if (cur_dur - elapsed) > dur => {
                    em.wind_down = Some((0.0, dur));
                }
                _ => {}
            }
        }
    }

    fn timeline_tail_frames(doc: &AvfxDocument, tl_idx: usize, st_off: f32) -> f32 {
        let Some(tl) = doc.timelines.get(tl_idx) else {
            return st_off + 60.0;
        };
        let mut max_end = 15.0f32;
        for it in &tl.items {
            if !it.enabled {
                continue;
            }
            let st = it.start_time.max(0) as f32;
            if it.emitter_idx >= 0 {
                let em_life = doc
                    .emitters
                    .get(it.emitter_idx as usize)
                    .map(|em| {
                        let max_pt = em
                            .particles
                            .iter()
                            .filter(|pi| pi.enabled && pi.target_idx >= 0)
                            .filter_map(|pi| doc.particles.get(pi.target_idx as usize))
                            .map(|pt| pt.life.clamp(12.0, 90.0))
                            .fold(30.0f32, f32::max);
                        em.life.clamp(12.0, 90.0).max(max_pt)
                    })
                    .unwrap_or(45.0);
                let span = if it.end_time > it.start_time {
                    (it.end_time - it.start_time) as f32
                } else {
                    em_life
                };
                max_end = max_end.max(st + span.max(em_life));
            }
            if it.clip_idx >= 0 {
                match tl.clips.get(it.clip_idx as usize) {
                    Some(AvfxTimelineClip::Kill { fade_frames }) => {
                        max_end = max_end.max(st + fade_frames.max(1.0) + 2.0);
                    }
                    Some(AvfxTimelineClip::End) => {
                        max_end = max_end.max(st + 2.0);
                    }
                    Some(AvfxTimelineClip::UnlockLoop) | Some(AvfxTimelineClip::Trigger { .. }) => {
                        max_end = max_end.max(st + 30.0);
                    }
                    _ => {}
                }
            }
        }
        st_off + max_end
    }

    fn activate_triggered_timeline(eff: &mut ActiveAvfxEffect, tl_idx: usize, st_off: f32) {
        let cur_time = eff.timeline.frame_30fps + eff.timeline_time_bias;
        if !eff
            .extra_triggered_timelines
            .iter()
            .any(|&(existing_tl, _)| existing_tl == tl_idx)
        {
            eff.extra_triggered_timelines.push((tl_idx, cur_time + st_off));
        }
        let tail_frames = Self::timeline_tail_frames(&eff.doc, tl_idx, st_off);
        let tail_sec = (tail_frames / TIMELINE_FPS).clamp(0.5, 6.0);
        eff.timeline.bound_anim_id = None;
        eff.timeline.duration_sec = eff
            .timeline
            .duration_sec
            .max((eff.timeline.elapsed_sec + tail_sec).min(eff.max_duration_sec));
        eff.suppress_scheduled_timelines = true;

        let Some(tl) = eff.doc.timelines.get(tl_idx) else {
            return;
        };
        let has_ullp = tl.has_unlock_loop();
        let has_any_clip = tl.has_any_clip();
        let immediate_kill = if st_off <= 0.0 {
            tl.immediate_kill_fade_frames()
        } else {
            None
        };

        // Mark and execute any immediate (`StTm <= 0`) clip commands right away so callers
        // observing state immediately after `complete_skill_casts`/`cancel_skill_casts` see
        // exact native clip semantics without waiting a frame.
        if st_off <= 0.0 {
            let mut immediate_clips: Vec<(usize, AvfxTimelineClip)> = Vec::new();
            for (item_idx, it) in tl.items.iter().enumerate() {
                if !it.enabled || it.start_time > 0 || it.clip_idx < 0 || it.emitter_idx >= 0 {
                    continue;
                }
                if eff.timeline_item_spawned.contains(&(tl_idx, item_idx)) {
                    continue;
                }
                if let Some(clip) = tl.clips.get(it.clip_idx as usize) {
                    immediate_clips.push((item_idx, clip.clone()));
                }
            }
            for (item_idx, clip) in immediate_clips {
                eff.timeline_item_spawned.push((tl_idx, item_idx));
                match clip {
                    AvfxTimelineClip::UnlockLoop => {
                        eff.hold_cast_loop = false;
                    }
                    AvfxTimelineClip::Kill { fade_frames } => {
                        Self::apply_kill_wind_down(eff, fade_frames);
                    }
                    AvfxTimelineClip::End => {
                        eff.ended_by_clip = true;
                        eff.hold_cast_loop = false;
                        eff.emitters.clear();
                    }
                    AvfxTimelineClip::Trigger { .. } | AvfxTimelineClip::Other(_) => {}
                }
            }
        }

        if has_ullp && immediate_kill.is_none() {
            // Native `ULLP` without immediate `KILL`: unlock loop and let existing emitters &
            // particles preserve their native `life_frames` and naturally conclude past `LpEd`
            // until the timeline's delayed `KILL` / `END` clips fire on schedule.
            eff.hold_cast_loop = false;
        } else if immediate_kill.is_some() {
            // Immediate `KILL` already applied above via `apply_kill_wind_down`.
            eff.hold_cast_loop = false;
        } else if !has_any_clip {
            // Rare clip-less completion timeline with emitters only: smoothly wind down prior
            // looping cast emitters over `ROLL_FADE_DURATION_SEC`.
            eff.hold_cast_loop = false;
            Self::apply_kill_wind_down(eff, ROLL_FADE_DURATION_SEC * TIMELINE_FPS);
        } else {
            eff.hold_cast_loop = false;
        }
    }

    fn cancel_effect_instance(eff: &mut ActiveAvfxEffect) {
        eff.hold_cast_loop = false;
        let cancel_tl = eff
            .doc
            .schedulers
            .iter()
            .find_map(|s| s.triggers.get(1))
            .and_then(|t| {
                if !t.enabled || t.timeline_idx < 0 || t.start_time > 0 {
                    return None;
                }
                let tl_idx = t.timeline_idx as usize;
                let tl = eff.doc.timelines.get(tl_idx)?;
                tl.immediate_kill_fade_frames()?;
                Some((tl_idx, t.start_time.max(0) as f32))
            });
        if let Some((tl_idx, st_off)) = cancel_tl {
            Self::activate_triggered_timeline(eff, tl_idx, st_off);
        } else {
            let _ = eff.timeline.notify_roll();
        }
    }

    fn complete_effect_instance(eff: &mut ActiveAvfxEffect) {
        let was_holding_loop = eff.hold_cast_loop;
        eff.hold_cast_loop = false;
        let trgr_tl = eff
            .doc
            .schedulers
            .iter()
            .filter_map(|s| s.triggers.first())
            .chain(eff.doc.schedulers.iter().flat_map(|s| s.triggers.iter()))
            .find_map(|t| {
                if !t.enabled || t.timeline_idx < 0 {
                    return None;
                }
                let tl_idx = t.timeline_idx as usize;
                let tl = eff.doc.timelines.get(tl_idx)?;
                let has_emitter = tl.items.iter().any(|it| {
                    it.enabled
                        && it.emitter_idx >= 0
                        && (it.emitter_idx as usize) < eff.doc.emitters.len()
                });
                let has_clip = tl.has_any_clip();
                if has_emitter || has_clip {
                    Some((tl_idx, t.start_time.max(0) as f32))
                } else {
                    None
                }
            });

        if let Some((tl_idx, st_off)) = trgr_tl {
            Self::activate_triggered_timeline(eff, tl_idx, st_off);
        } else if was_holding_loop
            && eff.emitters.iter().any(|em| {
                eff.doc
                    .emitters
                    .get(em.emit_idx)
                    .is_some_and(|ed| ed.loop_end > ed.loop_start)
                    || em.particles.iter().any(|p| {
                        eff.doc
                            .particles
                            .get(p.ptcl_idx)
                            .is_some_and(|pt| pt.loop_end > pt.loop_start)
                    })
            })
        {
            const UNLOOP_WIND_DOWN_SEC: f32 = 0.33;
            eff.timeline.bound_anim_id = None;
            eff.suppress_scheduled_timelines = true;
            eff.timeline.duration_sec = eff
                .timeline
                .duration_sec
                .max((eff.timeline.elapsed_sec + UNLOOP_WIND_DOWN_SEC + 0.05).min(eff.max_duration_sec));
            for em in &mut eff.emitters {
                if em.wind_down.is_none() {
                    em.wind_down = Some((0.0, UNLOOP_WIND_DOWN_SEC));
                }
                em.life_frames = em.life_frames.min(em.age_frames);
                for p in &mut em.particles {
                    if let Some(pt_def) = eff.doc.particles.get(p.ptcl_idx) {
                        if pt_def.loop_end > pt_def.loop_start {
                            p.age_frames = p.age_frames.max(pt_def.loop_end as f32);
                        }
                    }
                }
            }
        } else {
            let _ = eff.timeline.notify_roll();
        }
    }

    /// Trigger smooth fade-out (~140 ms) on all currently attached effects when the player rolls.
    /// Detached linear/spline projectiles, placed world-locked fields, and roll-immune companion/loop
    /// effects are unaffected.
    pub fn notify_player_roll(&mut self) {
        let mut interrupted_any = false;
        for cast in &mut self.casts {
            if !cast.world_locked_field && !cast.roll_immune {
                let _ = cast.timeline.notify_roll();
            }
        }
        for eff in &mut self.effects {
            if !eff.world_locked_field && !eff.roll_immune && eff.timeline.notify_roll() {
                interrupted_any = true;
            }
        }
        if interrupted_any {
            self.roll_interrupts = self.roll_interrupts.saturating_add(1);
        }
    }

    /// Advance all active skill timelines, binders, emitters, particles, and fade-outs by `dt_sec`.
    #[allow(clippy::too_many_arguments)]
    fn spawn_effect(
        cast_id: u64,
        skill_id: u32,
        trig: &LoadedAvfxTrigger,
        origin: Vec3,
        fwd: Vec3,
        launch_skeleton: PlayerSkeletonSnapshot,
        is_projectile_skill: bool,
        projectile_range: f32,
        projectile_goal_pos: Option<Vec3>,
        target_world_pos: Option<Vec3>,
        target_height_scale: f32,
        bound_anim_id: Option<i32>,
        spawn_offset_sec: f32,
        preserve_raw_sttm: bool,
        hold_cast_loop: bool,
    ) -> ActiveAvfxEffect {
        let doc = Arc::clone(&trig.doc);
        let is_detached_projectile = doc.binders.iter().any(is_true_projectile_binder);
        // Data-driven Target detection from AVFX `Bind.PrpS.BPT == 1` (or TMB actor_type == 2).
        let is_target_effect = trig.is_target_only();

        // For standing-still skills (no custom HKX yet), skip leading internal StTm so VFX fires crisply.
        // When paired with a real FFXIV `.hkx`, preserve raw FFXIV `StTm` for exact animation lockstep!
        let active_tls = scheduled_timelines(&doc);
        let timeline_time_bias = if preserve_raw_sttm || trig.native_spell {
            0.0
        } else {
            let min_st = active_tls
                .iter()
                .filter_map(|&(ti, sched_st)| doc.timelines.get(ti).map(|tl| (tl, sched_st)))
                .flat_map(|(tl, sched_st)| {
                    tl.items
                        .iter()
                        .filter(|i| i.enabled && i.emitter_idx >= 0)
                        .map(move |i| sched_st + i.start_time.max(0) as f32)
                })
                .fold(f32::MAX, f32::min);
            if min_st.is_finite() && min_st > 0.0 {
                min_st
            } else {
                0.0
            }
        };

        let doc_ref = &doc;
        let max_tl_end = active_tls
            .iter()
            .filter_map(|&(ti, sched_st)| doc_ref.timelines.get(ti).map(|tl| (tl, sched_st)))
            .flat_map(|(tl, sched_st)| {
                tl.items
                    .iter()
                    .filter(|i| i.enabled && i.emitter_idx >= 0)
                    .map(move |i| {
                        let st = i.start_time.max(0) as f32;
                        let mut ed = if i.end_time > i.start_time {
                            i.end_time as f32
                        } else {
                            st + 60.0
                        };
                        if let Some(em_def) = doc_ref.emitters.get(i.emitter_idx as usize) {
                            for p_item in &em_def.particles {
                                if !p_item.enabled || p_item.target_idx < 0 {
                                    continue;
                                }
                                if let Some(pt_def) = doc_ref.particles.get(p_item.target_idx as usize) {
                                    if pt_def.infinite_life {
                                        continue;
                                    }
                                    let pt_life = if p_item.override_life && p_item.override_life_val > 0 {
                                        (p_item.override_life_val as f32).clamp(8.0, MAX_ITEM_LIFE_FRAMES)
                                    } else {
                                        pt_def.life.clamp(8.0, MAX_ITEM_LIFE_FRAMES)
                                    };
                                    let delay = p_item.start_frame.max(0) as f32
                                        + p_item.generate_delay.max(0) as f32;
                                    ed = ed.max(st + delay + pt_life);
                                }
                            }
                        }
                        sched_st + ed
                    })
            })
            .fold(60.0f32, f32::max);
        let duration_sec = if hold_cast_loop {
            MAX_EFFECT_DURATION_SEC
        } else {
            (max_tl_end / TIMELINE_FPS).clamp(0.5, 10.0)
        };

        // W02c Gate a: Bind `t0t` target impact effects onto the real locked/hit target's world
        // coordinates when available; gracefully fall back to `fwd * 2.0` / `fwd * projectile_range`.
        let launch_origin = if is_target_effect {
            if let Some(tp) = target_world_pos.filter(|p| p.is_finite()) {
                tp
            } else if is_projectile_skill {
                origin + fwd * projectile_range
            } else {
                origin + fwd * 2.0
            }
        } else {
            origin
        };

        let mut timeline = ActionTimeline::new(cast_id, skill_id, duration_sec, is_detached_projectile);
        if let Some(anim_id) = bound_anim_id {
            if !is_detached_projectile {
                timeline.bind_external_anim(anim_id);
            }
        }

        ActiveAvfxEffect {
            effect_path: trig.trigger.path.clone(),
            revision_scale: Vec3::ONE,
            doc,
            timeline,
            spawn_offset_sec: spawn_offset_sec.max(0.0),
            synced_dt_frames: None,
            is_target_effect,
            native_spell: trig.native_spell,
            weapon_bind_point: trig.trigger.bind_point_1,
            target_ground: target_world_pos,
            target_height_scale: target_height_scale.clamp(0.75, 2.2),
            caster_origin: origin,
            launch_origin,
            launch_forward: fwd,
            launch_skeleton,
            spline_launch_skeleton: None,
            projectile_range,
            projectile_goal_pos,
            tmb_scale: Vec3::from(trig.trigger.scale),
            tmb_pos: Vec3::from(trig.trigger.position),
            tmb_rot: avfx_euler_quat(Vec3::from(trig.trigger.rotation) * (std::f32::consts::PI / 180.0), 0),
            timeline_time_bias,
            timeline_start_window: None,
            suppress_scheduled_timelines: false,
            hold_cast_loop,
            world_locked_field: false,
            roll_immune: false,
            companion_source_bound: false,
            override_source_skeleton: None,
            dynamic_endpoints: false,
            max_duration_sec: MAX_EFFECT_DURATION_SEC,
            extra_triggered_timelines: Vec::new(),
            ended_by_clip: false,
            timeline_item_spawned: Vec::new(),
            next_emitter_uid: 0,
            emitters: Vec::new(),
            last_world_pos: launch_origin,
        }
    }

}

#[path = "sim_binder.rs"]
mod binder;
#[path = "sim_mesh.rs"]
mod mesh;
#[path = "sim_polyline.rs"]
mod polyline;
#[path = "sim_probe.rs"]
mod probe;
#[path = "sim_update.rs"]
mod update;
#[cfg(test)]
#[path = "sim_tests.rs"]
mod tests;
#[cfg(test)]
#[path = "maintenance_tests.rs"]
mod maintenance_tests;
#[cfg(test)]
#[path = "timeline_clip_tests.rs"]
mod timeline_clip_tests;
#[cfg(test)]
#[path = "decal_ring_tests.rs"]
mod decal_ring_tests;

pub use probe::ParticleFrameProbe;
