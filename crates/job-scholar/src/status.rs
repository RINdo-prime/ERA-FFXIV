//! Native Status.exd IDs and icon IDs from CN SqPack 2026.11.25.
use super::state::StatusSnapshot;

const fn status(status_id: u32, icon_id: u32, label_cn: &'static str) -> StatusSnapshot {
    StatusSnapshot {
        status_id,
        icon_id,
        label_cn,
        remaining_secs: 0.0,
    }
}

pub const BIO: StatusSnapshot = status(179, 210504, "毒菌");
pub const BIO_II: StatusSnapshot = status(189, 210505, "猛毒菌");
pub const BIOLYSIS: StatusSnapshot = status(1895, 212812, "蛊毒法");
pub const CHAIN: StatusSnapshot = status(1221, 212809, "连环计");
pub const BANEFUL: StatusSnapshot = status(3883, 212819, "埋伏之毒");
pub const BANEFUL_READY: StatusSnapshot = status(3882, 212818, "埋伏之毒预备");
pub const RECITATION: StatusSnapshot = status(1896, 212813, "秘策");
pub const EMERGENCY: StatusSnapshot = status(792, 212806, "应急战术");
pub const DISSIPATION: StatusSnapshot = status(791, 212805, "转化");
pub const SWIFT: StatusSnapshot = status(167, 210454, "即刻咏唱");
pub const SURE: StatusSnapshot = status(160, 210452, "沉稳咏唱");
pub const LUCID: StatusSnapshot = status(1204, 213909, "醒梦");
pub const EXCOGITATION: StatusSnapshot = status(1220, 212808, "深谋远虑之策");
pub const PROTRACTION: StatusSnapshot = status(2710, 212815, "生命回生法");
pub const SOIL: StatusSnapshot = status(298, 212802, "野战治疗阵");
pub const PARTY_DEFENSE: StatusSnapshot = status(2711, 212816, "怒涛之计");
pub const MOVEMENT: StatusSnapshot = status(2712, 212817, "疾风之计");
pub const GALVANIZE: StatusSnapshot = status(297, 212801, "鼓舞");
pub const CATALYZE: StatusSnapshot = status(1918, 212814, "激励");
pub const WHISPER: StatusSnapshot = status(315, 212826, "仙光的低语");
pub const ILLUMINATION: StatusSnapshot = status(317, 212828, "异想的幻光");
pub const UNION: StatusSnapshot = status(1223, 212811, "异想的融光");
pub const ANGEL_WHISPER: StatusSnapshot = status(1874, 212846, "天使的低语");
pub const SERAPHIC_ILLUMINATION: StatusSnapshot = status(1875, 212847, "炽天的幻光");
pub const SERAPHIC_VEIL: StatusSnapshot = status(1917, 212848, "炽天的幕帘");
pub const SERAPHISM: StatusSnapshot = status(3884, 212820, "炽天附体");
pub const SERAPHIC_LIGHT: StatusSnapshot = status(3885, 212823, "炽天之光");

pub const ALL: &[StatusSnapshot] = &[
    BIO,
    BIO_II,
    BIOLYSIS,
    CHAIN,
    BANEFUL,
    BANEFUL_READY,
    RECITATION,
    EMERGENCY,
    DISSIPATION,
    SWIFT,
    SURE,
    LUCID,
    EXCOGITATION,
    PROTRACTION,
    SOIL,
    PARTY_DEFENSE,
    MOVEMENT,
    GALVANIZE,
    CATALYZE,
    WHISPER,
    ILLUMINATION,
    UNION,
    ANGEL_WHISPER,
    SERAPHIC_ILLUMINATION,
    SERAPHIC_VEIL,
    SERAPHISM,
    SERAPHIC_LIGHT,
];
