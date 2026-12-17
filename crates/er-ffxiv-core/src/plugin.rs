//! Multi-job plugin abstraction (`JobPlugin` + `JobRegistry`) for `er-ffxiv-core`.
//!
//! Strictly job-agnostic: `er-ffxiv-core` has ZERO dependency on any concrete job crate
//! (such as `job-samurai`) and ZERO hardcoded job skill IDs.

use std::collections::VecDeque;
use std::path::Path;

use glam::Vec3;
use hudhook::RenderContext;
use imgui::{TextureId, Ui};
use parking_lot::Mutex;

use crate::anim_bridge;
use crate::audio::cache::ScdAudioStore;
use crate::audio::mixer::SkillAudioScheduler;
use crate::audio::wasapi::WasapiAudioEngine;
use crate::avfx::loader::AvfxAssetStore;
use crate::avfx::sim::AvfxPlayer;
use crate::combat::build_stats::PlayerBuildSnapshot;
use crate::combat::geometry::{CombatHitEngine, CombatStepOutput};
use crate::combat::limit_break::{LimitBreakGauge, LimitBreakSnapshot};
use crate::combat::target::{LockedTargetSnapshot, TargetHandleKey, TargetSource};
use crate::ffxiv_assets::PackedHudAtlas;
use crate::game_state::GameSnapshot;
use crate::hud::cast_bar::TargetCastBarView;
use crate::hud::layout::HudLayout;
use crate::hud::HotbarClick;
use crate::keybinds::{HotbarAction, KeyChord, KeybindProfile, ALT, CTRL, SHIFT, SLOT_COUNT};
use crate::input_mode::ControlMode;
use crate::native_items::QuickBarSnapshot;
use crate::weapon_detect::{PredictedJob, WeaponHotSnapshot, WEP_TYPE_SEAL};

/// Platform-wide job identifier.
///
/// Only ONE job is ever active at a time (`JobId::VanillaFallback` means complete dormancy).
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum JobId {
    /// No active job plugin; all job HUD/hotkeys/3D overlays dormant and Elden Ring runs natively.
    #[default]
    VanillaFallback = 0,
    /// FFXIV Samurai (`job-samurai`, Katana `wepType == 13`).
    Samurai = 1,
    /// FFXIV Red Mage (`job-redmage`, Thrusting Sword `wepType == 15`).
    RedMage = 2,
    /// Scholar (`job-scholar`, Sacred Seal `wepType == 61`).
    Scholar = 3,
    /// Dark Knight (`job-darkknight`, Greatsword `wepType == 5`).
    DarkKnight = 4,
}

impl JobId {
    #[inline]
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Samurai,
            2 => Self::RedMage,
            3 => Self::Scholar,
            4 => Self::DarkKnight,
            _ => Self::VanillaFallback,
        }
    }

    #[inline]
    pub const fn is_active_job(self) -> bool {
        !matches!(self, Self::VanillaFallback)
    }

    #[inline]
    pub const fn label(self) -> &'static str {
        match self {
            Self::VanillaFallback => "VanillaFallback (原版休眠)",
            Self::Samurai => "Samurai (武士)",
            Self::RedMage => "RedMage (赤魔法师)",
            Self::Scholar => "Scholar (学者)",
            Self::DarkKnight => "DarkKnight (暗黑骑士)",
        }
    }
}

/// Lifecycle state of the active job layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JobActivationState {
    #[default]
    Dormant,
    Active,
}

/// Unified action input source shared across keyboard hotkeys, MMO hotbar clicks,
/// Souls light-attack triggers, and debug panel controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionSource {
    Hotkey,
    MmoHotbar,
    SoulsAnim,
    DebugUi,
}

impl ActionSource {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Hotkey => "HOTKEY",
            Self::MmoHotbar => "MMO_UI",
            Self::SoulsAnim => "SOULS_ANIM",
            Self::DebugUi => "DEBUG_UI",
        }
    }
}

/// Keyboard or mouse side-button press captured in `before_wnd_proc` and drained on the render thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyInput {
    pub vk: u16,
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

impl HotkeyInput {
    pub fn chord(self) -> Option<KeyChord> {
        let modifiers = (u8::from(self.shift) * SHIFT)
            | (u8::from(self.ctrl) * CTRL)
            | (u8::from(self.alt) * ALT);
        KeyChord::new(self.vk, modifiers)
    }
}

/// Thread-safe FIFO queue decoupling `WndProc` hotkey capture from render-thread job dispatch.
pub struct HotkeyQueue {
    inner: Mutex<VecDeque<HotkeyInput>>,
}

impl Default for HotkeyQueue {
    fn default() -> Self {
        Self::new()
    }
}

impl HotkeyQueue {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(VecDeque::with_capacity(16)),
        }
    }

    pub fn push(&self, input: HotkeyInput) {
        let mut q = self.inner.lock();
        if q.len() >= 32 {
            q.pop_front();
        }
        q.push_back(input);
    }

    pub fn drain(&self) -> Vec<HotkeyInput> {
        let mut q = self.inner.lock();
        q.drain(..).collect()
    }

    pub fn clear(&self) {
        self.inner.lock().clear();
    }
}

/// Read-only per-job asset & cache diagnostics exposed to `F10` telemetry and logs.
#[derive(Debug, Clone, Default)]
pub struct JobCacheStats {
    pub assets_loaded: bool,
    pub hud_uploads: u32,
    pub avfx_skills_loaded: usize,
    pub avfx_textures_decoded: usize,
    pub scd_clips_cached: usize,
    pub scd_decodes: u64,
    pub asset_status: String,
    pub exd_status: String,
    pub avfx_status: String,
    pub audio_status: String,
}

/// Shared host resources provided to `JobPlugin::ensure_assets_loaded`.
pub struct JobAssetContext<'a> {
    pub ffxiv_root: &'a Path,
    pub render_context: &'a mut dyn RenderContext,
    pub avfx_store: &'a mut Option<AvfxAssetStore>,
    pub avfx_player: &'a mut AvfxPlayer,
    pub audio_store: &'a mut Option<ScdAudioStore>,
    pub audio_engine: &'a mut Option<WasapiAudioEngine>,
    pub audio_master_volume: f32,
}

