use er_ffxiv_core::anim_bridge::{
    JobAnimConfig, MobilityMotionConfig, MobilityMotionKind, SkillAnimBinding,
};
use er_ffxiv_core::combat::profile::{HitGeometry, HitSegment, SkillHitProfile};
use er_ffxiv_core::ffxiv_assets::{ActionCatalogEntry, HudAtlasManifest};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Effect {
    Blade,
    Syphon,
    Souleater,
    Unleash,
    Stalwart,
    Unmend,
    Blood,
    Delirium,
    DeliriumHit,
    Darkside,
    Carve,
    Drain,
    Field,
    Detonate,
    Dash,
    Shadowbringer,
    Summon,
    Disesteem,
    Grit,
    ReleaseGrit,
    Wall,
    Vigil,
    Mind,
    Missionary,
    Tbn,
    Oblation,
    LivingDead,
    Rampart,
    Reprisal,
    ArmsLength,
    Provoke,
    Interject,
    LowBlow,
    LimitBreak(u8),
}

#[derive(Clone, Copy)]
enum Shape {
    None,
    Melee,
    Circle,
    Line,
    Ranged,
    Splash,
    Field,
    Detonation,
}

#[derive(Debug)]
pub(super) struct Action {
    pub hit: SkillHitProfile,
    pub anim_id: i32,
    pub icon: u32,
    pub level: u8,
    pub recast_ms: u32,
    pub gcd: bool,
    pub effect: Effect,
}

// 30fps HitSegments calibrated directly against audited CN SqPack `.tmb` hit VFX/SCD frames.
const FIELD_START: &[HitSegment] = &[HitSegment::new(2.0, 5.0, 1.0, 1)];
const INTERJECT_HIT: &[HitSegment] = &[HitSegment::new(8.0, 11.0, 1.0, 1)];
const CARVE_HIT: &[HitSegment] = &[HitSegment::new(11.0, 14.0, 1.0, 1)];
const REPRISAL_HIT: &[HitSegment] = &[HitSegment::new(12.0, 15.0, 1.0, 1)];
const SLASH_F13: &[HitSegment] = &[HitSegment::new(13.0, 16.0, 1.0, 1)];
const SWEEP_F14: &[HitSegment] = &[HitSegment::new(14.0, 17.0, 1.0, 1)];
const EDGE_F15: &[HitSegment] = &[HitSegment::new(15.0, 18.0, 1.0, 1)];
const TORCLEAVER_F15: &[HitSegment] = &[HitSegment::new(15.0, 18.0, 1.0, 2)];
const SHADOWBRINGER_F16: &[HitSegment] = &[HitSegment::new(16.0, 19.0, 1.0, 2)];
const DETONATION_F18: &[HitSegment] = &[HitSegment::new(18.0, 21.0, 1.0, 2)];
const PLUNGE_F19: &[HitSegment] = &[HitSegment::new(19.0, 22.0, 1.0, 1)];
const RANGED_F24: &[HitSegment] = &[HitSegment::new(24.0, 27.0, 1.0, 1)];
const DRAIN_F25: &[HitSegment] = &[HitSegment::new(25.0, 28.0, 1.0, 1)];
const DISESTEEM_F32: &[HitSegment] = &[HitSegment::new(32.0, 35.0, 1.0, 2)];
const BLOODSPILLER_F47: &[HitSegment] = &[HitSegment::new(47.0, 50.0, 1.0, 2)];

macro_rules! catalog {
    ($(($id:literal, $slot:literal, $event:literal, $name:literal, $icon:literal,
        $level:literal, $recast:literal, $gcd:literal, $effect:expr, $shape:ident,
        $potency:literal, $combo:literal),)*) => {
        pub(super) static ACTIONS: &[Action] = &[$(Action {
            hit: hit($id, $slot, $name, Shape::$shape, $potency, $combo),
            anim_id: $slot, icon: $icon, level: $level, recast_ms: $recast * 100,
            gcd: $gcd, effect: $effect,
        }),*];

        const RAW_BINDINGS: &[SkillAnimBinding] = &[$(SkillAnimBinding {
            action_id: $id, expected_anim_id: $slot, hkb_event: $event, label: $name,
        }),*];
    };
}

use Effect::*;

