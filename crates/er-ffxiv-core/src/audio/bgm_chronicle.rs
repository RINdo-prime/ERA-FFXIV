//! Expansion Chronicle (2.0-7.0) regional BGM chains and mainline Boss exclusives.

use super::bgm_catalog::{track_with_gain, Cue, Track};

pub const GAIN_MIN: f32 = 0.72;
pub const GAIN_MAX: f32 = 1.35;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Expansion {
    #[default]
    Arr,
    Heavensward,
    Stormblood,
    Shadowbringers,
    Endwalker,
    Dawntrail,
}

impl Expansion {
    pub const ALL: [Self; 6] = [
        Self::Arr,
        Self::Heavensward,
        Self::Stormblood,
        Self::Shadowbringers,
        Self::Endwalker,
        Self::Dawntrail,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Arr => "2.0 重生之境",
            Self::Heavensward => "3.0 苍穹之禁城",
            Self::Stormblood => "4.0 红莲之狂潮",
            Self::Shadowbringers => "5.0 暗影之逆焰",
            Self::Endwalker => "6.0 晓月之终途",
            Self::Dawntrail => "7.0 黄金的遗产",
        }
    }

    pub const fn tracks(self) -> &'static ExpansionTracks {
        &EXPANSION_TRACKS[self as usize]
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ExpansionTracks {
    pub explore: Track,
    pub combat: Track,
    pub boss: Track,
    pub climax: Track,
}

#[derive(Clone, Copy, Debug)]
pub struct BossExclusive {
    pub boss_label: &'static str,
    pub phase1: Track,
    pub phase2: Option<Track>,
}

impl BossExclusive {
    pub const fn track(&self, phase_two: bool) -> &Track {
        if phase_two {
            match &self.phase2 {
                Some(track) => track,
                None => &self.phase1,
            }
        } else {
            &self.phase1
        }
    }
}

pub const ROUNDTABLE_TRACK: Track =
    track_with_gain(660, "music/ex3/BGM_EX3_Town_C_Night.scd", "智慧不眠", 1.35);
pub const UNDERGROUND_TRACK: Track =
    track_with_gain(674, "music/ex3/BGM_EX3_Field_Tem_Night.scd", "幽冥水底", 1.35);
pub const CAVE_TRACK: Track =
    track_with_gain(690, "music/ex3/BGM_EX3_Dan_D04.scd", "幽深", 1.35);

