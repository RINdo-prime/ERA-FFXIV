use super::*;
use std::cell::Cell;

struct MockVolume(Cell<u8>);
impl MusicVolume for MockVolume {
    fn read(&self) -> Option<u8> {
        Some(self.0.get())
    }
    fn replace(&self, expected: u8, value: u8) -> bool {
        if self.0.get() != expected {
            return false;
        }
        self.0.set(value);
        true
    }
}

fn active() -> DirectorInput {
    DirectorInput {
        snapshot: MusicSnapshot {
            block: Some(BlockId::from_parts(60, 42, 36, 0)),
            ..MusicSnapshot::default()
        },
        in_world: true,
        is_ffxiv_job: true,
        dt: 0.1,
        ..DirectorInput::default()
    }
}

#[test]
fn zone_selection_uses_instanced_blocks_and_overworld_place_ids() {
    let block = |a, b, r| Some(BlockId::from_parts(a, b, r, 0));
    let cases = [
        (block(11, 10, 0), 11000, Zone::Roundtable),
        (block(60, 42, 36), 61000, Zone::Limgrave),
        (block(60, 40, 42), 620_001, Zone::Liurnia),
        (block(60, 48, 37), 0, Zone::Caelid),
        (block(11, 0, 0), 61_000, Zone::Altus),
        (block(15, 0, 0), 0, Zone::Mountaintops),
        (block(12, 2, 0), 0, Zone::Underground),
        (block(61, 45, 40), 0, Zone::Shadow),
        (block(31, 6, 0), 62_000, Zone::Cave),
        (block(43, 0, 0), 68_000, Zone::Cave),
    ];
    for (block, map_place_name_id, zone) in cases {
        assert_eq!(
            identify_zone(MusicSnapshot {
                block,
                map_place_name_id,
                ..MusicSnapshot::default()
            }),
            zone
        );
    }
    assert_eq!(
        identify_zone(MusicSnapshot {
            current_play_region_id: 6_501_000,
            ..MusicSnapshot::default()
        }),
        Zone::Mountaintops
    );
}

