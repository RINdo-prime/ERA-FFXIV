//! Gate c: Data-driven FFXIV Samurai multi-hit geometric profiles & dynamic potency damage scaling.
//!
//! Designed for ZERO logic rework in `W02d`:
//! - Each skill declares 1..N `HitSegment`s matching its actual weapon swings (e.g. `月光`/`花车`/`雪风`
//!   2-hit combos, `纷乱雪月花` 3-hit Snow-Moon-Flower burst), with segment weights summing to `1.0`
//!   so total potency remains faithful to FFXIV while every physical slash lands its own crisp hit,
//!   stagger, hit-SFX, and `t0t` impact VFX!
//! - Skills already bound to real `.hkx` animations in `W02b` (`7480`, `7481`, `7482`, `7487`, `7486`)
//!   declare exact `bound_anim_segments` synced to the live `.hkx` + `.tmb` frame clock.
//! - Roll-cancelling mid-combo immediately closes remaining segments (ZERO ghost damage).

pub use er_ffxiv_core::combat::profile::{
    compute_scaled_damage, resolve_baseline_attack_rating, HitGeometry, HitSegment, SkillHitProfile,
};

// --- Static Segment Definitions (weights sum to 1.0 per skill) ---
const SEG_SINGLE_FAST_L1: &[HitSegment] = &[HitSegment::new(2.0, 12.0, 1.0, 1)];
const SEG_SINGLE_MED_L1: &[HitSegment] = &[HitSegment::new(2.0, 14.0, 1.0, 1)];
const SEG_SINGLE_MED_L2: &[HitSegment] = &[HitSegment::new(2.0, 16.0, 1.0, 2)];
const SEG_SINGLE_AOE_L1: &[HitSegment] = &[HitSegment::new(3.0, 15.0, 1.0, 1)];
const SEG_SINGLE_HEAVY_L3: &[HitSegment] = &[HitSegment::new(3.0, 16.0, 1.0, 3)];

// 刃风 (Hakaze — 29030600, 54f: TMB c0t em0@12f + em1@21f, t0t@10f em2@12f + em3@21f)
const SEG_HAKAZE_BOUND: &[HitSegment] = &[
    HitSegment::new(11.0, 17.0, 0.45, 1),
    HitSegment::new(20.0, 26.0, 0.55, 1),
];

// 阵风 (Jinpu — 29030601, 59f: TMB c0t@3f em1@13f, c1t@28f, t0t@13f em0@15f + em1@30f)
const SEG_JINPU_BOUND: &[HitSegment] = &[
    HitSegment::new(13.0, 19.0, 0.45, 1),
    HitSegment::new(28.0, 34.0, 0.55, 1),
];
const SEG_JINPU_DEFAULT: &[HitSegment] = &[
    HitSegment::new(3.0, 10.0, 0.45, 1),
    HitSegment::new(13.0, 21.0, 0.55, 1),
];

// 士风 (Shifu — 29032600, 61f: TMB c0t@1f em1@10f + em0@22f, t0t@2f em4@10f + em0@24f)
const SEG_SHIFU_BOUND: &[HitSegment] = &[
    HitSegment::new(10.0, 16.0, 0.45, 1),
    HitSegment::new(21.0, 27.0, 0.55, 1),
];

// 雪风 (Yukikaze — FFXIV `.pap` ws_s04 74f -> 29030605: TMB c0t em1@21f + t0t em0@21f, c1t@40f + t0t em1@43f)
const SEG_YUKIKAZE_BOUND: &[HitSegment] = &[
    HitSegment::new(20.0, 26.0, 0.45, 1),
    HitSegment::new(40.0, 46.0, 0.55, 2),
];
const SEG_YUKIKAZE_DEFAULT: &[HitSegment] = &[
    HitSegment::new(3.0, 10.0, 0.45, 1),
    HitSegment::new(14.0, 22.0, 0.55, 2),
];

// 月光 (Gekko — FFXIV `.pap` ws_s05 79f -> 29030615: TMB c0t em0@19f + t0t em0@19f, c0t em1@45f + t0t em1@45f)
const SEG_GEKKO_BOUND: &[HitSegment] = &[
    HitSegment::new(18.0, 24.0, 0.40, 1),
    HitSegment::new(43.0, 49.0, 0.60, 2),
];
const SEG_GEKKO_DEFAULT: &[HitSegment] = &[
    HitSegment::new(3.0, 10.0, 0.40, 1),
    HitSegment::new(13.0, 21.0, 0.60, 2),
];

// 花车 (Kasha — FFXIV `.pap` ws_s06 101f -> 29032605: TMB c0t em0@12f + t0t em0@14f, c0t em1@49f + t0t em2@50f)
const SEG_KASHA_BOUND: &[HitSegment] = &[
    HitSegment::new(13.0, 19.0, 0.40, 1),
    HitSegment::new(48.0, 54.0, 0.60, 2),
];
const SEG_KASHA_DEFAULT: &[HitSegment] = &[
    HitSegment::new(3.0, 10.0, 0.40, 1),
    HitSegment::new(13.0, 21.0, 0.60, 2),
];

// 风雅 / 满月 / 樱花 (AoE combo — a000 60503/60504/60506 exact TMB slash frames)
const SEG_FUGA_BOUND: &[HitSegment] = &[HitSegment::new(12.0, 20.0, 1.0, 1)];
const SEG_MANGETSU_BOUND: &[HitSegment] = &[HitSegment::new(10.0, 20.0, 1.0, 1)];
const SEG_OKA_BOUND: &[HitSegment] = &[HitSegment::new(10.0, 20.0, 1.0, 1)];