// RMS-equalized static gains derived from `backups/W12d-BGM-audit/preview-check.log`
// targeting ~0.18 RMS, safely clamped to [0.72, 1.35] to prevent clipping.
#[rustfmt::skip]
pub const EXPANSION_TRACKS: [ExpansionTracks; 6] = [
    // 2.0 ARR -> Limgrave / Unknown
    ExpansionTracks {
        explore: track_with_gain(110, "music/ffxiv/BGM_Field_Lim_07.scd", "海风飘香", 1.35),
        combat: track_with_gain(33, "music/ffxiv/BGM_Battle_Lim_01.scd", "拉诺西亚野外战", 0.72),
        boss: track_with_gain(36, "music/ffxiv/BGM_Boss_01.scd", "天降之力", 0.82),
        climax: track_with_gain(150, "music/ffxiv/BGM_Con_Altima.scd", "究极神兵", 1.35),
    },
    // 3.0 Heavensward -> Altus / Leyndell
    ExpansionTracks {
        explore: track_with_gain(275, "music/ex1/BGM_EX1_Town_Ish01_Day.scd", "位高责重", 1.35),
        combat: track_with_gain(343, "music/ex1/BGM_EX1_Sorashima_Battle.scd", "宝石", 0.72),
        boss: track_with_gain(385, "music/ex1/BGM_EX1_Boss04.scd", "向胜利冲锋", 0.72),
        climax: track_with_gain(383, "music/ex1/BGM_EX1_Ban_Nidhogg_02.scd", "邪龙急袭", 0.72),
    },
    // 4.0 Stormblood -> Caelid
    ExpansionTracks {
        explore: track_with_gain(454, "music/ex2/BGM_EX2_Field_A_Day.scd", "沉没于天际", 1.35),
        combat: track_with_gain(441, "music/ex2/BGM_EX2_Field_G_Battle.scd", "边境乱战", 0.72),
        boss: track_with_gain(470, "music/ex2/BGM_EX2_Boss_Battle_01.scd", "呐喊", 0.82),
        climax: track_with_gain(468, "music/ex2/BGM_EX2_Ban_03_1.scd", "神龙见首", 1.35),
    },
    // 5.0 Shadowbringers -> Liurnia / Raya Lucaria (also fallback for Hub/Underground/Cave)
    ExpansionTracks {
        explore: track_with_gain(664, "music/ex3/BGM_EX3_Field_Lak_Night.scd", "不变与变化", 1.35),
        combat: track_with_gain(677, "music/ex3/BGM_EX3_Field_Lak_Battle.scd", "对峙", 0.77),
        boss: track_with_gain(695, "music/ex3/BGM_EX3_Boss_Battle01.scd", "贪欲", 0.78),
        climax: track_with_gain(684, "music/ex3/BGM_EX3_Ban_02.scd", "精神错乱", 1.24),
    },
    // 6.0 Endwalker -> Mountaintops / Haligtree
    ExpansionTracks {
        explore: track_with_gain(855, "music/ex4/BGM_EX4_Field_Gar_Day.scd", "白雪与黑铁", 1.23),
        combat: track_with_gain(865, "music/ex4/BGM_EX4_Field_Lab_Battle.scd", "搏战", 1.24),
        boss: track_with_gain(882, "music/ex4/BGM_EX4_Boss_Battle01.scd", "锋芒", 0.85),
        climax: track_with_gain(883, "music/ex4/BGM_EX4_Boss_Battle02.scd", "终局", 0.72),
    },
    // 7.0 Dawntrail -> Realm of Shadow
    ExpansionTracks {
        explore: track_with_gain(20058, "music/ex5/BGM_EX5_Field_Liv_Day01.scd", "久远的记忆", 1.18),
        combat: track_with_gain(20065, "music/ex5/BGM_EX5_Field_Urq_Battle.scd", "心潮澎湃", 0.99),
        boss: track_with_gain(20085, "music/ex5/BGM_EX5_Boss_Battle02.scd", "开路先锋", 0.72),
        climax: track_with_gain(20072, "music/ex5/BGM_EX5_Ban_01.scd", "天灾", 0.72),
    },
];