#[test]
fn expansion_chronicle_maps_all_six_expansions_and_hub_cave_chains() {
    let prefs = BgmPreferences {
        theme: Theme::ExpansionChronicle,
        overworld_combat: true,
        ..BgmPreferences::default()
    };
    let regions = [
        (Zone::Limgrave, Expansion::Arr, 110, 33, 36, 150),
        (Zone::Unknown, Expansion::Arr, 110, 33, 36, 150),
        (Zone::Altus, Expansion::Heavensward, 275, 343, 385, 383),
        (Zone::Caelid, Expansion::Stormblood, 454, 441, 470, 468),
        (Zone::Liurnia, Expansion::Shadowbringers, 664, 677, 695, 684),
        (Zone::Mountaintops, Expansion::Endwalker, 855, 865, 882, 883),
        (Zone::Shadow, Expansion::Dawntrail, 20058, 20065, 20085, 20072),
    ];
    for (zone, exp, explore_row, combat_row, boss_row, climax_row) in regions {
        let mut scene = Scene::default();
        let mut input = active();
        if zone == Zone::Shadow {
            input.snapshot.block = Some(BlockId::from_parts(61, 45, 40, 0));
        }
        // Explore
        let sel = scene.resolve(input, prefs, zone);
        assert_eq!((sel.state, sel.expansion, sel.track_row), (State::Explore, exp, explore_row));
        assert_eq!(sel.exclusive_boss, None);

        // Overworld combat (5 steps * 0.1s >= 0.45s)
        input.combat_evidence = true;
        for _ in 0..4 {
            let _ = scene.resolve(input, prefs, zone);
        }
        let sel = scene.resolve(input, prefs, zone);
        assert_eq!((sel.state, sel.expansion, sel.track_row), (State::Combat, exp, combat_row));

        // Regional normal Boss (Tree Sentinel 903_251_600)
        input.combat_evidence = false;
        input.snapshot.boss_active = true;
        input.snapshot.bosses[0] = BossMusicTag {
            fmg_id: 903_251_600,
            name_key: 1,
            hp: 1000,
            hp_max: 1000,
        };
        let sel = scene.resolve(input, prefs, zone);
        assert_eq!((sel.state, sel.expansion, sel.track_row), (State::Boss1, exp, boss_row));
        assert_eq!(sel.exclusive_boss, None);

        // Regional non-exclusive Remembrance Boss (Fire Giant 904_760_000)
        input.snapshot.bosses[0] = BossMusicTag {
            fmg_id: 904_760_000,
            name_key: 2,
            hp: 1000,
            hp_max: 1000,
        };
        let mut r_scene = Scene::default();
        let sel = r_scene.resolve(input, prefs, zone);
        assert_eq!((sel.state, sel.expansion, sel.track_row), (State::Boss1, exp, climax_row));
    }

    // Roundtable & Underground
    let mut scene = Scene::default();
    let input = active();
    let rt = scene.resolve(input, prefs, Zone::Roundtable);
    assert_eq!((rt.expansion, rt.track_row), (Expansion::Shadowbringers, 660));
    let ug = scene.resolve(input, prefs, Zone::Underground);
    assert_eq!((ug.expansion, ug.track_row), (Expansion::Shadowbringers, 674));

    // Cave inherits previous surface region's expansion for Bosses (e.g. Caelid -> 4.0 boss 470)
    let mut cave_scene = Scene::default();
    let _ = cave_scene.resolve(input, prefs, Zone::Caelid);
    let mut cave_boss = active();
    cave_boss.snapshot.block = Some(BlockId::from_parts(31, 6, 0, 0));
    let explore_cave = cave_scene.resolve(cave_boss, prefs, Zone::Cave);
    assert_eq!((explore_cave.expansion, explore_cave.track_row), (Expansion::Stormblood, 690));
    cave_boss.snapshot.boss_active = true;
    cave_boss.snapshot.bosses[0] = BossMusicTag {
        fmg_id: 904_260_300,
        name_key: 9,
        hp: 800,
        hp_max: 800,
    };
    let boss_cave = cave_scene.resolve(cave_boss, prefs, Zone::Cave);
    assert_eq!((boss_cave.expansion, boss_cave.track_row), (Expansion::Stormblood, 470));

    // Cold cave without prior surface falls back to Shadowbringers (5.0)
    let mut cold_cave = Scene::default();
    let cold_sel = cold_cave.resolve(cave_boss, prefs, Zone::Cave);
    assert_eq!((cold_sel.expansion, cold_sel.track_row), (Expansion::Shadowbringers, 695));
}

