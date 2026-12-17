//! Generic job-agnostic multi-hit geometric profile types & dynamic potency damage scaling.
//!
//! Concrete job crates (e.g. `job-samurai`) supply their own static `SkillHitProfile` tables
//! referencing these shared primitives.

/// Single physical strike segment within an action's `ActionTimeline`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HitSegment {
    /// Start frame (30fps) on `ActionTimeline`.
    pub start_frame: f32,
    /// End frame (30fps) on `ActionTimeline`.
    pub end_frame: f32,
    /// Share of the skill's total potency/poise dealt by this segment (sum across segments == 1.0).
    pub weight: f32,
    /// Elden Ring `damage_level` (`1` = light flinch, `2` = medium stagger, `3` = heavy stagger).
    pub damage_level: u8,
}

impl HitSegment {
    pub const fn new(start_frame: f32, end_frame: f32, weight: f32, damage_level: u8) -> Self {
        Self {
            start_frame,
            end_frame,
            weight,
            damage_level,
        }
    }
}

/// Geometric hit-detection primitives shared across jobs (melee, ranged projectiles,
/// target-point caster spells, and ground-targeted/area-field zones).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HitGeometry {
    /// Forward horizontal cone / sector centered on player origin.
    MeleeCone {
        range: f32,
        half_angle_deg: f32,
    },
    /// 360-degree circular AoE centered on player origin.
    CircleAoe {
        radius: f32,
    },
    /// Forward oriented bounding box (OBB) extending from player origin along facing direction.
    LineObb {
        length: f32,
        half_width: f32,
    },
    /// Detached flying projectile immune to player roll, colliding with target capsules.
    Projectile {
        max_range: f32,
        speed_mps: f32,
        radius: f32,
        launch_frame: f32,
        bound_launch_frame: f32,
    },
    /// Target-point caster spell (`M9`): strikes the active locked/soft target within `max_range`
    /// (with optional `aoe_radius > 0` splash centered on the target's world position), immune to
    /// player roll/movement once released.
    TargetPoint {
        max_range: f32,
        aoe_radius: f32,
    },
    /// Ground-targeted / area-field zone (`M9`): anchors at the target ground point (or forward
    /// fallback within `max_range`) and pulses every `tick_interval_sec` over `duration_sec`
    /// across `radius`, immune to player roll/movement once placed.
    GroundZone {
        max_range: f32,
        radius: f32,
        tick_interval_sec: f32,
        duration_sec: f32,
    },
}

/// Pure data specification for one executable action's multi-hit detection and potency.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkillHitProfile {
    pub action_id: u32,
    pub label: &'static str,
    pub shape: HitGeometry,
    /// Optional `(bound_anim_id, segments)` when synced to a real `.hkx` animation.
    pub bound_anim_segments: Option<(i32, &'static [HitSegment])>,
    /// Default 30fps hit segments when playing standing/unbound.
    pub default_segments: &'static [HitSegment],
    /// Vertical attack band relative to player's feet (`[origin.y + y_min, origin.y + y_max]`).
    pub y_min_offset: f32,
    pub y_max_offset: f32,
    /// Base FFXIV potency (uncomboed / unenhanced).
    pub base_potency: u32,
    /// Combo or enhanced FFXIV potency (when `combo_hit || enhanced` is true).
    pub combo_potency: u32,
    /// Maximum targets hit per segment (`1` for single-target skills, `usize::MAX` for AoE / Line OBB).
    pub max_targets: usize,
    /// Total stance / poise damage across the full cast (distributed by `segment.weight`).
    pub poise_damage: f32,
    /// True if hitting a target applies/refreshes the job's DoT (e.g. Higanbana).
    pub applies_dot: bool,
}

impl SkillHitProfile {
    /// Resolve the active 30fps `HitSegment` list for the current `bound_anim_id`.
    #[inline]
    pub fn active_segments(&self, bound_anim_id: Option<i32>) -> &'static [HitSegment] {
        if let (Some((expected_id, segs)), Some(actual_id)) =
            (self.bound_anim_segments, bound_anim_id)
        {
            if expected_id == actual_id {
                return segs;
            }
        }
        self.default_segments
    }

    /// Last frame (30fps) at which any segment of this profile can still connect.
    #[inline]
    pub fn max_end_frame(&self, bound_anim_id: Option<i32>) -> f32 {
        self.active_segments(bound_anim_id)
            .iter()
            .map(|s| s.end_frame)
            .fold(0.0f32, f32::max)
    }

    #[inline]
    pub const fn effective_potency(&self, combo_hit: bool, enhanced: bool) -> u32 {
        if combo_hit || enhanced {
            self.combo_potency
        } else {
            self.base_potency
        }
    }
}

