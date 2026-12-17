use super::*;

#[test]
fn seraphism_spells_share_scholar_shield_crit_and_emergency_settlement() {
    let normal = ResolvedUse { guaranteed_crit: false, emergency: false, healing_magic_multiplier: 1.0 };
    let single = recovery(37015, normal, true, 1.0).unwrap();
    assert_eq!((single.heal, single.base_shield, single.catalyze), (540, 972, 972));
    let group = recovery(37016, normal, true, 1.0).unwrap();
    assert_eq!((group.heal, group.base_shield, group.catalyze), (360, 648, 0));
    let amplified = ResolvedUse { emergency: true, healing_magic_multiplier: 1.10, ..normal };
    let converted = recovery(37016, amplified, false, 1.0).unwrap();
    assert_eq!((converted.heal, converted.base_shield, converted.catalyze), (739, 0, 0));
}

#[test]
fn critical_adlo_adds_catalyze_and_emergency_converts_both_shields_to_healing() {
    let mut used = ResolvedUse {
        guaranteed_crit: true,
        emergency: false,
        healing_magic_multiplier: 1.0,
    };
    assert_eq!(
        recovery(185, used, used.guaranteed_crit, 1.0).unwrap(),
        Recovery {
            heal: 450,
            base_shield: 810,
            catalyze: 810,
        }
    );
    used.emergency = true;
    assert_eq!(
        recovery(185, used, used.guaranteed_crit, 1.0).unwrap(),
        Recovery {
            heal: 2070,
            base_shield: 0,
            catalyze: 0,
        }
    );
    assert_eq!(
        recovery(37013, used, false, 1.0).unwrap(),
        Recovery {
            heal: 560,
            base_shield: 0,
            catalyze: 0,
        }
    );
}

#[test]
fn dissipation_scales_healing_magic_but_ash_preset_scales_both_spell_and_ability() {
    let used = ResolvedUse {
        guaranteed_crit: false,
        emergency: false,
        healing_magic_multiplier: 1.2,
    };
    assert_eq!(recovery(190, used, false, 1.5).unwrap().heal, 810);
    assert_eq!(recovery(189, used, false, 1.5).unwrap().heal, 900);
    assert_eq!(recovery(7434, used, false, 1.0).unwrap().heal, 800);
    assert_eq!(recovery(3583, used, false, 1.0).unwrap().heal, 400);
}

#[test]
fn deployment_copies_only_galvanize_and_preserves_the_recipient_preset_multiplier() {
    let preset = ScholarPreset::AshCommander;
    assert_eq!(spread_shield(540, true, false, preset), 810);
    assert_eq!(spread_shield(810, false, false, preset), 810);
    assert_eq!(spread_shield(810, false, true, preset), 540);
    assert_eq!(
        spread_shield(540, true, false, ScholarPreset::SoloTactician),
        540
    );
}

#[test]
fn healer_limit_break_tiers_have_distinct_heal_and_cleanse_effects() {
    assert_eq!(lb_effects(206), Some((0.25, false)));
    assert_eq!(lb_effects(207), Some((0.60, true)));
    assert_eq!(lb_effects(4247), Some((1.0, false)));
    assert_eq!(super::super::actions::skill(4247).unwrap().cast_ms, 2000);
}