#[test]
fn mainline_boss_exclusives_override_region_and_guard_explicit_phase_two() {
    let prefs = BgmPreferences {
        theme: Theme::ExpansionChronicle,
        ..BgmPreferences::default()
    };

    // Single-track exclusives: Godrick, Morgott, Fortissax (Pandæmonium), Astel (Alexander)
    for (zone, fmg_id, expected_row, label) in [
        (Zone::Limgrave, 904_750_000, 150, "接肢葛瑞克"),
        (Zone::Altus, 902_130_002, 385, "恶兆王蒙葛特"),
        (Zone::Altus, 902_130_003, 385, "恶兆王蒙葛特"),
        (Zone::Underground, 904_510_000, 976, "死龙弗尔桑克斯"),
        (Zone::Underground, 904_620_001, 324, "黑暗弃子艾丝缇"),
    ] {
        let mut scene = Scene::default();
        let mut input = active();
        input.snapshot.boss_active = true;
        input.snapshot.bosses[0] = BossMusicTag {
            fmg_id,
            name_key: 10,
            hp: 900,
            hp_max: 1000,
        };
        let p1 = scene.resolve(input, prefs, zone);
        assert_eq!((p1.track_row, p1.exclusive_boss), (expected_row, Some(label)));
        input.snapshot.bosses[0].hp = 400;
        let p2 = scene.resolve(input, prefs, zone);
        assert_eq!((p2.track_row, p2.exclusive_boss), (expected_row, Some(label)));
    }

    // Single-ID two-track exclusives: switch at <= 55% HP and latch through healing
    for (zone, fmg_id, p1_row, p2_row, label) in [
        (Zone::Caelid, 904_730_000, 468, 469, "碎星拉塔恩"),
        (Zone::Underground, 904_800_000, 886, 937, "鲜血君王蒙格"),
        (Zone::Mountaintops, 904_520_000, 926, 925, "龙王普拉顿桑克斯"),
    ] {
        let mut scene = Scene::default();
        let mut input = active();
        input.snapshot.boss_active = true;
        input.snapshot.bosses[0] = BossMusicTag {
            fmg_id,
            name_key: 20,
            hp: 600,
            hp_max: 1000,
        };
        let p1 = scene.resolve(input, prefs, zone);
        assert_eq!((p1.state, p1.track_row, p1.exclusive_boss), (State::Boss1, p1_row, Some(label)));
        input.snapshot.bosses[0].hp = 550;
        let p2 = scene.resolve(input, prefs, zone);
        assert_eq!((p2.state, p2.track_row), (State::Boss2, p2_row));
        input.snapshot.bosses[0].hp = 900;
        let latched = scene.resolve(input, prefs, zone);
        assert_eq!((latched.state, latched.track_row), (State::Boss2, p2_row));
    }

    // Explicit two-phase mainline exclusives: MUST NOT flip at <= 55% HP in P1; MUST flip on P2 ID
    let explicit_exclusives = [
        (Zone::Liurnia, 902_030_000, 902_030_001, 684, 717, "满月女王蕾娜菈"),
        (Zone::Mountaintops, 902_120_000, 902_120_001, 383, 384, "玛莲妮亚"),
        (Zone::Altus, 904_720_000, 904_720_001, 365, 366, "葛孚雷与荷莱·露"),
        (Zone::Altus, 902_190_000, 902_200_000, 872, 873, "拉达冈与艾尔登之兽"),
        (Zone::Shadow, 905_220_000, 905_220_001, 20072, 20073, "约定之王拉塔恩"),
        (Zone::Altus, 904_710_000, 904_710_001, 940, 939, "亵渎君王拉卡德"),
        (Zone::Mountaintops, 902_110_000, 902_110_001, 975, 977, "黑剑玛利喀斯"),
    ];
    for (zone, p1_id, p2_id, p1_row, p2_row, label) in explicit_exclusives {
        assert!(has_explicit_phase_two(p1_id), "P1 {p1_id} must guard early HP switch");
        assert!(explicit_phase_two(p2_id), "P2 {p2_id} must trigger explicit phase two");
        let mut scene = Scene::default();
        let mut input = active();
        input.snapshot.boss_active = true;
        input.snapshot.bosses[0] = BossMusicTag {
            fmg_id: p1_id,
            name_key: 100,
            hp: 1000,
            hp_max: 1000,
        };
        let s1 = scene.resolve(input, prefs, zone);
        assert_eq!((s1.state, s1.track_row, s1.exclusive_boss), (State::Boss1, p1_row, Some(label)));

        // Drop HP to 10% in P1 -> MUST stay Boss1 and P1 track!
        input.snapshot.bosses[0].hp = 100;
        let low_hp = scene.resolve(input, prefs, zone);
        assert_eq!(
            (low_hp.state, low_hp.track_row),
            (State::Boss1, p1_row),
            "{label} switched prematurely at 10% P1 HP"
        );

        // Simulate cutscene drop before P2, then spawn P2 ID at full HP
        input.snapshot.boss_active = false;
        let _ = scene.resolve(input, prefs, zone);
        input.snapshot.boss_active = true;
        input.snapshot.bosses[0] = BossMusicTag {
            fmg_id: p2_id,
            name_key: 200,
            hp: 1000,
            hp_max: 1000,
        };
        let s2 = scene.resolve(input, prefs, zone);
        assert_eq!((s2.state, s2.track_row, s2.exclusive_boss), (State::Boss2, p2_row, Some(label)));
    }
}

