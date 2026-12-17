//! Cross-job FFXIV combat pacing engine (`W06e` Gate b):
//! high poise against ordinary enemy auto-attacks, Option-B Omen/heavy-mechanic penalty,
//! strict `1.00x` environmental isolation, and reversible bidirectional TTK scaling.
//!
//! Verified via read-only ER 1.16 disassembly:
//! - Approved Path 2 single MinHook on `CSChrDamageModule::ApplyAttackImpl` (`RVA 0x449E10`,
//!   the sole internal callee of `CSChrDamageModule::ApplyAttack` @ `0x444BD0`), installed via
//!   existing `hudhook::mh` (0 new crates, D3D12 hook budget strictly `3/4`, `d3d12_hooks.rs` &
//!   `input_hooks.rs` untouched).
//! - Pre-install SHA-256 + 16-byte prologue verification, full `catch_unwind` + one-shot kill-switch.
//! - Zero disk `regulation.bin` / `.sl2` modification; instant 100% passthrough on `VanillaFallback`
//!   dormancy, `[F8]` hide, "原版魂系难度" (`1.00x`) preset, loading/cutscene, or fault.
//! - Strictly job-agnostic: zero Samurai skill IDs or job-specific hardcoding.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::mem;
use std::panic;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

use eldenring::cs::ChrIns;
use glam::Vec3;
use hudhook::mh::{MH_ApplyQueued, MH_Initialize, MhHook, MH_STATUS};
use parking_lot::Mutex;
use windows::core::PCSTR;
use windows::Win32::System::LibraryLoader::GetModuleHandleA;

use crate::combat::target::{is_valid_user_ptr, resolve_chr_display_name, TargetHandleKey};
use crate::combat::telegraph_probe::{ActiveEnemyTelegraph, TelegraphPhase, TelegraphSourceKind};
use crate::combat::world_scan::{is_explicit_friendly_or_neutral_team, is_friendly_or_ghost_chr_type};
use crate::integrity::EXPECTED_ELDENRING_SHA256;
use crate::{logging, overlay};
use super::{events, party, shield_pool::ShieldHit};

/// Verified ER 1.16 (`eldenring.exe` SHA-256 `f9118fea...ffb328`) RVA & 16-byte prologue of
/// `CSChrDamageModule::ApplyAttackImpl` (sole callee of `ApplyAttack @ 0x444BD0` at `0x444D1A`).
pub const RVA_APPLY_ATTACK_IMPL: usize = 0x449E10;
pub const PROLOGUE_APPLY_ATTACK_IMPL: [u8; 16] = [
    0x48, 0x89, 0x5C, 0x24, 0x08, // mov qword ptr [rsp+8], rbx
    0x55, // push rbp
    0x56, // push rsi
    0x57, // push rdi
    0x41, 0x54, // push r12
    0x41, 0x55, // push r13
    0x41, 0x56, // push r14
    0x41, 0x57, // push r15
];

/// Verified `ChrAttackData` (`0x270` bytes) field offsets (ER 1.16 read-only audit).
const OFF_DAMAGE_LEVEL: usize = 0x024;
const OFF_ATK_PARAM_ID: usize = 0x040;
const OFF_THROW_FLAG: usize = 0x0D9;
const OFF_POISE_DAMAGE: usize = 0x100;
const OFF_BULLET_OWNER_PTR: usize = 0x1D8;
const OFF_POST_DEFENSE_MULTS: usize = 0x1E8;
const OFF_KNOCKBACK_MULT: usize = 0x200;
const OFF_FINAL_DAMAGE: usize = 0x228;

/// Verified `CSChrActionFlagModule` guard-active bit (`*(action_flag + 0x40) & 0x40`, `0x447ADF`).
const ACTION_FLAG_GUARD_OFFSET: usize = 0x40;
const ACTION_FLAG_GUARD_BIT: u8 = 0x40;

/// Safe clamping bounds for user-configurable combat pacing multipliers (`er_ffxiv_combat.toml`).
pub const AUTO_ATTACK_MULT_MIN: f32 = 0.10;
pub const AUTO_ATTACK_MULT_MAX: f32 = 5.00;
pub const OMEN_DAMAGE_MULT_MIN: f32 = 0.25;
pub const OMEN_DAMAGE_MULT_MAX: f32 = 5.00;
pub const PLAYER_OUTGOING_MULT_MIN: f32 = 0.20;
pub const PLAYER_OUTGOING_MULT_MAX: f32 = 5.00;
pub const PLAYER_POISE_MULT_MIN: f32 = 0.50;
pub const PLAYER_POISE_MULT_MAX: f32 = 10.00;

/// Grace windows linking `W06d` Option B Omens to active hit-frames & in-flight projectiles.
pub const MELEE_OMEN_GRACE_SECS: f32 = 0.55;
pub const BULLET_OMEN_GRACE_SECS: f32 = 3.50;
const MAX_RECENT_OMENS: usize = 32;
const MAX_PENDING_TAKEN_EVENTS: usize = 64;

/// High-level combat pacing difficulty presets (`[F10]` one-click switch + TOML persisted).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CombatPacingPreset {
    /// Default FFXIV combat feel: 0.20x ordinary damage and 1.05x Omen damage,
    /// with hostile hit reactions suppressed except for grabs and native guard reactions.
    #[default]
    FfxivStandard,
    /// One-click instant fallback to 100% vanilla Elden Ring difficulty (`1.00x`, zero poise override).
    VanillaSouls,
    /// High-stakes Savage-like preset: 0.65x auto-attacks, 1.35x Omen/mechanic punishment, 0.80x outgoing.
    SavageHighThreat,
    /// User-customized sliders deviating from built-in presets.
    Custom,
}

impl CombatPacingPreset {
    pub const fn key(self) -> &'static str {
        match self {
            Self::FfxivStandard => "ffxiv_standard",
            Self::VanillaSouls => "vanilla_souls",
            Self::SavageHighThreat => "savage_high_threat",
            Self::Custom => "custom",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ffxiv_standard" | "ffxiv" | "standard" => Some(Self::FfxivStandard),
            "vanilla_souls" | "vanilla" | "souls" => Some(Self::VanillaSouls),
            "savage_high_threat" | "savage" | "high" => Some(Self::SavageHighThreat),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    pub const fn label_cn(self) -> &'static str {
        match self {
            Self::FfxivStandard => "FFXIV 标准节奏（默认）",
            Self::VanillaSouls => "原版魂系难度（1.00x）",
            Self::SavageHighThreat => "零式高难机制",
            Self::Custom => "自定义微调",
        }
    }

    pub const fn to_config(self) -> CombatPacingConfig {
        match self {
            Self::FfxivStandard => CombatPacingConfig {
                preset: Self::FfxivStandard,
                poise_resist_auto_attack: true,
                auto_attack_damage_mult: 0.20,
                omen_damage_mult: 1.05,
                player_outgoing_mult: 1.65,
                player_poise_mult: 3.00,
            },
            Self::VanillaSouls => CombatPacingConfig {
                preset: Self::VanillaSouls,
                poise_resist_auto_attack: false,
                auto_attack_damage_mult: 1.00,
                omen_damage_mult: 1.00,
                player_outgoing_mult: 1.00,
                player_poise_mult: 1.00,
            },
            Self::SavageHighThreat => CombatPacingConfig {
                preset: Self::SavageHighThreat,
                poise_resist_auto_attack: true,
                auto_attack_damage_mult: 0.65,
                omen_damage_mult: 1.35,
                player_outgoing_mult: 0.80,
                player_poise_mult: 1.25,
            },
            Self::Custom => CombatPacingConfig {
                preset: Self::Custom,
                poise_resist_auto_attack: true,
                auto_attack_damage_mult: 0.20,
                omen_damage_mult: 1.05,
                player_outgoing_mult: 1.65,
                player_poise_mult: 3.00,
            },
        }
    }
}

/// Complete cross-job combat pacing configuration (pure, Copy, TOML-serializable).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CombatPacingConfig {
    pub preset: CombatPacingPreset,
    /// Resist flinch from ordinary hostile attacks. The Standard preset also resists Omen reactions.
    pub poise_resist_auto_attack: bool,
    /// Post-defense linear incoming damage multiplier on ordinary non-Omen enemy auto-attacks.
    pub auto_attack_damage_mult: f32,
    /// Post-defense linear incoming damage multiplier on `W06d` Option B orange Omens, throws, and heavy hits.
    pub omen_damage_mult: f32,
    /// Post-defense linear outgoing player damage pacing multiplier (applied in `damage_bridge.rs`).
    pub player_outgoing_mult: f32,
    /// Defensive player poise multiplier (`0.50x..=10.00x`, default `1.50x`): divides incoming
    /// enemy `poise_damage (+0x100)` by `player_poise_mult` inside ER's native `CSChrSuperArmorModule`.
    pub player_poise_mult: f32,
}

impl Default for CombatPacingConfig {
    fn default() -> Self {
        CombatPacingPreset::FfxivStandard.to_config()
    }
}

impl CombatPacingConfig {
    pub fn sanitized(self) -> Self {
        let def = Self::default();
        let auto_m = if self.auto_attack_damage_mult.is_finite() {
            self.auto_attack_damage_mult
                .clamp(AUTO_ATTACK_MULT_MIN, AUTO_ATTACK_MULT_MAX)
        } else {
            def.auto_attack_damage_mult
        };
        let omen_m = if self.omen_damage_mult.is_finite() {
            self.omen_damage_mult
                .clamp(OMEN_DAMAGE_MULT_MIN, OMEN_DAMAGE_MULT_MAX)
        } else {
            def.omen_damage_mult
        };
        let out_m = if self.player_outgoing_mult.is_finite() {
            self.player_outgoing_mult
                .clamp(PLAYER_OUTGOING_MULT_MIN, PLAYER_OUTGOING_MULT_MAX)
        } else {
            def.player_outgoing_mult
        };
        let poise_m = if self.player_poise_mult.is_finite() {
            self.player_poise_mult
                .clamp(PLAYER_POISE_MULT_MIN, PLAYER_POISE_MULT_MAX)
        } else {
            def.player_poise_mult
        };
        let mut out = Self {
            preset: self.preset,
            poise_resist_auto_attack: self.poise_resist_auto_attack,
            auto_attack_damage_mult: auto_m,
            omen_damage_mult: omen_m,
            player_outgoing_mult: out_m,
            player_poise_mult: poise_m,
        };
        out.preset = out.infer_matching_preset();
        out
    }

    pub fn infer_matching_preset(&self) -> CombatPacingPreset {
        let approx = |a: f32, b: f32| (a - b).abs() < 1e-3;
        for cand in [
            CombatPacingPreset::FfxivStandard,
            CombatPacingPreset::VanillaSouls,
            CombatPacingPreset::SavageHighThreat,
        ] {
            let ref_cfg = cand.to_config();
            if self.poise_resist_auto_attack == ref_cfg.poise_resist_auto_attack
                && approx(self.auto_attack_damage_mult, ref_cfg.auto_attack_damage_mult)
                && approx(self.omen_damage_mult, ref_cfg.omen_damage_mult)
                && approx(self.player_outgoing_mult, ref_cfg.player_outgoing_mult)
                && approx(self.player_poise_mult, ref_cfg.player_poise_mult)
            {
                return cand;
            }
        }
        CombatPacingPreset::Custom
    }

    /// Returns `true` when every pacing override is neutral (`1.00x` & poise off) so the hook
    /// performs pure zero-modification passthrough.
    #[inline]
    pub fn is_vanilla_passthrough(&self) -> bool {
        !self.poise_resist_auto_attack
            && (self.auto_attack_damage_mult - 1.0).abs() < 1e-3
            && (self.omen_damage_mult - 1.0).abs() < 1e-3
            && (self.player_outgoing_mult - 1.0).abs() < 1e-3
            && (self.player_poise_mult - 1.0).abs() < 1e-3
    }
}

