//! W12a Scholar (`FFXIV_Action_SM` `a000_703xxx`) animation bindings and cast-phase handoff rules
//! (`703003` cast start -> `703004` cast loop MODE_LOOPING -> `703001`/`703002` spell release).

use er_ffxiv_core::anim_bridge::{JobAnimConfig, SkillAnimBinding};
use std::sync::OnceLock;

use super::{actions, slots};

/// Synthetic action ID for shared Scholar cast start (`ActionTimeline[110]`, `a000_703003`, 1.000s).
pub const ACTION_SCH_CAST_START: u32 = 7951;
/// Synthetic action ID for shared Scholar cast loop (`ActionTimeline[111]`, `a000_703004`, 0.667s, MODE_LOOPING).
pub const ACTION_SCH_CAST_LOOP: u32 = 7952;

pub const ANIM_ID_SCH_BROIL_RELEASE: i32 = 703_001;
pub const ANIM_ID_SCH_BIO_RELEASE: i32 = 703_002;
pub const ANIM_ID_SCH_CAST_START: i32 = 703_003;
pub const ANIM_ID_SCH_CAST_LOOP: i32 = 703_004;

/// Duration of `a000_703003` (`cbbm_mgc_sch_1`, 31 frames @ 30fps = 1.000s).
pub const CAST_START_CLIP_SEC: f32 = 1.000;
/// Duration of `a000_703058` (`cbbm_lbk_hea_1`, 36 frames @ 30fps = 1.167s).
pub const LB_HEALER_START_CLIP_SEC: f32 = 1.167;
/// Duration of `a000_703060` (`cbbm_lbk_sch_1`, 41 frames @ 30fps = 1.333s).
pub const LB_SCHOLAR_START_CLIP_SEC: f32 = 1.333;
/// Lead-in margin before start-clip end to enter the loop clip before `FireIdleEvent`.
const CAST_HANDOFF_LIVE_MARGIN_SEC: f32 = 0.07;
/// Elapsed-time margin fallback when `time_act` has not reported the start clip yet.
const CAST_HANDOFF_ELAPSED_MARGIN_SEC: f32 = 0.05;

pub const SCHOLAR_ANIM_BINDINGS: &[SkillAnimBinding] = &[
    SkillAnimBinding {
        action_id: 25865,
        hkb_event: "W_FfxivSch703001",
        expected_anim_id: ANIM_ID_SCH_BROIL_RELEASE,
        label: "极炎法释放 (a000_703001)",
    },
    SkillAnimBinding {
        action_id: 16540,
        hkb_event: "W_FfxivSch703002",
        expected_anim_id: ANIM_ID_SCH_BIO_RELEASE,
        label: "蛊毒法释放 (a000_703002)",
    },
    SkillAnimBinding {
        action_id: ACTION_SCH_CAST_START,
        hkb_event: "W_FfxivSch703003",
        expected_anim_id: ANIM_ID_SCH_CAST_START,
        label: "学者咏唱起手 (a000_703003)",
    },
    SkillAnimBinding {
        action_id: ACTION_SCH_CAST_LOOP,
        hkb_event: "W_FfxivSch703004",
        expected_anim_id: ANIM_ID_SCH_CAST_LOOP,
        label: "学者咏唱循环 (a000_703004)",
    },
];

pub const CANDIDATE_HKB_EVENTS: &[(&str, &str)] = &[
    ("W_FfxivSch703001", "极炎法释放 703001"),
    ("W_FfxivSch703002", "蛊毒法释放 703002"),
    ("W_FfxivSch703003", "学者咏唱起手 703003"),
    ("W_FfxivSch703004", "学者咏唱循环 703004"),
    ("W_Idle", "回正Idle"),
];

pub static SCHOLAR_ANIM_CONFIG: JobAnimConfig = JobAnimConfig {
    bindings: SCHOLAR_ANIM_BINDINGS,
    candidate_hkb_events: CANDIDATE_HKB_EVENTS,
    mobility_configs: &[],
    cast_anim_ids: &[ANIM_ID_SCH_CAST_START, ANIM_ID_SCH_CAST_LOOP],
    probe_override_action_id: None,
    left_hand_scabbard_anim_ids: &[],
    full_head_replace_protector_ids: &[],
};

