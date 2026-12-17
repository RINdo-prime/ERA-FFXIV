//! Pure metadata table for representative enemy & Boss localized move names and threat tiers (`W06d` Gate b).
//!
//! Strictly ZERO geometric `ShapeOverride` or approximate radius/angle wildcards! Every single
//! enemy (listed or unlisted) uses the exact same real-time `TAE + AtkParam_Npc/BulletParam +
//! Havok Sweep` geometric solver in `telegraph_probe.rs`. This table supplies ONLY optional
//! localized Chinese move names and threat-tier styling for `TargetInfoCastBar.uld`.

use crate::combat::telegraph_probe::{TelegraphShape, TelegraphSourceKind};

/// Threat tier driving authentic `TargetInfoCastBar.uld` frame styling (`part[1]` Amber vs
/// `part[2]` Red) and Omen ground highlight intensity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TelegraphDangerTier {
    /// Standard enemy attack (`TargetCastFrameAmber`, warm FFXIV orange-gold Omen).
    #[default]
    Normal,
    /// Heavy AOE slam / charge / high-threat Boss finisher (`TargetCastFrameRed` + stronger rim glow).
    HeavyAoe,
    /// Unblockable throw / grab (`TAE Action 304`, `TargetCastFrameRed` + crimson pulse).
    ThrowGrab,
    /// Uninterruptible signature cast (`TargetCastFrameRed`).
    Uninterruptible,
}

impl TelegraphDangerTier {
    #[inline]
    pub const fn uses_red_cast_frame(self) -> bool {
        matches!(self, Self::HeavyAoe | Self::ThrowGrab | Self::Uninterruptible)
    }

    #[inline]
    pub const fn shader_danger_level(self) -> f32 {
        match self {
            Self::Normal => 0.0,
            Self::HeavyAoe => 0.65,
            Self::ThrowGrab | Self::Uninterruptible => 1.0,
        }
    }
}

/// Pure display-metadata entry mapping an enemy move to its localized Chinese castbar name
/// and threat tier (ZERO geometric overrides).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BossMoveMetadata {
    /// Elden Ring character model ID (`ChrIns::npc_id`, e.g. `3251` Tree Sentinel, `4311` Godrick Soldier).
    pub chr_id: i32,
    /// Optional exact `npc_param_id` (`0` = wildcard matching all param variants of `chr_id`).
    pub npc_param_id: i32,
    /// TAE `anim_id` (`-1` = wildcard matching any anim with the specified `behavior_judge_id`).
    pub anim_id: i32,
    /// TAE `behavior_judge_id` (`-1` = wildcard matching any judge within the specified `anim_id`).
    pub behavior_judge_id: i32,
    /// Localized Chinese move name rendered on `TargetInfoCastBar.uld`.
    pub name_cn: &'static str,
    /// Threat tier for castbar frame color & Omen rim emphasis.
    pub danger: TelegraphDangerTier,
}