// 彼岸花 / 回返彼岸花 (Higanbana — 29032610, 50f: TMB c0t em1@5f, t0t@8f)
const SEG_HIGANBANA_BOUND: &[HitSegment] = &[HitSegment::new(6.0, 14.0, 1.0, 2)];

// 天下五剑 / 回返五剑 (Tenka Goken — 29032601, 56f: TMB c0w em1@8f, em2@16f, em0@20f)
const SEG_TENKA_GOKEN_BOUND: &[HitSegment] = &[
    HitSegment::new(7.0, 13.0, 0.40, 1),
    HitSegment::new(15.0, 22.0, 0.60, 2),
];
const SEG_TENKA_GOKEN: &[HitSegment] = &[
    HitSegment::new(3.0, 9.0, 0.40, 1),
    HitSegment::new(11.0, 19.0, 0.60, 2),
];

// 纷乱雪月花 & 回返雪月花 (Midare/Kaeshi Setsugekka — FFXIV `.pap` cbbm_mgc_sam_3 73f -> 29032615):
// TMB c0t em2@4f + t0t em0@6f (instant iai draw slash), c0t em0@12f + t0t em1@16f (spin finisher).
// Weight distribution `0.35 + 0.65 = 1.00` conserves full 640 potency across the 2 actual FFXIV slashes.
const SEG_MIDARE_BOUND: &[HitSegment] = &[
    HitSegment::new(5.0, 10.0, 0.35, 2),
    HitSegment::new(15.0, 21.0, 0.65, 3),
];
const SEG_MIDARE_DEFAULT: &[HitSegment] = &[
    HitSegment::new(2.0, 10.0, 0.35, 2),
    HitSegment::new(12.0, 22.0, 0.65, 3),
];

// 必杀剑·震天 / 九天 / 晓天 / 夜天 / 红莲 / 闪影 / 照破 (a000 60507..60541 exact TMB hit frames)
const SEG_SHINTEN_BOUND: &[HitSegment] = &[HitSegment::new(12.0, 19.0, 1.0, 2)];
const SEG_KYUTEN_BOUND: &[HitSegment] = &[
    HitSegment::new(12.0, 18.0, 0.40, 1),
    HitSegment::new(26.0, 34.0, 0.60, 2),
];
const SEG_GYOTEN_BOUND: &[HitSegment] = &[HitSegment::new(10.0, 18.0, 1.0, 1)];
const SEG_YATEN_BOUND: &[HitSegment] = &[HitSegment::new(5.0, 12.0, 1.0, 1)];
const SEG_GUREN_BOUND: &[HitSegment] = &[
    HitSegment::new(12.0, 18.0, 0.45, 2),
    HitSegment::new(19.0, 27.0, 0.55, 3),
];
const SEG_SENEI_BOUND: &[HitSegment] = &[
    HitSegment::new(15.0, 20.0, 0.40, 2),
    HitSegment::new(21.0, 27.0, 0.60, 3),
];
const SEG_SHOHA_BOUND: &[HitSegment] = &[
    HitSegment::new(13.0, 20.0, 0.45, 2),
    HitSegment::new(38.0, 46.0, 0.55, 3),
];

// 必杀剑·红莲 / 必杀剑·闪影 (unbound defaults)
const SEG_GUREN_2HIT: &[HitSegment] = &[
    HitSegment::new(3.0, 10.0, 0.45, 2),
    HitSegment::new(12.0, 20.0, 0.55, 3),
];
const SEG_SENEI_2HIT: &[HitSegment] = &[
    HitSegment::new(3.0, 9.0, 0.40, 2),
    HitSegment::new(11.0, 18.0, 0.60, 3),
];

// 燕飞 (Enpi — detached projectile window)
const SEG_ENPI_BOUND: &[HitSegment] = &[HitSegment::new(14.0, 55.0, 1.0, 1)];
const SEG_ENPI_DEFAULT: &[HitSegment] = &[HitSegment::new(1.0, 45.0, 1.0, 1)];

