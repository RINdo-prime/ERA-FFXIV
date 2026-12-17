//! FFXIV Samurai skill catalog & static metadata (pure Rust, no engine/DX12 deps).
//!
//! Covers the full W01a–W07b combat kit:
//! - Classic 3-Sen single-target & AoE combos + 7.0 upgrades (`晓风 36963`, `风光 25780`, `天眼通 36962`)
//! - Classic + 7.0 Tendo Iaijutsu & Tsubame-gaeshi (`36965..36968`)
//! - Restored Kaiten (`必杀剑·回天 7494`), 6.0 `奥义斩浪/回返斩浪 (25781/25782)`, 7.0 `残心 (36964)`
//! - Single-player Melee Limit Break (`200/201/7861`)
//! - 6 Melee Role Actions (`7541/7542/7546/7548/7549/7863`)
//! - Explicitly excludes `7495` (叶隐), `7497` (默想), and PvP `29537` (斩铁剑).

/// Read-only unlock/upgrade capability flags consumed by `SamuraiStateMachine` (`W07c` Gate b).
///
/// Defaults to `SamuraiUnlockCaps::max_level()` (all 7.0 + Kaiten + LB3 + 6 Role Actions unlocked).
/// Live gameplay derives caps monotonically from Elden Ring character Rune Level (`RL 1..=120`)
/// via `SamuraiUnlockCaps::from_rune_level(rl)`, or bypasses to `max_level()` when `[F10]`
/// "一键全解锁" is toggled on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SamuraiUnlockCaps {
    // --- Progressive RL 1..=120 unlocks ---
    /// RL 1: `内丹 (7541)`
    pub enable_second_wind: bool,
    /// RL 10: `燕飞 (7486)`
    pub enable_enpi: bool,
    /// RL 15: `风雅 (7483)`
    pub enable_fuga: bool,
    /// RL 18: `心眼 (7498)`
    pub enable_third_eye: bool,
    /// RL 20: `满月 (7484)`
    pub enable_mangetsu: bool,
    /// RL 25: `樱花 (7485)`
    pub enable_oka: bool,
    /// RL 28: `扫腿 (7863)`
    pub enable_leg_sweep: bool,
    /// RL 30: `真北 (7546)`
    pub enable_true_north: bool,
    /// Max unlocked Limit Break tier (`0` < RL 35, `1` = RL 35..69, `2` = RL 70..81, `3` >= RL 82).
    pub max_lb_tier: u8,
    /// RL 40: `必杀剑·震天 (7490)`
    pub enable_shinten: bool,
    /// RL 45: `必杀剑·晓天 (7492)` & `必杀剑·夜天 (7493)`
    pub enable_gyoten_yaten: bool,
    /// RL 50: Restored `必杀剑·回天 (7494)` (20 Kenki -> next Iaijutsu/Ogi x1.50).
    pub enable_kaiten: bool,
    /// RL 52: `浴血 (7542)`
    pub enable_bloodbath: bool,
    /// RL 55: `必杀剑·九天 (7491)`
    pub enable_kyuten: bool,
    /// RL 58: `明镜止水 (7499)`
    pub enable_meikyo: bool,
    /// RL 60: `亲疏自行 (7548)`
    pub enable_arms_length: bool,
    /// RL 62: `牵制 (7549)`
    pub enable_feint: bool,
    /// RL 65: `必杀剑·红莲 (7496)`
    pub enable_guren: bool,
    /// RL 68: `意气冲天 (16482)`
    pub enable_ikishoten: bool,
    /// RL 72: `必杀剑·闪影 (16481)`
    pub enable_senei: bool,
    /// RL 76: 7.0 `燕回返 (16483)` (`燕回返预备` 30s Buff)
    pub enable_tsubame: bool,
    /// RL 80: `照破 (16487)`
    pub enable_shoha: bool,
    /// RL 85: Upgrade `Third Eye (7498)` -> `Tengentsu / 天眼通 (36962)` (proc also grants `通天眼` 9s HoT).
    pub upgrade_third_eye_to_tengentsu: bool,
    /// RL 88: Upgrade `Fuga (7483)` -> `Fuko / 风光 (25780)`.
    pub upgrade_fuga_to_fuko: bool,
    /// RL 92: Enable `Ogi Namikiri / 奥义斩浪 (25781)` + `Kaeshi: Namikiri / 回返斩浪 (25782)` via `Ikishoten`.
    pub enable_ogi_namikiri: bool,
    /// RL 96: Upgrade `Hakaze (7477)` -> `Gyofu / 晓风 (36963)`.
    pub upgrade_hakaze_to_gyofu: bool,
    /// RL 100: Enable `Zanshin / 残心 (36964)` via `Ikishoten`.
    pub enable_zanshin: bool,
    /// RL 110: Enable `Tendo / 天道` (`36965/36967 天道五剑` & `36966/36968 天道雪月花`) via `Meikyo Shisui`.
    pub enable_tendo: bool,
}