/// 5-way classification of every incoming hit reaching `CSChrDamageModule::ApplyAttackImpl`.
///
/// `W06d-R2` Gate 3 strict invariant: ONLY hits matching an actually rendered visible Omen
/// (`ctx.matched_w06d_omen == true`) may receive `omen_damage_mult (+15%)` or `"橙圈重罚"`.
/// Unwarned heavy hits (`UnwarnedHeavyHit`) keep their vanilla un-poisable stagger/launch
/// WITHOUT any `+15%` damage penalty or `"橙圈重罚"` ChatLog text!
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncomingHitCategory {
    /// Non-hostile / map hazard / fall / status / self -> strictly `1.00x` untouched.
    Environmental,
    /// Grab catch or throw damage tick (`throw_flag != 0 || is_throw_tick`) -> stagger untouched;
    /// applies `omen_damage_mult` ONLY when a visible Omen matched, otherwise `1.00x`.
    ThrowGrab,
    /// Explicitly matched a visible rendered `W06d` Option B ground Omen -> `omen_damage_mult` (+15%),
    /// stagger untouched.
    VisibleOmenMechanic,
    /// Unwarned heavy hit (`matched_w06d_omen == false`, high `damage_level` or high poise) ->
    /// preserves vanilla un-poisable stagger/launch, damage capped at `<= 1.00x` (uses
    /// `auto_attack_damage_mult.min(1.0)`), NEVER penalized with `+15%` or `"橙圈重罚"`.
    UnwarnedHeavyHit,
    /// Ordinary light/medium hostile auto-attack -> auto-attack mitigation + resist flinch when not guarding.
    PlainAutoAttack,
}

impl IncomingHitCategory {
    pub const fn short_tag(self) -> &'static str {
        match self {
            Self::Environmental => "Env",
            Self::ThrowGrab => "Throw",
            Self::VisibleOmenMechanic => "Omen",
            Self::UnwarnedHeavyHit => "HeavyUnwarned",
            Self::PlainAutoAttack => "AutoAtk",
        }
    }
}

/// Cross-job active defensive buff descriptor returned by a `JobPlugin` pre-hit hook
/// (e.g. Samurai `ThirdEye` -> `("心眼", 0.90)`). Strictly zero job IDs inside `er-ffxiv-core`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ActiveJobMitigation {
    pub label: &'static str,
    /// Multiplicative incoming damage factor in `(0.10..=1.00)` (e.g. `0.90` = 10% mitigation).
    pub damage_mult: f32,
}

pub type PeekJobMitigationFn = fn() -> Option<ActiveJobMitigation>;
pub type CommitJobMitigationFn = fn(final_damage_taken: i32, mitigated_hp: i32);

/// Cross-job temporary player defensive / anti-knockback buff (e.g. Melee Role `亲疏自行` Arm's Length).
/// 100% job-agnostic: cleared automatically on dormancy, `[F8]` hide, world exit, or expiry.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerTempDefense {
    pub active: bool,
    /// Incoming damage multiplier in `(0.20..=1.00]` (`1.0` = no extra damage reduction).
    pub damage_mult: f32,
    /// Optional factor for the four nonphysical ER damage channels.
    pub magic_damage_mult: Option<f32>,
    /// When `true`, suppresses flinch/knockback on ALL non-throw hostile hits (including heavy AoEs).
    pub resist_all_knockback: bool,
    pub label: &'static str,
}

impl Default for PlayerTempDefense {
    fn default() -> Self {
        Self {
            active: false,
            damage_mult: 1.0,
            magic_damage_mult: None,
            resist_all_knockback: false,
            label: "",
        }
    }
}

/// Cross-job temporary enemy outgoing damage debuff (e.g. Melee Role `牵制` Feint 15s `-10%`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EnemyDamageDebuff {
    pub handle: TargetHandleKey,
    /// Multiplier applied to outgoing damage from `handle` (e.g. `0.90` = `-10%`).
    pub damage_mult: f32,
    /// Overrides `damage_mult` for the four nonphysical channels when present.
    magic_damage_mult: Option<f32>,
    pub remaining_secs: f32,
    pub label: &'static str,
}

const MAX_ENEMY_DAMAGE_DEBUFFS: usize = 16;

/// Pure input context describing one incoming hit on the player (100% unit-testable offline).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IncomingHitContext {
    pub attacker_is_hostile_chr: bool,
    pub throw_flag: u8,
    pub is_throw_tick: bool,
    pub damage_level: u8,
    pub poise_damage: f32,
    pub matched_w06d_omen: bool,
    pub player_is_guarding: bool,
}

/// Pure, deterministic settlement plan computed BEFORE ER's damage formula & HP deduction run.
#[derive(Debug, Clone, PartialEq)]
pub struct IncomingHitDecision {
    pub category: IncomingHitCategory,
    /// Pacing-only linear multiplier (`1.00` for Environmental or Vanilla).
    pub pacing_mult: f32,
    /// Combined linear multiplier (`pacing_mult * job_mitigation_mult`) written into `attack_data + 0x1E8..+0x1FC`.
    pub total_damage_mult: f32,
    /// When `true`, zero `damage_level (+0x24)`, `poise_damage (+0x100)`, and `knockback_mult (+0x200)`.
    pub suppress_flinch: bool,
    /// Linear multiplier applied to incoming `poise_damage (+0x100)` (`1.0 / player_poise_mult` on
    /// non-suppressed hostile hits; `0.0` when `suppress_flinch`; `1.0` for Environmental/Throw).
    pub incoming_poise_damage_mult: f32,
    /// Active job mitigation applied to this hit (committed only if `final_damage > 0`).
    pub job_mitigation: Option<ActiveJobMitigation>,
    /// Concise Chinese annotation for bottom-left `ChatLog` (never spawns fake heals or FlyText spam).
    pub pacing_note: Option<String>,
}

/// Heavy knockback/launch/pancake/breath `damage_level` tiers used to classify an unmarked hit
/// (ER 1.16 `0x2BB5028`: `4=BlowM`, `6=Strike`, `7=BlowS`, `9=Uppercut`, `10=BlowLL`, `11=Breath`).
#[inline]
pub const fn is_heavy_unpoisable_damage_level(dl: u8) -> bool {
    matches!(dl, 4 | 6 | 7 | 9 | 10 | 11)
}

/// Pure 5-way hit classification (zero unsafe, 100% unit-testable).
pub fn classify_incoming_hit(ctx: &IncomingHitContext) -> IncomingHitCategory {
    if !ctx.attacker_is_hostile_chr {
        return IncomingHitCategory::Environmental;
    }
    if ctx.throw_flag != 0 || ctx.is_throw_tick {
        return IncomingHitCategory::ThrowGrab;
    }
    if ctx.matched_w06d_omen {
        return IncomingHitCategory::VisibleOmenMechanic;
    }
    if is_heavy_unpoisable_damage_level(ctx.damage_level)
        || (ctx.damage_level >= 3 && ctx.poise_damage >= 85.0)
    {
        return IncomingHitCategory::UnwarnedHeavyHit;
    }
    IncomingHitCategory::PlainAutoAttack
}

/// Pure pre-hit decision planner combining combat pacing + optional active job mitigation.
pub fn evaluate_incoming_hit(
    cfg: &CombatPacingConfig,
    ctx: &IncomingHitContext,
    job_mit: Option<ActiveJobMitigation>,
) -> IncomingHitDecision {
    evaluate_incoming_hit_with_effects(cfg, ctx, job_mit, None, None)
}

