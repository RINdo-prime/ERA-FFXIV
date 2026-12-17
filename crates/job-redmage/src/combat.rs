//! Data-driven Stage-1 Red Mage target-point spell hit profiles.
//!
//! All hit windows are aligned directly to CN FFXIV `2026.11.03` `.tmb` C012/C063 target-actor
//! impact frames documented in `tests/data/W09a-red-mage-action-index.tsv`:
//! - `7503 摇荡` (`mgc001.tmb`, `a000_702007`): target VFX/SCD @ f22 -> `[22.0, 26.0]`
//! - `7524 震荡` (`mgc002.tmb`, `a000_702007`): target VFX/SCD @ f16 -> `[16.0, 20.0]`
//! - `37004 激荡` (`mgc027.tmb`, `a000_702047`): target VFX/SCD @ f10 -> `[10.0, 15.0]`
//! - `7505 赤闪雷` (`mgc004.tmb`, `a000_702009`): target emitter f4 inside C012 @ f15 -> `[19.0, 24.0]`
//! - `25855 赤暴雷` (`mgc023.tmb`, `a000_702040`): target VFX/SCD @ f0..f15 -> `[10.0, 18.0]`

use er_ffxiv_core::combat::profile::{HitGeometry, HitSegment, SkillHitProfile};

use crate::anim::{
    ANIM_ID_RDM_JOLT3_RELEASE, ANIM_ID_RDM_JOLT_RELEASE, ANIM_ID_RDM_VERTHUNDER3_RELEASE,
    ANIM_ID_RDM_VERTHUNDER_RELEASE,
};

const SEG_JOLT_BOUND: &[HitSegment] = &[HitSegment::new(22.0, 26.0, 1.0, 1)];

const SEG_JOLT2_BOUND: &[HitSegment] = &[HitSegment::new(16.0, 20.0, 1.0, 1)];

const SEG_JOLT3_BOUND: &[HitSegment] = &[HitSegment::new(10.0, 15.0, 1.0, 2)];

const SEG_VERTHUNDER_BOUND: &[HitSegment] = &[HitSegment::new(19.0, 24.0, 1.0, 2)];

const SEG_VERTHUNDER3_BOUND: &[HitSegment] = &[HitSegment::new(10.0, 18.0, 1.0, 2)];
const SEG_VERTHUNDER3_DEFAULT: &[HitSegment] = &[HitSegment::new(6.0, 15.0, 1.0, 2)];

pub static PROF_JOLT: SkillHitProfile = SkillHitProfile {
    action_id: 7503,
    label: "摇荡",
    shape: HitGeometry::TargetPoint {
        max_range: 25.0,
        aoe_radius: 0.0,
    },
    bound_anim_segments: Some((ANIM_ID_RDM_JOLT_RELEASE, SEG_JOLT_BOUND)),
    default_segments: SEG_JOLT_BOUND,
    y_min_offset: -4.0,
    y_max_offset: 8.0,
    base_potency: 170,
    combo_potency: 170,
    max_targets: 1,
    poise_damage: 5.5,
    applies_dot: false,
};

pub static PROF_JOLT2: SkillHitProfile = SkillHitProfile {
    action_id: 7524,
    label: "震荡",
    shape: HitGeometry::TargetPoint {
        max_range: 25.0,
        aoe_radius: 0.0,
    },
    bound_anim_segments: Some((ANIM_ID_RDM_JOLT_RELEASE, SEG_JOLT2_BOUND)),
    default_segments: SEG_JOLT2_BOUND,
    y_min_offset: -4.0,
    y_max_offset: 8.0,
    base_potency: 280,
    combo_potency: 280,
    max_targets: 1,
    poise_damage: 6.5,
    applies_dot: false,
};

pub static PROF_JOLT3: SkillHitProfile = SkillHitProfile {
    action_id: 37004,
    label: "激荡",
    shape: HitGeometry::TargetPoint {
        max_range: 25.0,
        aoe_radius: 0.0,
    },
    bound_anim_segments: Some((ANIM_ID_RDM_JOLT3_RELEASE, SEG_JOLT3_BOUND)),
    default_segments: SEG_JOLT3_BOUND,
    y_min_offset: -4.0,
    y_max_offset: 8.0,
    base_potency: 360,
    combo_potency: 360,
    max_targets: 1,
    poise_damage: 7.5,
    applies_dot: false,
};

pub static PROF_VERTHUNDER: SkillHitProfile = SkillHitProfile {
    action_id: 7505,
    label: "赤闪雷",
    shape: HitGeometry::TargetPoint {
        max_range: 25.0,
        aoe_radius: 0.0,
    },
    bound_anim_segments: Some((ANIM_ID_RDM_VERTHUNDER_RELEASE, SEG_VERTHUNDER_BOUND)),
    default_segments: SEG_VERTHUNDER_BOUND,
    y_min_offset: -4.0,
    y_max_offset: 8.0,
    base_potency: 300,
    combo_potency: 360, // Trait[195] Lv.62+ upgrades Verthunder potency 300 -> 360
    max_targets: 1,
    poise_damage: 9.0,
    applies_dot: false,
};