// Mainline Boss exclusives verified against local ER 1.16 NpcName / NpcName_dlc01 FMG IDs.
pub const GODRICK_EXCLUSIVE: BossExclusive = BossExclusive {
    boss_label: "接肢葛瑞克",
    phase1: track_with_gain(150, "music/ffxiv/BGM_Con_Altima.scd", "究极神兵", 1.35),
    phase2: None,
};
pub const RENNALA_EXCLUSIVE: BossExclusive = BossExclusive {
    boss_label: "满月女王蕾娜菈",
    phase1: track_with_gain(684, "music/ex3/BGM_EX3_Ban_02.scd", "精神错乱", 1.24),
    phase2: Some(track_with_gain(717, "music/ex3/BGM_EX3_Raid_04.scd", "耀眼浪苍", 1.34)),
};
pub const STARSCOURGE_RADAHN_EXCLUSIVE: BossExclusive = BossExclusive {
    boss_label: "碎星拉塔恩",
    phase1: track_with_gain(468, "music/ex2/BGM_EX2_Ban_03_1.scd", "神龙见首", 1.35),
    phase2: Some(track_with_gain(469, "music/ex2/BGM_EX2_Ban_03_2.scd", "神龙见尾", 0.72)),
};
pub const MORGOTT_EXCLUSIVE: BossExclusive = BossExclusive {
    boss_label: "恶兆王蒙葛特",
    phase1: track_with_gain(385, "music/ex1/BGM_EX1_Boss04.scd", "向胜利冲锋", 0.72),
    phase2: None,
};
pub const MALENIA_EXCLUSIVE: BossExclusive = BossExclusive {
    boss_label: "玛莲妮亚",
    phase1: track_with_gain(383, "music/ex1/BGM_EX1_Ban_Nidhogg_02.scd", "邪龙急袭", 0.72),
    phase2: Some(track_with_gain(384, "music/ex1/BGM_EX1_Ban_Nidhogg_03.scd", "绝命怒嚎", 0.80)),
};
pub const GODFREY_EXCLUSIVE: BossExclusive = BossExclusive {
    boss_label: "葛孚雷与荷莱·露",
    phase1: track_with_gain(365, "music/ex1/BGM_EX1_Ban_Sephiroth01.scd", "死斗 ～苍穹～", 0.72),
    phase2: Some(track_with_gain(366, "music/ex1/BGM_EX1_Ban_Sephiroth02.scd", "魔神", 0.77)),
};
pub const RADAGON_EXCLUSIVE: BossExclusive = BossExclusive {
    boss_label: "拉达冈与艾尔登之兽",
    phase1: track_with_gain(872, "music/ex4/BGM_EX4_Ban_04.scd", "终结之战", 0.72),
    phase2: Some(track_with_gain(873, "music/ex4/BGM_EX4_Ban_05.scd", "情感所影响的力量", 1.05)),
};
pub const PROMISED_CONSORT_EXCLUSIVE: BossExclusive = BossExclusive {
    boss_label: "约定之王拉塔恩",
    phase1: track_with_gain(20072, "music/ex5/BGM_EX5_Ban_01.scd", "天灾", 0.72),
    phase2: Some(track_with_gain(20073, "music/ex5/BGM_EX5_Ban_02.scd", "存在的理由", 0.73)),
};
// Pandæmonium (6.x), Alexander (3.x) & Dragonsong's Reprise (6.11 / 3.0) exclusives for remaining base-game Remembrance bosses.
pub const MOHG_EXCLUSIVE: BossExclusive = BossExclusive {
    boss_label: "鲜血君王蒙格",
    phase1: track_with_gain(886, "music/ex4/BGM_EX4_Raid_03.scd", "此处有狮", 1.34),
    phase2: Some(track_with_gain(937, "music/ex4/BGM_EX4_Raid_04.scd", "无声尖叫", 1.08)),
};
pub const RYKARD_EXCLUSIVE: BossExclusive = BossExclusive {
    boss_label: "亵渎君王拉卡德",
    phase1: track_with_gain(940, "music/ex4/BGM_EX4_Raid_07.scd", "相白质黑", 1.35),
    phase2: Some(track_with_gain(939, "music/ex4/BGM_EX4_Raid_06.scd", "其火尚存", 1.09)),
};
pub const MALIKETH_EXCLUSIVE: BossExclusive = BossExclusive {
    boss_label: "黑剑玛利喀斯",
    phase1: track_with_gain(975, "music/ex4/BGM_EX4_Raid_08.scd", "疲惫不堪", 0.97),
    phase2: Some(track_with_gain(977, "music/ex4/BGM_EX4_Raid_10.scd", "不倦之人雅典娜", 1.04)),
};
pub const FORTISSAX_EXCLUSIVE: BossExclusive = BossExclusive {
    boss_label: "死龙弗尔桑克斯",
    phase1: track_with_gain(976, "music/ex4/BGM_EX4_Raid_09.scd", "转瞬即逝", 1.18),
    phase2: None,
};
// 3.0 Dragonsong / 6.11 Dragonsong's Reprise (DSR) P6 Double Dragons -> P7 Dragon-King Thordan symphony chain.
pub const PLACIDUSAX_EXCLUSIVE: BossExclusive = BossExclusive {
    boss_label: "龙王普拉顿桑克斯",
    phase1: track_with_gain(926, "music/ex4/BGM_EX4_Ban_Nidhogg_01.scd", "千年龙诗", 1.35),
    phase2: Some(track_with_gain(925, "music/ex4/BGM_EX4_Event_27.scd", "飞向苍穹", 1.15)),
};
pub const ASTEL_EXCLUSIVE: BossExclusive = BossExclusive {
    boss_label: "黑暗弃子艾丝缇",
    phase1: track_with_gain(324, "music/ex1/BGM_EX1_Alex02.scd", "轨迹", 1.15),
    phase2: None,
};

