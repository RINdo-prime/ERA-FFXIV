//! Authoritative W09a-r2 (`FFXIV_Action_SM` `a000_702xxx`) Red Mage Stage-1 animation bindings
//! and cast-phase handoff rules (`702002` start -> `702003` loop -> spell release clip).

use er_ffxiv_core::anim_bridge::{JobAnimConfig, MobilityMotionConfig, MobilityMotionKind, SkillAnimBinding};

/// Synthetic action ID for shared Red Mage cast start (`ActionTimeline[5155]`, `a000_702002`, 1.000s).
pub const ACTION_RDM_CAST_START: u32 = 7901;
/// Synthetic action ID for shared Red Mage cast loop (`ActionTimeline[5156]`, `a000_702003`, 0.667s, MODE_LOOPING).
pub const ACTION_RDM_CAST_LOOP: u32 = 7902;
pub const ACTION_RDM_LB_CAST_START: u32 = 7903;
pub const ACTION_RDM_LB3_CAST_START: u32 = 7904;

pub const ANIM_ID_RDM_CAST_START: i32 = 702_002;
pub const ANIM_ID_RDM_CAST_LOOP: i32 = 702_003;
pub const ANIM_ID_RDM_JOLT_RELEASE: i32 = 702_007;
pub const ANIM_ID_RDM_VERTHUNDER_RELEASE: i32 = 702_009;
pub const ANIM_ID_RDM_VERTHUNDER3_RELEASE: i32 = 702_040;
pub const ANIM_ID_RDM_JOLT3_RELEASE: i32 = 702_047;
pub const ANIM_ID_RDM_CORPS: i32 = 702_065;
/// Immediate frame-1 hit window open for `702065` (`DashToTarget` root motion starts at frame 1
/// in sync with `abi_2rp001c0h` tether `BPID=33 LeftHand`, eliminating the 0.30s idle freeze).
pub(crate) const CORPS_DASH_FRAME: f32 = 1.0;
pub const ANIM_ID_RDM_DISPLACEMENT: i32 = 702_066;

/// Duration of `a000_702002` (`cbbm_mgc_rdm_1`, 31 frames @ 30fps = 1.000s).
pub const CAST_START_CLIP_SEC: f32 = 1.000;
/// Lead-in threshold on live `702002` `play_time` to transition cleanly into `702003`
/// (~1-2 frame HKB dispatch latency before `1.000s`, keeping `702002->702003` at ~1.27mm / 0.00deg
/// without ever hitting `FireIdleEvent`).
pub const CAST_START_HANDOFF_LIVE_SEC: f32 = 0.93;
/// Elapsed-time fallback to transition into `702003` if `time_act` hasn't reported `702002` yet.
pub const CAST_START_HANDOFF_ELAPSED_SEC: f32 = 0.95;

macro_rules! release {
    ($id:literal, $slot:literal, $name:literal) => {
        SkillAnimBinding {
            action_id: $id,
            hkb_event: concat!("W_FfxivRdm", stringify!($slot)),
            expected_anim_id: $slot,
            label: $name,
        }
    };
}