#[test]
fn non_exclusive_explicit_phase_two_bosses_never_flip_early_on_hp() {
    let prefs = BgmPreferences {
        theme: Theme::ClassicMix,
        ..BgmPreferences::default()
    };
    let explicit_pairs = [
        (902_110_000, 902_110_001), // Beast Clergyman -> Maliketh
        (904_710_000, 904_710_001), // God-Devouring Serpent -> Rykard
        (905_130_000, 905_130_001), // Messmer -> Base Serpent Messmer
        (905_230_000, 905_230_001), // Scadutree Avatar P1 -> P2
    ];
    for (p1_id, p2_id) in explicit_pairs {
        let mut scene = Scene::default();
        let mut input = active();
        input.snapshot.boss_active = true;
        input.snapshot.bosses[0] = BossMusicTag {
            fmg_id: p1_id,
            name_key: 11,
            hp: 200,
            hp_max: 1000,
        };
        assert_eq!(scene.select(input, prefs, Zone::Altus), (State::Boss1, Some(Cue::Remembrance)));
        input.snapshot.bosses[0] = BossMusicTag {
            fmg_id: p2_id,
            name_key: 22,
            hp: 1000,
            hp_max: 1000,
        };
        assert_eq!(scene.select(input, prefs, Zone::Altus), (State::Boss2, Some(Cue::Climax)));
    }

    // Single-ID Mohg still latches Climax at <= 55% HP and holds through healing & defeat banner
    let mut scene = Scene::default();
    let mut input = active();
    input.snapshot.boss_active = true;
    input.snapshot.bosses[0] = BossMusicTag {
        fmg_id: 904_800_000,
        name_key: 42,
        hp: 600,
        hp_max: 1000,
    };
    assert_eq!(scene.select(input, prefs, Zone::Underground), (State::Boss1, Some(Cue::Remembrance)));
    input.snapshot.bosses[0].hp = 550;
    assert_eq!(scene.select(input, prefs, Zone::Underground), (State::Boss2, Some(Cue::Climax)));
    input.snapshot.bosses[0].hp = 1000;
    assert_eq!(scene.select(input, prefs, Zone::Underground), (State::Boss2, Some(Cue::Climax)));
    input.snapshot.banner = 1;
    assert_eq!(scene.select(input, prefs, Zone::Underground), (State::Silence, None));
    input.snapshot.banner = 0;
    input.snapshot.boss_active = false;
    for _ in 0..21 {
        scene.select(input, prefs, Zone::Underground);
    }
    assert_eq!(scene.select(input, prefs, Zone::Underground), (State::Explore, Some(Cue::Underground)));
}

#[test]
fn boss_name_transition_and_combat_hysteresis_respect_priority() {
    let mut scene = Scene::default();
    let prefs = BgmPreferences {
        overworld_combat: true,
        ..BgmPreferences::default()
    };
    let mut input = active();
    input.combat_evidence = true;
    let mut select = |input| scene.select(input, prefs, Zone::Limgrave);
    let mut dungeon = input;
    dungeon.snapshot.block = Some(BlockId::from_parts(21, 0, 0, 0));
    for _ in 0..8 {
        assert_eq!(select(dungeon).0, State::Explore);
    }
    for _ in 0..4 {
        assert_eq!(select(input).0, State::Explore);
    }
    assert_eq!(select(input).0, State::Combat);
    input.combat_evidence = false;
    for _ in 0..60 {
        assert_eq!(select(input).0, State::Combat);
    }
    for _ in 0..11 {
        select(input);
    }
    assert_eq!(select(input).0, State::Explore);

    input.snapshot.boss_active = true;
    input.snapshot.bosses[0] = BossMusicTag {
        fmg_id: 0,
        name_key: 42,
        hp: 1000,
        hp_max: 1000,
    };
    assert_eq!(select(input).0, State::Boss1);
    input.snapshot.bosses[0].name_key = 100;
    assert_eq!(select(input).0, State::Boss2);
    input.snapshot.banner = 42;
    assert_eq!(select(input), (State::Silence, None));
}