impl Default for SamuraiUnlockCaps {
    fn default() -> Self {
        Self::max_level()
    }
}

impl SamuraiUnlockCaps {
    /// Full Lv.100 Dawntrail 7.0 + Restored Kaiten + LB3 + 6 Role Actions (RL 110/120 complete kit).
    pub const fn max_level() -> Self {
        Self::from_rune_level(120)
    }

    /// Monotonic Elden Ring Rune Level (`RL 1..=120+`) Samurai progression & upgrade curve (`W07c` Gate b).
    ///
    /// - **RL 1** (playable core out of the gate): full 3-Sen single-target combo + 1/2/3-Sen Iaijutsu + `内丹`
    /// - **RL 10–35** (Limgrave / Stormveil): `燕飞`, AoE combo (`风雅`/`满月`/`樱花`), `心眼`, `扫腿`, `真北`, `LB1`
    /// - **RL 40–75** (Liurnia / Caelid / Leyndell): Kenki oGCDs (`震天`/`晓天`/`夜天`/`九天`/`红莲`/`闪影`),
    ///   restored `回天`, `明镜止水`, `意气冲天`, `浴血`/`亲疏自行`/`牵制`, `LB2`
    /// - **RL 76–110+** (Mountaintops / Haligtree / DLC): 7.0 `燕回返预备`, `照破`, `LB3`, `天眼通`, `风光`,
    ///   `奥义斩浪/回返斩浪`, `晓风`, `残心`, `天道五剑/雪月花/回返`
    pub const fn from_rune_level(rl: u32) -> Self {
        let max_lb_tier = if rl >= 82 {
            3
        } else if rl >= 70 {
            2
        } else if rl >= 35 {
            1
        } else {
            0
        };
        Self {
            enable_second_wind: true,
            enable_enpi: rl >= 10,
            enable_fuga: rl >= 15,
            enable_third_eye: rl >= 18,
            enable_mangetsu: rl >= 20,
            enable_oka: rl >= 25,
            enable_leg_sweep: rl >= 28,
            enable_true_north: rl >= 30,
            max_lb_tier,
            enable_shinten: rl >= 40,
            enable_gyoten_yaten: rl >= 45,
            enable_kaiten: rl >= 50,
            enable_bloodbath: rl >= 52,
            enable_kyuten: rl >= 55,
            enable_meikyo: rl >= 58,
            enable_arms_length: rl >= 60,
            enable_feint: rl >= 62,
            enable_guren: rl >= 65,
            enable_ikishoten: rl >= 68,
            enable_senei: rl >= 72,
            enable_tsubame: rl >= 76,
            enable_shoha: rl >= 80,
            upgrade_third_eye_to_tengentsu: rl >= 85,
            upgrade_fuga_to_fuko: rl >= 88,
            enable_ogi_namikiri: rl >= 92,
            upgrade_hakaze_to_gyofu: rl >= 96,
            enable_zanshin: rl >= 100,
            enable_tendo: rl >= 110,
        }
    }

    /// Classic v1.0 (M2) skill set without 6.0/7.0 upgrades, Kaiten, LB, or Role Actions.
    pub const fn classic_v1() -> Self {
        Self {
            enable_second_wind: false,
            enable_enpi: true,
            enable_fuga: true,
            enable_third_eye: true,
            enable_mangetsu: true,
            enable_oka: true,
            enable_leg_sweep: false,
            enable_true_north: false,
            max_lb_tier: 0,
            enable_shinten: true,
            enable_gyoten_yaten: true,
            enable_kaiten: false,
            enable_bloodbath: false,
            enable_kyuten: true,
            enable_meikyo: true,
            enable_arms_length: false,
            enable_feint: false,
            enable_guren: true,
            enable_ikishoten: true,
            enable_senei: true,
            enable_tsubame: true,
            enable_shoha: true,
            upgrade_third_eye_to_tengentsu: false,
            upgrade_fuga_to_fuko: false,
            enable_ogi_namikiri: false,
            upgrade_hakaze_to_gyofu: false,
            enable_zanshin: false,
            enable_tendo: false,
        }
    }

