//! Gate c: Pure Rust geometric hit-detection engine consuming `W02a`'s unified `ActionTimeline`.
//!
//! - **Single clock**: Strictly queries `ActionTimeline` (`in_frame_window` / `cancelled_by_roll` /
//!   `cast_id` / `bound_anim_id`). Never creates a parallel timer for melee casts.
//! - **4 geometry primitives**:
//!   1. `MeleeCone` (single-target or wide AoE sector + capsule radius + Y-band overlap)
//!   2. `CircleAoe` (360° radius + capsule radius + Y-band overlap)
//!   3. `LineObb` (forward OBB length/half-width + capsule radius + Y-band overlap)
//!   4. `Projectile` (`Enpi`: swept 3D segment-vs-capsule collision, immune to player roll,
//!      detonates impact `t0t` AVFX & terminates on first hit)
//! - **Single-hit dedup**: `(cast_id, TargetHandleKey)` set prevents multi-frame double hits.
//! - **Zero ghost damage**: roll-cancelled attached `ActionTimeline` immediately closes hit windows.

use std::collections::HashSet;
use std::sync::Arc;

use glam::Vec3;
use parking_lot::Mutex;

use crate::combat::damage_bridge::DamageRequest;
use crate::combat::events::HitEmphasis;
use crate::combat::profile::{compute_canonical_hit_params, HitGeometry, SkillHitProfile};
use crate::combat::target::TargetHandleKey;
use crate::combat::world_scan::{ScannedTarget, MAX_SCANNED_TARGET_HEIGHT_M, MAX_SCANNED_TARGET_RADIUS_M};
use crate::ffxiv_assets::DamageType;
use crate::timeline::ActionTimeline;

/// Vertical 3D capsule overlap check: target capsule `[target.pos.y, target.pos.y + target.height]`
/// vs attack vertical band `[origin_y + y_min, origin_y + y_max]`.
/// Prevents hitting across floors while cleanly intersecting tall bosses.
#[inline]
pub fn overlaps_vertical_capsule(
    origin_y: f32,
    y_min_offset: f32,
    y_max_offset: f32,
    target: &ScannedTarget,
) -> bool {
    let atk_min = origin_y + y_min_offset;
    let atk_max = origin_y + y_max_offset;
    let tgt_min = target.pos.y;
    let tgt_max = target.pos.y + target.height.max(0.4);
    atk_min <= tgt_max && atk_max >= tgt_min
}

#[inline]
fn horiz_forward(fwd: Vec3) -> Vec3 {
    let f = Vec3::new(fwd.x, 0.0, fwd.z).normalize_or_zero();
    if f.length_squared() < 1e-4 {
        Vec3::Z
    } else {
        f
    }
}

/// Extra melee horizontal reach tolerance for elongated/mounted large bosses (`radius >= 0.95m`,
/// e.g. Tree Sentinel's ~3.4m warhorse where `target.pos` sits at horse center while the player
/// attacks the head or hindquarters). Zero effect on normal humanoid targets (`radius < 0.95m`).
#[inline]
fn large_target_reach_pad(target: &ScannedTarget) -> f32 {
    if target.radius >= 0.95 {
        LARGE_TARGET_REACH_PAD_M
    } else {
        0.0
    }
}

const LARGE_TARGET_REACH_PAD_M: f32 = 0.65;

/// 1. Horizontal distance + facing cone check with capsule radius inflation + Y-axis overlap.
pub fn intersects_melee_cone(
    origin: Vec3,
    fwd: Vec3,
    range: f32,
    half_angle_deg: f32,
    y_min_offset: f32,
    y_max_offset: f32,
    target: &ScannedTarget,
) -> bool {
    if !overlaps_vertical_capsule(origin.y, y_min_offset, y_max_offset, target) {
        return false;
    }
    let dx = target.pos.x - origin.x;
    let dz = target.pos.z - origin.z;
    let dist_sq = dx * dx + dz * dz;
    let eff_r = target.radius + large_target_reach_pad(target);
    let eff_range = range + eff_r;
    if dist_sq > eff_range * eff_range {
        return false;
    }
    let dist = dist_sq.sqrt();
    // Point-blank overlap inside target capsule always connects regardless of angle jitter.
    if dist <= (eff_r + 0.35) {
        return true;
    }
    let f = horiz_forward(fwd);
    let to_dir = Vec3::new(dx / dist, 0.0, dz / dist);
    let cos_angle = f.dot(to_dir).clamp(-1.0, 1.0);
    // Inflate half-angle slightly by target capsule angular width `atan(r / dist)`.
    let angular_margin = (eff_r / dist).atan();
    let max_half_rad = half_angle_deg.to_radians() + angular_margin;
    cos_angle >= max_half_rad.min(std::f32::consts::PI).cos()
}

/// 2. 360-degree circular AoE check with capsule radius + Y-axis overlap.
pub fn intersects_circle_aoe(
    origin: Vec3,
    radius: f32,
    y_min_offset: f32,
    y_max_offset: f32,
    target: &ScannedTarget,
) -> bool {
    if !overlaps_vertical_capsule(origin.y, y_min_offset, y_max_offset, target) {
        return false;
    }
    let dx = target.pos.x - origin.x;
    let dz = target.pos.z - origin.z;
    let eff_r = radius + target.radius + large_target_reach_pad(target);
    (dx * dx + dz * dz) <= eff_r * eff_r
}

/// 3. Forward Line OBB check (`[0..=length]` along `fwd`, `[-half_width..=+half_width]` laterally)
/// with capsule radius + Y-axis overlap.
pub fn intersects_line_obb(
    origin: Vec3,
    fwd: Vec3,
    length: f32,
    half_width: f32,
    y_min_offset: f32,
    y_max_offset: f32,
    target: &ScannedTarget,
) -> bool {
    if !overlaps_vertical_capsule(origin.y, y_min_offset, y_max_offset, target) {
        return false;
    }
    let f = horiz_forward(fwd);
    let right = Vec3::Y.cross(f).normalize();
    let rel_x = target.pos.x - origin.x;
    let rel_z = target.pos.z - origin.z;
    let along = rel_x * f.x + rel_z * f.z;
    let lateral = (rel_x * right.x + rel_z * right.z).abs();
    let eff_r = target.radius + large_target_reach_pad(target);
    along >= -eff_r
        && along <= (length + eff_r)
        && lateral <= (half_width + eff_r)
}

/// 4. Swept 3D line-segment vs vertical capsule collision for fast detached projectiles (`Enpi`).
/// Returns `Some(t)` (`0.0..=1.0` along segment) if the segment intersects the target capsule.
pub fn intersects_projectile_segment(
    seg_start: Vec3,
    seg_end: Vec3,
    proj_radius: f32,
    target: &ScannedTarget,
) -> Option<f32> {
    let seg = seg_end - seg_start;
    let seg_len_sq_xz = seg.x * seg.x + seg.z * seg.z;
    let t = if seg_len_sq_xz < 1e-6 {
        0.0
    } else {
        (((target.pos.x - seg_start.x) * seg.x + (target.pos.z - seg_start.z) * seg.z)
            / seg_len_sq_xz)
            .clamp(0.0, 1.0)
    };
    let closest = seg_start + seg * t;
    let dx = closest.x - target.pos.x;
    let dz = closest.z - target.pos.z;
    let eff_r = proj_radius + target.radius;
    if (dx * dx + dz * dz) > eff_r * eff_r {
        return None;
    }
    // Vertical capsule check with projectile radius margin
    let tgt_min = target.pos.y - proj_radius;
    let tgt_max = target.pos.y + target.height.max(0.4) + proj_radius;
    if closest.y >= tgt_min && closest.y <= tgt_max {
        Some(t)
    } else {
        None
    }
}

fn intersects_attached_profile(
    profile: &SkillHitProfile,
    player_pos: Vec3,
    player_fwd: Vec3,
    target: &ScannedTarget,
) -> bool {
    let y_min = profile.y_min_offset;
    let y_max = profile.y_max_offset;
    match profile.shape {
        HitGeometry::MeleeCone { range, half_angle_deg } => {
            intersects_melee_cone(player_pos, player_fwd, range, half_angle_deg, y_min, y_max, target)
        }
        HitGeometry::CircleAoe { radius } => {
            intersects_circle_aoe(player_pos, radius, y_min, y_max, target)
        }
        HitGeometry::LineObb { length, half_width } => {
            intersects_line_obb(player_pos, player_fwd, length, half_width, y_min, y_max, target)
        }
        HitGeometry::Projectile { .. }
        | HitGeometry::TargetPoint { .. }
        | HitGeometry::GroundZone { .. } => false,
    }
}

#[derive(Debug, Clone, Copy)]
enum StartupHitState {
    Pending,
    UseLiveGeometry,
    Miss,
    Confirmed {
        request: u64,
        anim: i32,
        time: f32,
        target: Option<ScannedTarget>,
    },
    Ended,
}

/// A cast's read-only link to its simulation-side startup verdict and animation clock.
#[derive(Debug, Clone)]
pub struct StartupHitBinding(Arc<Mutex<StartupHitState>>);

