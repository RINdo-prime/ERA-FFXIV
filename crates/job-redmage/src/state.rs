//! Pure, deterministic Red Mage casting and Balance Gauge state machine.
//!
//! Zero engine singletons or D3D12/memory dependencies — 100% unit-testable offline.
//! All numbers (cast time, recast, MP cost, mana deltas, trait levels, status durations)
//! come directly from local CN FFXIV `2026.11.03` SqPack (`Action.exd`, `Trait.exd`, `Status.exd`).

use er_ffxiv_core::combat::build_stats::PlayerBuildSnapshot;
use er_ffxiv_core::native_items::QuickBarSnapshot;
use er_ffxiv_core::plugin::CastInterruption;

use crate::{catalog, cycle::Cycle};

pub const MAX_MP: u32 = 10_000;
pub const MAX_MANA: u8 = 100;
pub const GCD_BASE_SECS: f32 = 2.5;
pub const QUEUE_WINDOW_SECS: f32 = 0.55;
pub const DUALCAST_DURATION_SECS: f32 = 15.0;
pub const VERFIRE_READY_DURATION_SECS: f32 = 30.0;
pub const MP_REGEN_TICK_SECS: f32 = 3.0;
pub const MP_REGEN_COMBAT: u32 = 200;
pub const MP_REGEN_OUT_OF_COMBAT: u32 = 600;
/// Verified FFXIV caster slidecast tail window (`<= 0.50s` remaining, after `>= 0.25s` cast elapsed):
/// player movement (`WASD` / left stick) inside this window does NOT cancel the cast and glides smoothly.
/// Roll (`is_dodging`) and HardControl ALWAYS interrupt even inside this window.
pub const SLIDECAST_WINDOW_SECS: f32 = 0.50;
pub const SLIDECAST_MIN_ELAPSED_SECS: f32 = 0.25;
pub const INTERRUPT_FLASH_SECS: f32 = 0.75;

/// Stable bindable actions. Derived actions replace these slots in the HUD and dispatcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum RdmSkill {
    Jolt = 7503,
    Verthunder = 7505,
    Veraero = 7507,
    Verfire = 7510,
    Verstone = 7511,
    Riposte = 7504,
    Zwerchhau = 7512,
    Redoublement = 7516,
    Moulinet = 7513,
    Reprise = 16529,
    VerthunderII = 16524,
    VeraeroII = 16525,
    Scatter = 7509,
    CorpsACorps = 7506,
    Displacement = 7515,
    Engagement = 16527,
    Fleche = 7517,
    ContreSixte = 7519,
    Acceleration = 7518,
    Embolden = 7520,
    Manafication = 7521,
    ViceOfThorns = 37005,
    Vercure = 7514,
    Swiftcast = 7561,
    LucidDreaming = 7562,
    Surecast = 7559,
    Addle = 7560,
    MagickBarrier = 25857,
    LimitBreak = 203,
}

impl RdmSkill {
    // Preserve row 3 keys 1 and 2 across both control presets.
    pub const HOTBAR: [(usize, Self); 29] = [
        (0, Self::Vercure),
        (1, Self::Swiftcast),
        (2, Self::LucidDreaming),
        (3, Self::Surecast),
        (4, Self::Addle),
        (5, Self::MagickBarrier),
        (6, Self::LimitBreak),
        (12, Self::VerthunderII),
        (13, Self::VeraeroII),
        (14, Self::Scatter),
        (15, Self::Moulinet),
        (16, Self::Reprise),
        (17, Self::Acceleration),
        (18, Self::Embolden),
        (19, Self::Manafication),
        (20, Self::ViceOfThorns),
        (21, Self::ContreSixte),
        (22, Self::Displacement),
        (23, Self::Engagement),
        (24, Self::Jolt),
        (25, Self::Verthunder),
        (26, Self::Veraero),
        (27, Self::Verfire),
        (28, Self::Verstone),
        (29, Self::Riposte),
        (30, Self::Zwerchhau),
        (31, Self::Redoublement),
        (32, Self::CorpsACorps),
        (33, Self::Fleche),
    ];

    pub const fn base_action_id(self) -> u32 {
        self as u32
    }

    pub fn from_base_action_id(id: u32) -> Option<Self> {
        match id {
            7524 | 37004 => Some(Self::Jolt),
            25855 => Some(Self::Verthunder),
            _ => Self::HOTBAR
                .iter()
                .find_map(|&(_, skill)| (skill.base_action_id() == id).then_some(skill)),
        }
    }

    pub fn slot_name_cn(self) -> &'static str {
        catalog::action(self.base_action_id())
            .expect("bindable action metadata")
            .name
    }
}

/// Trait-derived Red Mage upgrade caps mapped from Elden Ring Rune Level (`RL 1..=120+`) + `[F10]` overrides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RdmUnlockCaps {
    pub effective_level: u32,
    /// Max unlocked Limit Break tier (`0` < RL 35, `1` = RL 35..69, `2` = RL 70..81, `3` >= RL 82).
    pub max_lb_tier: u8,
    /// `Trait[195]` (Lv.62): Jolt `7503` -> Jolt II `7524`, Verthunder/Veraero potency 300 -> 360.
    pub trait_jolt_mastery_62: bool,
    /// `Trait[483]` (Lv.82): Verthunder `7505` -> Verthunder III `25855`, Veraero -> Veraero III.
    pub trait_verthunder3_82: bool,
    /// `Trait[484]` (Lv.84): Jolt II `7524` -> Jolt III `37004`.
    pub trait_jolt3_84: bool,
    /// `Trait[652]` (Lv.94): Verthunder III / Veraero III potency 380 -> 440, Verfire/Verstone -> 380.
    pub trait_potency_94: bool,
}

impl Default for RdmUnlockCaps {
    fn default() -> Self {
        Self::max_level()
    }
}

impl RdmUnlockCaps {
    /// Full Lv.100 Dawntrail 7.0 Red Mage + LB3 (RL 120+ / `[F10]` `unlock_all_skills`).
    pub const fn max_level() -> Self {
        Self::from_rune_level(120)
    }

    /// Construct caps directly from an FFXIV job level (`1..=100`).
    pub const fn from_level(level: u32) -> Self {
        let lvl = if level > 100 {
            100
        } else if level == 0 {
            1
        } else {
            level
        };
        let max_lb_tier = if lvl >= 70 {
            3
        } else if lvl >= 50 {
            2
        } else if lvl >= 30 {
            1
        } else {
            0
        };
        Self {
            effective_level: lvl,
            max_lb_tier,
            trait_jolt_mastery_62: lvl >= 62,
            trait_verthunder3_82: lvl >= 82,
            trait_jolt3_84: lvl >= 84,
            trait_potency_94: lvl >= 94,
        }
    }