pub static PROF_VERTHUNDER3: SkillHitProfile = SkillHitProfile {
    action_id: 25855,
    label: "赤暴雷",
    shape: HitGeometry::TargetPoint {
        max_range: 25.0,
        aoe_radius: 0.0,
    },
    bound_anim_segments: Some((ANIM_ID_RDM_VERTHUNDER3_RELEASE, SEG_VERTHUNDER3_BOUND)),
    default_segments: SEG_VERTHUNDER3_DEFAULT,
    y_min_offset: -4.0,
    y_max_offset: 8.0,
    base_potency: 380,
    combo_potency: 440, // Trait[652] Lv.94+ upgrades Verthunder III potency 380 -> 440
    max_targets: 1,
    poise_damage: 10.5,
    applies_dot: false,
};

/// Calibrated Red Mage stance/poise tiers aligned with Samurai `W07c` (`hit_profiles.rs`):
/// - Tier 1 (`5.0–7.5`): fast filler spells (`摇荡/震荡/激荡`, `赤火炎/赤飞石`, AoE fillers), unenchanted melee, mobility oGCDs
/// - Tier 2 (`8.5–15.0`): Dualcast spells (`赤闪雷/赤疾风/赤暴雷/赤暴风`), Enchanted melee combo (`魔回刺/魔交击斩/魔连攻`), `飞刺/六分反击`
/// - Tier 3 (`16.0–25.0`): Capstone finishers (`显贵冲击`, `赤核爆/赤神圣`, `焦热`, `荆棘环绕`, `决断`, `光芒四射`)
/// - Tier 4 (`45.0/65.0/95.0`): Limit Breaks (`LB1 苍穹破碎` / `LB2 星体风暴` / `LB3 赤红灾变`) matching Samurai LB1/LB2/LB3!
pub const fn action_poise_damage(action_id: u32) -> f32 {
    match action_id {
        // Tier 1: Unenchanted melee / mobility / AoE starters / filler casts
        7504 | 7513 | 7515 | 16529 => 5.0,
        7503 | 7509 | 16524 | 16525 => 5.5,
        7506 | 7512 | 16527 => 6.0,
        7524 => 6.5,
        7516 => 7.0,
        7510 | 7511 | 37004 => 7.5,
        // Tier 2: Enchanted AoE, Dualcast spells, Enchanted ST melee, offensive oGCDs
        7530 => 8.5,
        7505 | 7507 | 16528 => 9.0,
        7527 | 45960 | 37002 => 9.5,
        16526 => 10.0,
        25855 | 25856 => 10.5,
        7517 | 37003 => 11.0,
        7528 | 45961 => 11.5,
        7519 => 12.0,
        7529 | 45962 => 15.0,
        // Tier 3: Capstone magic finishers & 7.0 burst procs
        37006 => 16.0,
        7525 | 7526 => 18.0,
        16530 | 37005 => 20.0,
        25858 => 22.0,
        37007 => 25.0,
        // Tier 4: Boss-stagger Limit Breaks (identical to Samurai W07c LB1/LB2/LB3)
        203 => 45.0,
        204 => 65.0,
        7862 => 95.0,
        _ => 6.0,
    }
}

/// Level-scaled effective potency lookup for any Red Mage damaging action.
pub fn effective_potency_for_level(action_id: u32, effective_level: u32, combo: bool) -> u32 {
    crate::state::action_potency(action_id, effective_level, combo)
}

pub fn lookup_hit_profile(action_id: u32) -> Option<&'static SkillHitProfile> {
    match action_id {
        7503 => Some(&PROF_JOLT),
        7524 => Some(&PROF_JOLT2),
        37004 => Some(&PROF_JOLT3),
        7505 => Some(&PROF_VERTHUNDER),
        25855 => Some(&PROF_VERTHUNDER3),
        _ => cycle_profiles()
            .iter()
            .find(|profile| profile.action_id == action_id),
    }
}