/// Pure localized-name & danger-tier metadata table for representative Limgrave bosses & enemies.
/// Geometry is NEVER overridden here — all shapes/radii/angles come 100% from the real-time solver.
pub const BOSS_TELEGRAPH_TABLE: &[BossMoveMetadata] = &[
    // --- Tree Sentinel (`c3251`, 大树守卫) ---
    BossMoveMetadata {
        chr_id: 3251,
        npc_param_id: 0,
        anim_id: 3013,
        behavior_judge_id: 905,
        name_cn: "黄金战马冲锋",
        danger: TelegraphDangerTier::HeavyAoe,
    },
    BossMoveMetadata {
        chr_id: 3251,
        npc_param_id: 0,
        anim_id: 3032,
        behavior_judge_id: 410,
        name_cn: "黄金戟横扫",
        danger: TelegraphDangerTier::Normal,
    },
    BossMoveMetadata {
        chr_id: 3251,
        npc_param_id: 0,
        anim_id: 3004,
        behavior_judge_id: 140,
        name_cn: "黄金戟大回旋",
        danger: TelegraphDangerTier::HeavyAoe,
    },
    BossMoveMetadata {
        chr_id: 3251,
        npc_param_id: 0,
        anim_id: -1,
        behavior_judge_id: 410,
        name_cn: "黄金戟连斩",
        danger: TelegraphDangerTier::Normal,
    },
    BossMoveMetadata {
        chr_id: 3251,
        npc_param_id: 0,
        anim_id: -1,
        behavior_judge_id: 140,
        name_cn: "黄金戟重劈",
        danger: TelegraphDangerTier::Normal,
    },
    // --- Godrick Soldier / Crossbowman (`c4311`, 葛瑞克士兵) ---
    BossMoveMetadata {
        chr_id: 4311,
        npc_param_id: 0,
        anim_id: 3003008,
        behavior_judge_id: 150,
        name_cn: "士兵挥砍",
        danger: TelegraphDangerTier::Normal,
    },
    BossMoveMetadata {
        chr_id: 4311,
        npc_param_id: 0,
        anim_id: -1,
        behavior_judge_id: 300,
        name_cn: "弩箭射击",
        danger: TelegraphDangerTier::Normal,
    },
    // --- Margit, the Fell Omen (`c2130`, 恶兆妖鬼玛尔基特) ---
    BossMoveMetadata {
        chr_id: 2130,
        npc_param_id: 0,
        anim_id: -1,
        behavior_judge_id: 100,
        name_cn: "圣光短剑",
        danger: TelegraphDangerTier::Normal,
    },
    BossMoveMetadata {
        chr_id: 2130,
        npc_param_id: 0,
        anim_id: -1,
        behavior_judge_id: 400,
        name_cn: "圣光巨锤砸击",
        danger: TelegraphDangerTier::HeavyAoe,
    },
    BossMoveMetadata {
        chr_id: 2130,
        npc_param_id: 0,
        anim_id: -1,
        behavior_judge_id: 700,
        name_cn: "尾扫回旋",
        danger: TelegraphDangerTier::HeavyAoe,
    },
];

/// Pure specificity-ordered lookup into `BOSS_TELEGRAPH_TABLE` (O(N), zero heap allocation).
///
/// Specificity score:
/// - Exact `npc_param_id` match (+4) vs wildcard `0` (+0)
/// - Exact `anim_id` match (+2) vs wildcard `-1` (+0)
/// - Exact `behavior_judge_id` match (+1) vs wildcard `-1` (+0)
pub fn lookup_boss_move_metadata(
    chr_id: i32,
    npc_param_id: i32,
    anim_id: i32,
    behavior_judge_id: i32,
) -> Option<&'static BossMoveMetadata> {
    if chr_id <= 0 {
        return None;
    }
    let mut best: Option<(&'static BossMoveMetadata, u8)> = None;
    for entry in BOSS_TELEGRAPH_TABLE {
        if entry.chr_id != chr_id {
            continue;
        }
        if entry.npc_param_id != 0 && entry.npc_param_id != npc_param_id {
            continue;
        }
        if entry.anim_id >= 0 && entry.anim_id != anim_id {
            continue;
        }
        if entry.behavior_judge_id >= 0 && entry.behavior_judge_id != behavior_judge_id {
            continue;
        }
        let mut score = 0u8;
        if entry.npc_param_id != 0 {
            score += 4;
        }
        if entry.anim_id >= 0 {
            score += 2;
        }
        if entry.behavior_judge_id >= 0 {
            score += 1;
        }
        if best.map_or(true, |(_, bs)| score > bs) {
            best = Some((entry, score));
        }
    }
    best.map(|(e, _)| e)
}

/// Pure generic fallback action label when no `BOSS_TELEGRAPH_TABLE` entry matches.
pub fn generic_telegraph_label(
    shape: TelegraphShape,
    source_kind: TelegraphSourceKind,
) -> &'static str {
    if source_kind == TelegraphSourceKind::ThrowGrab {
        return "投技";
    }
    match shape {
        TelegraphShape::LineRect { .. } => {
            if source_kind == TelegraphSourceKind::BulletParam {
                "远程射击"
            } else {
                "冲锋突进"
            }
        }
        TelegraphShape::Donut { .. } => "环形震波",
        TelegraphShape::ConeFan { .. } => {
            if source_kind == TelegraphSourceKind::BulletParam {
                "扇形弹幕"
            } else {
                "顺劈挥砍"
            }
        }
        TelegraphShape::Circle { radius } => {
            if source_kind == TelegraphSourceKind::BulletParam {
                "范围咏唱"
            } else if radius >= 3.8 {
                "重击震波"
            } else {
                "重击"
            }
        }
    }
}

