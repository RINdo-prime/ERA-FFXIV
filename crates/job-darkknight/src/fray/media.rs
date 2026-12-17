//! Audited CN SqPack `Pet[17] 英雄的掠影` (Fray / Living Shadow) 7.0 media & combat profiles.
//!
//! Every `.pap`, `.tmb`, `.avfx`, `.scd`, and 30fps hit frame comes directly from
//! `tests/data/W13a-darkknight-source.tsv` (lines 53-60) & CN SqPack byte audit.

use er_ffxiv_core::combat::profile::{HitGeometry, HitSegment, SkillHitProfile};
use er_ffxiv_core::companion::{CompanionAnimation, CompanionAnimationPhase as Phase};

pub(crate) const FRAY_DURATION_SEC: f32 = 20.0;
pub(crate) const FRAY_AMBIENT_AVFX: &str = "chara/equipment/e9174/vfx/eff/ve0001.avfx";

/// `abl031.tmb` `C011` summon trigger frame (`18f / 30fps = 0.60s`).
pub(crate) const FRAY_SUMMON_DELAY_SEC: f32 = 18.0 / 30.0;
/// `specialpop.pap` `C094#2` linear fade-in (`5..15f = 0.167..0.500s` after summon trigger).
pub(crate) const FRAY_POP_FADE_START_SEC: f32 = 5.0 / 30.0;
pub(crate) const FRAY_POP_FADE_END_SEC: f32 = 15.0 / 30.0;
/// `original.pap` (`cbbm_ded`) embedded TMLB:
/// - `C094#1` linear fade-out `110..127f = 3.667..4.233s` (`1.0 -> 0.0`)
/// - `C094#2` hold `0.0` `127..143f`
/// - `C124` hide model at `141f = 4.700s`
pub(crate) const FRAY_DEPOP_FADE_START_SEC: f32 = 110.0 / 30.0;
pub(crate) const FRAY_DEPOP_FADE_END_SEC: f32 = 127.0 / 30.0;
pub(crate) const FRAY_DEPOP_HIDE_SEC: f32 = 141.0 / 30.0;

pub(crate) const FRAY_POP_TMB_KEY: &str = "fray_specialpop";
pub(crate) const FRAY_POP_AVFX: &[&str] = &["vfx/action/ab_2sw_abl031/eff/ab_2sw031pop0t.avfx"];
pub(crate) const FRAY_POP_SCD: &[&str] = &["sound/vfx/ability/SE_VFX_Abi_Drk_FreyPOP_c.scd"];
pub(crate) const FRAY_DEPOP_TMB_KEY: &str = "fray_specialdepop";
pub(crate) const FRAY_DEPOP_AVFX: &[&str] = &["vfx/common/eff/ab_2sw031depop0t.avfx"];
pub(crate) const FRAY_DEPOP_SCD: &[&str] = &["sound/vfx/ability/SE_VFX_Abi_Drk_FreyDEPOP_c.scd"];

pub(super) const FRAY_SPECIAL_POP: CompanionAnimation = CompanionAnimation {
    phase: Phase::Summoning,
    pap_path: "chara/human/c0101/animation/a0034/bt_common/specialpop/specialpop.pap",
    clip_index: 0,
    clip_name: "cbbm_sp_pop",
    duration_sec: 142.0 / 30.0,
    looping: false,
};

/// Native Fray depop (`original.pap`, clip 0 `cbbm_ded`, 144f / 3 Havok blocks):
/// raises greatsword (0..30f), plants blade vertically and drops onto right knee (40..70f),
/// holds upright knight kneel gripping planted blade (80..127f) while fading out (110..127f).
pub(super) const FRAY_SPECIAL_DEPOP: CompanionAnimation = CompanionAnimation {
    phase: Phase::Dismissing,
    pap_path: "chara/human/c0101/animation/a0034/bt_common/resident/original.pap",
    clip_index: 0,
    clip_name: "cbbm_ded",
    duration_sec: 143.0 / 30.0,
    looping: false,
};

pub(super) const FRAY_RESIDENT_IDLE: CompanionAnimation = CompanionAnimation {
    phase: Phase::Idle,
    pap_path: "chara/human/c0101/animation/a0001/bt_2sw_emp/resident/idle.pap",
    clip_index: 1,
    clip_name: "cbbm_id0",
    duration_sec: 2.0,
    looping: true,
};