/// Shared host services provided to `JobPlugin` during activation, deactivation, input & tick.
pub struct JobServices<'a> {
    pub game: &'a GameSnapshot,
    pub target: &'a LockedTargetSnapshot,
    pub quick_items: &'a QuickBarSnapshot,
    pub player_forward: Vec3,
    pub player_moving: bool,
    pub control_mode: ControlMode,
    pub auto_face_target_enabled: bool,
    pub enable_avfx: bool,
    pub avfx_store: Option<&'a AvfxAssetStore>,
    pub avfx_player: &'a mut AvfxPlayer,
    pub audio_store: Option<&'a ScdAudioStore>,
    pub audio_engine: Option<&'a WasapiAudioEngine>,
    pub audio_scheduler: &'a mut SkillAudioScheduler,
    pub combat_engine: &'a mut CombatHitEngine,
    pub limit_break: &'a mut LimitBreakGauge,
    /// Verified non-DoT outgoing damage settled during the latest frame (used by job lifesteal buffs like Bloodbath).
    pub recent_dealt_non_dot_damage: i32,
    /// Cross-job read-only Elden Ring build snapshot (RL, weapon upgrade, active-slot AR, poise ref, Scadutree DLC mult).
    pub build: &'a PlayerBuildSnapshot,
    pub baseline_ar: f32,
    pub fallback_cast_id: &'a mut u64,
    pub flash_requested: &'a mut bool,
}

/// Shared reasons a job must stop its active cast this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CastInterruption {
    HardControl,
    Roll,
    Movement,
}

/// Pure, job-agnostic policy deciding whether a skill cast should auto-face the active target.
///
/// - Respects user toggle (`auto_face_enabled`) and data-driven skill metadata (`face_target_on_cast`,
///   which skips pure self-buffs without hardcoding any job skill IDs in `er-ffxiv-core`).
/// - Never overrides native Souls R1 echoes (`ActionSource::SoulsAnim`).
/// - Active in MMO mode (both `HardLock` & `SoftSelect`) and whenever a `SoftSelect`/locked target
///   is active during explicit skill hotkeys/clicks.
#[inline]
pub const fn should_auto_face_on_cast(
    auto_face_enabled: bool,
    control_mode: ControlMode,
    source: ActionSource,
    face_target_on_cast: bool,
    has_active_target: bool,
) -> bool {
    if !auto_face_enabled || !face_target_on_cast || !has_active_target {
        return false;
    }
    match source {
        ActionSource::SoulsAnim => false,
        ActionSource::Hotkey | ActionSource::MmoHotbar | ActionSource::DebugUi => match control_mode
        {
            ControlMode::Mmo | ControlMode::Souls => true,
        },
    }
}

impl<'a> JobServices<'a> {
    pub fn cast_interruption(&self) -> Option<CastInterruption> {
        if self.game.cast_hard_controlled {
            Some(CastInterruption::HardControl)
        } else if self.game.is_dodging {
            Some(CastInterruption::Roll)
        } else if self.player_moving {
            Some(CastInterruption::Movement)
        } else {
            None
        }
    }

    #[inline]
    pub fn next_fallback_cast_id(&mut self) -> u64 {
        *self.fallback_cast_id = self.fallback_cast_id.saturating_add(1);
        *self.fallback_cast_id
    }

    #[inline]
    pub fn trigger_flash(&mut self) {
        *self.flash_requested = true;
    }

    /// Resolve the authoritative Frame-0 horizontal forward vector for an outgoing skill cast.
    ///
    /// When `should_auto_face_on_cast(...)` is `true` and the active target is horizontally distinct
    /// from the player, atomically synchronizes:
    /// 1. `ChrIns` player model orientation via zero-MinHook `anim_bridge::request_face_target_pos`
    /// 2. `self.player_forward` & returned `Vec3` passed into `AvfxPlayer` and `CombatHitEngine`
    pub fn resolve_cast_forward(
        &mut self,
        source: ActionSource,
        face_target_on_cast: bool,
    ) -> Vec3 {
        if should_auto_face_on_cast(
            self.auto_face_target_enabled,
            self.control_mode,
            source,
            face_target_on_cast,
            self.target.has_active_target(),
        ) {
            return self.aim_at_selected_target(true);
        }
        self.player_forward
    }

    pub fn mmo_attack_target(&self, source: ActionSource, action_id: u32) -> Option<TargetHandleKey> {
        (self.control_mode == ControlMode::Mmo
            && self.target.source == TargetSource::SoftSelect
            && self.target.is_alive
            && should_auto_face_on_cast(
                self.auto_face_target_enabled,
                self.control_mode,
                source,
                true,
                self.target.has_active_target(),
            )
            && anim_bridge::supports_mmo_attack(action_id))
        .then_some(self.target.handle)
    }

    /// Aim dispatch-time effects. The matching animation instance owns body facing.
    pub fn resolve_tracked_cast_forward(&mut self) -> Vec3 {
        self.aim_at_selected_target(false)
    }

    pub fn resolve_ground_cast_forward(&mut self, point: Vec3) -> Vec3 {
        self.aim_at_world_point(point, true)
    }

    fn aim_at_selected_target(&mut self, request_orientation: bool) -> Vec3 {
        self.aim_at_world_point(self.target.world_pos, request_orientation)
    }

    fn aim_at_world_point(&mut self, point: Vec3, request_orientation: bool) -> Vec3 {
        let delta = Vec3::new(
            point.x - self.game.player_pos.x,
            0.0,
            point.z - self.game.player_pos.z,
        );
        let len_sq = delta.length_squared();
        if len_sq.is_finite() && len_sq > 1e-4 {
            if request_orientation {
                anim_bridge::request_face_target_pos(
                    point,
                    anim_bridge::DEFAULT_AUTO_FACE_FRAMES,
                );
            }
            self.player_forward = delta / len_sq.sqrt();
        }
        self.player_forward
    }
}

#[derive(Debug, Clone, Copy)]
pub struct GroundTargetPreview {
    pub action_id: u32,
    pub range: f32,
    pub radius: f32,
    pub point: Option<Vec3>,
    pub in_range: bool,
}

/// Shared host context provided to `JobPlugin::render_hud`.
pub struct JobRenderContext<'a> {
    pub layout: &'a HudLayout,
    pub hotbar_profile: &'a KeybindProfile,
    pub hotbar_move: &'a mut Option<(usize, usize)>,
    pub hotbar_editor_open: bool,
    pub target: &'a LockedTargetSnapshot,
    /// Optional projected screen coordinates `[x, y, ndc_z]` above the active target's head
    /// for rendering the authentic FFXIV floating overhead lock-on cursor arrow (`TargetCursor.uld`).
    pub target_overhead_screen: Option<[f32; 3]>,
    pub active_target_cast: Option<TargetCastBarView>,
    pub target_hp_trail_fraction: f32,
    pub show_target_positional_badge: bool,
    pub limit_break: LimitBreakSnapshot,
    pub mode: ControlMode,
    pub show_debug: bool,
    pub time_secs: f32,
    pub any_hud_hovered: &'a mut bool,
    pub toggle_mode: &'a mut bool,
    pub toggle_debug: &'a mut bool,
}