/// Pure pre-hit decision planner combining combat pacing, optional active job mitigation
/// (e.g. Third Eye / Tengentsu), temporary player defense (e.g. Arm's Length), and optional
/// attacker outgoing damage debuff (e.g. Feint).
pub fn evaluate_incoming_hit_with_effects(
    cfg: &CombatPacingConfig,
    ctx: &IncomingHitContext,
    job_mit: Option<ActiveJobMitigation>,
    temp_def: Option<PlayerTempDefense>,
    enemy_debuff: Option<(&'static str, f32)>,
) -> IncomingHitDecision {
    let category = classify_incoming_hit(ctx);
    let safe_cfg = cfg.sanitized();

    if category == IncomingHitCategory::Environmental {
        return IncomingHitDecision {
            category,
            pacing_mult: 1.0,
            total_damage_mult: 1.0,
            suppress_flinch: false,
            incoming_poise_damage_mult: 1.0,
            job_mitigation: None,
            pacing_note: None,
        };
    }

    let poise_inv = (1.0 / safe_cfg.player_poise_mult).clamp(0.10, 2.00);
    let standard_poise =
        safe_cfg.preset == CombatPacingPreset::FfxivStandard && !ctx.player_is_guarding;
    let ordinary_poise = standard_poise
        || (safe_cfg.poise_resist_auto_attack && !ctx.player_is_guarding && ctx.damage_level > 0);
    let poise_damage_mult = |suppressed| if suppressed { 0.0 } else { poise_inv };
    let (pacing_mult, mut suppress_flinch, mut incoming_poise_damage_mult, mut pacing_note) =
        match category {
            IncomingHitCategory::Environmental => unreachable!(),
            IncomingHitCategory::ThrowGrab => {
                // Only apply Omen penalty if this grab actually rendered & matched a visible Omen!
                let m = if ctx.matched_w06d_omen {
                    safe_cfg.omen_damage_mult
                } else {
                    1.0
                };
                let note = format_pacing_note(category, ctx.matched_w06d_omen, m);
                (m, false, 1.0, note)
            }
            IncomingHitCategory::VisibleOmenMechanic => {
                let m = safe_cfg.omen_damage_mult;
                let note = format_pacing_note(category, true, m);
                (m, standard_poise, poise_damage_mult(standard_poise), note)
            }
            IncomingHitCategory::UnwarnedHeavyHit => {
                let m = safe_cfg.auto_attack_damage_mult.min(1.0);
                let note = format_pacing_note(category, false, m);
                (m, ordinary_poise, poise_damage_mult(ordinary_poise), note)
            }
            IncomingHitCategory::PlainAutoAttack => {
                let m = safe_cfg.auto_attack_damage_mult;
                let note = format_pacing_note(category, false, m);
                (m, ordinary_poise, poise_damage_mult(ordinary_poise), note)
            }
        };

    // Apply temporary player defense (e.g. Arm's Length: anti-knockback on all non-throw hits + light mitigation).
    let mut extra_mult = 1.0f32;
    let mut extra_notes: Vec<String> = Vec::new();
    if let Some(td) = temp_def.filter(|t| t.active) {
        if td.resist_all_knockback
            && category != IncomingHitCategory::ThrowGrab
            && !ctx.player_is_guarding
            && ctx.damage_level > 0
        {
            suppress_flinch = true;
            incoming_poise_damage_mult = 0.0;
        }
        if td.damage_mult.is_finite() && td.damage_mult > 0.20 && td.damage_mult < 0.999 {
            extra_mult *= td.damage_mult;
            if !td.label.is_empty() {
                let pct = ((1.0 - td.damage_mult) * 100.0).round() as i32;
                extra_notes.push(format!("{} -{}%", td.label, pct));
            }
        } else if td.resist_all_knockback && !td.label.is_empty() {
            extra_notes.push(format!("{}抗击退", td.label));
        }
    }

    // Apply attacker damage debuff (e.g. Feint: -10% damage dealt by afflicted enemy).
    if let Some((lbl, mult)) = enemy_debuff {
        if mult.is_finite() && mult > 0.20 && mult < 0.999 {
            extra_mult *= mult;
            if !lbl.is_empty() {
                let pct = ((1.0 - mult) * 100.0).round() as i32;
                extra_notes.push(format!("{lbl} -{pct}%"));
            }
        }
    }

    if !extra_notes.is_empty() {
        let joined = extra_notes.join(" / ");
        pacing_note = Some(match pacing_note {
            Some(prev) => format!("{prev} · {joined}"),
            None => joined,
        });
    }

    // Only apply active job mitigation to actual damaging hits (skip zero-damage initial grab catch).
    let is_initial_grab_catch = matches!(ctx.throw_flag, 1 | 3) && !ctx.is_throw_tick;
    let valid_job_mit = if is_initial_grab_catch {
        None
    } else {
        job_mit.filter(|jm| jm.damage_mult.is_finite() && jm.damage_mult > 0.05 && jm.damage_mult < 0.999)
    };
    let combined_base = (pacing_mult * extra_mult).clamp(0.05, 5.00);
    let total_damage_mult = match valid_job_mit {
        Some(jm) => (combined_base * jm.damage_mult).clamp(0.05, 5.00),
        None => combined_base,
    };

    IncomingHitDecision {
        category,
        pacing_mult,
        total_damage_mult,
        suppress_flinch,
        incoming_poise_damage_mult,
        job_mitigation: valid_job_mit,
        pacing_note,
    }
}

fn format_pacing_note(
    category: IncomingHitCategory,
    matched_omen: bool,
    mult: f32,
) -> Option<String> {
    let pct_delta = ((mult - 1.0) * 100.0).round() as i32;
    if pct_delta == 0 {
        return None;
    }
    match category {
        IncomingHitCategory::PlainAutoAttack if pct_delta < 0 => {
            Some(format!("平A减伤 {pct_delta}%"))
        }
        IncomingHitCategory::PlainAutoAttack => Some(format!("平A调整 +{pct_delta}%")),
        IncomingHitCategory::UnwarnedHeavyHit if pct_delta < 0 => {
            Some(format!("重击减伤 {pct_delta}%"))
        }
        IncomingHitCategory::UnwarnedHeavyHit => None,
        IncomingHitCategory::VisibleOmenMechanic if matched_omen && pct_delta > 0 => {
            Some(format!("橙圈重罚 +{pct_delta}%"))
        }
        IncomingHitCategory::VisibleOmenMechanic => Some(format!("机制伤害 {pct_delta}%")),
        IncomingHitCategory::ThrowGrab if matched_omen && pct_delta > 0 => {
            Some(format!("投技重罚 +{pct_delta}%"))
        }
        IncomingHitCategory::ThrowGrab if matched_omen => Some(format!("机制伤害 {pct_delta}%")),
        IncomingHitCategory::ThrowGrab => None,
        IncomingHitCategory::Environmental => None,
    }
}

/// Compute exact pre-mitigation saved HP from settled `final_damage` and `job_mit_mult` (e.g. `0.90`).
#[inline]
pub fn compute_job_mitigated_hp(final_damage: i32, job_mit_mult: f32) -> i32 {
    if final_damage <= 0 || !job_mit_mult.is_finite() || job_mit_mult <= 0.05 || job_mit_mult >= 0.999
    {
        return 0;
    }
    let pre = (final_damage as f32 / job_mit_mult).round() as i32;
    (pre - final_damage).max(1)
}

/// Recent `W06d` Option B Omen snapshot used to correlate incoming hits (including active hit-frames
/// and in-flight projectiles) back to the exact enemy telegraph & Chinese move name.
#[derive(Debug, Clone)]
pub struct TrackedOmen {
    pub handle: TargetHandleKey,
    pub ref_param_id: i32,
    /// Exact `ATK_PARAM_ST` IDs associated with this rendered Omen (primary melee `atk_id`,
    /// merged concurrent events, and bullet/child-explosion `atk_id_bullet`).
    pub associated_atk_ids: [i32; 4],
    pub associated_atk_id_count: u8,
    pub is_bullet: bool,
    pub display_name: String,
    pub action_label: String,
    pub expires_at_secs: f32,
}

impl TrackedOmen {
    #[inline]
    fn matches_exact_atk_id(&self, atk_param_id: i32) -> bool {
        if atk_param_id <= 0 {
            return false;
        }
        // Only compare `ref_param_id` when `!self.is_bullet` (`ref_param_id` is `ATK_PARAM_ST` ID).
        // When `self.is_bullet == true`, `ref_param_id` is a `BULLET_PARAM_ST` ID (different namespace),
        // so bullet matching MUST strictly check `associated_atk_ids` (`atk_id_bullet` / child explosion)!
        if !self.is_bullet && self.ref_param_id == atk_param_id {
            return true;
        }
        let n = (self.associated_atk_id_count as usize).min(self.associated_atk_ids.len());
        self.associated_atk_ids[..n].contains(&atk_param_id)
    }

    #[inline]
    fn has_known_id_constraint(&self) -> bool {
        self.ref_param_id > 0 || self.associated_atk_id_count > 0
    }
}

#[derive(Debug, Default)]
pub struct RecentOmenCache {
    now_secs: f32,
    entries: Vec<TrackedOmen>,
}

impl RecentOmenCache {
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn update(&mut self, now_secs: f32, active: &[ActiveEnemyTelegraph]) {
        self.now_secs = now_secs;
        self.entries.retain(|e| e.expires_at_secs > now_secs);

        for tele in active {
            // Only attacks that have actually stamped a visible ground Omen (`!tele.rings.is_empty()`)
            // can trigger Omen mechanics/penalties (`Windup` castbar-only phase must never penalize!).
            if tele.rings.is_empty() {
                continue;
            }
            let is_bullet = tele.source_kind == TelegraphSourceKind::BulletParam;
            // Short refresh window (0.12s) during early windup (< 85%) so staggered/interrupted casts
            // immediately expire instead of leaving a 0.55s/3.5s ghost penalty window; full grace is
            // granted once the attack nears/enters active hit frames (`ActiveHit || progress >= 0.85`).
            let grace = if tele.phase == TelegraphPhase::Windup && tele.progress < 0.85 {
                0.12
            } else if is_bullet {
                BULLET_OMEN_GRACE_SECS
            } else {
                MELEE_OMEN_GRACE_SECS
            };
            let expires = now_secs + grace;
            if let Some(existing) = self.entries.iter_mut().find(|e| {
                e.handle == tele.handle
                    && e.ref_param_id == tele.ref_param_id
                    && e.is_bullet == is_bullet
            }) {
                existing.expires_at_secs = expires;
                existing.display_name = tele.display_name.clone();
                existing.action_label = tele.action_label.clone();
                existing.associated_atk_ids = tele.associated_atk_ids;
                existing.associated_atk_id_count = tele.associated_atk_id_count;
            } else {
                if self.entries.len() >= MAX_RECENT_OMENS {
                    self.entries.remove(0);
                }
                self.entries.push(TrackedOmen {
                    handle: tele.handle,
                    ref_param_id: tele.ref_param_id,
                    associated_atk_ids: tele.associated_atk_ids,
                    associated_atk_id_count: tele.associated_atk_id_count,
                    is_bullet,
                    display_name: tele.display_name.clone(),
                    action_label: tele.action_label.clone(),
                    expires_at_secs: expires,
                });
            }
        }
    }

    /// Match an incoming hit from `(attacker_handle, atk_param_id, from_bullet)` against
    /// active/recent `W06d` Option B Omens, returning `(display_name, action_label)` if matched.
    ///
    /// `W06d-R2` Gate 3 anti-false-match invariant: when the incoming hit carries a valid
    /// `atk_param_id > 0` and a cached Omen carries valid `ref_param_id > 0` / `associated_atk_ids`,
    /// NEVER fall back across mismatched IDs (prevents an unwarned auto-attack or body shove right
    /// after an Omen from falsely triggering `+15% 橙圈重罚`).
    pub fn match_hit(
        &self,
        attacker_handle: TargetHandleKey,
        atk_param_id: i32,
        from_bullet: bool,
    ) -> Option<(String, String)> {
        if !attacker_handle.is_valid() {
            return None;
        }
        // 1. Exact `(handle, ref_param_id | associated_atk_ids)` match first (highest precision,
        //    covers primary melee, merged concurrent hits, and bullet/child-explosion `atk_id_bullet`).
        if atk_param_id > 0 {
            if let Some(e) = self.entries.iter().rev().find(|e| {
                e.handle == attacker_handle
                    && e.expires_at_secs > self.now_secs
                    && e.matches_exact_atk_id(atk_param_id)
            }) {
                return Some((e.display_name.clone(), e.action_label.clone()));
            }
        }
        // 2. Fallback ONLY for entries lacking exact `ATK_PARAM_ST` ID resolution (or `atk_param_id <= 0`):
        //    - For `from_bullet == false` (melee): strictly requires `atk_param_id <= 0` OR `!e.has_known_id_constraint()`
        //      (`TaeFallback` with `ref_param_id == -1`) so different melee moves NEVER cross-contaminate!
        //    - For `from_bullet == true` (projectile): allows matching a `BulletParam` Omen whose
        //      `associated_atk_id_count == 0` (where only `bullet_id` was recorded, not `atk_id_bullet`).
        if let Some(e) = self.entries.iter().rev().find(|e| {
            if e.handle != attacker_handle
                || e.is_bullet != from_bullet
                || e.expires_at_secs <= self.now_secs
            {
                return false;
            }
            if from_bullet {
                atk_param_id <= 0 || e.associated_atk_id_count == 0
            } else {
                atk_param_id <= 0 || !e.has_known_id_constraint()
            }
        }) {
            return Some((e.display_name.clone(), e.action_label.clone()));
        }
        None
    }
}

/// Settled incoming hit pushed directly from `ApplyAttackImpl` post-call to `CombatEventFeed`,
/// guaranteeing HP bar, `FlyingText`, `ChatLog`, and job mitigations read the exact same integer.
#[derive(Debug, Clone)]
pub struct PendingHookDamageTaken {
    pub amount: i32,
    pub attacker_name: String,
    pub action_name: Option<String>,
    pub category: IncomingHitCategory,
    pub pacing_note: Option<String>,
    pub mitigated_label: Option<String>,
    pub mitigated_hp: i32,
    pub poise_resisted: bool,
}

#[derive(Debug, Clone)]
pub struct CombatPacingDiagnostics {
    pub hook_installed: bool,
    pub hook_faulted: bool,
    pub runtime_active: bool,
    pub preset: CombatPacingPreset,
    pub total_player_hits: u64,
    pub auto_attack_hits: u64,
    pub omen_heavy_hits: u64,
    pub unwarned_heavy_hits: u64,
    pub throw_hits: u64,
    pub env_passthrough_hits: u64,
    pub poise_resisted_count: u64,
    pub job_mitigation_procs: u64,
    pub last_hit_summary: String,
}

type ApplyAttackImplFn = unsafe extern "C" fn(
    damage_module: *mut c_void,
    attacker: *mut c_void,
    attack_data: *mut c_void,
    is_net_sync: u8,
    is_throw_tick: u8,
);

static ORIG_APPLY_ATTACK_IMPL: OnceLock<ApplyAttackImplFn> = OnceLock::new();
static HOOK_INSTALL_ATTEMPTED: AtomicBool = AtomicBool::new(false);
static HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);
static HOOK_FAULTED: AtomicBool = AtomicBool::new(false);

/// Live atomic gates updated every frame from `HostOverlay` / `ChrIns_PreBehaviorSafe`.
static RUNTIME_ACTIVE: AtomicBool = AtomicBool::new(false);
static MAIN_PLAYER_DAMAGE_MOD_PTR: AtomicUsize = AtomicUsize::new(0);
static MAIN_PLAYER_CHR_PTR: AtomicUsize = AtomicUsize::new(0);
static MAIN_PLAYER_DATA_MOD_PTR: AtomicUsize = AtomicUsize::new(0);
static PLAYER_OUTGOING_MULT_BITS: AtomicU32 = AtomicU32::new(1.0f32.to_bits());