pub(super) const FRAY_RESIDENT_RUN: CompanionAnimation = CompanionAnimation {
    phase: Phase::Moving,
    pap_path: "chara/human/c0101/animation/a0001/bt_2sw_emp/resident/move_a.pap",
    clip_index: 2,
    clip_name: "cbbm_02f_lp0",
    duration_sec: 0.8,
    looping: true,
};

const F14_HIT: &[HitSegment] = &[HitSegment::new(14.0, 17.0, 1.0, 1)];
const F15_HIT: &[HitSegment] = &[HitSegment::new(15.0, 18.0, 1.0, 1)];
const F16_HIT: &[HitSegment] = &[HitSegment::new(16.0, 19.0, 1.0, 2)];
const F25_HIT: &[HitSegment] = &[HitSegment::new(25.0, 28.0, 1.0, 1)];
const F32_HIT: &[HitSegment] = &[HitSegment::new(32.0, 35.0, 1.0, 2)];
const F47_HIT: &[HitSegment] = &[HitSegment::new(47.0, 50.0, 1.0, 2)];
const NO_HIT: &[HitSegment] = &[HitSegment::new(1.0, 2.0, 1.0, 0)];

static HIT_17904_ABYSSAL_DRAIN: SkillHitProfile = SkillHitProfile {
    action_id: 17904,
    label: "吸血深渊(掠影)",
    shape: HitGeometry::TargetPoint {
        max_range: 20.0,
        aoe_radius: 5.0,
    },
    bound_anim_segments: None,
    default_segments: F25_HIT,
    y_min_offset: -1.5,
    y_max_offset: 2.5,
    base_potency: 340,
    combo_potency: 340,
    max_targets: usize::MAX,
    poise_damage: 5.0,
    applies_dot: false,
};

static HIT_38512_SHADOWSTRIDE: SkillHitProfile = SkillHitProfile {
    action_id: 38512,
    label: "暗影步(掠影)",
    shape: HitGeometry::MeleeCone {
        range: 3.0,
        half_angle_deg: 45.0,
    },
    bound_anim_segments: None,
    default_segments: NO_HIT,
    y_min_offset: -1.1,
    y_max_offset: 2.3,
    base_potency: 0,
    combo_potency: 0,
    max_targets: 0,
    poise_damage: 0.0,
    applies_dot: false,
};

static HIT_17906_QUIETUS: SkillHitProfile = SkillHitProfile {
    action_id: 17906,
    label: "寂灭(掠影)",
    shape: HitGeometry::CircleAoe { radius: 5.0 },
    bound_anim_segments: None,
    default_segments: F15_HIT,
    y_min_offset: -1.2,
    y_max_offset: 2.4,
    base_potency: 340,
    combo_potency: 340,
    max_targets: usize::MAX,
    poise_damage: 6.0,
    applies_dot: false,
};

static HIT_17907_FLOOD_OF_SHADOW: SkillHitProfile = SkillHitProfile {
    action_id: 17907,
    label: "暗影波动(掠影)",
    shape: HitGeometry::LineObb {
        length: 12.0,
        half_width: 2.0,
    },
    bound_anim_segments: None,
    default_segments: F14_HIT,
    y_min_offset: -1.2,
    y_max_offset: 2.4,
    base_potency: 340,
    combo_potency: 340,
    max_targets: usize::MAX,
    poise_damage: 5.0,
    applies_dot: false,
};

static HIT_17908_EDGE_OF_SHADOW: SkillHitProfile = SkillHitProfile {
    action_id: 17908,
    label: "暗影锋(掠影)",
    shape: HitGeometry::MeleeCone {
        range: 3.5,
        half_angle_deg: 60.0,
    },
    bound_anim_segments: None,
    default_segments: F15_HIT,
    y_min_offset: -1.2,
    y_max_offset: 2.4,
    base_potency: 340,
    combo_potency: 340,
    max_targets: 1,
    poise_damage: 6.0,
    applies_dot: false,
};

static HIT_17909_BLOODSPILLER: SkillHitProfile = SkillHitProfile {
    action_id: 17909,
    label: "血溅(掠影)",
    shape: HitGeometry::MeleeCone {
        range: 3.5,
        half_angle_deg: 60.0,
    },
    bound_anim_segments: None,
    default_segments: F47_HIT,
    y_min_offset: -1.2,
    y_max_offset: 2.4,
    base_potency: 340,
    combo_potency: 340,
    max_targets: 1,
    poise_damage: 8.0,
    applies_dot: false,
};