/// Pure generic fallback threat tier derived from solved geometry & `AtkParam` super-armor/source.
pub fn generic_telegraph_danger(
    shape: TelegraphShape,
    source_kind: TelegraphSourceKind,
    atk_super_armor: f32,
) -> TelegraphDangerTier {
    if source_kind == TelegraphSourceKind::ThrowGrab {
        return TelegraphDangerTier::ThrowGrab;
    }
    if atk_super_armor.is_finite() && atk_super_armor >= 80.0 {
        return TelegraphDangerTier::HeavyAoe;
    }
    match shape {
        TelegraphShape::Donut { .. } => TelegraphDangerTier::HeavyAoe,
        TelegraphShape::Circle { radius } if radius >= 3.6 => TelegraphDangerTier::HeavyAoe,
        TelegraphShape::LineRect { half_width, length } if half_width >= 1.8 && length >= 7.5 => {
            TelegraphDangerTier::HeavyAoe
        }
        _ => TelegraphDangerTier::Normal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boss_metadata_table_provides_names_only_with_zero_shape_overrides() {
        // Exact match for Tree Sentinel charge (anim=3013, judge=905); non-charge judge=905 body bumps stay generic
        let charge = lookup_boss_move_metadata(3251, 32510010, 3013, 905).expect("charge meta");
        assert_eq!(charge.name_cn, "黄金战马冲锋");
        assert_eq!(charge.danger, TelegraphDangerTier::HeavyAoe);
        assert!(lookup_boss_move_metadata(3251, 32510010, 3099, 905).is_none());

        // Different anim with judge 140 falls back to halberd heavy slam metadata
        let slam = lookup_boss_move_metadata(3251, 32510010, 3099, 140).expect("slam meta");
        assert_eq!(slam.name_cn, "黄金戟重劈");

        // Godrick crossbowman match (judge=300; utility judge=900 stays absent)
        let bolt = lookup_boss_move_metadata(4311, 43111110, 3003018, 300).expect("bolt meta");
        assert_eq!(bolt.name_cn, "弩箭射击");
        assert!(lookup_boss_move_metadata(4311, 43111110, 3020021, 900).is_none());

        // Unknown mob returns None -> seamless generic fallback
        assert!(lookup_boss_move_metadata(9999, 99990000, 3000, 100).is_none());
        assert_eq!(
            generic_telegraph_label(
                TelegraphShape::Circle { radius: 2.2 },
                TelegraphSourceKind::ThrowGrab
            ),
            "投技"
        );
        assert_eq!(
            generic_telegraph_label(
                TelegraphShape::LineRect {
                    half_width: 0.9,
                    length: 12.0,
                },
                TelegraphSourceKind::BulletParam
            ),
            "远程射击"
        );
        assert_eq!(
            generic_telegraph_label(
                TelegraphShape::ConeFan {
                    inner_radius: 0.0,
                    radius: 3.0,
                    half_angle_rad: 1.0,
                },
                TelegraphSourceKind::MeleeAtkParam
            ),
            "顺劈挥砍"
        );
        assert_eq!(
            generic_telegraph_label(
                TelegraphShape::ConeFan {
                    inner_radius: 0.0,
                    radius: 10.0,
                    half_angle_rad: 0.5,
                },
                TelegraphSourceKind::BulletParam
            ),
            "扇形弹幕"
        );
        assert_eq!(
            generic_telegraph_label(
                TelegraphShape::Donut {
                    inner_radius: 1.6,
                    outer_radius: 4.8,
                },
                TelegraphSourceKind::MeleeAtkParam
            ),
            "环形震波"
        );
        assert_eq!(
            generic_telegraph_danger(
                TelegraphShape::Circle { radius: 2.0 },
                TelegraphSourceKind::MeleeAtkParam,
                100.0
            ),
            TelegraphDangerTier::HeavyAoe
        );
    }
}