/// Only the dispatched animation request can publish the verdict for this binding.
pub(crate) struct StartupHitProbe {
    binding: StartupHitBinding,
    profile: &'static SkillHitProfile,
    target: TargetHandleKey,
}

impl StartupHitProbe {
    pub(crate) fn new(
        profile: &'static SkillHitProfile,
        target: TargetHandleKey,
    ) -> (Self, StartupHitBinding) {
        let binding = StartupHitBinding(Arc::new(Mutex::new(StartupHitState::Pending)));
        (Self { binding: binding.clone(), profile, target }, binding)
    }

    pub(crate) fn capture(
        &mut self,
        request: u64,
        anim: i32,
        time: f32,
        player_pos: Vec3,
        player_fwd: Vec3,
        target: Option<ScannedTarget>,
    ) {
        let mut state = self.binding.0.lock();
        if !matches!(*state, StartupHitState::Pending) {
            return;
        }
        let target = target.filter(|t| t.handle == self.target && t.hp > 0);
        let hit = self.profile.bound_anim_segments.is_some_and(|(id, _)| id == anim)
            && target.as_ref().is_some_and(|t| {
                intersects_attached_profile(self.profile, player_pos, player_fwd, t)
            });
        *state = if hit {
            StartupHitState::Confirmed { request, anim, time, target }
        } else {
            StartupHitState::Miss
        };
        drop(state);
        crate::logging::log_info(&format!(
            "W08c R5 startup snapshot request={request} action={} anim={anim} t={time:.3} target={:?} hit={hit} player_pos={player_pos:?} player_fwd={player_fwd:?} capsule={target:?}",
            self.profile.action_id, self.target
        ));
    }

    pub(crate) fn update(&mut self, time: f32, target: Option<ScannedTarget>) {
        if let StartupHitState::Confirmed {
            time: clock, target: capsule, ..
        } = &mut *self.binding.0.lock()
        {
            *clock = time;
            *capsule = target.filter(|t| t.handle == self.target && t.hp > 0);
        }
    }

    pub(crate) fn use_live_geometry(&mut self) {
        *self.binding.0.lock() = StartupHitState::UseLiveGeometry;
    }
}

impl Drop for StartupHitProbe {
    fn drop(&mut self) {
        let mut state = self.binding.0.lock();
        if !matches!(*state, StartupHitState::UseLiveGeometry) {
            *state = StartupHitState::Ended;
        }
    }
}

/// Active cast tracked by `CombatHitEngine`, bound 1:1 to a `cast_id` / `ActionTimeline`.
#[derive(Debug, Clone)]
pub struct ActiveCombatCast {
    pub cast_id: u64,
    pub profile: &'static SkillHitProfile,
    pub potency: u32,
    pub damage_mult: f32,
    pub baseline_ar: f32,
    /// Local clock for casts without an AVFX timeline and casts bound to a startup verdict.
    pub fallback_timeline: ActionTimeline,
    pub locked_target_at_cast: Option<TargetHandleKey>,
    /// Detached projectile flight state (`Some` only for `HitGeometry::Projectile`).
    pub projectile: Option<ActiveProjectileState>,
    /// Anchored ground-zone field state (`Some` only for `HitGeometry::GroundZone`).
    pub ground_zone: Option<ActiveGroundZoneState>,
    pub completed: bool,
    startup_hit: Option<StartupHitBinding>,
    locked_melee: bool,
    melee_origin: Option<(Vec3, Vec3)>,
    secondary_damage: Option<(f32, Option<TargetHandleKey>)>,
}