/// Shared host context provided to `JobPlugin::render_debug_panel`.
pub struct JobDebugContext<'a> {
    pub quick_items: &'a QuickBarSnapshot,
    pub build: &'a PlayerBuildSnapshot,
    pub last_scanned_targets: usize,
    pub baseline_ar: f32,
    pub avfx_player: &'a AvfxPlayer,
    pub combat_engine: &'a mut CombatHitEngine,
    pub limit_break: &'a mut LimitBreakGauge,
}

/// The Scholar's timed transformation and optional standing outfit.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SeraphismAttire {
    pub timed: bool,
    pub permanent: bool,
}

/// Core multi-job plugin contract implemented by each job crate (e.g. `job-samurai`).
pub trait JobPlugin: Send + Sync {
    fn id(&self) -> JobId;
    fn name_cn(&self) -> &'static str;

    fn dps_target(&self) -> crate::combat::dummy::DpsTarget {
        crate::combat::dummy::DpsTarget { label: self.name_cn(), low: 1.10, high: 1.30 }
    }

    /// Returns `true` if this job should activate when the player holds `wep_type`.
    fn matches_weapon(&self, wep_type: u16) -> bool;

    /// Scholar publishes the live effect and outfit preference together.
    fn seraphism_attire(&self) -> Option<SeraphismAttire> {
        None
    }

