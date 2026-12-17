//! Authoritative M2 + M7 (`W07a` Gate 1) Samurai 44-slot `FFXIV_Action_SM` (`a000_701001..701044`)
//! animation binding table and Gyoten (`7492`) / Yaten (`7493`) root-motion mobility configurations.
//!
//! Zero vanilla `a029` or `a000` slots occupied: every Samurai skill lives inside our isolated
//! `FFXIV_Action_SM` Havok Behavior state machine with native `SELF_TRANSITION_MODE_RESET`
//! (`t=0.000s` instant retrigger) and native roll-cancel via `Event60503` HKS proxy.

use er_ffxiv_core::anim_bridge::{
    JobAnimConfig, MobilityMotionConfig, MobilityMotionKind, SkillAnimBinding,
};

use crate::assets::ACTION_YUKIKAZE;

pub const ANIM_ID_IAI_CAST_SHEATHE: i32 = 701_011;
pub const ANIM_ID_GYOTEN: i32 = 701_017;
pub const ANIM_ID_YATEN: i32 = 701_018;
pub const ANIM_ID_SAM_LB3: i32 = 701_037;
pub const ANIM_ID_SAM_LB_CAST: i32 = 701_038;
pub const ANIM_ID_MELEE_LB_CAST: i32 = 701_045;
pub const GYOTEN_BAKED_ROOT_MOTION_M: f32 = 8.5;
/// Unlocked Gyoten (`7492`) root-motion multiplier (`8.5m * 1.35 = 11.48m`), matching full locked-on dash feel.
pub const GYOTEN_UNLOCKED_MOTION_MULTIPLIER: f32 = 1.35;

/// Synthetic action ID for Samurai Limit Break 3 cast stance (`limitbreak/lbk_samurai_start`, `a000_701038`).
pub const ACTION_SAM_LB_CAST: u32 = 7869;
/// Synthetic action ID for Melee Limit Break 1/2 cast stance (`limitbreak/lbk_melee_start`, `a000_701045`).
pub const ACTION_MELEE_LB_CAST: u32 = 7872;