static ACTIVE_CONFIG: Mutex<CombatPacingConfig> = Mutex::new(CombatPacingConfig {
    preset: CombatPacingPreset::FfxivStandard,
    poise_resist_auto_attack: true,
    auto_attack_damage_mult: 0.20,
    omen_damage_mult: 1.05,
    player_outgoing_mult: 1.65,
    player_poise_mult: 3.00,
});
static RECENT_OMENS: Mutex<RecentOmenCache> = Mutex::new(RecentOmenCache {
    now_secs: 0.0,
    entries: Vec::new(),
});
static PENDING_TAKEN_QUEUE: Mutex<VecDeque<PendingHookDamageTaken>> = Mutex::new(VecDeque::new());
static JOB_MIT_HOOKS: Mutex<Option<(PeekJobMitigationFn, CommitJobMitigationFn)>> =
    Mutex::new(None);
static PLAYER_TEMP_DEFENSE: Mutex<PlayerTempDefense> = Mutex::new(PlayerTempDefense {
    active: false,
    damage_mult: 1.0,
    magic_damage_mult: None,
    resist_all_knockback: false,
    label: "",
});
static ENEMY_DAMAGE_DEBUFFS: Mutex<Vec<EnemyDamageDebuff>> = Mutex::new(Vec::new());
static LAST_HIT_SUMMARY: Mutex<Option<String>> = Mutex::new(None);

// Diagnostics counters
static TOTAL_PLAYER_HITS: AtomicU64 = AtomicU64::new(0);
static AUTO_ATTACK_HITS: AtomicU64 = AtomicU64::new(0);
static OMEN_HEAVY_HITS: AtomicU64 = AtomicU64::new(0);
static UNWARNED_HEAVY_HITS: AtomicU64 = AtomicU64::new(0);
static THROW_HITS: AtomicU64 = AtomicU64::new(0);
static ENV_PASSTHROUGH_HITS: AtomicU64 = AtomicU64::new(0);
static POISE_RESISTED_COUNT: AtomicU64 = AtomicU64::new(0);
static JOB_MITIGATION_PROCS: AtomicU64 = AtomicU64::new(0);

/// Register a cross-job pre-hit mitigation hook pair (called by a `JobPlugin`, e.g. Samurai `ThirdEye`).
pub fn register_job_mitigation_hooks(
    peek: PeekJobMitigationFn,
    commit: CommitJobMitigationFn,
) {
    *JOB_MIT_HOOKS.lock() = Some((peek, commit));
}

/// Publish cross-job temporary player defensive / anti-knockback state (e.g. `亲疏自行` Arm's Length).
pub fn set_player_temp_defense(def: PlayerTempDefense) {
    *PLAYER_TEMP_DEFENSE.lock() = def;
}

/// Apply or refresh a temporary outgoing-damage reduction debuff on a hostile enemy (e.g. `牵制` Feint).
pub fn apply_enemy_damage_debuff(
    handle: TargetHandleKey,
    damage_mult: f32,
    duration_secs: f32,
    label: &'static str,
) {
    apply_enemy_debuff(handle, damage_mult, None, duration_secs, label);
}

pub fn apply_typed_enemy_damage_debuff(
    handle: TargetHandleKey,
    physical_mult: f32,
    magic_mult: f32,
    duration_secs: f32,
    label: &'static str,
) {
    if magic_mult.is_finite() {
        apply_enemy_debuff(
            handle,
            physical_mult,
            Some(magic_mult.clamp(0.25, 1.0)),
            duration_secs,
            label,
        );
    }
}

fn apply_enemy_debuff(
    handle: TargetHandleKey,
    damage_mult: f32,
    magic_damage_mult: Option<f32>,
    duration_secs: f32,
    label: &'static str,
) {
    if !handle.is_valid()
        || !damage_mult.is_finite()
        || !duration_secs.is_finite()
        || duration_secs <= 0.0
    {
        return;
    }
    let mult = damage_mult.clamp(0.25, 1.0);
    let mut list = ENEMY_DAMAGE_DEBUFFS.lock();
    if let Some(existing) = list
        .iter_mut()
        .find(|d| d.handle == handle && d.label == label)
    {
        existing.damage_mult = mult;
        existing.magic_damage_mult = magic_damage_mult;
        existing.remaining_secs = duration_secs;
    } else {
        if list.len() >= MAX_ENEMY_DAMAGE_DEBUFFS {
            list.remove(0);
        }
        list.push(EnemyDamageDebuff {
            handle,
            damage_mult: mult,
            magic_damage_mult,
            remaining_secs: duration_secs,
            label,
        });
    }
}

/// Advance all active enemy outgoing-damage debuffs and prune expired entries.
pub fn tick_enemy_debuffs(dt: f32) {
    if !dt.is_finite() || dt <= 0.0 {
        return;
    }
    let mut list = ENEMY_DAMAGE_DEBUFFS.lock();
    if list.is_empty() {
        return;
    }
    for d in list.iter_mut() {
        d.remaining_secs = (d.remaining_secs - dt).max(0.0);
    }
    list.retain(|d| d.remaining_secs > 0.01);
}

/// Query remaining seconds of a labeled damage debuff on `handle` (for target HUD display).
pub fn enemy_debuff_remaining(handle: TargetHandleKey, label: &str) -> f32 {
    if !handle.is_valid() {
        return 0.0;
    }
    ENEMY_DAMAGE_DEBUFFS
        .lock()
        .iter()
        .find(|d| d.handle == handle && d.label == label)
        .map(|d| d.remaining_secs)
        .unwrap_or(0.0)
}

/// Clear all cross-job temporary player defense & enemy debuffs (called on dormancy / world exit).
pub fn clear_all_temp_combat_effects() {
    *PLAYER_TEMP_DEFENSE.lock() = PlayerTempDefense::default();
    ENEMY_DAMAGE_DEBUFFS.lock().clear();
}

fn match_enemy_debuff(
    debuffs: &[EnemyDamageDebuff],
    attacker: TargetHandleKey,
    hostile: bool,
) -> Option<EnemyDamageDebuff> {
    if !hostile || !attacker.is_valid() {
        return None;
    }
    debuffs.iter().find(|d| d.handle == attacker && d.remaining_secs > 0.01).copied()
}

fn post_defense_damage_multipliers(
    total: f32,
    defense: PlayerTempDefense,
    debuff: Option<EnemyDamageDebuff>,
) -> [f32; 5] {
    let magic_defense = defense.magic_damage_mult
        .filter(|mult| defense.active && mult.is_finite())
        .unwrap_or(1.0);
    let (physical, nonphysical) = debuff
        .and_then(|d| d.magic_damage_mult.map(|magic| (d.damage_mult, magic)))
        .unwrap_or((1.0, 1.0));
    let mut channels = [total * magic_defense * nonphysical; 5];
    channels[0] = total * physical;
    channels
}

pub fn is_hook_installed() -> bool {
    HOOK_INSTALLED.load(Ordering::Acquire) && !HOOK_FAULTED.load(Ordering::Acquire)
}

/// Returns `true` when pre-hit `ApplyAttackImpl` settlement is live and actively handling hits
/// (used by fallback monitors such as `ThirdEye` to avoid double-proccing).
pub fn is_pre_hit_settlement_active() -> bool {
    is_hook_installed()
        && !overlay::is_faulted()
        && RUNTIME_ACTIVE.load(Ordering::Acquire)
        && !ACTIVE_CONFIG.lock().is_vanilla_passthrough()
}

/// Publish the live `CombatPacingConfig` and runtime engagement flag (`job_active && visible && in_world && !loading`).
pub fn sync_runtime_state(active: bool, cfg: CombatPacingConfig) {
    let clean = cfg.sanitized();
    *ACTIVE_CONFIG.lock() = clean;
    let engaged = active && !overlay::is_faulted() && !HOOK_FAULTED.load(Ordering::Acquire);
    RUNTIME_ACTIVE.store(engaged, Ordering::Release);
    let out_mult = if engaged && !clean.is_vanilla_passthrough() {
        clean.player_outgoing_mult
    } else {
        1.0
    };
    PLAYER_OUTGOING_MULT_BITS.store(out_mult.to_bits(), Ordering::Release);
}

pub fn allows_party_effects() -> bool {
    RUNTIME_ACTIVE.load(Ordering::Acquire)
}

/// Immediately disarm all pacing overrides (called on dormancy, `[F8]` hide, world exit, or fault).
pub fn disarm_runtime() {
    RUNTIME_ACTIVE.store(false, Ordering::Release);
    PLAYER_OUTGOING_MULT_BITS.store(1.0f32.to_bits(), Ordering::Release);
    RECENT_OMENS.lock().clear();
    PENDING_TAKEN_QUEUE.lock().clear();
    clear_all_temp_combat_effects();
    super::tank::clear();
}

/// Publish `main_player`'s live `CSChrDamageModule*`, `ChrIns*`, and `CSChrDataModule*` pointers
/// from `ChrIns_PreBehaviorSafe`.
pub fn publish_main_player_ptrs(damage_mod_ptr: usize, chr_ins_ptr: usize, data_mod_ptr: usize) {
    MAIN_PLAYER_DAMAGE_MOD_PTR.store(damage_mod_ptr, Ordering::Release);
    MAIN_PLAYER_CHR_PTR.store(chr_ins_ptr, Ordering::Release);
    MAIN_PLAYER_DATA_MOD_PTR.store(data_mod_ptr, Ordering::Release);
}

/// Read the effective outgoing player damage multiplier (`1.00` when dormant/hidden/vanilla/faulted).
#[inline]
pub fn effective_player_outgoing_mult() -> f32 {
    if overlay::is_faulted() || !RUNTIME_ACTIVE.load(Ordering::Acquire) {
        return 1.0;
    }
    let m = f32::from_bits(PLAYER_OUTGOING_MULT_BITS.load(Ordering::Acquire));
    if m.is_finite() {
        m.clamp(PLAYER_OUTGOING_MULT_MIN, PLAYER_OUTGOING_MULT_MAX)
    } else {
        1.0
    }
}

/// Refresh the recent `W06d` Option B Omen threat cache from `HostOverlay::before_render`.
pub fn sync_active_omens(now_secs: f32, active: &[ActiveEnemyTelegraph]) {
    if !RUNTIME_ACTIVE.load(Ordering::Acquire) {
        return;
    }
    RECENT_OMENS.lock().update(now_secs, active);
    super::tank::sync_interruptible_casts(active, Instant::now());
}

/// Drain all settled player incoming hits captured by the `ApplyAttackImpl` hook.
pub fn drain_pending_taken_events() -> Vec<PendingHookDamageTaken> {
    let mut q = PENDING_TAKEN_QUEUE.lock();
    if q.is_empty() {
        Vec::new()
    } else {
        q.drain(..).collect()
    }
}

pub fn clear_pending_taken_events() {
    PENDING_TAKEN_QUEUE.lock().clear();
}

pub fn diagnostics() -> CombatPacingDiagnostics {
    let cfg = *ACTIVE_CONFIG.lock();
    CombatPacingDiagnostics {
        hook_installed: HOOK_INSTALLED.load(Ordering::Acquire),
        hook_faulted: HOOK_FAULTED.load(Ordering::Acquire),
        runtime_active: RUNTIME_ACTIVE.load(Ordering::Acquire) && !cfg.is_vanilla_passthrough(),
        preset: cfg.preset,
        total_player_hits: TOTAL_PLAYER_HITS.load(Ordering::Relaxed),
        auto_attack_hits: AUTO_ATTACK_HITS.load(Ordering::Relaxed),
        omen_heavy_hits: OMEN_HEAVY_HITS.load(Ordering::Relaxed),
        unwarned_heavy_hits: UNWARNED_HEAVY_HITS.load(Ordering::Relaxed),
        throw_hits: THROW_HITS.load(Ordering::Relaxed),
        env_passthrough_hits: ENV_PASSTHROUGH_HITS.load(Ordering::Relaxed),
        poise_resisted_count: POISE_RESISTED_COUNT.load(Ordering::Relaxed),
        job_mitigation_procs: JOB_MITIGATION_PROCS.load(Ordering::Relaxed),
        last_hit_summary: LAST_HIT_SUMMARY
            .lock()
            .clone()
            .unwrap_or_else(|| "Idle".to_string()),
    }
}