pub const MAINLINE_BOSSES: [&BossExclusive; 14] = [
    &GODRICK_EXCLUSIVE,
    &RENNALA_EXCLUSIVE,
    &STARSCOURGE_RADAHN_EXCLUSIVE,
    &MORGOTT_EXCLUSIVE,
    &MALENIA_EXCLUSIVE,
    &GODFREY_EXCLUSIVE,
    &RADAGON_EXCLUSIVE,
    &PROMISED_CONSORT_EXCLUSIVE,
    &MOHG_EXCLUSIVE,
    &RYKARD_EXCLUSIVE,
    &MALIKETH_EXCLUSIVE,
    &FORTISSAX_EXCLUSIVE,
    &PLACIDUSAX_EXCLUSIVE,
    &ASTEL_EXCLUSIVE,
];

/// Map an Elden Ring 1.16 `NpcName` / `NpcName_dlc01` Boss FMG text ID to its exclusive soundtrack.
pub const fn boss_exclusive(fmg_id: i32) -> Option<&'static BossExclusive> {
    match fmg_id {
        904_750_000 => Some(&GODRICK_EXCLUSIVE),
        902_030_000 | 902_030_001 => Some(&RENNALA_EXCLUSIVE),
        904_730_000 => Some(&STARSCOURGE_RADAHN_EXCLUSIVE),
        902_130_002 | 902_130_003 => Some(&MORGOTT_EXCLUSIVE),
        902_120_000 | 902_120_001 => Some(&MALENIA_EXCLUSIVE),
        904_720_000 | 904_720_001 => Some(&GODFREY_EXCLUSIVE),
        902_190_000 | 902_200_000 => Some(&RADAGON_EXCLUSIVE),
        905_220_000 | 905_220_001 => Some(&PROMISED_CONSORT_EXCLUSIVE),
        904_800_000 => Some(&MOHG_EXCLUSIVE),
        904_710_000 | 904_710_001 => Some(&RYKARD_EXCLUSIVE),
        902_110_000 | 902_110_001 => Some(&MALIKETH_EXCLUSIVE),
        904_510_000 => Some(&FORTISSAX_EXCLUSIVE),
        904_520_000 => Some(&PLACIDUSAX_EXCLUSIVE),
        904_620_001 => Some(&ASTEL_EXCLUSIVE),
        _ => None,
    }
}

pub fn resolve_chronicle_track(
    cue: Cue,
    expansion: Expansion,
    exclusive: Option<&'static BossExclusive>,
    phase_two: bool,
) -> (&'static Track, Option<&'static str>) {
    if matches!(cue, Cue::Boss | Cue::Remembrance | Cue::Climax) {
        if let Some(boss) = exclusive {
            return (boss.track(phase_two), Some(boss.boss_label));
        }
    }
    let track = match cue {
        Cue::Roundtable => &ROUNDTABLE_TRACK,
        Cue::Limgrave => &EXPANSION_TRACKS[Expansion::Arr as usize].explore,
        Cue::Liurnia => &EXPANSION_TRACKS[Expansion::Shadowbringers as usize].explore,
        Cue::Caelid => &EXPANSION_TRACKS[Expansion::Stormblood as usize].explore,
        Cue::Altus => &EXPANSION_TRACKS[Expansion::Heavensward as usize].explore,
        Cue::Mountaintops => &EXPANSION_TRACKS[Expansion::Endwalker as usize].explore,
        Cue::Underground => &UNDERGROUND_TRACK,
        Cue::Shadow => &EXPANSION_TRACKS[Expansion::Dawntrail as usize].explore,
        Cue::Cave => &CAVE_TRACK,
        Cue::Combat => &EXPANSION_TRACKS[expansion as usize].combat,
        Cue::Boss => &EXPANSION_TRACKS[expansion as usize].boss,
        Cue::Remembrance | Cue::Climax => &EXPANSION_TRACKS[expansion as usize].climax,
    };
    (track, None)
}

pub fn all_chronicle_tracks() -> impl Iterator<Item = &'static Track> {
    let hubs = [&ROUNDTABLE_TRACK, &UNDERGROUND_TRACK, &CAVE_TRACK].into_iter();
    let expansions = EXPANSION_TRACKS
        .iter()
        .flat_map(|set| [&set.explore, &set.combat, &set.boss, &set.climax]);
    let bosses = MAINLINE_BOSSES
        .iter()
        .flat_map(|boss| std::iter::once(&boss.phase1).chain(boss.phase2.iter()));
    hubs.chain(expansions).chain(bosses)
}