/// Authoritative M2 + M7 48-entry Samurai action -> `FFXIV_Action_SM` (`W_FFXIV_SAM_*`, `701001..701044`)
/// animation binding table (44 unique HKX clips; `16484/16485/16486` share pure-draw HKXs with
/// `7489/7488/7487`, `36967` shares `ActionTimeline[11838]` HKX with `36965`, `7867` is Iaijutsu
/// cast sheathe, `7869` is Samurai LB3 cast stance).
pub const SAMURAI_ANIM_BINDINGS: &[SkillAnimBinding] = &[
    // --- Core 3-Sen & AoE Combos + Enpi (701001..701010) ---
    SkillAnimBinding { action_id: 7477, hkb_event: "W_FFXIV_SAM_Hakaze", expected_anim_id: 701_001, label: "刃风 (a000_701001)" },
    SkillAnimBinding { action_id: 7478, hkb_event: "W_FFXIV_SAM_Jinpu", expected_anim_id: 701_002, label: "阵风 (a000_701002)" },
    SkillAnimBinding { action_id: 7479, hkb_event: "W_FFXIV_SAM_Shifu", expected_anim_id: 701_003, label: "士风 (a000_701003)" },
    SkillAnimBinding { action_id: 7480, hkb_event: "W_FFXIV_SAM_Yukikaze", expected_anim_id: 701_004, label: "雪风 (a000_701004)" },
    SkillAnimBinding { action_id: 7481, hkb_event: "W_FFXIV_SAM_Gekko", expected_anim_id: 701_005, label: "月光 (a000_701005)" },
    SkillAnimBinding { action_id: 7482, hkb_event: "W_FFXIV_SAM_Kasha", expected_anim_id: 701_006, label: "花车 (a000_701006)" },
    SkillAnimBinding { action_id: 7483, hkb_event: "W_FFXIV_SAM_Fuga", expected_anim_id: 701_007, label: "风雅 (a000_701007)" },
    SkillAnimBinding { action_id: 7484, hkb_event: "W_FFXIV_SAM_Mangetsu", expected_anim_id: 701_008, label: "满月 (a000_701008)" },
    SkillAnimBinding { action_id: 7485, hkb_event: "W_FFXIV_SAM_Oka", expected_anim_id: 701_009, label: "樱花 (a000_701009)" },
    SkillAnimBinding { action_id: 7486, hkb_event: "W_FFXIV_SAM_Enpi", expected_anim_id: 701_010, label: "燕飞 (a000_701010)" },
    // --- Iaijutsu Cast Sheathe & 3-Tier Draws (701011..701014) ---
    SkillAnimBinding { action_id: 7867, hkb_event: "W_FFXIV_SAM_IaiCast", expected_anim_id: 701_011, label: "居合纳刀蓄力 (a000_701011)" },
    SkillAnimBinding { action_id: 7489, hkb_event: "W_FFXIV_SAM_Higanbana", expected_anim_id: 701_012, label: "彼岸花 (a000_701012)" },
    SkillAnimBinding { action_id: 16484, hkb_event: "W_FFXIV_SAM_Higanbana", expected_anim_id: 701_012, label: "回返彼岸花 (a000_701012)" },
    SkillAnimBinding { action_id: 7488, hkb_event: "W_FFXIV_SAM_TenkaGoken", expected_anim_id: 701_013, label: "天下五剑 (a000_701013)" },
    SkillAnimBinding { action_id: 16485, hkb_event: "W_FFXIV_SAM_TenkaGoken", expected_anim_id: 701_013, label: "回返五剑 (a000_701013)" },
    SkillAnimBinding { action_id: 7487, hkb_event: "W_FFXIV_SAM_Midare", expected_anim_id: 701_014, label: "纷乱雪月花 (a000_701014)" },
    SkillAnimBinding { action_id: 16486, hkb_event: "W_FFXIV_SAM_Midare", expected_anim_id: 701_014, label: "回返雪月花 (a000_701014)" },
    // --- Kenki, Meditation & Self-Buffs (701015..701024) ---
    SkillAnimBinding { action_id: 7490, hkb_event: "W_FFXIV_SAM_Shinten", expected_anim_id: 701_015, label: "必杀剑·震天 (a000_701015)" },
    SkillAnimBinding { action_id: 7491, hkb_event: "W_FFXIV_SAM_Kyuten", expected_anim_id: 701_016, label: "必杀剑·九天 (a000_701016)" },
    SkillAnimBinding { action_id: 7492, hkb_event: "W_FFXIV_SAM_Gyoten", expected_anim_id: 701_017, label: "必杀剑·晓天 (a000_701017)" },
    SkillAnimBinding { action_id: 7493, hkb_event: "W_FFXIV_SAM_Yaten", expected_anim_id: 701_018, label: "必杀剑·夜天 (a000_701018)" },
    SkillAnimBinding { action_id: 7496, hkb_event: "W_FFXIV_SAM_Guren", expected_anim_id: 701_019, label: "必杀剑·红莲 (a000_701019)" },
    SkillAnimBinding { action_id: 16481, hkb_event: "W_FFXIV_SAM_Senei", expected_anim_id: 701_020, label: "必杀剑·闪影 (a000_701020)" },
    SkillAnimBinding { action_id: 16487, hkb_event: "W_FFXIV_SAM_Shoha", expected_anim_id: 701_021, label: "照破 (a000_701021)" },
    SkillAnimBinding { action_id: 7499, hkb_event: "W_FFXIV_SAM_Meikyo", expected_anim_id: 701_022, label: "明镜止水 (a000_701022)" },
    SkillAnimBinding { action_id: 16482, hkb_event: "W_FFXIV_SAM_Ikishoten", expected_anim_id: 701_023, label: "意气冲天 (a000_701023)" },
    SkillAnimBinding { action_id: 7498, hkb_event: "W_FFXIV_SAM_ThirdEye", expected_anim_id: 701_024, label: "心眼 (a000_701024)" },
    // --- Kaiten + 6.0 / 7.0 Expansions (701025..701034) ---
    SkillAnimBinding { action_id: 7494, hkb_event: "W_FFXIV_SAM_Kaiten", expected_anim_id: 701_025, label: "必杀剑·回天 (a000_701025)" },
    SkillAnimBinding { action_id: 25780, hkb_event: "W_FFXIV_SAM_Fuko", expected_anim_id: 701_026, label: "风光 (a000_701026)" },
    SkillAnimBinding { action_id: 25781, hkb_event: "W_FFXIV_SAM_OgiNamikiri", expected_anim_id: 701_027, label: "奥义斩浪 (a000_701027)" },
    SkillAnimBinding { action_id: 25782, hkb_event: "W_FFXIV_SAM_KaeshiNamikiri", expected_anim_id: 701_028, label: "回返斩浪 (a000_701028)" },
    SkillAnimBinding { action_id: 36962, hkb_event: "W_FFXIV_SAM_Tengentsu", expected_anim_id: 701_029, label: "天眼通 (a000_701029)" },
    SkillAnimBinding { action_id: 36963, hkb_event: "W_FFXIV_SAM_Gyofu", expected_anim_id: 701_030, label: "晓风 (a000_701030)" },
    SkillAnimBinding { action_id: 36964, hkb_event: "W_FFXIV_SAM_Zanshin", expected_anim_id: 701_031, label: "残心 (a000_701031)" },
    SkillAnimBinding { action_id: 36965, hkb_event: "W_FFXIV_SAM_TendoGoken", expected_anim_id: 701_032, label: "天道五剑 (a000_701032)" },
    SkillAnimBinding { action_id: 36967, hkb_event: "W_FFXIV_SAM_TendoGoken", expected_anim_id: 701_032, label: "天道回返五剑 (a000_701032)" },
    SkillAnimBinding { action_id: 36966, hkb_event: "W_FFXIV_SAM_TendoSetsugekka", expected_anim_id: 701_033, label: "天道雪月花 (a000_701033)" },
    SkillAnimBinding { action_id: 36968, hkb_event: "W_FFXIV_SAM_TendoKaeshi", expected_anim_id: 701_034, label: "天道回返雪月花 (a000_701034)" },
    // --- Single-Player LB1/2/3 & LB3 Cast (701035..701038) ---
    SkillAnimBinding { action_id: 200, hkb_event: "W_FFXIV_SAM_LB1_Braver", expected_anim_id: 701_035, label: "勇猛烈斩 LB1 (a000_701035)" },
    SkillAnimBinding { action_id: 201, hkb_event: "W_FFXIV_SAM_LB2_Bladedance", expected_anim_id: 701_036, label: "刀光剑舞 LB2 (a000_701036)" },
    SkillAnimBinding { action_id: 7861, hkb_event: "W_FFXIV_SAM_LB3_Doom", expected_anim_id: 701_037, label: "生者必灭 LB3 (a000_701037)" },
    SkillAnimBinding { action_id: ACTION_SAM_LB_CAST, hkb_event: "W_FFXIV_SAM_LB3_Cast", expected_anim_id: 701_038, label: "极限技蓄力 LB3 Cast (a000_701038)" },
    // --- Melee Role Actions (701039..701044) ---
    SkillAnimBinding { action_id: 7541, hkb_event: "W_FFXIV_SAM_SecondWind", expected_anim_id: 701_039, label: "内丹 (a000_701039)" },
    SkillAnimBinding { action_id: 7542, hkb_event: "W_FFXIV_SAM_Bloodbath", expected_anim_id: 701_040, label: "浴血 (a000_701040)" },
    SkillAnimBinding { action_id: 7546, hkb_event: "W_FFXIV_SAM_TrueNorth", expected_anim_id: 701_041, label: "真北 (a000_701041)" },
    SkillAnimBinding { action_id: 7548, hkb_event: "W_FFXIV_SAM_ArmsLength", expected_anim_id: 701_042, label: "亲疏自行 (a000_701042)" },
    SkillAnimBinding { action_id: 7549, hkb_event: "W_FFXIV_SAM_Feint", expected_anim_id: 701_043, label: "牵制 (a000_701043)" },
    SkillAnimBinding { action_id: 7863, hkb_event: "W_FFXIV_SAM_LegSweep", expected_anim_id: 701_044, label: "扫腿 (a000_701044)" },
    // --- Melee LB1/LB2 Cast Stance (701045, limitbreak/lbk_melee_start, MODE_LOOPING) ---
    SkillAnimBinding { action_id: ACTION_MELEE_LB_CAST, hkb_event: "W_FFXIV_SAM_MeleeLB_Cast", expected_anim_id: 701_045, label: "近战极限技蓄力 LB1/2 Cast (a000_701045)" },
];