// Rows follow W13a-darkknight-source.tsv. Cooldowns are in the audited 100 ms units.
// 25755 delegates to the 25756 carrier, and 32067 has no animation.
#[rustfmt::skip]
catalog! {
    (3617, 704001, "W_FfxivDrk704001", "重斩", 3051, 1, 25, true, Blade, Melee, 300, 300),
    (16470, 704002, "W_FfxivDrk704002", "暗影锋", 3086, 74, 10, false, Darkside, Melee, 460, 460),
    (3623, 704003, "W_FfxivDrk704003", "吸收斩", 3054, 2, 25, true, Syphon, Melee, 240, 380),
    (3632, 704004, "W_FfxivDrk704004", "噬魂斩", 3055, 26, 25, true, Souleater, Melee, 260, 480),
    (3621, 704005, "W_FfxivDrk704005", "释放", 3063, 6, 25, true, Unleash, Circle, 120, 120),
    (16468, 704006, "W_FfxivDrk704006", "刚魂", 3084, 40, 25, true, Stalwart, Circle, 120, 160),
    (3624, 704007, "W_FfxivDrk704007", "伤残", 3062, 15, 25, true, Unmend, Ranged, 150, 150),
    (7392, 704008, "W_FfxivDrk704008", "血溅", 3080, 62, 25, true, Blood, Melee, 600, 600),
    (7391, 704009, "W_FfxivDrk704009", "寂灭", 3079, 64, 25, true, Blood, Circle, 240, 240),
    (7390, 704010, "W_FfxivDrk704010", "血乱", 3078, 68, 600, false, Delirium, None, 0, 0),
    (36928, 704011, "W_FfxivDrk704011", "血红乱", 3095, 96, 25, true, DeliriumHit, Melee, 620, 620),
    (36929, 704012, "W_FfxivDrk704012", "报应", 3096, 96, 25, true, DeliriumHit, Melee, 720, 720),
    (36930, 704013, "W_FfxivDrk704013", "戮山", 3097, 96, 25, true, DeliriumHit, Melee, 820, 820),
    (36931, 704014, "W_FfxivDrk704014", "刺穿", 3098, 96, 25, true, DeliriumHit, Circle, 300, 300),
    (3625, 704015, "W_FfxivDrk704015", "嗜血", 3071, 35, 600, false, Delirium, None, 0, 0),
    (16466, 704016, "W_FfxivDrk704016", "暗黑波动", 3082, 30, 10, false, Darkside, Line, 100, 100),
    (16469, 704017, "W_FfxivDrk704017", "暗影波动", 3085, 74, 10, false, Darkside, Line, 160, 160),
    (16467, 704018, "W_FfxivDrk704018", "暗黑锋", 3083, 40, 10, false, Darkside, Melee, 300, 300),
    (3643, 704019, "W_FfxivDrk704019", "精雕怒斩", 3058, 60, 600, false, Carve, Melee, 540, 540),
    (3641, 704020, "W_FfxivDrk704020", "吸血深渊", 3064, 56, 600, false, Drain, Splash, 240, 240),
    (3639, 704021, "W_FfxivDrk704021", "腐秽大地", 3066, 52, 900, false, Field, Field, 250, 250),
    (25756, 704022, "W_FfxivDrk704022", "腐秽黑暗", 3090, 86, 0, false, Detonate, Detonation, 500, 500),
    (36926, 704023, "W_FfxivDrk704023", "暗影步", 3093, 54, 300, false, Dash, None, 0, 0),
    (3640, 704024, "W_FfxivDrk704024", "跳斩", 3061, 0, 300, false, Dash, Melee, 150, 150),
    (25757, 704025, "W_FfxivDrk704025", "暗影使者", 3091, 90, 600, false, Shadowbringer, Line, 600, 600),
    (16472, 704026, "W_FfxivDrk704026", "掠影示现", 3088, 80, 1200, false, Summon, None, 0, 0),
    (36932, 704027, "W_FfxivDrk704027", "掠影的蔑视", 3099, 100, 25, true, Disesteem, Line, 1000, 1000),
    (3629, 704028, "W_FfxivDrk704028", "深恶痛绝", 3070, 10, 20, false, Grit, None, 0, 0),
    (3636, 704029, "W_FfxivDrk704029", "暗影墙", 3075, 38, 1200, false, Wall, None, 0, 0),
    (36927, 704030, "W_FfxivDrk704030", "暗影卫", 3094, 92, 1200, false, Vigil, None, 0, 0),
    (3634, 704031, "W_FfxivDrk704031", "弃明投暗", 3076, 45, 600, false, Mind, None, 0, 0),
    (16471, 704032, "W_FfxivDrk704032", "暗黑布道", 3087, 66, 900, false, Missionary, None, 0, 0),
    (7393, 704033, "W_FfxivDrk704033", "至黑之夜", 3081, 70, 150, false, Tbn, None, 0, 0),
    (25754, 704034, "W_FfxivDrk704034", "献奉", 3089, 82, 600, false, Oblation, None, 0, 0),
    (3638, 704035, "W_FfxivDrk704035", "行尸走肉", 3077, 50, 3000, false, LivingDead, None, 0, 0),
    (7531, 704036, "W_FfxivDrk704036", "铁壁", 801, 8, 900, false, Rampart, None, 0, 0),
    (7535, 704037, "W_FfxivDrk704037", "雪仇", 806, 22, 600, false, Reprisal, None, 0, 0),
    (7548, 704038, "W_FfxivDrk704038", "亲疏自行", 822, 32, 1200, false, ArmsLength, None, 0, 0),
    (7533, 704039, "W_FfxivDrk704039", "挑衅", 803, 15, 300, false, Provoke, None, 0, 0),
    (7538, 704040, "W_FfxivDrk704040", "插言", 808, 18, 300, false, Interject, None, 0, 0),
    (7540, 704041, "W_FfxivDrk704041", "下踢", 802, 12, 250, false, LowBlow, None, 0, 0),
    (197, 704042, "W_FfxivDrk704042", "铜墙铁盾", 103, 0, 0, false, LimitBreak(1), None, 0, 0),
    (198, 704043, "W_FfxivDrk704043", "坚守要塞", 103, 0, 0, false, LimitBreak(2), None, 0, 0),
    (4241, 704044, "W_FfxivDrk704044", "暗黑之力", 103, 0, 0, false, LimitBreak(3), None, 0, 0),
    (25755, 0, "", "腐秽黑暗", 3090, 86, 200, false, Detonate, None, 0, 0),
    (32067, 0, "", "解除深恶痛绝", 3092, 10, 10, false, ReleaseGrit, None, 0, 0),
}

