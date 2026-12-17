//! Local BGM.exd playback paths. Where an Orchestrion title could be matched, use it;
//! otherwise show the localized location or cue name.

use super::bgm_chronicle::{
    all_chronicle_tracks, CAVE_TRACK, EXPANSION_TRACKS, ROUNDTABLE_TRACK, UNDERGROUND_TRACK,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Theme {
    #[default]
    ExpansionChronicle,
    ClassicMix,
    Shadowbringers,
    Endwalker,
    Dawntrail,
}

impl Theme {
    pub const ALL: [Self; 5] = [
        Self::ExpansionChronicle,
        Self::ClassicMix,
        Self::Shadowbringers,
        Self::Endwalker,
        Self::Dawntrail,
    ];
    pub const LABELS: [&'static str; 5] = [
        "资料片纪行",
        "精选混搭",
        "暗影之逆焰",
        "晓月之终途",
        "黄金的遗产",
    ];

    pub fn key(self) -> &'static str {
        [
            "ExpansionChronicle",
            "ClassicMix",
            "Shadowbringers",
            "Endwalker",
            "Dawntrail",
        ][self as usize]
    }

    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|theme| theme.key() == key.trim_matches('"'))
    }

    pub fn track(self, cue: Cue) -> &'static Track {
        &THEMES[self as usize][cue as usize]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cue {
    Roundtable,
    Limgrave,
    Liurnia,
    Caelid,
    Altus,
    Mountaintops,
    Underground,
    Shadow,
    Cave,
    Combat,
    Boss,
    Remembrance,
    Climax,
}

#[derive(Clone, Copy, Debug)]
pub struct Track {
    pub row: u32,
    pub path: &'static str,
    pub title: &'static str,
    pub gain: f32,
}

pub fn all_tracks() -> impl Iterator<Item = &'static Track> {
    all_chronicle_tracks().chain(THEMES.iter().flatten())
}

pub fn track_by_row(row: u32) -> Option<&'static Track> {
    all_tracks().find(|track| track.row == row)
}

pub(crate) const fn track_with_gain(
    row: u32,
    path: &'static str,
    title: &'static str,
    gain: f32,
) -> Track {
    Track {
        row,
        path,
        title,
        gain,
    }
}

const fn track(row: u32, path: &'static str, title: &'static str) -> Track {
    track_with_gain(row, path, title, 1.0)
}