/// Lazily install the approved single MinHook on `CSChrDamageModule::ApplyAttackImpl` (`RVA 0x449E10`)
/// after verifying both `eldenring.exe` SHA-256 and the exact 16-byte function prologue.
pub fn ensure_hook_installed(exe_sha256: &str) {
    if HOOK_INSTALL_ATTEMPTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let res = panic::catch_unwind(|| {
        if !exe_sha256.eq_ignore_ascii_case(EXPECTED_ELDENRING_SHA256) {
            logging::log_warn(&format!(
                "CombatPacing MinHook skipped: eldenring.exe SHA-256 mismatch (got '{}')",
                &exe_sha256[..12.min(exe_sha256.len())]
            ));
            return;
        }
        unsafe {
            let Ok(hmod) = GetModuleHandleA(PCSTR(ptr::null())) else {
                logging::log_warn("CombatPacing MinHook skipped: GetModuleHandleA(NULL) failed");
                return;
            };
            let base = hmod.0 as usize;
            if base < 0x10000 {
                return;
            }
            let Some(target_va) = base.checked_add(RVA_APPLY_ATTACK_IMPL) else {
                return;
            };
            let actual_prologue = ptr::read_unaligned(target_va as *const [u8; 16]);
            if actual_prologue != PROLOGUE_APPLY_ATTACK_IMPL {
                logging::log_error(&format!(
                    "CombatPacing MinHook aborted: RVA 0x{RVA_APPLY_ATTACK_IMPL:x} 16B prologue mismatch: actual={actual_prologue:02x?}"
                ));
                return;
            }

            let init_st = MH_Initialize();
            if init_st != MH_STATUS::MH_OK
                && init_st != MH_STATUS::MH_ERROR_ALREADY_INITIALIZED
            {
                logging::log_error(&format!(
                    "CombatPacing MH_Initialize failed: {init_st:?}"
                ));
                return;
            }

            let hook = match MhHook::new(
                target_va as *mut c_void,
                detour_apply_attack_impl as *mut c_void,
            ) {
                Ok(h) => h,
                Err(e) => {
                    logging::log_error(&format!(
                        "CombatPacing MhHook::new(ApplyAttackImpl @ {target_va:#x}) failed: {e:?}"
                    ));
                    return;
                }
            };
            let orig: ApplyAttackImplFn = mem::transmute(hook.trampoline());
            let _ = ORIG_APPLY_ATTACK_IMPL.set(orig);
            if let Err(e) = hook.queue_enable() {
                logging::log_error(&format!("CombatPacing queue_enable failed: {e:?}"));
                return;
            }
            let apply_st = MH_ApplyQueued();
            if apply_st != MH_STATUS::MH_OK {
                logging::log_error(&format!("CombatPacing MH_ApplyQueued failed: {apply_st:?}"));
                return;
            }
            // Keep trampoline alive for process lifetime (matches `input_hooks.rs`).
            mem::forget(hook);
            HOOK_INSTALLED.store(true, Ordering::Release);
            logging::log_info(&format!(
                "CombatPacing MinHook installed on CSChrDamageModule::ApplyAttackImpl (RVA {RVA_APPLY_ATTACK_IMPL:#x}, VA {target_va:#x}, SHA-256 + 16B prologue verified)"
            ));
        }
    });
    if let Err(e) = res {
        HOOK_FAULTED.store(true, Ordering::Release);
        overlay::trip_fault("combat_pacing::ensure_hook_installed", e);
    }
}

/// Safely check Elden Ring's `WorldObj::GetObjType()` (`vtable + 0x10`) == `1` (`ChrIns`),
/// matching ER 1.16's own check at `0x444C16`, `0x449E42`, and `0x448C4B`.
#[inline]
unsafe fn is_chr_ins_object(obj_ptr: *mut c_void) -> bool {
    let raw = obj_ptr as usize;
    if !is_valid_user_ptr::<usize>(raw) {
        return false;
    }
    let vtable = ptr::read_unaligned(raw as *const usize);
    if !is_valid_user_ptr::<usize>(vtable) {
        return false;
    }
    let fn_ptr = ptr::read_unaligned((vtable + 0x10) as *const usize);
    if !is_valid_user_ptr::<usize>(fn_ptr) {
        return false;
    }
    let get_type: unsafe extern "C" fn(*mut c_void) -> i32 = mem::transmute(fn_ptr);
    get_type(obj_ptr) == 1
}

/// Safely read whether `main_player` is currently holding a guard block (`(action_flag + 0x40) & 0x40`).
#[inline]
unsafe fn is_player_currently_guarding(player_chr_ptr: usize) -> bool {
    if !is_valid_user_ptr::<ChrIns>(player_chr_ptr) {
        return false;
    }
    let chr = &*(player_chr_ptr as *const ChrIns);
    let mods_raw = ptr::read_unaligned(ptr::addr_of!(chr.modules) as *const usize);
    if !is_valid_user_ptr::<usize>(mods_raw) {
        return false;
    }
    // `ChrInsModuleContainer::action_flag` sits at `+0x08` (verified in `calc_4478f0.asm` line 33).
    let af_raw = ptr::read_unaligned((mods_raw + 0x08) as *const usize);
    if !is_valid_user_ptr::<u8>(af_raw + ACTION_FLAG_GUARD_OFFSET) {
        return false;
    }
    let flags_byte = ptr::read_unaligned((af_raw + ACTION_FLAG_GUARD_OFFSET) as *const u8);
    (flags_byte & ACTION_FLAG_GUARD_BIT) != 0
}

unsafe extern "C" fn detour_apply_attack_impl(
    damage_module: *mut c_void,
    attacker: *mut c_void,
    attack_data: *mut c_void,
    is_net_sync: u8,
    is_throw_tick: u8,
) {
    let Some(&orig) = ORIG_APPLY_ATTACK_IMPL.get() else {
        return;
    };
    let called = std::cell::Cell::new(false);
    let call = || {
        called.set(true);
        orig(damage_module, attacker, attack_data, is_net_sync, is_throw_tick);
    };
    let result = panic::catch_unwind(panic::AssertUnwindSafe(|| {
        apply_attack_with_pacing(damage_module, attacker, attack_data, is_net_sync, is_throw_tick, &call);
    }));
    if let Err(error) = result {
        if !called.get() {
            call();
        }
        HOOK_FAULTED.store(true, Ordering::Release);
        disarm_runtime();
        overlay::trip_fault("combat_pacing::detour", error);
    }
}