/// Enable this table after the Stage 2 BEHBND and animation pack are installed together.
pub(super) fn packed_anim_config() -> &'static JobAnimConfig {
    static BINDINGS: OnceLock<Vec<SkillAnimBinding>> = OnceLock::new();
    static EVENTS: OnceLock<Vec<(&'static str, &'static str)>> = OnceLock::new();
    static CONFIG: OnceLock<JobAnimConfig> = OnceLock::new();
    let bindings = BINDINGS.get_or_init(|| {
        let mut bindings = SCHOLAR_ANIM_BINDINGS.to_vec();
        for skill in actions::SKILLS.iter().filter(|s| s.enabled) {
            if let Some(slot) = slots::release_slot(skill.id).filter(|&slot| slot >= 703005) {
                if let Some(hkb_event) = slots::packed_hkb_event(slot) {
                    bindings.push(SkillAnimBinding {
                        action_id: skill.id,
                        expected_anim_id: slot,
                        hkb_event,
                        label: skill.label,
                    });
                }
            }
        }
        for slot in [
            slots::LB_HEALER_START,
            slots::LB_HEALER_LOOP,
            slots::LB_SCHOLAR_START,
            slots::LB_SCHOLAR_LOOP,
        ] {
            if let Some(hkb_event) = slots::packed_hkb_event(slot as i32) {
                bindings.push(SkillAnimBinding {
                    action_id: slot,
                    expected_anim_id: slot as i32,
                    hkb_event,
                    label: "治疗极限技蓄力",
                });
            }
        }
        bindings
    });
    let events = EVENTS.get_or_init(|| {
        let mut events = CANDIDATE_HKB_EVENTS.to_vec();
        events.extend(
            bindings
                .iter()
                .skip(SCHOLAR_ANIM_BINDINGS.len())
                .map(|b| (b.hkb_event, b.label)),
        );
        events
    });
    CONFIG.get_or_init(|| JobAnimConfig {
        bindings,
        candidate_hkb_events: events,
        cast_anim_ids: &[703003, 703004, 703058, 703059, 703060, 703061],
        ..SCHOLAR_ANIM_CONFIG
    })
}

/// Pure decision helper: returns `true` when an in-flight Scholar cast should transition from
/// `start_anim_id` (`MODE_SINGLE_PLAY`, `start_clip_sec`) into `loop_anim_id` (`MODE_LOOPING`)
/// before `start_anim_id` hits `FireIdleEvent`.
#[inline]
pub fn should_enter_cast_loop_for(
    start_anim_id: i32,
    loop_anim_id: i32,
    start_clip_sec: f32,
    cast_elapsed: f32,
    cast_duration: f32,
    loop_already_entered: bool,
    live_anim_id: i32,
    live_play_time: f32,
) -> bool {
    if loop_already_entered || cast_duration <= start_clip_sec + 0.05 {
        return false;
    }
    if live_anim_id == loop_anim_id {
        return false;
    }
    let live_handoff = (start_clip_sec - CAST_HANDOFF_LIVE_MARGIN_SEC).max(0.1);
    let elapsed_handoff = (start_clip_sec - CAST_HANDOFF_ELAPSED_MARGIN_SEC).max(0.1);
    let live_ready = live_anim_id == start_anim_id && live_play_time >= live_handoff;
    live_ready || cast_elapsed >= elapsed_handoff
}

#[cfg(test)]
fn should_enter_cast_loop(
    cast_elapsed: f32,
    cast_duration: f32,
    loop_already_entered: bool,
    live_anim_id: i32,
    live_play_time: f32,
) -> bool {
    should_enter_cast_loop_for(
        ANIM_ID_SCH_CAST_START,
        ANIM_ID_SCH_CAST_LOOP,
        CAST_START_CLIP_SEC,
        cast_elapsed,
        cast_duration,
        loop_already_entered,
        live_anim_id,
        live_play_time,
    )
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    #[test]
    fn scholar_anim_bindings_cover_cast_and_probe_releases() {
        let candidates: HashSet<&str> = CANDIDATE_HKB_EVENTS.iter().map(|(ev, _)| *ev).collect();
        for b in SCHOLAR_ANIM_BINDINGS {
            assert!((703_001..=703_004).contains(&b.expected_anim_id));
            assert!(candidates.contains(b.hkb_event));
        }
        assert!(candidates.contains("W_Idle"));
        assert_eq!(
            SCHOLAR_ANIM_CONFIG.cast_anim_ids,
            &[ANIM_ID_SCH_CAST_START, ANIM_ID_SCH_CAST_LOOP]
        );
    }

    #[test]
    fn cast_loop_handoff_triggers_before_start_clip_end() {
        assert!(!should_enter_cast_loop(
            0.50,
            1.5,
            false,
            ANIM_ID_SCH_CAST_START,
            0.50
        ));
        assert!(should_enter_cast_loop(
            0.93,
            1.5,
            false,
            ANIM_ID_SCH_CAST_START,
            0.93
        ));
        assert!(should_enter_cast_loop(0.95, 1.5, false, 0, 0.0));
        assert!(!should_enter_cast_loop(
            0.96,
            1.5,
            true,
            ANIM_ID_SCH_CAST_LOOP,
            0.02
        ));
        assert!(!should_enter_cast_loop(
            0.96,
            1.0,
            false,
            ANIM_ID_SCH_CAST_START,
            0.96
        ));
        // Scholar LB3 (4247) hands off 703060 (1.333s) -> 703061 (MODE_LOOPING) cleanly before clip end.
        assert!(!should_enter_cast_loop_for(
            703_060,
            703_061,
            LB_SCHOLAR_START_CLIP_SEC,
            1.00,
            2.0,
            false,
            703_060,
            1.00
        ));
        assert!(should_enter_cast_loop_for(
            703_060,
            703_061,
            LB_SCHOLAR_START_CLIP_SEC,
            1.27,
            2.0,
            false,
            703_060,
            1.27
        ));
    }
}