pub const CANDIDATE_HKB_EVENTS: &[(&str, &str)] = &[
    ("W_FFXIV_SAM_Yukikaze", "雪风 701004"),
    ("W_FFXIV_SAM_Gekko", "月光 701005"),
    ("W_FFXIV_SAM_Kasha", "花车 701006"),
    ("W_FFXIV_SAM_Midare", "雪月花 701014"),
    ("W_FFXIV_SAM_Enpi", "燕飞 701010"),
    ("W_FFXIV_SAM_Hakaze", "刃风 701001"),
    ("W_FFXIV_SAM_Jinpu", "阵风 701002"),
    ("W_FFXIV_SAM_Shifu", "士风 701003"),
    ("W_FFXIV_SAM_Fuga", "风雅 701007"),
    ("W_FFXIV_SAM_Mangetsu", "满月 701008"),
    ("W_FFXIV_SAM_Oka", "樱花 701009"),
    ("W_FFXIV_SAM_IaiCast", "居合纳刀 701011"),
    ("W_FFXIV_SAM_Higanbana", "彼岸花 701012"),
    ("W_FFXIV_SAM_TenkaGoken", "五剑 701013"),
    ("W_FFXIV_SAM_Shinten", "震天 701015"),
    ("W_FFXIV_SAM_Kyuten", "九天 701016"),
    ("W_FFXIV_SAM_Gyoten", "晓天 701017"),
    ("W_FFXIV_SAM_Yaten", "夜天 701018"),
    ("W_FFXIV_SAM_Guren", "红莲 701019"),
    ("W_FFXIV_SAM_Senei", "闪影 701020"),
    ("W_FFXIV_SAM_Shoha", "照破 701021"),
    ("W_FFXIV_SAM_Meikyo", "明镜 701022"),
    ("W_FFXIV_SAM_Ikishoten", "意气 701023"),
    ("W_FFXIV_SAM_ThirdEye", "心眼 701024"),
    ("W_FFXIV_SAM_Kaiten", "回天 701025"),
    ("W_FFXIV_SAM_Fuko", "风光 701026"),
    ("W_FFXIV_SAM_OgiNamikiri", "奥义斩浪 701027"),
    ("W_FFXIV_SAM_KaeshiNamikiri", "回返斩浪 701028"),
    ("W_FFXIV_SAM_Tengentsu", "天眼通 701029"),
    ("W_FFXIV_SAM_Gyofu", "晓风 701030"),
    ("W_FFXIV_SAM_Zanshin", "残心 701031"),
    ("W_FFXIV_SAM_TendoGoken", "天道五剑 701032"),
    ("W_FFXIV_SAM_TendoSetsugekka", "天道雪月花 701033"),
    ("W_FFXIV_SAM_TendoKaeshi", "天道回返雪月花 701034"),
    ("W_FFXIV_SAM_LB1_Braver", "勇猛烈斩LB1 701035"),
    ("W_FFXIV_SAM_LB2_Bladedance", "刀光剑舞LB2 701036"),
    ("W_FFXIV_SAM_LB3_Doom", "生者必灭LB3 701037"),
    ("W_FFXIV_SAM_LB3_Cast", "LB3蓄力 701038"),
    ("W_FFXIV_SAM_SecondWind", "内丹 701039"),
    ("W_FFXIV_SAM_Bloodbath", "浴血 701040"),
    ("W_FFXIV_SAM_TrueNorth", "真北 701041"),
    ("W_FFXIV_SAM_ArmsLength", "亲疏自行 701042"),
    ("W_FFXIV_SAM_Feint", "牵制 701043"),
    ("W_FFXIV_SAM_LegSweep", "扫腿 701044"),
    ("W_FFXIV_SAM_MeleeLB_Cast", "LB1/2蓄力 701045"),
    ("W_Idle", "回正Idle"),
];