impl ActiveCombatCast {
    fn damage_weight_for(&mut self, target: TargetHandleKey, weight: f32) -> f32 {
        if let Some((multiplier, primary)) = &mut self.secondary_damage {
            if *primary.get_or_insert(target) != target {
                return weight * *multiplier;
            }
        }
        weight
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ActiveGroundZoneState {
    pub center: Vec3,
    pub radius: f32,
    pub tick_interval_sec: f32,
    pub duration_sec: f32,
    pub elapsed_sec: f32,
    pub next_tick_sec: f32,
    pub ticks_emitted: usize,
    start_frame: f32,
    periodic: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct ActiveProjectileState {
    pub launched: bool,
    pub pos: Vec3,
    pub dir: Vec3,
    pub traveled: f32,
    pub max_range: f32,
    pub speed_mps: f32,
    pub radius: f32,
    pub launch_frame: f32,
    pub bound_launch_frame: f32,
}

/// Real enemy hit event emitted for spawning authentic FFXIV `t0t` impact AVFX right on the struck target.
#[derive(Debug, Clone, Copy)]
pub struct HitImpactVfxEvent {
    pub cast_id: u64,
    pub action_id: u32,
    pub hit_ground_pos: Vec3,
    pub capsule_height: f32,
    pub hit_dir: Vec3,
    pub segment_idx: usize,
    pub total_segments: usize,
}

/// Output produced by one tick of `CombatHitEngine::evaluate`.
#[derive(Debug, Clone, Default)]
pub struct CombatStepOutput {
    pub damage_requests: Vec<DamageRequest>,
    /// Cast ID at the corresponding damage request index, used for once-per-cast hit rewards.
    pub damage_request_cast_ids: Vec<u64>,
    /// Targets hit by a DoT-applying skill (`(target_handle, baseline_ar, damage_mult, action_id)`).
    pub dot_applications: Vec<(TargetHandleKey, f32, f32, u32)>,
    /// Detached projectile collisions that should detonate `t0t` AVFX & stop flight (`(cast_id, hit_ground_pos, capsule_height)`).
    pub projectile_detonations: Vec<(u64, Vec3, f32)>,
    /// Every real non-projectile enemy strike (including each multi-hit segment & AoE target) for hit-driven `t0t` VFX.
    pub hit_impacts: Vec<HitImpactVfxEvent>,
}

impl CombatStepOutput {
    fn push_damage(&mut self, cast_id: u64, request: DamageRequest) {
        self.damage_requests.push(request);
        self.damage_request_cast_ids.push(cast_id);
    }
}

/// Pure Rust combat hit-detection engine (zero engine singletons; 100% deterministic & TDD-testable).
pub struct CombatHitEngine {
    casts: Vec<ActiveCombatCast>,
    /// `(cast_id, segment_idx, target_handle)` per-segment single-hit deduplication set.
    hit_dedup: HashSet<(u64, usize, TargetHandleKey)>,
    total_hits_emitted: u64,
    total_roll_cancelled_casts: u64,
}

impl Default for CombatHitEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl CombatHitEngine {
    pub fn new() -> Self {
        Self {
            casts: Vec::new(),
            hit_dedup: HashSet::new(),
            total_hits_emitted: 0,
            total_roll_cancelled_casts: 0,
        }
    }

    pub fn active_cast_count(&self) -> usize {
        self.casts.len()
    }

    pub(crate) fn ground_zone_scan_radius(&self, player_pos: Vec3, baseline: f32) -> f32 {
        self.casts.iter().filter(|cast| !cast.completed)
            .filter_map(|cast| Some((cast, cast.ground_zone.as_ref()?)))
            .fold(baseline, |radius, (cast, zone)| {
                // The scanner filters target centers spherically. Cover every capsule
                // that can intersect the ground zone's horizontal and vertical bands.
                let horizontal = zone.radius + MAX_SCANNED_TARGET_RADIUS_M + LARGE_TARGET_REACH_PAD_M;
                let vertical = (cast.profile.y_min_offset - MAX_SCANNED_TARGET_HEIGHT_M)
                    .abs()
                    .max(cast.profile.y_max_offset.abs());
                radius.max(player_pos.distance(zone.center) + horizontal.hypot(vertical))
            })
    }

    pub fn total_hits_emitted(&self) -> u64 {
        self.total_hits_emitted
    }

    pub fn total_roll_cancelled_casts(&self) -> u64 {
        self.total_roll_cancelled_casts
    }

    pub fn clear(&mut self) {
        self.casts.clear();
        self.hit_dedup.clear();
    }

    /// Register a newly executed skill cast linked to `cast_id` (`ActionTimeline`) using a
    /// job-supplied static `SkillHitProfile` and damage multiplier (`1.0` neutral, e.g. `1.13` Fugetsu).
    #[allow(clippy::too_many_arguments)]
    pub fn register_cast(
        &mut self,
        cast_id: u64,
        profile: &'static SkillHitProfile,
        combo_hit: bool,
        enhanced: bool,
        damage_mult: f32,
        baseline_ar: f32,
        player_pos: Vec3,
        player_fwd: Vec3,
        locked_target: Option<(TargetHandleKey, Vec3)>,
    ) -> bool {
        let action_id = profile.action_id;
        let potency = profile.effective_potency(combo_hit, enhanced);
        let is_detached = matches!(
            profile.shape,
            HitGeometry::Projectile { .. }
                | HitGeometry::TargetPoint { .. }
                | HitGeometry::GroundZone { .. }
        );

        let projectile = match profile.shape {
            HitGeometry::Projectile {
                max_range,
                speed_mps,
                radius,
                launch_frame,
                bound_launch_frame,
            } => {
                let start = player_pos + Vec3::Y * 1.15;
                let dir = if let Some((_, tgt_center)) = locked_target {
                    let delta = tgt_center - start;
                    if delta.length_squared() > 1e-4 {
                        delta.normalize()
                    } else {
                        horiz_forward(player_fwd)
                    }
                } else {
                    horiz_forward(player_fwd)
                };
                Some(ActiveProjectileState {
                    launched: false,
                    pos: start,
                    dir,
                    traveled: 0.0,
                    max_range,
                    speed_mps,
                    radius,
                    launch_frame,
                    bound_launch_frame,
                })
            }
            _ => None,
        };

        let ground_zone = match profile.shape {
            HitGeometry::GroundZone {
                max_range,
                radius,
                tick_interval_sec,
                duration_sec,
            } => {
                let center = if let Some((_, tgt_pos)) = locked_target {
                    let delta = Vec3::new(tgt_pos.x - player_pos.x, 0.0, tgt_pos.z - player_pos.z);
                    let dist = delta.length();
                    if dist > max_range && dist > 1e-4 {
                        player_pos + (delta / dist) * max_range
                    } else {
                        Vec3::new(tgt_pos.x, player_pos.y, tgt_pos.z)
                    }
                } else {
                    player_pos + horiz_forward(player_fwd) * (max_range * 0.4).min(8.0)
                };
                Some(ActiveGroundZoneState {
                    center,
                    radius: radius.max(0.5),
                    tick_interval_sec: tick_interval_sec.max(0.25),
                    duration_sec: duration_sec.max(0.25),
                    elapsed_sec: 0.0,
                    next_tick_sec: 0.0,
                    ticks_emitted: 0,
                    start_frame: 0.0,
                    periodic: false,
                })
            }
            _ => None,
        };

        self.casts.push(ActiveCombatCast {
            cast_id,
            profile,
            potency,
            damage_mult,
            baseline_ar,
            fallback_timeline: ActionTimeline::new(cast_id, action_id, 2.5, is_detached),
            locked_target_at_cast: locked_target.map(|(h, _)| h),
            projectile,
            ground_zone,
            completed: false,
            startup_hit: None,
            locked_melee: false,
            melee_origin: None,
            secondary_damage: None,
        });
        true
    }

    pub fn bind_startup_hit(&mut self, cast_id: u64, binding: StartupHitBinding) {
        if let Some(cast) = self.casts.iter_mut().rfind(|cast| cast.cast_id == cast_id) {
            cast.startup_hit = Some(binding);
        }
    }

    /// Detach an independent companion attack from player dodge-roll cancellation and anchor its
    /// hit geometry origin/facing to the companion's world pose.
    pub fn bind_companion_origin(&mut self, cast_id: u64, origin: Vec3, forward: Vec3) {
        if let Some(cast) = self.casts.iter_mut().rfind(|cast| cast.cast_id == cast_id) {
            cast.fallback_timeline.is_detached = true;
            cast.melee_origin = Some((origin, forward));
        }
    }

    /// A targeted mobility strike cannot transfer to another enemy. A retreat
    /// may use its pre-movement origin while the attack remains cancellable.
    pub fn bind_locked_melee(&mut self, cast_id: u64, origin: Option<(Vec3, Vec3)>) {
        if let Some(cast) = self.casts.iter_mut().rfind(|cast| cast.cast_id == cast_id) {
            cast.locked_melee = true;
            cast.melee_origin = origin;
        }
    }

    /// Preserve the first struck target at full potency for one cast, including across frames.
    pub fn set_secondary_damage_multiplier(&mut self, cast_id: u64, multiplier: f32) {
        if let Some(cast) = self.casts.iter_mut().rfind(|cast| cast.cast_id == cast_id) {
            cast.secondary_damage = Some((multiplier, None));
        }
    }

    /// A world field spends its potency across periodic ticks after the initial interval.
    pub fn mark_periodic_ground_damage(&mut self, cast_id: u64) {
        let Some(zone) = self.casts.iter_mut().rfind(|cast| cast.cast_id == cast_id)
            .and_then(|cast| cast.ground_zone.as_mut()) else { return };
        zone.periodic = true;
        zone.next_tick_sec = zone.tick_interval_sec;
    }

    /// Anchor an already validated point and defer its first tick to the release timeline.
    pub fn bind_ground_zone_landing(&mut self, cast_id: u64, center: Vec3, start_frame: f32) {
        if let Some(cast) = self.casts.iter_mut().rfind(|cast| cast.cast_id == cast_id) {
            if let Some(zone) = &mut cast.ground_zone {
                zone.center = center;
                zone.start_frame = start_frame;
                cast.fallback_timeline.is_detached = false;
                cast.fallback_timeline.duration_sec =
                    cast.fallback_timeline.duration_sec.max(start_frame / 30.0 + 1.0);
            }
        }
    }

    /// Notify fallback timelines on player roll (attached casts close immediately -> zero ghost damage;
    /// detached `Enpi` projectiles are immune!).
    pub fn notify_player_roll(&mut self) {
        for cast in &mut self.casts {
            if cast.fallback_timeline.notify_roll() {
                cast.completed = true;
                self.total_roll_cancelled_casts = self.total_roll_cancelled_casts.saturating_add(1);
            }
        }
    }

    /// Evaluate all active casts against `targets` using the authoritative `ActionTimeline` lookup
    /// (`timeline_lookup(cast_id)` returns the live `AvfxPlayer` `ActionTimeline` when present).
    pub fn evaluate<'a, F>(
        &mut self,
        dt_sec: f32,
        player_pos: Vec3,
        player_fwd: Vec3,
        targets: &[ScannedTarget],
        timeline_lookup: F,
    ) -> CombatStepOutput
    where
        F: Fn(u64) -> Option<&'a ActionTimeline>,
    {
        let mut out = CombatStepOutput::default();
        let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec.clamp(0.0, 0.1)
        } else {
            0.0
        };

        for cast in &mut self.casts {
            if cast.completed {
                continue;
            }

            let startup_state = cast.startup_hit.as_ref().map(|binding| *binding.0.lock());
            let (tl_snapshot, startup_request, startup_target) = match startup_state {
                Some(StartupHitState::Pending) => continue,
                Some(StartupHitState::Miss | StartupHitState::Ended) => {
                    cast.completed = true;
                    continue;
                }
                Some(StartupHitState::Confirmed { request, anim, time, target }) => {
                    cast.fallback_timeline.bind_external_anim(anim);
                    cast.fallback_timeline.sync_external_anim(anim, time);
                    (cast.fallback_timeline.clone(), Some(request), target)
                }
                None | Some(StartupHitState::UseLiveGeometry) => {
                    // Advance fallback only in the absence of an active AVFX timeline.
                    let timeline = if let Some(ext) = timeline_lookup(cast.cast_id) {
                        ext.clone()
                    } else {
                        cast.fallback_timeline.step(dt);
                        cast.fallback_timeline.clone()
                    };
                    (timeline, None, None)
                }
            };

            // Attached cast cancelled by roll -> IMMEDIATELY close hit window (ZERO ghost damage!)
            if tl_snapshot.cancelled_by_roll && !tl_snapshot.is_detached {
                cast.completed = true;
                self.total_roll_cancelled_casts = self.total_roll_cancelled_casts.saturating_add(1);
                continue;
            }

            let segments = cast.profile.active_segments(tl_snapshot.bound_anim_id);
            let max_end_frame = cast.profile.max_end_frame(tl_snapshot.bound_anim_id);

            // Detached Projectile path (`Enpi`)
            if let Some(ref mut proj) = cast.projectile {
                let eff_launch_frame = if tl_snapshot.bound_anim_id.is_some() {
                    proj.bound_launch_frame
                } else {
                    proj.launch_frame
                };
                if !proj.launched {
                    if tl_snapshot.frame_30fps >= eff_launch_frame {
                        proj.launched = true;
                        proj.pos = player_pos + Vec3::Y * 1.15;
                        // Refresh exact 3D pitch direction toward live locked target's torso at launch!
                        if let Some(lock_h) = cast.locked_target_at_cast {
                            if let Some(tgt) = targets.iter().find(|t| t.handle == lock_h) {
                                let delta = tgt.center_pos() - proj.pos;
                                if delta.length_squared() > 1e-4 {
                                    proj.dir = delta.normalize();
                                }
                            }
                        }
                    } else {
                        continue;
                    }
                }

                let step_dist = proj.speed_mps * dt;
                let seg_start = proj.pos;
                let seg_end = seg_start + proj.dir * step_dist;

                // Find earliest colliding hostile capsule along swept segment `[seg_start, seg_end]`
                let mut best_hit: Option<(f32, &ScannedTarget)> = None;
                for tgt in targets {
                    if self.hit_dedup.contains(&(cast.cast_id, 0, tgt.handle)) {
                        continue;
                    }
                    if let Some(t) =
                        intersects_projectile_segment(seg_start, seg_end, proj.radius, tgt)
                    {
                        if best_hit.map(|(bt, _)| t < bt).unwrap_or(true) {
                            best_hit = Some((t, tgt));
                        }
                    }
                }

                if let Some((t, tgt)) = best_hit {
                    self.hit_dedup.insert((cast.cast_id, 0, tgt.handle));
                    let hit_point = seg_start + (seg_end - seg_start) * t;
                    let (pre_def_phys, post_weight) = compute_canonical_hit_params(
                        cast.potency,
                        cast.baseline_ar,
                        cast.damage_mult,
                        1.0,
                    );
                    let dl = segments.first().map(|s| s.damage_level).unwrap_or(1);
                    out.push_damage(cast.cast_id, DamageRequest {
                        target_handle: tgt.handle,
                        phys_damage: pre_def_phys,
                        post_defense_weight: post_weight,
                        poise_damage: cast.profile.poise_damage,
                        damage_level: dl,
                        hit_pos: hit_point,
                        hit_dir: proj.dir,
                        is_dot: false,
                        action_id: cast.profile.action_id,
                        damage_type: DamageType::None,
                        hit_emphasis: HitEmphasis::from_combat_params(cast.potency, dl, false),
                        source_label: cast.profile.label,
                    });
                    out.projectile_detonations
                        .push((cast.cast_id, tgt.pos, tgt.height));
                    self.total_hits_emitted = self.total_hits_emitted.saturating_add(1);
                    cast.completed = true;
                } else {
                    proj.pos = seg_end;
                    proj.traveled += step_dist;
                    if proj.traveled >= proj.max_range {
                        cast.completed = true;
                    }
                }
                continue;
            }

            // Ground-targeted / Area-field zone path (`HitGeometry::GroundZone`):
            if let Some(ref mut gz) = cast.ground_zone {
                if gz.ticks_emitted == 0 && tl_snapshot.frame_30fps < gz.start_frame {
                    continue;
                }
                gz.elapsed_sec += dt;
                while gz.elapsed_sec + 1e-4 >= gz.next_tick_sec
                    && gz.next_tick_sec <= gz.duration_sec + 1e-4
                {
                    let tick_idx = gz.ticks_emitted;
                    gz.ticks_emitted = gz.ticks_emitted.saturating_add(1);
                    gz.next_tick_sec += gz.tick_interval_sec;
                    let total_ticks = ((gz.duration_sec / gz.tick_interval_sec).floor() as usize)
                        .saturating_add(usize::from(!gz.periodic));
                    let weight = 1.0 / (total_ticks.max(1) as f32);
                    let (seg_phys, seg_weight) = compute_canonical_hit_params(
                        cast.potency,
                        cast.baseline_ar,
                        cast.damage_mult,
                        weight,
                    );
                    let dl = if gz.periodic { 0 } else { segments.first().map(|s| s.damage_level).unwrap_or(1) };
                    let mut hit_count = 0usize;
                    for tgt in targets {
                        if hit_count >= cast.profile.max_targets {
                            break;
                        }
                        if intersects_circle_aoe(
                            gz.center,
                            gz.radius,
                            cast.profile.y_min_offset,
                            cast.profile.y_max_offset,
                            tgt,
                        ) {
                            hit_count += 1;
                            let hit_dir = Vec3::new(tgt.pos.x - gz.center.x, 0.0, tgt.pos.z - gz.center.z)
                                .normalize_or_zero();
                            out.push_damage(cast.cast_id, DamageRequest {
                                target_handle: tgt.handle,
                                phys_damage: seg_phys,
                                post_defense_weight: if hit_count > 1 {
                                    seg_weight * cast.secondary_damage.map_or(1.0, |(mult, _)| mult)
                                } else { seg_weight },
                                poise_damage: if gz.periodic { 0.0 } else { (cast.profile.poise_damage * weight).max(2.0) },
                                damage_level: dl,
                                hit_pos: tgt.center_pos(),
                                hit_dir,
                                is_dot: gz.periodic,
                                action_id: cast.profile.action_id,
                                damage_type: DamageType::None,
                                hit_emphasis: HitEmphasis::from_combat_params(cast.potency, dl, false),
                                source_label: cast.profile.label,
                            });
                            out.hit_impacts.push(HitImpactVfxEvent {
                                cast_id: cast.cast_id,
                                action_id: cast.profile.action_id,
                                hit_ground_pos: tgt.pos,
                                capsule_height: tgt.height,
                                hit_dir,
                                segment_idx: tick_idx,
                                total_segments: total_ticks,
                            });
                            self.total_hits_emitted = self.total_hits_emitted.saturating_add(1);
                        }
                    }
                }
                if gz.elapsed_sec >= gz.duration_sec {
                    cast.completed = true;
                }
                continue;
            }

            // Target-point caster spell path (`HitGeometry::TargetPoint`):
            if let HitGeometry::TargetPoint {
                max_range,
                aoe_radius,
            } = cast.profile.shape
            {
                if tl_snapshot.frame_30fps > max_end_frame || tl_snapshot.is_expired() {
                    cast.completed = true;
                    continue;
                }
                for (seg_idx, seg) in segments.iter().enumerate() {
                    if !tl_snapshot.in_frame_window(seg.start_frame, seg.end_frame) {
                        continue;
                    }
                    let (cast_pos, cast_fwd) = cast.melee_origin.unwrap_or((player_pos, player_fwd));
                    // Resolve primary target: locked target at cast if alive & within max_range,
                    // else nearest hostile within forward 45-degree cone inside max_range.
                    let primary = cast
                        .locked_target_at_cast
                        .and_then(|h| targets.iter().find(|t| t.handle == h && t.hp > 0))
                        .filter(|t| {
                            let dx = t.pos.x - cast_pos.x;
                            let dz = t.pos.z - cast_pos.z;
                            let eff = max_range + t.radius + large_target_reach_pad(t);
                            (dx * dx + dz * dz) <= eff * eff
                        })
                        .or_else(|| {
                            targets
                                .iter()
                                .filter(|t| {
                                    t.hp > 0
                                        && intersects_melee_cone(
                                            cast_pos,
                                            cast_fwd,
                                            max_range,
                                            45.0,
                                            cast.profile.y_min_offset,
                                            cast.profile.y_max_offset,
                                            t,
                                        )
                                })
                                .min_by(|a, b| {
                                    a.pos
                                        .distance_squared(cast_pos)
                                        .partial_cmp(&b.pos.distance_squared(cast_pos))
                                        .unwrap_or(std::cmp::Ordering::Equal)
                                })
                        });
                    let Some(primary_tgt) = primary else {
                        continue;
                    };
                    let mut chosen: Vec<&ScannedTarget> = Vec::new();
                    if !self
                        .hit_dedup
                        .contains(&(cast.cast_id, seg_idx, primary_tgt.handle))
                    {
                        chosen.push(primary_tgt);
                    }
                    if aoe_radius > 0.0 && cast.profile.max_targets > 1 {
                        let impact_pos = primary_tgt.pos;
                        for tgt in targets {
                            if tgt.handle == primary_tgt.handle
                                || tgt.hp <= 0
                                || self.hit_dedup.contains(&(cast.cast_id, seg_idx, tgt.handle))
                            {
                                continue;
                            }
                            if intersects_circle_aoe(
                                impact_pos,
                                aoe_radius,
                                cast.profile.y_min_offset,
                                cast.profile.y_max_offset,
                                tgt,
                            ) {
                                chosen.push(tgt);
                            }
                        }
                    }
                    let already_hit = self
                        .hit_dedup
                        .iter()
                        .filter(|(cid, sidx, _)| *cid == cast.cast_id && *sidx == seg_idx)
                        .count();
                    let remaining_slots = cast.profile.max_targets.saturating_sub(already_hit);
                    let (seg_phys, seg_weight) = compute_canonical_hit_params(
                        cast.potency,
                        cast.baseline_ar,
                        cast.damage_mult,
                        seg.weight,
                    );
                    let seg_poise = (cast.profile.poise_damage * seg.weight).max(4.0);
                    for tgt in chosen.into_iter().take(remaining_slots) {
                        self.hit_dedup.insert((cast.cast_id, seg_idx, tgt.handle));
                        let hit_dir =
                            Vec3::new(tgt.pos.x - cast_pos.x, 0.0, tgt.pos.z - cast_pos.z)
                                .normalize_or_zero();
                        if cast.profile.applies_dot && seg_idx == 0 {
                            out.dot_applications
                                .push((tgt.handle, cast.baseline_ar, cast.damage_mult, cast.profile.action_id));
                        }
                        if cast.potency > 0 {
                            out.push_damage(cast.cast_id, DamageRequest {
                                target_handle: tgt.handle,
                                phys_damage: seg_phys,
                                post_defense_weight: cast.damage_weight_for(tgt.handle, seg_weight),
                                poise_damage: seg_poise,
                                damage_level: seg.damage_level,
                                hit_pos: tgt.center_pos(),
                                hit_dir,
                                is_dot: false,
                                action_id: cast.profile.action_id,
                                damage_type: DamageType::None,
                                hit_emphasis: HitEmphasis::from_combat_params(
                                    cast.potency,
                                    seg.damage_level,
                                    false,
                                ),
                                source_label: cast.profile.label,
                            });
                        }
                        out.hit_impacts.push(HitImpactVfxEvent {
                            cast_id: cast.cast_id,
                            action_id: cast.profile.action_id,
                            hit_ground_pos: tgt.pos,
                            capsule_height: tgt.height,
                            hit_dir,
                            segment_idx: seg_idx,
                            total_segments: segments.len(),
                        });
                        self.total_hits_emitted = self.total_hits_emitted.saturating_add(1);
                    }
                }
                continue;
            }

            // Attached Melee / AoE / Line OBB path:
            // Strictly driven by the unified `ActionTimeline` (`CSChrTimeActModule::anim_time`) against
            // FFXIV `.tmb` + `t0t`/`c0t` strike-frame windows (zero speed-threshold misfires on spins/sheathing).
            if tl_snapshot.frame_30fps > max_end_frame || tl_snapshot.is_expired() {
                cast.completed = true;
                continue;
            }

            let hit_targets = if startup_request.is_some() {
                startup_target.as_slice()
            } else {
                targets
            };
            let (melee_pos, melee_fwd) = cast.melee_origin.unwrap_or((player_pos, player_fwd));
            for (seg_idx, seg) in segments.iter().enumerate() {
                if !tl_snapshot.in_frame_window(seg.start_frame, seg.end_frame) {
                    continue;
                }

                // Collect all unhit targets for THIS segment intersecting the skill's geometric shape
                let mut candidates: Vec<(bool, f32, &ScannedTarget)> = Vec::new();
                for tgt in hit_targets {
                    if cast.locked_melee && cast.locked_target_at_cast != Some(tgt.handle) {
                        continue;
                    }
                    if self
                        .hit_dedup
                        .contains(&(cast.cast_id, seg_idx, tgt.handle))
                    {
                        continue;
                    }
                    let hit = startup_request.is_some()
                        || intersects_attached_profile(cast.profile, melee_pos, melee_fwd, tgt);
                    if hit {
                        let is_pref =
                            cast.locked_target_at_cast == Some(tgt.handle) || tgt.is_locked;
                        let dist_sq = tgt.pos.distance_squared(player_pos);
                        candidates.push((is_pref, dist_sq, tgt));
                    }
                }

                // Prioritize locked-on target first, then closest target (matters for single-target max_targets == 1)
                candidates.sort_by(|a, b| {
                    b.0.cmp(&a.0)
                        .then_with(|| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
                });

                let already_hit_count = self
                    .hit_dedup
                    .iter()
                    .filter(|(cid, sidx, _)| *cid == cast.cast_id && *sidx == seg_idx)
                    .count();
                let remaining_slots = cast.profile.max_targets.saturating_sub(already_hit_count);

                // Evaluate Elden Ring's non-linear flat defense ONCE at canonical 1H weapon AR
                // (`0.90 * baseline_ar`), then apply potency × buffs × kit-balance × seg.weight
                // linearly post-defense (`ChrAttackData + 0x1E8..+0x1FC`) so both early-game `+0`
                // and endgame `+25` share identical `ATK/DEF` penetration efficiency (`W07c`).
                let (seg_phys, seg_weight) = compute_canonical_hit_params(
                    cast.potency,
                    cast.baseline_ar,
                    cast.damage_mult,
                    seg.weight,
                );
                let seg_poise = (cast.profile.poise_damage * seg.weight).max(4.0);

                for (_, _, tgt) in candidates.into_iter().take(remaining_slots) {
                    self.hit_dedup.insert((cast.cast_id, seg_idx, tgt.handle));
                    let hit_dir = Vec3::new(tgt.pos.x - melee_pos.x, 0.0, tgt.pos.z - melee_pos.z)
                        .normalize_or_zero();
                    out.push_damage(cast.cast_id, DamageRequest {
                        target_handle: tgt.handle,
                        phys_damage: seg_phys,
                        post_defense_weight: cast.damage_weight_for(tgt.handle, seg_weight),
                        poise_damage: seg_poise,
                        damage_level: seg.damage_level,
                        hit_pos: tgt.center_pos(),
                        hit_dir,
                        is_dot: false,
                        action_id: cast.profile.action_id,
                        damage_type: DamageType::None,
                        hit_emphasis: HitEmphasis::from_combat_params(
                            cast.potency,
                            seg.damage_level,
                            false,
                        ),
                        source_label: cast.profile.label,
                    });
                    out.hit_impacts.push(HitImpactVfxEvent {
                        cast_id: cast.cast_id,
                        action_id: cast.profile.action_id,
                        hit_ground_pos: tgt.pos,
                        capsule_height: tgt.height,
                        hit_dir,
                        segment_idx: seg_idx,
                        total_segments: segments.len(),
                    });
                    crate::logging::log_info(&format!(
                        "CombatHit [{}] seg={}/{} anim={:?} t={:.3}s (f={:.1}) dmg={:.0} w={:.2}",
                        cast.profile.label,
                        seg_idx + 1,
                        segments.len(),
                        tl_snapshot.bound_anim_id,
                        tl_snapshot.elapsed_sec,
                        tl_snapshot.frame_30fps,
                        seg_phys,
                        seg_weight,
                    ));
                    if let Some(request) = startup_request {
                        crate::logging::log_info(&format!(
                            "W08c R5 startup segment request={request} cast_id={} target={:?} seg={}/{} frame={:.2} weight={:.2}",
                            cast.cast_id, tgt.handle, seg_idx + 1, segments.len(),
                            tl_snapshot.frame_30fps, seg.weight
                        ));
                    }
                    if cast.profile.applies_dot && seg_idx == 0 {
                        out.dot_applications
                            .push((tgt.handle, cast.baseline_ar, cast.damage_mult, cast.profile.action_id));
                    }
                    self.total_hits_emitted = self.total_hits_emitted.saturating_add(1);
                }
            }
        }

        // Prune completed casts and clean their dedup entries so memory stays strictly bounded
        if self.casts.iter().any(|c| c.completed) {
            let dead_ids: HashSet<u64> = self
                .casts
                .iter()
                .filter(|c| c.completed)
                .map(|c| c.cast_id)
                .collect();
            self.casts.retain(|c| !c.completed);
            self.hit_dedup.retain(|(cid, _, _)| !dead_ids.contains(cid));
        }

        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enemy(id: u32, x: f32, y: f32, z: f32, radius: f32, height: f32) -> ScannedTarget {
        ScannedTarget {
            handle: TargetHandleKey {
                selector_raw: 0x1010_0000 + id,
                block_id_raw: 1,
            },
            pos: Vec3::new(x, y, z),
            radius,
            height,
            hp: 500,
            is_locked: false,
        }
    }

    #[test]
    fn melee_cone_circle_aoe_line_obb_and_vertical_capsule_checks_work() {
        let origin = Vec3::ZERO;
        let fwd = Vec3::Z;

        // 1. MeleeCone (range 4.0, half_angle 60 deg)
        let front = enemy(1, 0.0, 0.0, 3.0, 0.45, 1.8);
        let behind = enemy(2, 0.0, 0.0, -2.0, 0.45, 1.8);
        let too_far = enemy(3, 0.0, 0.0, 6.0, 0.45, 1.8);
        let upper_floor = enemy(4, 0.0, 4.5, 2.0, 0.45, 1.8); // Above floor!
        let tall_boss_below = enemy(5, 0.0, -3.0, 3.0, 1.2, 6.0); // Feet below, body overlaps Y!

        assert!(intersects_melee_cone(origin, fwd, 4.0, 60.0, -0.4, 2.4, &front));
        assert!(!intersects_melee_cone(origin, fwd, 4.0, 60.0, -0.4, 2.4, &behind));
        assert!(!intersects_melee_cone(origin, fwd, 4.0, 60.0, -0.4, 2.4, &too_far));
        assert!(
            !intersects_melee_cone(origin, fwd, 4.0, 60.0, -0.4, 2.4, &upper_floor),
            "must NOT hit enemy standing on an upper floor"
        );
        assert!(
            intersects_melee_cone(origin, fwd, 4.0, 60.0, -0.4, 2.4, &tall_boss_below),
            "must intersect tall boss whose vertical capsule spans player attack Y-band"
        );

        // 2. CircleAoe (radius 5.0) hits behind too, rejects upper floor
        assert!(intersects_circle_aoe(origin, 5.0, -0.5, 2.6, &front));
        assert!(intersects_circle_aoe(origin, 5.0, -0.5, 2.6, &behind));
        assert!(!intersects_circle_aoe(origin, 5.0, -0.5, 2.6, &too_far));
        assert!(!intersects_circle_aoe(origin, 5.0, -0.5, 2.6, &upper_floor));

        // 3. LineObb (length 10.0, half_width 1.5) hits far ahead in corridor, rejects side flank
        let far_center = enemy(6, 0.8, 0.0, 9.0, 0.45, 1.8);
        let side_flank = enemy(7, 3.2, 0.0, 4.0, 0.45, 1.8);
        assert!(intersects_line_obb(origin, fwd, 10.0, 1.5, -0.6, 3.0, &far_center));
        assert!(!intersects_line_obb(origin, fwd, 10.0, 1.5, -0.6, 3.0, &side_flank));
        assert!(!intersects_line_obb(origin, fwd, 10.0, 1.5, -0.6, 3.0, &behind));
    }

    use crate::combat::profile::HitSegment;

    const TEST_SEG_SINGLE: &[HitSegment] = &[HitSegment::new(3.0, 18.0, 1.0, 2)];
    const TEST_SEG_YUKIKAZE: &[HitSegment] = &[
        HitSegment::new(20.0, 26.0, 0.45, 1),
        HitSegment::new(41.0, 47.0, 0.55, 2),
    ];
    const TEST_SEG_GEKKO: &[HitSegment] = &[
        HitSegment::new(18.0, 24.0, 0.40, 1),
        HitSegment::new(43.0, 49.0, 0.60, 2),
    ];
    const TEST_SEG_MIDARE: &[HitSegment] = &[
        HitSegment::new(5.0, 10.0, 0.45, 3),
        HitSegment::new(15.0, 21.0, 0.55, 3),
    ];

    static TEST_PROF_MELEE_2HIT: SkillHitProfile = SkillHitProfile {
        action_id: 1001,
        label: "test_melee_2hit",
        shape: HitGeometry::MeleeCone {
            range: 4.5,
            half_angle_deg: 65.0,
        },
        bound_anim_segments: Some((29030605, TEST_SEG_YUKIKAZE)),
        default_segments: TEST_SEG_SINGLE,
        y_min_offset: -0.5,
        y_max_offset: 2.6,
        base_potency: 100,
        combo_potency: 300,
        max_targets: 1,
        poise_damage: 16.0,
        applies_dot: false,
    };

    static TEST_PROF_PROJ: SkillHitProfile = SkillHitProfile {
        action_id: 1002,
        label: "test_proj",
        shape: HitGeometry::Projectile {
            max_range: 15.0,
            speed_mps: 32.0,
            radius: 0.55,
            launch_frame: 2.0,
            bound_launch_frame: 14.0,
        },
        bound_anim_segments: None,
        default_segments: TEST_SEG_SINGLE,
        y_min_offset: -0.5,
        y_max_offset: 2.6,
        base_potency: 100,
        combo_potency: 260,
        max_targets: 1,
        poise_damage: 12.0,
        applies_dot: false,
    };

    fn startup_fixture(target: ScannedTarget) -> (CombatHitEngine, StartupHitProbe) {
        let mut engine = CombatHitEngine::new();
        let (probe, binding) = StartupHitProbe::new(&TEST_PROF_MELEE_2HIT, target.handle);
        engine.register_cast(
            42, &TEST_PROF_MELEE_2HIT, false, false, 1.0, 200.0,
            Vec3::ZERO, Vec3::Z, Some((target.handle, target.center_pos())),
        );
        engine.bind_startup_hit(42, binding);
        (engine, probe)
    }

    #[test]
    fn r3_startup_confirmed_target_survives_range_change_and_keeps_segment_weights() {
        let original = enemy(1, 0.0, 0.0, 3.0, 0.45, 1.8);
        let replacement = enemy(2, 0.0, 0.0, 1.0, 0.45, 1.8);
        let (mut engine, mut probe) = startup_fixture(original);
        let now_far_away = Vec3::new(0.0, 0.0, -20.0);
        let evaluate = |engine: &mut CombatHitEngine| {
            engine.evaluate(0.1, now_far_away, Vec3::NEG_Z, &[replacement], |_| None)
        };
        for _ in 0..10 {
            assert!(evaluate(&mut engine).damage_requests.is_empty());
        }
        probe.capture(7, 29030605, 0.02, Vec3::ZERO, Vec3::Z, Some(original));
        probe.update(19.0 / 30.0, Some(original));
        assert!(evaluate(&mut engine).damage_requests.is_empty());
        probe.update(21.0 / 30.0, Some(original));
        let first = evaluate(&mut engine);
        assert_eq!(first.damage_requests.len(), 1);
        assert_eq!(first.damage_requests[0].target_handle, original.handle);
        assert!((first.damage_requests[0].post_defense_weight - 0.45 * crate::combat::profile::POTENCY_POST_DEFENSE_PER_100).abs() < 1e-5);
        assert!(evaluate(&mut engine).damage_requests.is_empty());
        probe.update(42.0 / 30.0, Some(original));
        let second = evaluate(&mut engine);
        assert_eq!(second.damage_requests.len(), 1);
        assert_eq!(second.damage_requests[0].target_handle, original.handle);
        assert!((second.damage_requests[0].post_defense_weight - 0.55 * crate::combat::profile::POTENCY_POST_DEFENSE_PER_100).abs() < 1e-5);
        assert!(evaluate(&mut engine).damage_requests.is_empty());
    }

    #[test]
    fn r3_startup_miss_roll_and_replay_do_not_emit_stale_damage() {
        let original = enemy(1, 0.0, 0.0, 3.0, 0.45, 1.8);
        for ineligible in [
            None,
            Some(enemy(2, 0.0, 0.0, 3.0, 0.45, 1.8)),
            Some(enemy(1, 0.0, 8.0, 3.0, 0.45, 1.8)),
            Some(enemy(1, 3.0, 0.0, -1.0, 0.45, 1.8)),
            Some(enemy(1, 0.0, 0.0, 12.0, 0.45, 1.8)),
        ] {
            let (mut engine, mut probe) = startup_fixture(original);
            probe.capture(7, 29030605, 0.02, Vec3::ZERO, Vec3::Z, ineligible);
            probe.update(21.0 / 30.0, Some(original));
            assert!(engine.evaluate(0.1, Vec3::ZERO, Vec3::Z, &[original], |_| None)
                .damage_requests.is_empty());
        }
        let (mut engine, mut probe) = startup_fixture(original);
        probe.capture(7, 29030605, 0.0, Vec3::ZERO, Vec3::Z, Some(original));
        probe.update(21.0 / 30.0, Some(original));
        assert_eq!(engine.evaluate(0.1, Vec3::ZERO, Vec3::Z, &[original], |_| None)
            .damage_requests.len(), 1);
        engine.notify_player_roll();
        probe.update(42.0 / 30.0, Some(original));
        assert!(engine.evaluate(0.1, Vec3::ZERO, Vec3::Z, &[original], |_| None)
            .damage_requests.is_empty());

        let (mut old, mut old_probe) = startup_fixture(original);
        old_probe.capture(7, 29030605, 0.0, Vec3::ZERO, Vec3::Z, Some(original));
        drop(old_probe);
        let (mut replay, mut replay_probe) = startup_fixture(original);
        replay_probe.capture(8, 29030605, 0.0, Vec3::ZERO, Vec3::Z, Some(original));
        replay_probe.update(21.0 / 30.0, Some(original));
        let eval = |engine: &mut CombatHitEngine| {
            engine.evaluate(0.1, Vec3::ZERO, Vec3::Z, &[original], |_| None).damage_requests
        };
        assert!(eval(&mut old).is_empty());
        assert_eq!(eval(&mut replay).len(), 1);
    }

    static TEST_PROF_CIRCLE_AOE: SkillHitProfile = SkillHitProfile {
        action_id: 1003,
        label: "test_circle_aoe",
        shape: HitGeometry::CircleAoe { radius: 8.0 },
        bound_anim_segments: None,
        default_segments: TEST_SEG_SINGLE,
        y_min_offset: -0.6,
        y_max_offset: 3.0,
        base_potency: 300,
        combo_potency: 300,
        max_targets: usize::MAX,
        poise_damage: 28.0,
        applies_dot: false,
    };

    static TEST_PROF_DOT: SkillHitProfile = SkillHitProfile {
        action_id: 1004,
        label: "test_dot",
        shape: HitGeometry::MeleeCone {
            range: 4.5,
            half_angle_deg: 65.0,
        },
        bound_anim_segments: None,
        default_segments: TEST_SEG_SINGLE,
        y_min_offset: -0.5,
        y_max_offset: 2.6,
        base_potency: 200,
        combo_potency: 200,
        max_targets: 1,
        poise_damage: 18.0,
        applies_dot: true,
    };

    static TEST_PROF_MULTI_A: SkillHitProfile = SkillHitProfile {
        action_id: 1005,
        label: "test_multi_a",
        shape: HitGeometry::MeleeCone {
            range: 4.5,
            half_angle_deg: 65.0,
        },
        bound_anim_segments: Some((29030615, TEST_SEG_GEKKO)),
        default_segments: TEST_SEG_SINGLE,
        y_min_offset: -0.5,
        y_max_offset: 2.6,
        base_potency: 100,
        combo_potency: 380,
        max_targets: 1,
        poise_damage: 20.0,
        applies_dot: false,
    };

    static TEST_PROF_MULTI_B: SkillHitProfile = SkillHitProfile {
        action_id: 1006,
        label: "test_multi_b",
        shape: HitGeometry::MeleeCone {
            range: 4.8,
            half_angle_deg: 70.0,
        },
        bound_anim_segments: Some((29032615, TEST_SEG_MIDARE)),
        default_segments: TEST_SEG_SINGLE,
        y_min_offset: -0.6,
        y_max_offset: 3.2,
        base_potency: 640,
        combo_potency: 640,
        max_targets: 1,
        poise_damage: 45.0,
        applies_dot: false,
    };

    #[test]
    fn retreat_strike_uses_start_position_and_only_the_acquired_target() {
        let mut engine = CombatHitEngine::new();
        let mut timeline = ActionTimeline::new(71, 1001, 2.0, false).with_bound_anim(29030605);
        let targets = [
            enemy(1, 0.0, 0.0, 2.5, 0.45, 1.8),
            enemy(2, 0.0, 0.0, 1.5, 0.45, 1.8),
        ];
        let locked = Some((targets[0].handle, targets[0].center_pos()));
        assert!(engine.register_cast(
            71, &TEST_PROF_MELEE_2HIT, false, false, 1.0, 160.0, Vec3::ZERO, Vec3::Z, locked
        ));
        engine.bind_locked_melee(71, Some((Vec3::ZERO, Vec3::Z)));
        timeline.sync_external_anim(29030605, 21.0 / 30.0);
        let landing = -Vec3::Z * 15.0;
        let result = engine.evaluate(1.0 / 60.0, landing, Vec3::Z, &targets, |_| Some(&timeline));
        assert_eq!(result.damage_requests.len(), 1);
        assert_eq!(result.damage_requests[0].target_handle, targets[0].handle);
        assert_eq!(result.hit_impacts[0].cast_id, 71);
    }

    #[test]
    fn dedup_prevents_multi_frame_double_hits_and_roll_cancel_guarantees_zero_ghost_damage() {
        let mut engine = CombatHitEngine::new();
        let mut tl = ActionTimeline::new(10, 1001, 2.0, false).with_bound_anim(29030605);
        let targets = [enemy(1, 0.0, 0.0, 2.5, 0.45, 1.8)];

        assert!(engine.register_cast(10, &TEST_PROF_MELEE_2HIT, true, false, 1.0, 160.0, Vec3::ZERO, Vec3::Z, None));

        // Frame 12 (before window 20..26): 0 hits
        tl.sync_external_anim(29030605, 12.0 / 30.0);
        let r1 = engine.evaluate(1.0 / 60.0, Vec3::ZERO, Vec3::Z, &targets, |_| Some(&tl));
        assert!(r1.damage_requests.is_empty());

        // Frame 21 (inside window 20..26): EXACTLY 1 hit
        tl.sync_external_anim(29030605, 21.0 / 30.0);
        let r2 = engine.evaluate(1.0 / 60.0, Vec3::ZERO, Vec3::Z, &targets, |_| Some(&tl));
        assert_eq!(r2.damage_requests.len(), 1);

        // Frame 22..26 (still inside window): deduplicated -> 0 additional hits!
        for f in 22..=26 {
            tl.sync_external_anim(29030605, (f as f32) / 30.0);
            let r = engine.evaluate(1.0 / 60.0, Vec3::ZERO, Vec3::Z, &targets, |_| Some(&tl));
            assert!(r.damage_requests.is_empty(), "frame {f} must not double-hit");
        }

        // Now test roll cancellation BEFORE hit window -> ZERO ghost damage!
        let mut tl2 = ActionTimeline::new(11, 1001, 2.0, false).with_bound_anim(29030605);
        assert!(engine.register_cast(11, &TEST_PROF_MELEE_2HIT, true, false, 1.0, 160.0, Vec3::ZERO, Vec3::Z, None));
        tl2.sync_external_anim(29030605, 6.0 / 30.0);
        tl2.notify_roll(); // Player rolls at frame 6!
        tl2.step(0.05);
        let r_ghost = engine.evaluate(0.05, Vec3::ZERO, Vec3::Z, &targets, |_| Some(&tl2));
        assert!(
            r_ghost.damage_requests.is_empty(),
            "roll-cancelled attached skill must emit ZERO ghost damage"
        );
    }

    #[test]
    fn enpi_detached_projectile_survives_roll_collides_and_detonates_once() {
        let mut engine = CombatHitEngine::new();
        let target = enemy(42, 0.0, 0.0, 9.0, 0.5, 1.8);
        let targets = [target];
        let mut tl = ActionTimeline::new(99, 1002, 2.0, true); // detached = true!

        assert!(engine.register_cast(
            99,
            &TEST_PROF_PROJ,
            false,
            true,
            1.0,
            160.0,
            Vec3::ZERO,
            Vec3::Z,
            Some((target.handle, target.center_pos())),
        ));

        // Player rolls immediately after releasing projectile — detached projectile must NOT be cancelled!
        tl.notify_roll();
        engine.notify_player_roll();

        let mut hits = 0usize;
        let mut detonations = 0usize;
        for _ in 0..40 {
            tl.step(1.0 / 60.0);
            let out = engine.evaluate(1.0 / 60.0, Vec3::ZERO, Vec3::X, &targets, |_| Some(&tl));
            hits += out.damage_requests.len();
            detonations += out.projectile_detonations.len();
        }
        assert_eq!(hits, 1, "projectile must collide and deal damage exactly once");
        assert_eq!(detonations, 1, "projectile collision must emit 1 t0t detonation event and stop flying");
        assert_eq!(engine.active_cast_count(), 0, "projectile cast must terminate after impact");
    }

    #[test]
    fn tenka_goken_hits_multiple_enemies_and_higanbana_emits_dot_application() {
        let mut engine = CombatHitEngine::new();
        let targets = [
            enemy(1, -1.5, 0.0, 3.0, 0.45, 1.8), // Closer (3.35m)
            enemy(2, 0.0, 0.0, 4.2, 0.45, 1.8),  // Locked target inside 4.5m range!
            enemy(3, 2.5, 0.0, 4.5, 0.45, 1.8),
            enemy(4, 0.0, 0.0, -3.0, 0.45, 1.8), // Behind -> inside 8m 360-deg CircleAoe
            enemy(5, 0.0, 0.0, 9.5, 0.45, 1.8),  // Beyond 8m radius -> outside CircleAoe
        ];

        // Circle AoE hits all 4 enemies inside 8m 360-deg circle, misses enemy at 9.5m
        let mut tl_tg = ActionTimeline::new(20, 1003, 2.0, false);
        assert!(engine.register_cast(20, &TEST_PROF_CIRCLE_AOE, true, false, 1.0, 160.0, Vec3::ZERO, Vec3::Z, None));
        tl_tg.step(0.15); // frame 4.5 inside 3..18
        let out_tg = engine.evaluate(0.15, Vec3::ZERO, Vec3::Z, &targets, |_| Some(&tl_tg));
        assert_eq!(out_tg.damage_requests.len(), 4);

        // Single-target DoT prioritizes locked target[1] over closer target[0] and emits DoT application
        let mut tl_hb = ActionTimeline::new(21, 1004, 2.0, false);
        assert!(engine.register_cast(
            21,
            &TEST_PROF_DOT,
            true,
            false,
            1.13,
            160.0,
            Vec3::ZERO,
            Vec3::Z,
            Some((targets[1].handle, targets[1].center_pos())),
        ));
        tl_hb.step(0.15);
        let out_hb = engine.evaluate(0.15, Vec3::ZERO, Vec3::Z, &targets, |_| Some(&tl_hb));
        assert_eq!(out_hb.damage_requests.len(), 1);
        assert_eq!(out_hb.damage_requests[0].target_handle, targets[1].handle);
        assert_eq!(out_hb.dot_applications.len(), 1);
        assert_eq!(out_hb.dot_applications[0].0, targets[1].handle);
    }

    #[test]
    fn multi_hit_gekko_and_midare_split_damage_per_swing_and_roll_cancels_remaining_hits() {
        let mut engine = CombatHitEngine::new();
        let targets = [enemy(7, 0.0, 0.0, 2.6, 0.45, 1.8)];

        // 1. 2-hit melee combo: 2 segments (0.40 + 0.60)
        let mut tl_gekko = ActionTimeline::new(30, 1005, 3.0, false).with_bound_anim(29030615);
        assert!(engine.register_cast(30, &TEST_PROF_MULTI_A, true, false, 1.0, 160.0, Vec3::ZERO, Vec3::Z, None));

        let mut gekko_hits = Vec::new();
        for f in 1..=55 {
            tl_gekko.sync_external_anim(29030615, (f as f32) / 30.0);
            let out = engine.evaluate(1.0 / 60.0, Vec3::ZERO, Vec3::Z, &targets, |_| Some(&tl_gekko));
            gekko_hits.extend(out.damage_requests);
        }
        assert_eq!(gekko_hits.len(), 2, "must land exactly 2 physical strike segments");
        let expected_pre = 160.0 * crate::combat::profile::CANONICAL_SWING_AR_RATIO;
        let expected_total = crate::combat::profile::compute_scaled_damage(380, 160.0, 1.0);
        // Each segment evaluates Elden Ring's flat defense curve ONCE at canonical 1H AR
        // (`0.90 * baseline_ar`), then scales potency & segment weight linearly post-defense.
        for hit in &gekko_hits {
            assert!(
                (hit.phys_damage - expected_pre).abs() < 0.05,
                "each multi-hit segment must carry canonical pre-defense phys_damage ({expected_pre}), got {}",
                hit.phys_damage
            );
        }
        let weighted_total: f32 = gekko_hits
            .iter()
            .map(|r| r.phys_damage * r.post_defense_weight)
            .sum();
        assert!(
            (weighted_total - expected_total).abs() < 0.05,
            "2-hit weighted total ({weighted_total}) must conserve exact potency ({expected_total})"
        );

        // 2. Roll-cancel right after Hit 1 (frame 20): Hit 2 MUST NOT fire (zero ghost damage)!
        let mut tl_cancel = ActionTimeline::new(31, 1005, 3.0, false).with_bound_anim(29030615);
        assert!(engine.register_cast(31, &TEST_PROF_MULTI_A, true, false, 1.0, 160.0, Vec3::ZERO, Vec3::Z, None));
        tl_cancel.sync_external_anim(29030615, 20.0 / 30.0);
        let h1 = engine.evaluate(1.0 / 60.0, Vec3::ZERO, Vec3::Z, &targets, |_| Some(&tl_cancel));
        assert_eq!(h1.damage_requests.len(), 1);
        assert_eq!(h1.hit_impacts[0].segment_idx, 0);
        assert_eq!(h1.hit_impacts[0].total_segments, 2);
        tl_cancel.notify_roll(); // Roll cancel before 2nd swing!
        tl_cancel.sync_external_anim(29030615, 45.0 / 30.0);
        let h2 = engine.evaluate(1.0 / 60.0, Vec3::ZERO, Vec3::Z, &targets, |_| Some(&tl_cancel));
        assert!(h2.damage_requests.is_empty(), "Hit 2 must be cancelled by mid-combo roll");

        // 3. Heavy burst: 2 slashes (f=5..10 & f=15..21)!
        let mut tl_mid = ActionTimeline::new(32, 1006, 3.0, false).with_bound_anim(29032615);
        assert!(engine.register_cast(32, &TEST_PROF_MULTI_B, true, false, 1.13, 160.0, Vec3::ZERO, Vec3::Z, None));
        let mut mid_hits = 0usize;
        let mut mid_seg_indices = Vec::new();
        for f in 1..=50 {
            tl_mid.sync_external_anim(29032615, (f as f32) / 30.0);
            let out = engine.evaluate(1.0 / 60.0, Vec3::ZERO, Vec3::Z, &targets, |_| Some(&tl_mid));
            mid_hits += out.damage_requests.len();
            for imp in out.hit_impacts {
                mid_seg_indices.push(imp.segment_idx);
            }
        }
        assert_eq!(mid_hits, 2, "bound burst has 2 physical slashes");
        assert_eq!(mid_seg_indices, vec![0, 1], "Each slash must emit its partitioned segment_idx for t0t VFX");
    }

    #[test]
    fn target_point_and_ground_zone_resolve_ranged_hits_and_resist_post_release_roll() {
        const SEG_TP: &[HitSegment] = &[HitSegment::new(15.0, 24.0, 1.0, 2)];
        const PROF_TP: SkillHitProfile = SkillHitProfile {
            action_id: 9001,
            label: "TargetPointTest",
            shape: HitGeometry::TargetPoint {
                max_range: 25.0,
                aoe_radius: 5.0,
            },
            bound_anim_segments: None,
            default_segments: SEG_TP,
            y_min_offset: -2.0,
            y_max_offset: 6.0,
            base_potency: 360,
            combo_potency: 360,
            max_targets: 4,
            poise_damage: 14.0,
            applies_dot: false,
        };
        const PROF_GZ: SkillHitProfile = SkillHitProfile {
            action_id: 9002,
            label: "GroundZoneTest",
            shape: HitGeometry::GroundZone {
                max_range: 25.0,
                radius: 5.0,
                tick_interval_sec: 1.0,
                duration_sec: 2.5,
            },
            bound_anim_segments: None,
            default_segments: SEG_TP,
            y_min_offset: -2.0,
            y_max_offset: 6.0,
            base_potency: 300,
            combo_potency: 300,
            max_targets: 8,
            poise_damage: 9.0,
            applies_dot: false,
        };

        let mut engine = CombatHitEngine::new();
        let mut t1 = enemy(1, 0.0, 0.0, 22.0, 0.6, 1.8);
        t1.is_locked = true;
        let t2 = enemy(2, 3.0, 0.0, 22.5, 0.6, 1.8); // inside 5m splash around t1
        let t3 = enemy(3, 12.0, 0.0, 22.0, 0.6, 1.8); // outside 5m splash
        let targets = [t1, t2, t3];

        // 1. TargetPoint hits t1 + splash t2 at 22m even if player rolls after spell release!
        let mut tl_tp = ActionTimeline::new(501, 9001, 2.0, true);
        assert!(engine.register_cast(
            501,
            &PROF_TP,
            false,
            false,
            1.0,
            200.0,
            Vec3::ZERO,
            Vec3::Z,
            Some((t1.handle, t1.center_pos())),
        ));
        engine.set_secondary_damage_multiplier(501, 0.45);
        engine.notify_player_roll();
        tl_tp.notify_roll(); // Detached spell ignores post-release roll!
        for _ in 0..6 {
            tl_tp.step(0.1);
        }
        let out_tp = engine.evaluate(1.0 / 60.0, Vec3::ZERO, Vec3::Z, &targets, |_| Some(&tl_tp));
        assert_eq!(out_tp.damage_requests.len(), 2, "primary + splash within 5m must both hit");
        assert_eq!(out_tp.hit_impacts.len(), 2);
        assert_eq!(out_tp.damage_requests[0].target_handle, t1.handle);
        assert_eq!(out_tp.damage_requests[1].target_handle, t2.handle);
        assert!((out_tp.damage_requests[1].post_defense_weight
            - 0.45 * out_tp.damage_requests[0].post_defense_weight).abs() < 1e-5);

        // 2. GroundZone anchored at t1 pulses at t=0, 1.0, 2.0 (3 ticks * 2 targets = 6 hits)
        assert!(engine.register_cast(
            502,
            &PROF_GZ,
            false,
            false,
            1.0,
            200.0,
            Vec3::ZERO,
            Vec3::Z,
            Some((t1.handle, t1.pos)),
        ));
        let mut gz_hits = 0usize;
        for _ in 0..30 {
            let out = engine.evaluate(0.1, Vec3::ZERO, Vec3::Z, &targets, |_| None);
            gz_hits += out.damage_requests.len();
        }
        assert_eq!(gz_hits, 6, "3 ground-zone ticks * 2 targets inside 5m radius");
    }

    #[test]
    fn anchored_ground_zone_waits_for_the_release_frame() {
        static PROFILE: SkillHitProfile = SkillHitProfile {
            action_id: 9003,
            label: "Ground impact",
            shape: HitGeometry::GroundZone {
                max_range: 25.0,
                radius: 4.0,
                tick_interval_sec: 1.0,
                duration_sec: 0.25,
            },
            ..TEST_PROF_CIRCLE_AOE
        };
        let mut engine = CombatHitEngine::new();
        let target = enemy(1, 0.0, 1.0, 19.0, 0.5, 1.8);
        let targets = [target, enemy(2, 0.0, 0.0, 2.0, 0.5, 1.8)];
        engine.register_cast(
            503, &PROFILE, false, false, 1.0, 160.0, Vec3::ZERO, Vec3::Z, None,
        );
        engine.bind_ground_zone_landing(503, target.pos, 29.0);
        assert!(engine.ground_zone_scan_radius(Vec3::ZERO, 28.0) > 28.0);
        let mut timeline = ActionTimeline::new(503, 9003, 2.0, false);
        for _ in 0..9 {
            timeline.step(0.1);
        }
        let early = engine.evaluate(0.1, Vec3::ZERO, Vec3::Z, &targets, |_| Some(&timeline));
        assert!(early.damage_requests.is_empty());
        timeline.step(0.1);
        let impact = engine.evaluate(0.1, Vec3::ZERO, Vec3::Z, &targets, |_| Some(&timeline));
        assert_eq!(impact.damage_requests.len(), 1);
        assert_eq!(impact.damage_requests[0].target_handle, target.handle);
        let repeated = engine.evaluate(0.1, Vec3::ZERO, Vec3::Z, &targets, |_| Some(&timeline));
        assert!(repeated.damage_requests.is_empty());
    }
}