// --- W07b 6.0/7.0 + LB1/2/3 + Melee Role Action exact 30fps TMB/AVFX hit segments ---
// 晓风 (Gyofu — 701030, 45f: TMB c0x/t0x@12f, em=[0,9])
const SEG_GYOFU_BOUND: &[HitSegment] = &[
    HitSegment::new(12.0, 18.0, 0.45, 1),
    HitSegment::new(21.0, 27.0, 0.55, 1),
];
// 风光 (Fuko — 701026, 56f: TMB c0x@0f, em=[8,10])
const SEG_FUKO_BOUND: &[HitSegment] = &[HitSegment::new(8.0, 18.0, 1.0, 1)];
// 奥义斩浪 (Ogi Namikiri — 701027, 50f: single heavy 1-hit cleave)
const SEG_OGI_BOUND: &[HitSegment] = &[HitSegment::new(8.0, 18.0, 1.0, 3)];
// 回返斩浪 (Kaeshi: Namikiri — 701028, 88f: single heavy 1-hit cleave)
const SEG_KAESHI_NAMIKIRI_BOUND: &[HitSegment] = &[HitSegment::new(8.0, 18.0, 1.0, 3)];
// 残心 (Zanshin — 701031, 63f: TMB c0x@0f em=[10,22], c1x@25f)
const SEG_ZANSHIN_BOUND: &[HitSegment] = &[
    HitSegment::new(10.0, 17.0, 0.40, 2),
    HitSegment::new(22.0, 30.0, 0.60, 3),
];
// 天道五剑 / 天道回返五剑 (Tendo Goken — 701032, 45f: TMB c0x@1f em=[0,5,10,15])
const SEG_TENDO_GOKEN_BOUND: &[HitSegment] = &[
    HitSegment::new(6.0, 13.0, 0.40, 2),
    HitSegment::new(15.0, 23.0, 0.60, 3),
];
// 天道雪月花 (Tendo Setsugekka — 701033, 76f: TMB t0x@3f em=[0,10,21])
const SEG_TENDO_MIDARE_BOUND: &[HitSegment] = &[
    HitSegment::new(4.0, 10.0, 0.25, 2),
    HitSegment::new(13.0, 19.0, 0.30, 2),
    HitSegment::new(24.0, 31.0, 0.45, 3),
];
// 天道回返雪月花 (Tendo Kaeshi Setsugekka — 701034, 84f: TMB t0x@23f em=[0,5,10])
const SEG_TENDO_KAESHI_BOUND: &[HitSegment] = &[
    HitSegment::new(22.0, 27.0, 0.25, 2),
    HitSegment::new(28.0, 33.0, 0.30, 2),
    HitSegment::new(34.0, 40.0, 0.45, 3),
];
// 勇猛烈斩 LB1 (Braver — 701035, 113f: TMB t0s@24, t1s@44, t2s@57)
const SEG_LB1_BRAVER_BOUND: &[HitSegment] = &[
    HitSegment::new(23.0, 29.0, 0.25, 2),
    HitSegment::new(43.0, 49.0, 0.30, 2),
    HitSegment::new(56.0, 64.0, 0.45, 3),
];
// 刀光剑舞 LB2 (Bladedance — 701036, 125f: TMB t0s@26,34,44,57,70, t1s@95)
const SEG_LB2_BLADEDANCE_BOUND: &[HitSegment] = &[
    HitSegment::new(25.0, 32.0, 0.20, 2),
    HitSegment::new(43.0, 50.0, 0.20, 2),
    HitSegment::new(68.0, 76.0, 0.25, 2),
    HitSegment::new(94.0, 104.0, 0.35, 3),
];
// 生者必灭 LB3 (Doom of the Living — 701037, 265f: TMB 11t/12t em@13..39, 15t@15,34, 14t/16t@66..67)
const SEG_LB3_DOOM_BOUND: &[HitSegment] = &[
    HitSegment::new(14.0, 21.0, 0.15, 2),
    HitSegment::new(24.0, 31.0, 0.15, 2),
    HitSegment::new(35.0, 43.0, 0.20, 2),
    HitSegment::new(65.0, 76.0, 0.50, 3),
];
// 扫腿 (Leg Sweep — 701044, 60f: TMB c0c@14f, Elden Ring dmgLevel=5 knockdown/trip sweep!)
const SEG_LEG_SWEEP_BOUND: &[HitSegment] = &[HitSegment::new(13.0, 22.0, 1.0, 5)];
const SEG_LEG_SWEEP_DEFAULT: &[HitSegment] = &[HitSegment::new(3.0, 14.0, 1.0, 5)];