    /// Monotonic Elden Ring Rune Level (`RL 1..=120+`) Red Mage progression & LB curve (`W09c`).
    ///
    /// - **RL 1** -> FFXIV `Lv.10`: playable starter core (`摇荡` / `赤闪雷` / `赤疾风` / `回刺` / `魔回刺` / `短兵相接` / `昏乱`)
    /// - **RL 10–30** (Limgrave / Stormveil): AoE (`散碎`/`赤震雷`/`赤烈风`), `醒梦`/`即刻咏唱`, `赤火炎`/`赤飞石`
    /// - **RL 35–70** (Liurnia / Caelid / Leyndell): `交击斩` + **LB1 @ RL 35**, `移转`/`交剑`, `飞刺`, `连攻`/`促进`,
    ///   `划圆斩`, `赤治疗`, `六分反击`, `鼓励`, `魔元化`, `震荡` + **LB2 @ RL 70**
    /// - **RL 78–120+** (Mountaintops / Haligtree / DLC): `赤核爆`/`赤神圣`, **LB3 @ RL 82**, `续斩`, `焦热`,
    ///   `赤暴雷`/`赤暴风`, `激荡`, `抗死`, `决断`, `荆棘环绕`, `显贵冲击`, `光芒四射` (Lv.100 @ RL 120+)
    pub const fn from_rune_level(rl: u32) -> Self {
        let clamped_rl = if rl == 0 {
            1
        } else if rl > 120 {
            120
        } else {
            rl
        };
        let lvl = 10 + ((clamped_rl - 1) * 90) / 119;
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
            effective_level: lvl,
            max_lb_tier,
            trait_jolt_mastery_62: lvl >= 62,
            trait_verthunder3_82: lvl >= 82,
            trait_jolt3_84: lvl >= 84,
            trait_potency_94: lvl >= 94,
        }
    }

    pub fn from_build(build: &PlayerBuildSnapshot) -> Self {
        match build.resolved_unlock_rl() {
            Some(u32::MAX) => Self::max_level(),
            Some(rl) => Self::from_rune_level(rl),
            None => Self::from_rune_level(1),
        }
    }

    /// Minimum Elden Ring Rune Level required to unlock `skill` (`1` = available from RL 1).
    pub fn required_rune_level(skill: RdmSkill) -> u32 {
        if skill == RdmSkill::LimitBreak {
            return 35;
        }
        let lv = u32::from(
            catalog::action(skill.base_action_id())
                .expect("bindable action metadata")
                .level,
        );
        if lv <= 10 {
            1
        } else {
            1 + ((lv - 10) * 119 + 89) / 90
        }
    }

    /// Check whether `skill` is unlocked under these capability flags.
    pub fn is_skill_unlocked(self, skill: RdmSkill) -> bool {
        if skill == RdmSkill::LimitBreak {
            return self.max_lb_tier > 0;
        }
        let lv = u32::from(
            catalog::action(skill.base_action_id())
                .expect("bindable action metadata")
                .level,
        );
        self.effective_level >= lv
    }

    /// Count how many of the 29 Red Mage hotbar skills are unlocked under `self`.
    pub fn unlocked_skill_count(self) -> usize {
        RdmSkill::HOTBAR
            .iter()
            .filter(|&&(_, skill)| self.is_skill_unlocked(skill))
            .count()
    }

    /// Progression-normalized kit-density multiplier (`1.786` at RL 1 / Lv.10 -> `0.671` at RL 120+ / Lv.100).
    ///
    /// Mirrors `SamuraiUnlockCaps::kit_balance_mult()` (`W07c` Gate c): FFXIV Red Mage raw PPS grows
    /// ~2.66x from starter Lv.10 (`~106 PPS`) to full Lv.100 (`~282 PPS`) via Jolt/Verthunder upgrades,
    /// enchanted melee, Verflare/Scorch/Resolution finishers, and oGCD weaves, whereas Elden Ring weapon AR
    /// already scales with upgrades and Rune Level. Normalizing by unlocked offensive kit density keeps
    /// Red Mage sustained dummy DPS cleanly aligned (`~188–190 eff PPS`, `~0.97x–0.98x` of Samurai W07c,
    /// `~1.15x–1.22x` of same-gear vanilla weapons) from Limgrave (`RL 1–30`) through Endgame (`RL 120–150`).
    pub fn kit_balance_mult(self) -> f32 {
        let lv = self.effective_level;
        let mut density = 0.560f32;
        if lv >= 26 {
            density += 0.016; // Verfire proc
        }
        if lv >= 30 {
            density += 0.024; // Verstone proc
        }
        if lv >= 35 {
            density += 0.015; // Enchanted Zwerchhau
        }
        if lv >= 40 {
            density += 0.030; // Displacement / Engagement
        }
        if lv >= 45 {
            density += 0.105; // Fleche (480 / 25s)
        }
        if lv >= 50 {
            density += 0.030; // Enchanted Redoublement + Acceleration
        }
        if lv >= 56 {
            density += 0.055; // Contre Sixte (420 / 45s)
        }
        if lv >= 58 {
            density += 0.015; // Embolden (+10% magic burst)
        }
        if lv >= 60 {
            density += 0.025; // Manafication free melee combo
        }
        if lv >= 62 {
            density += 0.150; // Trait[195]: Jolt II + Verthunder/Veraero/Verfire/Verstone upgrade
        }
        if lv >= 68 {
            density += 0.055; // Verflare / Verholy (650)
        }
        if lv >= 80 {
            density += 0.045; // Scorch (750)
        }
        if lv >= 82 {
            density += 0.015; // Verthunder III / Veraero III (380)
        }
        if lv >= 84 {
            density += 0.040; // Jolt III (360) + Verfire/Verstone (340)
        }
        if lv >= 90 {
            density += 0.055; // Resolution (850)
        }
        if lv >= 92 {
            density += 0.065; // Vice of Thorns (950 oGCD)
        }
        if lv >= 94 {
            density += 0.060; // Trait[652]: Verthunder/Veraero III (440), Verfire/Verstone (380)
        }
        if lv >= 96 {
            density += 0.025; // Grand Impact (600)
        }
        if lv >= 100 {
            density += 0.105; // Prefulgence (1200 oGCD)
        }
        // RL 1..20 (Lv.10..24): density = 0.560 -> 1.786
        // RL 30 (Lv.31):        density = 0.600 -> 1.667
        // RL 70 (Lv.62):        density = 1.025 -> 0.976
        // RL 120+ (Lv.100):     density = 1.490 -> 0.671
        (1.0 / density).clamp(0.60, 1.85)
    }

    /// Resolve level traits without any active combat effects.
    pub fn resolve(self, skill: RdmSkill) -> ResolvedSpell {
        let id = Cycle::default().resolve(skill.base_action_id(), self.effective_level, 0, 0);
        ResolvedSpell::for_action(skill, id, self.effective_level)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedSpell {
    pub skill: RdmSkill,
    pub action_id: u32,
    pub name_cn: &'static str,
    pub cast_secs: f32,
    pub mp_cost: u32,
    pub potency: u32,
    pub trait_enhanced_potency: bool,
    pub black_mana_gain: u8,
    pub white_mana_gain: u8,
    pub verfire_proc_chance_pct: u8,
    pub cast_vfx_cache_id: u32,
}

impl ResolvedSpell {
    fn for_action(skill: RdmSkill, action_id: u32, level: u32) -> Self {
        let data = catalog::action(action_id).expect("resolved action metadata");
        let (black_mana_gain, white_mana_gain) = match action_id {
            7503 | 7524 | 37004 => (2, 2),
            7505 | 25855 => (6, 0),
            7507 | 25856 => (0, 6),
            7510 => (5, 0),
            7511 => (0, 5),
            7509 | 16526 | 37006 => (3, 3),
            16524 => (7, 0),
            16525 => (0, 7),
            7525 => (11, 0),
            7526 => (0, 11),
            16530 | 25858 => (4, 4),
            _ => (0, 0),
        };
        Self {
            skill,
            action_id,
            name_cn: data.name,
            cast_secs: data.cast_secs(),
            mp_cost: data.mp_cost(),
            potency: action_potency(action_id, level, false),
            trait_enhanced_potency: match action_id {
                7505 | 7507 => level >= 62,
                25855 | 25856 => level >= 94,
                7510 | 7511 => level >= 62,
                _ => false,
            },
            black_mana_gain,
            white_mana_gain,
            verfire_proc_chance_pct: if matches!(action_id, 7505 | 25855) && level >= 26 {
                50
            } else {
                0
            },
            cast_vfx_cache_id: match action_id {
                7503 | 7524 | 37004 => crate::assets::ACTION_RDM_CAST_VFX_JOLT,
                7505 | 25855 => crate::assets::ACTION_RDM_CAST_VFX_THUNDER,
                _ => 40_000 + action_id,
            },
        }
    }
}

pub(crate) fn action_potency(id: u32, level: u32, combo: bool) -> u32 {
    match id {
        7503 => 170,
        7524 => 280,
        37004 => 360,
        7505 | 7507 if level >= 62 => 360,
        7505 | 7507 => 300,
        25855 | 25856 if level >= 94 => 440,
        25855 | 25856 => 380,
        7510 | 7511 if level >= 94 => 380,
        7510 | 7511 if level >= 84 => 340,
        7510 | 7511 if level >= 62 => 300,
        7510 | 7511 => 260,
        7504 => 130,
        7512 if combo => 150,
        7516 if combo => 230,
        7512 | 7516 | 16529 => 100,
        7513 => 60,
        7527 | 45960 => 340,
        7528 | 45961 if combo => 380,
        7529 | 45962 if combo => 560,
        7528 | 7529 | 45961 | 45962 => 190,
        7530 => 130,
        37002 => 140,
        37003 => 150,
        7506 => 130,
        7515 | 16527 => 180,
        7517 => 480,
        7519 => 420,
        7509 => 120,
        16524 | 16525 => 140,
        16526 => 210,
        16528 => 420,
        7525 | 7526 => 650,
        16530 => 750,
        25858 => 850,
        37005 => 950,
        37006 => 600,
        37007 => 1200,
        7514 => 350,
        203 => 1650,
        204 => 3600,
        // The job-specific ActionTransient[7862] is blank. Use the local caster LB3
        // ActionTransient[205] potency for the equivalent tier.
        7862 => 6150,
        _ => 0,
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActiveSpellCast {
    pub spell: ResolvedSpell,
    pub elapsed: f32,
    pub duration: f32,
    pub slidecast_moved: bool,
}

impl ActiveSpellCast {
    #[inline]
    pub fn remaining(&self) -> f32 {
        (self.duration - self.elapsed).max(0.0)
    }

    #[inline]
    pub fn progress(&self) -> f32 {
        if self.duration <= 1e-4 {
            1.0
        } else {
            (self.elapsed / self.duration).clamp(0.0, 1.0)
        }
    }

    #[inline]
    pub fn in_slidecast_window(&self) -> bool {
        self.spell.skill != RdmSkill::LimitBreak
            && self.duration > SLIDECAST_WINDOW_SECS
            && self.elapsed >= SLIDECAST_MIN_ELAPSED_SECS
            && self.remaining() <= SLIDECAST_WINDOW_SECS
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StartedSpellCast {
    pub spell: ResolvedSpell,
    pub duration: f32,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExecutedSpell {
    pub spell: ResolvedSpell,
    pub was_instant_dualcast: bool,
    pub granted_dualcast: bool,
    pub completed_via_slidecast: bool,
    pub procced_verfire_ready: bool,
    pub mp_spent: u32,
    pub black_mana_delta: u8,
    pub white_mana_delta: u8,
    pub combo: bool,
    pub damage_multiplier: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RejectReason {
    Locked,
    Prerequisite,
    Cooldown,
    GcdBusy,
    AlreadyCasting,
    InsufficientMp,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CastOutcome {
    CastStarted(StartedSpellCast),
    Executed(ExecutedSpell),
    Queued(RdmSkill),
    Rejected(RejectReason),
}

#[derive(Debug, Clone, Default)]
pub struct RdmTickEvents {
    pub completed_cast: Option<ExecutedSpell>,
    pub cast_interrupted: Option<(ResolvedSpell, CastInterruption)>,
    pub slidecast_preserved_this_tick: bool,
    pub dequeued_cast_start: Option<StartedSpellCast>,
    pub dequeued_execution: Option<ExecutedSpell>,
}

#[derive(Debug, Clone)]
pub struct RdmSlotSnapshot {
    pub skill: RdmSkill,
    pub effective_action_id: u32,
    pub effective_name_cn: &'static str,
    pub mp_cost: u32,
    pub usable: bool,
    pub proc_highlighted: bool,
    pub queued: bool,
    pub locked: bool,
    pub required_rl: u32,
    pub enabled_level: u8,
    pub is_gcd: bool,
    pub combo: bool,
    pub cooldown_remaining: f32,
    pub cooldown_total: f32,
}

#[derive(Debug, Clone, Default)]
pub struct RdmHudSnapshot {
    pub effective_level: u32,
    pub mp: u32,
    pub max_mp: u32,
    pub black_mana: u8,
    pub white_mana: u8,
    pub mana_stacks: u8,
    pub magicked_swordplay: bool,
    pub dualcast_remaining: f32,
    pub verfire_ready_remaining: f32,
    pub verstone_ready_remaining: f32,
    pub gcd_remaining: f32,
    pub gcd_total: f32,
    pub active_cast: Option<ActiveSpellCast>,
    pub interrupt_flash_remaining: f32,
    pub last_interrupt_label: &'static str,
    pub slots: Vec<RdmSlotSnapshot>,
    pub quick_items: QuickBarSnapshot,
}

/// Complete deterministic Stage-1 Red Mage state machine.
#[derive(Debug, Clone)]
pub struct RedMageState {
    caps: RdmUnlockCaps,
    mp: u32,
    mp_regen_accum: f32,
    black_mana: u8,
    white_mana: u8,
    dualcast_remaining: f32,
    verfire_ready_remaining: f32,
    gcd_remaining: f32,
    active_cast: Option<ActiveSpellCast>,
    queued_skill: Option<RdmSkill>,
    interrupt_flash_remaining: f32,
    last_interrupt_label: &'static str,
    proc_rng_state: u32,
    cycle: Cycle,
    cooldowns: [f32; 74],
    in_combat: bool,
    limit_break_tier: u8,
    pub completed_hardcasts: u64,
    pub completed_dualcasts: u64,
    pub completed_slidecasts: u64,
    pub interrupted_casts: u64,
}

impl Default for RedMageState {
    fn default() -> Self {
        Self::new()
    }
}

impl RedMageState {
    pub fn new() -> Self {
        Self {
            caps: RdmUnlockCaps::from_level(100),
            mp: MAX_MP,
            mp_regen_accum: 0.0,
            black_mana: 0,
            white_mana: 0,
            dualcast_remaining: 0.0,
            verfire_ready_remaining: 0.0,
            gcd_remaining: 0.0,
            active_cast: None,
            queued_skill: None,
            interrupt_flash_remaining: 0.0,
            last_interrupt_label: "",
            proc_rng_state: 0x5244_4D01,
            cycle: Cycle::default(),
            cooldowns: [0.0; 74],
            in_combat: false,
            limit_break_tier: 0,
            completed_hardcasts: 0,
            completed_dualcasts: 0,
            completed_slidecasts: 0,
            interrupted_casts: 0,
        }
    }

    pub fn set_caps(&mut self, caps: RdmUnlockCaps) {
        self.caps = caps;
    }

    pub(crate) fn set_limit_break_tier(&mut self, tier: u8) {
        self.limit_break_tier = tier;
    }

    /// Effective Limit Break tier clamped by the current RL progression cap (`0..=3`).
    #[inline]
    pub fn effective_lb_tier(&self) -> u8 {
        self.limit_break_tier.min(self.caps.max_lb_tier)
    }

    #[inline]
    pub fn caps(&self) -> RdmUnlockCaps {
        self.caps
    }

    #[inline]
    pub fn mp(&self) -> u32 {
        self.mp
    }

    #[inline]
    pub fn max_mp(&self) -> u32 {
        MAX_MP
    }

    #[inline]
    pub fn black_mana(&self) -> u8 {
        self.black_mana
    }

    #[inline]
    pub fn white_mana(&self) -> u8 {
        self.white_mana
    }

    #[inline]
    pub fn dualcast_remaining(&self) -> f32 {
        self.dualcast_remaining
    }

    #[inline]
    pub fn has_dualcast(&self) -> bool {
        self.dualcast_remaining > 0.0
    }

    #[inline]
    pub fn verfire_ready_remaining(&self) -> f32 {
        self.verfire_ready_remaining
    }

    #[inline]
    pub fn gcd_remaining(&self) -> f32 {
        self.gcd_remaining
    }

    #[inline]
    pub fn active_cast(&self) -> Option<ActiveSpellCast> {
        self.active_cast
    }

    #[inline]
    pub fn is_casting(&self) -> bool {
        self.active_cast.is_some()
    }

    pub(crate) fn surecast_remaining(&self) -> f32 {
        self.cycle.surecast
    }

    pub(crate) fn magick_barrier_remaining(&self) -> f32 {
        self.cycle.magick_barrier
    }

    pub(crate) fn clear_temp_defense(&mut self) {
        self.cycle.surecast = 0.0;
        self.cycle.magick_barrier = 0.0;
    }

    pub(crate) fn additional_statuses(&self) -> [(er_ffxiv_core::ffxiv_assets::HudSprite, f32); 10] {
        use crate::assets::sprites::*;
        [
            (STATUS_ACCELERATION, self.cycle.acceleration),
            (STATUS_EMBOLDEN, self.cycle.embolden),
            (STATUS_SWORDPLAY, if self.cycle.magicked_swordplay > 0 { self.cycle.swordplay_remaining } else { 0.0 }),
            (STATUS_THORNS, self.cycle.thorn_ready),
            (STATUS_GRAND_IMPACT, self.cycle.grand_impact_ready),
            (STATUS_PREFULGENCE, self.cycle.prefulgence_ready),
            (STATUS_SWIFTCAST, self.cycle.swiftcast),
            (STATUS_LUCID, self.cycle.lucid_dreaming),
            (STATUS_SURECAST, self.cycle.surecast),
            (STATUS_MAGICK_BARRIER, self.cycle.magick_barrier),
        ]
    }

    #[inline]
    pub fn in_slidecast_window(&self) -> bool {
        self.active_cast.is_some_and(|c| c.in_slidecast_window())
    }

    pub fn clear_queued_action(&mut self) {
        self.queued_skill = None;
    }

    pub fn grant_dualcast_for_debug(&mut self) {
        self.dualcast_remaining = DUALCAST_DURATION_SECS;
    }

    pub fn reset_resources_for_debug(&mut self) {
        self.mp = MAX_MP;
        self.black_mana = 0;
        self.white_mana = 0;
        self.dualcast_remaining = 0.0;
        self.verfire_ready_remaining = 0.0;
        self.gcd_remaining = 0.0;
        self.active_cast = None;
        self.queued_skill = None;
        self.cycle = Cycle::default();
        self.cooldowns = [0.0; 74];
    }

    pub fn cancel_cast_and_clear_queue(&mut self) -> bool {
        let had = self.active_cast.is_some() || self.queued_skill.is_some();
        if self.active_cast.take().is_some() {
            self.gcd_remaining = 0.0;
        }
        self.queued_skill = None;
        had
    }

    fn roll_proc_pct(&mut self, chance_pct: u8) -> bool {
        if chance_pct == 0 {
            return false;
        }
        if chance_pct >= 100 {
            return true;
        }
        // Deterministic xorshift32
        let mut x = self.proc_rng_state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.proc_rng_state = x;
        (x % 100) < u32::from(chance_pct)
    }

    pub fn resolve(&self, skill: RdmSkill) -> ResolvedSpell {
        let level = self.caps.effective_level;
        if skill == RdmSkill::LimitBreak {
            let id = match self.effective_lb_tier() {
                3 => 7862,
                2 => 204,
                _ => 203,
            };
            return ResolvedSpell::for_action(skill, id, level);
        }
        let id = self.cycle.resolve(
            skill.base_action_id(),
            level,
            self.black_mana,
            self.white_mana,
        );
        ResolvedSpell::for_action(skill, id, level)
    }

    fn recast(&self, data: &catalog::ActionData) -> (f32, u8) {
        let charges = match data.id {
            7518 if self.caps.effective_level >= 88 => 2,
            _ => data.charges.max(1),
        };
        (data.recast_secs(), charges)
    }

    fn check_action(
        &self,
        spell: ResolvedSpell,
        data: &catalog::ActionData,
    ) -> Result<(), RejectReason> {
        if self.caps.effective_level < u32::from(data.level) {
            return Err(RejectReason::Locked);
        }
        if spell.skill == RdmSkill::LimitBreak {
            if self.caps.max_lb_tier == 0 {
                return Err(RejectReason::Locked);
            }
            if self.effective_lb_tier() == 0 {
                return Err(RejectReason::Prerequisite);
            }
        }
        if !self.cycle.prerequisite(
            spell.action_id,
            self.verfire_ready_remaining > 0.0,
            self.in_combat,
        ) {
            return Err(RejectReason::Prerequisite);
        }
        if self.mp < spell.mp_cost {
            return Err(RejectReason::InsufficientMp);
        }
        if data.is_ability() {
            let (seconds, charges) = self.recast(data);
            if self.cooldowns[data.cooldown as usize] > seconds * f32::from(charges - 1) {
                return Err(RejectReason::Cooldown);
            }
        }
        Ok(())
    }

    pub(crate) fn confirm_hit(&mut self, action_id: u32) {
        self.cycle.confirm_hit(action_id, self.caps.effective_level);
    }

    /// Attempt to execute or buffer the hotbar action.
    pub fn try_cast(&mut self, skill: RdmSkill) -> CastOutcome {
        let spell = self.resolve(skill);
        let data = catalog::action(spell.action_id).expect("resolved action metadata");
        if let Err(reason) = self.check_action(spell, data) {
            return CastOutcome::Rejected(reason);
        }

        if let Some(active) = self.active_cast {
            if active.remaining() <= QUEUE_WINDOW_SECS {
                self.queued_skill = Some(skill);
                return CastOutcome::Queued(skill);
            }
            return CastOutcome::Rejected(RejectReason::AlreadyCasting);
        }

        if self.gcd_remaining > 0.0 && !data.is_ability() {
            if self.gcd_remaining <= QUEUE_WINDOW_SECS {
                self.queued_skill = Some(skill);
                return CastOutcome::Queued(skill);
            }
            return CastOutcome::Rejected(RejectReason::GcdBusy);
        }

        self.start_or_execute_spell(spell)
    }

    fn start_or_execute_spell(&mut self, spell: ResolvedSpell) -> CastOutcome {
        let data = catalog::action(spell.action_id).expect("resolved action metadata");
        if let Err(reason) = self.check_action(spell, data) {
            return CastOutcome::Rejected(reason);
        }

        let (recast, _) = self.recast(data);
        if data.is_ability() {
            self.cooldowns[data.cooldown as usize] += recast;
            return CastOutcome::Executed(self.settle_spell(spell, false, false, false));
        }

        let accelerated = self.cycle.acceleration_applies(spell.action_id);
        let consumes_instant = spell.skill != RdmSkill::LimitBreak;
        let swiftcast = consumes_instant
            && spell.cast_secs > 0.0 && self.cycle.swiftcast > 0.0 && !accelerated;
        let consumed_dualcast =
            consumes_instant && spell.cast_secs > 0.0 && self.has_dualcast() && !accelerated && !swiftcast;
        self.gcd_remaining = recast;
        if spell.cast_secs <= 0.0 || consumed_dualcast || swiftcast || accelerated {
            if swiftcast {
                self.cycle.swiftcast = 0.0;
            }
            self.dualcast_remaining = 0.0;
            let exec = self.settle_spell(spell, consumed_dualcast, false, false);
            return CastOutcome::Executed(exec);
        }

        // Begin hardcast: starts GCD immediately (FFXIV caster semantics), MP spent on completion.
        self.active_cast = Some(ActiveSpellCast {
            spell,
            elapsed: 0.0,
            duration: spell.cast_secs,
            slidecast_moved: false,
        });
        CastOutcome::CastStarted(StartedSpellCast {
            spell,
            duration: spell.cast_secs,
        })
    }

    fn settle_spell(
        &mut self,
        mut spell: ResolvedSpell,
        was_instant_dualcast: bool,
        grant_dualcast: bool,
        completed_via_slidecast: bool,
    ) -> ExecutedSpell {
        let id = spell.action_id;
        let data = catalog::action(id).expect("resolved action metadata");
        let combo = self.cycle.in_combo(id);
        let level = self.caps.effective_level;
        spell.potency = action_potency(id, level, combo);
        let accelerated = self.cycle.acceleration_applies(id);
        if accelerated {
            self.cycle.acceleration = 0.0;
            if matches!(id, 7509 | 16526) {
                spell.potency += 50;
            }
        }
        if data.cost_type == 43 {
            let cost = self.cycle.mana_cost(id, data.cost as u8);
            self.black_mana = self.black_mana.saturating_sub(cost);
            self.white_mana = self.white_mana.saturating_sub(cost);
        }
        let proc_chance = match id {
            7505 | 25855 if level >= 26 => {
                if accelerated {
                    100
                } else {
                    50
                }
            }
            7507 | 25856 if level >= 30 => {
                if accelerated {
                    100
                } else {
                    50
                }
            }
            7525 if level >= 26 => {
                if self.white_mana > self.black_mana {
                    100
                } else {
                    20
                }
            }
            7526 if level >= 30 => {
                if self.black_mana > self.white_mana {
                    100
                } else {
                    20
                }
            }
            _ => 0,
        };
        let white_proc = matches!(id, 7507 | 25856 | 7526);
        self.mp = self.mp.saturating_sub(spell.mp_cost);
        self.black_mana = self
            .black_mana
            .saturating_add(spell.black_mana_gain)
            .min(MAX_MANA);
        self.white_mana = self
            .white_mana
            .saturating_add(spell.white_mana_gain)
            .min(MAX_MANA);
        if grant_dualcast {
            self.dualcast_remaining = DUALCAST_DURATION_SECS;
            self.completed_hardcasts = self.completed_hardcasts.saturating_add(1);
        } else if was_instant_dualcast {
            self.completed_dualcasts = self.completed_dualcasts.saturating_add(1);
        }
        if completed_via_slidecast {
            self.completed_slidecasts = self.completed_slidecasts.saturating_add(1);
        }
        let procced = self.roll_proc_pct(proc_chance);
        if id == 7510 {
            self.verfire_ready_remaining = 0.0;
        }
        if procced && white_proc {
            self.cycle.verstone_ready = VERFIRE_READY_DURATION_SECS;
        } else if procced {
            self.verfire_ready_remaining = VERFIRE_READY_DURATION_SECS;
        }
        let damage_multiplier =
            if self.cycle.embolden > 0.0 && (data.category == 2 || data.cost_type == 43) {
                1.1
            } else {
                1.0
            };
        if spell.skill != RdmSkill::LimitBreak {
            self.cycle.on_action(id, level, data.is_ability(), combo);
        }
        ExecutedSpell {
            spell,
            was_instant_dualcast,
            granted_dualcast: grant_dualcast,
            completed_via_slidecast,
            procced_verfire_ready: procced && !white_proc,
            mp_spent: spell.mp_cost,
            black_mana_delta: spell.black_mana_gain,
            white_mana_delta: spell.white_mana_gain,
            combo,
            damage_multiplier,
        }
    }

    /// Advance timers, MP regeneration, cast bar, W08c/W09b interruption grading, slidecast,
    /// and pre-input queue.
    pub fn tick(
        &mut self,
        dt_sec: f32,
        interruption: Option<CastInterruption>,
        in_combat: bool,
    ) -> RdmTickEvents {
        let mut ev = RdmTickEvents::default();
        let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec.clamp(0.0, 0.25)
        } else {
            0.0
        };

        // 1. Decay timers
        self.in_combat = in_combat;
        self.cycle.advance(dt);
        for cooldown in &mut self.cooldowns {
            *cooldown = (*cooldown - dt).max(0.0);
        }
        self.gcd_remaining = (self.gcd_remaining - dt).max(0.0);
        self.dualcast_remaining = (self.dualcast_remaining - dt).max(0.0);
        self.verfire_ready_remaining = (self.verfire_ready_remaining - dt).max(0.0);
        self.interrupt_flash_remaining = (self.interrupt_flash_remaining - dt).max(0.0);

        // 2. Native FFXIV 3.0s MP regeneration tick
        self.mp_regen_accum += dt;
        while self.mp_regen_accum >= MP_REGEN_TICK_SECS {
            self.mp_regen_accum -= MP_REGEN_TICK_SECS;
            let regen = if in_combat {
                MP_REGEN_COMBAT
            } else {
                MP_REGEN_OUT_OF_COMBAT
            } + if self.cycle.lucid_dreaming > 0.0 {
                550
            } else {
                0
            };
            self.mp = self.mp.saturating_add(regen).min(MAX_MP);
        }

        // 3. Active cast progression & W08c interruption grading + W09b slidecast tail window
        if let Some(mut active) = self.active_cast {
            let should_interrupt = match interruption {
                Some(CastInterruption::HardControl) => Some(CastInterruption::HardControl),
                Some(CastInterruption::Roll) => Some(CastInterruption::Roll),
                Some(CastInterruption::Movement) => {
                    if active.in_slidecast_window() {
                        active.slidecast_moved = true;
                        ev.slidecast_preserved_this_tick = true;
                        None
                    } else {
                        Some(CastInterruption::Movement)
                    }
                }
                None => None,
            };

            if let Some(reason) = should_interrupt {
                self.queued_skill = None;
                self.active_cast = None;
                self.gcd_remaining = 0.0;
                self.interrupt_flash_remaining = INTERRUPT_FLASH_SECS;
                self.last_interrupt_label = match reason {
                    CastInterruption::HardControl => "强控打断",
                    CastInterruption::Roll => "翻滚打断",
                    CastInterruption::Movement => "移动打断",
                };
                self.interrupted_casts = self.interrupted_casts.saturating_add(1);
                ev.cast_interrupted = Some((active.spell, reason));
            } else {
                active.elapsed += dt;
                if active.elapsed >= active.duration {
                    self.active_cast = None;
                    let spell = active.spell;
                    if self.mp >= spell.mp_cost {
                        // Completing a hardcast spell grants Dualcast (`Trait[216]`)!
                        let grant_dualcast = spell.skill != RdmSkill::LimitBreak;
                        let exec = self.settle_spell(spell, false, grant_dualcast, active.slidecast_moved);
                        ev.completed_cast = Some(exec);
                    }
                } else {
                    self.active_cast = Some(active);
                }
            }
        } else if interruption == Some(CastInterruption::HardControl) {
            self.queued_skill = None;
        }

        // 4. Drain pre-input queue when both cast & GCD are free
        if self.active_cast.is_none()
            && self.gcd_remaining <= 0.0
            && interruption != Some(CastInterruption::HardControl)
        {
            if let Some(q_skill) = self.queued_skill.take() {
                let spell = self.resolve(q_skill);
                match self.start_or_execute_spell(spell) {
                    CastOutcome::CastStarted(s) => ev.dequeued_cast_start = Some(s),
                    CastOutcome::Executed(e) => ev.dequeued_execution = Some(e),
                    _ => {}
                }
            }
        }

        ev
    }

    pub fn snapshot(&self, quick_items: QuickBarSnapshot) -> RdmHudSnapshot {
        let slots = RdmSkill::HOTBAR
            .iter()
            .map(|&(_, skill)| {
                let sp = self.resolve(skill);
                let data = catalog::action(sp.action_id).expect("resolved action metadata");
                let usable = self.check_action(sp, data).is_ok() && self.active_cast.is_none();
                let proc_highlighted = (skill != RdmSkill::LimitBreak && sp.cast_secs > 0.0 && self.has_dualcast())
                    || (sp.action_id == 7510 && self.verfire_ready_remaining > 0.0)
                    || (sp.action_id == 7511 && self.cycle.verstone_ready > 0.0)
                    || matches!(sp.action_id, 7525 | 7526 | 16530 | 25858 | 37006 | 37007);
                let (recast, charges) = self.recast(data);
                let locked = !self.caps.is_skill_unlocked(skill);
                let required_rl = RdmUnlockCaps::required_rune_level(skill);
                RdmSlotSnapshot {
                    skill,
                    effective_action_id: sp.action_id,
                    effective_name_cn: sp.name_cn,
                    mp_cost: sp.mp_cost,
                    usable,
                    proc_highlighted,
                    queued: self.queued_skill == Some(skill),
                    locked,
                    required_rl,
                    enabled_level: data.level,
                    is_gcd: !data.is_ability(),
                    combo: self.cycle.in_combo(sp.action_id),
                    cooldown_remaining: if data.is_ability() {
                        (self.cooldowns[data.cooldown as usize] - recast * f32::from(charges - 1))
                            .max(0.0)
                    } else {
                        self.gcd_remaining
                    },
                    cooldown_total: recast,
                }
            })
            .collect();

        RdmHudSnapshot {
            effective_level: self.caps.effective_level,
            mp: self.mp,
            max_mp: MAX_MP,
            black_mana: self.black_mana,
            white_mana: self.white_mana,
            mana_stacks: self.cycle.stacks(),
            magicked_swordplay: self.cycle.magicked_swordplay > 0,
            dualcast_remaining: self.dualcast_remaining,
            verfire_ready_remaining: self.verfire_ready_remaining,
            verstone_ready_remaining: self.cycle.verstone_ready,
            gcd_remaining: self.gcd_remaining,
            gcd_total: GCD_BASE_SECS,
            active_cast: self.active_cast,
            interrupt_flash_remaining: self.interrupt_flash_remaining,
            last_interrupt_label: self.last_interrupt_label,
            slots,
            quick_items,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limit_break_cast_does_not_use_dualcast_and_interrupt_preserves_it() {
        let mut state = RedMageState::new();
        assert_eq!(
            state.try_cast(RdmSkill::LimitBreak),
            CastOutcome::Rejected(RejectReason::Prerequisite)
        );
        state.set_limit_break_tier(2);
        state.grant_dualcast_for_debug();
        let CastOutcome::CastStarted(started) = state.try_cast(RdmSkill::LimitBreak) else {
            panic!("LB2 must begin a hardcast");
        };
        assert_eq!((started.spell.action_id, started.duration), (204, 3.0));
        for _ in 0..11 {
            state.tick(0.25, None, true);
        }
        assert!(!state.in_slidecast_window());
        let tick = state.tick(0.1, Some(CastInterruption::Movement), true);
        assert!(tick.cast_interrupted.is_some());
        assert!(state.has_dualcast());
        assert_eq!(state.mp(), MAX_MP);

        state.set_limit_break_tier(3);
        let CastOutcome::CastStarted(started) = state.try_cast(RdmSkill::LimitBreak) else {
            panic!("LB3 must use its own cast time");
        };
        assert_eq!(
            (started.spell.action_id, started.duration, started.spell.potency),
            (7862, 4.5, 6150)
        );
    }

    #[test]
    fn displacement_and_engagement_spend_the_same_two_charges() {
        let mut state = RedMageState::new();
        for skill in [RdmSkill::Displacement, RdmSkill::Engagement] {
            assert!(matches!(state.try_cast(skill), CastOutcome::Executed(_)));
        }
        assert_eq!(
            state.try_cast(RdmSkill::Displacement),
            CastOutcome::Rejected(RejectReason::Cooldown)
        );
        assert!(matches!(
            state.try_cast(RdmSkill::CorpsACorps),
            CastOutcome::Executed(_)
        ));
        for _ in 0..140 {
            state.tick(0.25, None, true);
        }
        assert!(matches!(
            state.try_cast(RdmSkill::Engagement),
            CastOutcome::Executed(_)
        ));
    }

    #[test]
    fn enchanted_melee_spends_gauge_and_requires_three_hit_confirmations() {
        let mut state = RedMageState::new();
        state.black_mana = 50;
        state.white_mana = 50;
        for (skill, id, remaining) in [
            (RdmSkill::Riposte, 7527, 30),
            (RdmSkill::Zwerchhau, 7528, 15),
            (RdmSkill::Redoublement, 7529, 0),
        ] {
            let before = state.cycle.stacks();
            let CastOutcome::Executed(exec) = state.try_cast(skill) else { panic!("{id} unavailable") };
            assert_eq!(exec.spell.action_id, id);
            assert_eq!((state.black_mana, state.white_mana), (remaining, remaining));
            assert_eq!(state.cycle.stacks(), before);
            state.confirm_hit(id);
            for _ in 0..10 { state.tick(0.25, None, true); }
        }
        assert_eq!(state.resolve(RdmSkill::Verthunder).action_id, 7525);
        for (skill, id) in [(RdmSkill::Verthunder, 7525), (RdmSkill::Jolt, 16530), (RdmSkill::Jolt, 25858)] {
            let CastOutcome::Executed(exec) = state.try_cast(skill) else { panic!("{id} unavailable") };
            assert_eq!(exec.spell.action_id, id);
            state.confirm_hit(id);
            for _ in 0..10 { state.tick(0.25, None, true); }
        }
        assert_eq!((state.black_mana, state.white_mana), (19, 8));
        assert_eq!(state.resolve(RdmSkill::Jolt).action_id, 37004);
    }

    #[test]
    fn acceleration_and_verstone_prerequisite_use_the_same_dispatch() {
        let mut state = RedMageState::new();
        assert_eq!(state.try_cast(RdmSkill::Verstone), CastOutcome::Rejected(RejectReason::Prerequisite));
        assert!(matches!(state.try_cast(RdmSkill::Acceleration), CastOutcome::Executed(_)));
        assert_eq!(state.resolve(RdmSkill::Jolt).action_id, 37006);
        assert!(matches!(state.try_cast(RdmSkill::Veraero), CastOutcome::Executed(_)));
        for _ in 0..10 { state.tick(0.25, None, true); }
        assert!(matches!(state.try_cast(RdmSkill::Verstone), CastOutcome::CastStarted(_)));
    }

    #[test]
    fn interrupted_cast_discards_queued_thunder_without_spending_mp() {
        for reason in [
            CastInterruption::Movement,
            CastInterruption::Roll,
            CastInterruption::HardControl,
        ] {
            let mut state = RedMageState::new();
            assert!(matches!(
                state.try_cast(RdmSkill::Jolt),
                CastOutcome::CastStarted(_)
            ));
            // t=1.5 nominal may round onto the slidecast boundary. Set the
            // pre-tick time directly inside the queue window and before slidecast.
            state.active_cast.as_mut().unwrap().elapsed = 1.475;
            assert!(matches!(
                state.try_cast(RdmSkill::Verthunder),
                CastOutcome::Queued(_)
            ));

            let events = state.tick(0.016, Some(reason), true);
            assert!(events.cast_interrupted.is_some());
            assert!(events.dequeued_cast_start.is_none(), "{reason:?}");
            assert!(events.dequeued_execution.is_none());
            assert!(!state.is_casting());
            assert_eq!(state.mp(), MAX_MP);
            assert!(!state.has_dualcast());
            assert!(state.tick(0.016, None, true).dequeued_cast_start.is_none());
        }
    }

    #[test]
    fn level_traits_upgrade_jolt_and_verthunder_faithfully() {
        let lv10 = RdmUnlockCaps::from_level(10);
        assert_eq!(lv10.resolve(RdmSkill::Jolt).action_id, 7503);
        assert_eq!(lv10.resolve(RdmSkill::Jolt).potency, 170);
        assert_eq!(lv10.resolve(RdmSkill::Verthunder).action_id, 7505);
        assert_eq!(lv10.resolve(RdmSkill::Verthunder).potency, 300);

        let lv62 = RdmUnlockCaps::from_level(62);
        assert_eq!(lv62.resolve(RdmSkill::Jolt).action_id, 7524);
        assert_eq!(lv62.resolve(RdmSkill::Jolt).potency, 280);
        assert_eq!(lv62.resolve(RdmSkill::Verthunder).action_id, 7505);
        assert_eq!(lv62.resolve(RdmSkill::Verthunder).potency, 360);

        let lv82 = RdmUnlockCaps::from_level(82);
        assert_eq!(lv82.resolve(RdmSkill::Jolt).action_id, 7524);
        assert_eq!(lv82.resolve(RdmSkill::Verthunder).action_id, 25855);
        assert_eq!(lv82.resolve(RdmSkill::Verthunder).potency, 380);

        let lv84 = RdmUnlockCaps::from_level(84);
        assert_eq!(lv84.resolve(RdmSkill::Jolt).action_id, 37004);
        assert_eq!(lv84.resolve(RdmSkill::Jolt).potency, 360);
        assert_eq!(lv84.resolve(RdmSkill::Verthunder).potency, 380);

        let lv94 = RdmUnlockCaps::from_level(94);
        assert_eq!(lv94.resolve(RdmSkill::Verthunder).action_id, 25855);
        assert_eq!(lv94.resolve(RdmSkill::Verthunder).potency, 440);
    }

    #[test]
    fn jolt_hardcast_grants_dualcast_and_instant_verthunder_consumes_it_with_exact_resources() {
        let mut st = RedMageState::new();
        st.set_caps(RdmUnlockCaps::from_level(100));

        // 1. Cast Jolt III (2.0s cast, 200 MP, +2B/+2W)
        match st.try_cast(RdmSkill::Jolt) {
            CastOutcome::CastStarted(s) => {
                assert_eq!(s.spell.action_id, 37004);
                assert!((s.duration - 2.0).abs() < 1e-4);
            }
            other => panic!("expected CastStarted, got {other:?}"),
        }
        assert_eq!(
            st.mp(),
            10_000,
            "MP must NOT be deducted before cast completion"
        );
        assert!(!st.has_dualcast());

        // Advance 2.0s -> completes Jolt III, deducts 200 MP, +2B/+2W, grants Dualcast (15s), 0.5s GCD left
        let mut completed = None;
        for _ in 0..20 {
            let ev = st.tick(0.1, None, true);
            if let Some(c) = ev.completed_cast {
                completed = Some(c);
            }
        }
        let exec1 = completed.expect("Jolt III must complete at 2.0s");
        assert_eq!(exec1.spell.action_id, 37004);
        assert!(exec1.granted_dualcast);
        assert!(!exec1.was_instant_dualcast);
        assert_eq!(st.mp(), 9_800);
        assert_eq!(st.black_mana(), 2);
        assert_eq!(st.white_mana(), 2);
        assert!(st.has_dualcast());
        assert!((st.gcd_remaining() - 0.5).abs() < 0.05);

        // 2. Queue Verthunder III during remaining 0.5s GCD -> fires INSTANTLY via Dualcast!
        assert_eq!(
            st.try_cast(RdmSkill::Verthunder),
            CastOutcome::Queued(RdmSkill::Verthunder)
        );
        let mut instant_exec = None;
        for _ in 0..6 {
            let ev = st.tick(0.1, None, true);
            if let Some(e) = ev.dequeued_execution {
                instant_exec = Some(e);
            }
        }
        let exec2 =
            instant_exec.expect("Dualcast Verthunder III must fire instantly when GCD finishes");
        assert_eq!(exec2.spell.action_id, 25855);
        assert!(exec2.was_instant_dualcast);
        assert!(
            !exec2.granted_dualcast,
            "instant Dualcast spell must NOT re-grant Dualcast"
        );
        assert!(!st.has_dualcast());
        assert_eq!(st.mp(), 9_500);
        assert_eq!(st.black_mana(), 8);
        assert_eq!(st.white_mana(), 2);
    }

    #[test]
    fn cast_interruption_grading_and_slidecast_tail_window_behave_accurately() {
        let mut st = RedMageState::new();
        st.set_caps(RdmUnlockCaps::from_level(50)); // 摇荡 7503 (2.0s)

        // A. Movement at t=0.6s (remaining 1.4s > 0.5s slidecast window) -> INTERRUPTED, MP & GCD refunded!
        assert!(matches!(
            st.try_cast(RdmSkill::Jolt),
            CastOutcome::CastStarted(_)
        ));
        for _ in 0..6 {
            let ev = st.tick(0.1, None, true);
            assert!(ev.cast_interrupted.is_none());
        }
        assert!(!st.in_slidecast_window());
        let ev_move = st.tick(0.1, Some(CastInterruption::Movement), true);
        assert_eq!(
            ev_move.cast_interrupted.unwrap().1,
            CastInterruption::Movement
        );
        assert!(!st.is_casting());
        assert_eq!(st.mp(), 10_000);
        assert_eq!(st.gcd_remaining(), 0.0);

        // B. Movement inside slidecast window (t=1.6s, remaining 0.4s <= 0.5s) -> PRESERVED & completes!
        assert!(matches!(
            st.try_cast(RdmSkill::Jolt),
            CastOutcome::CastStarted(_)
        ));
        for _ in 0..16 {
            st.tick(0.1, None, true);
        }
        assert!(st.in_slidecast_window());
        let mut slide_done = None;
        let mut preserved = false;
        for _ in 0..5 {
            let ev = st.tick(0.1, Some(CastInterruption::Movement), true);
            assert!(
                ev.cast_interrupted.is_none(),
                "movement inside slidecast tail must NOT cancel cast"
            );
            preserved |= ev.slidecast_preserved_this_tick;
            if let Some(c) = ev.completed_cast {
                slide_done = Some(c);
            }
        }
        assert!(preserved);
        let done = slide_done.expect("slidecast Jolt must still complete");
        assert!(done.completed_via_slidecast);
        assert!(done.granted_dualcast);
        assert_eq!(st.completed_slidecasts, 1);

        // C. Roll inside slidecast window -> STILL INTERRUPTS!
        st.reset_resources_for_debug();
        assert!(matches!(
            st.try_cast(RdmSkill::Jolt),
            CastOutcome::CastStarted(_)
        ));
        for _ in 0..16 {
            st.tick(0.1, None, true);
        }
        assert!(st.in_slidecast_window());
        let ev_roll = st.tick(0.1, Some(CastInterruption::Roll), true);
        assert_eq!(ev_roll.cast_interrupted.unwrap().1, CastInterruption::Roll);
        assert!(!st.is_casting());

        // D. HardControl inside slidecast window -> STILL INTERRUPTS & clears queue!
        st.reset_resources_for_debug();
        assert!(matches!(
            st.try_cast(RdmSkill::Jolt),
            CastOutcome::CastStarted(_)
        ));
        for _ in 0..16 {
            st.tick(0.1, None, true);
        }
        assert_eq!(
            st.try_cast(RdmSkill::Verthunder),
            CastOutcome::Queued(RdmSkill::Verthunder)
        );
        let ev_hc = st.tick(0.1, Some(CastInterruption::HardControl), true);
        assert_eq!(
            ev_hc.cast_interrupted.unwrap().1,
            CastInterruption::HardControl
        );
        assert!(!st.is_casting());
        let ev_after = st.tick(0.1, None, true);
        assert!(ev_after.dequeued_cast_start.is_none() && ev_after.dequeued_execution.is_none());
    }
}