/// Red Mage `FFXIV_Action_SM` bindings (`W09a-red-mage-batch-actions.tsv` / `slots.tsv`).
pub const REDMAGE_ANIM_BINDINGS: &[SkillAnimBinding] = &[
    SkillAnimBinding {
        action_id: ACTION_RDM_CAST_START,
        hkb_event: "W_FfxivRdm702002",
        expected_anim_id: ANIM_ID_RDM_CAST_START,
        label: "赤魔咏唱起手 (a000_702002)",
    },
    SkillAnimBinding {
        action_id: ACTION_RDM_CAST_LOOP,
        hkb_event: "W_FfxivRdm702003",
        expected_anim_id: ANIM_ID_RDM_CAST_LOOP,
        label: "赤魔咏唱循环 (a000_702003)",
    },
    release!(7903, 702004, "法系极限技起手"),
    release!(7904, 702033, "赤红灾变起手"),
    release!(203, 702005, "苍穹破碎"),
    release!(204, 702006, "星体风暴"),
    release!(7862, 702034, "赤红灾变"),
    SkillAnimBinding {
        action_id: 7503,
        hkb_event: "W_FfxivRdm702007",
        expected_anim_id: ANIM_ID_RDM_JOLT_RELEASE,
        label: "摇荡释放 (a000_702007)",
    },
    SkillAnimBinding {
        action_id: 7524,
        hkb_event: "W_FfxivRdm702007",
        expected_anim_id: ANIM_ID_RDM_JOLT_RELEASE,
        label: "震荡释放 (a000_702007)",
    },
    SkillAnimBinding {
        action_id: 37004,
        hkb_event: "W_FfxivRdm702047",
        expected_anim_id: ANIM_ID_RDM_JOLT3_RELEASE,
        label: "激荡释放 (a000_702047)",
    },
    SkillAnimBinding {
        action_id: 7505,
        hkb_event: "W_FfxivRdm702009",
        expected_anim_id: ANIM_ID_RDM_VERTHUNDER_RELEASE,
        label: "赤闪雷释放 (a000_702009)",
    },
    SkillAnimBinding {
        action_id: 25855,
        hkb_event: "W_FfxivRdm702040",
        expected_anim_id: ANIM_ID_RDM_VERTHUNDER3_RELEASE,
        label: "赤暴雷释放 (a000_702040)",
    },
    release!(7504, 702008, "回刺"),
    release!(7507, 702009, "赤疾风"),
    release!(7509, 702011, "散碎"),
    release!(7510, 702012, "赤火炎"),
    release!(7511, 702012, "赤飞石"),
    release!(7512, 702013, "交击斩"),
    release!(7513, 702014, "划圆斩"),
    release!(7514, 702015, "赤治疗"),
    release!(7516, 702017, "连攻"),
    release!(7517, 702018, "飞刺"),
    release!(7518, 702019, "促进"),
    release!(7519, 702020, "六分反击"),
    release!(7520, 702021, "鼓励"),
    release!(7521, 702022, "魔元化"),
    release!(7525, 702023, "赤核爆"),
    release!(7526, 702024, "赤神圣"),
    release!(7527, 702025, "魔回刺"),
    release!(7528, 702026, "魔交击斩"),
    release!(7529, 702027, "魔连攻"),
    release!(7530, 702028, "魔划圆斩·一段"),
    release!(7559, 702029, "沉稳咏唱"),
    release!(7560, 702030, "昏乱"),
    release!(7561, 702031, "即刻咏唱"),
    release!(7562, 702032, "醒梦"),
    release!(16524, 702011, "赤震雷"),
    release!(16525, 702011, "赤烈风"),
    release!(16526, 702035, "冲击"),
    release!(16527, 702036, "交剑"),
    release!(16528, 702037, "魔续斩"),
    release!(16529, 702038, "续斩"),
    release!(16530, 702039, "焦热"),
    release!(25856, 702040, "赤暴风"),
    release!(25857, 702041, "抗死"),
    release!(25858, 702042, "决断"),
    release!(37002, 702045, "魔划圆斩·二段"),
    release!(37003, 702046, "魔划圆斩·三段"),
    release!(37005, 702048, "荆棘环绕"),
    release!(37006, 702035, "显贵冲击"),
    release!(37007, 702049, "光芒四射"),
    release!(45960, 702050, "魔回刺"),
    release!(45961, 702051, "魔交击斩"),
    release!(45962, 702052, "魔连攻"),
    release!(7506, 702065, "短兵相接"),
    release!(7515, 702066, "移转"),
];