/// Authoritative data-driven hit profile table for all damaging Samurai skills.
pub const SKILL_HIT_PROFILES: &[SkillHitProfile] = &[
    // --- Single-Target 3-Sen Combos ---
    SkillHitProfile {
        action_id: 7477, // 刃风 (Hakaze -> a000_701001)
        label: "刃风",
        shape: HitGeometry::MeleeCone {
            range: 3.4,
            half_angle_deg: 55.0,
        },
        bound_anim_segments: Some((701001, SEG_HAKAZE_BOUND)),
        default_segments: SEG_SINGLE_FAST_L1,
        y_min_offset: -0.4,
        y_max_offset: 2.2,
        base_potency: 200,
        combo_potency: 200,
        max_targets: 1,
        poise_damage: 5.5, // Authentic 1H Katana R1 stance scale (5.5)
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 7478, // 阵风 (Jinpu -> a000_701002, 2 hits)
        label: "阵风",
        shape: HitGeometry::MeleeCone {
            range: 3.6,
            half_angle_deg: 60.0,
        },
        bound_anim_segments: Some((701002, SEG_JINPU_BOUND)),
        default_segments: SEG_JINPU_DEFAULT,
        y_min_offset: -0.4,
        y_max_offset: 2.2,
        base_potency: 140,
        combo_potency: 300, // CN 7.0 EXD Action[7478]
        max_targets: 1,
        poise_damage: 7.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 7479, // 士风 (Shifu -> a000_701003, 2 hits)
        label: "士风",
        shape: HitGeometry::MeleeCone {
            range: 3.6,
            half_angle_deg: 60.0,
        },
        bound_anim_segments: Some((701003, SEG_SHIFU_BOUND)),
        default_segments: SEG_SINGLE_MED_L1,
        y_min_offset: -0.4,
        y_max_offset: 2.2,
        base_potency: 140,
        combo_potency: 300, // CN 7.0 EXD Action[7479]
        max_targets: 1,
        poise_damage: 7.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 7480, // 雪风 (Yukikaze — FFXIV_Action_SM 701004, 2 hits!)
        label: "雪风",
        shape: HitGeometry::MeleeCone {
            range: 3.9,
            half_angle_deg: 60.0,
        },
        bound_anim_segments: Some((701004, SEG_YUKIKAZE_BOUND)),
        default_segments: SEG_YUKIKAZE_DEFAULT,
        y_min_offset: -0.4,
        y_max_offset: 2.4,
        base_potency: 160,
        combo_potency: 340, // CN 7.0 EXD Action[7480]
        max_targets: 1,
        poise_damage: 8.5,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 7481, // 月光 (Gekko — FFXIV_Action_SM 701005, 2 hits!)
        label: "月光",
        shape: HitGeometry::MeleeCone {
            range: 4.0,
            half_angle_deg: 65.0,
        },
        bound_anim_segments: Some((701005, SEG_GEKKO_BOUND)),
        default_segments: SEG_GEKKO_DEFAULT,
        y_min_offset: -0.4,
        y_max_offset: 2.6,
        base_potency: 160,
        combo_potency: 370, // CN 7.0 EXD Action[7481] (Rear +12% -> ~414)
        max_targets: 1,
        poise_damage: 9.5,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 7482, // 花车 (Kasha — FFXIV_Action_SM 701006, 2 hits!)
        label: "花车",
        shape: HitGeometry::MeleeCone {
            range: 4.0,
            half_angle_deg: 65.0,
        },
        bound_anim_segments: Some((701006, SEG_KASHA_BOUND)),
        default_segments: SEG_KASHA_DEFAULT,
        y_min_offset: -0.4,
        y_max_offset: 2.5,
        base_potency: 160,
        combo_potency: 370, // CN 7.0 EXD Action[7482] (Flank +12% -> ~414)
        max_targets: 1,
        poise_damage: 9.5,
        applies_dot: false,
    },
    // --- AoE Combos ---
    SkillHitProfile {
        action_id: 7483, // 风雅 (Fuga -> a000_701007)
        label: "风雅",
        shape: HitGeometry::MeleeCone {
            range: 6.2,
            half_angle_deg: 65.0,
        },
        bound_anim_segments: Some((701007, SEG_FUGA_BOUND)),
        default_segments: SEG_SINGLE_MED_L1,
        y_min_offset: -0.5,
        y_max_offset: 2.6,
        base_potency: 90,
        combo_potency: 90,
        max_targets: usize::MAX,
        poise_damage: 5.5,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 7484, // 满月 (Mangetsu -> a000_701008)
        label: "满月",
        shape: HitGeometry::CircleAoe { radius: 5.2 },
        bound_anim_segments: Some((701008, SEG_MANGETSU_BOUND)),
        default_segments: SEG_SINGLE_AOE_L1,
        y_min_offset: -0.5,
        y_max_offset: 2.6,
        base_potency: 100,
        combo_potency: 120,
        max_targets: usize::MAX,
        poise_damage: 6.5,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 7485, // 樱花 (Oka -> a000_701009)
        label: "樱花",
        shape: HitGeometry::CircleAoe { radius: 5.2 },
        bound_anim_segments: Some((701009, SEG_OKA_BOUND)),
        default_segments: SEG_SINGLE_AOE_L1,
        y_min_offset: -0.5,
        y_max_offset: 2.6,
        base_potency: 100,
        combo_potency: 120,
        max_targets: usize::MAX,
        poise_damage: 6.5,
        applies_dot: false,
    },
    // --- Ranged Detached Projectile ---
    SkillHitProfile {
        action_id: 7486, // 燕飞 (Enpi -> a000_701010)
        label: "燕飞",
        shape: HitGeometry::Projectile {
            max_range: 14.5,
            speed_mps: 30.0,
            radius: 0.78,
            launch_frame: 2.0,
            bound_launch_frame: 15.0,
        },
        bound_anim_segments: Some((701010, SEG_ENPI_BOUND)),
        default_segments: SEG_ENPI_DEFAULT,
        y_min_offset: -3.0,
        y_max_offset: 5.0,
        base_potency: 100,
        combo_potency: 270, // CN 7.0 EXD Action[7486]: “燕飞效果提高”状态中威力：270
        max_targets: 1,
        poise_damage: 5.5,
        applies_dot: false,
    },
    // --- 3-Tier Iaijutsu & Tsubame-gaeshi ---
    SkillHitProfile {
        action_id: 7489, // 彼岸花 (Higanbana -> a000_701012)
        label: "彼岸花",
        shape: HitGeometry::MeleeCone {
            range: 4.5,
            half_angle_deg: 65.0,
        },
        bound_anim_segments: Some((701012, SEG_HIGANBANA_BOUND)),
        default_segments: SEG_SINGLE_MED_L2,
        y_min_offset: -0.5,
        y_max_offset: 2.8,
        base_potency: 200,
        combo_potency: 200,
        max_targets: 1,
        poise_damage: 10.0,
        applies_dot: true,
    },
    SkillHitProfile {
        action_id: 16484, // 回返彼岸花 (Kaeshi: Higanbana -> a000_701012)
        label: "回返彼岸花",
        shape: HitGeometry::MeleeCone {
            range: 4.5,
            half_angle_deg: 65.0,
        },
        bound_anim_segments: Some((701012, SEG_HIGANBANA_BOUND)),
        default_segments: SEG_SINGLE_MED_L2,
        y_min_offset: -0.5,
        y_max_offset: 2.8,
        base_potency: 200,
        combo_potency: 200,
        max_targets: 1,
        poise_damage: 10.0,
        applies_dot: true,
    },
    SkillHitProfile {
        action_id: 7488, // 天下五剑 (Tenka Goken 6.1+ 360-deg Circle AoE -> a000_701013, 2 hits)
        label: "天下五剑",
        shape: HitGeometry::CircleAoe { radius: 8.0 },
        bound_anim_segments: Some((701013, SEG_TENKA_GOKEN_BOUND)),
        default_segments: SEG_TENKA_GOKEN,
        y_min_offset: -0.6,
        y_max_offset: 3.2,
        base_potency: 300,
        combo_potency: 300,
        max_targets: usize::MAX,
        poise_damage: 14.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 16485, // 回返五剑 (Kaeshi: Goken 6.1+ 360-deg Circle AoE -> a000_701013, 2 hits)
        label: "回返五剑",
        shape: HitGeometry::CircleAoe { radius: 8.0 },
        bound_anim_segments: Some((701013, SEG_TENKA_GOKEN_BOUND)),
        default_segments: SEG_TENKA_GOKEN,
        y_min_offset: -0.6,
        y_max_offset: 3.2,
        base_potency: 300,
        combo_potency: 300,
        max_targets: usize::MAX,
        poise_damage: 14.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 7487, // 纷乱雪月花 (Midare Setsugekka -> a000_701014, 2 hits)
        label: "纷乱雪月花",
        shape: HitGeometry::MeleeCone {
            range: 4.6,
            half_angle_deg: 70.0,
        },
        bound_anim_segments: Some((701014, SEG_MIDARE_BOUND)),
        default_segments: SEG_MIDARE_DEFAULT,
        y_min_offset: -0.6,
        y_max_offset: 3.4,
        base_potency: 680, // CN 7.0 EXD Action[7487]
        combo_potency: 680,
        max_targets: 1,
        poise_damage: 20.0, // ~0.67x Unsheathe R2 (30); Midare + Kaeshi = 40 stance
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 16486, // 回返雪月花 (Kaeshi: Setsugekka -> a000_701014 + mgc_2kt006c1t)
        label: "回返雪月花",
        shape: HitGeometry::MeleeCone {
            range: 4.6,
            half_angle_deg: 70.0,
        },
        bound_anim_segments: Some((701014, SEG_MIDARE_BOUND)),
        default_segments: SEG_MIDARE_DEFAULT,
        y_min_offset: -0.6,
        y_max_offset: 3.4,
        base_potency: 680, // CN 7.0 EXD Action[16486]
        combo_potency: 680,
        max_targets: 1,
        poise_damage: 20.0,
        applies_dot: false,
    },
    // --- Kenki & Meditation oGCDs ---
    SkillHitProfile {
        action_id: 7490, // 必杀剑·震天 (Hissatsu: Shinten -> a000_701015)
        label: "必杀剑·震天",
        shape: HitGeometry::MeleeCone {
            range: 4.0,
            half_angle_deg: 55.0,
        },
        bound_anim_segments: Some((701015, SEG_SHINTEN_BOUND)),
        default_segments: SEG_SINGLE_MED_L2,
        y_min_offset: -0.4,
        y_max_offset: 2.5,
        base_potency: 250,
        combo_potency: 250,
        max_targets: 1,
        poise_damage: 7.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 7491, // 必杀剑·九天 (Hissatsu: Kyuten -> a000_701016)
        label: "必杀剑·九天",
        shape: HitGeometry::CircleAoe { radius: 5.2 },
        bound_anim_segments: Some((701016, SEG_KYUTEN_BOUND)),
        default_segments: SEG_SINGLE_AOE_L1,
        y_min_offset: -0.5,
        y_max_offset: 2.6,
        base_potency: 100,
        combo_potency: 100,
        max_targets: usize::MAX,
        poise_damage: 6.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 7492, // 必杀剑·晓天 (Hissatsu: Gyoten -> a000_701017)
        label: "必杀剑·晓天",
        shape: HitGeometry::MeleeCone {
            range: 4.6,
            half_angle_deg: 55.0,
        },
        bound_anim_segments: Some((701017, SEG_GYOTEN_BOUND)),
        default_segments: SEG_SINGLE_FAST_L1,
        y_min_offset: -0.4,
        y_max_offset: 2.4,
        base_potency: 100,
        combo_potency: 100,
        max_targets: 1,
        poise_damage: 6.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 7493, // 必杀剑·夜天 (Hissatsu: Yaten -> a000_701018)
        label: "必杀剑·夜天",
        shape: HitGeometry::MeleeCone {
            range: 4.2,
            half_angle_deg: 65.0,
        },
        bound_anim_segments: Some((701018, SEG_YATEN_BOUND)),
        default_segments: SEG_SINGLE_FAST_L1,
        y_min_offset: -0.4,
        y_max_offset: 2.4,
        base_potency: 100,
        combo_potency: 100,
        max_targets: 1,
        poise_damage: 5.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 7496, // 必杀剑·红莲 (Hissatsu: Guren -> a000_701019, Line OBB, 2 hits)
        label: "必杀剑·红莲",
        shape: HitGeometry::LineObb {
            length: 10.0,
            half_width: 1.8,
        },
        bound_anim_segments: Some((701019, SEG_GUREN_BOUND)),
        default_segments: SEG_GUREN_2HIT,
        y_min_offset: -0.6,
        y_max_offset: 3.2,
        base_potency: 400, // CN 7.0 EXD Action[7496]
        combo_potency: 400,
        max_targets: usize::MAX,
        poise_damage: 14.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 16481, // 必杀剑·闪影 (Hissatsu: Senei -> a000_701020, Line OBB, 2 hits)
        label: "必杀剑·闪影",
        shape: HitGeometry::LineObb {
            length: 5.5,
            half_width: 1.4,
        },
        bound_anim_segments: Some((701020, SEG_SENEI_BOUND)),
        default_segments: SEG_SENEI_2HIT,
        y_min_offset: -0.5,
        y_max_offset: 3.0,
        base_potency: 800,
        combo_potency: 800,
        max_targets: 1,
        poise_damage: 16.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 16487, // 照破 (Shoha -> a000_701021, Line OBB, 2 hits)
        label: "照破",
        shape: HitGeometry::LineObb {
            length: 8.5,
            half_width: 1.7,
        },
        bound_anim_segments: Some((701021, SEG_SHOHA_BOUND)),
        default_segments: SEG_SINGLE_HEAVY_L3,
        y_min_offset: -0.5,
        y_max_offset: 3.0,
        base_potency: 640, // CN 7.0 EXD Action[16487]
        combo_potency: 640,
        max_targets: usize::MAX,
        poise_damage: 16.0,
        applies_dot: false,
    },
    // --- W07b 6.0 / 7.0 Expansions ---
    SkillHitProfile {
        action_id: 36963, // 晓风 (Gyofu -> a000_701030)
        label: "晓风",
        shape: HitGeometry::MeleeCone {
            range: 3.6,
            half_angle_deg: 55.0,
        },
        bound_anim_segments: Some((701030, SEG_GYOFU_BOUND)),
        default_segments: SEG_SINGLE_FAST_L1,
        y_min_offset: -0.4,
        y_max_offset: 2.3,
        base_potency: 240,
        combo_potency: 240,
        max_targets: 1,
        poise_damage: 6.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 25780, // 风光 (Fuko -> a000_701026)
        label: "风光",
        shape: HitGeometry::CircleAoe { radius: 5.2 },
        bound_anim_segments: Some((701026, SEG_FUKO_BOUND)),
        default_segments: SEG_SINGLE_AOE_L1,
        y_min_offset: -0.5,
        y_max_offset: 2.6,
        base_potency: 100,
        combo_potency: 100,
        max_targets: usize::MAX,
        poise_damage: 6.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 25781, // 奥义斩浪 (Ogi Namikiri -> a000_701027)
        label: "奥义斩浪",
        shape: HitGeometry::MeleeCone {
            range: 8.0,
            half_angle_deg: 65.0,
        },
        bound_anim_segments: Some((701027, SEG_OGI_BOUND)),
        default_segments: SEG_SINGLE_HEAVY_L3,
        y_min_offset: -0.6,
        y_max_offset: 3.4,
        base_potency: 1000, // CN 7.0 EXD Action[25781]
        combo_potency: 1000,
        max_targets: usize::MAX,
        poise_damage: 22.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 25782, // 回返斩浪 (Kaeshi: Namikiri -> a000_701028)
        label: "回返斩浪",
        shape: HitGeometry::MeleeCone {
            range: 8.0,
            half_angle_deg: 65.0,
        },
        bound_anim_segments: Some((701028, SEG_KAESHI_NAMIKIRI_BOUND)),
        default_segments: SEG_SINGLE_HEAVY_L3,
        y_min_offset: -0.6,
        y_max_offset: 3.4,
        base_potency: 1000, // CN 7.0 EXD Action[25782]
        combo_potency: 1000,
        max_targets: usize::MAX,
        poise_damage: 22.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 36964, // 残心 (Zanshin -> a000_701031)
        label: "残心",
        shape: HitGeometry::MeleeCone {
            range: 8.0,
            half_angle_deg: 65.0,
        },
        bound_anim_segments: Some((701031, SEG_ZANSHIN_BOUND)),
        default_segments: SEG_GUREN_2HIT,
        y_min_offset: -0.6,
        y_max_offset: 3.4,
        base_potency: 940,
        combo_potency: 940,
        max_targets: usize::MAX,
        poise_damage: 18.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 36965, // 天道五剑 (Tendo Goken -> a000_701032)
        label: "天道五剑",
        shape: HitGeometry::CircleAoe { radius: 8.5 },
        bound_anim_segments: Some((701032, SEG_TENDO_GOKEN_BOUND)),
        default_segments: SEG_TENKA_GOKEN,
        y_min_offset: -0.6,
        y_max_offset: 3.4,
        base_potency: 410,
        combo_potency: 410,
        max_targets: usize::MAX,
        poise_damage: 18.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 36967, // 天道回返五剑 (Tendo Kaeshi Goken -> a000_701032)
        label: "天道回返五剑",
        shape: HitGeometry::CircleAoe { radius: 8.5 },
        bound_anim_segments: Some((701032, SEG_TENDO_GOKEN_BOUND)),
        default_segments: SEG_TENKA_GOKEN,
        y_min_offset: -0.6,
        y_max_offset: 3.4,
        base_potency: 410,
        combo_potency: 410,
        max_targets: usize::MAX,
        poise_damage: 18.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 36966, // 天道雪月花 (Tendo Setsugekka -> a000_701033)
        label: "天道雪月花",
        shape: HitGeometry::MeleeCone {
            range: 5.2,
            half_angle_deg: 70.0,
        },
        bound_anim_segments: Some((701033, SEG_TENDO_MIDARE_BOUND)),
        default_segments: SEG_MIDARE_DEFAULT,
        y_min_offset: -0.6,
        y_max_offset: 3.6,
        base_potency: 1100, // CN 7.0 EXD Action[36966]
        combo_potency: 1100,
        max_targets: 1,
        poise_damage: 24.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 36968, // 天道回返雪月花 (Tendo Kaeshi Setsugekka -> a000_701034)
        label: "天道回返雪月花",
        shape: HitGeometry::MeleeCone {
            range: 5.2,
            half_angle_deg: 70.0,
        },
        bound_anim_segments: Some((701034, SEG_TENDO_KAESHI_BOUND)),
        default_segments: SEG_MIDARE_DEFAULT,
        y_min_offset: -0.6,
        y_max_offset: 3.6,
        base_potency: 1100, // CN 7.0 EXD Action[36968]
        combo_potency: 1100,
        max_targets: 1,
        poise_damage: 24.0,
        applies_dot: false,
    },
    // --- Single-Player Melee Limit Break 1/2/3 ---
    SkillHitProfile {
        action_id: 200, // 勇猛烈斩 LB1 (Braver -> a000_701035)
        label: "勇猛烈斩",
        shape: HitGeometry::MeleeCone {
            range: 6.5,
            half_angle_deg: 70.0,
        },
        bound_anim_segments: Some((701035, SEG_LB1_BRAVER_BOUND)),
        default_segments: SEG_MIDARE_DEFAULT,
        y_min_offset: -0.8,
        y_max_offset: 4.0,
        base_potency: 1600,
        combo_potency: 1600,
        max_targets: 1,
        poise_damage: 45.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 201, // 刀光剑舞 LB2 (Bladedance -> a000_701036)
        label: "刀光剑舞",
        shape: HitGeometry::MeleeCone {
            range: 7.0,
            half_angle_deg: 75.0,
        },
        bound_anim_segments: Some((701036, SEG_LB2_BLADEDANCE_BOUND)),
        default_segments: SEG_MIDARE_DEFAULT,
        y_min_offset: -0.8,
        y_max_offset: 4.2,
        base_potency: 3200,
        combo_potency: 3200,
        max_targets: 1,
        poise_damage: 65.0,
        applies_dot: false,
    },
    SkillHitProfile {
        action_id: 7861, // 生者必灭 LB3 (Doom of the Living -> a000_701037)
        label: "生者必灭",
        shape: HitGeometry::MeleeCone {
            range: 8.5,
            half_angle_deg: 80.0,
        },
        bound_anim_segments: Some((701037, SEG_LB3_DOOM_BOUND)),
        default_segments: SEG_MIDARE_DEFAULT,
        y_min_offset: -1.0,
        y_max_offset: 5.0,
        base_potency: 5500,
        combo_potency: 5500,
        max_targets: 1,
        poise_damage: 95.0,
        applies_dot: false,
    },
    // --- Melee Role Action: Leg Sweep (high-poise stun/interruption) ---
    SkillHitProfile {
        action_id: 7863, // 扫腿 (Leg Sweep -> a000_701044)
        label: "扫腿",
        shape: HitGeometry::MeleeCone {
            range: 3.6,
            half_angle_deg: 55.0,
        },
        bound_anim_segments: Some((701044, SEG_LEG_SWEEP_BOUND)),
        default_segments: SEG_LEG_SWEEP_DEFAULT,
        y_min_offset: -0.4,
        y_max_offset: 2.2,
        base_potency: 80,
        combo_potency: 80,
        max_targets: 1,
        poise_damage: 35.0, // High-poise stun kick (~Unsheathe R2)
        applies_dot: false,
    },
];