pub const SAMURAI_MOBILITY_CONFIGS: &[MobilityMotionConfig] = &[
    MobilityMotionConfig {
        action_id: 7492,
        expected_anim_id: ANIM_ID_GYOTEN,
        kind: MobilityMotionKind::DashToTarget {
            baked_root_motion_m: GYOTEN_BAKED_ROOT_MOTION_M,
            unlocked_multiplier: GYOTEN_UNLOCKED_MOTION_MULTIPLIER,
        },
    },
    MobilityMotionConfig {
        action_id: 7493,
        expected_anim_id: ANIM_ID_YATEN,
        kind: MobilityMotionKind::Backstep {
            face_window_sec: 0.22,
        },
    },
];

/// `EquipParamProtector` rows with bundled Stormblood 4.0 WoL head+hair `.partsbnd.dcx`:
/// - `10_000`: Bare/unarmored default head (`hd_m_0000.partsbnd.dcx`, full unclipped `h0149` hair)
/// - `870_000`: Land of Reeds Helm (`hd_m_1360.partsbnd.dcx`, Myochin Jingasa + cone-fitted `h0149` hair)
pub const SAMURAI_PERSISTENT_HEAD_PROTECTORS: &[u32] = &[10_000, 870_000];

pub static SAMURAI_ANIM_CONFIG: JobAnimConfig = JobAnimConfig {
    bindings: SAMURAI_ANIM_BINDINGS,
    candidate_hkb_events: CANDIDATE_HKB_EVENTS,
    mobility_configs: SAMURAI_MOBILITY_CONFIGS,
    cast_anim_ids: &[
        ANIM_ID_IAI_CAST_SHEATHE,
        ANIM_ID_SAM_LB_CAST,
        ANIM_ID_MELEE_LB_CAST,
    ],
    probe_override_action_id: Some(ACTION_YUKIKAZE),
    left_hand_scabbard_anim_ids: &[ANIM_ID_SAM_LB3],
    full_head_replace_protector_ids: SAMURAI_PERSISTENT_HEAD_PROTECTORS,
};

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use super::*;
    use crate::assets::{ACTION_IAIJUTSU_CAST, ALL_SAMURAI_ACTION_IDS};
    use crate::combat::hit_profiles::lookup_hit_profile;

    #[test]
    fn all_46_plus_casts_align_with_anim_bindings_and_hit_profiles() {
        for &aid in ALL_SAMURAI_ACTION_IDS
            .iter()
            .chain(std::iter::once(&ACTION_IAIJUTSU_CAST))
            .chain(std::iter::once(&ACTION_SAM_LB_CAST))
            .chain(std::iter::once(&ACTION_MELEE_LB_CAST))
        {
            let b = SAMURAI_ANIM_BINDINGS
                .iter()
                .find(|entry| entry.action_id == aid)
                .unwrap_or_else(|| panic!("action {aid} missing from SAMURAI_ANIM_BINDINGS"));
            assert!(b.expected_anim_id > 0);
            if let Some(hp) = lookup_hit_profile(aid) {
                let (bound_anim, segs) = hp
                    .bound_anim_segments
                    .unwrap_or_else(|| panic!("damaging action {aid} missing bound_anim_segments"));
                assert_eq!(
                    bound_anim, b.expected_anim_id,
                    "hit_profile bound_anim_id mismatch for action {aid} ('{}')",
                    hp.label
                );
                assert!(!segs.is_empty());
            }
        }
    }

    #[test]
    fn w07a_44_slots_are_unique_clean_and_isolated_in_ffxiv_action_sm() {
        // 27 M2 entries + 22 W07a/W07b entries = 49 bindings across 45 unique FFXIV_Action_SM HKX clips
        assert_eq!(SAMURAI_ANIM_BINDINGS.len(), 49);

        let mut seen_actions = HashSet::new();
        let mut anim_to_event: HashMap<i32, &'static str> = HashMap::new();
        let mut event_to_anim: HashMap<&'static str, i32> = HashMap::new();
        let candidate_set: HashSet<&'static str> =
            CANDIDATE_HKB_EVENTS.iter().map(|(ev, _)| *ev).collect();

        for b in SAMURAI_ANIM_BINDINGS {
            assert!(
                seen_actions.insert(b.action_id),
                "duplicate action_id {} in SAMURAI_ANIM_BINDINGS",
                b.action_id
            );
            // Every Samurai skill MUST live inside the clean FFXIV_Action_SM Samurai block (701_001..=701_999)
            // with ZERO vanilla a029 or a000 slots occupied!
            assert!(
                (701_001..=701_999).contains(&b.expected_anim_id),
                "action {} anim_id {} outside Samurai FFXIV_Action_SM block 701001..701999",
                b.action_id,
                b.expected_anim_id
            );
            assert!(
                b.hkb_event.starts_with("W_FFXIV_SAM_"),
                "action {} event '{}' must use W_FFXIV_SAM_ namespace",
                b.action_id,
                b.hkb_event
            );
            assert!(
                candidate_set.contains(b.hkb_event),
                "hkb_event '{}' for action {} missing from CANDIDATE_HKB_EVENTS",
                b.hkb_event,
                b.action_id
            );

            if let Some(&prev_ev) = anim_to_event.get(&b.expected_anim_id) {
                assert_eq!(
                    prev_ev, b.hkb_event,
                    "expected_anim_id {} mapped to conflicting HKB events '{}' vs '{}'",
                    b.expected_anim_id, prev_ev, b.hkb_event
                );
            } else {
                anim_to_event.insert(b.expected_anim_id, b.hkb_event);
            }

            if let Some(&prev_anim) = event_to_anim.get(b.hkb_event) {
                assert_eq!(
                    prev_anim, b.expected_anim_id,
                    "hkb_event '{}' mapped to conflicting anim_ids {} vs {}",
                    b.hkb_event, prev_anim, b.expected_anim_id
                );
            } else {
                event_to_anim.insert(b.hkb_event, b.expected_anim_id);
            }
        }

        // Exactly 45 unique HKX clips on FFXIV_Action_SM (0 vanilla a029/a000 slots consumed!)
        assert_eq!(anim_to_event.len(), 45);
        assert_eq!(event_to_anim.len(), 45);

        // Verify all 22 W07a/W07b expansion action bindings exist
        const W07_ACTION_IDS: [u32; 22] = [
            7494, 25780, 25781, 25782, 36962, 36963, 36964, 36965, 36966, 36967, 36968,
            200, 201, 7861, ACTION_SAM_LB_CAST, ACTION_MELEE_LB_CAST, 7541, 7542, 7546, 7548, 7549, 7863,
        ];
        for aid in W07_ACTION_IDS {
            assert!(
                seen_actions.contains(&aid),
                "W07a expansion action {aid} missing from SAMURAI_ANIM_BINDINGS"
            );
        }
    }
}