pub const CANDIDATE_HKB_EVENTS: &[(&str, &str)] = &[
    ("W_FfxivRdm702002", "咏唱起手 702002"),
    ("W_FfxivRdm702003", "咏唱循环 702003"),
    ("W_FfxivRdm702004", "法系极限技起手"),
    ("W_FfxivRdm702005", "苍穹破碎"),
    ("W_FfxivRdm702006", "星体风暴"),
    ("W_FfxivRdm702033", "赤红灾变起手"),
    ("W_FfxivRdm702034", "赤红灾变"),
    ("W_FfxivRdm702007", "摇荡/震荡释放 702007"),
    ("W_FfxivRdm702047", "激荡释放 702047"),
    ("W_FfxivRdm702009", "赤闪雷释放 702009"),
    ("W_FfxivRdm702040", "赤暴雷释放 702040"),
    ("W_FfxivRdm702008", "702008"),
    ("W_FfxivRdm702011", "702011"),
    ("W_FfxivRdm702012", "702012"),
    ("W_FfxivRdm702013", "702013"),
    ("W_FfxivRdm702014", "702014"),
    ("W_FfxivRdm702015", "702015"),
    ("W_FfxivRdm702017", "702017"),
    ("W_FfxivRdm702018", "702018"),
    ("W_FfxivRdm702019", "702019"),
    ("W_FfxivRdm702020", "702020"),
    ("W_FfxivRdm702021", "702021"),
    ("W_FfxivRdm702022", "702022"),
    ("W_FfxivRdm702023", "702023"),
    ("W_FfxivRdm702024", "702024"),
    ("W_FfxivRdm702025", "702025"),
    ("W_FfxivRdm702026", "702026"),
    ("W_FfxivRdm702027", "702027"),
    ("W_FfxivRdm702028", "702028"),
    ("W_FfxivRdm702029", "702029"),
    ("W_FfxivRdm702030", "702030"),
    ("W_FfxivRdm702031", "702031"),
    ("W_FfxivRdm702032", "702032"),
    ("W_FfxivRdm702035", "702035"),
    ("W_FfxivRdm702036", "702036"),
    ("W_FfxivRdm702037", "702037"),
    ("W_FfxivRdm702038", "702038"),
    ("W_FfxivRdm702039", "702039"),
    ("W_FfxivRdm702041", "702041"),
    ("W_FfxivRdm702042", "702042"),
    ("W_FfxivRdm702045", "702045"),
    ("W_FfxivRdm702046", "702046"),
    ("W_FfxivRdm702048", "702048"),
    ("W_FfxivRdm702049", "702049"),
    ("W_FfxivRdm702050", "702050"),
    ("W_FfxivRdm702051", "702051"),
    ("W_FfxivRdm702052", "702052"),
    ("W_Idle", "回正Idle"),
    ("W_FfxivRdm702065", "短兵相接"),
    ("W_FfxivRdm702066", "移转"),
];

/// Every Stage-1 RDM clip uses `TAE Action 712 (scabbard_lh)` to move the off-hand crystal
/// (`Model 1`, default waist `DummyPoly 30`) to Left Hand `DummyPoly 21` (`L_Weapon`).
pub const RDM_LEFT_HAND_CRYSTAL_ANIMS: &[i32] = &[
    ANIM_ID_RDM_CAST_START,
    ANIM_ID_RDM_CAST_LOOP,
    702004,
    702005,
    702006,
    702033,
    702034,
    ANIM_ID_RDM_JOLT_RELEASE,
    ANIM_ID_RDM_VERTHUNDER_RELEASE,
    ANIM_ID_RDM_VERTHUNDER3_RELEASE,
    ANIM_ID_RDM_JOLT3_RELEASE,
    702008,
    702011,
    702012,
    702013,
    702014,
    702015,
    702017,
    702018,
    702019,
    702020,
    702021,
    702022,
    702023,
    702024,
    702025,
    702026,
    702027,
    702028,
    702035,
    702036,
    702037,
    702038,
    702039,
    702041,
    702042,
    702045,
    702046,
    702048,
    702049,
    702050,
    702051,
    702052,
    ANIM_ID_RDM_CORPS,
    ANIM_ID_RDM_DISPLACEMENT,
];

pub static REDMAGE_ANIM_CONFIG: JobAnimConfig = JobAnimConfig {
    bindings: REDMAGE_ANIM_BINDINGS,
    candidate_hkb_events: CANDIDATE_HKB_EVENTS,
    mobility_configs: &[
        MobilityMotionConfig {
            action_id: 7506,
            expected_anim_id: ANIM_ID_RDM_CORPS,
            kind: MobilityMotionKind::DashToTarget {
                baked_root_motion_m: 25.0,
                unlocked_multiplier: 0.0,
            },
        },
        MobilityMotionConfig {
            action_id: 7515,
            expected_anim_id: ANIM_ID_RDM_DISPLACEMENT,
            kind: MobilityMotionKind::Backstep {
                face_window_sec: 7.0 / 30.0,
            },
        },
    ],
    cast_anim_ids: &[ANIM_ID_RDM_CAST_START, ANIM_ID_RDM_CAST_LOOP, 702004, 702033],
    probe_override_action_id: None,
    left_hand_scabbard_anim_ids: RDM_LEFT_HAND_CRYSTAL_ANIMS,
    full_head_replace_protector_ids: &[],
};

