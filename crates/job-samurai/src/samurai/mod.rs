//! Pure Rust FFXIV Samurai combat state machine & frozen HUD snapshot contract (`W01a`..`W07b`).

pub mod actions;
pub mod snapshot;
pub mod state;

pub use actions::{
    resolve_limit_break_tier, skill_faces_target, ActiveCastKind, IaijutsuVariant, SamSkill,
    SamuraiUnlockCaps, SkillMeta,
};
pub use snapshot::{
    CastBarSnapshot, QuickBarSnapshot, QuickItemKind, QuickItemSlot, SamuraiHudSnapshot,
    SkillSlotSnapshot,
};
pub use state::{
    CastOutcome, ComboStep, ExecutedSkill, RejectReason, SamuraiStateMachine, SenFlags,
    StartedCast, TickEvents,
};