unsafe fn apply_attack_with_pacing(
    damage_module: *mut c_void,
    attacker: *mut c_void,
    attack_data: *mut c_void,
    is_net_sync: u8,
    is_throw_tick: u8,
    orig: &impl Fn(),
) {
    if attack_data.is_null()
        || HOOK_FAULTED.load(Ordering::Acquire)
        || overlay::is_faulted()
    {
        orig();
        return;
    }
    let runtime_active = RUNTIME_ACTIVE.load(Ordering::Acquire);
    let demo_active = crate::demo_mode::is_active();
    if !runtime_active && !demo_active {
        orig();
        return;
    }
    let bytes = attack_data.cast::<u8>();
    let player_dmg_mod = MAIN_PLAYER_DAMAGE_MOD_PTR.load(Ordering::Acquire);
    let is_player_hit = player_dmg_mod != 0 && (damage_module as usize) == player_dmg_mod;
    if !runtime_active {
        if is_player_hit && is_net_sync == 0 {
            apply_demo_nonparty_player_hit(bytes, orig);
        } else {
            orig();
        }
        return;
    }
    let party_slot = (is_net_sync == 0).then(|| party::hit_slot(damage_module as usize)).flatten();
    let now = Instant::now();
    let tank_attacker = if is_net_sync == 0 && super::tank::is_active() {
        hostile_attacker(attacker, bytes)
    } else { None };
    if let Some(enemy) = tank_attacker {
        let handle = TargetHandleKey::from_handle(enemy.field_ins_handle);
        let atk_id = ptr::read_unaligned(bytes.add(OFF_ATK_PARAM_ID).cast::<i32>());
        if is_throw_tick == 0 && ptr::read_unaligned(bytes.add(OFF_THROW_FLAG)) == 0 && super::tank::attacker_effects(
            handle, super::tank::read_animation(enemy), atk_id, false, now,
        ) {
            ptr::write_unaligned(bytes.add(OFF_FINAL_DAMAGE).cast::<i32>(), 0);
            return;
        }
    }
    let run_native = || {
        if party_slot.is_some() {
            apply_native_party_hit(party_slot, damage_module as usize, bytes, orig);
        } else if is_player_hit && is_net_sync == 0 && demo_active {
            apply_demo_nonparty_player_hit(bytes, orig);
        } else {
            orig();
        }
    };
    if !is_player_hit {
        if party_slot.is_none() && is_net_sync == 0 && party::ally_damage_enabled() {
            let source = if attacker.is_null() {
                ptr::read_unaligned(bytes.add(OFF_BULLET_OWNER_PTR) as *const usize)
            } else {
                attacker as usize
            };
            scale_native_hit(bytes, party::ally_outgoing_multiplier(source), 1.0, orig);
        } else if let Some(debuff) = tank_attacker.filter(|_| party_slot.is_some()).and_then(|enemy| {
            match_enemy_debuff(&ENEMY_DAMAGE_DEBUFFS.lock(), TargetHandleKey::from_handle(enemy.field_ins_handle), true)
        }) {
            scale_native_hit(bytes, debuff.damage_mult, 1.0, &run_native);
        } else {
            run_native();
        }
        return;
    }

    let cfg = *ACTIVE_CONFIG.lock();
    let temp_def_snap = *PLAYER_TEMP_DEFENSE.lock();
    let has_enemy_debuffs = !ENEMY_DAMAGE_DEBUFFS.lock().is_empty();
    let job_mit_peek = JOB_MIT_HOOKS.lock().and_then(|(peek, _)| peek());
    if cfg.is_vanilla_passthrough()
        && !temp_def_snap.active
        && !has_enemy_debuffs
        && job_mit_peek.is_none()
        && super::tank::incoming_poise_multiplier(now) == 1.0
        && super::tank::arms_length_remaining(now) == 0.0
    {
        run_native();
        return;
    }

    // Pre-hit classification & scaling wrapped in `catch_unwind` (Hard Constraint #3).
    let pre_res = panic::catch_unwind(panic::AssertUnwindSafe(|| {
        let atk_bytes = attack_data as *mut u8;
        let player_chr_ptr = MAIN_PLAYER_CHR_PTR.load(Ordering::Acquire);

        let throw_flag = ptr::read_unaligned(atk_bytes.add(OFF_THROW_FLAG));
        let damage_level = ptr::read_unaligned(atk_bytes.add(OFF_DAMAGE_LEVEL));
        let atk_param_id = ptr::read_unaligned(atk_bytes.add(OFF_ATK_PARAM_ID) as *const i32);
        let poise_damage = ptr::read_unaligned(atk_bytes.add(OFF_POISE_DAMAGE) as *const f32);

        // Resolve real attacker: `rdx` for melee, fallback to `attack_data + 0x1D8` for bullets/spells!
        let from_bullet = attacker.is_null();
        let eff_attacker = if !attacker.is_null() {
            attacker
        } else {
            ptr::read_unaligned(atk_bytes.add(OFF_BULLET_OWNER_PTR) as *const *mut c_void)
        };

        let mut attacker_is_hostile_chr = false;
        let mut attacker_handle = TargetHandleKey::EMPTY;
        let mut resolved_attacker_name = String::new();

        if !eff_attacker.is_null()
            && (eff_attacker as usize) != player_chr_ptr
            && is_chr_ins_object(eff_attacker)
        {
            let chr = &*(eff_attacker as *const ChrIns);
            let hostile = !is_friendly_or_ghost_chr_type(chr.chr_type)
                && !is_explicit_friendly_or_neutral_team(chr.team_type);
            if hostile {
                attacker_is_hostile_chr = true;
                attacker_handle = TargetHandleKey::from_handle(chr.field_ins_handle);
                resolved_attacker_name = resolve_chr_display_name(
                    chr.field_ins_handle,
                    chr.npc_id,
                    chr.npc_param_id,
                );
            }
        }

        let matched_omen = if attacker_is_hostile_chr {
            RECENT_OMENS
                .lock()
                .match_hit(attacker_handle, atk_param_id, from_bullet)
        } else {
            None
        };
        let (attacker_name, action_name) = match matched_omen {
            Some((disp, act)) => (
                if !disp.is_empty() {
                    disp
                } else {
                    resolved_attacker_name
                },
                Some(act),
            ),
            None => (resolved_attacker_name, None),
        };

        let ctx = IncomingHitContext {
            attacker_is_hostile_chr,
            throw_flag,
            is_throw_tick: is_throw_tick != 0,
            damage_level,
            poise_damage: if poise_damage.is_finite() {
                poise_damage
            } else {
                0.0
            },
            matched_w06d_omen: action_name.is_some(),
            player_is_guarding: is_player_currently_guarding(player_chr_ptr),
        };

        let matched_enemy_debuff = if attacker_is_hostile_chr {
            match_enemy_debuff(&ENEMY_DAMAGE_DEBUFFS.lock(), attacker_handle, true)
        } else {
            None
        };
        let mut decision = evaluate_incoming_hit_with_effects(
            &cfg,
            &ctx,
            job_mit_peek,
            Some(temp_def_snap),
            matched_enemy_debuff
                .filter(|d| d.magic_damage_mult.is_none())
                .map(|d| (d.label, d.damage_mult)),
        );
        if attacker_is_hostile_chr && throw_flag == 0 && is_throw_tick == 0 {
            decision.incoming_poise_damage_mult *= super::tank::incoming_poise_multiplier(now);
        }
        let arms_length = attacker_is_hostile_chr && throw_flag == 0
            && is_throw_tick == 0 && super::tank::arms_length_remaining(now) > 0.0;
        decision.suppress_flinch |= arms_length;

        apply_pacing_hit_fields(atk_bytes, &decision, temp_def_snap, matched_enemy_debuff);

        (decision, attacker_name, action_name, damage_level, atk_param_id, arms_length.then_some(attacker_handle))
    }));

    // A resolved hit uses the existing native damage, shield and death settlement once.
    run_native();

    // Post-call settlement: read exact `final_damage (+0x228)` and report to JobMitigation & CombatEventFeed.
    match pre_res {
        Ok((decision, attacker_name, action_name, orig_dl, atk_param_id, slow_attacker)) => {
            let post_res = panic::catch_unwind(panic::AssertUnwindSafe(|| {
                let atk_bytes = attack_data as *const u8;
                let final_damage =
                    ptr::read_unaligned(atk_bytes.add(OFF_FINAL_DAMAGE) as *const i32);

                TOTAL_PLAYER_HITS.fetch_add(1, Ordering::Relaxed);
                match decision.category {
                    IncomingHitCategory::PlainAutoAttack => {
                        AUTO_ATTACK_HITS.fetch_add(1, Ordering::Relaxed);
                    }
                    IncomingHitCategory::VisibleOmenMechanic => {
                        OMEN_HEAVY_HITS.fetch_add(1, Ordering::Relaxed);
                    }
                    IncomingHitCategory::UnwarnedHeavyHit => {
                        UNWARNED_HEAVY_HITS.fetch_add(1, Ordering::Relaxed);
                    }
                    IncomingHitCategory::ThrowGrab => {
                        THROW_HITS.fetch_add(1, Ordering::Relaxed);
                    }
                    IncomingHitCategory::Environmental => {
                        ENV_PASSTHROUGH_HITS.fetch_add(1, Ordering::Relaxed);
                    }
                }
                if decision.suppress_flinch {
                    POISE_RESISTED_COUNT.fetch_add(1, Ordering::Relaxed);
                }

                if final_damage <= 0 {
                    return;
                }

                if let Some(handle) = slow_attacker {
                    super::tank::attacker_effects(handle, None, 0, true, now);
                }

                let mut mitigated_label = None;
                let mut mitigated_hp = 0;
                if let Some(jm) = decision.job_mitigation {
                    let saved = compute_job_mitigated_hp(final_damage, jm.damage_mult);
                    if saved > 0 {
                        if let Some((_, commit)) = *JOB_MIT_HOOKS.lock() {
                            commit(final_damage, saved);
                        }
                        JOB_MITIGATION_PROCS.fetch_add(1, Ordering::Relaxed);
                        mitigated_label = Some(jm.label.to_string());
                        mitigated_hp = saved;
                    }
                }

                let display_attacker = if !attacker_name.is_empty() {
                    attacker_name
                } else if decision.category == IncomingHitCategory::Environmental {
                    "环境伤害".to_string()
                } else {
                    "敌方攻击".to_string()
                };

                let summary = format!(
                    "[{}] {} {} -> -{}HP (mult={:.2}x dl={} poise_resist={} poise_in={:.2}x mit={:?}/{})",
                    decision.category.short_tag(),
                    display_attacker,
                    action_name.as_deref().unwrap_or("平A"),
                    final_damage,
                    decision.total_damage_mult,
                    orig_dl,
                    decision.suppress_flinch,
                    decision.incoming_poise_damage_mult,
                    mitigated_label.as_deref().unwrap_or("-"),
                    mitigated_hp,
                );
                logging::log_info(&format!(
                    "CombatPacing HIT (atk_id={atk_param_id}): {summary}"
                ));
                *LAST_HIT_SUMMARY.lock() = Some(summary);

                let mut q = PENDING_TAKEN_QUEUE.lock();
                if q.len() >= MAX_PENDING_TAKEN_EVENTS {
                    q.pop_front();
                }
                q.push_back(PendingHookDamageTaken {
                    amount: final_damage,
                    attacker_name: display_attacker,
                    action_name,
                    category: decision.category,
                    pacing_note: decision.pacing_note,
                    mitigated_label,
                    mitigated_hp,
                    poise_resisted: decision.suppress_flinch,
                });
            }));
            if let Err(e) = post_res {
                HOOK_FAULTED.store(true, Ordering::Release);
                disarm_runtime();
                overlay::trip_fault("combat_pacing::detour_post", e);
            }
        }
        Err(e) => {
            HOOK_FAULTED.store(true, Ordering::Release);
            disarm_runtime();
            overlay::trip_fault("combat_pacing::detour_pre", e);
        }
    }
}

unsafe fn apply_pacing_hit_fields(
    bytes: *mut u8,
    decision: &IncomingHitDecision,
    defense: PlayerTempDefense,
    enemy_debuff: Option<EnemyDamageDebuff>,
) {
    if decision.category != IncomingHitCategory::Environmental {
        let multipliers = post_defense_damage_multipliers(decision.total_damage_mult, defense, enemy_debuff);
        for (i, mult) in multipliers.into_iter().enumerate() {
            if (mult - 1.0).abs() <= 1e-4 { continue; }
            let field = bytes.add(OFF_POST_DEFENSE_MULTS + i * 4).cast::<f32>();
            let value = ptr::read_unaligned(field);
            if value.is_finite() { ptr::write_unaligned(field, value * mult); }
        }
    }
    let poise = bytes.add(OFF_POISE_DAMAGE).cast::<f32>();
    if decision.suppress_flinch {
        ptr::write_unaligned(bytes.add(OFF_DAMAGE_LEVEL), 0u8);
        ptr::write_unaligned(poise, 0.0);
        ptr::write_unaligned(bytes.add(OFF_KNOCKBACK_MULT).cast::<f32>(), 0.0);
    } else if (decision.incoming_poise_damage_mult - 1.0).abs() > 1e-4 {
        let value = ptr::read_unaligned(poise);
        if value.is_finite() && value > 0.0 {
            ptr::write_unaligned(poise, value * decision.incoming_poise_damage_mult);
        }
    }
}

unsafe fn hostile_attacker<'a>(attacker: *mut c_void, bytes: *mut u8) -> Option<&'a ChrIns> {
    let source = if attacker.is_null() {
        ptr::read_unaligned(bytes.add(OFF_BULLET_OWNER_PTR).cast::<*mut c_void>())
    } else { attacker };
    if source.is_null() || (source as usize) == MAIN_PLAYER_CHR_PTR.load(Ordering::Acquire)
        || !is_chr_ins_object(source) { return None; }
    let chr = &*source.cast::<ChrIns>();
    (!is_friendly_or_ghost_chr_type(chr.chr_type) && !is_explicit_friendly_or_neutral_team(chr.team_type))
        .then_some(chr)
}

fn party_damage_multipliers(multiplier: f32, magic_multiplier: f32) -> [f32; 5] {
    let mut channels = [multiplier * magic_multiplier; 5];
    channels[0] = multiplier;
    channels
}

unsafe fn scale_native_hit(bytes: *mut u8, multiplier: f32, magic_multiplier: f32, orig: &impl Fn()) {
    if multiplier == 1.0 && magic_multiplier == 1.0 {
        orig();
        return;
    }
    let fields = bytes.add(OFF_POST_DEFENSE_MULTS).cast::<[f32; 5]>();
    let saved = ptr::read_unaligned(fields);
    let channels = party_damage_multipliers(multiplier, magic_multiplier);
    ptr::write_unaligned(fields, std::array::from_fn(|i| {
        if saved[i].is_finite() { saved[i] * channels[i] } else { saved[i] }
    }));
    orig();
    ptr::write_unaligned(fields, saved);
}

unsafe fn apply_demo_nonparty_player_hit(bytes: *mut u8, orig: &impl Fn()) {
    let demo_mult = crate::demo_mode::incoming_damage_multiplier();
    if !crate::demo_mode::immortal_1hp_enabled() {
        scale_native_hit(bytes, demo_mult, 1.0, orig);
        return;
    }
    let data_ptr = MAIN_PLAYER_DATA_MOD_PTR.load(Ordering::Acquire);
    let chr_ptr = MAIN_PLAYER_CHR_PTR.load(Ordering::Acquire);
    if !super::target::is_valid_user_ptr::<eldenring::cs::CSChrDataModule>(data_ptr) {
        scale_native_hit(bytes, demo_mult, 1.0, orig);
        return;
    }
    let data = &mut *(data_ptr as *mut eldenring::cs::CSChrDataModule);
    if (data.owner.as_ptr() as usize) != chr_ptr || data.hp <= 0 {
        scale_native_hit(bytes, demo_mult, 1.0, orig);
        return;
    }
    let hp = data.hp;
    let damage = bytes.add(OFF_FINAL_DAMAGE).cast::<i32>();
    data.hp = i32::MAX;
    ptr::write_unaligned(damage, 0);
    scale_native_hit(bytes, demo_mult, 1.0, orig);
    let final_damage = ptr::read_unaligned(damage);
    let settled_hp = crate::demo_mode::settle_demo_immortal_hp(hp, final_damage);
    data.hp = settled_hp;
    ptr::write_unaligned(damage, (hp - settled_hp).max(0));
}