/// Derive a clean dynamic baseline AR from Elden Ring's `PlayerGameData` (`right_armament_primary`
/// attack rating, or level-based fallback when AR is unreadable/unarmed).
pub fn resolve_baseline_attack_rating(right_hand_ar: i32, player_level: u32) -> f32 {
    if right_hand_ar > 40 && right_hand_ar < 5000 {
        right_hand_ar as f32
    } else {
        (125.0 + (player_level.min(200) as f32) * 2.5).clamp(135.0, 550.0)
    }
}

/// Canonical pre-defense swing AR ratio (`0.90 × baseline_ar`, matching a standard 1H Elden Ring
/// Katana R1 motion value) fed ONCE into Elden Ring's non-linear flat defense curve so every skill
/// (from low-potency DoT ticks to 1650-potency finishers) penetrates flat defense at the EXACT same
/// `ATK/DEF` efficiency as same-gear vanilla weapons from Limgrave (`+0`) through Endgame (`+25`).
pub const CANONICAL_SWING_AR_RATIO: f32 = 0.90;

/// Calibrated cross-job post-defense damage multiplier per `100` FFXIV potency (`0.96`), evaluated
/// against one canonical `CANONICAL_SWING_AR_RATIO * baseline_ar` native Elden Ring strike.
/// Anchored directly against live Tree Sentinel (`c3251`, native `2,889 HP`, `+0` AR 133: Vanilla
/// `61.3 DPS` -> Samurai `~71–75 DPS`, `1.16x–1.23x`) and Endgame (`+25` AR 580) telemetry so BOTH
/// natural low-RL and full RL 120 / `unlock_all_skills` Samurai stay cleanly inside `1.10x–1.30x`
/// (`W07c` Gate c).
pub const POTENCY_POST_DEFENSE_PER_100: f32 = 0.96;

/// Effective unmitigated potency-to-AR factor (`CANONICAL_SWING_AR_RATIO * POTENCY_POST_DEFENSE_PER_100`).
pub const POTENCY_AR_SCALE_FACTOR: f32 = CANONICAL_SWING_AR_RATIO * POTENCY_POST_DEFENSE_PER_100;

/// Split `(potency, baseline_ar, damage_mult, segment_weight)` into:
/// - `pre_defense_phys`: canonical `baseline_ar * CANONICAL_SWING_AR_RATIO` passed to
///   `CSChrDamageModule::ApplyAttack` flat-DEF evaluation, and
/// - `post_defense_weight`: linear post-defense multiplier written to verified ER 1.16
///   `ChrAttackData + 0x1E8..+0x1FC` (`0.05..=12.0`).
pub fn compute_canonical_hit_params(
    potency: u32,
    baseline_ar: f32,
    damage_mult: f32,
    segment_weight: f32,
) -> (f32, f32) {
    let ar = if baseline_ar.is_finite() && baseline_ar > 20.0 {
        baseline_ar
    } else {
        160.0
    };
    let buff = if damage_mult.is_finite() && damage_mult > 0.0 {
        damage_mult
    } else {
        1.0
    };
    let w = if segment_weight.is_finite() && segment_weight > 0.0 {
        segment_weight
    } else {
        1.0
    };
    let pre_def_phys = (ar * CANONICAL_SWING_AR_RATIO).clamp(1.0, 25_000.0);
    let post_weight =
        ((potency as f32 / 100.0) * POTENCY_POST_DEFENSE_PER_100 * buff * w).clamp(0.05, 12.0);
    (pre_def_phys, post_weight)
}

/// Convert FFXIV skill `potency` into effective unmitigated attack power (`pre_def_phys * post_weight`).
/// `damage_mult` carries job-specific damage buffs & kit-density normalization (`1.0` neutral).
pub fn compute_scaled_damage(potency: u32, baseline_ar: f32, damage_mult: f32) -> f32 {
    let (pre_def, post_w) = compute_canonical_hit_params(potency, baseline_ar, damage_mult, 1.0);
    (pre_def * post_w).clamp(1.0, 25_000.0)
}