    /// Optional `EquipParamProtector` row IDs (e.g. bare head `10_000` and Jingasa `870_000`)
    /// whose bundled FFXIV head/hair `.partsbnd.dcx` stays mounted while this mod is loaded,
    /// keeping RAM-only vanilla face/eye/hair/neck hide masks active even across weapon switches
    /// (restored bit-for-bit on fault or mod unload; zero disk edits).
    fn persistent_head_replace_protector_ids(&self) -> &'static [u32] {
        &[]
    }

    /// Idempotent lazy asset loader: loads HUD atlas, AVFX skills, and `.scd` clips ONCE on first
    /// activation; subsequent calls while `assets_loaded == true` MUST be zero-cost no-ops.
    fn ensure_assets_loaded(&mut self, ctx: &mut JobAssetContext<'_>) -> Result<(), String>;

    /// Hook reserved for future multi-job (M9) VRAM/RAM reclamation while dormant.
    fn release_dormant_assets(&mut self);

    /// Called immediately when transitioning into this job.
    fn on_activate(&mut self, ctx: &mut JobServices<'_>);

    /// Called immediately when transitioning out of this job into dormancy or another job.
    /// Must cancel in-flight casts/queues and smoothly fade out attached AVFX & `.scd` audio.
    fn on_deactivate(&mut self, ctx: &mut JobServices<'_>);

    /// Advance recasts only. Dormant jobs must never emit gameplay or render events.
    fn tick_dormant(&mut self, _dt: f32) {}

    /// Called when exiting the live game world (loading screen / title screen).
    fn on_world_exit(&mut self);

    /// Per-frame job simulation update while active and in-world.
    fn tick(&mut self, dt: f32, menu_or_loading: bool, ctx: &mut JobServices<'_>);

    fn companion_render_state(&self) -> Option<crate::companion::CompanionRenderState> {
        None
    }

    /// Live two-ended anchors for an active link, refreshed independently of edge events.
    fn companion_vfx_link(&self) -> Option<crate::companion::CompanionVfxLink> {
        None
    }

    /// Drain after simulation/input. On a job switch, drain the outgoing plugin as well.
    fn drain_companion_vfx_events(&mut self) -> Vec<crate::companion::CompanionVfxEvent> {
        Vec::new()
    }

    fn ground_target_preview(&self, _player_pos: Vec3) -> Option<GroundTargetPreview> {
        None
    }

    /// Receives the latest terrain hit for the current input frame, or no hit.
    fn update_ground_target(&mut self, _available: bool, _point: Option<Vec3>, _ctx: &mut JobServices<'_>) {}

    /// Called on player roll rising edge while active.
    fn on_player_roll(&mut self, _ctx: &mut JobServices<'_>) {}

    /// Called when Souls-mode native light attack rising edge is detected (not bridge-owned).
    fn on_souls_light_attack(&mut self, _detected_anim_id: i32, _ctx: &mut JobServices<'_>) {}

    /// Fallback keyboard shortcuts outside the customizable skill bar (e.g. quick items).
    fn dispatch_hotkey(&mut self, key: HotkeyInput, ctx: &mut JobServices<'_>) -> bool;

    /// Stable action IDs and their default slots, in visual top-to-bottom order.
    fn hotbar_catalog(&self) -> [Option<HotbarAction>; SLOT_COUNT] {
        [None; SLOT_COUNT]
    }

    /// Stable slot migrations for saved profiles whose old actions became contextual.
    fn hotbar_action_replacements(&self) -> &'static [(u32, u32)] {
        &[]
    }

    /// Handle a hotbar or debug UI click routed through the unified dispatch path.
    fn handle_hotbar_click(
        &mut self,
        source: ActionSource,
        click: HotbarClick,
        ctx: &mut JobServices<'_>,
    );

    /// Consume per-frame outputs produced by `CombatHitEngine::evaluate` (impact VFX, DoTs, etc.).
    fn apply_combat_outputs(&mut self, combat_out: &CombatStepOutput, ctx: &mut JobServices<'_>);

    /// Apply target-specific job effects after hits are resolved and before native enqueue.
    fn modify_damage_requests(&mut self, _requests: &mut [crate::combat::damage_bridge::DamageRequest]) {}

    /// Optional job options in the existing F10 hotbar editor.
    fn has_combat_settings(&self) -> bool { false }
    fn render_combat_settings(&self, _ui: &Ui) {}

    /// Tick job-specific DoTs and return remaining DoT duration on `target_handle` (for target bar).
    fn tick_dots(
        &mut self,
        _dt: f32,
        _menu_open: bool,
        _target_handle: TargetHandleKey,
    ) -> f32 {
        0.0
    }

    /// Render job-specific HUD (target bar, gauges, 2x12 hotbar, quick-item bar, tooltips).
    /// Returns UI clicks to dispatch after rendering.
    fn render_hud(
        &mut self,
        ui: &Ui,
        ctx: &mut JobRenderContext<'_>,
    ) -> Vec<(ActionSource, HotbarClick)>;

    /// Render job-specific section inside the collapsible `[F10]` telemetry panel.
    fn render_debug_panel(
        &mut self,
        ui: &Ui,
        ctx: &mut JobDebugContext<'_>,
    ) -> Vec<(ActionSource, HotbarClick)>;

    /// Optional FFXIV native MP pool `(current_mp, max_mp)` displayed on the shared `Parameter.uld`
    /// MP gauge (e.g. Red Mage `0..10000` MP). Returns `None` to display Elden Ring native FP.
    fn job_mp_override(&self) -> Option<(u32, u32)> {
        None
    }

    fn darkknight_hud_snapshot(
        &self, _target: TargetHandleKey,
    ) -> Option<crate::combat::tank::DarkKnightHudSnapshot> {
        None
    }

    /// Optional read-only access to this job's single static `PackedHudAtlas` and its uploaded
    /// D3D12 `TextureId`, allowing shared `er-ffxiv-core` overlays (`FlyingText`, `ChatLog`) to
    /// render authentic `.uld` sprites & `UIColor.exd` palettes with ZERO extra texture uploads
    /// (`hud_uploads == 1`).
    fn shared_hud_atlas(&self) -> Option<(TextureId, &PackedHudAtlas)> {
        None
    }

    /// Fast path for frame polling. Avoid cloning diagnostic strings in built-in jobs.
    fn assets_loaded(&self) -> bool {
        self.cache_stats().assets_loaded
    }

    /// Return current lazy-load & cache diagnostics.
    fn cache_stats(&self) -> JobCacheStats;

    /// Compact single-line telemetry summary appended to 300-frame logs.
    fn telemetry_summary(&self) -> String;
}

/// Recorded transition emitted whenever `JobRegistry` switches the active job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobSwitchEvent {
    pub from: JobId,
    pub to: JobId,
    pub switch_count: u64,
}

/// Registry and single-active-job state machine owned by `HostOverlay`.
pub struct JobRegistry {
    plugins: Vec<Box<dyn JobPlugin>>,
    active_job: JobId,
    activation_state: JobActivationState,
    switch_count: u64,
}

impl Default for JobRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl JobRegistry {
    pub fn new() -> Self {
        Self {
            plugins: Vec::new(),
            active_job: JobId::VanillaFallback,
            activation_state: JobActivationState::Dormant,
            switch_count: 0,
        }
    }

    pub fn register(&mut self, plugin: Box<dyn JobPlugin>) {
        let id = plugin.id();
        if self.plugins.iter().any(|p| p.id() == id) {
            return;
        }
        let persistent_heads = plugin.persistent_head_replace_protector_ids();
        if !persistent_heads.is_empty() {
            crate::anim_bridge::register_persistent_head_replace_protectors(persistent_heads);
        }
        self.plugins.push(plugin);
    }

    #[inline]
    pub fn active_job(&self) -> JobId {
        self.active_job
    }

    #[inline]
    pub fn activation_state(&self) -> JobActivationState {
        self.activation_state
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.active_job.is_active_job()
    }

    #[inline]
    pub fn switch_count(&self) -> u64 {
        self.switch_count
    }

    pub fn registered_count(&self) -> usize {
        self.plugins.len()
    }

    pub fn all_plugins(&self) -> &[Box<dyn JobPlugin>] {
        &self.plugins
    }

    pub fn plugin_by_id(&self, id: JobId) -> Option<&dyn JobPlugin> {
        self.plugins
            .iter()
            .find(|p| p.id() == id)
            .map(|p| p.as_ref())
    }

    pub fn plugin_by_id_mut(&mut self, id: JobId) -> Option<&mut (dyn JobPlugin + 'static)> {
        for p in &mut self.plugins {
            if p.id() == id {
                return Some(p.as_mut());
            }
        }
        None
    }

    pub fn active_plugin(&self) -> Option<&dyn JobPlugin> {
        if !self.is_active() {
            return None;
        }
        self.plugin_by_id(self.active_job)
    }

    pub fn active_plugin_mut(&mut self) -> Option<&mut (dyn JobPlugin + 'static)> {
        if !self.is_active() {
            return None;
        }
        self.plugin_by_id_mut(self.active_job)
    }

    /// Drain every job so a deactivated owner can still end its link or status loop.
    pub fn drain_companion_vfx_events(&mut self) -> Vec<(JobId, crate::companion::CompanionVfxEvent)> {
        self.plugins.iter_mut().flat_map(|plugin| {
            let job = plugin.id();
            plugin.drain_companion_vfx_events().into_iter().map(move |event| (job, event))
        }).collect()
    }

    /// Resolve which registered job matches `wep_type`, or `JobId::VanillaFallback` if none match.
    pub fn resolve_job_for_weapon(&self, wep_type: u16) -> JobId {
        for p in &self.plugins {
            if p.matches_weapon(wep_type) {
                return p.id();
            }
        }
        JobId::VanillaFallback
    }

    /// Pure decision helper: evaluate the desired `JobId` from a debounced `WeaponHotSnapshot`.
    /// Freezes the current job during loading/cutscenes or invalid player states.
    pub fn evaluate_weapon_snapshot(&self, snap: &WeaponHotSnapshot) -> JobId {
        if !snap.valid || snap.frozen_during_loading {
            return self.active_job;
        }
        if snap.is_mounted || snap.is_unarmed
            || crate::weapon_detect::weapon_type_for_job(snap.wep_type, snap.arm_style_raw)
                == crate::weapon_detect::WEP_TYPE_NONE
        {
            return JobId::VanillaFallback;
        }
        if snap.wep_type == WEP_TYPE_SEAL && snap.predicted_job != PredictedJob::Scholar {
            return JobId::VanillaFallback;
        }
        self.resolve_job_for_weapon(snap.wep_type)
    }

    /// Switch active job to `target_job` if different, invoking `on_deactivate` on the outgoing
    /// job and `ensure_assets_loaded` + `on_activate` on the incoming job.
    pub fn switch_to(
        &mut self,
        target_job: JobId,
        services: &mut JobServices<'_>,
        mut assets: Option<&mut JobAssetContext<'_>>,
    ) -> Option<JobSwitchEvent> {
        let resolved_target = if target_job.is_active_job()
            && self.plugins.iter().any(|p| p.id() == target_job)
        {
            target_job
        } else {
            JobId::VanillaFallback
        };

        if resolved_target == self.active_job {
            // Even if already active, ensure assets are loaded when an asset context is supplied
            // (idempotent O(1) fast path once loaded).
            if let (Some(actx), Some(plugin)) = (assets.as_deref_mut(), self.active_plugin_mut()) {
                let _ = plugin.ensure_assets_loaded(actx);
            }
            return None;
        }

        let from = self.active_job;
        if let Some(prev) = self.active_plugin_mut() {
            prev.on_deactivate(services);
        }

        self.active_job = resolved_target;
        self.activation_state = if resolved_target.is_active_job() {
            JobActivationState::Active
        } else {
            JobActivationState::Dormant
        };
        self.switch_count = self.switch_count.saturating_add(1);

        if let Some(next) = self.active_plugin_mut() {
            if let Some(actx) = assets.as_deref_mut() {
                let _ = next.ensure_assets_loaded(actx);
            }
            next.on_activate(services);
        }

        Some(JobSwitchEvent {
            from,
            to: resolved_target,
            switch_count: self.switch_count,
        })
    }

    pub fn tick_dormant(&mut self, dt: f32) {
        if dt.is_finite() && dt > 0.0 {
            for plugin in &mut self.plugins {
                if plugin.id() != self.active_job {
                    plugin.tick_dormant(dt);
                }
            }
        }
    }

    /// Notify every registered plugin when exiting the live world.
    pub fn on_world_exit_all(&mut self) {
        for p in &mut self.plugins {
            p.on_world_exit();
        }
    }

    /// Release cached assets on all currently dormant plugins (reserved for M9 VRAM reclamation).
    pub fn release_dormant_assets(&mut self) {
        let active = self.active_job;
        for p in &mut self.plugins {
            if p.id() != active {
                p.release_dormant_assets();
            }
        }
    }

    /// Aggregate HUD upload count across all registered plugins.
    pub fn total_hud_uploads(&self) -> u32 {
        self.plugins.iter().map(|p| p.cache_stats().hud_uploads).sum()
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    use glam::Vec3;
    use hudhook::{MessageFilter, RenderContext};
    use imgui::TextureId;

    use super::*;
    use crate::audio::mixer::SkillAudioScheduler;
    use crate::avfx::sim::AvfxPlayer;
    use crate::combat::geometry::CombatHitEngine;
    use crate::game_state::GameSnapshot;
    use crate::input_mode::{ControlMode, DualModeController};
    use crate::native_items::QuickBarSnapshot;
    use crate::weapon_detect::{
        classify_weapon_job, is_unarmed_weapon_id, RawWeaponSample, WeaponHotDetector,
        UNARMED_WEAPON_PARAM_ID, WEP_TYPE_GREATSWORD, WEP_TYPE_KATANA, WEP_TYPE_NONE,
        WEP_TYPE_SEAL, WEP_TYPE_STAFF, WEP_TYPE_THRUSTING_SWORD,
    };

    struct MockRenderContext {
        uploads: u32,
    }

    impl RenderContext for MockRenderContext {
        fn load_texture(
            &mut self,
            _data: &[u8],
            _width: u32,
            _height: u32,
        ) -> std::result::Result<TextureId, hudhook::windows::core::Error> {
            self.uploads += 1;
            Ok(TextureId::new(self.uploads as usize))
        }

        fn replace_texture(
            &mut self,
            _texture_id: TextureId,
            _data: &[u8],
            _width: u32,
            _height: u32,
        ) -> std::result::Result<(), hudhook::windows::core::Error> {
            Ok(())
        }
    }

    struct MockJobPlugin {
        id: JobId,
        wep_type: u16,
        assets_loaded: bool,
        hud_uploads: u32,
        load_calls: Arc<AtomicU32>,
        activate_calls: Arc<AtomicU32>,
        deactivate_calls: Arc<AtomicU32>,
        release_calls: Arc<AtomicU32>,
    }

    impl MockJobPlugin {
        fn new(id: JobId, wep_type: u16) -> (Self, Arc<AtomicU32>, Arc<AtomicU32>, Arc<AtomicU32>, Arc<AtomicU32>) {
            let load_calls = Arc::new(AtomicU32::new(0));
            let activate_calls = Arc::new(AtomicU32::new(0));
            let deactivate_calls = Arc::new(AtomicU32::new(0));
            let release_calls = Arc::new(AtomicU32::new(0));
            let plugin = Self {
                id,
                wep_type,
                assets_loaded: false,
                hud_uploads: 0,
                load_calls: Arc::clone(&load_calls),
                activate_calls: Arc::clone(&activate_calls),
                deactivate_calls: Arc::clone(&deactivate_calls),
                release_calls: Arc::clone(&release_calls),
            };
            (plugin, load_calls, activate_calls, deactivate_calls, release_calls)
        }
    }

    impl JobPlugin for MockJobPlugin {
        fn id(&self) -> JobId {
            self.id
        }

        fn name_cn(&self) -> &'static str {
            "MockJob"
        }

        fn matches_weapon(&self, wep_type: u16) -> bool {
            wep_type == self.wep_type
        }

        fn ensure_assets_loaded(&mut self, ctx: &mut JobAssetContext<'_>) -> Result<(), String> {
            if self.assets_loaded {
                return Ok(());
            }
            let _ = ctx
                .render_context
                .load_texture(&[255u8; 16], 2, 2)
                .map_err(|e| format!("{e:?}"))?;
            self.assets_loaded = true;
            self.hud_uploads += 1;
            self.load_calls.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }

        fn release_dormant_assets(&mut self) {
            self.assets_loaded = false;
            self.release_calls.fetch_add(1, Ordering::Relaxed);
        }

        fn on_activate(&mut self, _ctx: &mut JobServices<'_>) {
            self.activate_calls.fetch_add(1, Ordering::Relaxed);
        }

        fn on_deactivate(&mut self, _ctx: &mut JobServices<'_>) {
            self.deactivate_calls.fetch_add(1, Ordering::Relaxed);
        }

        fn on_world_exit(&mut self) {}

        fn tick(&mut self, _dt: f32, _menu_or_loading: bool, _ctx: &mut JobServices<'_>) {}

        fn dispatch_hotkey(&mut self, _key: HotkeyInput, _ctx: &mut JobServices<'_>) -> bool {
            false
        }

        fn handle_hotbar_click(
            &mut self,
            _source: ActionSource,
            _click: HotbarClick,
            _ctx: &mut JobServices<'_>,
        ) {
        }

        fn apply_combat_outputs(
            &mut self,
            _combat_out: &CombatStepOutput,
            _ctx: &mut JobServices<'_>,
        ) {
        }

        fn render_hud(
            &mut self,
            _ui: &Ui,
            _ctx: &mut JobRenderContext<'_>,
        ) -> Vec<(ActionSource, HotbarClick)> {
            Vec::new()
        }

        fn render_debug_panel(
            &mut self,
            _ui: &Ui,
            _ctx: &mut JobDebugContext<'_>,
        ) -> Vec<(ActionSource, HotbarClick)> {
            Vec::new()
        }

        fn cache_stats(&self) -> JobCacheStats {
            JobCacheStats {
                assets_loaded: self.assets_loaded,
                hud_uploads: self.hud_uploads,
                ..Default::default()
            }
        }

        fn telemetry_summary(&self) -> String {
            "mock".to_string()
        }
    }

    fn weapon_sample(raw_id: i32, wep_type: u16) -> RawWeaponSample {
        let unarmed = is_unarmed_weapon_id(raw_id);
        RawWeaponSample {
            valid: true,
            raw_weapon_id: raw_id,
            normalized_param_id: raw_id.max(0) as u32,
            wep_type: if unarmed { WEP_TYPE_NONE } else { wep_type },
            weapon_category: 0,
            wepmotion_category: 0,
            is_two_handed: false,
            arm_style_raw: 1,
            active_slot_idx: 1,
            is_mounted: false,
            is_unarmed: unarmed,
            raw_job: classify_weapon_job(wep_type, unarmed),
        }
    }

    #[test]
    fn job_registry_hot_switch_weapon_matrix_debounce_and_loading_freeze() {
        let mut reg = JobRegistry::new();
        let (sam, _, _, _, _) = MockJobPlugin::new(JobId::Samurai, WEP_TYPE_KATANA);
        reg.register(Box::new(sam));
        let (rdm, _, _, _, _) = MockJobPlugin::new(JobId::RedMage, WEP_TYPE_THRUSTING_SWORD);
        reg.register(Box::new(rdm));
        let (sch, _, _, _, _) = MockJobPlugin::new(JobId::Scholar, WEP_TYPE_SEAL);
        reg.register(Box::new(sch));
        let (drk, _, _, _, _) = MockJobPlugin::new(JobId::DarkKnight, WEP_TYPE_GREATSWORD);
        reg.register(Box::new(drk));

        let mut det = WeaponHotDetector::new(4);
        let katana = weapon_sample(9_000_000, WEP_TYPE_KATANA);
        let greatsword = weapon_sample(3_180_000, WEP_TYPE_GREATSWORD);
        let colossal = weapon_sample(4_000_000, crate::weapon_detect::WEP_TYPE_COLOSSAL_SWORD);
        let staff = weapon_sample(33_130_000, WEP_TYPE_STAFF);
        let rapier = weapon_sample(5_020_000, WEP_TYPE_THRUSTING_SWORD);
        let seal = weapon_sample(34_000_000, WEP_TYPE_SEAL);
        let unarmed = weapon_sample(UNARMED_WEAPON_PARAM_ID, 35);

        let game = GameSnapshot::default();
        let target = LockedTargetSnapshot::default();
        let qb = QuickBarSnapshot::default();
        let build = PlayerBuildSnapshot::default();
        let mut avfx_player = AvfxPlayer::new();
        let mut audio_scheduler = SkillAudioScheduler::new();
        let mut combat_engine = CombatHitEngine::new();
        let mut limit_break = LimitBreakGauge::new();
        let mut fallback_cid = 100u64;
        let mut flash = false;

        let mut step_weapon = |reg: &mut JobRegistry, in_world: bool, loading: bool, s: RawWeaponSample| {
            let snap = det.update_with_sample(in_world, loading, s);
            let desired = reg.evaluate_weapon_snapshot(&snap);
            let mut services = JobServices {
                game: &game,
                target: &target,
                quick_items: &qb,
                player_forward: Vec3::Z,
                player_moving: false,
                control_mode: ControlMode::Souls,
                auto_face_target_enabled: true,
                enable_avfx: false,
                avfx_store: None,
                avfx_player: &mut avfx_player,
                audio_store: None,
                audio_engine: None,
                audio_scheduler: &mut audio_scheduler,
                combat_engine: &mut combat_engine,
                limit_break: &mut limit_break,
                recent_dealt_non_dot_damage: 0,
                build: &build,
                baseline_ar: 160.0,
                fallback_cast_id: &mut fallback_cid,
                flash_requested: &mut flash,
            };
            reg.switch_to(desired, &mut services, None)
        };

        // Start in-world holding a Colossal Sword.
        step_weapon(&mut reg, true, false, colossal);
        assert_eq!(reg.active_job(), JobId::VanillaFallback);
        assert_eq!(reg.activation_state(), JobActivationState::Dormant);

        // 3 frames of Katana (< 4 debounce) -> must NOT flip yet!
        for _ in 0..3 {
            step_weapon(&mut reg, true, false, katana);
        }
        assert_eq!(reg.active_job(), JobId::VanillaFallback);

        // 4th consecutive Katana frame commits -> Samurai activates!
        step_weapon(&mut reg, true, false, katana);
        assert_eq!(reg.active_job(), JobId::Samurai);
        assert_eq!(reg.activation_state(), JobActivationState::Active);

        // Loading screen / grace teleport freezes Samurai even if weapon reads unarmed!
        for _ in 0..10 {
            step_weapon(&mut reg, false, true, unarmed);
        }
        assert_eq!(
            reg.active_job(),
            JobId::Samurai,
            "active job must stay frozen during loading/cutscenes"
        );

        let left_seal = RawWeaponSample {
            arm_style_raw: 2,
            is_two_handed: true,
            raw_job: PredictedJob::VanillaFallback,
            ..seal
        };
        for (sample, expected) in [
            (rapier, JobId::RedMage),
            (seal, JobId::Scholar),
            (greatsword, JobId::DarkKnight),
            (colossal, JobId::VanillaFallback),
            (staff, JobId::VanillaFallback),
            (seal, JobId::Scholar),
            (left_seal, JobId::VanillaFallback),
        ] {
            for _ in 0..4 {
                step_weapon(&mut reg, true, false, sample);
            }
            assert_eq!(reg.active_job(), expected);
        }

        for (sample, job) in [
            (katana, JobId::Samurai), (rapier, JobId::RedMage), (seal, JobId::Scholar),
            (greatsword, JobId::DarkKnight),
        ] {
            for (input, expected) in [
                (sample, job),
                (RawWeaponSample { is_mounted: true, ..sample }, JobId::VanillaFallback),
                (sample, job),
                (RawWeaponSample { arm_style_raw: 2, is_two_handed: true, ..sample }, JobId::VanillaFallback),
                (RawWeaponSample { arm_style_raw: 3, is_two_handed: true, ..sample }, job),
            ] {
                for _ in 0..4 {
                    step_weapon(&mut reg, true, false, input);
                }
                assert_eq!(reg.active_job(), expected);
            }
        }

        // Back to Katana -> Samurai, then Unarmed -> VanillaFallback.
        for _ in 0..4 {
            step_weapon(&mut reg, true, false, katana);
        }
        assert_eq!(reg.active_job(), JobId::Samurai);
        for _ in 0..4 {
            step_weapon(&mut reg, true, false, unarmed);
        }
        assert_eq!(reg.active_job(), JobId::VanillaFallback);
    }

    #[test]
    fn job_registry_lazy_loads_once_and_zero_reloads_across_twelve_switches() {
        let mut reg = JobRegistry::new();
        let (sam, load_calls, act_calls, deact_calls, _) =
            MockJobPlugin::new(JobId::Samurai, WEP_TYPE_KATANA);
        reg.register(Box::new(sam));

        let game = GameSnapshot::default();
        let target = LockedTargetSnapshot::default();
        let qb = QuickBarSnapshot::default();
        let build = PlayerBuildSnapshot::default();
        let mut avfx_player = AvfxPlayer::new();
        let mut avfx_store = None;
        let mut audio_store = None;
        let mut audio_engine = None;
        let mut audio_scheduler = SkillAudioScheduler::new();
        let mut combat_engine = CombatHitEngine::new();
        let mut limit_break = LimitBreakGauge::new();
        let mut fallback_cid = 100u64;
        let mut flash = false;
        let mut mock_rc = MockRenderContext { uploads: 0 };

        // Before first Katana switch: zero lazy loads, zero HUD uploads!
        assert_eq!(load_calls.load(Ordering::Relaxed), 0);
        assert_eq!(reg.total_hud_uploads(), 0);
        assert_eq!(mock_rc.uploads, 0);

        // Switch Katana <-> VanillaFallback 12 times (6 activations + 6 deactivations).
        for i in 0..12 {
            let target_job = if i % 2 == 0 {
                JobId::Samurai
            } else {
                JobId::VanillaFallback
            };
            // Mirror HostOverlay pattern: call ensure_assets_loaded on incoming job BEFORE switch_to.
            if target_job.is_active_job() {
                let mut actx = JobAssetContext {
                    ffxiv_root: Path::new("."),
                    render_context: &mut mock_rc,
                    avfx_store: &mut avfx_store,
                    avfx_player: &mut avfx_player,
                    audio_store: &mut audio_store,
                    audio_engine: &mut audio_engine,
                    audio_master_volume: 0.4,
                };
                let _ = reg
                    .plugin_by_id_mut(target_job)
                    .unwrap()
                    .ensure_assets_loaded(&mut actx);
            }
            let mut services = JobServices {
                game: &game,
                target: &target,
                quick_items: &qb,
                player_forward: Vec3::Z,
                player_moving: false,
                control_mode: ControlMode::Souls,
                auto_face_target_enabled: true,
                enable_avfx: false,
                avfx_store: avfx_store.as_ref(),
                avfx_player: &mut avfx_player,
                audio_store: audio_store.as_ref(),
                audio_engine: audio_engine.as_ref(),
                audio_scheduler: &mut audio_scheduler,
                combat_engine: &mut combat_engine,
                limit_break: &mut limit_break,
                recent_dealt_non_dot_damage: 0,
                build: &build,
                baseline_ar: 160.0,
                fallback_cast_id: &mut fallback_cid,
                flash_requested: &mut flash,
            };
            let ev = reg.switch_to(target_job, &mut services, None);
            assert!(ev.is_some());
        }

        assert_eq!(reg.switch_count(), 12);
        assert_eq!(act_calls.load(Ordering::Relaxed), 6);
        assert_eq!(deact_calls.load(Ordering::Relaxed), 6);
        assert_eq!(
            load_calls.load(Ordering::Relaxed),
            1,
            "lazy asset loader must execute ONCE across 12 weapon hot-switches"
        );
        assert_eq!(reg.total_hud_uploads(), 1);
        assert_eq!(mock_rc.uploads, 1);
    }

    #[test]
    fn job_registry_release_dormant_assets_only_affects_inactive_plugins() {
        let mut reg = JobRegistry::new();
        let (sam, sam_loads, _, _, sam_rel) = MockJobPlugin::new(JobId::Samurai, WEP_TYPE_KATANA);
        let (caster, caster_loads, _, _, caster_rel) =
            MockJobPlugin::new(JobId::RedMage, WEP_TYPE_THRUSTING_SWORD);
        reg.register(Box::new(sam));
        reg.register(Box::new(caster));

        let game = GameSnapshot::default();
        let target = LockedTargetSnapshot::default();
        let qb = QuickBarSnapshot::default();
        let build = PlayerBuildSnapshot::default();
        let mut avfx_player = AvfxPlayer::new();
        let mut avfx_store = None;
        let mut audio_store = None;
        let mut audio_engine = None;
        let mut audio_scheduler = SkillAudioScheduler::new();
        let mut combat_engine = CombatHitEngine::new();
        let mut limit_break = LimitBreakGauge::new();
        let mut fallback_cid = 100u64;
        let mut flash = false;
        let mut mock_rc = MockRenderContext { uploads: 0 };

        // Load & activate RedMage, then stay on Samurai; Staff (57) stays VanillaFallback.
        assert_eq!(reg.resolve_job_for_weapon(WEP_TYPE_THRUSTING_SWORD), JobId::RedMage);
        assert_eq!(reg.resolve_job_for_weapon(WEP_TYPE_STAFF), JobId::VanillaFallback);
        for jid in [JobId::RedMage, JobId::Samurai] {
            let mut actx = JobAssetContext {
                ffxiv_root: Path::new("."),
                render_context: &mut mock_rc,
                avfx_store: &mut avfx_store,
                avfx_player: &mut avfx_player,
                audio_store: &mut audio_store,
                audio_engine: &mut audio_engine,
                audio_master_volume: 0.4,
            };
            let _ = reg.plugin_by_id_mut(jid).unwrap().ensure_assets_loaded(&mut actx);
            let mut services = JobServices {
                game: &game,
                target: &target,
                quick_items: &qb,
                player_forward: Vec3::Z,
                player_moving: false,
                control_mode: ControlMode::Souls,
                auto_face_target_enabled: true,
                enable_avfx: false,
                avfx_store: avfx_store.as_ref(),
                avfx_player: &mut avfx_player,
                audio_store: audio_store.as_ref(),
                audio_engine: audio_engine.as_ref(),
                audio_scheduler: &mut audio_scheduler,
                combat_engine: &mut combat_engine,
                limit_break: &mut limit_break,
                recent_dealt_non_dot_damage: 0,
                build: &build,
                baseline_ar: 160.0,
                fallback_cast_id: &mut fallback_cid,
                flash_requested: &mut flash,
            };
            reg.switch_to(jid, &mut services, None);
        }
        assert_eq!(sam_loads.load(Ordering::Relaxed), 1);
        assert_eq!(caster_loads.load(Ordering::Relaxed), 1);

        reg.release_dormant_assets();
        assert_eq!(sam_rel.load(Ordering::Relaxed), 0, "active job must NOT be released");
        assert_eq!(caster_rel.load(Ordering::Relaxed), 1, "dormant job must be released");
    }

    #[test]
    fn dormant_yield_releases_mmo_cursor_and_message_filter() {
        let mut ctrl = DualModeController::new();
        // Enter live gameplay (not menu) and switch to MMO free cursor mode.
        assert_eq!(ctrl.toggle_mode(), ControlMode::Mmo);
        ctrl.set_dormant_yielded(false);
        // Simulate non-menu live state by testing dormant yield override on message filter.
        assert!(!ctrl.is_dormant_yielded());

        // Switching away from Katana -> dormant yield immediately forces empty message filter.
        ctrl.set_dormant_yielded(true);
        assert!(ctrl.is_dormant_yielded());
        assert_eq!(
            ctrl.current_message_filter(true).bits(),
            MessageFilter::empty().bits(),
            "dormant VanillaFallback must release all mouse/raw message interception"
        );
    }

    #[test]
    fn default_features_remain_empty_for_core_and_runtime() {
        // Check the declared defaults even when this test is built with an explicit feature.
        for (package, manifest) in [
            ("er-ffxiv-core", include_str!("../Cargo.toml")),
            ("sam-runtime", include_str!("../../sam-runtime/Cargo.toml")),
        ] {
            let defaults = manifest
                .lines()
                .skip_while(|line| line.trim() != "[features]")
                .skip(1)
                .take_while(|line| !line.trim_start().starts_with('['))
                .filter_map(|line| line.split_once('='))
                .find(|(key, _)| key.trim() == "default")
                .map(|(_, value)| value.split('#').next().unwrap_or_default());
            assert_eq!(
                defaults.map(|value| value.split_whitespace().collect::<String>()),
                Some("[]".to_owned()),
                "{package} features must be opt-in"
            );
        }
    }

    #[test]
    fn auto_face_decision_skips_self_buffs_souls_anim_and_disabled_toggle() {
        assert!(should_auto_face_on_cast(
            true,
            ControlMode::Mmo,
            ActionSource::Hotkey,
            true,
            true
        ));
        assert!(should_auto_face_on_cast(
            true,
            ControlMode::Mmo,
            ActionSource::MmoHotbar,
            true,
            true
        ));
        assert!(should_auto_face_on_cast(
            true,
            ControlMode::Souls,
            ActionSource::Hotkey,
            true,
            true
        ));
        assert!(!should_auto_face_on_cast(
            true,
            ControlMode::Mmo,
            ActionSource::Hotkey,
            false,
            true
        ));
        assert!(!should_auto_face_on_cast(
            true,
            ControlMode::Souls,
            ActionSource::SoulsAnim,
            true,
            true
        ));
        assert!(!should_auto_face_on_cast(
            false,
            ControlMode::Mmo,
            ActionSource::Hotkey,
            true,
            true
        ));
        assert!(!should_auto_face_on_cast(
            true,
            ControlMode::Mmo,
            ActionSource::Hotkey,
            true,
            false
        ));

        let mut game = GameSnapshot::default();
        game.player_pos = Vec3::new(10.0, 0.0, 20.0);
        let mut target = LockedTargetSnapshot::default();
        target.locked_on = true;
        target.source = crate::combat::target::TargetSource::SoftSelect;
        target.handle = crate::combat::target::TargetHandleKey {
            selector_raw: 0x0010_0001,
            block_id_raw: 0,
        };
        target.world_pos = Vec3::new(10.0, 0.0, 12.0);
        let qb = QuickBarSnapshot::default();
        let build = PlayerBuildSnapshot::default();
        let mut avfx_player = AvfxPlayer::new();
        let mut audio_scheduler = SkillAudioScheduler::new();
        let mut combat_engine = CombatHitEngine::new();
        let mut limit_break = LimitBreakGauge::new();
        let mut fallback_cid = 1u64;
        let mut flash = false;

        let mut services = JobServices {
            game: &game,
            target: &target,
            quick_items: &qb,
            player_forward: Vec3::X,
            player_moving: false,
            control_mode: ControlMode::Mmo,
            auto_face_target_enabled: true,
            enable_avfx: false,
            avfx_store: None,
            avfx_player: &mut avfx_player,
            audio_store: None,
            audio_engine: None,
            audio_scheduler: &mut audio_scheduler,
            combat_engine: &mut combat_engine,
            limit_break: &mut limit_break,
            recent_dealt_non_dot_damage: 0,
            build: &build,
            baseline_ar: 160.0,
            fallback_cast_id: &mut fallback_cid,
            flash_requested: &mut flash,
        };

        // Pure self-buff leaves player_forward untouched (+X).
        let buff_fwd = services.resolve_cast_forward(ActionSource::Hotkey, false);
        assert!((buff_fwd - Vec3::X).length() < 1e-5);
        assert!((services.player_forward - Vec3::X).length() < 1e-5);

        // Offensive skill snaps Frame-0 forward toward soft target (-Z).
        let atk_fwd = services.resolve_cast_forward(ActionSource::Hotkey, true);
        assert!(
            (atk_fwd - Vec3::NEG_Z).length() < 1e-5,
            "expected -Z toward target, got {atk_fwd:?}"
        );
        assert!((services.player_forward - Vec3::NEG_Z).length() < 1e-5);
        anim_bridge::cancel_auto_face();
    }
}