const fn hit(
    action_id: u32,
    slot: i32,
    label: &'static str,
    shape: Shape,
    base: u32,
    combo: u32,
) -> SkillHitProfile {
    let segments = match action_id {
        7392 => BLOODSPILLER_F47,
        36932 => DISESTEEM_F32,
        3641 => DRAIN_F25,
        3624 | 36931 => RANGED_F24,
        3640 => PLUNGE_F19,
        25756 => DETONATION_F18,
        25757 => SHADOWBRINGER_F16,
        36930 => TORCLEAVER_F15,
        16467 | 16470 | 3621 | 7391 => EDGE_F15,
        3623 | 36929 | 16468 | 16466 | 16469 | 7540 => SWEEP_F14,
        3617 | 3632 | 36928 => SLASH_F13,
        7535 => REPRISAL_HIT,
        3643 => CARVE_HIT,
        7538 => INTERJECT_HIT,
        3639 => FIELD_START,
        _ => SLASH_F13,
    };
    SkillHitProfile {
        action_id,
        label,
        shape: match shape {
            Shape::None | Shape::Melee => HitGeometry::MeleeCone {
                range: 3.0,
                half_angle_deg: 45.0,
            },
            Shape::Circle => HitGeometry::CircleAoe { radius: 5.0 },
            Shape::Line => HitGeometry::LineObb {
                length: 15.0,
                half_width: 2.0,
            },
            Shape::Ranged => HitGeometry::TargetPoint {
                max_range: 20.0,
                aoe_radius: 0.0,
            },
            Shape::Splash => HitGeometry::TargetPoint {
                max_range: 20.0,
                aoe_radius: 5.0,
            },
            Shape::Field => HitGeometry::GroundZone {
                max_range: 0.0,
                radius: 5.0,
                tick_interval_sec: 3.0,
                duration_sec: 15.0,
            },
            Shape::Detonation => HitGeometry::GroundZone {
                max_range: 0.0,
                radius: 5.0,
                tick_interval_sec: 3.0,
                duration_sec: 0.25,
            },
        },
        bound_anim_segments: Some((slot, segments)),
        default_segments: segments,
        y_min_offset: -1.1,
        y_max_offset: 2.3,
        base_potency: base,
        combo_potency: combo,
        max_targets: if matches!(shape, Shape::Melee | Shape::Ranged) {
            1
        } else {
            usize::MAX
        },
        poise_damage: match action_id {
            3639 => 0.0,
            _ if base == 0 && combo == 0 => 0.0,
            16466 | 16467 | 16469 | 16470 | 3624 | 3640 | 7535 | 7538 | 7540 => 4.5,
            3621 | 3641 => 6.0,
            3617 | 16468 => 7.0,
            3623 => 8.0,
            3643 | 25756 => 9.0,
            3632 | 7391 | 25757 => 10.0,
            36931 => 12.0,
            7392 | 36928 => 14.0,
            36929 => 16.0,
            36930 => 18.0,
            36932 => 22.0,
            _ => 6.0,
        },
        applies_dot: false,
    }
}