#[test]
fn menu_debounce_holds_brief_flicker_and_suppresses_subsecond_popup_stutter() {
    let prefs = BgmPreferences {
        overworld_combat: true,
        ..BgmPreferences::default()
    };
    let mut scene = Scene::default();
    let mut input = active();
    input.combat_evidence = true;
    for _ in 0..5 {
        let _ = scene.resolve(input, prefs, Zone::Limgrave);
    }
    let combat = scene.resolve(input, prefs, Zone::Limgrave);
    assert_eq!((combat.state, combat.track_row), (State::Combat, 33));

    // Brief non-popup menu flicker (< 1.2s) holds Combat without resetting combat timer
    input.combat_evidence = false;
    input.menu_open = true;
    for _ in 0..5 {
        let held = scene.resolve(input, prefs, Zone::Limgrave);
        assert_eq!((held.state, held.track_row), (State::Combat, 33));
    }
    input.menu_open = false;
    let resumed = scene.resolve(input, prefs, Zone::Limgrave);
    assert_eq!((resumed.state, resumed.track_row), (State::Combat, 33));

    // Sustained non-popup menu (>= 1.2s) cleanly releases to Silence
    input.menu_open = true;
    for _ in 0..11 {
        assert_eq!(scene.resolve(input, prefs, Zone::Limgrave).state, State::Combat);
    }
    assert_eq!(scene.resolve(input, prefs, Zone::Limgrave).state, State::Silence);

    // Rapid popup open/close cycling (< 0.8s gap) must NOT burst Explore music
    input.menu_open = false;
    input.popup_open = false;
    for _ in 0..4 {
        assert_eq!(scene.resolve(input, prefs, Zone::Limgrave).state, State::Silence);
    }
    input.menu_open = true;
    input.popup_open = true;
    assert_eq!(scene.resolve(input, prefs, Zone::Limgrave).state, State::Silence);

    // Stay closed >= 0.8s -> smoothly resumes Explore
    input.menu_open = false;
    input.popup_open = false;
    for _ in 0..7 {
        assert_eq!(scene.resolve(input, prefs, Zone::Limgrave).state, State::Silence);
    }
    let after = scene.resolve(input, prefs, Zone::Limgrave);
    assert_eq!((after.state, after.track_row), (State::Explore, 110));

    // Active playback + popup_open immediately suspends and releases VolumeLease in same step
    let volume = MockVolume(Cell::new(7));
    let mut lease = VolumeLease::default();
    let mut lease_prefs = prefs;
    assert!(!lease.update(&volume, &mut lease_prefs, prefs, true));
    let saved = lease_prefs;
    assert!(lease.update(&volume, &mut lease_prefs, saved, true));
    assert_eq!(volume.read(), Some(0));

    input.menu_open = true;
    input.popup_open = true;
    let popup_sel = scene.resolve(input, lease_prefs, Zone::Limgrave);
    assert_eq!(popup_sel.state, State::Silence);
    assert!(!lease.update(&volume, &mut lease_prefs, saved, popup_sel.track_row != 0));
    assert_eq!(volume.read(), Some(7));
    assert!(!lease_prefs.vanilla_music_volume_claimed);
}

