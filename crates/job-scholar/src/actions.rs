//! Scholar action metadata from the W12a CN 7.0 action audit and W12b work order.
use er_ffxiv_core::keybinds::{HotbarAction, SLOT_COUNT};

#[derive(Clone, Copy, Debug)]
pub struct Skill {
    pub id: u32,
    pub label: &'static str,
    pub icon_id: u32,
    pub level: u8,
    pub cast_ms: u32,
    pub recast_ms: u32,
    pub mp: u32,
    pub gcd: bool,
    pub aetherflow: bool,
    pub enabled: bool,
}

#[rustfmt::skip]
pub const SKILLS: &[Skill] = &[
    Skill { id: 17869, label: "毁灭", icon_id: 501, level: 1, cast_ms: 1500, recast_ms: 2500, mp: 300, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 3584, label: "气炎法", icon_id: 2807, level: 54, cast_ms: 1500, recast_ms: 2500, mp: 400, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 7435, label: "魔炎法", icon_id: 2814, level: 64, cast_ms: 1500, recast_ms: 2500, mp: 400, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 16541, label: "死炎法", icon_id: 2821, level: 72, cast_ms: 1500, recast_ms: 2500, mp: 400, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 25865, label: "极炎法", icon_id: 2875, level: 82, cast_ms: 1500, recast_ms: 2500, mp: 400, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 17870, label: "毁坏", icon_id: 502, level: 38, cast_ms: 0, recast_ms: 2500, mp: 400, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 17864, label: "毒菌", icon_id: 503, level: 2, cast_ms: 0, recast_ms: 2500, mp: 300, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 17865, label: "猛毒菌", icon_id: 504, level: 26, cast_ms: 0, recast_ms: 2500, mp: 300, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 16540, label: "蛊毒法", icon_id: 2820, level: 72, cast_ms: 0, recast_ms: 2500, mp: 400, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 16539, label: "破阵法", icon_id: 2819, level: 46, cast_ms: 0, recast_ms: 2500, mp: 400, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 25866, label: "裂阵法", icon_id: 2876, level: 82, cast_ms: 0, recast_ms: 2500, mp: 400, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 7436, label: "连环计", icon_id: 2815, level: 66, cast_ms: 0, recast_ms: 120000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 37012, label: "埋伏之毒", icon_id: 2879, level: 92, cast_ms: 0, recast_ms: 1000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 166, label: "以太超流", icon_id: 510, level: 45, cast_ms: 0, recast_ms: 60000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 167, label: "能量吸收", icon_id: 514, level: 45, cast_ms: 0, recast_ms: 1000, mp: 0, gcd: false, aetherflow: true, enabled: true },
    Skill { id: 189, label: "生命活性法", icon_id: 2805, level: 45, cast_ms: 0, recast_ms: 1000, mp: 0, gcd: false, aetherflow: true, enabled: true },
    Skill { id: 3583, label: "不屈不挠之策", icon_id: 2806, level: 52, cast_ms: 0, recast_ms: 30000, mp: 0, gcd: false, aetherflow: true, enabled: true },
    Skill { id: 188, label: "野战治疗阵", icon_id: 2804, level: 50, cast_ms: 0, recast_ms: 30000, mp: 0, gcd: false, aetherflow: true, enabled: true },
    Skill { id: 7434, label: "深谋远虑之策", icon_id: 2813, level: 62, cast_ms: 0, recast_ms: 45000, mp: 0, gcd: false, aetherflow: true, enabled: true },
    Skill { id: 190, label: "医术", icon_id: 518, level: 4, cast_ms: 1500, recast_ms: 2500, mp: 400, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 185, label: "鼓舞激励之策", icon_id: 2801, level: 30, cast_ms: 2000, recast_ms: 2500, mp: 900, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 186, label: "士气高扬之策", icon_id: 2802, level: 35, cast_ms: 2000, recast_ms: 2500, mp: 900, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 37013, label: "意气轩昂之策", icon_id: 2880, level: 96, cast_ms: 2000, recast_ms: 2500, mp: 900, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 16542, label: "秘策", icon_id: 2822, level: 74, cast_ms: 0, recast_ms: 90000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 3585, label: "展开战术", icon_id: 2808, level: 56, cast_ms: 0, recast_ms: 120000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 3586, label: "应急战术", icon_id: 2809, level: 58, cast_ms: 0, recast_ms: 15000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 25867, label: "生命回生法", icon_id: 2877, level: 86, cast_ms: 0, recast_ms: 60000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 25868, label: "疾风怒涛之计", icon_id: 2878, level: 90, cast_ms: 0, recast_ms: 120000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 3587, label: "转化", icon_id: 2810, level: 60, cast_ms: 0, recast_ms: 180000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 7561, label: "即刻咏唱", icon_id: 866, level: 18, cast_ms: 0, recast_ms: 60000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 7562, label: "醒梦", icon_id: 865, level: 14, cast_ms: 0, recast_ms: 60000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 7559, label: "沉稳咏唱", icon_id: 869, level: 44, cast_ms: 0, recast_ms: 120000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 7568, label: "康复", icon_id: 884, level: 10, cast_ms: 0, recast_ms: 2500, mp: 400, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 206, label: "治愈微风", icon_id: 103, level: 1, cast_ms: 2000, recast_ms: 0, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 207, label: "大地气息", icon_id: 103, level: 1, cast_ms: 2000, recast_ms: 0, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 4247, label: "天使之羽", icon_id: 103, level: 1, cast_ms: 2000, recast_ms: 0, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 17215, label: "朝日召唤", icon_id: 2823, level: 4, cast_ms: 1500, recast_ms: 2500, mp: 200, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 16545, label: "炽天召唤", icon_id: 2850, level: 80, cast_ms: 0, recast_ms: 120000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 16546, label: "慰藉", icon_id: 2851, level: 80, cast_ms: 0, recast_ms: 30000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 7437, label: "以太契约", icon_id: 2816, level: 70, cast_ms: 0, recast_ms: 3000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 37014, label: "炽天附体", icon_id: 2881, level: 100, cast_ms: 0, recast_ms: 180000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 37015, label: "显灵之章", icon_id: 2882, level: 100, cast_ms: 0, recast_ms: 2500, mp: 900, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 37016, label: "降临之章", icon_id: 2883, level: 100, cast_ms: 0, recast_ms: 2500, mp: 900, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 17216, label: "夕月召唤", icon_id: 786, level: 4, cast_ms: 1500, recast_ms: 2500, mp: 200, gcd: true, aetherflow: false, enabled: true },
    Skill { id: 16537, label: "仙光的低语", icon_id: 2852, level: 20, cast_ms: 0, recast_ms: 60000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 16538, label: "异想的幻光", icon_id: 2853, level: 40, cast_ms: 0, recast_ms: 120000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 16543, label: "异想的祥光", icon_id: 2854, level: 76, cast_ms: 0, recast_ms: 60000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 7869, label: "融光解除", icon_id: 2817, level: 70, cast_ms: 0, recast_ms: 1000, mp: 0, gcd: false, aetherflow: false, enabled: true },
    Skill { id: 37037, label: "应急战术", icon_id: 2809, level: 100, cast_ms: 0, recast_ms: 1000, mp: 0, gcd: false, aetherflow: false, enabled: true },
];