#[rustfmt::skip]
const THEMES: [[Track; 13]; 5] = [
    // 0: ExpansionChronicle (default cue fallback table; full per-zone combat/boss/exclusive routing lives in bgm_chronicle)
    [
        ROUNDTABLE_TRACK,
        EXPANSION_TRACKS[0].explore,
        EXPANSION_TRACKS[3].explore,
        EXPANSION_TRACKS[2].explore,
        EXPANSION_TRACKS[1].explore,
        EXPANSION_TRACKS[4].explore,
        UNDERGROUND_TRACK,
        EXPANSION_TRACKS[5].explore,
        CAVE_TRACK,
        EXPANSION_TRACKS[0].combat,
        EXPANSION_TRACKS[0].boss,
        EXPANSION_TRACKS[0].climax,
        EXPANSION_TRACKS[0].climax,
    ],
    // 1: ClassicMix
    [
        track_with_gain(660, "music/ex3/BGM_EX3_Town_C_Night.scd", "智慧不眠", 1.35),
        track_with_gain(663, "music/ex3/BGM_EX3_Field_Lak_Day.scd", "始源湖", 0.87),
        track(859, "music/ex4/BGM_EX4_Field_Elp_Night.scd", "远古的星空"),
        track(668, "music/ex3/BGM_EX3_Field_Ama_Night.scd", "鲜血沙漠"),
        track_with_gain(275, "music/ex1/BGM_EX1_Town_Ish01_Day.scd", "位高责重", 1.35),
        track_with_gain(855, "music/ex4/BGM_EX4_Field_Gar_Day.scd", "白雪与黑铁", 1.23),
        track_with_gain(674, "music/ex3/BGM_EX3_Field_Tem_Night.scd", "幽冥水底", 1.35),
        track(861, "music/ex4/BGM_EX4_Field_Ult_Day02.scd", "近在天边（伴奏曲）"),
        track(692, "music/ex3/BGM_EX3_Dan_D06.scd", "末日时刻"),
        track_with_gain(677, "music/ex3/BGM_EX3_Field_Lak_Battle.scd", "对峙", 0.77),
        track_with_gain(36, "music/ffxiv/BGM_Boss_01.scd", "天降之力", 0.82),
        track_with_gain(768, "music/ex3/BGM_EX3_Ban_11.scd", "末路尽头", 1.35),
        track_with_gain(873, "music/ex4/BGM_EX4_Ban_05.scd", "情感所影响的力量", 1.05),
    ],
    // 2: Shadowbringers
    [
        track(659, "music/ex3/BGM_EX3_Town_C_Day.scd", "照耀世界之暗"),
        track_with_gain(663, "music/ex3/BGM_EX3_Field_Lak_Day.scd", "始源湖", 0.87),
        track_with_gain(674, "music/ex3/BGM_EX3_Field_Tem_Night.scd", "幽冥水底", 1.35),
        track(667, "music/ex3/BGM_EX3_Field_Ama_Day.scd", "琥珀沙漠"),
        track(661, "music/ex3/BGM_EX3_Town_Y_Day.scd", "耽溺"),
        track(666, "music/ex3/BGM_EX3_Field_Kor_Night.scd", "珂露西亚岛·夜"),
        track(696, "music/ex3/BGM_EX3_Raid_01.scd", "蓝色原野 ～暗影～"),
        track(676, "music/ex3/BGM_EX3_Field_Safe_02.scd", "一言难尽的悲哀"),
        track(687, "music/ex3/BGM_EX3_Dan_D01.scd", "烈火与利剑"),
        track(697, "music/ex3/BGM_EX3_Raid_02.scd", "力战前行 ～暗影～"),
        track_with_gain(695, "music/ex3/BGM_EX3_Boss_Battle01.scd", "贪欲", 0.78),
        track_with_gain(684, "music/ex3/BGM_EX3_Ban_02.scd", "精神错乱", 1.24),
        track(698, "music/ex3/BGM_EX3_Raid_03.scd", "地裂"),
    ],
    // 3: Endwalker
    [
        track(846, "music/ex4/BGM_EX4_Town_O_Night.scd", "智慧的海螺"),
        track_with_gain(855, "music/ex4/BGM_EX4_Field_Gar_Day.scd", "白雪与黑铁", 1.23),
        track(859, "music/ex4/BGM_EX4_Field_Elp_Night.scd", "远古的星空"),
        track(852, "music/ex4/BGM_EX4_Field_Lab_Night.scd", "迷津·夜"),
        track(848, "music/ex4/BGM_EX4_Town_R_Day.scd", "多彩之都"),
        track(857, "music/ex4/BGM_EX4_Field_Mar_Day.scd", "一小步"),
        track(861, "music/ex4/BGM_EX4_Field_Ult_Day02.scd", "近在天边（伴奏曲）"),
        track(860, "music/ex4/BGM_EX4_Field_Ult_Day01.scd", "天边回响"),
        track(874, "music/ex4/BGM_EX4_Dan_D02.scd", "佐特塔 ～晓月～"),
        track_with_gain(865, "music/ex4/BGM_EX4_Field_Lab_Battle.scd", "搏战", 1.24),
        track_with_gain(882, "music/ex4/BGM_EX4_Boss_Battle01.scd", "锋芒", 0.85),
        track_with_gain(883, "music/ex4/BGM_EX4_Boss_Battle02.scd", "终局", 0.72),
        track_with_gain(872, "music/ex4/BGM_EX4_Ban_04.scd", "终结之战", 0.72),
    ],
    // 4: Dawntrail
    [
        track(20046, "music/ex5/BGM_EX5_Town_T_Night.scd", "图莱尤拉·夜"),
        track(20048, "music/ex5/BGM_EX5_Field_Urq_Day.scd", "奥阔帕恰山·昼"),
        track(20078, "music/ex5/BGM_EX5_Dan_D03.scd", "树海深处之梦"),
        track(20054, "music/ex5/BGM_EX5_Field_Sha_Day.scd", "夏劳尼荒野·昼"),
        track(20045, "music/ex5/BGM_EX5_Town_T_Day.scd", "金曦之民"),
        track(20053, "music/ex5/BGM_EX5_Field_Yak_Night.scd", "亚克特尔树海·夜"),
        track_with_gain(20058, "music/ex5/BGM_EX5_Field_Liv_Day01.scd", "久远的记忆", 1.18),
        track(20080, "music/ex5/BGM_EX5_Dan_D05.scd", "解剖生命"),
        track(20076, "music/ex5/BGM_EX5_Dan_D01.scd", "黄金迷宫探索"),
        track_with_gain(20065, "music/ex5/BGM_EX5_Field_Urq_Battle.scd", "心潮澎湃", 0.99),
        track_with_gain(20085, "music/ex5/BGM_EX5_Boss_Battle02.scd", "开路先锋", 0.72),
        track_with_gain(20072, "music/ex5/BGM_EX5_Ban_01.scd", "天灾", 0.72),
        track_with_gain(20073, "music/ex5/BGM_EX5_Ban_02.scd", "存在的理由", 0.73),
    ],
];

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::Arc;

    use ironworks::excel::Excel;
    use ironworks::sqpack::{Install, SqPack};
    use ironworks::Ironworks;

    use super::*;
    use crate::audio::vorbis_scd::open_local;
    use crate::ffxiv_assets::{normalize_ffxiv_root, resolve_ffxiv_root};

    #[test]
    fn local_cn_catalog_decodes_every_unique_track() {
        let root = normalize_ffxiv_root(&resolve_ffxiv_root());
        if !root.join("game/sqpack").is_dir() {
            eprintln!(
                "BGM assets unavailable at {}. Catalog asset check skipped.",
                root.display()
            );
            return;
        }
        let pack = SqPack::new(Install::at(&root));
        let excel = Excel::new(Arc::new(
            Ironworks::new().with_resource(SqPack::new(Install::at(&root))),
        ));
        let bgm = excel.sheet("BGM").expect("local BGM.exh");
        let mut seen = BTreeSet::new();
        let mut failures = Vec::new();
        let mut passed = 0;
        let mut pcm = [[0.0; 2]; 2048];
        for track in all_tracks().filter(|track| seen.insert(track.path)) {
            let result = (|| {
                let path = bgm
                    .row(track.row)
                    .and_then(|row| row.field(0))
                    .map_err(std::io::Error::other)?
                    .into_string()
                    .map_err(|_| std::io::Error::other("BGM.exd path is not a string"))?
                    .format()
                    .map_err(std::io::Error::other)?;
                if !path.eq_ignore_ascii_case(track.path) {
                    return Err(std::io::Error::other(format!(
                        "BGM.exd row {} has path {path}",
                        track.row
                    )));
                }
                let mut stream = open_local(&pack, track.path, true)?;
                let info = stream.info();
                if !matches!(info.channels, 2 | 4 | 6)
                    || info.sample_rate != 44_100
                    || info
                        .loop_points
                        .is_some_and(|(start, end)| start >= end || end > info.frames)
                {
                    return Err(std::io::Error::other(format!("{info:?}")));
                }
                // Sample up to the first 5 seconds so tracks with a quiet/slow lead-in
                // (e.g. DSR orchestral intros) still exercise non-zero waveform decoding.
                let probe_frames = (info.sample_rate as usize * 5).min(info.frames as usize);
                let mut sum_squares = 0.0;
                for offset in (0..probe_frames).step_by(pcm.len()) {
                    let len = (probe_frames - offset).min(pcm.len());
                    let block = &mut pcm[..len];
                    let read = stream.read_frames(block)?;
                    if read != len {
                        return Err(std::io::Error::other(format!(
                            "at frame {offset}: decoded {read}/{len} frames"
                        )));
                    }
                    sum_squares += block
                        .iter()
                        .flatten()
                        .map(|v| f64::from(*v).powi(2))
                        .sum::<f64>();
                }
                let rms = (sum_squares / (probe_frames * 2) as f64).sqrt();
                if !rms.is_finite() || rms <= 0.0 {
                    return Err(std::io::Error::other(format!(
                        "{info:?} read={probe_frames} rms={rms}"
                    )));
                }
                println!(
                    "{} {} ch={} Hz={} XOR={:#06x} frames={} loop={:?} rms={rms:.8}",
                    track.row,
                    track.path,
                    info.channels,
                    info.sample_rate,
                    info.generation,
                    info.frames,
                    info.loop_points
                );
                Ok::<_, std::io::Error>(())
            })();
            match result {
                Ok(()) => passed += 1,
                Err(error) => failures.push(format!("{}: {error}", track.path)),
            }
        }
        println!("W12d BGM asset decode {passed}/{}", seen.len());
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn track_gains_are_consistent_and_within_safe_bounds() {
        use std::collections::BTreeMap;
        use crate::audio::bgm_chronicle::{GAIN_MAX, GAIN_MIN};

        let mut by_row: BTreeMap<u32, (&'static str, &'static str, f32)> = BTreeMap::new();
        for track in all_tracks() {
            assert!(
                track.gain.is_finite() && (GAIN_MIN..=GAIN_MAX).contains(&track.gain),
                "row {} ({}) gain {} out of [{GAIN_MIN}, {GAIN_MAX}]",
                track.row,
                track.title,
                track.gain
            );
            if let Some(&(path, title, gain)) = by_row.get(&track.row) {
                assert_eq!(path, track.path, "row {} path mismatch", track.row);
                assert_eq!(title, track.title, "row {} title mismatch", track.row);
                assert!(
                    (gain - track.gain).abs() < 1e-6,
                    "row {} gain mismatch: {} vs {}",
                    track.row,
                    gain,
                    track.gain
                );
            } else {
                by_row.insert(track.row, (track.path, track.title, track.gain));
            }
        }
        assert_eq!(Theme::default(), Theme::ExpansionChronicle);
        assert_eq!(Theme::ALL[0], Theme::ExpansionChronicle);
        assert_eq!(Theme::LABELS[0], "资料片纪行");
        assert_eq!(Theme::parse("ClassicMix"), Some(Theme::ClassicMix));
        assert_eq!(
            Theme::parse("ExpansionChronicle"),
            Some(Theme::ExpansionChronicle)
        );
    }
}