#[test]
fn every_suspension_restores_the_lease_in_the_same_step() {
    let base = active();
    let enabled = BgmPreferences::default();
    let cases = [
        (DirectorInput { menu_open: true, ..base }, enabled),
        (DirectorInput { popup_open: true, menu_open: true, ..base }, enabled),
        (DirectorInput { loading_or_cutscene: true, ..base }, enabled),
        (DirectorInput { in_world: false, ..base }, enabled),
        (DirectorInput { hud_hidden: true, ..base }, enabled),
        (DirectorInput { is_ffxiv_job: false, ..base }, enabled),
        (
            DirectorInput {
                snapshot: MusicSnapshot { save_requested: true, ..base.snapshot },
                ..base
            },
            enabled,
        ),
        (
            DirectorInput {
                snapshot: MusicSnapshot { player_dead: true, ..base.snapshot },
                ..base
            },
            enabled,
        ),
        (base, BgmPreferences { enabled: false, ..enabled }),
    ];
    for (input, mut prefs) in cases {
        let volume = MockVolume(Cell::new(7));
        let mut lease = VolumeLease::default();
        assert!(!lease.update(&volume, &mut prefs, enabled, true));
        assert_eq!(volume.read(), Some(7), "takeover must await persisted backup");
        let saved = prefs;
        assert!(lease.update(&volume, &mut prefs, saved, true));
        assert_eq!(volume.read(), Some(0));

        // Even from an active scene, every hard suspension restores the lease immediately
        let mut scene = Scene::default();
        if !input.menu_open || input.popup_open {
            let _ = scene.select(base, prefs, Zone::Limgrave);
        }
        let (_, cue) = scene.select(input, prefs, Zone::Limgrave);
        assert!(!lease.update(&volume, &mut prefs, saved, cue.is_some()));
        assert_eq!(volume.read(), Some(7));
        assert!(!prefs.vanilla_music_volume_claimed);
    }
    let alternate = DirectorInput { is_ffxiv_job: false, ..base };
    assert!(alternate.can_take_over(BgmPreferences { keep_on_vanilla_weapon: true, ..enabled }));
}

#[test]
fn startup_recovers_crash_backup_without_changing_an_intentional_zero() {
    let volume = MockVolume(Cell::new(0));
    let mut prefs = BgmPreferences {
        vanilla_music_volume_backup: Some(8),
        ..BgmPreferences::default()
    };
    let mut lease = VolumeLease::default();
    let intentional = prefs;
    assert!(!lease.update(&volume, &mut prefs, intentional, false));
    assert_eq!(volume.read(), Some(0));

    prefs.vanilla_music_volume_claimed = true;
    lease.recover_pending = true;
    let crashed = prefs;
    assert!(!lease.update(&volume, &mut prefs, crashed, false));
    assert_eq!(volume.read(), Some(8));
    assert!(!prefs.vanilla_music_volume_claimed);
}