fn cycle_profiles() -> &'static [SkillHitProfile] {
    use std::sync::OnceLock;

    // C012/C063 impact starts from W09b-red-mage-source.tsv. For conventional melee,
    // use the existing Elden Ring 3m melee adaptation for native Action range -1.
    // Native shape 3 is a cone; these actions use 120 degrees.
    const IMPACTS: &[(u32, &[HitSegment])] = &[
        (203, &[HitSegment::new(29.0, 33.0, 1.0, 3)]),
        (204, &[HitSegment::new(75.0, 79.0, 1.0, 3)]),
        (7862, &[HitSegment::new(130.0, 134.0, 1.0, 3)]),
        (7504, &[HitSegment::new(12.0, 15.0, 1.0, 1)]),
        // Open with the f9 burst. The live melee cone can connect during HKX arrival
        // (12f of root motion, plus the host's animation dispatch latency).
        (7506, &[HitSegment::new(crate::anim::CORPS_DASH_FRAME, 20.0, 1.0, 1)]),
        (7507, &[HitSegment::new(12.0, 18.0, 1.0, 2)]),
        (7509, &[HitSegment::new(17.0, 21.0, 1.0, 1)]),
        (7510, &[HitSegment::new(19.0, 23.0, 1.0, 2)]),
        (7511, &[HitSegment::new(20.0, 24.0, 1.0, 2)]),
        (7512, &[HitSegment::new(13.0, 16.0, 1.0, 1)]),
        (7513, &[HitSegment::new(15.0, 19.0, 1.0, 1)]),
        (7515, &[HitSegment::new(11.0, 15.0, 1.0, 1)]),
        (7516, &[HitSegment::new(5.0, 8.0, 1.0, 1)]),
        (7517, &[HitSegment::new(34.0, 38.0, 1.0, 2)]),
        (7519, &[HitSegment::new(42.0, 46.0, 1.0, 2)]),
        (7525, &[HitSegment::new(24.0, 28.0, 1.0, 3)]),
        (7526, &[HitSegment::new(20.0, 24.0, 1.0, 3)]),
        (7527, &[HitSegment::new(11.0, 14.0, 1.0, 1)]),
        (7528, &[HitSegment::new(18.0, 21.0, 1.0, 1)]),
        (7529, &[HitSegment::new(5.0, 8.0, 1.0, 2)]),
        (7530, &[HitSegment::new(0.0, 5.0, 1.0, 1)]),
        (16524, &[HitSegment::new(14.0, 18.0, 1.0, 1)]),
        (16525, &[HitSegment::new(0.0, 5.0, 1.0, 1)]),
        (16526, &[HitSegment::new(17.0, 21.0, 1.0, 2)]),
        (16527, &[HitSegment::new(13.0, 16.0, 1.0, 1)]),
        (16528, &[HitSegment::new(22.0, 25.0, 1.0, 2)]),
        (16529, &[HitSegment::new(12.0, 15.0, 1.0, 1)]),
        (16530, &[HitSegment::new(17.0, 21.0, 1.0, 3)]),
        (25856, &[HitSegment::new(12.0, 16.0, 1.0, 2)]),
        (25858, &[HitSegment::new(20.0, 24.0, 1.0, 3)]),
        (37002, &[HitSegment::new(0.0, 5.0, 1.0, 1)]),
        (37003, &[HitSegment::new(0.0, 5.0, 1.0, 2)]),
        (37005, &[HitSegment::new(5.0, 9.0, 1.0, 3)]),
        (37006, &[HitSegment::new(17.0, 21.0, 1.0, 2)]),
        (37007, &[HitSegment::new(38.0, 42.0, 1.0, 3)]),
        (45960, &[HitSegment::new(11.0, 14.0, 1.0, 1)]),
        (45961, &[HitSegment::new(18.0, 21.0, 1.0, 1)]),
        (45962, &[HitSegment::new(5.0, 8.0, 1.0, 2)]),
    ];
    static PROFILES: OnceLock<Vec<SkillHitProfile>> = OnceLock::new();
    PROFILES.get_or_init(|| {
        IMPACTS
            .iter()
            .map(|&(id, segments)| {
                let data = crate::catalog::action(id).expect("impact action metadata");
                let shape = match data.cast_type {
                    1 if id == 7506 || id == 7515 => HitGeometry::MeleeCone {
                        range: if id == 7506 { 3.25 } else { f32::from(data.range) },
                        half_angle_deg: 45.0,
                    },
                    3 => HitGeometry::MeleeCone {
                        range: f32::from(data.area),
                        half_angle_deg: 60.0,
                    },
                    4 => HitGeometry::LineObb {
                        length: f32::from(data.area),
                        half_width: f32::from(data.width) * 0.5,
                    },
                    2 if data.category == 9 => HitGeometry::GroundZone {
                        max_range: f32::from(data.range),
                        radius: f32::from(data.area),
                        tick_interval_sec: 1.0,
                        duration_sec: 0.25,
                    },
                    _ if data.range < 0 => HitGeometry::MeleeCone {
                        range: 3.0,
                        half_angle_deg: 45.0,
                    },
                    _ => HitGeometry::TargetPoint {
                        max_range: f32::from(data.range),
                        aoe_radius: f32::from(data.area),
                    },
                };
                SkillHitProfile {
                    action_id: id,
                    label: data.name,
                    shape,
                    bound_anim_segments: Some((
                        match id {
                            7506 => crate::anim::ANIM_ID_RDM_CORPS,
                            7515 => crate::anim::ANIM_ID_RDM_DISPLACEMENT,
                            _ => data.release_slots[0],
                        },
                        segments,
                    )),
                    default_segments: segments,
                    y_min_offset: -4.0,
                    y_max_offset: 8.0,
                    base_potency: crate::state::action_potency(id, u32::from(data.level), false),
                    combo_potency: crate::state::action_potency(id, 100, true),
                    max_targets: if data.area > 0 { 16 } else { 1 },
                    poise_damage: action_poise_damage(id),
                    applies_dot: false,
                }
            })
            .collect()
    })
}
