use super::*;

fn target(idx: i32) -> TargetHandleKey {
    TargetHandleKey {
        selector_raw: (0x1010_0000 + idx) as _,
        block_id_raw: 100,
    }
}

#[test]
fn dot_clock_reaches_ten_and_five_ticks_including_the_expiry_frame() {
    for (id, duration, expected_count) in [(16540, 30.0, 10), (37012, 15.0, 5)] {
        let mut dot = Dot {
            target: target(1),
            remaining: duration,
            elapsed_since_tick: 0.0,
            ar: 133.0,
            mult: 1.0,
            spec: dot_spec(id).unwrap(),
        };
        let ticks: u32 = (0..1810).map(|_| dot.advance(1.0 / 60.0)).sum();
        assert_eq!(ticks, expected_count);
        assert_eq!(dot.remaining, 0.0);
    }
}

#[test]
fn bio_upgrade_refreshes_one_status_and_baneful_coexists_on_same_target() {
    let mut dots = Dots::default();
    let target = target(1);
    for id in [17864, 17865, 16540, 37012] {
        dots.apply(target, 133.0, 1.0, id);
    }
    assert_eq!(
        dots.statuses(target)
            .map(|s| (s.status_id, s.icon_id, s.remaining_secs))
            .collect::<Vec<_>>(),
        vec![(1895, 212812, 30.0), (3883, 212819, 15.0)]
    );
}

#[test]
fn chain_adds_ten_percentage_points_only_to_its_target_for_fifteen_seconds() {
    let mut chain = Chain::default();
    let enemy = target(1);
    chain.apply(enemy);
    assert_eq!(chain.crit_percent(enemy), 15);
    assert_eq!(chain.crit_percent(target(2)), 5);
    chain.tick(14.9);
    assert_eq!(chain.crit_percent(enemy), 15);
    chain.tick(0.11);
    assert_eq!(chain.crit_percent(enemy), 5);
}

#[test]
fn live_and_simulated_rl_select_the_same_spells_and_presets_scale_after_defense() {
    use crate::state::{level_for_build, ScholarPreset};
    use er_ffxiv_core::combat::build_stats::{compute_effective_build_ar, PlayerBuildSnapshot};
    let mut previous = 0.0;
    for rl in 1..=120 {
        let live = PlayerBuildSnapshot { valid: true, rune_level: rl, ..Default::default() };
        let sim = PlayerBuildSnapshot { sim_rl_override: rl, ..Default::default() };
        let mut state = ScholarState::default();
        state.level = level_for_build(&live);
        assert_eq!(state.level, level_for_build(&sim));
        assert_eq!(state.level, rl.min(100) as u8);
        let spell = state.action(BROIL.action_id).unwrap();
        let potency = profile(spell.id).unwrap().base_potency;
        let ar = compute_effective_build_ar(0, rl, 1.0);
        let (swing, weight) = compute_canonical_hit_params(potency, ar, 1.0, 1.0);
        assert!(swing * weight >= previous, "non-monotone at RL {rl}");
        previous = swing * weight;
        for (preset, range) in [
            (ScholarPreset::SoloTactician, 1.00..=1.10),
            (ScholarPreset::AshCommander, 0.75..=0.85),
        ] {
            let (phys, scaled) = compute_canonical_hit_params(potency, ar, preset.output_multiplier(), 1.0);
            assert_eq!(phys, swing);
            assert!(range.contains(&(scaled / weight)), "RL {rl}, {preset:?}");
        }
    }
}
