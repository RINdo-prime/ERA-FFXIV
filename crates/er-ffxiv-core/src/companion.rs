//! Job-published scene data for the shared 3D companion and effect passes.

pub use glam::{Quat, Vec3};

use crate::combat::party::PartyTarget;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CompanionModel {
    Eos,
    Selene,
    Seraph,
    /// Dark Knight Lv80+ Living Shadow (`Pet[17] 英雄的掠影`: `c0101e9174_top` + `w1599b0001`).
    Fray,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompanionAnimationPhase {
    Idle,
    Moving,
    Casting,
    Summoning,
    Dismissing,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompanionAnimation {
    pub phase: CompanionAnimationPhase,
    pub pap_path: &'static str,
    pub clip_index: u16,
    pub clip_name: &'static str,
    pub duration_sec: f32,
    pub looping: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompanionRenderState {
    pub model: CompanionModel,
    pub position: Vec3,
    /// World-space rotation with local +Z forward and +Y up.
    pub orientation: Quat,
    pub scale: f32,
    /// Opacity multiplier `[0.0..=1.0]` driven by native `C094` fade tracks (`1.0` = opaque).
    pub alpha: f32,
    pub animation: CompanionAnimation,
    pub anim_time: f32,
    pub ambient_avfx: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CompanionVfxAnchor {
    Player {
        position: Vec3,
    },
    /// Use the live companion skeleton; this release pose is the fallback after a transition.
    Companion(CompanionRenderState),
    /// Use this frozen pose even if the active companion is replaced or hidden.
    FrozenCompanion(CompanionRenderState),
    Party {
        target: PartyTarget,
        position: Vec3,
    },
    /// Arbitrary world-space target point (e.g. hostile enemy or ground aim for offensive pets).
    WorldPoint(Vec3),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CompanionVfxLink {
    pub avfx_path: &'static str,
    pub source: CompanionRenderState,
    pub target: PartyTarget,
    pub target_position: Vec3,
    pub source_bpid: u16,
    pub target_bpid: u16,
}

/// TMB owns frame timing, binders and clip selection. The referenced AVFX and SCD lists
/// also let a consumer preload the dependency set. Targets are in party roster order.
#[derive(Clone, Debug, PartialEq)]
pub struct CompanionVfxCast {
    pub action_id: u32,
    pub source: CompanionVfxAnchor,
    pub targets: [Option<CompanionVfxAnchor>; crate::combat::party::PARTY_SIZE],
    pub release_tmb: &'static str,
    pub hit_tmb: Option<&'static str>,
    pub avfx_paths: &'static [&'static str],
    pub scd_paths: &'static [&'static str],
}

#[derive(Clone, Debug, PartialEq)]
pub enum CompanionVfxEvent {
    Cast(CompanionVfxCast),
    LinkStarted(CompanionVfxLink),
    LinkEnded {
        link: CompanionVfxLink,
        exit_timeline: u16,
    },
    PlayerLoopStarted {
        avfx_path: &'static str,
        duration_sec: f32,
    },
    PlayerLoopEnded {
        avfx_path: &'static str,
        exit_timeline: u16,
        release_avfx_path: &'static str,
    },
}