    /// Minimum Elden Ring Rune Level required to unlock `skill` (`1` = available from RL 1).
    pub const fn required_rune_level(skill: SamSkill) -> u32 {
        match skill {
            SamSkill::Hakaze
            | SamSkill::Jinpu
            | SamSkill::Gekko
            | SamSkill::Shifu
            | SamSkill::Kasha
            | SamSkill::Yukikaze
            | SamSkill::Iaijutsu
            | SamSkill::SecondWind => 1,
            SamSkill::Enpi => 10,
            SamSkill::Fuga => 15,
            SamSkill::ThirdEye => 18,
            SamSkill::Mangetsu => 20,
            SamSkill::Oka => 25,
            SamSkill::LegSweep => 28,
            SamSkill::TrueNorth => 30,
            SamSkill::LimitBreak => 35,
            SamSkill::HissatsuShinten => 40,
            SamSkill::HissatsuGyoten | SamSkill::HissatsuYaten => 45,
            SamSkill::HissatsuKaiten => 50,
            SamSkill::Bloodbath => 52,
            SamSkill::HissatsuKyuten => 55,
            SamSkill::MeikyoShisui => 58,
            SamSkill::ArmsLength => 60,
            SamSkill::Feint => 62,
            SamSkill::HissatsuGuren => 65,
            SamSkill::Ikishoten => 68,
            SamSkill::HissatsuSenei => 72,
            SamSkill::TsubameGaeshi => 76,
            SamSkill::Shoha => 80,
            SamSkill::OgiNamikiri => 92,
            SamSkill::Zanshin => 100,
        }
    }

    /// Check whether `skill` is unlocked under these capability flags.
    pub const fn is_skill_unlocked(self, skill: SamSkill) -> bool {
        match skill {
            SamSkill::Hakaze
            | SamSkill::Jinpu
            | SamSkill::Gekko
            | SamSkill::Shifu
            | SamSkill::Kasha
            | SamSkill::Yukikaze
            | SamSkill::Iaijutsu => true,
            SamSkill::SecondWind => self.enable_second_wind,
            SamSkill::Enpi => self.enable_enpi,
            SamSkill::Fuga => self.enable_fuga,
            SamSkill::ThirdEye => self.enable_third_eye,
            SamSkill::Mangetsu => self.enable_mangetsu,
            SamSkill::Oka => self.enable_oka,
            SamSkill::LegSweep => self.enable_leg_sweep,
            SamSkill::TrueNorth => self.enable_true_north,
            SamSkill::LimitBreak => self.max_lb_tier > 0,
            SamSkill::HissatsuShinten => self.enable_shinten,
            SamSkill::HissatsuGyoten | SamSkill::HissatsuYaten => self.enable_gyoten_yaten,
            SamSkill::HissatsuKaiten => self.enable_kaiten,
            SamSkill::Bloodbath => self.enable_bloodbath,
            SamSkill::HissatsuKyuten => self.enable_kyuten,
            SamSkill::MeikyoShisui => self.enable_meikyo,
            SamSkill::ArmsLength => self.enable_arms_length,
            SamSkill::Feint => self.enable_feint,
            SamSkill::HissatsuGuren => self.enable_guren,
            SamSkill::Ikishoten => self.enable_ikishoten,
            SamSkill::HissatsuSenei => self.enable_senei,
            SamSkill::TsubameGaeshi => self.enable_tsubame,
            SamSkill::Shoha => self.enable_shoha,
            SamSkill::OgiNamikiri => self.enable_ogi_namikiri,
            SamSkill::Zanshin => self.enable_zanshin,
        }
    }

    /// Count how many of the 32 Samurai hotbar skills are unlocked under `self`.
    pub fn unlocked_skill_count(self) -> usize {
        SamSkill::ALL
            .iter()
            .filter(|&&s| self.is_skill_unlocked(s))
            .count()
    }