pub fn skill(id: u32) -> Option<&'static Skill> {
    SKILLS.iter().find(|s| s.id == id)
}

pub const BROIL_SLOT: u32 = 25865;
pub const BIO_SLOT: u32 = 16540;
pub const ART_SLOT: u32 = 25866;
pub const GROUP_SHIELD_SLOT: u32 = 37013;

pub fn resolve_action(slot: u32, level: u8) -> u32 {
    match slot {
        BROIL_SLOT => match level {
            82.. => 25865,
            72..=81 => 16541,
            64..=71 => 7435,
            54..=63 => 3584,
            _ => 17869,
        },
        BIO_SLOT => match level {
            72.. => 16540,
            26..=71 => 17865,
            _ => 17864,
        },
        ART_SLOT if level < 82 => 16539,
        GROUP_SHIELD_SLOT if level < 96 => 186,
        _ => slot,
    }
}

pub fn hotbar() -> [Option<HotbarAction>; SLOT_COUNT] {
    [
        7561,
        7562,
        7559,
        7568,
        206,
        207,
        4247,
        17215,
        7437,
        16545,
        16537,
        37014,
        BROIL_SLOT,
        BIO_SLOT,
        17870,
        ART_SLOT,
        7436,
        37012,
        166,
        167,
        189,
        3583,
        188,
        7434,
        190,
        185,
        GROUP_SHIELD_SLOT,
        16542,
        3585,
        3586,
        25867,
        25868,
        3587,
        16538,
        16543,
        0,
    ]
    .map(|id| skill(id).map(|s| HotbarAction { id, name: s.label }))
}