unsafe fn apply_native_party_hit(slot: Option<usize>, module: usize, bytes: *mut u8, orig: &impl Fn()) {
    let Some(slot) = slot else { orig(); return };
    let _guard = party::lock_hit();
    let now = Instant::now();
    let Some(hit) = party::snapshot_hit(slot, module, now) else { orig(); return };
    let tank_protected = slot == 0 && super::tank::protects(hit.target, now);
    let demo_immortal = slot == 0 && crate::demo_mode::immortal_1hp_enabled();
    let protected = tank_protected || demo_immortal;
    let demo_mult = if slot == 0 {
        crate::demo_mode::incoming_damage_multiplier()
    } else {
        1.0
    };
    if hit.shield == 0 && !protected {
        scale_native_hit(bytes, hit.mitigation * demo_mult, hit.magic_mitigation, orig);
        let hp = (*hit.data).hp;
        party::settle_hit(slot, hit.target, now, |_| (hp, ()));
        return;
    }
    let hp = (*hit.data).hp;
    let shield_hit = ShieldHit::new(hp, hit.shield);
    let damage = bytes.add(OFF_FINAL_DAMAGE).cast::<i32>();
    // This HP is the integer threshold in the original's damage units. The original still
    // decides and executes death exactly once, including hits at the minimum scaling ratio.
    (*hit.data).hp = if protected { i32::MAX } else { shield_hit.native_hp() };
    ptr::write_unaligned(damage, 0);
    scale_native_hit(bytes, hit.mitigation * demo_mult * shield_hit.ratio(), hit.magic_mitigation, orig);
    let final_damage = ptr::read_unaligned(damage);
    if let Some(result) = complete_shield_hit(slot, hit, now, |pool| {
        let mut result = shield_hit.settle(final_damage, pool, now);
        if protected {
            result.hp = crate::demo_mode::settle_protected_hp(
                result.hp,
                tank_protected,
                demo_immortal,
                |h| super::tank::clamp_hit(hit.target, h, now),
            );
            result.hp_damage = (hp - result.hp).max(0);
        }
        result
    }) {
        ptr::write_unaligned(damage, result.hp_damage);
    }
}

unsafe fn complete_shield_hit(
    slot: usize,
    hit: party::PartyHit,
    now: Instant,
    settle: impl FnOnce(&mut super::shield_pool::ShieldPool) -> super::shield_pool::ShieldSettlement,
) -> Option<super::shield_pool::ShieldSettlement> {
    let result = party::settle_hit(slot, hit.target, now, |pool| {
        let result = settle(pool);
        (result.hp, result)
    })?;
    (*hit.data).hp = result.hp;
    if result.broke_blackest_night {
        super::tank::on_blackest_night_broken();
    }
    events::push_shield_absorption(hit.target.handle, hit.position + Vec3::Y * 1.55, result.absorbed);
    Some(result)
}

#[derive(Clone, Copy)]
pub(super) enum ProbeDamage {
    Chip,
    Heavy,
}

impl ProbeDamage {
    fn mitigated_hp(self, current_hp: i32, mitigation: f32) -> i64 {
        let raw = match self {
            Self::Chip => 600.0,
            Self::Heavy => f64::from(current_hp) * 1.15,
        };
        (raw * f64::from(mitigation)).round() as i64
    }
}