    /// Progression-normalized kit-density multiplier (`1.000` at RL 1–39 -> `0.465` at full RL 105–120
    /// or `[F10] unlock_all_skills = true`).
    ///
    /// In FFXIV, unlocking oGCD weaves (`震天`/`闪影`/`红莲`/`照破`/`残心`), `回天` (`1.5x`),
    /// `明镜止水`, `燕回返`, `奥义斩浪`, and `天道` increases rotation potency-per-second by ~2.15x
    /// from RL 1 to RL 120, whereas Elden Ring vanilla Katana moveset MV/s stays constant (only AR
    /// scales). Normalizing by unlocked offensive kit density keeps Samurai sustained DPS cleanly
    /// inside `1.10x–1.30x` of same-gear vanilla Katana at EVERY Rune Level and under `[F10]`
    /// `unlock_all_skills` (`W07c` Gate c).
    pub fn kit_balance_mult(self) -> f32 {
        let mut density = 1.00f32;
        if self.enable_shinten {
            density += 0.13; // RL 40: 震天 Kenki dump
        }
        if self.enable_kaiten {
            density += 0.15; // RL 50: 回天 x1.5 Iaijutsu/Ogi
        }
        if self.enable_meikyo {
            density += 0.11; // RL 58: 明镜止水 Sen acceleration
        }
        if self.enable_guren {
            density += 0.05; // RL 65: 必杀剑·红莲
        }
        if self.enable_ikishoten {
            density += 0.07; // RL 68: 意气冲天 +50 Kenki
        }
        if self.enable_senei {
            density += 0.09; // RL 72: 必杀剑·闪影
        }
        if self.enable_tsubame {
            density += 0.17; // RL 76: 燕回返 double Iaijutsu
        }
        if self.enable_shoha {
            density += 0.13; // RL 80: 照破 Meditation burst
        }
        if self.upgrade_hakaze_to_gyofu {
            density += 0.04; // RL 96: 晓风 base GCD upgrade
        }
        if self.enable_ogi_namikiri {
            density += 0.09; // RL 92: 奥义斩浪 + 回返斩浪
        }
        if self.enable_zanshin {
            density += 0.05; // RL 100: 残心
        }
        if self.enable_tendo {
            density += 0.07; // RL 105: 天道雪月花 / 天道五剑
        }
        // RL 1..39: density = 1.00 -> 1.000
        // RL 58:    density = 1.39 -> 0.719
        // RL 80:    density = 1.90 -> 0.526
        // RL 105..120 / unlock_all: density = 2.15 -> 0.465
        (1.0 / density).clamp(0.42, 1.00)
    }
}

/// All FFXIV Samurai hotbar skill slots supported by the pure-Rust state machine (32 total).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SamSkill {
    // --- Core 22 slots (W01a..M2) — keep indices 0..22 stable ---
    // Single-target combo
    Hakaze,
    Jinpu,
    Gekko,
    Shifu,
    Kasha,
    Yukikaze,
    // AoE combo
    Fuga,
    Mangetsu,
    Oka,
    // Ranged GCD
    Enpi,
    // Dynamic Iaijutsu & Tsubame-gaeshi GCDs
    Iaijutsu,
    TsubameGaeshi,
    // Kenki oGCDs
    HissatsuShinten,
    HissatsuKyuten,
    HissatsuGyoten,
    HissatsuYaten,
    HissatsuGuren,
    HissatsuSenei,
    // Meditation oGCD
    Shoha,
    // Utility / Buff oGCDs
    MeikyoShisui,
    Ikishoten,
    ThirdEye,
    // --- W07b Expansion 10 slots (indices 22..32) ---
    /// 必杀剑·回天 (7494) — 20 Kenki, 1s CD, next Iaijutsu or Ogi Namikiri x1.50 damage.
    HissatsuKaiten,
    /// 奥义斩浪 (25781, 1.3s cast) -> morphs to 回返斩浪 (25782, instant GCD).
    OgiNamikiri,
    /// 残心 (36964) — 30 Kenki oGCD proc granted by Ikishoten.
    Zanshin,
    /// 单人极限技 (LB1 200 勇猛烈斩 / LB2 201 刀光剑舞 / LB3 7861 生者必灭).
    LimitBreak,
    /// 近战职能技：内丹 (7541) — instant self-heal.
    SecondWind,
    /// 近战职能技：浴血 (7542) — 20s physical lifesteal (20% of dealt damage).
    Bloodbath,
    /// 近战职能技：真北 (7546) — 2 charges, 45s CD, 10s guaranteed positional bonus.
    TrueNorth,
    /// 近战职能技：亲疏自行 (7548) — 120s CD, 6s anti-stagger + 15% damage mitigation.
    ArmsLength,
    /// 近战职能技：牵制 (7549) — 90s CD, 15s target damage-down (-10%).
    Feint,
    /// 近战职能技：扫腿 (7863) — 40s CD, high-poise stun/interruption kick.
    LegSweep,
}