#[test]
fn hud_off_placidusax_resolves_dragonsong_p1_p2_and_clears_on_kill_or_unload() {
    use crate::game_state::{
        resolve_boss_music_tags, LiveBossHp, RawBossDisplaySlot, RawBossTagSlot,
    };

    let prefs = BgmPreferences {
        theme: Theme::ExpansionChronicle,
        ..BgmPreferences::default()
    };
    let boss_key = 0x1300_0001_u64;
    let displays = [
        RawBossDisplaySlot {
            fmg_id: 904_520_000,
            handle_key: Some(boss_key),
        },
        RawBossDisplaySlot::default(),
        RawBossDisplaySlot::default(),
    ];
    // GameSettings.hud_type == 0 zeroes boss_list_tag_data.is_visible every frame.
    let hud_off_tags = [
        RawBossTagSlot {
            is_visible: false,
            handle_key: Some(boss_key),
            name_key: 0,
            hp: 0,
            hp_max: 0,
        },
        RawBossTagSlot::default(),
        RawBossTagSlot::default(),
    ];

    let mut scene = Scene::default();
    let mut input = active();
    input.snapshot.block = Some(BlockId::from_parts(13, 0, 0, 0));
    input.snapshot.boss_active = true;

    // P1 full HP: Dragonsong's Reprise P6 (926)
    input.snapshot.bosses = resolve_boss_music_tags(displays, hud_off_tags, |key| {
        assert_eq!(key, boss_key);
        LiveBossHp::Alive {
            hp: 26_651,
            hp_max: 26_651,
        }
    });
    assert_eq!(input.snapshot.bosses[0].fmg_id, 904_520_000);
    assert_eq!(input.snapshot.bosses[0].hp, 26_651);
    let p1 = scene.resolve(input, prefs, Zone::Mountaintops);
    assert_eq!(
        (p1.state, p1.track_row, p1.exclusive_boss),
        (State::Boss1, 926, Some("龙王普拉顿桑克斯"))
    );

    // P2 <= 55% HP: Dragonsong's Reprise P7 (925 Heavensward)
    input.snapshot.bosses = resolve_boss_music_tags(displays, hud_off_tags, |_| {
        LiveBossHp::Alive {
            hp: 14_000,
            hp_max: 26_651,
        }
    });
    let p2 = scene.resolve(input, prefs, Zone::Mountaintops);
    assert_eq!(
        (p2.state, p2.track_row, p2.exclusive_boss),
        (State::Boss2, 925, Some("龙王普拉顿桑克斯"))
    );

    // Boss death (hp <= 0) or unloaded ChrIns must never report a stale living boss.
    let dead_tags = resolve_boss_music_tags(displays, hud_off_tags, |_| LiveBossHp::Dead);
    assert!(dead_tags.iter().all(|t| t.hp == 0 && t.hp_max == 0 && t.fmg_id == 0));
    let unloaded_tags = resolve_boss_music_tags(displays, hud_off_tags, |_| LiveBossHp::Unloaded);
    assert!(unloaded_tags.iter().all(|t| t.hp == 0 && t.hp_max == 0 && t.fmg_id == 0));

    // Sustained disengage / post-kill (>= 2.0s) returns cleanly to regional Explore track (855).
    input.snapshot.boss_active = false;
    input.snapshot.bosses = dead_tags;
    let mut after = Selection::default();
    for _ in 0..20 {
        after = scene.resolve(input, prefs, Zone::Mountaintops);
    }
    assert_eq!(
        (after.state, after.track_row, after.exclusive_boss),
        (State::Explore, 855, None)
    );

    // Fallback path when boss_health_displays is empty still honors visible tag slots.
    let visible_tags = [
        RawBossTagSlot {
            is_visible: true,
            handle_key: Some(boss_key),
            name_key: 0xDEAD_BEEF,
            hp: 900,
            hp_max: 1000,
        },
        RawBossTagSlot::default(),
        RawBossTagSlot::default(),
    ];
    let fallback = resolve_boss_music_tags([RawBossDisplaySlot::default(); 3], visible_tags, |_| {
        LiveBossHp::Alive {
            hp: 850,
            hp_max: 1000,
        }
    });
    assert_eq!(fallback[0].hp, 850);
    assert_eq!(fallback[0].hp_max, 1000);
    assert_eq!(fallback[0].name_key, 0xDEAD_BEEF);
}