/// Pure decision helper: returns `true` when an in-flight Red Mage cast should transition from
/// `702002` (`MODE_SINGLE_PLAY`, 1.000s) into `702003` (`MODE_LOOPING`, 0.667s) before `702002`
/// can bounce to `W_Idle`.
#[inline]
pub fn should_enter_cast_loop(
    cast_elapsed: f32,
    cast_duration: f32,
    loop_already_entered: bool,
    live_anim_id: i32,
    live_play_time: f32,
) -> bool {
    if loop_already_entered || cast_duration <= CAST_START_CLIP_SEC + 0.05 {
        return false;
    }
    if live_anim_id == ANIM_ID_RDM_CAST_LOOP {
        return false;
    }
    let live_ready =
        live_anim_id == ANIM_ID_RDM_CAST_START && live_play_time >= CAST_START_HANDOFF_LIVE_SEC;
    live_ready || cast_elapsed >= CAST_START_HANDOFF_ELAPSED_SEC
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn red_mage_bindings_match_the_documented_attachment_mode() {
        let candidates: HashSet<&str> = CANDIDATE_HKB_EVENTS.iter().map(|(ev, _)| *ev).collect();
        let source = include_str!("../../../tests/data/W09a-red-mage-batch-slots.tsv");
        for b in REDMAGE_ANIM_BINDINGS {
            assert!(
                (702_002..=702_066).contains(&b.expected_anim_id),
                "action {} slot {} outside the Red Mage allocation",
                b.action_id,
                b.expected_anim_id
            );
            assert!(candidates.contains(b.hkb_event));
            let attachment = match b.expected_anim_id {
                ANIM_ID_RDM_CORPS | ANIM_ID_RDM_DISPLACEMENT => true,
                slot => {
                    let row = source.lines().skip(1).find(|row| {
                        row.split('\t').next().and_then(|id| id.parse().ok()) == Some(slot)
                    }).expect("W09a slot source");
                    row.split('\t').nth(9).unwrap().starts_with("scabbard_lh=")
                }
            };
            assert_eq!(
                RDM_LEFT_HAND_CRYSTAL_ANIMS.contains(&b.expected_anim_id),
                attachment,
                "wrong crystal attachment mode for clip {}",
                b.expected_anim_id
            );
        }
        assert!(REDMAGE_ANIM_CONFIG
            .cast_anim_ids
            .contains(&ANIM_ID_RDM_CAST_START));
        assert!(REDMAGE_ANIM_CONFIG
            .cast_anim_ids
            .contains(&ANIM_ID_RDM_CAST_LOOP));
        assert!(!REDMAGE_ANIM_CONFIG
            .cast_anim_ids
            .contains(&ANIM_ID_RDM_JOLT_RELEASE));
    }

    #[test]
    fn cast_loop_handoff_triggers_right_before_start_clip_end() {
        assert!(!should_enter_cast_loop(
            0.50,
            2.0,
            false,
            ANIM_ID_RDM_CAST_START,
            0.50
        ));
        assert!(should_enter_cast_loop(
            0.93,
            2.0,
            false,
            ANIM_ID_RDM_CAST_START,
            0.93
        ));
        assert!(should_enter_cast_loop(0.95, 2.0, false, 0, 0.0));
        assert!(!should_enter_cast_loop(
            0.96,
            2.0,
            true,
            ANIM_ID_RDM_CAST_LOOP,
            0.02
        ));
        // Short casts <= 1.05s never need cast_loop
        assert!(!should_enter_cast_loop(
            0.96,
            1.0,
            false,
            ANIM_ID_RDM_CAST_START,
            0.96
        ));
    }
}