static HIT_25881_SHADOWBRINGER: SkillHitProfile = SkillHitProfile {
    action_id: 25881,
    label: "暗影使者(掠影)",
    shape: HitGeometry::LineObb {
        length: 12.0,
        half_width: 2.0,
    },
    bound_anim_segments: None,
    default_segments: F16_HIT,
    y_min_offset: -1.2,
    y_max_offset: 2.6,
    base_potency: 500,
    combo_potency: 500,
    max_targets: usize::MAX,
    poise_damage: 8.0,
    applies_dot: false,
};

static HIT_36933_DISESTEEM: SkillHitProfile = SkillHitProfile {
    action_id: 36933,
    label: "掠影的蔑视(掠影)",
    shape: HitGeometry::LineObb {
        length: 12.0,
        half_width: 2.0,
    },
    bound_anim_segments: None,
    default_segments: F32_HIT,
    y_min_offset: -1.2,
    y_max_offset: 2.6,
    base_potency: 620,
    combo_potency: 620,
    max_targets: usize::MAX,
    poise_damage: 10.0,
    applies_dot: false,
};

#[derive(Clone, Copy, Debug)]
pub(crate) struct FrayComboStep {
    pub action_id: u32,
    pub level: u8,
    #[cfg_attr(not(test), allow(dead_code))]
    pub label: &'static str,
    pub start_sec: f32,
    pub animation: CompanionAnimation,
    pub hit_profile: &'static SkillHitProfile,
    pub desired_range: f32,
    pub is_dash: bool,
    pub release_tmb: &'static str,
    pub hit_tmb: Option<&'static str>,
    pub avfx_paths: &'static [&'static str],
    pub scd_paths: &'static [&'static str],
}