impl SamSkill {
    pub const ALL: [SamSkill; 32] = [
        SamSkill::Hakaze,
        SamSkill::Jinpu,
        SamSkill::Gekko,
        SamSkill::Shifu,
        SamSkill::Kasha,
        SamSkill::Yukikaze,
        SamSkill::Fuga,
        SamSkill::Mangetsu,
        SamSkill::Oka,
        SamSkill::Enpi,
        SamSkill::Iaijutsu,
        SamSkill::TsubameGaeshi,
        SamSkill::HissatsuShinten,
        SamSkill::HissatsuKyuten,
        SamSkill::HissatsuGyoten,
        SamSkill::HissatsuYaten,
        SamSkill::HissatsuGuren,
        SamSkill::HissatsuSenei,
        SamSkill::Shoha,
        SamSkill::MeikyoShisui,
        SamSkill::Ikishoten,
        SamSkill::ThirdEye,
        SamSkill::HissatsuKaiten,
        SamSkill::OgiNamikiri,
        SamSkill::Zanshin,
        SamSkill::LimitBreak,
        SamSkill::SecondWind,
        SamSkill::Bloodbath,
        SamSkill::TrueNorth,
        SamSkill::ArmsLength,
        SamSkill::Feint,
        SamSkill::LegSweep,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn meta(self) -> SkillMeta {
        match self {
            SamSkill::Hakaze => SkillMeta {
                action_id: 7477,
                name_cn: "刃风",
                name_en: "Hakaze",
                is_gcd: true,
                kenki_cost: 0,
                cooldown_secs: 0.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::Jinpu => SkillMeta {
                action_id: 7478,
                name_cn: "阵风",
                name_en: "Jinpu",
                is_gcd: true,
                kenki_cost: 0,
                cooldown_secs: 0.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::Gekko => SkillMeta {
                action_id: 7481,
                name_cn: "月光",
                name_en: "Gekko",
                is_gcd: true,
                kenki_cost: 0,
                cooldown_secs: 0.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::Shifu => SkillMeta {
                action_id: 7479,
                name_cn: "士风",
                name_en: "Shifu",
                is_gcd: true,
                kenki_cost: 0,
                cooldown_secs: 0.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::Kasha => SkillMeta {
                action_id: 7482,
                name_cn: "花车",
                name_en: "Kasha",
                is_gcd: true,
                kenki_cost: 0,
                cooldown_secs: 0.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::Yukikaze => SkillMeta {
                action_id: 7480,
                name_cn: "雪风",
                name_en: "Yukikaze",
                is_gcd: true,
                kenki_cost: 0,
                cooldown_secs: 0.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::Fuga => SkillMeta {
                action_id: 7483,
                name_cn: "风雅",
                name_en: "Fuga",
                is_gcd: true,
                kenki_cost: 0,
                cooldown_secs: 0.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::Mangetsu => SkillMeta {
                action_id: 7484,
                name_cn: "满月",
                name_en: "Mangetsu",
                is_gcd: true,
                kenki_cost: 0,
                cooldown_secs: 0.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::Oka => SkillMeta {
                action_id: 7485,
                name_cn: "樱花",
                name_en: "Oka",
                is_gcd: true,
                kenki_cost: 0,
                cooldown_secs: 0.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::Enpi => SkillMeta {
                action_id: 7486,
                name_cn: "燕飞",
                name_en: "Enpi",
                is_gcd: true,
                kenki_cost: 0,
                cooldown_secs: 0.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::Iaijutsu => SkillMeta {
                action_id: 7867,
                name_cn: "居合术",
                name_en: "Iaijutsu",
                is_gcd: true,
                kenki_cost: 0,
                cooldown_secs: 0.0,
                max_charges: 1,
                cast_secs: 1.3,
            },
            SamSkill::TsubameGaeshi => SkillMeta {
                action_id: 16483,
                name_cn: "燕回返",
                name_en: "Tsubame-gaeshi",
                is_gcd: true,
                kenki_cost: 0,
                cooldown_secs: 0.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::HissatsuShinten => SkillMeta {
                action_id: 7490,
                name_cn: "必杀剑·震天",
                name_en: "Hissatsu: Shinten",
                is_gcd: false,
                kenki_cost: 25,
                cooldown_secs: 1.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::HissatsuKyuten => SkillMeta {
                action_id: 7491,
                name_cn: "必杀剑·九天",
                name_en: "Hissatsu: Kyuten",
                is_gcd: false,
                kenki_cost: 25,
                cooldown_secs: 1.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::HissatsuGyoten => SkillMeta {
                action_id: 7492,
                name_cn: "必杀剑·晓天",
                name_en: "Hissatsu: Gyoten",
                is_gcd: false,
                kenki_cost: 5,
                cooldown_secs: 5.0,
                max_charges: 2,
                cast_secs: 0.0,
            },
            SamSkill::HissatsuYaten => SkillMeta {
                action_id: 7493,
                name_cn: "必杀剑·夜天",
                name_en: "Hissatsu: Yaten",
                is_gcd: false,
                kenki_cost: 10,
                cooldown_secs: 10.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::HissatsuGuren => SkillMeta {
                action_id: 7496,
                name_cn: "必杀剑·红莲",
                name_en: "Hissatsu: Guren",
                is_gcd: false,
                kenki_cost: 25,
                cooldown_secs: 120.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::HissatsuSenei => SkillMeta {
                action_id: 16481,
                name_cn: "必杀剑·闪影",
                name_en: "Hissatsu: Senei",
                is_gcd: false,
                kenki_cost: 25,
                cooldown_secs: 120.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::Shoha => SkillMeta {
                action_id: 16487,
                name_cn: "照破",
                name_en: "Shoha",
                is_gcd: false,
                kenki_cost: 0,
                cooldown_secs: 15.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::MeikyoShisui => SkillMeta {
                action_id: 7499,
                name_cn: "明镜止水",
                name_en: "Meikyo Shisui",
                is_gcd: false,
                kenki_cost: 0,
                cooldown_secs: 55.0,
                max_charges: 2,
                cast_secs: 0.0,
            },
            SamSkill::Ikishoten => SkillMeta {
                action_id: 16482,
                name_cn: "意气冲天",
                name_en: "Ikishoten",
                is_gcd: false,
                kenki_cost: 0,
                cooldown_secs: 120.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::ThirdEye => SkillMeta {
                action_id: 7498,
                name_cn: "心眼",
                name_en: "Third Eye",
                is_gcd: false,
                kenki_cost: 0,
                cooldown_secs: 15.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::HissatsuKaiten => SkillMeta {
                action_id: 7494,
                name_cn: "必杀剑·回天",
                name_en: "Hissatsu: Kaiten",
                is_gcd: false,
                kenki_cost: 20,
                cooldown_secs: 1.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::OgiNamikiri => SkillMeta {
                action_id: 25781,
                name_cn: "奥义斩浪",
                name_en: "Ogi Namikiri",
                is_gcd: true,
                kenki_cost: 0,
                cooldown_secs: 0.0,
                max_charges: 1,
                cast_secs: 1.3,
            },
            SamSkill::Zanshin => SkillMeta {
                action_id: 36964,
                name_cn: "残心",
                name_en: "Zanshin",
                is_gcd: false,
                kenki_cost: 30,
                cooldown_secs: 1.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::LimitBreak => SkillMeta {
                action_id: 200,
                name_cn: "极限技",
                name_en: "Limit Break",
                is_gcd: true,
                kenki_cost: 0,
                cooldown_secs: 0.0,
                max_charges: 1,
                cast_secs: 2.0,
            },
            SamSkill::SecondWind => SkillMeta {
                action_id: 7541,
                name_cn: "内丹",
                name_en: "Second Wind",
                is_gcd: false,
                kenki_cost: 0,
                cooldown_secs: 120.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::Bloodbath => SkillMeta {
                action_id: 7542,
                name_cn: "浴血",
                name_en: "Bloodbath",
                is_gcd: false,
                kenki_cost: 0,
                cooldown_secs: 90.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::TrueNorth => SkillMeta {
                action_id: 7546,
                name_cn: "真北",
                name_en: "True North",
                is_gcd: false,
                kenki_cost: 0,
                cooldown_secs: 45.0,
                max_charges: 2,
                cast_secs: 0.0,
            },
            SamSkill::ArmsLength => SkillMeta {
                action_id: 7548,
                name_cn: "亲疏自行",
                name_en: "Arm's Length",
                is_gcd: false,
                kenki_cost: 0,
                cooldown_secs: 120.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::Feint => SkillMeta {
                action_id: 7549,
                name_cn: "牵制",
                name_en: "Feint",
                is_gcd: false,
                kenki_cost: 0,
                cooldown_secs: 90.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
            SamSkill::LegSweep => SkillMeta {
                action_id: 7863,
                name_cn: "扫腿",
                name_en: "Leg Sweep",
                is_gcd: false,
                kenki_cost: 0,
                cooldown_secs: 40.0,
                max_charges: 1,
                cast_secs: 0.0,
            },
        }
    }

    pub const fn from_action_id(action_id: u32) -> Option<Self> {
        match action_id {
            7477 | 36963 => Some(SamSkill::Hakaze),
            7478 => Some(SamSkill::Jinpu),
            7481 => Some(SamSkill::Gekko),
            7479 => Some(SamSkill::Shifu),
            7482 => Some(SamSkill::Kasha),
            7480 => Some(SamSkill::Yukikaze),
            7483 | 25780 => Some(SamSkill::Fuga),
            7484 => Some(SamSkill::Mangetsu),
            7485 => Some(SamSkill::Oka),
            7486 => Some(SamSkill::Enpi),
            7867 | 7489 | 7488 | 7487 | 36965 | 36966 => Some(SamSkill::Iaijutsu),
            16483 | 16484 | 16485 | 16486 | 36967 | 36968 => Some(SamSkill::TsubameGaeshi),
            7490 => Some(SamSkill::HissatsuShinten),
            7491 => Some(SamSkill::HissatsuKyuten),
            7492 => Some(SamSkill::HissatsuGyoten),
            7493 => Some(SamSkill::HissatsuYaten),
            7496 => Some(SamSkill::HissatsuGuren),
            16481 => Some(SamSkill::HissatsuSenei),
            16487 => Some(SamSkill::Shoha),
            7499 => Some(SamSkill::MeikyoShisui),
            16482 => Some(SamSkill::Ikishoten),
            7498 | 36962 => Some(SamSkill::ThirdEye),
            7494 => Some(SamSkill::HissatsuKaiten),
            25781 | 25782 => Some(SamSkill::OgiNamikiri),
            36964 => Some(SamSkill::Zanshin),
            200 | 201 | 7861 => Some(SamSkill::LimitBreak),
            7541 => Some(SamSkill::SecondWind),
            7542 => Some(SamSkill::Bloodbath),
            7546 => Some(SamSkill::TrueNorth),
            7548 => Some(SamSkill::ArmsLength),
            7549 => Some(SamSkill::Feint),
            7863 => Some(SamSkill::LegSweep),
            _ => None,
        }
    }

    /// Data-driven MMO auto-face flag: `false` ONLY for pure self-buffs/self-heals so popping
    /// utility buffs never snaps the player's facing angle; `true` for all offensive skills,
    /// `Feint`, `LegSweep`, `OgiNamikiri`, `Zanshin`, and `LimitBreak`.
    #[inline]
    pub const fn faces_target(self) -> bool {
        !matches!(
            self,
            SamSkill::MeikyoShisui
                | SamSkill::Ikishoten
                | SamSkill::ThirdEye
                | SamSkill::HissatsuKaiten
                | SamSkill::SecondWind
                | SamSkill::Bloodbath
                | SamSkill::TrueNorth
                | SamSkill::ArmsLength
        )
    }
}

/// Resolve whether an effective Samurai `action_id` should trigger MMO auto-face toward the active target.
#[inline]
pub const fn skill_faces_target(effective_action_id: u32) -> bool {
    match SamSkill::from_action_id(effective_action_id) {
        Some(skill) => skill.faces_target(),
        None => true,
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SkillMeta {
    pub action_id: u32,
    pub name_cn: &'static str,
    pub name_en: &'static str,
    pub is_gcd: bool,
    pub kenki_cost: u8,
    pub cooldown_secs: f32,
    pub max_charges: u8,
    pub cast_secs: f32,
}

/// Resolved 1/2/3-Sen Iaijutsu tier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IaijutsuVariant {
    /// 1 Sen -> 彼岸花 (DoT)
    Higanbana,
    /// 2 Sen -> 天下五剑 / 天道五剑 (AoE)
    TenkaGoken,
    /// 3 Sen -> 纷乱雪月花 / 天道雪月花 (Burst)
    MidareSetsugekka,
}

impl IaijutsuVariant {
    pub const fn from_sen_count(count: u8) -> Option<Self> {
        match count {
            1 => Some(Self::Higanbana),
            2 => Some(Self::TenkaGoken),
            3 => Some(Self::MidareSetsugekka),
            _ => None,
        }
    }

    /// Whether this Iaijutsu tier has a 7.0 `天道` enhanced form (2-Sen & 3-Sen only; 1-Sen Higanbana stays standard).
    #[inline]
    pub const fn supports_tendo(self) -> bool {
        matches!(self, Self::TenkaGoken | Self::MidareSetsugekka)
    }

    /// Whether completing this Iaijutsu grants the 7.0 `燕回返预备` (30s) Buff.
    /// Authentic CN 7.0 EXD (`Action[16483]`): `天下五剑`/`纷乱雪月花`/`天道五剑`/`天道雪月花` only (`彼岸花` excluded).
    #[inline]
    pub const fn supports_tsubame_ready(self) -> bool {
        matches!(self, Self::TenkaGoken | Self::MidareSetsugekka)
    }

    pub const fn iaijutsu_action_id(self) -> u32 {
        match self {
            Self::Higanbana => 7489,
            Self::TenkaGoken => 7488,
            Self::MidareSetsugekka => 7487,
        }
    }

    pub const fn iaijutsu_name_cn(self) -> &'static str {
        match self {
            Self::Higanbana => "彼岸花",
            Self::TenkaGoken => "天下五剑",
            Self::MidareSetsugekka => "纷乱雪月花",
        }
    }

    pub const fn tendo_iaijutsu_action_id(self) -> u32 {
        match self {
            Self::Higanbana => 7489,
            Self::TenkaGoken => 36965,
            Self::MidareSetsugekka => 36966,
        }
    }

    pub const fn tendo_iaijutsu_name_cn(self) -> &'static str {
        match self {
            Self::Higanbana => "彼岸花",
            Self::TenkaGoken => "天道五剑",
            Self::MidareSetsugekka => "天道雪月花",
        }
    }

    pub const fn resolved_iaijutsu_action_id(self, is_tendo: bool) -> u32 {
        if is_tendo {
            self.tendo_iaijutsu_action_id()
        } else {
            self.iaijutsu_action_id()
        }
    }

    pub const fn resolved_iaijutsu_name_cn(self, is_tendo: bool) -> &'static str {
        if is_tendo {
            self.tendo_iaijutsu_name_cn()
        } else {
            self.iaijutsu_name_cn()
        }
    }

    pub const fn kaeshi_action_id(self) -> u32 {
        match self {
            Self::Higanbana => 16484,
            Self::TenkaGoken => 16485,
            Self::MidareSetsugekka => 16486,
        }
    }

    pub const fn kaeshi_name_cn(self) -> &'static str {
        match self {
            Self::Higanbana => "回返彼岸花",
            Self::TenkaGoken => "回返五剑",
            Self::MidareSetsugekka => "回返雪月花",
        }
    }

    pub const fn tendo_kaeshi_action_id(self) -> u32 {
        match self {
            Self::Higanbana => 16484,
            Self::TenkaGoken => 36967,
            Self::MidareSetsugekka => 36968,
        }
    }

    pub const fn tendo_kaeshi_name_cn(self) -> &'static str {
        match self {
            Self::Higanbana => "回返彼岸花",
            Self::TenkaGoken => "天道回返五剑",
            Self::MidareSetsugekka => "天道回返雪月花",
        }
    }

    pub const fn resolved_kaeshi_action_id(self, is_tendo: bool) -> u32 {
        if is_tendo {
            self.tendo_kaeshi_action_id()
        } else {
            self.kaeshi_action_id()
        }
    }

    pub const fn resolved_kaeshi_name_cn(self, is_tendo: bool) -> &'static str {
        if is_tendo {
            self.tendo_kaeshi_name_cn()
        } else {
            self.kaeshi_name_cn()
        }
    }
}

/// Kind of active cast currently charging on the player cast bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActiveCastKind {
    Iaijutsu {
        variant: IaijutsuVariant,
        is_tendo: bool,
    },
    OgiNamikiri,
    LimitBreak {
        tier: u8,
        action_id: u32,
        name_cn: &'static str,
    },
}

impl ActiveCastKind {
    pub const fn action_id(self) -> u32 {
        match self {
            Self::Iaijutsu { variant, is_tendo } => variant.resolved_iaijutsu_action_id(is_tendo),
            Self::OgiNamikiri => 25781,
            Self::LimitBreak { action_id, .. } => action_id,
        }
    }

    pub const fn name_cn(self) -> &'static str {
        match self {
            Self::Iaijutsu { variant, is_tendo } => variant.resolved_iaijutsu_name_cn(is_tendo),
            Self::OgiNamikiri => "奥义斩浪",
            Self::LimitBreak { name_cn, .. } => name_cn,
        }
    }

    #[inline]
    pub const fn is_limit_break(self) -> bool {
        matches!(self, Self::LimitBreak { .. })
    }

    #[inline]
    pub const fn iaijutsu_variant(self) -> Option<IaijutsuVariant> {
        match self {
            Self::Iaijutsu { variant, .. } => Some(variant),
            _ => None,
        }
    }
}

/// Resolve Melee Limit Break `(action_id, name_cn, cast_secs)` for tier `1..=3`.
#[inline]
pub const fn resolve_limit_break_tier(tier: u8) -> Option<(u32, &'static str, f32)> {
    match tier {
        1 => Some((200, "勇猛烈斩", 2.0)),
        2 => Some((201, "刀光剑舞", 3.0)),
        3 => Some((7861, "生者必灭", 4.0)),
        _ => None,
    }
}