/// Look up the geometric hit profile for an executed Samurai action ID (`None` for self-buffs).
pub fn lookup_hit_profile(action_id: u32) -> Option<&'static SkillHitProfile> {
    SKILL_HIT_PROFILES.iter().find(|p| p.action_id == action_id)
}

/// FFXIV Fugetsu (风月) 13% damage multiplier.
pub const FUGETSU_DAMAGE_MULT: f32 = 1.13;
/// Restored FFXIV Hissatsu: Kaiten (必杀剑·回天) 50% potency multiplier on Iaijutsu / Ogi Namikiri.
pub const KAITEN_DAMAGE_MULT: f32 = 1.50;
/// Live Rear/Flank positional bonus multiplier for `月光 (Rear)` & `花车 (Flank)` (or under `真北`).
pub const POSITIONAL_BONUS_MULT: f32 = 1.12;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets::ALL_M2_SAMURAI_ACTION_IDS;

    #[test]
    fn every_damaging_m2_skill_has_hit_profile_and_buffs_return_none() {
        let non_damaging = [7499u32, 16482, 7498]; // Meikyo, Ikishoten, Third Eye
        for &aid in &ALL_M2_SAMURAI_ACTION_IDS {
            if non_damaging.contains(&aid) {
                assert!(
                    lookup_hit_profile(aid).is_none(),
                    "buff action {aid} should not have a damaging hit profile"
                );
            } else {
                let p = lookup_hit_profile(aid)
                    .unwrap_or_else(|| panic!("damaging action {aid} missing from SKILL_HIT_PROFILES"));
                assert!(p.base_potency > 0 && p.combo_potency >= p.base_potency);
                assert!(!p.default_segments.is_empty());
                let def_sum: f32 = p.default_segments.iter().map(|s| s.weight).sum();
                assert!(
                    (def_sum - 1.0).abs() < 1e-4,
                    "default segment weights for {aid} must sum to 1.0, got {def_sum}"
                );
                for seg in p.default_segments {
                    assert!(seg.end_frame > seg.start_frame);
                }
                if let Some((_, bsegs)) = p.bound_anim_segments {
                    let b_sum: f32 = bsegs.iter().map(|s| s.weight).sum();
                    assert!(
                        (b_sum - 1.0).abs() < 1e-4,
                        "bound segment weights for {aid} must sum to 1.0, got {b_sum}"
                    );
                }
            }
        }
        // Multi-hit verification: Yukikaze/Gekko/Kasha/Midare(bound FFXIV_Action_SM HKX 701004..701014) = 2 physical blade swings!
        assert_eq!(
            lookup_hit_profile(36963).unwrap().active_segments(Some(701030)),
            &[
                HitSegment::new(12.0, 18.0, 0.45, 1),
                HitSegment::new(21.0, 27.0, 0.55, 1),
            ]
        );
        assert_eq!(lookup_hit_profile(7480).unwrap().active_segments(Some(701004)).len(), 2);
        assert_eq!(lookup_hit_profile(7481).unwrap().active_segments(Some(701005)).len(), 2);
        assert_eq!(lookup_hit_profile(7482).unwrap().active_segments(Some(701006)).len(), 2);
        assert_eq!(lookup_hit_profile(7487).unwrap().active_segments(Some(701014)).len(), 2);
        assert_eq!(lookup_hit_profile(7480).unwrap().active_segments(None), SEG_YUKIKAZE_DEFAULT);

        // W07b 13 damaging expansion profiles + 7 non-damaging buffs/debuffs
        let w07b_damaging = [
            (36963u32, 701030i32),
            (25780, 701026),
            (25781, 701027),
            (25782, 701028),
            (36964, 701031),
            (36965, 701032),
            (36967, 701032),
            (36966, 701033),
            (36968, 701034),
            (200, 701035),
            (201, 701036),
            (7861, 701037),
            (7863, 701044),
        ];
        for (aid, expected_anim) in w07b_damaging {
            let p = lookup_hit_profile(aid)
                .unwrap_or_else(|| panic!("W07b damaging action {aid} missing from SKILL_HIT_PROFILES"));
            let (bound_id, bsegs) = p
                .bound_anim_segments
                .unwrap_or_else(|| panic!("W07b action {aid} missing bound_anim_segments"));
            assert_eq!(bound_id, expected_anim, "bound anim mismatch for {aid}");
            let b_sum: f32 = bsegs.iter().map(|s| s.weight).sum();
            assert!((b_sum - 1.0).abs() < 1e-4, "bound weights sum for {aid} got {b_sum}");
        }
        for buff_id in [7494u32, 36962, 7541, 7542, 7546, 7548, 7549] {
            assert!(
                lookup_hit_profile(buff_id).is_none(),
                "W07b non-damaging action {buff_id} should not have a hit profile"
            );
        }
        // Ogi Namikiri (25781) & Kaeshi: Namikiri (25782) are strictly 1-hit heavy cleaves
        assert_eq!(lookup_hit_profile(25781).unwrap().active_segments(Some(701027)).len(), 1);
        assert_eq!(lookup_hit_profile(25781).unwrap().active_segments(None).len(), 1);
        assert_eq!(lookup_hit_profile(25782).unwrap().active_segments(Some(701028)).len(), 1);
        assert_eq!(lookup_hit_profile(25782).unwrap().active_segments(None).len(), 1);
        // Leg Sweep (7863) uses knockdown/trip damage_level=5
        assert_eq!(lookup_hit_profile(7863).unwrap().active_segments(Some(701044))[0].damage_level, 5);
    }

    #[test]
    fn dynamic_potency_scaling_matches_limgrave_r1_and_midare_burst_ratios() {
        let ar = resolve_baseline_attack_rating(160, 12);
        assert!((ar - 160.0).abs() < 1e-4);
        let fallback_ar = resolve_baseline_attack_rating(0, 10);
        assert!((fallback_ar - 150.0).abs() < 1e-4);

        let p100 = compute_scaled_damage(100, ar, 1.0);
        let midare = compute_scaled_damage(680, ar, 1.0);
        let midare_buffed = compute_scaled_damage(680, ar, FUGETSU_DAMAGE_MULT);

        assert!(p100 > 120.0 && p100 < 160.0, "100 potency got {p100}");
        assert!(((midare / p100) - 6.8).abs() < 0.02);
        assert!(((midare_buffed / midare) - FUGETSU_DAMAGE_MULT).abs() < 0.01);

        // W07c Gate c: kit_balance_mult monotonically normalizes RL 1..120 kit density
        use crate::samurai::actions::SamuraiUnlockCaps;
        let m1 = SamuraiUnlockCaps::from_rune_level(1).kit_balance_mult();
        let m58 = SamuraiUnlockCaps::from_rune_level(58).kit_balance_mult();
        let m80 = SamuraiUnlockCaps::from_rune_level(80).kit_balance_mult();
        let m120 = SamuraiUnlockCaps::from_rune_level(120).kit_balance_mult();
        assert!((m1 - 1.0).abs() < 1e-4, "RL 1 base kit must be 1.0, got {m1}");
        assert!(m1 > m58 && m58 > m80 && m80 > m120);
        assert!(
            (m120 - 0.465).abs() < 0.02,
            "RL 120 full 7.0 kit density normalizer expected ~0.465, got {m120}"
        );

        // W07c Gate 0 & c: Enpi (7486) enhanced potency = 270; stance values match authentic ER Katana scale
        let enpi = lookup_hit_profile(7486).unwrap();
        assert_eq!(enpi.effective_potency(false, false), 100);
        assert_eq!(enpi.effective_potency(false, true), 270);
        assert!((lookup_hit_profile(7477).unwrap().poise_damage - 5.5).abs() < 1e-4);
        assert!((lookup_hit_profile(7487).unwrap().poise_damage - 20.0).abs() < 1e-4);
        assert!((lookup_hit_profile(36966).unwrap().poise_damage - 24.0).abs() < 1e-4);
        assert!((lookup_hit_profile(7863).unwrap().poise_damage - 35.0).abs() < 1e-4);
    }
}