pub(crate) static FRAY_COMBO: [FrayComboStep; 8] = [
    FrayComboStep {
        action_id: 17904,
        level: 80,
        label: "吸血深渊",
        start_sec: 5.35,
        animation: CompanionAnimation {
            phase: Phase::Casting,
            pap_path: "chara/human/c0101/animation/a0001/bt_common/ability/2sw_dark/abl017.pap",
            clip_index: 0,
            clip_name: "cbbm_abl092",
            duration_sec: 63.0 / 30.0,
            looping: false,
        },
        hit_profile: &HIT_17904_ABYSSAL_DRAIN,
        desired_range: 14.0,
        is_dash: false,
        release_tmb: "chara/action/ability/2sw_dark/abl017.tmb",
        hit_tmb: Some("chara/action/ability/2sw_dark/abl017_hit.tmb"),
        avfx_paths: &[
            "vfx/common/eff/cmab_shoot1c.avfx",
            "vfx/action/ab_2sw_abl017/eff/ab_2sw017c0s.avfx",
            "vfx/action/ab_2sw_abl017/eff/ab_2sw017c1s.avfx",
            "vfx/action/ab_2sw_abl017/eff/ab_2sw017t0s.avfx",
            "vfx/action/ab_2sw_abl017/eff/ab_2sw017t1s.avfx",
        ],
        scd_paths: &[
            "sound/vfx/ability/SE_VFX_Abi_Dark_AEDDHPAbsorb_c.scd",
            "sound/vfx/ability/SE_VFX_Abi_Dark_AEDDHPAbsorb_maint.scd",
            "sound/vfx/ability/SE_VFX_Abi_Dark_AEDDHPAbsorb_subt.scd",
        ],
    },
    FrayComboStep {
        action_id: 38512,
        level: 54,
        label: "暗影步",
        start_sec: 7.10,
        animation: CompanionAnimation {
            phase: Phase::Casting,
            pap_path: "chara/human/c0101/animation/a0001/bt_common/ability/2sw_dark/abl039.pap",
            clip_index: 0,
            clip_name: "cbbm_abl349",
            duration_sec: 50.0 / 30.0,
            looping: false,
        },
        hit_profile: &HIT_38512_SHADOWSTRIDE,
        desired_range: 2.2,
        is_dash: true,
        release_tmb: "chara/action/ability/2sw_dark/abl039.tmb",
        hit_tmb: None,
        avfx_paths: &[
            "vfx/action/ab_2sw_abl039/eff/ab_2sw039_c0x.avfx",
            "vfx/action/ab_2sw_abl039/eff/ab_2sw039_c1x.avfx",
            "vfx/common/eff/cmab_shoot1c.avfx",
        ],
        scd_paths: &["sound/vfx/ability/SE_VFX_Abi_Drk_abi39_c.scd"],
    },
    FrayComboStep {
        action_id: 17906,
        level: 80,
        label: "寂灭",
        start_sec: 8.15,
        animation: CompanionAnimation {
            phase: Phase::Casting,
            pap_path: "chara/human/c0101/animation/a0001/bt_2sw_emp/ws/bt_2sw_emp/ws_s08.pap",
            clip_index: 0,
            clip_name: "cbbm_ws_s08",
            duration_sec: 55.0 / 30.0,
            looping: false,
        },
        hit_profile: &HIT_17906_QUIETUS,
        desired_range: 2.4,
        is_dash: false,
        release_tmb: "chara/action/ws/bt_2sw_emp/ws_s08.tmb",
        hit_tmb: Some("chara/action/ws/bt_2sw_emp/ws_s08_hit.tmb"),
        avfx_paths: &[
            "vfx/common/eff/cmws_shoot1c.avfx",
            "vfx/ws/2sw_ws_s08/eff/2sw_ws08_c0t.avfx",
            "vfx/ws/2sw_ws_s08/eff/2sw_ws08_c1t.avfx",
            "vfx/ws/2sw_ws_s08/eff/2sw_ws08_c2t.avfx",
            "vfx/ws/2sw_ws_s08/eff/2sw_ws08_t0t.avfx",
        ],
        scd_paths: &[
            "sound/vfx/weponskill/SE_VFX_Wep_Drk_Spinrush_c.scd",
            "sound/vfx/weponskill/SE_VFX_Wep_Drk_Spinrush_st.scd",
        ],
    },
    FrayComboStep {
        action_id: 17907,
        level: 80,
        label: "暗影波动",
        start_sec: 10.00,
        animation: CompanionAnimation {
            phase: Phase::Casting,
            pap_path: "chara/human/c0101/animation/a0001/bt_common/ability/2sw_dark/abl028.pap",
            clip_index: 0,
            clip_name: "cbbm_abl213",
            duration_sec: 69.0 / 30.0,
            looping: false,
        },
        hit_profile: &HIT_17907_FLOOD_OF_SHADOW,
        desired_range: 6.5,
        is_dash: false,
        release_tmb: "chara/action/ability/2sw_dark/abl028.tmb",
        hit_tmb: Some("chara/action/ability/2sw_dark/abl028_hit.tmb"),
        avfx_paths: &[
            "vfx/common/eff/cmab_shoot1c.avfx",
            "vfx/action/ab_2sw_abl028/eff/ab_2sw028c0t.avfx",
            "vfx/action/ab_2sw_abl028/eff/ab_2sw028c0g.avfx",
            "vfx/action/ab_2sw_abl028/eff/ab_2sw028t0t.avfx",
            "vfx/common/eff/cmpl_shoot1c.avfx",
        ],
        scd_paths: &[
            "sound/vfx/ability/SE_VFX_Abi_Drk_HighMArea_c.scd",
            "sound/vfx/ability/SE_VFX_Abi_Drk_HighMArea_st.scd",
        ],
    },
    FrayComboStep {
        action_id: 17908,
        level: 80,
        label: "暗影锋",
        start_sec: 11.90,
        animation: CompanionAnimation {
            phase: Phase::Casting,
            pap_path: "chara/human/c0101/animation/a0001/bt_common/ability/2sw_dark/abl029.pap",
            clip_index: 0,
            clip_name: "cbbm_abl214",
            duration_sec: 71.0 / 30.0,
            looping: false,
        },
        hit_profile: &HIT_17908_EDGE_OF_SHADOW,
        desired_range: 2.4,
        is_dash: false,
        release_tmb: "chara/action/ability/2sw_dark/abl029.tmb",
        hit_tmb: None,
        avfx_paths: &[
            "vfx/action/ab_2sw_abl029/eff/ab_2sw029t1t.avfx",
            "vfx/common/eff/cmab_shoot1c.avfx",
            "vfx/action/ab_2sw_abl029/eff/ab_2sw029c0t.avfx",
            "vfx/action/ab_2sw_abl029/eff/ab_2sw029c1t.avfx",
            "vfx/action/ab_2sw_abl029/eff/ab_2sw029t0t.avfx",
            "vfx/common/eff/cmpl_shoot1c.avfx",
        ],
        scd_paths: &[
            "sound/vfx/ability/SE_VFX_Abi_Drk_HighDark_c.scd",
            "sound/vfx/ability/SE_VFX_Abi_Drk_HighDark_t.scd",
        ],
    },
    FrayComboStep {
        action_id: 17909,
        level: 80,
        label: "血溅",
        start_sec: 13.80,
        animation: CompanionAnimation {
            phase: Phase::Casting,
            pap_path: "chara/human/c0101/animation/a0001/bt_2sw_emp/ws/bt_2sw_emp/ws_s09.pap",
            clip_index: 0,
            clip_name: "cbbm_ws_s09",
            duration_sec: 78.0 / 30.0,
            looping: false,
        },
        hit_profile: &HIT_17909_BLOODSPILLER,
        desired_range: 2.4,
        is_dash: false,
        release_tmb: "chara/action/ws/bt_2sw_emp/ws_s09.tmb",
        hit_tmb: None,
        avfx_paths: &[
            "vfx/common/eff/cmws_shoot1c.avfx",
            "vfx/ws/2sw_ws_s09/eff/2sw_ws09_c1t.avfx",
            "vfx/ws/2sw_ws_s09/eff/2sw_ws09_c0t.avfx",
            "vfx/ws/2sw_ws_s09/eff/2sw_ws09_t0t.avfx",
        ],
        scd_paths: &[
            "sound/vfx/weponskill/SE_VFX_Wep_Drk_Massacre_c.scd",
            "sound/vfx/weponskill/SE_VFX_Wep_Drk_Massacre_mt.scd",
        ],
    },
    FrayComboStep {
        action_id: 25881,
        level: 90,
        label: "暗影使者",
        start_sec: 16.05,
        animation: CompanionAnimation {
            phase: Phase::Casting,
            pap_path: "chara/human/c0101/animation/a0001/bt_common/ability/2sw_dark/abl034.pap",
            clip_index: 0,
            clip_name: "cbbm_abl269",
            duration_sec: 73.0 / 30.0,
            looping: false,
        },
        hit_profile: &HIT_25881_SHADOWBRINGER,
        desired_range: 6.5,
        is_dash: false,
        release_tmb: "chara/action/ability/2sw_dark/abl034.tmb",
        hit_tmb: None,
        avfx_paths: &[
            "vfx/common/eff/cmws_shoot1c.avfx",
            "vfx/action/ab_2sw_abl028/eff/ab_2sw028c0t.avfx",
            "vfx/action/ab_2sw_abl034/eff/ab_2sw034_c0g.avfx",
            "vfx/action/ab_2sw_abl034/eff/ab_2sw034_t0x.avfx",
            "vfx/common/eff/cmab_shoot1c.avfx",
        ],
        scd_paths: &["sound/vfx/ability/SE_Vfx_Abi_Drk_abi34.scd"],
    },
    FrayComboStep {
        action_id: 36933,
        level: 100,
        label: "掠影的蔑视",
        start_sec: 17.95,
        animation: CompanionAnimation {
            phase: Phase::Casting,
            pap_path: "chara/human/c0101/animation/a0001/bt_2sw_emp/ws/bt_2sw_emp/ws_s15.pap",
            clip_index: 0,
            clip_name: "cbbm_ws_s15",
            duration_sec: 81.0 / 30.0,
            looping: false,
        },
        hit_profile: &HIT_36933_DISESTEEM,
        desired_range: 6.5,
        is_dash: false,
        release_tmb: "chara/action/ws/bt_2sw_emp/ws_s15.tmb",
        hit_tmb: None,
        avfx_paths: &[
            "vfx/ws/2sw_ws_s15/eff/2sw_ws15_c0x.avfx",
            "vfx/ws/2sw_ws_s15/eff/2sw_ws15_c1x.avfx",
            "vfx/ws/2sw_ws_s15/eff/2sw_ws15_c3x.avfx",
            "vfx/ws/2sw_ws_s15/eff/2sw_ws15_c4x.avfx",
        ],
        scd_paths: &["sound/vfx/weponskill/SE_Vfx_Wep_Drk_ws15_c.scd"],
    },
];