pub(super) fn action(id: u32) -> Option<&'static Action> {
    ACTIONS.iter().find(|skill| skill.hit.action_id == id)
}

pub const LB_START_SLOT: u32 = 704058;
pub const LB_LOOP_SLOT: u32 = 704059;

const LB_START: SkillAnimBinding = SkillAnimBinding {
    action_id: LB_START_SLOT,
    expected_anim_id: 704058,
    hkb_event: "W_FfxivDrk704058",
    label: "lbk_tank_start",
};
const LB_LOOP: SkillAnimBinding = SkillAnimBinding {
    action_id: LB_LOOP_SLOT,
    expected_anim_id: 704059,
    hkb_event: "W_FfxivDrk704059",
    label: "lbk_tank_loop",
};

// The 44 audited rows with a PAP, followed by the two LB ActionTimeline rows.
pub static SLOT_BINDINGS: [SkillAnimBinding; 46] = {
    let mut bindings = [LB_LOOP; 46];
    let mut index = 0;
    while index < 44 {
        bindings[index] = RAW_BINDINGS[index];
        index += 1;
    }
    bindings[44] = LB_START;
    bindings
};

pub const POSE_BINDINGS: &[(i32, &str)] = &[
    (704051, "W_FfxivDrk704051"),
    (704052, "W_FfxivDrk704052"),
    (704053, "W_FfxivDrk704053"),
    (704054, "W_FfxivDrk704054"),
    (704055, "W_FfxivDrk704055"),
    (704056, "W_FfxivDrk704056"),
    (704057, "W_FfxivDrk704057"),
];

pub const RESERVED_SLOTS: &[i32] = &[
    704045, 704046, 704047, 704048, 704049, 704050, 704060, 704061, 704062, 704063, 704064, 704065,
    704066, 704067, 704068, 704069, 704070,
];

const CANDIDATE_HKB_EVENTS: [(&str, &str); 47] = {
    let mut candidates = [("W_Idle", "归正 Idle"); 47];
    let mut index = 0;
    while index < SLOT_BINDINGS.len() {
        let binding = SLOT_BINDINGS[index];
        candidates[index] = (binding.hkb_event, binding.label);
        index += 1;
    }
    candidates
};

const fn mobility(action_id: u32, expected_anim_id: i32) -> MobilityMotionConfig {
    MobilityMotionConfig {
        action_id,
        expected_anim_id,
        kind: MobilityMotionKind::DashToTarget {
            baked_root_motion_m: 8.5,
            unlocked_multiplier: 1.0,
        },
    }
}

pub(super) static ANIMATION: JobAnimConfig = JobAnimConfig {
    bindings: &SLOT_BINDINGS,
    candidate_hkb_events: &CANDIDATE_HKB_EVENTS,
    mobility_configs: &[mobility(36926, 704023), mobility(3640, 704024)],
    cast_anim_ids: &[704058, 704059],
    probe_override_action_id: None,
    left_hand_scabbard_anim_ids: &[],
    full_head_replace_protector_ids: &[],
};

pub(super) fn manifest() -> HudAtlasManifest {
    HudAtlasManifest {
        actions: ACTIONS
            .iter()
            .map(|skill| ActionCatalogEntry {
                action_id: skill.hit.action_id,
                fallback_icon_id: skill.icon,
                fallback_name_cn: skill.hit.label,
                fallback_category_cn: if skill.gcd {
                    "战技／魔法"
                } else {
                    "能力"
                },
                cast_secs: 0.0,
                recast_secs: skill.recast_ms as f32 / 1000.0,
                cost_text: match skill.effect {
                    Darkside | Tbn => "3000 MP",
                    Blood => "50 暗血",
                    _ => "",
                },
                prefer_fallback_on_placeholder: matches!(skill.hit.action_id, 25756 | 3640),
            })
            .collect(),
        status_icons: super::snapshot::icons(),
        job_sheets: super::gauge::SHEETS.to_vec(),
    }
}
