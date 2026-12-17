//! Read-only HUD snapshot contract exported by `job-samurai` for both the compact debug verifier
//! and authentic FFXIV `.tex` HUD rendering.

use super::actions::{ActiveCastKind, IaijutsuVariant, SamSkill};
pub use er_ffxiv_core::native_items::{QuickBarSnapshot, QuickItemKind, QuickItemSlot};

/// Active player cast bar state (Iaijutsu / Ogi Namikiri / Limit Break).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CastBarSnapshot {
    pub kind: ActiveCastKind,
    pub variant: Option<IaijutsuVariant>,
    pub action_id: u32,
    pub name_cn: &'static str,
    pub elapsed: f32,
    pub duration: f32,
    pub progress: f32,
}

/// Per-skill live readiness, cooldown, charges, and dynamic morph info.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkillSlotSnapshot {
    pub skill: SamSkill,
    pub effective_action_id: u32,
    pub effective_name_cn: &'static str,
    pub is_gcd: bool,
    pub kenki_cost: u8,
    pub cooldown_remaining: f32,
    pub cooldown_total: f32,
    pub charges: u8,
    pub max_charges: u8,
    pub usable: bool,
    pub combo_highlighted: bool,
    pub proc_highlighted: bool,
    /// `true` when locked by the active Rune Level progression curve (`W07c` Gate b).
    pub locked: bool,
    /// Minimum Rune Level required to unlock this skill (`1` = unlocked from start).
    pub required_rl: u32,
}

/// Frozen read-only snapshot exported every frame by `SamuraiStateMachine` for debug UI
/// and authentic FFXIV `.tex` gauges + hotbars.
#[derive(Debug, Clone, PartialEq)]
pub struct SamuraiHudSnapshot {
    // Sen (三闪)
    pub sen_setsu: bool,
    pub sen_getsu: bool,
    pub sen_ka: bool,
    pub sen_count: u8,
    // Kenki & Meditation (剑气 / 剑压)
    pub kenki: u8,
    pub kenki_max: u8,
    pub meditation: u8,
    pub meditation_max: u8,
    // Core Buffs & DoT timers (seconds remaining; 0.0 = inactive)
    pub fugetsu_remaining: f32,
    pub fuka_remaining: f32,
    pub meikyo_stacks: u8,
    pub meikyo_remaining: f32,
    pub enhanced_enpi_remaining: f32,
    pub third_eye_remaining: f32,
    pub third_eye_procced: bool,
    pub higanbana_dot_remaining: f32,
    // W07b 6.0/7.0 + Kaiten + Role Action Buff timers
    pub kaiten_remaining: f32,
    /// FFXIV 7.0 `燕回返预备` (`Status[3852]`, 30s) granted by Tenka Goken / Midare Setsugekka / Tendo forms.
    pub tsubame_ready_remaining: f32,
    pub ogi_ready_remaining: f32,
    pub kaeshi_namikiri_remaining: f32,
    pub zanshin_ready_remaining: f32,
    pub tendo_remaining: f32,
    pub tengentsu_upgraded: bool,
    pub tengentsu_hot_remaining: f32,
    pub bloodbath_remaining: f32,
    pub true_north_remaining: f32,
    pub arms_length_remaining: f32,
    // Combo & GCD
    pub combo_remaining: f32,
    pub gcd_remaining: f32,
    pub gcd_total: f32,
    // Dynamic morph IDs & names
    pub iaijutsu_variant: Option<IaijutsuVariant>,
    pub iaijutsu_action_id: u32,
    pub iaijutsu_name_cn: &'static str,
    pub tsubame_variant: Option<IaijutsuVariant>,
    pub tsubame_action_id: u32,
    pub tsubame_name_cn: &'static str,
    pub lb_tier: u8,
    // Cast bar & recent interrupt feedback
    pub cast: Option<CastBarSnapshot>,
    pub interrupt_flash_remaining: f32,
    pub last_interrupt_kind: Option<ActiveCastKind>,
    // Queue & highlights
    pub queued_skill: Option<SamSkill>,
    pub combo_highlighted: Vec<SamSkill>,
    pub skills: Vec<SkillSlotSnapshot>,
    // Native Elden Ring quick items
    pub quick_items: QuickBarSnapshot,
}

impl SamuraiHudSnapshot {
    pub fn skill_slot(&self, skill: SamSkill) -> Option<&SkillSlotSnapshot> {
        self.skills.get(skill.index())
    }
}