#[test]
fn placidusax_p2_boss_dropout_debounce_holds_thundercloud_and_exits_on_timeout_or_death() {
    let prefs = BgmPreferences {
        theme: Theme::ExpansionChronicle,
        ..BgmPreferences::default()
    };
    let make_p2_scene = || {
        let mut scene = Scene::default();
        let mut input = active();
        input.snapshot.block = Some(BlockId::from_parts(13, 0, 0, 0));
        input.snapshot.boss_active = true;
        input.snapshot.bosses[0] = BossMusicTag {
            fmg_id: 904_520_000,
            name_key: 0x504C_4143,
            hp: 26_651,
            hp_max: 26_651,
        };
        let p1 = scene.resolve(input, prefs, Zone::Mountaintops);
        assert_eq!(
            (p1.state, p1.track_row, p1.exclusive_boss),
            (State::Boss1, 926, Some("龙王普拉顿桑克斯"))
        );
        input.snapshot.bosses[0].hp = 13_000;
        let p2 = scene.resolve(input, prefs, Zone::Mountaintops);
        assert_eq!(
            (p2.state, p2.track_row, p2.exclusive_boss),
            (State::Boss2, 925, Some("龙王普拉顿桑克斯"))
        );
        (scene, input)
    };

    // 1. Brief thundercloud vanish (0.5s -> 1.0s) must hold Boss2(925), and recovery must not reset to Boss1(926).
    let (mut scene, mut input) = make_p2_scene();
    input.snapshot.boss_active = false;
    input.snapshot.bosses = [BossMusicTag::default(); 3];
    for step in 1..=10 {
        let held = scene.resolve(input, prefs, Zone::Mountaintops);
        assert_eq!(
            (held.state, held.track_row, held.exclusive_boss),
            (State::Boss2, 925, Some("龙王普拉顿桑克斯")),
            "brief dropout at {:.1}s should hold Placidusax P2",
            step as f32 * 0.1
        );
    }
    // Re-emerge from thundercloud: stays Boss2(925) and resets debounce counter.
    input.snapshot.boss_active = true;
    input.snapshot.bosses[0] = BossMusicTag {
        fmg_id: 904_520_000,
        name_key: 0x504C_4143,
        hp: 16_000,
        hp_max: 26_651,
    };
    let resumed = scene.resolve(input, prefs, Zone::Mountaintops);
    assert_eq!(
        (resumed.state, resumed.track_row, resumed.exclusive_boss),
        (State::Boss2, 925, Some("龙王普拉顿桑克斯"))
    );

    // Second brief vanish (0.8s) still holds because recovery cleared elapsed time.
    input.snapshot.boss_active = false;
    input.snapshot.bosses = [BossMusicTag::default(); 3];
    for _ in 0..8 {
        let held = scene.resolve(input, prefs, Zone::Mountaintops);
        assert_eq!((held.state, held.track_row), (State::Boss2, 925));
    }

    // Sustained dropout (>= 2.0s total) cleanly exits to Mountaintops Explore (855).
    let mut after = Selection::default();
    for _ in 0..12 {
        after = scene.resolve(input, prefs, Zone::Mountaintops);
    }
    assert_eq!(
        (after.state, after.track_row, after.exclusive_boss),
        (State::Explore, 855, None)
    );

    // 2. Player death clears Boss2 immediately with no phantom hold after respawn.
    let (mut scene, mut input) = make_p2_scene();
    input.snapshot.boss_active = false;
    input.snapshot.player_dead = true;
    let dead = scene.resolve(input, prefs, Zone::Mountaintops);
    assert_eq!((dead.state, dead.track_row, dead.exclusive_boss), (State::Silence, 0, None));
    input.snapshot.player_dead = false;
    let respawn = scene.resolve(input, prefs, Zone::Mountaintops);
    assert_eq!(
        (respawn.state, respawn.track_row, respawn.exclusive_boss),
        (State::Explore, 855, None)
    );

    // 3. Zone switch or missing block clears Boss2 immediately without waiting for grace timeout.
    let (mut scene, mut input) = make_p2_scene();
    input.snapshot.boss_active = false;
    let changed_zone = scene.resolve(input, prefs, Zone::Roundtable);
    assert_eq!(
        (changed_zone.state, changed_zone.track_row, changed_zone.exclusive_boss),
        (State::Explore, 660, None)
    );

    let (mut scene, mut input) = make_p2_scene();
    input.snapshot.boss_active = false;
    input.snapshot.block = None;
    let unloaded = scene.resolve(input, prefs, Zone::Mountaintops);
    assert_eq!(
        (unloaded.state, unloaded.track_row, unloaded.exclusive_boss),
        (State::Explore, 855, None)
    );
}