/// Damage probes start at the party mitigation stage, in real HP units. Called from the
/// existing simulation task with a refreshed roster and no synthetic engine attack data.
pub(super) unsafe fn apply_party_probe(
    target: party::PartyTarget,
    damage: ProbeDamage,
    now: Instant,
) -> Option<super::shield_pool::ShieldSettlement> {
    let _guard = party::lock_hit();
    let (slot, module) = party::probe_slot(target)?;
    let hit = party::snapshot_hit(slot, module, now)?;
    let hp = (*hit.data).hp;
    let mitigated = damage.mitigated_hp(hp, hit.mitigation);
    complete_shield_hit(slot, hit, now, |pool| {
        ShieldHit::new(hp, hit.shield).settle_mitigated(mitigated, pool, now)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::boss_telegraph_table::TelegraphDangerTier;
    use crate::combat::havok_sweep::SweepSourceKind;
    use crate::combat::telegraph_probe::{
        EnemyExclusionVolume, EnemyTelegraphRing, TelegraphPhase, TelegraphShape,
    };
    use glam::Vec3;

    #[test]
    fn scholar_healing_ward_multiplies_only_nonphysical_channels() {
        assert_eq!(party_damage_multipliers(1.0, 0.95), [1.0, 0.95, 0.95, 0.95, 0.95]);
        let soil_and_shield = 0.9 * 0.8;
        assert_eq!(
            party_damage_multipliers(soil_and_shield, 0.95),
            [soil_and_shield, soil_and_shield * 0.95, soil_and_shield * 0.95,
             soil_and_shield * 0.95, soil_and_shield * 0.95],
        );
    }

    #[test]
    fn scholar_test_heavy_uses_party_multipliers_and_shared_shield_threshold() {
        use super::super::shield_pool::{ShieldKind, ShieldPool, ShieldSettlement};
        use std::time::Duration;

        let now = Instant::now();
        let hp = 1600;
        let mut pool = ShieldPool::default();
        for (kind, capacity) in [(ShieldKind::Galvanize, 500), (ShieldKind::Catalyze, 400)] {
            pool.grant(kind, capacity, Duration::from_secs(30), now);
        }
        let mitigation = party::incoming_multiplier(Some((Vec3::ZERO, 8.0)), Vec3::ZERO, true);
        let chip = ProbeDamage::Chip.mitigated_hp(hp, mitigation);
        assert_eq!(chip, 486);
        let chip_hit = ShieldHit::new(hp, 900).settle_mitigated(chip, &mut pool, now);
        assert_eq!(chip_hit.hp, hp);
        let shield = pool.snapshot(hp, now);
        assert_eq!((shield.base_shield, shield.catalyze_shield), (14, 400));

        let heavy = ProbeDamage::Heavy.mitigated_hp(hp, 1.0);
        assert_eq!(heavy, 1840);
        assert_eq!(ProbeDamage::Heavy.mitigated_hp(hp, mitigation), 1490);
        assert_eq!(
            ShieldHit::new(hp, 414).settle_mitigated(heavy, &mut pool, now),
            ShieldSettlement { hp: 174, hp_damage: 1426, absorbed: 414, broke_blackest_night: false },
        );
        assert_eq!(pool.snapshot(hp, now).total_shield, 0);
        for shield in [0, 239, 240, 241] {
            pool.grant(ShieldKind::Galvanize, shield, Duration::from_secs(30), now);
            let result = ShieldHit::new(hp, shield).settle_mitigated(heavy, &mut pool, now);
            assert_eq!(result.hp, (shield - 240).max(0));
            assert_eq!(result.absorbed, shield);
        }
    }

    fn mk_hit() -> IncomingHitContext {
        IncomingHitContext {
            attacker_is_hostile_chr: true,
            throw_flag: 0,
            is_throw_tick: false,
            damage_level: 1,
            poise_damage: 25.0,
            matched_w06d_omen: false,
            player_is_guarding: false,
        }
    }

    #[test]
    fn typed_enemy_debuff_scales_physical_and_each_nonphysical_channel_for_its_attacker() {
        let attacker = TargetHandleKey { selector_raw: 10, block_id_raw: 1 };
        let other = TargetHandleKey { selector_raw: 11, ..attacker };
        let debuff = EnemyDamageDebuff {
            handle: attacker,
            remaining_secs: 15.0,
            damage_mult: 0.95,
            magic_damage_mult: Some(0.90),
            label: "test typed reduction",
        };
        let damage = |handle, entries: &[EnemyDamageDebuff]| {
            let matched = match_enemy_debuff(entries, handle, true);
            post_defense_damage_multipliers(1.0, PlayerTempDefense::default(), matched)
                .map(|mult| (1000.0 * mult).round() as i32)
        };
        assert_eq!(damage(attacker, &[debuff]), [950, 900, 900, 900, 900]);
        assert_eq!(damage(other, &[debuff]), [1000; 5]);
        assert_eq!(damage(attacker, &[EnemyDamageDebuff { remaining_secs: 0.0, ..debuff }]), [1000; 5]);
    }

    #[test]
    fn four_way_classification_and_poise_scaling_decisions_are_exact() {
        let cfg = CombatPacingPreset::FfxivStandard.to_config();

        // 1. Plain hostile auto-attack -> 0.20x mitigated + flinch resisted!
        let d_auto = evaluate_incoming_hit(&cfg, &mk_hit(), None);
        assert_eq!(d_auto.category, IncomingHitCategory::PlainAutoAttack);
        assert!((d_auto.pacing_mult - 0.20).abs() < 1e-5);
        assert!((d_auto.total_damage_mult - 0.20).abs() < 1e-5);
        assert!(d_auto.suppress_flinch);
        assert_eq!(d_auto.pacing_note.as_deref(), Some("平A减伤 -80%"));

        // 1b. Plain auto-attack while holding shield guard -> 0.20x mitigated, guard reaction preserved!
        let mut guarded = mk_hit();
        guarded.player_is_guarding = true;
        let d_guard = evaluate_incoming_hit(&cfg, &guarded, None);
        assert_eq!(d_guard.category, IncomingHitCategory::PlainAutoAttack);
        assert!(!d_guard.suppress_flinch);
        assert!((d_guard.total_damage_mult - 0.20).abs() < 1e-5);

        // W08c: Standard retains the visible Omen damage penalty and removes the reaction.
        let mut omen = mk_hit();
        omen.damage_level = 2;
        omen.matched_w06d_omen = true;
        let d_omen = evaluate_incoming_hit(&cfg, &omen, None);
        assert_eq!(d_omen.category, IncomingHitCategory::VisibleOmenMechanic);
        assert!((d_omen.pacing_mult - 1.05).abs() < 1e-5);
        assert!(d_omen.suppress_flinch);
        assert_eq!(d_omen.incoming_poise_damage_mult, 0.0);
        let savage = CombatPacingPreset::SavageHighThreat.to_config();
        assert!(!evaluate_incoming_hit(&savage, &omen, None).suppress_flinch);
        assert_eq!(d_omen.pacing_note.as_deref(), Some("橙圈重罚 +5%"));

        // High custom multipliers (up to 5.00x damage / 10.00x poise) are respected without clipping at 3.00x!
        let hi_cfg = CombatPacingConfig {
            preset: CombatPacingPreset::Custom,
            poise_resist_auto_attack: false,
            auto_attack_damage_mult: 4.50,
            omen_damage_mult: 5.00,
            player_outgoing_mult: 5.00,
            player_poise_mult: 10.00,
        }
        .sanitized();
        let d_hi_omen = evaluate_incoming_hit(&hi_cfg, &omen, None);
        assert!((d_hi_omen.total_damage_mult - 5.00).abs() < 1e-5);
        assert!((d_hi_omen.incoming_poise_damage_mult - 0.10).abs() < 1e-5);
        let d_hi_auto = evaluate_incoming_hit(&hi_cfg, &mk_hit(), None);
        assert!((d_hi_auto.total_damage_mult - 4.50).abs() < 1e-5);
        assert!((d_hi_auto.incoming_poise_damage_mult - 0.10).abs() < 1e-5);

        // 2b. Unwarned heavy hit (dl=4/6/7/9/10/11, matched_w06d_omen=false):
        //     Under FFXIV poise immunity (`poise_resist_auto_attack = true`), non-Omen hits suppress
        //     stagger/knockback (`suppress_flinch=true`) and NEVER apply Omen penalty; when poise resist
        //     is disabled (`hi_cfg`), vanilla stagger is preserved (`suppress_flinch=false`) and `<= 1.00x`!
        for heavy_dl in [4u8, 6, 7, 9, 10, 11] {
            let mut heavy = mk_hit();
            heavy.damage_level = heavy_dl;
            heavy.matched_w06d_omen = false;
            let d_heavy = evaluate_incoming_hit(&cfg, &heavy, None);
            assert_eq!(d_heavy.category, IncomingHitCategory::UnwarnedHeavyHit);
            assert!(d_heavy.suppress_flinch, "non-Omen heavy swing must be poise-immune in FfxivStandard");
            assert_eq!(d_heavy.incoming_poise_damage_mult, 0.0);
            assert!(
                (d_heavy.pacing_mult - 0.20).abs() < 1e-5 && d_heavy.pacing_mult <= 1.0,
                "unwarned heavy dl={heavy_dl} must never exceed 1.00x, got {}",
                d_heavy.pacing_mult
            );
            assert_eq!(d_heavy.pacing_note.as_deref(), Some("重击减伤 -80%"));
            if let Some(ref note) = d_heavy.pacing_note {
                assert!(!note.contains("橙圈") && !note.contains("重罚"));
            }
            // With poise_resist_auto_attack = false and high custom auto_attack_damage_mult:
            let d_hi_heavy = evaluate_incoming_hit(&hi_cfg, &heavy, None);
            assert!(!d_hi_heavy.suppress_flinch);
            assert!((d_hi_heavy.pacing_mult - 1.00).abs() < 1e-5);
            assert!(d_hi_heavy.pacing_note.is_none());
        }

        // 3. Throw / grab catch & damage tick:
        //    - Unwarned grab -> 1.00x (zero penalty) & NEVER poise-suppressed!
        //    - Visible Omen grab -> 1.05x penalized & NEVER poise-suppressed!
        let mut grab_catch = mk_hit();
        grab_catch.throw_flag = 1;
        let d_catch = evaluate_incoming_hit(
            &cfg,
            &grab_catch,
            Some(ActiveJobMitigation {
                label: "心眼",
                damage_mult: 0.90,
            }),
        );
        assert_eq!(d_catch.category, IncomingHitCategory::ThrowGrab);
        assert!(!d_catch.suppress_flinch);
        assert!((d_catch.pacing_mult - 1.00).abs() < 1e-5);
        assert!(d_catch.pacing_note.is_none());
        assert!(d_catch.job_mitigation.is_none(), "initial grab catch must not consume job mitigation");

        let mut grab_tick = mk_hit();
        grab_tick.throw_flag = 2;
        grab_tick.is_throw_tick = true;
        let d_tick_unwarned = evaluate_incoming_hit(&cfg, &grab_tick, None);
        assert_eq!(d_tick_unwarned.category, IncomingHitCategory::ThrowGrab);
        assert!((d_tick_unwarned.pacing_mult - 1.00).abs() < 1e-5);
        assert!(d_tick_unwarned.pacing_note.is_none());
        assert!(!d_tick_unwarned.suppress_flinch);

        grab_tick.matched_w06d_omen = true;
        let d_tick_warned = evaluate_incoming_hit(&cfg, &grab_tick, None);
        assert_eq!(d_tick_warned.category, IncomingHitCategory::ThrowGrab);
        assert!((d_tick_warned.pacing_mult - 1.05).abs() < 1e-5);
        assert_eq!(d_tick_warned.pacing_note.as_deref(), Some("投技重罚 +5%"));
        assert!(!d_tick_warned.suppress_flinch);

        // 4. Environmental / non-hostile -> STRICTLY 1.00x untouched & never consumes job mitigation!
        let mut env = mk_hit();
        env.attacker_is_hostile_chr = false;
        env.damage_level = 4;
        let d_env = evaluate_incoming_hit(
            &cfg,
            &env,
            Some(ActiveJobMitigation {
                label: "心眼",
                damage_mult: 0.90,
            }),
        );
        assert_eq!(d_env.category, IncomingHitCategory::Environmental);
        assert!((d_env.pacing_mult - 1.0).abs() < 1e-5);
        assert!((d_env.total_damage_mult - 1.0).abs() < 1e-5);
        assert!(!d_env.suppress_flinch);
        assert!(d_env.job_mitigation.is_none());
        assert!(d_env.pacing_note.is_none());
    }

    #[test]
    fn job_mitigation_combines_multiplicatively_pre_hit_without_fake_heal() {
        let cfg = CombatPacingPreset::FfxivStandard.to_config();
        let mit = ActiveJobMitigation {
            label: "心眼",
            damage_mult: 0.90,
        };
        let d = evaluate_incoming_hit(&cfg, &mk_hit(), Some(mit));
        assert!((d.total_damage_mult - 0.18).abs() < 1e-5);
        assert_eq!(d.job_mitigation, Some(mit));
        // If final_damage = 90 after 0.90x job mitigation, pre-mit was 100 -> saved = 10 HP!
        assert_eq!(compute_job_mitigated_hp(90, 0.90), 10);
        assert_eq!(compute_job_mitigated_hp(0, 0.90), 0);
    }

    #[test]
    fn vanilla_souls_preset_and_dormancy_restore_exact_passthrough() {
        let vanilla = CombatPacingPreset::VanillaSouls.to_config();
        assert!(vanilla.is_vanilla_passthrough());
        assert_eq!(vanilla.infer_matching_preset(), CombatPacingPreset::VanillaSouls);

        let d = evaluate_incoming_hit(&vanilla, &mk_hit(), None);
        assert!((d.pacing_mult - 1.0).abs() < 1e-6);
        assert!(!d.suppress_flinch);
        assert!(d.pacing_note.is_none());

        // Switching standard -> dormant -> vanilla must restore exact 1.00x outgoing multiplier
        sync_runtime_state(true, CombatPacingPreset::FfxivStandard.to_config());
        assert!((effective_player_outgoing_mult() - 1.65).abs() < 1e-5);
        disarm_runtime();
        assert!((effective_player_outgoing_mult() - 1.00).abs() < 1e-6);
        sync_runtime_state(true, vanilla);
        assert!((effective_player_outgoing_mult() - 1.00).abs() < 1e-6);
        disarm_runtime();
    }

    #[test]
    fn recent_omen_cache_matches_active_and_inflight_projectile_windows() {
        let mut cache = RecentOmenCache::default();
        let h_melee = TargetHandleKey {
            selector_raw: 0x1001,
            block_id_raw: 1,
        };
        let h_caster = TargetHandleKey {
            selector_raw: 0x1002,
            block_id_raw: 1,
        };
        let dummy_ring = EnemyTelegraphRing {
            center: Vec3::ZERO,
            forward: Vec3::Z,
            radius: 3.0,
            shape: TelegraphShape::Circle { radius: 3.0 },
            danger: TelegraphDangerTier::HeavyAoe,
            exclusion: EnemyExclusionVolume::default(),
            progress: 1.0,
            is_active_hit: true,
            fade_alpha: 1.0,
        };
        let mk_tele = |handle, ref_id, src, name: &str, act: &str| ActiveEnemyTelegraph {
            handle,
            npc_id: 3251,
            npc_param_id: 32510000,
            is_locked: false,
            display_name: name.to_string(),
            action_label: act.to_string(),
            danger: TelegraphDangerTier::HeavyAoe,
            has_name_metadata: true,
            sweep_source: SweepSourceKind::HavokRealTime,
            anim_id: 3000,
            anim_time: 1.0,
            anim_length: 2.0,
            window_start: 0.8,
            window_end: 1.3,
            progress: 1.0,
            phase: TelegraphPhase::ActiveHit,
            action_type: 1,
            behavior_judge_id: 0,
            ref_param_id: ref_id,
            associated_atk_ids: [0; 4],
            associated_atk_id_count: 0,
            source_kind: src,
            ring: dummy_ring,
            rings: vec![dummy_ring],
            offset_xz_m: [0.0, 0.0],
            yaw_offset_deg: 0.0,
            live_hit_capsules: Vec::new(),
            live_bullet_rays: Vec::new(),
            distance_m: 4.0,
            body_radius_m: 1.0,
            raw_hit_radius_m: 1.5,
            measured_reach_m: 3.0,
            resolved_dmy_count: 2,
            fwd_offset_m: 1.0,
        };

        let teles = vec![
            mk_tele(
                h_melee,
                3251001,
                TelegraphSourceKind::MeleeAtkParam,
                "大树守卫",
                "盾牌重砸",
            ),
            mk_tele(
                h_caster,
                900100,
                TelegraphSourceKind::BulletParam,
                "流刑法师",
                "辉石魔砾",
            ),
        ];
        cache.update(10.0, &teles);
        assert_eq!(
            cache.match_hit(h_melee, 3251001, false),
            Some(("大树守卫".to_string(), "盾牌重砸".to_string()))
        );

        // 0.30s after melee windup ends: exact matching atk_param_id still matches within 0.55s grace;
        // DIFFERENT melee atk_param_id (e.g., an unwarned auto-attack 3251290 right after Omen 3251001)
        // MUST NEVER cross-match!
        cache.update(10.30, &[]);
        assert!(cache.match_hit(h_melee, 3251001, false).is_some());
        assert!(
            cache.match_hit(h_melee, 3251290, false).is_none(),
            "unwarned melee atk_param_id=3251290 must NEVER cross-match prior Omen ref=3251001!"
        );
        cache.update(10.80, &[]);
        assert!(cache.match_hit(h_melee, 3251001, false).is_none());

        // Composite melee + concurrent shockwave bullet (`associated_atk_ids = [3251140, 3251141]`):
        // matches BOTH registered IDs, rejects unrelated melee `3251290` AND unrelated bullet `999999`!
        let mut comp_tele = mk_tele(
            h_melee,
            3251140,
            TelegraphSourceKind::MeleeAtkParam,
            "大树守卫",
            "黄金戟大回旋",
        );
        comp_tele.associated_atk_ids = [3251140, 3251141, 0, 0];
        comp_tele.associated_atk_id_count = 2;
        cache.update(11.0, &[comp_tele]);
        assert_eq!(
            cache.match_hit(h_melee, 3251140, false),
            Some(("大树守卫".to_string(), "黄金戟大回旋".to_string()))
        );
        assert_eq!(
            cache.match_hit(h_melee, 3251141, true),
            Some(("大树守卫".to_string(), "黄金戟大回旋".to_string()))
        );
        assert!(cache.match_hit(h_melee, 3251290, false).is_none());
        assert!(cache.match_hit(h_melee, 999999, true).is_none());

        // Caster's in-flight bullet still matches 2.0s later (within 3.50s bullet grace), expires at 14.0s!
        cache.update(12.0, &[]);
        assert_eq!(
            cache.match_hit(h_caster, 999999, true),
            Some(("流刑法师".to_string(), "辉石魔砾".to_string()))
        );
        cache.update(14.0, &[]);
        assert!(cache.match_hit(h_caster, 999999, true).is_none());

        // BulletParam ID namespace isolation: if a BulletParam Omen has ref_param_id == 3251310 (bullet_id)
        // and associated_atk_ids == [888001], a melee hit with atk_param_id == 3251310 MUST NOT match it!
        let mut bullet_ns = mk_tele(
            h_caster,
            3251310,
            TelegraphSourceKind::BulletParam,
            "流刑法师",
            "远程射击",
        );
        bullet_ns.associated_atk_ids = [888001, 0, 0, 0];
        bullet_ns.associated_atk_id_count = 1;
        cache.update(15.0, &[bullet_ns]);
        assert!(
            cache.match_hit(h_caster, 3251310, false).is_none(),
            "melee atk_param_id must never collide with BulletParam ref_param_id namespace!"
        );
        assert_eq!(
            cache.match_hit(h_caster, 888001, true),
            Some(("流刑法师".to_string(), "远程射击".to_string()))
        );

        // Interrupted early windup (`Windup, progress = 0.30`): only gets 0.12s short refresh window,
        // so 0.20s after interruption it MUST be expired (zero ghost +15% penalty)!
        let mut early_windup = mk_tele(
            h_melee,
            3251500,
            TelegraphSourceKind::MeleeAtkParam,
            "大树守卫",
            "黄金戟重劈",
        );
        early_windup.phase = TelegraphPhase::Windup;
        early_windup.progress = 0.30;
        cache.update(20.0, &[early_windup]);
        assert!(cache.match_hit(h_melee, 3251500, false).is_some());
        cache.update(20.20, &[]);
        assert!(
            cache.match_hit(h_melee, 3251500, false).is_none(),
            "interrupted early windup must expire within 0.12s and not linger for 0.55s!"
        );

        // Unstamped castbar-only `Windup` (`rings.is_empty()`): NEVER caches as a visible ground Omen!
        let mut unstamped = mk_tele(
            h_melee,
            3251600,
            TelegraphSourceKind::MeleeAtkParam,
            "大树守卫",
            "黄金戟重劈",
        );
        unstamped.rings.clear();
        cache.update(25.0, &[unstamped]);
        assert!(
            cache.match_hit(h_melee, 3251600, false).is_none(),
            "unstamped castbar-only Windup (no visible ground Omen) must NEVER trigger Omen penalty!"
        );
    }
}
