//! Unified multi-job host overlay coordinator (`HostOverlay`) for `er-ffxiv-core`.
//!
//! Owns all shared platform engines (D3D12 depth/3D ring, AVFX player, WASAPI `.scd` audio,
//! combat geometry engine, weapon hot-detector, enemy telegraph probe, dual-mode input, and
//! `JobRegistry`), delegating job-specific logic exclusively through the `JobPlugin` trait.

use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI8, AtomicU8, Ordering};

use glam::{Mat4, Vec3};
use hudhook::{BeforeWndProc, ImguiRenderLoop, MessageFilter, RenderContext};
mod dummy_panel;

use imgui::{Condition, Context, FontConfig, FontGlyphRanges, FontSource, Io, StyleColor, Ui};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::SystemServices::{MK_CONTROL, MK_SHIFT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VK_CONTROL, VK_ESCAPE, VK_F1, VK_F10, VK_F11, VK_F5, VK_F7, VK_F8, VK_F9,
    VK_MENU, VK_SHIFT, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    WM_ACTIVATEAPP, WM_KEYDOWN, WM_KILLFOCUS, WM_SETFOCUS, WM_SYSKEYDOWN, WM_XBUTTONDBLCLK,
    WM_XBUTTONDOWN, XBUTTON1, XBUTTON2,
};

use crate::anim_bridge;
use crate::audio::bgm_director::{BgmDirector, DirectorInput};
use crate::audio::cache::ScdAudioStore;
use crate::audio::config::{resolve_audio_config_path, AudioPreferences};
use crate::audio::mixer::{SkillAudioScheduler, DEFAULT_MASTER_VOLUME, DEFAULT_UI_CUE_VOLUME};
use crate::audio::scd::SE_UI_SCD_PATH;
use crate::audio::wasapi::{AudioDiagnostics, WasapiAudioEngine};
use crate::avfx::loader::{AvfxAssetStore, OmenAssets, TargetRingAssets};
use crate::avfx::renderer as avfx_renderer;
use crate::avfx::sim::AvfxPlayer;
use crate::camera::{
    self, CameraSafeContext, SafeCameraZoomState, CAMERA_ZOOM_MAX, CAMERA_ZOOM_MIN,
};
use crate::combat::{
    build_stats::{self, PlayerBuildSnapshot},
    combat_pacing::{
        self, CombatPacingConfig, CombatPacingPreset, AUTO_ATTACK_MULT_MAX, AUTO_ATTACK_MULT_MIN,
        OMEN_DAMAGE_MULT_MAX, OMEN_DAMAGE_MULT_MIN, PLAYER_OUTGOING_MULT_MAX,
        PLAYER_OUTGOING_MULT_MIN, PLAYER_POISE_MULT_MAX, PLAYER_POISE_MULT_MIN,
    },
    damage_bridge, dummy,
    events::{local_wall_hm, CombatEventFeed, CombatEventKind, DamageTakenKind},
    geometry::CombatHitEngine,
    ground_aim,
    limit_break::{
        LimitBreakChargeEvent, LimitBreakGauge, DEFAULT_LB_ACTIVATE_SE_ID, DEFAULT_LB_TIER_UP_SE_ID,
    },
    selection::{self, WorldPickResult},
    target::{
        self, compute_target_ring_radius, LockedTargetSnapshot, TargetHandleKey,
        TargetPositional, TargetSelectionState,
    },
    telegraph_probe::{EnemyTelegraphProbe, TelegraphPhase},
    test_spirit,
    world_scan::{self, ScannedTarget},
};
use crate::combat_config::{
    resolve_combat_config_path, CombatPreferences, SkillMoveMode, DEFAULT_TARGET_CANCEL_SE_ID,
    DEFAULT_TARGET_SELECT_SE_ID, DEFAULT_TARGET_TAB_SE_ID, HUD_DESKTOP_SCALE_DEFAULT,
    HUD_DESKTOP_SCALE_MAX, HUD_DESKTOP_SCALE_MIN, SKILL_SHORT_STOP_DEFAULT_MS, SKILL_SHORT_STOP_MAX_MS,
};
use crate::d3d12_hooks::{self, DepthInfo};
use crate::desktop_data::{
    self, CompassBlip, CompassBlipKind, PartyAllySnapshot, PlayerDesktopSnapshot,
    QUICK_BAR_REF_SLOT_COUNT,
};
use crate::ffxiv_assets;
use crate::game_state::{self, CameraRayBasis, GameSnapshot};
use crate::hud::{
    cast_bar::TargetCastBarView,
    chat_log::{
        self, ChatLineCategory, ChatLogConfig, ChatLogState, CHAT_LOG_BG_ALPHA_MAX,
        CHAT_LOG_BG_ALPHA_MIN, CHAT_LOG_HEIGHT_SCALE_MAX, CHAT_LOG_HEIGHT_SCALE_MIN,
        MAX_CHAT_LOG_ENTRIES,
    },
    compass::{self, COMPASS_RADIUS_DEFAULT_M, COMPASS_RADIUS_MAX_M, COMPASS_RADIUS_MIN_M},
    desktop_panels::{self, DesktopPanelsState, KeybindEditorState},
    flying_text::{
        self, FlyingTextConfig, FlyingTextManager, FLYING_TEXT_SCALE_MAX, FLYING_TEXT_SCALE_MIN,
        MAX_ACTIVE_FLYING_TEXT,
    },
    hotbar,
    layout::HudLayout,
    limit_break_bar,
    party_list::{self, SelectedPartyMember},
    player_param_bar::{self, PlayerParamBarState},
    target_bar::{self, TargetBarTrailState},
    HotbarClick,
};
use crate::companion_3d::{self, bridge::CompanionRuntimeBridge};
use crate::input_hooks;
use crate::input_mode::{ControlMode, DualModeController, LightAttackAnimDetector};
use crate::keybinds::{self, HotbarAction, KeybindProfile, KeybindStore, SLOT_COUNT};
use crate::logging;
use crate::metrics::{self, MetricsSnapshot};
use crate::native_items::{self, QuickBarSnapshot, QuickItemKind};
use crate::plugin::{
    ActionSource, GroundTargetPreview, HotkeyInput, HotkeyQueue, JobAssetContext, JobDebugContext,
    JobId, JobPlugin, JobRegistry, JobRenderContext, JobServices, SeraphismAttire,
};
use crate::ring_pass::{
    self, EnemyHitboxDiagCapsule, EnemyHitboxDiagRay, EnemyHitboxDiagSubmission, RingFrameParams,
    TargetRingDraw,
};
use crate::skeleton::{self, BpidAnchorKind, PlayerSkeletonSnapshot};
#[cfg(feature = "dev-weapon-grant")]
use crate::weapon_detect;
use crate::weapon_detect::{read_live_main_hand_weapon, PredictedJob, RawWeaponSample, WeaponHotDetector, WeaponHotSnapshot};

/// Global kill-switch set automatically if any callback panics (Hard Constraint #3).
static OVERLAY_FAULTED: AtomicBool = AtomicBool::new(false);

pub fn is_faulted() -> bool {
    OVERLAY_FAULTED.load(Ordering::Acquire)
}

pub fn trip_fault(context: &str, payload: Box<dyn std::any::Any + Send>) {
    let msg = if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    };
    if !OVERLAY_FAULTED.swap(true, Ordering::AcqRel) {
        input_hooks::suspend_hotbar_input();
        d3d12_hooks::disarm_3d_pass();
        camera::disarm_and_restore_native();
        combat_pacing::disarm_runtime();
        input_hooks::set_intercept_mode(input_hooks::InputInterceptMode::PassThrough);
        logging::log_error(&format!(
            "PANIC caught in {context}: {msg}. Independent overlay auto-disabled."
        ));
    }
}

/// Render-thread-only handle for an `imgui::FontId` registered in `initialize()` and read solely
/// inside `render()` (both serialized on the D3D12 Present thread by `hudhook`).
#[derive(Default, Clone, Copy)]
struct RenderThreadFontId(Option<imgui::FontId>);

// SAFETY: `FontId` points into the ImGui `FontAtlas` owned by `hudhook` and is only ever written
// in `ImguiRenderLoop::initialize` and dereferenced in `ImguiRenderLoop::render` on the render thread.
unsafe impl Send for RenderThreadFontId {}
unsafe impl Sync for RenderThreadFontId {}

/// Shared multi-job host overlay implementing `hudhook::ImguiRenderLoop`.
pub struct HostOverlay {
    visible: AtomicBool,
    exe_sha256: String,
    ffxiv_root: PathBuf,
    frame_counter: u64,
    // Registered JobPlugins & lock-free active job mirror for WndProc thread
    registry: JobRegistry,
    active_job_atomic: AtomicU8,
    hot_switch_enabled: bool,
    lazy_asset_loading: bool,
    // 3D ring & depth toggles
    enable_3d_ring: bool,
    enable_target_ring: bool,
    show_positional_sectors: bool,
    show_target_positional_badge: bool,
    auto_face_target_on_cast: bool,
    automatic_job_appearance: bool,
    darkknight_chaos_attire: bool,
    darkknight_show_helmet: bool,
    auto_job_pose: bool,
    enemy_aoe_enabled: bool,
    enemy_castbar_enabled: bool,
    enemy_aoe_target_only: bool,
    enemy_hitbox_diag_enabled: bool,
    target_sound_enabled: bool,
    depth_occlusion: bool,
    show_root_cross: bool,
    show_skeleton_axes: AtomicBool,
    hide_in_menu: bool,
    flip_x: bool,
    infinite_reverse_z: bool,
    depth_bias: f32,
    flash_intensity: f32,
    should_draw_3d: bool,
    should_draw_hud: bool,
    prev_menu_open: bool,
    prev_in_world: bool,
    // HUD & Telemetry
    show_debug_verifier: AtomicBool,
    hud_time_secs: f32,
    last_hud_hovered: bool,
    ground_probe_active: bool,
    // Dual-mode input controller (Souls <-> MMO) & zero-hook Souls attack detector
    input_ctrl: DualModeController,
    anim_detector: LightAttackAnimDetector,
    hotkey_queue: HotkeyQueue,
    input_focused: AtomicBool,
    keybind_window_open: AtomicBool,
    keybind_recording: AtomicBool,
    recorded_keys: HotkeyQueue,
    keybind_editor: KeybindEditorState,
    keybind_store: KeybindStore,
    keybind_path: PathBuf,
    hotbar_catalog: [Option<HotbarAction>; SLOT_COUNT],
    hotbar_profile: KeybindProfile,
    hotbar_mask: input_hooks::HotbarInputMask,
    player_moving: bool,
    // Shared AVFX asset store & runtime player
    enable_avfx: bool,
    decal_debug: bool,
    avfx_trace_log: bool,
    flip_player_fwd: bool,
    avfx_store: Option<AvfxAssetStore>,
    target_ring_assets: Option<TargetRingAssets>,
    target_ring_load_attempted: bool,
    omen_assets: Option<OmenAssets>,
    omen_load_attempted: bool,
    avfx_player: AvfxPlayer,
    companion_bridge: CompanionRuntimeBridge,
    prev_is_dodging: bool,
    // Shared independent WASAPI .scd audio store, timeline scheduler, preferences & engine
    audio_store: Option<ScdAudioStore>,
    audio_engine: Option<WasapiAudioEngine>,
    audio_scheduler: SkillAudioScheduler,
    audio_master_volume: f32,
    audio_user_muted: bool,
    audio_ui_cue_enabled: bool,
    audio_ui_cue_volume: f32,
    bgm_director: Option<BgmDirector>,
    audio_prefs_dirty: bool,
    se_ui_audition_id: u32,
    se_ui_audition_status: String,
    // Shared geometric hit-detection engine, target selection, safe camera zoom & quick-item bar
    combat_engine: CombatHitEngine,
    target_selection: TargetSelectionState,
    target_bar_trail: TargetBarTrailState,
    last_target_trail_frac: f32,
    pending_tab_cycle: AtomicI8,
    pending_party_slot: AtomicI8,
    pending_target_cancel: AtomicBool,
    has_clearable_target: AtomicBool,
    last_mount_handle: TargetHandleKey,
    last_view_proj: Option<Mat4>,
    last_ray_basis: Option<CameraRayBasis>,
    last_click_picks: u64,
    last_tab_cycles: u64,
    camera_zoom: SafeCameraZoomState,
    combat_config_path: PathBuf,
    combat_prefs_dirty: bool,
    skill_move_mode: SkillMoveMode,
    skill_short_stop_ms: u32,
    fallback_cast_id: u64,
    last_build: PlayerBuildSnapshot,
    /// Persistent `[F10]` toggle: bypass RL unlock curve for full max-level experience (saved in `er_ffxiv_combat.toml`).
    unlock_all_skills: bool,
    /// Non-persistent RAM-only `[F10]` simulated RL override (`0` = follow real RL, `1..=120` = simulate RL in mod only).
    sim_rl_override: u32,
    /// Non-persistent RAM-only `[F7]` A/B calibration helper: temporarily suspends active job so
    /// the player's exact same weapon runs 100% vanilla Elden Ring while measuring Vanilla Baseline DPS.
    vanilla_compare_pause: bool,
    last_native_baseline_ar: f32,
    last_baseline_ar: f32,
    last_scanned_targets: usize,
    last_quick_bar: QuickBarSnapshot,
    pending_dummy_hotkey: AtomicBool,
    pending_dummy_compare_toggle: AtomicBool,
    pending_dummy_save_baseline: AtomicBool,
    pending_dummy_reset: AtomicBool,
    // Main-hand weapon hot-detector & enemy TAE/AtkParam telegraph probe
    weapon_detector: WeaponHotDetector,
    last_weapon: WeaponHotSnapshot,
    telegraph_probe: EnemyTelegraphProbe,
    // Shared zero-MinHook combat event feed, FlyingText & bottom-left FFXIV ChatLog (`W06c`)
    combat_events: CombatEventFeed,
    flying_text: FlyingTextManager,
    chat_log: ChatLogState,
    flying_text_cfg: FlyingTextConfig,
    chat_log_cfg: ChatLogConfig,
    // Cross-job FFXIV Desktop Immersion HUD Pack (`W08a`: HP/MP bar, PartyList, Compass, MicroMenu, Read-Only Panels)
    desktop_snap: PlayerDesktopSnapshot,
    param_bar_state: PlayerParamBarState,
    desktop_panels: DesktopPanelsState,
    compass_hostile_blips: Vec<CompassBlip>,
    compass_blips: Vec<CompassBlip>,
    hud_desktop_scale: f32,
    player_param_bar_enabled: bool,
    party_list_enabled: bool,
    compass_enabled: bool,
    compass_radius_m: f32,
    compass_north_locked: bool,
    micro_menu_enabled: bool,
    quick_item_ref_slots: [u32; QUICK_BAR_REF_SLOT_COUNT],
    prev_logged_rl: u32,
    /// Cross-job 3-segment FFXIV Limit Break gauge (`0..=3000`) & event-feed cursor (`W07b`).
    limit_break: LimitBreakGauge,
    lb_event_cursor: u64,
    /// Non-DoT verified outgoing damage accumulated since the previous `JobPlugin::tick` (for Bloodbath lifesteal).
    recent_dealt_non_dot_damage: i32,
    /// Cross-job FFXIV combat pacing config (`W06e`: poise, auto-attack mitigation, Omen penalty, TTK).
    combat_pacing_cfg: CombatPacingConfig,
    /// Optional 28px HD CJK font built ONCE inside ImGui's single font atlas for sharp FlyText
    /// skill names (~30px @1440p) and bottom-left ChatLog text (~20px @1440p).
    cjk_hd_font: RenderThreadFontId,
    // Diagnostics
    last_game: GameSnapshot,
    last_target: LockedTargetSnapshot,
    last_skeleton: PlayerSkeletonSnapshot,
    last_depth: DepthInfo,
    last_metrics: MetricsSnapshot,
    last_root_screen: Option<[f32; 3]>,
    last_cam_fwd: Option<Vec3>,
    flick_px_last: f32,
    flick_px_peak: f32,
}

impl HostOverlay {
    pub fn new(exe_sha256: String, plugins: Vec<Box<dyn JobPlugin>>) -> Self {
        let mut registry = JobRegistry::new();
        for p in plugins {
            registry.register(p);
        }
        let ffxiv_root = ffxiv_assets::resolve_ffxiv_root();
        Self {
            visible: AtomicBool::new(true),
            exe_sha256,
            ffxiv_root,
            frame_counter: 0,
            registry,
            active_job_atomic: AtomicU8::new(JobId::VanillaFallback as u8),
            // Gate b+c: live EquipParamWeapon.wepType hot-switching + per-job lazy asset loading.
            hot_switch_enabled: true,
            lazy_asset_loading: true,
            enable_3d_ring: false,
            enable_target_ring: true,
            show_positional_sectors: true,
            show_target_positional_badge: false,
            auto_face_target_on_cast: true,
            automatic_job_appearance: false,
            darkknight_chaos_attire: true,
            darkknight_show_helmet: true,
            auto_job_pose: true,
            enemy_aoe_enabled: true,
            enemy_castbar_enabled: true,
            enemy_aoe_target_only: false,
            enemy_hitbox_diag_enabled: false,
            target_sound_enabled: true,
            depth_occlusion: true,
            show_root_cross: true,
            show_skeleton_axes: AtomicBool::new(false),
            hide_in_menu: true,
            flip_x: false,
            infinite_reverse_z: false,
            depth_bias: 0.00002,
            flash_intensity: 0.0,
            should_draw_3d: false,
            should_draw_hud: false,
            prev_menu_open: false,
            prev_in_world: false,
            show_debug_verifier: AtomicBool::new(false),
            hud_time_secs: 0.0,
            last_hud_hovered: false,
            ground_probe_active: false,
            input_ctrl: DualModeController::new(),
            anim_detector: LightAttackAnimDetector::new(),
            hotkey_queue: HotkeyQueue::new(),
            input_focused: AtomicBool::new(true),
            keybind_window_open: AtomicBool::new(false),
            keybind_recording: AtomicBool::new(false),
            recorded_keys: HotkeyQueue::new(),
            keybind_editor: KeybindEditorState::default(),
            keybind_store: KeybindStore::default(),
            keybind_path: PathBuf::new(),
            hotbar_catalog: [None; SLOT_COUNT],
            hotbar_profile: KeybindProfile::defaults(&[None; SLOT_COUNT]),
            hotbar_mask: input_hooks::HotbarInputMask::default(),
            player_moving: false,
            enable_avfx: true,
            decal_debug: false,
            avfx_trace_log: true,
            flip_player_fwd: false,
            avfx_store: None,
            target_ring_assets: None,
            target_ring_load_attempted: false,
            omen_assets: None,
            omen_load_attempted: false,
            avfx_player: {
                let mut p = AvfxPlayer::new();
                p.set_hit_driven_target_vfx(true);
                p
            },
            companion_bridge: CompanionRuntimeBridge::default(),
            prev_is_dodging: false,
            audio_store: None,
            audio_engine: None,
            audio_scheduler: SkillAudioScheduler::new(),
            audio_master_volume: DEFAULT_MASTER_VOLUME,
            audio_user_muted: false,
            audio_ui_cue_enabled: true,
            audio_ui_cue_volume: DEFAULT_UI_CUE_VOLUME,
            bgm_director: None,
            audio_prefs_dirty: false,
            se_ui_audition_id: 66,
            se_ui_audition_status: String::new(),
            combat_engine: CombatHitEngine::new(),
            target_selection: TargetSelectionState::new(),
            target_bar_trail: TargetBarTrailState::new(),
            last_target_trail_frac: 0.0,
            pending_tab_cycle: AtomicI8::new(0),
            pending_party_slot: AtomicI8::new(-1),
            pending_target_cancel: AtomicBool::new(false),
            has_clearable_target: AtomicBool::new(false),
            last_mount_handle: TargetHandleKey::EMPTY,
            last_view_proj: None,
            last_ray_basis: None,
            last_click_picks: 0,
            last_tab_cycles: 0,
            camera_zoom: SafeCameraZoomState::new(),
            combat_config_path: PathBuf::new(),
            combat_prefs_dirty: false,
            skill_move_mode: SkillMoveMode::default(),
            skill_short_stop_ms: SKILL_SHORT_STOP_DEFAULT_MS,
            fallback_cast_id: 1_000_000,
            last_build: PlayerBuildSnapshot::default(),
            unlock_all_skills: false,
            sim_rl_override: 0,
            vanilla_compare_pause: false,
            last_native_baseline_ar: 160.0,
            last_baseline_ar: 160.0,
            last_scanned_targets: 0,
            last_quick_bar: QuickBarSnapshot::default(),
            pending_dummy_hotkey: AtomicBool::new(false),
            pending_dummy_compare_toggle: AtomicBool::new(false),
            pending_dummy_save_baseline: AtomicBool::new(false),
            pending_dummy_reset: AtomicBool::new(false),
            weapon_detector: WeaponHotDetector::default(),
            last_weapon: WeaponHotSnapshot::default(),
            telegraph_probe: EnemyTelegraphProbe::new(),
            combat_events: CombatEventFeed::new(),
            flying_text: FlyingTextManager::new(),
            chat_log: ChatLogState::new(),
            flying_text_cfg: FlyingTextConfig::default(),
            chat_log_cfg: ChatLogConfig::default(),
            desktop_snap: PlayerDesktopSnapshot::default(),
            param_bar_state: PlayerParamBarState::new(),
            desktop_panels: DesktopPanelsState::new(),
            compass_hostile_blips: Vec::with_capacity(24),
            compass_blips: Vec::with_capacity(32),
            hud_desktop_scale: HUD_DESKTOP_SCALE_DEFAULT,
            player_param_bar_enabled: true,
            party_list_enabled: true,
            compass_enabled: true,
            compass_radius_m: COMPASS_RADIUS_DEFAULT_M,
            compass_north_locked: true,
            micro_menu_enabled: true,
            quick_item_ref_slots: [0; QUICK_BAR_REF_SLOT_COUNT],
            prev_logged_rl: 0,
            limit_break: LimitBreakGauge::new(),
            lb_event_cursor: 0,
            recent_dealt_non_dot_damage: 0,
            combat_pacing_cfg: CombatPacingConfig::default(),
            cjk_hd_font: RenderThreadFontId(None),
            last_game: GameSnapshot::default(),
            last_target: LockedTargetSnapshot::default(),
            last_skeleton: PlayerSkeletonSnapshot::EMPTY,
            last_depth: DepthInfo::default(),
            last_metrics: MetricsSnapshot::default(),
            last_root_screen: None,
            last_cam_fwd: None,
            flick_px_last: 0.0,
            flick_px_peak: 0.0,
        }
    }

    #[inline]
    pub fn is_visible(&self) -> bool {
        !is_faulted() && self.visible.load(Ordering::Acquire)
    }

    #[inline]
    fn has_active_job_lockfree(&self) -> bool {
        JobId::from_u8(self.active_job_atomic.load(Ordering::Acquire)).is_active_job()
    }

    #[inline]
    fn current_player_forward(&self) -> Vec3 {
        if self.flip_player_fwd {
            -self.last_game.player_forward
        } else {
            self.last_game.player_forward
        }
    }

    fn toggle_visible(&self) {
        input_hooks::suspend_hotbar_input();
        let prev = self.visible.fetch_xor(true, Ordering::AcqRel);
        if prev {
            self.close_keybind_editor();
            d3d12_hooks::disarm_3d_pass();
            camera::disarm_and_restore_native();
            combat_pacing::disarm_runtime();
            input_hooks::set_intercept_mode(input_hooks::InputInterceptMode::PassThrough);
        }
        logging::log_info(&format!("Overlay toggled via F8: {} -> {}", prev, !prev));
    }

    fn toggle_keybind_editor(&self) {
        input_hooks::suspend_hotbar_input();
        self.keybind_recording.store(false, Ordering::Release);
        self.recorded_keys.clear();
        self.keybind_window_open.fetch_xor(true, Ordering::AcqRel);
        self.hotkey_queue.clear();
    }

    fn close_keybind_editor(&self) {
        if self.keybind_window_open.swap(false, Ordering::AcqRel) {
            self.keybind_recording.store(false, Ordering::Release);
            self.recorded_keys.clear();
        }
    }

    fn commit_hotbar_profile(&mut self, profile: KeybindProfile) {
        if profile == self.hotbar_profile {
            return;
        }
        let mut next = self.keybind_store.clone();
        next.set(self.registry.active_job() as u8, profile.clone());
        match next.save(&self.keybind_path) {
            Ok(()) => {
                input_hooks::suspend_hotbar_input();
                self.hotbar_mask = input_hooks::HotbarInputMask::for_profile(&profile);
                self.hotbar_profile = profile;
                self.keybind_store = next;
            }
            Err(err) => {
                self.keybind_editor.save_failed();
                self.desktop_panels.show_toast("热键栏保存失败，已保留原设置。", 4.0);
                logging::log_warn(&format!("W08d keybind save failed: {err}"));
            }
        }
    }

    fn play_target_ui_sound(&mut self, sound_id: u32) {
        if !self.target_sound_enabled || sound_id == 0 {
            return;
        }
        self.play_system_ui_sound(sound_id, 0.85);
    }

    fn step_test_spirit_ui(&mut self) {
        test_spirit::publish_world_ready(self.last_game.in_world && !self.last_game.loading_or_cutscene);
        if let Some(message) = test_spirit::take_notice() {
            self.desktop_panels.show_toast(&message, 4.0);
            self.chat_log.push_system_message(local_wall_hm(), ChatLineCategory::SystemNotice, message);
        }
    }

    /// Play a verified `SE_UI.scd` system sound (e.g. Limit Break tier-up `68` & cast activation `71`)
    /// respecting `audio_ui_cue_enabled` and zero-I/O static cache.
    fn play_system_ui_sound(&mut self, sound_id: u32, gain: f32) {
        if !self.audio_ui_cue_enabled || sound_id == 0 {
            return;
        }
        let Some(ref engine) = self.audio_engine else {
            return;
        };
        if self.audio_store.is_none() {
            if let Ok(store) = ScdAudioStore::open(&self.ffxiv_root) {
                self.audio_store = Some(store);
            }
        }
        let Some(ref mut store) = self.audio_store else {
            return;
        };
        if let Ok(clip) = store.ensure_ui_sound(SE_UI_SCD_PATH, sound_id) {
            engine.update_cache_stats(store.cached_clip_count(), store.decode_count());
            self.audio_scheduler.play_ui_cue(clip, gain, engine);
        }
    }

    /// Flush any pending cross-job Limit Break `SE_UI.scd` audio events (`68` tier-up, `71` cast start).
    fn flush_limit_break_audio_events(&mut self) {
        if let Some(new_tier) = self.limit_break.take_tier_up_event() {
            self.play_system_ui_sound(DEFAULT_LB_TIER_UP_SE_ID, 0.90);
            logging::log_info(&format!(
                "LimitBreak tier up -> LB{new_tier} ({}/3000) SE_UI[{DEFAULT_LB_TIER_UP_SE_ID}]",
                self.limit_break.points()
            ));
        }
        if let Some(lb_tier) = self.limit_break.take_cast_activate_event() {
            self.play_system_ui_sound(DEFAULT_LB_ACTIVATE_SE_ID, 0.95);
            logging::log_info(&format!(
                "LimitBreak LB{lb_tier} cast activated -> SE_UI[{DEFAULT_LB_ACTIVATE_SE_ID}]"
            ));
        }
    }

    /// Pre-cache cross-job Limit Break `SE_UI` cues (`68` tier-up + `71` activation) ONCE on job load
    /// so first LB cast has zero decode latency.
    fn prewarm_limit_break_ui_sounds(&mut self) {
        if let Some(ref mut store) = self.audio_store {
            let _ = store.ensure_ui_sound(SE_UI_SCD_PATH, DEFAULT_LB_TIER_UP_SE_ID);
            let _ = store.ensure_ui_sound(SE_UI_SCD_PATH, DEFAULT_LB_ACTIVATE_SE_ID);
            if let Some(ref engine) = self.audio_engine {
                engine.update_cache_stats(store.cached_clip_count(), store.decode_count());
            }
        }
    }

    fn toggle_debug_verifier(&self) {
        let prev = self.show_debug_verifier.fetch_xor(true, Ordering::AcqRel);
        logging::log_info(&format!(
            "Telemetry/Verifier panel toggled: {} -> {}",
            prev, !prev
        ));
    }

    fn toggle_skeleton_axes(&self) {
        let prev = self.show_skeleton_axes.fetch_xor(true, Ordering::AcqRel);
        logging::log_info(&format!(
            "3D Skeleton BPID Axes toggled via F11: {} -> {}",
            prev, !prev
        ));
    }

    /// Idempotent one-time loader for authentic CN FFXIV SqPack Target Ring textures
    /// (`ui_tgl001a_o.avfx` + `ui_tgl001b_o.avfx` -> 6 `.atex` textures uploaded ONCE onto D3D12).
    fn ensure_target_ring_assets_loaded(&mut self) {
        if self.target_ring_assets.is_some() || self.target_ring_load_attempted {
            return;
        }
        self.target_ring_load_attempted = true;
        if self.avfx_store.is_none() {
            match AvfxAssetStore::open(&self.ffxiv_root) {
                Ok(store) => self.avfx_store = Some(store),
                Err(e) => {
                    logging::log_warn(&format!(
                        "TargetRing SqPack store open failed ({e}); using flat ring fallback"
                    ));
                    return;
                }
            }
        }
        if let Some(ref mut store) = self.avfx_store {
            match store.preload_target_ring_assets() {
                Ok(assets) => {
                    self.avfx_player.prewarm_store_textures(store);
                    logging::log_info(&format!(
                        "Authentic FFXIV TargetRing SqPack assets prewarmed ONCE: ring={} shadow={} front={} flank={} width={:.2}",
                        assets.ring_glow_tex,
                        assets.ring_shadow_tex,
                        assets.front_arrow_glow_tex,
                        assets.flank_arrow_glow_tex,
                        assets.ring_width,
                    ));
                    self.target_ring_assets = Some(assets);
                }
                Err(e) => {
                    logging::log_warn(&format!(
                        "TargetRing SqPack asset preload failed ({e}); using flat ring fallback"
                    ));
                }
            }
        }
    }

    /// Idempotent one-time loader for authentic CN FFXIV SqPack Omen ground AOE assets
    /// (`Omen.exd` rows 1/2 -> 4 `.atex` textures uploaded ONCE onto D3D12 `GpuAvfxTexCache`).
    fn ensure_omen_assets_loaded(&mut self) {
        if self.omen_assets.is_some() || self.omen_load_attempted {
            return;
        }
        self.omen_load_attempted = true;
        if self.avfx_store.is_none() {
            match AvfxAssetStore::open(&self.ffxiv_root) {
                Ok(store) => self.avfx_store = Some(store),
                Err(e) => {
                    logging::log_warn(&format!(
                        "Omen SqPack store open failed ({e}); using analytical Omen fallback"
                    ));
                    return;
                }
            }
        }
        if let Some(ref mut store) = self.avfx_store {
            match store.preload_omen_assets() {
                Ok(assets) => {
                    self.avfx_player.prewarm_store_textures(store);
                    logging::log_info(&format!(
                        "Authentic FFXIV Omen SqPack assets prewarmed ONCE: radial={} wave={} rect_body={} rect_border={}",
                        assets.radial_mask_tex,
                        assets.wave_mask_tex,
                        assets.rect_body_tex,
                        assets.rect_border_tex,
                    ));
                    self.omen_assets = Some(assets);
                }
                Err(e) => {
                    logging::log_warn(&format!(
                        "Omen SqPack asset preload failed ({e}); using analytical Omen fallback"
                    ));
                }
            }
        }
    }

    fn sync_active_job_with_assets(
        &mut self,
        target_job: JobId,
        render_context: &mut dyn RenderContext,
    ) {
        let player_fwd = self.current_player_forward();
        let mut flash_req = false;
        let control_mode = self.input_ctrl.mode();
        let enable_avfx = self.enable_avfx;
        let baseline_ar = self.last_baseline_ar;

        // First handle deactivation / state switch, then lazy-load assets if needed, then activate.
        let resolved_target = if target_job.is_active_job()
            && self.registry.plugin_by_id(target_job).is_some()
        {
            target_job
        } else {
            JobId::VanillaFallback
        };

        if resolved_target == self.registry.active_job() {
            if let Some(plugin) = self.registry.active_plugin_mut() {
                if !plugin.assets_loaded() {
                    let mut actx = JobAssetContext {
                        ffxiv_root: &self.ffxiv_root,
                        render_context,
                        avfx_store: &mut self.avfx_store,
                        avfx_player: &mut self.avfx_player,
                        audio_store: &mut self.audio_store,
                        audio_engine: &mut self.audio_engine,
                        audio_master_volume: self.audio_master_volume,
                    };
                    if let Err(e) = plugin.ensure_assets_loaded(&mut actx) {
                        logging::log_error(&format!(
                            "Job {:?} ensure_assets_loaded failed: {e}",
                            resolved_target
                        ));
                    }
                }
            }
            if resolved_target.is_active_job() {
                self.ensure_target_ring_assets_loaded();
                self.ensure_omen_assets_loaded();
                self.prewarm_limit_break_ui_sounds();
            }
            return;
        }

        input_hooks::suspend_hotbar_input();
        self.close_keybind_editor();
        self.keybind_editor = KeybindEditorState::default();

        // 1. Pre-load incoming job assets ONCE (idempotent O(1) if already loaded) BEFORE activating.
        if resolved_target.is_active_job() {
            if let Some(plugin) = self.registry.plugin_by_id_mut(resolved_target) {
                let mut actx = JobAssetContext {
                    ffxiv_root: &self.ffxiv_root,
                    render_context,
                    avfx_store: &mut self.avfx_store,
                    avfx_player: &mut self.avfx_player,
                    audio_store: &mut self.audio_store,
                    audio_engine: &mut self.audio_engine,
                    audio_master_volume: self.audio_master_volume,
                };
                if let Err(e) = plugin.ensure_assets_loaded(&mut actx) {
                    logging::log_error(&format!(
                        "Job {:?} lazy ensure_assets_loaded failed: {e}",
                        resolved_target
                    ));
                }
            }
            self.ensure_target_ring_assets_loaded();
            self.ensure_omen_assets_loaded();
            self.prewarm_limit_break_ui_sounds();
        }

        // 2. Atomically switch active job once (calls on_deactivate on outgoing, on_activate on incoming).
        {
            let mut services = JobServices {
                game: &self.last_game,
                target: &self.last_target,
                quick_items: &self.last_quick_bar,
                player_forward: player_fwd,
                player_moving: self.player_moving,
                control_mode,
                auto_face_target_enabled: self.auto_face_target_on_cast,
                enable_avfx,
                avfx_store: self.avfx_store.as_ref(),
                avfx_player: &mut self.avfx_player,
                audio_store: self.audio_store.as_ref(),
                audio_engine: self.audio_engine.as_ref(),
                audio_scheduler: &mut self.audio_scheduler,
                combat_engine: &mut self.combat_engine,
                limit_break: &mut self.limit_break,
                recent_dealt_non_dot_damage: 0,
                build: &self.last_build,
                baseline_ar,
                fallback_cast_id: &mut self.fallback_cast_id,
                flash_requested: &mut flash_req,
            };
            if let Some(ev) = self.registry.switch_to(resolved_target, &mut services, None) {
                logging::log_info(&format!(
                    "JobRegistry switched {:?} -> {:?} (switch_count={})",
                    ev.from, ev.to, ev.switch_count
                ));
                let note = if ev.to.is_active_job() {
                    format!("已切换职业：{}（由主手武器自动激活）", ev.to.label())
                } else {
                    format!("已切回原版休眠态（原职业：{}）", ev.from.label())
                };
                self.chat_log
                    .push_system_message(local_wall_hm(), ChatLineCategory::SystemNotice, note);
            }
        }
        self.hotkey_queue.clear();

        let active_now = self.registry.active_job();
        self.hotbar_catalog = self.registry.active_plugin().map_or([None; SLOT_COUNT], |job| job.hotbar_catalog());
        if let Err(err) = self.keybind_store.persist_probe_migration(
            active_now as u8, &self.hotbar_catalog, &self.keybind_path,
        ) {
            self.desktop_panels.show_toast("技能栏已升级，写入设置文件失败。", 4.0);
            logging::log_warn(&format!("Hotbar probe layout migration save failed: {err}"));
        }
        let replacements = self.registry.active_plugin().map_or(&[][..], |job| job.hotbar_action_replacements());
        self.hotbar_profile = self.keybind_store.for_job_with_replacements(
            active_now as u8, &self.hotbar_catalog, replacements,
        );
        self.hotbar_mask = input_hooks::HotbarInputMask::for_profile(&self.hotbar_profile);
        self.active_job_atomic
            .store(active_now as u8, Ordering::Release);
        self.input_ctrl
            .set_dormant_yielded(!active_now.is_active_job());
        if !active_now.is_active_job() {
            self.target_selection.clear();
            self.combat_events.reset_live_tracking();
            self.flying_text.clear();
            self.param_bar_state.reset();
            self.desktop_panels.close_all();
            self.compass_hostile_blips.clear();
            self.compass_blips.clear();
            anim_bridge::cancel_auto_face();
        }
        if flash_req {
            self.flash_intensity = 1.0;
        }
    }

    fn dispatch_hotbar_click(&mut self, source: ActionSource, click: HotbarClick) {
        if !self.registry.is_active() {
            return;
        }
        if let HotbarClick::SkillSlot { slot_key, .. } = click {
            let confirming_ground = self.ground_target_preview().is_some_and(|aim| aim.action_id == slot_key);
            if confirming_ground
                && !(self.input_focused.load(Ordering::Acquire) && input_hooks::hotbar_input_active())
            {
                return;
            }
        }
        let player_fwd = self.current_player_forward();
        let mut flash_req = false;
        let mut services = JobServices {
            game: &self.last_game,
            target: &self.last_target,
            quick_items: &self.last_quick_bar,
            player_forward: player_fwd,
            player_moving: self.player_moving,
            control_mode: self.input_ctrl.mode(),
            auto_face_target_enabled: self.auto_face_target_on_cast,
            enable_avfx: self.enable_avfx,
            avfx_store: self.avfx_store.as_ref(),
            avfx_player: &mut self.avfx_player,
            audio_store: self.audio_store.as_ref(),
            audio_engine: self.audio_engine.as_ref(),
            audio_scheduler: &mut self.audio_scheduler,
            combat_engine: &mut self.combat_engine,
            limit_break: &mut self.limit_break,
            recent_dealt_non_dot_damage: 0,
            build: &self.last_build,
            baseline_ar: self.last_baseline_ar,
            fallback_cast_id: &mut self.fallback_cast_id,
            flash_requested: &mut flash_req,
        };
        if let Some(plugin) = self.registry.active_plugin_mut() {
            plugin.handle_hotbar_click(source, click, &mut services);
        }
        if flash_req {
            self.flash_intensity = 1.0;
        }
    }

    fn ground_target_preview(&self) -> Option<GroundTargetPreview> {
        self.registry.active_plugin().and_then(|job| job.ground_target_preview(self.last_game.player_pos))
    }

    fn appearance_session_active(&self) -> bool {
        self.last_game.in_world || crate::appearance::is_remo_active()
    }

    fn sync_job_appearance(&self) {
        let active = self.registry.active_job();
        let job = if self.appearance_session_active()
            && (self.automatic_job_appearance || matches!(active, JobId::Scholar | JobId::DarkKnight))
        {
            active
        } else {
            JobId::VanillaFallback
        };
        crate::appearance::set_job(job);
    }

    fn sync_seraphism_attire(&self) {
        let attire = resolve_seraphism_attire_for_sync(
            self.appearance_session_active(),
            self.last_game.music.player_dead,
            self.registry.active_plugin().and_then(|job| job.seraphism_attire()),
        );
        crate::appearance::set_seraphism_attire(attire, self.automatic_job_appearance);
        self.sync_darkknight_attire();
    }

    fn sync_darkknight_attire(&self) {
        let active = self.appearance_session_active()
            && self.registry.active_job() == JobId::DarkKnight;
        crate::appearance::set_darkknight_attire(
            active,
            self.darkknight_chaos_attire,
            self.darkknight_show_helmet,
        );
    }

    fn sample_ground_target(&mut self, available: bool, io: &imgui::Io) -> Option<Vec3> {
        let aiming = self.ground_target_preview().is_some();
        let use_cursor = self.input_ctrl.mode() == ControlMode::Mmo && !self.input_ctrl.is_rmb_dragging();
        let [w, h] = io.display_size;
        let [x, y] = if use_cursor { io.mouse_pos } else { [w * 0.5, h * 0.5] };
        if available && aiming && (!use_cursor || (!self.last_hud_hovered && !io.want_capture_mouse))
            && (0.0..w).contains(&x) && (0.0..h).contains(&y)
        {
            if let Some(basis) = self.last_ray_basis {
                self.ground_probe_active = true;
                let (origin, dir) = selection::unproject_screen_ray(x, y, w, h, &basis);
                return ground_aim::sample(origin, dir, self.last_game.player_pos, self.frame_counter);
            }
        }
        if std::mem::take(&mut self.ground_probe_active) {
            ground_aim::clear();
        }
        None
    }

    fn selected_living_ally(&self) -> Option<&PartyAllySnapshot> {
        let SelectedPartyMember::Ally(handle) =
            party_list::selected_party_member(&self.desktop_snap.allies)?
        else {
            return None;
        };
        self.desktop_snap
            .allies
            .iter()
            .find(|a| a.handle == handle && a.is_alive)
    }

    fn build_friendly_target_ring(&self, job_active: bool) -> Option<TargetRingDraw> {
        if !job_active || !self.enable_target_ring {
            return None;
        }
        let ally = self.selected_living_ally()?;
        Some(TargetRingDraw {
            center: ally.world_pos,
            forward: ally.forward,
            radius: compute_target_ring_radius(ally.hit_radius, ally.hit_height, false),
            positional: TargetPositional::Front,
            show_positional_sectors: false,
            is_hard_locked: false,
            is_boss: false,
            in_combat: false,
            is_friendly: true,
            time_secs: self.hud_time_secs,
        })
    }

    fn consume_party_and_cancel_hotkeys(&mut self) {
        let cancel_req = self.pending_target_cancel.swap(false, Ordering::AcqRel);
        let slot_req = self.pending_party_slot.swap(-1, Ordering::AcqRel);
        if cancel_req && self.registry.is_active() && self.is_visible() && !self.last_game.menu_open {
            let had_soft = self.last_target.has_active_target() && !self.last_target.is_hard_locked();
            let had_ally = party_list::selected_party_member(&self.desktop_snap.allies).is_some();
            self.target_selection.set_soft_target(TargetHandleKey::EMPTY);
            if had_soft {
                self.last_target = LockedTargetSnapshot::default();
            }
            party_list::clear_heal_target();
            if had_soft || had_ally {
                self.play_target_ui_sound(DEFAULT_TARGET_CANCEL_SE_ID);
            }
        }
        if slot_req >= 0 && self.registry.is_active() && self.is_visible() && !self.last_game.menu_open {
            let player_alive = self.desktop_snap.valid && self.desktop_snap.hp > 0;
            if party_list::select_party_slot(slot_req as usize, &self.desktop_snap.allies, player_alive)
                .is_some()
            {
                self.play_target_ui_sound(DEFAULT_TARGET_SELECT_SE_ID);
            }
        }
        let has_soft = self.last_target.has_active_target() && !self.last_target.is_hard_locked();
        let has_ally = party_list::selected_party_member(&self.desktop_snap.allies).is_some();
        self.has_clearable_target.store(
            self.registry.is_active() && self.is_visible() && !self.last_game.menu_open && (has_soft || has_ally),
            Ordering::Release,
        );
    }

    fn handle_mmo_world_left_click(
        &mut self,
        mx: f32,
        my: f32,
        w: f32,
        h: f32,
        vp: Mat4,
        ray_basis: CameraRayBasis,
    ) {
        let candidates = world_scan::scan_hostile_targets(
            self.last_game.player_pos,
            crate::combat::target::MAX_SOFT_TARGET_DIST_M,
            self.last_target.handle,
            self.last_mount_handle,
        );
        let ally_candidates: Vec<ScannedTarget> = self
            .desktop_snap
            .allies
            .iter()
            .filter(|a| a.is_alive && a.handle.is_valid())
            .map(|a| ScannedTarget {
                handle: a.handle,
                pos: a.world_pos,
                radius: a.hit_radius,
                height: a.hit_height,
                hp: a.hp,
                is_locked: false,
            })
            .collect();
        let prev_handle = self.last_target.handle;
        let prev_ally = party_list::selected_party_member(&self.desktop_snap.allies);
        let picked = selection::pick_target_or_ally_by_screen_ray(
            mx,
            my,
            w,
            h,
            &vp,
            &ray_basis,
            &candidates,
            &ally_candidates,
            selection::MAX_CLICK_PICK_DIST_M,
        );
        self.last_click_picks = self.last_click_picks.saturating_add(1);
        match picked {
            Some(WorldPickResult::Friendly(ally_handle)) => {
                party_list::set_selected_party_member(Some(SelectedPartyMember::Ally(ally_handle)));
                self.play_target_ui_sound(DEFAULT_TARGET_SELECT_SE_ID);
            }
            Some(WorldPickResult::Hostile(enemy_handle)) => {
                self.target_selection.set_soft_target(enemy_handle);
                self.play_target_ui_sound(DEFAULT_TARGET_SELECT_SE_ID);
            }
            None => {
                self.target_selection.set_soft_target(TargetHandleKey::EMPTY);
                party_list::clear_heal_target();
                if (prev_handle.is_valid() && !self.last_target.is_hard_locked()) || prev_ally.is_some() {
                    self.play_target_ui_sound(DEFAULT_TARGET_CANCEL_SE_ID);
                }
            }
        }
        logging::log_info(&format!(
            "MMO LMB pick at ({mx:.0},{my:.0}): enemies={} allies={} -> picked={picked:?}",
            candidates.len(),
            ally_candidates.len(),
        ));
    }
}

impl Drop for HostOverlay {
    fn drop(&mut self) {
        combat_pacing::disarm_runtime();
        test_spirit::publish_world_ready(false);
        if let Some(director) = &mut self.bgm_director {
            director.suspend();
        }
    }
}

impl ImguiRenderLoop for HostOverlay {
    fn initialize<'a>(
        &'a mut self,
        ctx: &mut Context,
        render_context: &'a mut dyn RenderContext,
    ) {
        if is_faulted() {
            return;
        }
        let result = panic::catch_unwind(AssertUnwindSafe(|| {
            ctx.set_ini_filename(None);
            ring_pass::reset_renderer();
            self.avfx_player.reset_gpu_texture_tracking();

            // Load Windows CJK fonts ONCE before hudhook builds the single ImGui font atlas:
            // - Default 17px font for HUD badges / [F10] verifier
            // - Crisp 28px HD CJK font for FlyText skill names (~30px @1440p) & ChatLog (~20px @1440p)
            let fonts_dir = std::env::var_os("WINDIR")
                .filter(|dir| !dir.is_empty())
                .map(|dir| PathBuf::from(dir).join("Fonts"))
                .unwrap_or_else(|| PathBuf::from(r"C:\Windows\Fonts"));
            for name in ["msyh.ttc", "msyh.ttf", "simhei.ttf", "meiryo.ttc", "YuGothM.ttc", "segoeui.ttf"] {
                let font_path = fonts_dir.join(name);
                if let Ok(font_bytes) = std::fs::read(&font_path) {
                    ctx.fonts().add_font(&[FontSource::TtfData {
                        data: &font_bytes,
                        size_pixels: 17.0,
                        config: Some(FontConfig {
                            glyph_ranges: FontGlyphRanges::chinese_full(),
                            ..FontConfig::default()
                        }),
                    }]);
                    let hd_id = ctx.fonts().add_font(&[FontSource::TtfData {
                        data: &font_bytes,
                        size_pixels: 28.0,
                        config: Some(FontConfig {
                            glyph_ranges: FontGlyphRanges::chinese_full(),
                            ..FontConfig::default()
                        }),
                    }]);
                    self.cjk_hd_font = RenderThreadFontId(Some(hd_id));
                    logging::log_info(&format!(
                        "Loaded ImGui fonts (17px + 28px HD) from {}",
                        font_path.display()
                    ));
                    break;
                }
            }

            logging::log_info(&format!(
                "Resolved runtime FFXIV client root (read-only): {} (registered_jobs={})",
                self.ffxiv_root.display(),
                self.registry.registered_count(),
            ));

            // Load persisted local audio preferences (`logs/er_ffxiv_audio.toml`, gitignored)
            // with 100% fault-tolerant fallback to clean defaults.
            let audio_config_path = resolve_audio_config_path();
            let audio_prefs = AudioPreferences::load_from_path(&audio_config_path);
            self.audio_master_volume = audio_prefs.master_volume;
            self.audio_user_muted = audio_prefs.user_muted;
            self.audio_ui_cue_enabled = audio_prefs.ui_cue_enabled;
            self.audio_ui_cue_volume = audio_prefs.ui_cue_volume;
            self.audio_prefs_dirty = false;
            if self.bgm_director.is_none() {
                self.bgm_director = Some(BgmDirector::new(
                    &self.ffxiv_root,
                    audio_config_path,
                    audio_prefs,
                ));
            }

            // Load persisted local combat/target-ring/camera preferences (`logs/er_ffxiv_combat.toml`).
            self.combat_config_path = resolve_combat_config_path();
            self.keybind_path = logging::config_dir().join(keybinds::CONFIG_FILENAME);
            self.keybind_store = KeybindStore::load(&self.keybind_path);
            let combat_prefs = CombatPreferences::load_from_path(&self.combat_config_path);
            self.skill_move_mode = combat_prefs.skill_move_mode;
            self.skill_short_stop_ms = combat_prefs.skill_short_stop_ms;
            anim_bridge::set_skill_move_config(self.skill_move_mode, self.skill_short_stop_ms);
            if matches!(self.combat_config_path.try_exists(), Ok(false)) {
                if let Err(e) = combat_prefs.save_to_path(&self.combat_config_path) {
                    logging::log_warn(&format!("Failed to create default CombatPreferences: {e}"));
                }
            }
            self.enable_target_ring = combat_prefs.target_ring_enabled;
            self.show_positional_sectors = combat_prefs.positional_sectors_enabled;
            self.show_target_positional_badge = combat_prefs.target_bar_positional_badge;
            self.auto_face_target_on_cast = combat_prefs.auto_face_target_on_cast;
            self.automatic_job_appearance = combat_prefs.automatic_job_appearance;
            self.darkknight_chaos_attire = combat_prefs.darkknight_chaos_attire;
            self.darkknight_show_helmet = combat_prefs.darkknight_show_helmet;
            self.auto_job_pose = combat_prefs.auto_job_pose;
            anim_bridge::set_auto_job_pose_enabled(self.auto_job_pose);
            self.enemy_aoe_enabled = combat_prefs.enemy_aoe_enabled;
            self.enemy_castbar_enabled = combat_prefs.enemy_castbar_enabled;
            self.enemy_aoe_target_only = combat_prefs.enemy_aoe_target_only;
            self.enemy_hitbox_diag_enabled = combat_prefs.enemy_hitbox_diag_enabled;
            self.target_sound_enabled = combat_prefs.target_sound_enabled;
            self.camera_zoom.enabled = combat_prefs.camera_zoom_enabled;
            self.camera_zoom.wheel_enabled = combat_prefs.camera_zoom_wheel_enabled;
            self.camera_zoom.set_desired_mult(combat_prefs.camera_zoom_mult);
            self.flying_text_cfg = FlyingTextConfig {
                enabled: combat_prefs.flying_text_enabled,
                show_damage_taken: combat_prefs.flying_text_show_taken,
                show_action_names: combat_prefs.flying_text_show_action_names,
                scale: combat_prefs.flying_text_scale,
            };
            self.chat_log_cfg = ChatLogConfig {
                enabled: combat_prefs.chat_log_enabled,
                bg_alpha: combat_prefs.chat_log_bg_alpha,
                height_scale: combat_prefs.chat_log_height_scale,
            };
            self.combat_pacing_cfg = combat_prefs.combat_pacing_config();
            self.unlock_all_skills = combat_prefs.unlock_all_skills;
            self.last_build.unlock_all_skills = self.unlock_all_skills;
            self.hud_desktop_scale = combat_prefs.hud_desktop_scale;
            self.player_param_bar_enabled = combat_prefs.player_param_bar_enabled;
            self.party_list_enabled = combat_prefs.party_list_enabled;
            self.compass_enabled = combat_prefs.compass_enabled;
            self.compass_radius_m = combat_prefs.compass_radius_m;
            self.micro_menu_enabled = combat_prefs.micro_menu_enabled;
            self.quick_item_ref_slots = combat_prefs.quick_item_ref_slots;
            self.sim_rl_override = 0; // Strictly non-persistent RAM-only
            combat_pacing::sync_runtime_state(false, self.combat_pacing_cfg);
            self.combat_prefs_dirty = false;

            // Spawn shared background WASAPI audio mixer thread ONCE (zero clips loaded until a job activates).
            if self.audio_engine.is_none() {
                let bgm = self.bgm_director.as_ref().map(BgmDirector::bridge);
                let engine = WasapiAudioEngine::spawn_with_bgm(0, 0, bgm);
                engine.set_master_volume(self.audio_master_volume);
                engine.set_ui_cue_settings(self.audio_ui_cue_enabled, self.audio_ui_cue_volume);
                engine.set_mute_state(self.audio_user_muted, !self.is_visible(), false);
                self.audio_engine = Some(engine);
            }

            // In Gate a (pre-hot-switch parity), eagerly activate the first registered plugin (Samurai).
            // In Gate b/c (`lazy_asset_loading == true`), stay dormant until a matching weapon is detected.
            if !self.lazy_asset_loading {
                if let Some(first_id) = self.registry.all_plugins().first().map(|p| p.id()) {
                    self.sync_active_job_with_assets(first_id, render_context);
                }
            } else {
                self.input_ctrl.set_dormant_yielded(true);
            }

            logging::log_info(&format!(
                "er-ffxiv-core HostOverlay initialized (active_job={:?}, hot_switch={}, lazy={})",
                self.registry.active_job(),
                self.hot_switch_enabled,
                self.lazy_asset_loading,
            ));
        }));
        if let Err(e) = result {
            trip_fault("ImguiRenderLoop::initialize", e);
        }
    }

    fn before_render<'a>(
        &'a mut self,
        ctx: &mut Context,
        render_context: &'a mut dyn RenderContext,
    ) {
        if is_faulted() {
            d3d12_hooks::disarm_3d_pass();
            if let Some(director) = &mut self.bgm_director {
                director.suspend();
            }
            if let Some(ref engine) = self.audio_engine {
                engine.stop_all();
            }
            return;
        }
        let result = panic::catch_unwind(AssertUnwindSafe(|| {
            self.frame_counter = self.frame_counter.wrapping_add(1);
            let [w, h] = ctx.io().display_size;
            let dt = ctx.io().delta_time.clamp(0.0, 0.25);
            let fps = ctx.io().framerate;
            self.hud_time_secs += dt;

            d3d12_hooks::on_frame_begin(w.max(1.0) as u32, h.max(1.0) as u32, self.frame_counter);
            self.last_metrics = metrics::end_frame(fps);
            self.last_depth = d3d12_hooks::current_depth_info();
            let hotbar_input_generation = input_hooks::hotbar_input_generation();
            self.last_game = game_state::read_game_snapshot(w, h);
            self.step_test_spirit_ui();
            let menu_or_loading = self.last_game.menu_open || self.last_game.loading_or_cutscene;
            // The input gate follows the current sample, ahead of the four-frame job debounce.
            let weapon_sample = if self.last_game.in_world && !menu_or_loading {
                read_live_main_hand_weapon()
            } else {
                RawWeaponSample::default()
            };
            let sampled_job = if weapon_sample.valid && !weapon_sample.is_unarmed && !weapon_sample.is_mounted {
                self.registry.resolve_job_for_weapon(crate::weapon_detect::weapon_type_for_job(
                    weapon_sample.wep_type,
                    weapon_sample.arm_style_raw,
                ))
            } else {
                JobId::VanillaFallback
            };
            let hud_hidden = !self.is_visible() || self.last_game.fe_hud_state == 0;
            if let Some(director) = &mut self.bgm_director {
                director.step(
                    DirectorInput {
                        snapshot: self.last_game.music,
                        in_world: self.last_game.in_world,
                        menu_open: self.last_game.menu_open || self.last_game.has_popup_menu,
                        popup_open: self.last_game.has_popup_menu,
                        loading_or_cutscene: self.last_game.loading_or_cutscene,
                        is_ffxiv_job: sampled_job.is_active_job(),
                        hud_hidden,
                        combat_evidence: self.last_target.is_alive && !self.last_target.is_boss
                            && self.last_target.in_combat
                            && (self.last_target.is_hard_locked() || self.last_target.distance < 12.0),
                        dt,
                    },
                    self.audio_engine.as_ref().is_some_and(WasapiAudioEngine::backend_ok),
                );
            }
            let hotbar_input_ready = !menu_or_loading && self.last_game.in_world
                && self.input_focused.load(Ordering::Acquire)
                && sampled_job.is_active_job() && sampled_job == self.registry.active_job();
            if !hotbar_input_ready {
                input_hooks::suspend_hotbar_input();
                self.close_keybind_editor();
            }
            if self.last_game.in_world && !self.prev_in_world {
                d3d12_hooks::on_world_enter(self.frame_counter);
            }
            self.prev_in_world = self.last_game.in_world;

            let frame_vp_basis = self.last_game.camera.map(|cam| {
                game_state::build_view_proj_and_ray_basis(
                    &cam,
                    self.flip_x,
                    self.infinite_reverse_z,
                )
            });
            self.last_view_proj = frame_vp_basis.map(|(vp, _)| vp);
            self.last_ray_basis = frame_vp_basis.map(|(_, rb)| rb);

            let prev_target_handle = self.last_target.handle;
            let prev_target_hard = self.last_target.is_hard_locked();
            let prev_target_alive = self.last_target.is_alive;
            let mut tab_sound_handled = false;
            self.last_target = if self.last_game.in_world && !self.last_game.loading_or_cutscene {
                let (_, mount_handle) = world_scan::read_player_combat_baseline();
                self.last_mount_handle = mount_handle;
                if let Some(ready_dummy_h) = dummy::take_newly_ready_dummy_handle() {
                    self.target_selection.set_soft_target(ready_dummy_h);
                }
                let mut tgt = target::resolve_active_target_snapshot(
                    self.last_game.player_pos,
                    mount_handle,
                    &mut self.target_selection,
                );
                // Process pending `Tab` / `Shift+Tab` target cycle on the same frame (zero 1-frame lag).
                let tab_dir = self.pending_tab_cycle.swap(0, Ordering::AcqRel);
                if tab_dir != 0
                    && self.registry.is_active()
                    && self.is_visible()
                    && !self.last_game.menu_open
                {
                    if let Some((vp, _)) = frame_vp_basis {
                        let candidates = world_scan::scan_hostile_targets(
                            self.last_game.player_pos,
                            selection::MAX_TAB_CYCLE_DIST_M + 3.0,
                            tgt.handle,
                            mount_handle,
                        );
                        let next_key = selection::cycle_tab_target(
                            tgt.handle,
                            tab_dir < 0,
                            self.last_game.player_pos,
                            &vp,
                            w,
                            h,
                            &candidates,
                            selection::MAX_TAB_CYCLE_DIST_M,
                        );
                        let prev_handle = tgt.handle;
                        self.target_selection.set_soft_target(next_key);
                        self.last_tab_cycles = self.last_tab_cycles.saturating_add(1);
                        tab_sound_handled = true;
                        if next_key.is_valid() {
                            self.play_target_ui_sound(DEFAULT_TARGET_SELECT_SE_ID);
                        } else if prev_handle.is_valid() {
                            self.play_target_ui_sound(DEFAULT_TARGET_CANCEL_SE_ID);
                        }
                        tgt = target::resolve_active_target_snapshot(
                            self.last_game.player_pos,
                            mount_handle,
                            &mut self.target_selection,
                        );
                        logging::log_info(&format!(
                            "Tab target cycle ({}): candidates={} -> active={} ({:?}, {:.1}m)",
                            if tab_dir < 0 { "Shift+Tab" } else { "Tab" },
                            candidates.len(),
                            tgt.display_name,
                            tgt.source,
                            tgt.distance
                        ));
                    }
                }
                if !tab_sound_handled
                    && self.registry.is_active()
                    && self.is_visible()
                    && !self.last_game.menu_open
                {
                    if tgt.is_hard_locked()
                        && (!prev_target_hard || tgt.handle != prev_target_handle)
                    {
                        self.play_target_ui_sound(DEFAULT_TARGET_SELECT_SE_ID);
                    } else if prev_target_hard
                        && prev_target_alive
                        && !tgt.has_active_target()
                    {
                        self.play_target_ui_sound(DEFAULT_TARGET_CANCEL_SE_ID);
                    }
                }
                tgt
            } else {
                self.pending_tab_cycle.store(0, Ordering::Release);
                self.pending_party_slot.store(-1, Ordering::Release);
                self.pending_target_cancel.store(false, Ordering::Release);
                self.has_clearable_target.store(false, Ordering::Release);
                party_list::clear_heal_target();
                self.last_mount_handle = TargetHandleKey::EMPTY;
                self.target_selection.clear();
                self.target_bar_trail.reset();
                LockedTargetSnapshot::default()
            };
            self.last_target_trail_frac = self.target_bar_trail.update(&self.last_target, dt);
            self.avfx_player.set_live_target_with_center(
                if self.last_target.has_active_target() {
                    Some(self.last_target.world_pos)
                } else {
                    None
                },
                if self.last_target.has_active_target() {
                    Some(self.last_target.center_pos)
                } else {
                    None
                },
                self.last_target.capsule_height,
            );
            self.last_skeleton = skeleton::read_player_skeleton_snapshot(&self.last_game);
            self.avfx_player.set_live_skeleton(self.last_skeleton);
            self.avfx_player.set_telemetry_log_enabled(
                self.avfx_trace_log && self.show_debug_verifier.load(Ordering::Acquire),
            );

            // Poll main-hand weapon hot-detector (4-frame debounce + loading/cutscene freeze).
            let prev_wep_transitions = self.last_weapon.transition_count;
            let prev_wep_valid = self.last_weapon.valid;
            self.last_weapon = self.weapon_detector.update_with_sample(
                self.last_game.in_world, self.last_game.loading_or_cutscene, weapon_sample,
            );
            if self.last_weapon.valid
                && (!prev_wep_valid || self.last_weapon.transition_count != prev_wep_transitions)
            {
                let ws = &self.last_weapon;
                logging::log_info(&format!(
                    "WeaponHotDetect: id={} (norm={}) wepType={} ({}) slot={} style={} 2h={} mounted={} -> predicted={:?} transitions={}",
                    ws.raw_weapon_id,
                    ws.normalized_param_id,
                    ws.wep_type,
                    ws.wep_type_label(),
                    ws.active_slot_label(),
                    ws.arm_style_label(),
                    ws.is_two_handed,
                    ws.is_mounted,
                    ws.predicted_job,
                    ws.transition_count,
                ));
            }

            if self.hot_switch_enabled {
                if self.vanilla_compare_pause && !dummy::is_active() {
                    self.vanilla_compare_pause = false;
                }
                let desired = if self.vanilla_compare_pause {
                    JobId::VanillaFallback
                } else {
                    self.registry.evaluate_weapon_snapshot(&self.last_weapon)
                };
                self.sync_active_job_with_assets(desired, render_context);
            }
            self.sync_job_appearance();
            anim_bridge::set_scholar_seal_sfx_active(
                self.last_game.in_world && self.registry.active_job() == JobId::Scholar,
            );

            let job_active = self.registry.is_active();
            let visible_now = self.is_visible();
            let editor_open = hotbar_input_ready && visible_now && self.keybind_window_open.load(Ordering::Acquire);
            anim_bridge::set_skill_glide_input_allowed(
                hotbar_input_ready && visible_now && !editor_open && !self.last_game.cast_hard_controlled,
                self.input_ctrl.mode() == ControlMode::Mmo && self.auto_face_target_on_cast,
                self.last_target.locked_on,
            );
            if hotbar_input_ready && visible_now && !editor_open {
                input_hooks::publish_hotbar_input(hotbar_input_generation, self.hotbar_mask);
            } else {
                input_hooks::suspend_hotbar_input();
            }
            if !editor_open {
                self.keybind_editor = KeybindEditorState::default();
            }

            // Sync cross-job W06e combat pacing runtime state (100% instant passthrough when
            // dormant, `[F8]` hidden, loading/cutscene, or `VanillaSouls` preset).
            let pacing_engaged =
                job_active && visible_now && self.last_game.in_world && !self.last_game.loading_or_cutscene;
            combat_pacing::sync_runtime_state(pacing_engaged, self.combat_pacing_cfg);

            // Poll enemy TAE + AtkParam telegraph probe (runs whenever telegraph UI OR W06e Omen
            // threat classification is active so plain auto-attack vs orange Omen stays accurate).
            let telegraph_needed = self.enemy_aoe_enabled
                || self.enemy_castbar_enabled
                || self.registry.active_job() == JobId::DarkKnight
                || (pacing_engaged && !self.combat_pacing_cfg.is_vanilla_passthrough());
            self.telegraph_probe.set_enabled(telegraph_needed);
            self.telegraph_probe
                .set_hitbox_diag_enabled(self.enemy_aoe_enabled && self.enemy_hitbox_diag_enabled);
            if job_active && telegraph_needed && self.last_game.in_world && !self.last_game.loading_or_cutscene {
                let (_, mount_handle) = world_scan::read_player_combat_baseline();
                self.telegraph_probe.poll_live(
                    true,
                    false,
                    self.last_game.player_pos,
                    &self.last_target,
                    mount_handle,
                );
                combat_pacing::sync_active_omens(
                    self.hud_time_secs,
                    self.telegraph_probe.active_telegraphs(),
                );
            } else {
                self.telegraph_probe.poll_live(
                    false,
                    self.last_game.loading_or_cutscene,
                    self.last_game.player_pos,
                    &self.last_target,
                    TargetHandleKey::EMPTY,
                );
                if !pacing_engaged {
                    combat_pacing::disarm_runtime();
                }
            }

            let cursor_ui_allowed = job_active
                || dummy::is_active()
                || self.show_debug_verifier.load(Ordering::Acquire);
            self.input_ctrl.set_dormant_yielded(!cursor_ui_allowed);
            self.input_ctrl
                .update_frame(ctx.io_mut(), visible_now, menu_or_loading || (job_active && !hotbar_input_ready), editor_open);
            if let Some(ref engine) = self.audio_engine {
                engine.set_mute_state(self.audio_user_muted, !visible_now, menu_or_loading);
            }

            if self.last_game.menu_open != self.prev_menu_open {
                self.prev_menu_open = self.last_game.menu_open;
                logging::log_info(&format!(
                    "Menu auto-hide state changed: menu_open={} (cur_dis={} show_cur={} ann_valid={} ann={} fe_hud={})",
                    self.last_game.menu_open,
                    self.last_game.disable_mouse_cursor,
                    self.last_game.mouse_show_cursor,
                    self.last_game.announce_view_valid,
                    self.last_game.announce_active,
                    self.last_game.fe_hud_state,
                ));
            }

            self.player_moving =
                hotbar_input_ready && !editor_open && self.last_game.has_cast_move_input();

            // Ensure shared CSTaskImp bridges are registered once in-world & read native quick-item bar.
            let quick_bar = if self.last_game.in_world && !self.last_game.loading_or_cutscene {
                native_items::ensure_task_registered();
                anim_bridge::ensure_task_registered();
                damage_bridge::ensure_task_registered();
                combat_pacing::ensure_hook_installed(&self.exe_sha256);
                camera::ensure_task_registered();
                #[cfg(feature = "dev-weapon-grant")]
                weapon_detect::ensure_grant_task_registered();
                native_items::read_quick_bar_snapshot()
            } else {
                QuickBarSnapshot::default()
            };
            self.last_quick_bar = quick_bar;

            // Step safe zero-MinHook camera follow-distance zoom controller and publish to CSTaskImp.
            let cam_ctx = CameraSafeContext {
                in_world: self.last_game.in_world,
                job_active,
                overlay_visible: visible_now,
                menu_open: self.last_game.menu_open,
                loading_or_cutscene: self.last_game.loading_or_cutscene,
                in_throw_or_execution: self.last_game.in_throw_or_execution,
                is_sitting_at_grace: self.last_game.is_sitting_at_grace,
                in_npc_talk_cam: self.last_game.in_npc_talk_cam,
                faulted: is_faulted(),
            };
            let eff_cam_mult = self.camera_zoom.step(dt, &cam_ctx);
            camera::publish_effective_multiplier(eff_cam_mult);

            let mut player_fwd = self.current_player_forward();
            let mut flash_req = false;

            // Advance active JobPlugin state, drain hotkey queue, roll-cancel & Souls R1 detection.
            if self.last_game.in_world && !menu_or_loading {
                combat_pacing::tick_enemy_debuffs(dt);
            }
            if self.last_game.in_world && !menu_or_loading && !self.last_game.music.player_dead {
                self.registry.tick_dormant(dt);
            }
            let pending_keys = self.hotkey_queue.drain();
            let ground_input_available = hotbar_input_ready && visible_now && !editor_open
                && !self.last_game.in_throw_or_execution
                && !self.last_game.is_sitting_at_grace
                && !self.last_game.in_npc_talk_cam;
            let ground_point = self.sample_ground_target(ground_input_available, ctx.io());
            if job_active {
                let dealt_for_tick = if self.last_game.in_world && !menu_or_loading {
                    let v = self.recent_dealt_non_dot_damage;
                    self.recent_dealt_non_dot_damage = 0;
                    v
                } else {
                    0
                };
                let mut services = JobServices {
                    game: &self.last_game,
                    target: &self.last_target,
                    quick_items: &self.last_quick_bar,
                    player_forward: player_fwd,
                    player_moving: self.player_moving,
                    control_mode: self.input_ctrl.mode(),
                    auto_face_target_enabled: self.auto_face_target_on_cast,
                    enable_avfx: self.enable_avfx,
                    avfx_store: self.avfx_store.as_ref(),
                    avfx_player: &mut self.avfx_player,
                    audio_store: self.audio_store.as_ref(),
                    audio_engine: self.audio_engine.as_ref(),
                    audio_scheduler: &mut self.audio_scheduler,
                    combat_engine: &mut self.combat_engine,
                    limit_break: &mut self.limit_break,
                    recent_dealt_non_dot_damage: dealt_for_tick,
                    build: &self.last_build,
                    baseline_ar: self.last_baseline_ar,
                    fallback_cast_id: &mut self.fallback_cast_id,
                    flash_requested: &mut flash_req,
                };

                if let Some(plugin) = self.registry.active_plugin_mut() {
                    plugin.update_ground_target(ground_input_available, ground_point, &mut services);
                    if self.last_game.in_world && !menu_or_loading {
                        anim_bridge::update_mobility_target_pos(if self.last_target.has_active_target() {
                            Some((self.last_target.handle, self.last_target.world_pos))
                        } else {
                            None
                        });
                        plugin.tick(dt, false, &mut services);
                    }
                    if hotbar_input_ready && visible_now && !editor_open && input_hooks::hotbar_input_active() {
                        for key in pending_keys {
                            if let Some(action) = key.chord().and_then(|chord| self.hotbar_profile.action_for_key(chord)) {
                                plugin.handle_hotbar_click(
                                    ActionSource::Hotkey,
                                    HotbarClick::SkillSlot { slot_key: action, action_id: action },
                                    &mut services,
                                );
                            } else {
                                plugin.dispatch_hotkey(key, &mut services);
                            }
                        }
                    }
                }
                player_fwd = services.player_forward;
            }

            self.sync_seraphism_attire();

            if self.last_game.in_world && !menu_or_loading {
                if self.last_game.is_dodging && !self.prev_is_dodging {
                    anim_bridge::cancel_auto_face();
                    self.avfx_player.notify_player_roll();
                    self.combat_engine.notify_player_roll();
                    if let Some(ref engine) = self.audio_engine {
                        self.audio_scheduler.notify_roll(engine);
                    }
                    if job_active {
                        let mut services = JobServices {
                            game: &self.last_game,
                            target: &self.last_target,
                            quick_items: &self.last_quick_bar,
                            player_forward: player_fwd,
                            player_moving: self.player_moving,
                            control_mode: self.input_ctrl.mode(),
                            auto_face_target_enabled: self.auto_face_target_on_cast,
                            enable_avfx: self.enable_avfx,
                            avfx_store: self.avfx_store.as_ref(),
                            avfx_player: &mut self.avfx_player,
                            audio_store: self.audio_store.as_ref(),
                            audio_engine: self.audio_engine.as_ref(),
                            audio_scheduler: &mut self.audio_scheduler,
                            combat_engine: &mut self.combat_engine,
                            limit_break: &mut self.limit_break,
                            recent_dealt_non_dot_damage: 0,
                            build: &self.last_build,
                            baseline_ar: self.last_baseline_ar,
                            fallback_cast_id: &mut self.fallback_cast_id,
                            flash_requested: &mut flash_req,
                        };
                        if let Some(plugin) = self.registry.active_plugin_mut() {
                            plugin.on_player_roll(&mut services);
                        }
                    }
                    logging::log_info(&format!(
                        "Player roll detected (anim_id={}) -> attached AVFX/audio fade-out & melee hit windows cancelled",
                        self.last_game.anim_id
                    ));
                }
                self.prev_is_dodging = self.last_game.is_dodging;

                if job_active {
                    if let Some(detected_anim_id) = self
                        .anim_detector
                        .update(self.last_game.anim_id, self.last_game.anim_time)
                    {
                        if self.input_ctrl.mode() == ControlMode::Souls
                            && !anim_bridge::is_anim_owned_by_bridge(detected_anim_id)
                        {
                            let mut services = JobServices {
                                game: &self.last_game,
                                target: &self.last_target,
                                quick_items: &self.last_quick_bar,
                                player_forward: player_fwd,
                                player_moving: self.player_moving,
                                control_mode: self.input_ctrl.mode(),
                                auto_face_target_enabled: self.auto_face_target_on_cast,
                                enable_avfx: self.enable_avfx,
                                avfx_store: self.avfx_store.as_ref(),
                                avfx_player: &mut self.avfx_player,
                                audio_store: self.audio_store.as_ref(),
                                audio_engine: self.audio_engine.as_ref(),
                                audio_scheduler: &mut self.audio_scheduler,
                                combat_engine: &mut self.combat_engine,
                                limit_break: &mut self.limit_break,
                                recent_dealt_non_dot_damage: 0,
                                build: &self.last_build,
                                baseline_ar: self.last_baseline_ar,
                                fallback_cast_id: &mut self.fallback_cast_id,
                                flash_requested: &mut flash_req,
                            };
                            if let Some(plugin) = self.registry.active_plugin_mut() {
                                plugin.on_souls_light_attack(detected_anim_id, &mut services);
                            }
                        }
                    }
                }
            } else {
                self.prev_is_dodging = false;
                anim_bridge::cancel_auto_face();
            }

            if flash_req {
                self.flash_intensity = 1.0;
            }
            if self.flash_intensity > 0.0 {
                self.flash_intensity = (self.flash_intensity - dt * 2.4).max(0.0);
            }

            // Step shared 3D companion bridge, AVFX simulation, audio scheduler, hit detection & DoTs.
            let mut companion_has_work = false;
            if self.last_game.in_world && !self.last_game.loading_or_cutscene {
                let comp_world_visible = game_state::compute_overlay_visible(
                    visible_now,
                    self.hide_in_menu,
                    self.last_game.menu_open,
                    self.last_game.loading_or_cutscene,
                );
                let comp_state = self
                    .registry
                    .active_plugin()
                    .and_then(|p| p.companion_render_state());
                let comp_link = self
                    .registry
                    .active_plugin()
                    .and_then(|p| p.companion_vfx_link());
                let comp_events: Vec<_> = self
                    .registry
                    .drain_companion_vfx_events()
                    .into_iter()
                    .map(|(_, ev)| ev)
                    .collect();
                let cam_vp_pos = self
                    .last_view_proj
                    .zip(self.last_game.camera.map(|c| c.pos));
                let companion_frame = self.companion_bridge.prepare_frame(
                    &self.ffxiv_root,
                    dt,
                    true,
                    comp_world_visible,
                    job_active,
                    self.enable_avfx,
                    self.depth_occlusion,
                    self.depth_bias,
                    self.frame_counter,
                    cam_vp_pos,
                    &self.last_skeleton,
                    comp_state,
                    comp_link,
                    comp_events,
                    &mut self.avfx_store,
                    &mut self.avfx_player,
                    &mut self.audio_store,
                    &mut self.audio_scheduler,
                );
                if let Some((bound_skill_id, live_bound_id)) =
                    anim_bridge::take_newly_observed_binding()
                {
                    let bound = self
                        .avfx_player
                        .bind_active_skill_anim(bound_skill_id, live_bound_id);
                    logging::log_info(&format!(
                        "ActionTimeline bound dynamically: skill={bound_skill_id} -> live anim_id={live_bound_id} (bound_timelines={bound})"
                    ));
                }
                self.avfx_player
                    .sync_external_anim(self.last_game.anim_id, self.last_game.anim_time);
                self.avfx_player
                    .update(dt, self.last_game.player_pos, player_fwd);
                companion_has_work = self.companion_bridge.submit_frame(
                    &self.ffxiv_root, companion_frame, &self.avfx_player,
                );
                if let Some(ref engine) = self.audio_engine {
                    let avfx_player = &self.avfx_player;
                    self.audio_scheduler
                        .update(dt, |cid| avfx_player.find_cast_timeline(cid), engine);
                }

                if dummy::is_active() {
                    self.sync_dummy_meter();
                }
                if self.pending_dummy_hotkey.swap(false, Ordering::AcqRel) {
                    let hard_lock_h = if self.last_target.is_hard_locked() {
                        self.last_target.handle
                    } else {
                        TargetHandleKey::EMPTY
                    };
                    dummy::request_make_dummy(
                        hard_lock_h,
                        self.last_game.player_pos,
                        player_fwd,
                    );
                }
                if self.pending_dummy_compare_toggle.swap(false, Ordering::AcqRel)
                    && dummy::is_active()
                {
                    self.vanilla_compare_pause = !self.vanilla_compare_pause;
                    dummy::reset_dps_meter();
                    logging::log_info(&format!(
                        "DummyDPS: toggled Vanilla Compare via Shift+F7 -> vanilla_compare_pause={}",
                        self.vanilla_compare_pause
                    ));
                }
                if self.pending_dummy_save_baseline.swap(false, Ordering::AcqRel)
                    && dummy::is_active()
                {
                    dummy::save_current_as_vanilla_baseline();
                }
                if self.pending_dummy_reset.swap(false, Ordering::AcqRel) && dummy::is_active() {
                    dummy::reset_dps_meter();
                }

                let has_active_casts = self.combat_engine.active_cast_count() > 0;
                if has_active_casts || self.frame_counter % 10 == 0 {
                    self.last_build =
                        build_stats::poll_player_build_snapshot(&self.last_game, &self.last_build);
                    if self.last_build.valid {
                        self.last_native_baseline_ar = self.last_build.effective_ar;
                    }
                }
                self.last_build.unlock_all_skills = self.unlock_all_skills;
                self.last_build.sim_rl_override = self.sim_rl_override;
                let mount_handle_for_casts = if has_active_casts || self.frame_counter % 30 == 0 {
                    let (fallback_ar, mount_handle) = world_scan::read_player_combat_baseline();
                    if !self.last_build.valid {
                        self.last_native_baseline_ar = fallback_ar;
                    }
                    Some(mount_handle)
                } else {
                    None
                };
                self.last_baseline_ar =
                    crate::demo_mode::effective_baseline_ar(self.last_native_baseline_ar);
                if let Some(mount_handle) = mount_handle_for_casts {

                    if has_active_casts {
                        let targets = world_scan::scan_hostile_targets(
                            self.last_game.player_pos,
                            self.combat_engine.ground_zone_scan_radius(self.last_game.player_pos, 28.0),
                            self.last_target.handle,
                            mount_handle,
                        );
                        self.last_scanned_targets = targets.len();
                        let mut combat_out = self.combat_engine.evaluate(
                            dt,
                            self.last_game.player_pos,
                            player_fwd,
                            &targets,
                            |cid| self.avfx_player.find_cast_timeline(cid),
                        );
                        if let Some(plugin) = self.registry.active_plugin_mut() {
                            plugin.modify_damage_requests(&mut combat_out.damage_requests);
                        }
                        let active_atlas = self
                            .registry
                            .active_plugin()
                            .and_then(|p| p.shared_hud_atlas())
                            .map(|(_, a)| a);
                        for (index, req) in combat_out.damage_requests.iter_mut().enumerate() {
                            if !req.is_dot
                                && req.damage_type == crate::ffxiv_assets::DamageType::None
                                && req.action_id != 0
                            {
                                if let Some(atlas) = active_atlas {
                                    req.damage_type = atlas.action_damage_type(req.action_id);
                                }
                            }
                            let cast_id = combat_out.damage_request_cast_ids.get(index).copied();
                            let _ = damage_bridge::enqueue_cast_damage(*req, cast_id);
                        }
                        for &(cid, hit_pos, cap_h) in &combat_out.projectile_detonations {
                            self.avfx_player.detonate_projectile_at(cid, hit_pos, cap_h);
                        }
                        let mut dummy_flash = false;
                        let mut services = JobServices {
                            game: &self.last_game,
                            target: &self.last_target,
                            quick_items: &self.last_quick_bar,
                            player_forward: player_fwd,
                            player_moving: self.player_moving,
                            control_mode: self.input_ctrl.mode(),
                            auto_face_target_enabled: self.auto_face_target_on_cast,
                            enable_avfx: self.enable_avfx,
                            avfx_store: self.avfx_store.as_ref(),
                            avfx_player: &mut self.avfx_player,
                            audio_store: self.audio_store.as_ref(),
                            audio_engine: self.audio_engine.as_ref(),
                            audio_scheduler: &mut self.audio_scheduler,
                            combat_engine: &mut self.combat_engine,
                            limit_break: &mut self.limit_break,
                            recent_dealt_non_dot_damage: 0,
                            build: &self.last_build,
                            baseline_ar: self.last_baseline_ar,
                            fallback_cast_id: &mut self.fallback_cast_id,
                            flash_requested: &mut dummy_flash,
                        };
                        if let Some(plugin) = self.registry.active_plugin_mut() {
                            plugin.apply_combat_outputs(&combat_out, &mut services);
                        }
                    } else {
                        self.last_scanned_targets = 0;
                    }
                } else {
                    self.last_scanned_targets = 0;
                }

                self.last_target.higanbana_remaining =
                    if let Some(plugin) = self.registry.active_plugin_mut() {
                        plugin.tick_dots(dt, self.last_game.menu_open, self.last_target.handle)
                    } else {
                        0.0
                    };

                // Poll unified zero-MinHook combat event feed -> FlyingText & bottom-left ChatLog (`W06c`).
                if job_active {
                    self.combat_events.poll_frame(
                        self.hud_time_secs,
                        true,
                        false,
                        self.last_game.is_sitting_at_grace,
                        self.last_game.player_pos,
                        self.last_game.anim_id,
                        self.telegraph_probe.active_telegraphs(),
                    );
                    self.flying_text
                        .update(dt, &self.combat_events, &self.flying_text_cfg);
                    self.chat_log.update(&self.combat_events);

                    // Feed cross-job Limit Break gauge & Bloodbath physical damage accumulator from verified events.
                    let tgt_valid = self.last_target.has_active_target();
                    let tgt_handle = self.last_target.handle;
                    let tgt_is_boss = self.last_target.is_boss;
                    let mut dealt_non_dot = 0i32;
                    for ev in self.combat_events.drain_for_consumer(&mut self.lb_event_cursor) {
                        match &ev.kind {
                            CombatEventKind::DamageDealt {
                                target_handle,
                                amount,
                                is_dot,
                                killed,
                                ..
                            } => {
                                let is_boss = tgt_valid && *target_handle == tgt_handle && tgt_is_boss;
                                self.limit_break.record_event(LimitBreakChargeEvent::OutgoingHit {
                                    is_boss_target: is_boss,
                                    is_dot: *is_dot,
                                });
                                if *killed {
                                    self.limit_break
                                        .record_event(LimitBreakChargeEvent::EnemyKilled { is_boss });
                                }
                                if !*is_dot && *amount > 0 {
                                    dealt_non_dot = dealt_non_dot.saturating_add(*amount);
                                }
                            }
                            CombatEventKind::DamageTaken {
                                kind: DamageTakenKind::HostileAttack,
                                mitigated_hp,
                                pacing_note,
                                ..
                            } => {
                                if *mitigated_hp > 0 {
                                    self.limit_break
                                        .record_event(LimitBreakChargeEvent::MitigationProc);
                                }
                                let is_heavy = pacing_note
                                    .as_deref()
                                    .map(|s| s.contains("橙圈") || s.contains("重"))
                                    .unwrap_or(false);
                                self.limit_break.record_event(LimitBreakChargeEvent::DamageTaken {
                                    is_heavy_or_omen: is_heavy,
                                });
                            }
                            _ => {}
                        }
                    }
                    if dealt_non_dot > 0 {
                        self.recent_dealt_non_dot_damage =
                            self.recent_dealt_non_dot_damage.saturating_add(dealt_non_dot);
                    }
                    if !self.last_game.menu_open {
                        self.limit_break.tick_engaged_combat(
                            dt,
                            self.last_target.in_combat,
                            self.last_target.is_boss,
                        );
                    }
                    self.flush_limit_break_audio_events();

                    // W08a Desktop Immersion Pack: 100% read-only player vitals, gear, consumables,
                    // party allies, compass blips & system event routing (strictly gated on `job_active`).
                    self.desktop_panels.tick(dt);
                    let need_desktop_details = self.frame_counter % 10 == 0
                        || !self.desktop_snap.valid
                        || self.desktop_panels.any_floating_panel_open();
                    let prev_allies = self.desktop_snap.allies.clone();
                    self.desktop_snap = desktop_data::poll_player_desktop_snapshot(
                        &self.last_game,
                        &self.last_quick_bar,
                        self.last_mount_handle,
                        &self.desktop_snap,
                        need_desktop_details,
                    );
                    if self.desktop_snap.valid {
                        self.param_bar_state.update(
                            self.desktop_snap.hp,
                            self.desktop_snap.max_hp,
                            dt,
                        );
                        if need_desktop_details {
                            let hm = local_wall_hm();
                            for ev_msg in
                                desktop_data::diff_party_ally_events(&prev_allies, &self.desktop_snap.allies)
                            {
                                self.chat_log.push_system_message(
                                    hm,
                                    ChatLineCategory::PartyNotice,
                                    ev_msg,
                                );
                            }
                            if self.prev_logged_rl > 0
                                && self.desktop_snap.rune_level != self.prev_logged_rl
                            {
                                self.chat_log.push_system_message(
                                    hm,
                                    ChatLineCategory::SystemNotice,
                                    format!(
                                        "角色等级变更：RL {} -> RL {}",
                                        self.prev_logged_rl, self.desktop_snap.rune_level
                                    ),
                                );
                            }
                            self.prev_logged_rl = self.desktop_snap.rune_level;
                        }
                    }
                    self.consume_party_and_cancel_hotkeys();

                    // Lightweight bounded compass blip update (~6Hz hostile sweep + every-frame target/allies).
                    if self.compass_enabled {
                        if self.frame_counter % 10 == 0 {
                            self.compass_hostile_blips.clear();
                            let nearby = world_scan::scan_hostile_targets(
                                self.last_game.player_pos,
                                self.compass_radius_m,
                                self.last_target.handle,
                                self.last_mount_handle,
                            );
                            for t in nearby.into_iter().take(24) {
                                if self.last_target.has_active_target()
                                    && t.handle == self.last_target.handle
                                {
                                    continue;
                                }
                                self.compass_hostile_blips.push(CompassBlip {
                                    world_pos: t.pos,
                                    kind: CompassBlipKind::HostileEnemy,
                                    is_boss: false,
                                });
                            }
                        }
                        self.compass_blips.clear();
                        self.compass_blips
                            .extend_from_slice(&self.compass_hostile_blips);
                        for ally in &self.desktop_snap.allies {
                            if ally.is_alive {
                                self.compass_blips.push(CompassBlip {
                                    world_pos: ally.world_pos,
                                    kind: CompassBlipKind::PartyAlly,
                                    is_boss: false,
                                });
                            }
                        }
                        if self.last_target.has_active_target() {
                            self.compass_blips.push(CompassBlip {
                                world_pos: self.last_target.world_pos,
                                kind: CompassBlipKind::ActiveTarget,
                                is_boss: self.last_target.is_boss,
                            });
                        }
                    } else {
                        self.compass_blips.clear();
                    }
                } else {
                    self.combat_events.reset_live_tracking();
                    self.flying_text.clear();
                    self.param_bar_state.reset();
                    self.desktop_panels.close_all();
                    self.compass_hostile_blips.clear();
                    self.compass_blips.clear();
                    self.recent_dealt_non_dot_damage = 0;
                }
            } else {
                self.companion_bridge.clear_runtime(&mut self.avfx_player);
                self.avfx_player.clear_all();
                if let Some(ref engine) = self.audio_engine {
                    self.audio_scheduler.clear(engine);
                }
                self.combat_engine.clear();
                self.combat_events.reset_live_tracking();
                combat_pacing::disarm_runtime();
                damage_bridge::clear_player_heals();
                self.limit_break.reset();
                self.recent_dealt_non_dot_damage = 0;
                self.flying_text.clear();
                self.param_bar_state.reset();
                self.desktop_panels.close_all();
                self.compass_hostile_blips.clear();
                self.compass_blips.clear();
                self.prev_logged_rl = 0;
                self.registry.on_world_exit_all();
                dummy::clear_on_world_exit();
                self.last_scanned_targets = 0;
            }

            let world_visible = game_state::compute_overlay_visible(
                visible_now,
                self.hide_in_menu,
                self.last_game.menu_open,
                self.last_game.loading_or_cutscene,
            );
            self.should_draw_hud = world_visible;
            let show_axes = job_active && self.show_skeleton_axes.load(Ordering::Acquire);
            let show_ring = job_active && self.enable_3d_ring;

            if let (true, Some(cam)) = (world_visible, self.last_game.camera) {
                let (vp, ray_basis) = game_state::build_view_proj_and_ray_basis(
                    &cam,
                    self.flip_x,
                    self.infinite_reverse_z,
                );
                let cur_screen =
                    game_state::project_world_to_screen(&vp, self.last_game.player_pos, w, h);

                if let (Some(prev_s), Some(cur_s), Some(prev_f)) =
                    (self.last_root_screen, cur_screen, self.last_cam_fwd)
                {
                    let yaw_delta = prev_f.dot(cam.forward).clamp(-1.0, 1.0).acos();
                    if yaw_delta > 0.02 {
                        let dx = cur_s[0] - prev_s[0];
                        let dy = cur_s[1] - prev_s[1];
                        let dist_px = (dx * dx + dy * dy).sqrt();
                        self.flick_px_last = dist_px;
                        if dist_px > self.flick_px_peak {
                            self.flick_px_peak = dist_px;
                        }
                    }
                }
                self.last_root_screen = cur_screen;
                self.last_cam_fwd = Some(cam.forward);

                let active_teles = if job_active {
                    self.telegraph_probe.active_telegraphs()
                } else {
                    &[]
                };
                if self.last_target.has_active_target()
                    && active_teles.iter().any(|t| t.handle == self.last_target.handle)
                {
                    self.last_target.in_combat = true;
                }
                let primary_visible_tele = if self.enemy_aoe_enabled {
                    active_teles
                        .iter()
                        .find(|t| {
                            !t.rings.is_empty()
                                && (!self.enemy_aoe_target_only
                                    || (self.last_target.has_active_target()
                                        && t.handle == self.last_target.handle))
                        })
                        .map(|t| t.ring)
                } else {
                    None
                };
                let flat_telegraph_fallback = if self.depth_occlusion {
                    None
                } else {
                    primary_visible_tele
                };
                let target_ring_draw = if job_active
                    && self.enable_target_ring
                    && self.last_target.has_active_target()
                {
                    Some(TargetRingDraw {
                        center: self.last_target.world_pos,
                        forward: self.last_target.forward,
                        radius: self.last_target.ring_radius,
                        positional: self.last_target.positional,
                        show_positional_sectors: self.show_positional_sectors,
                        is_hard_locked: self.last_target.is_hard_locked(),
                        is_boss: self.last_target.is_boss,
                        in_combat: self.last_target.in_combat,
                        is_friendly: false,
                        time_secs: self.hud_time_secs,
                    })
                } else {
                    None
                };
                let friendly_target_ring_draw = self.build_friendly_target_ring(job_active);
                // Prefer 100% authentic CN FFXIV SqPack Reverse-Z terrain-projected decals (`ui_tgl001a_o` +
                // `ui_tgl001b_o`) when depth occlusion & SqPack assets are ready; flat ring stays fallback-only.
                let use_authentic_decal_ring =
                    self.depth_occlusion && self.target_ring_assets.is_some();
                let flat_target_ring_fallback = if use_authentic_decal_ring {
                    None
                } else {
                    target_ring_draw
                };
                let flat_friendly_ring_fallback = if use_authentic_decal_ring {
                    None
                } else {
                    friendly_target_ring_draw
                };
                ring_pass::set_frame_params(RingFrameParams {
                    enabled: show_ring,
                    depth_occlusion: self.depth_occlusion,
                    show_root_cross: show_ring && self.show_root_cross,
                    show_skeleton_axes: show_axes,
                    show_weapon_blade_spine: self.registry.active_job() != JobId::Scholar,
                    skeleton: self.last_skeleton,
                    target_ring: flat_target_ring_fallback,
                    friendly_target_ring: flat_friendly_ring_fallback,
                    enemy_telegraph: flat_telegraph_fallback,
                    view_proj: vp,
                    player_pos: self.last_game.player_pos,
                    radius: 1.5,
                    flash_intensity: self.flash_intensity,
                    depth_bias: self.depth_bias,
                    frame_index: self.frame_counter,
                });

                // Even while dormant, allow fading-out AVFX from `on_deactivate` to finish cleanly.
                let mut sub = if self.enable_avfx {
                    if let Some(ref store) = self.avfx_store {
                        let cam_right = if self.flip_x { -cam.right } else { cam.right };
                        self.avfx_player.set_decal_debug(self.decal_debug);
                        let mut s = self.avfx_player.build_frame_submission(
                            store,
                            true,
                            self.depth_occlusion,
                            vp,
                            cam_right,
                            cam.up,
                            self.last_game.player_pos,
                            player_fwd,
                            self.depth_bias,
                            self.frame_counter,
                        );
                        s.ray_basis = Some(ray_basis);
                        s
                    } else {
                        avfx_renderer::AvfxFrameSubmission::default()
                    }
                } else {
                    avfx_renderer::AvfxFrameSubmission::default()
                };

                let ensure_decal_sub_ready = |sub: &mut avfx_renderer::AvfxFrameSubmission| {
                    if !sub.enabled {
                        let torso = self
                            .last_skeleton
                            .anchor(BpidAnchorKind::TorsoCenter)
                            .position;
                        sub.enabled = true;
                        sub.depth_occlusion = true;
                        sub.view_proj = vp;
                        sub.ray_basis = Some(ray_basis);
                        sub.player_pos = self.last_game.player_pos.to_array();
                        sub.player_torso_pos = torso.to_array();
                        sub.depth_bias = self.depth_bias;
                        sub.frame_index = self.frame_counter;
                    }
                };

                if ground_input_available {
                    if let Some(decal) = self.ground_target_preview().and_then(ground_aim::preview_decal) {
                        ensure_decal_sub_ready(&mut sub);
                        sub.decals.push(decal);
                    }
                }

                if use_authentic_decal_ring {
                    if let (Some(tr_assets), Some(tr_draw)) =
                        (self.target_ring_assets.as_ref(), target_ring_draw.as_ref())
                    {
                        ensure_decal_sub_ready(&mut sub);
                        if sub.target_capsule.is_none() {
                            let tp = tr_draw.center;
                            // Exclude target's legs/body above +0.10m while staying cleanly inside the outer ring.
                            let body_rad = (tr_draw.radius * 0.48).clamp(0.40, 1.35);
                            sub.target_capsule = Some([tp.x, tp.y, tp.z, body_rad]);
                        }
                        if sub.target_exclusion.is_none() {
                            if let Some(live_tgt_tele) = active_teles
                                .iter()
                                .find(|t| t.handle == self.last_target.handle)
                            {
                                sub.target_exclusion = Some(live_tgt_tele.ring.exclusion);
                            }
                        }
                        avfx_renderer::AvfxDecalDraw::append_authentic_target_ring(
                            &mut sub.decals,
                            tr_assets,
                            tr_draw,
                        );
                    }
                    if let (Some(tr_assets), Some(ally_ring)) =
                        (self.target_ring_assets.as_ref(), friendly_target_ring_draw.as_ref())
                    {
                        ensure_decal_sub_ready(&mut sub);
                        if sub.target_capsule.is_none() {
                            let ap = ally_ring.center;
                            let body_rad = (ally_ring.radius * 0.48).clamp(0.35, 1.10);
                            sub.target_capsule = Some([ap.x, ap.y, ap.z, body_rad]);
                        }
                        avfx_renderer::AvfxDecalDraw::append_authentic_target_ring(
                            &mut sub.decals,
                            tr_assets,
                            ally_ring,
                        );
                    }
                }

                let mut diag_sub = EnemyHitboxDiagSubmission::default();
                if self.depth_occlusion && self.enemy_aoe_enabled {
                    for tele in active_teles {
                        if self.enemy_aoe_target_only
                            && !(self.last_target.has_active_target()
                                && tele.handle == self.last_target.handle)
                        {
                            continue;
                        }
                        ensure_decal_sub_ready(&mut sub);
                        for ring in &tele.rings {
                            if sub.decals.len() < avfx_renderer::MAX_AVFX_DECALS {
                                sub.decals.push(
                                    avfx_renderer::AvfxDecalDraw::authentic_enemy_telegraph(
                                        ring,
                                        self.omen_assets.as_ref(),
                                        self.hud_time_secs,
                                    ),
                                );
                            }
                        }
                        if self.enemy_hitbox_diag_enabled {
                            let is_hit = tele.phase == TelegraphPhase::ActiveHit;
                            let gy = tele.ring.exclusion.root_pos.y;
                            for c in &tele.live_hit_capsules {
                                diag_sub.capsules.push(EnemyHitboxDiagCapsule {
                                    p1: c.p1,
                                    p2: c.p2,
                                    radius: c.radius,
                                    ground_y: gy,
                                    is_active_hit: is_hit,
                                });
                            }
                            for &(orig, end, rad) in &tele.live_bullet_rays {
                                diag_sub.rays.push(EnemyHitboxDiagRay {
                                    origin: orig,
                                    end,
                                    radius: rad,
                                    ground_y: gy,
                                    is_active_hit: is_hit,
                                });
                            }
                        }
                    }
                }
                let diag_active = !diag_sub.is_empty();
                ring_pass::set_hitbox_diag_submission(diag_sub);

                let avfx_has_work = sub.enabled
                    && (!sub.batches.is_empty()
                        || !sub.decals.is_empty()
                        || !sub.pending_textures.is_empty());
                if avfx_has_work {
                    avfx_renderer::set_frame_submission(sub);
                } else {
                    avfx_renderer::set_frame_submission(Default::default());
                }

                self.should_draw_3d = show_ring
                    || show_axes
                    || diag_active
                    || flat_target_ring_fallback.is_some()
                    || flat_telegraph_fallback.is_some()
                    || avfx_has_work
                    || companion_has_work;
            } else {
                ring_pass::set_frame_params(RingFrameParams {
                    enabled: false,
                    show_skeleton_axes: false,
                    ..Default::default()
                });
                ring_pass::set_hitbox_diag_submission(EnemyHitboxDiagSubmission::default());
                companion_3d::renderer::set_frame_submission(Default::default());
                avfx_renderer::set_frame_submission(Default::default());
                self.should_draw_3d = false;
            }

            if self.frame_counter % 300 == 0 {
                let astat = self.avfx_player.stats();
                let rstat = avfx_renderer::last_render_stats();
                let ab = anim_bridge::diagnostics();
                let db = damage_bridge::diagnostics();
                let ad = self
                    .audio_engine
                    .as_ref()
                    .map(WasapiAudioEngine::diagnostics)
                    .unwrap_or_else(AudioDiagnostics::default);
                let (bgm_state, bgm_row, bgm_lease) = self
                    .bgm_director
                    .as_ref()
                    .map(BgmDirector::telemetry)
                    .unwrap_or_default();
                let sk = &self.last_skeleton;
                let ws = &self.last_weapon;
                let tp = self.telegraph_probe.stats();
                let cd = camera::diagnostics();
                let (af_req, af_cancel) = anim_bridge::auto_face_diagnostics();
                let job_summary = self
                    .registry
                    .active_plugin()
                    .map(|p| p.telemetry_summary())
                    .unwrap_or_else(|| "dormant".to_string());
                let any_assets_loaded = self
                    .registry
                    .all_plugins()
                    .iter()
                    .any(|p| p.assets_loaded());
                let (ev_dealt, ev_taken, ev_heals) = self.combat_events.counts();
                logging::log_info(&format!(
                    "Telemetry f={} fps={:.1} hook_cpu_p95={:.4}ms gpu_3d_avfx_p95={:.4}ms gpu_samples={} depth={}({}x{}) in_world={} menu={} mode={:?} job={:?}(sw={} loaded={} hud_uploads={}) hud_hover={} job_state({}) skel(bones={}/{} dmy={} hits={}/9 fb={}) anim(req={} start={} rc={} to={} tl_sync={} af={}/{}) combat(hits={} rc={} ar={:.0}) dmg(app={} kills={} last={}) avfx(eff={} ptcl={} decals={} casts={} tex={} uploads={}) audio(ok={} scd_cached={} decodes={} voices={} played={} debounced={} roll_fades={} underruns={}) bgm(st={:?} row={} lease={} popup={}) wep(id={} type={} 2h={} pred={:?} tr={}) telegraph(on={} foes={} act={} p95={:.2}us max={:.2}us cache={} tae_hit={} atk={} bul={} miss={} seen={}) tgt(src={:?} pos={:?} r={:.2}m clicks={} tabs={}) cam(on={} des={:.2}x app={:.2}x st={} rows={} w={}) events(d={} t={} h={} fly={} chat={})",
                    self.frame_counter,
                    self.last_metrics.fps,
                    self.last_metrics.hook_cpu_p95_ms,
                    self.last_metrics.gpu_pass_p95_ms,
                    self.last_metrics.gpu_samples,
                    self.last_depth.locked,
                    self.last_depth.width,
                    self.last_depth.height,
                    self.last_game.in_world,
                    self.last_game.menu_open,
                    self.input_ctrl.mode(),
                    self.registry.active_job(),
                    self.registry.switch_count(),
                    any_assets_loaded,
                    self.registry.total_hud_uploads(),
                    self.last_hud_hovered,
                    job_summary,
                    sk.body_bone_count,
                    sk.weapon_bone_count,
                    sk.body_dmy_group_count,
                    sk.live_anchor_hits,
                    sk.fallback_count,
                    ab.requests,
                    ab.started_count,
                    ab.roll_cancel_count,
                    ab.timeout_count,
                    astat.timeline_sync_hits,
                    af_req,
                    af_cancel,
                    self.combat_engine.total_hits_emitted(),
                    self.combat_engine.total_roll_cancelled_casts(),
                    self.last_baseline_ar,
                    db.total_applied,
                    db.total_kills,
                    db.last_final_damage,
                    astat.active_effects,
                    astat.active_particles,
                    rstat.last_decal_draws,
                    astat.total_casts,
                    rstat.tex_cache.cached_textures,
                    rstat.tex_cache.total_uploads,
                    ad.backend_ok,
                    ad.scd_cached,
                    ad.scd_decodes,
                    ad.active_voices,
                    ad.total_played,
                    ad.debounced_clips,
                    ad.roll_fades,
                    ad.underruns,
                    bgm_state,
                    bgm_row,
                    bgm_lease,
                    self.last_game.has_popup_menu,
                    ws.raw_weapon_id,
                    ws.wep_type,
                    ws.is_two_handed,
                    ws.predicted_job,
                    ws.transition_count,
                    tp.enabled,
                    tp.enemies_scanned,
                    tp.active_telegraphs,
                    tp.scan_p95_us,
                    tp.scan_max_us,
                    tp.tae_cache_size,
                    tp.tae_track_hits,
                    tp.param_atk_hits,
                    tp.param_bullet_hits,
                    tp.param_misses,
                    tp.total_telegraphs_seen,
                    self.last_target.source,
                    self.last_target.positional,
                    self.last_target.ring_radius,
                    self.last_click_picks,
                    self.last_tab_cycles,
                    self.camera_zoom.enabled,
                    self.camera_zoom.desired_mult(),
                    cd.last_applied_mult,
                    self.camera_zoom.last_reason().label(),
                    cd.tracked_rows,
                    cd.apply_writes,
                    ev_dealt,
                    ev_taken,
                    ev_heals,
                    self.flying_text.active_count(),
                    self.chat_log.len(),
                ));
            }
        }));
        if let Err(e) = result {
            if let Some(director) = &mut self.bgm_director {
                director.suspend();
            }
            trip_fault("ImguiRenderLoop::before_render", e);
        }
    }

    fn render(&mut self, ui: &mut Ui) {
        if !self.is_visible() || !self.should_draw_hud {
            self.last_hud_hovered = false;
            d3d12_hooks::disarm_3d_pass();
            return;
        }
        let result = panic::catch_unwind(AssertUnwindSafe(|| {
            let [w, h] = ui.io().display_size;
            let mut ui_clicks: Vec<(ActionSource, HotbarClick)> = Vec::new();
            let mut toggle_mode = false;
            let mut toggle_debug = false;
            let mut skill_move_changed = false;
            let mut any_hud_hovered = false;
            let editor_open = self.keybind_window_open.load(Ordering::Acquire);
            let mut hotbar_move = None;
            let mut edited_profile = None;

            let mode = self.input_ctrl.mode();
            let show_debug = self.show_debug_verifier.load(Ordering::Acquire);
            let hud_layout = HudLayout::compute_with_options(
                w,
                h,
                self.chat_log_cfg.height_scale,
                self.hud_desktop_scale,
            );
            let job_active = self.registry.is_active();
            hotbar::set_quick_item_ref_overrides(
                self.quick_item_ref_slots,
                job_active && self.desktop_panels.is_dragging(),
            );

            // 1. Render active job HUD + authentic `.uld` active-target castbar + W06c FlyingText & ChatLog
            // ONLY when a job is active (100% zero residue in VanillaFallback!).
            if job_active {
                // 1a. Render click-through world-projected authentic CN FFXIV FlyingText (`Jupiter_90`/`Jupiter_46`)
                // using the SAME single static `PackedHudAtlas` (`hud_uploads == 1`).
                let shared_atlas = self
                    .registry
                    .active_plugin()
                    .and_then(|p| p.shared_hud_atlas());
                flying_text::render_flying_texts(
                    ui,
                    &self.flying_text,
                    shared_atlas,
                    self.cjk_hd_font.0,
                    self.last_view_proj,
                    &hud_layout,
                    &self.flying_text_cfg,
                );
                // Strictly bind top enemy castbar to the currently active target (`HardLock` or `SoftSelect`):
                // untargeted mobs NEVER pop up a top castbar, while ground Omen AOE decals still warn.
                // Uses authentic `TargetInfoCastBar.uld` Amber/Red frames from the single static `PackedHudAtlas` (`hud_uploads == 1`).
                let active_target_cast = if self.enemy_castbar_enabled && self.last_target.has_active_target() {
                    self.telegraph_probe
                        .telegraph_for_handle(self.last_target.handle)
                        .map(|tele| TargetCastBarView {
                            display_name: tele.display_name.clone(),
                            action_label: tele.action_label.clone(),
                            danger: tele.danger,
                            elapsed: tele.anim_time.min(tele.window_start),
                            duration: tele.window_start.max(0.05),
                            progress: tele.progress,
                            is_active_hit: tele.phase == TelegraphPhase::ActiveHit,
                            radius_m: tele.ring.radius,
                            source_label: tele.source_kind.label(),
                        })
                } else {
                    None
                };

                let target_overhead_screen = if self.enable_target_ring
                    && self.last_target.has_active_target()
                {
                    self.last_view_proj.and_then(|vp| {
                        let head_y = (self.last_target.capsule_height + 0.34).clamp(1.15, 16.0);
                        let bob = 0.07 * (self.hud_time_secs * 4.2).sin();
                        let head_world =
                            self.last_target.world_pos + Vec3::Y * (head_y + bob);
                        game_state::project_world_to_screen(&vp, head_world, w, h)
                    })
                } else {
                    None
                };

                let mut rctx = JobRenderContext {
                    layout: &hud_layout,
                    hotbar_profile: &self.hotbar_profile,
                    hotbar_move: &mut hotbar_move,
                    hotbar_editor_open: editor_open,
                    target: &self.last_target,
                    target_overhead_screen,
                    active_target_cast,
                    target_hp_trail_fraction: self.last_target_trail_frac,
                    show_target_positional_badge: self.show_target_positional_badge,
                    limit_break: self.limit_break.snapshot(),
                    mode,
                    show_debug,
                    time_secs: self.hud_time_secs,
                    any_hud_hovered: &mut any_hud_hovered,
                    toggle_mode: &mut toggle_mode,
                    toggle_debug: &mut toggle_debug,
                };
                if let Some(plugin) = self.registry.active_plugin_mut() {
                    ui_clicks.extend(plugin.render_hud(ui, &mut rctx));
                }

                // 1b. Render authentic 1:1 `.uld` top-left Limit Break gauge (`LimitBreak.uld`) &
                //     bottom-left FFXIV Combat ChatLog using the SAME single static atlas (`hud_uploads == 1`).
                let mut play_party_select_se = false;
                if let Some((tex_id, atlas)) = self
                    .registry
                    .active_plugin()
                    .and_then(|p| p.shared_hud_atlas())
                {
                    if self.enable_target_ring {
                        if let (Some(vp), Some(ally)) =
                            (self.last_view_proj, self.selected_living_ally())
                        {
                            let head_y = (ally.hit_height + 0.34).clamp(1.15, 16.0);
                            let bob = 0.07 * (self.hud_time_secs * 4.2).sin();
                            let head_world = ally.world_pos + Vec3::Y * (head_y + bob);
                            let ally_screen =
                                game_state::project_world_to_screen(&vp, head_world, w, h);
                            target_bar::render_friendly_overhead_cursor(
                                ui,
                                tex_id,
                                atlas,
                                ally_screen,
                                ally.distance_m,
                                &hud_layout,
                            );
                        }
                    }
                    if !self.last_target.has_active_target() {
                        let roster = crate::combat::party::party_snapshot();
                        if let Some(friendly_bar) = target_bar::build_friendly_target_bar_data(
                            party_list::selected_party_member(&self.desktop_snap.allies),
                            &self.desktop_snap,
                            &roster,
                        ) {
                            target_bar::render_friendly_target_bar(
                                ui,
                                tex_id,
                                atlas,
                                &friendly_bar,
                                &hud_layout,
                                self.hud_time_secs,
                            );
                        }
                    }
                    limit_break_bar::render_limit_break_bar(
                        ui,
                        tex_id,
                        atlas,
                        self.cjk_hd_font.0,
                        self.limit_break.snapshot(),
                        &hud_layout,
                        self.hud_time_secs,
                    );
                    if chat_log::render_chat_log(
                        ui,
                        tex_id,
                        atlas,
                        self.cjk_hd_font.0,
                        &mut self.chat_log,
                        &hud_layout,
                        mode,
                        &self.chat_log_cfg,
                    ) {
                        any_hud_hovered = true;
                    }

                    // 1b-W08a. Cross-job FFXIV Desktop Immersion HUD Pack (HP/MP/SP Parameter Bar,
                    //          Top-Left PartyList beneath LB, Top-Right NaviMap Compass, Bottom-Right
                    //          MainCommand Micro-Menu & Strictly Read-Only Character / Inventory).
                    let active_mp_override = self
                        .registry
                        .active_plugin()
                        .and_then(|p| p.job_mp_override());
                    if self.player_param_bar_enabled
                        && player_param_bar::render_player_param_bar(
                            ui,
                            tex_id,
                            atlas,
                            self.cjk_hd_font.0,
                            &self.desktop_snap,
                            active_mp_override,
                            &self.param_bar_state,
                            &hud_layout,
                            mode,
                            self.hud_time_secs,
                        )
                    {
                        any_hud_hovered = true;
                    }
                    let prev_party_sel =
                        party_list::selected_party_member(&self.desktop_snap.allies);
                    if self.party_list_enabled
                        && party_list::render_party_list(
                            ui,
                            tex_id,
                            atlas,
                            self.cjk_hd_font.0,
                            self.registry.active_job(),
                            &self.desktop_snap,
                            &hud_layout,
                            if self.input_ctrl.is_rmb_dragging() { ControlMode::Souls } else { mode },
                        )
                    {
                        any_hud_hovered = true;
                    }
                    let next_party_sel =
                        party_list::selected_party_member(&self.desktop_snap.allies);
                    if next_party_sel.is_some() && next_party_sel != prev_party_sel {
                        play_party_select_se = true;
                    }
                    if self.compass_enabled {
                        if let Some(cam) = self.last_game.camera {
                            let cam_right = if self.flip_x { -cam.right } else { cam.right };
                            let fwd_sign = if cam.player_fwd_dot < -0.05 { -1.0 } else { 1.0 };
                            let cam_fwd = cam.forward * fwd_sign;
                            let compass_out = compass::render_compass(
                                ui,
                                tex_id,
                                atlas,
                                self.cjk_hd_font.0,
                                self.last_game.player_pos,
                                self.current_player_forward(),
                                cam_right,
                                cam_fwd,
                                &self.compass_blips,
                                self.compass_radius_m,
                                self.compass_north_locked,
                                &hud_layout,
                                mode,
                                self.hud_time_secs,
                            );
                            if compass_out.hovered {
                                any_hud_hovered = true;
                            }
                            if compass_out.zoom_delta_m.abs() > 0.01 {
                                self.compass_radius_m = (self.compass_radius_m
                                    + compass_out.zoom_delta_m)
                                    .clamp(COMPASS_RADIUS_MIN_M, COMPASS_RADIUS_MAX_M);
                                self.combat_prefs_dirty = true;
                            }
                            if compass_out.toggle_north_lock {
                                self.compass_north_locked = !self.compass_north_locked;
                            }
                        }
                    }

                    let panel_out = desktop_panels::render_desktop_panels(
                        ui,
                        tex_id,
                        atlas,
                        self.cjk_hd_font.0,
                        self.registry.active_job(),
                        &self.desktop_snap,
                        &mut self.desktop_panels,
                        self.quick_item_ref_slots,
                        self.micro_menu_enabled,
                        editor_open,
                        &hud_layout,
                        mode,
                    );
                    if panel_out.any_hud_hovered {
                        any_hud_hovered = true;
                    }
                    if panel_out.toggle_keybinds_clicked && !self.last_game.menu_open {
                        self.toggle_keybind_editor();
                    }
                    if let Some((slot_idx, pid)) = panel_out.bind_quick_ref {
                        if slot_idx < QUICK_BAR_REF_SLOT_COUNT {
                            self.quick_item_ref_slots[slot_idx] = pid;
                            self.combat_prefs_dirty = true;
                        }
                    }
                    if let Some(slot_idx) = panel_out.clear_quick_ref {
                        if slot_idx < QUICK_BAR_REF_SLOT_COUNT {
                            self.quick_item_ref_slots[slot_idx] = 0;
                            self.combat_prefs_dirty = true;
                        }
                    }
                    if let Some(er_slot) = panel_out.trigger_quick_slot {
                        ui_clicks.push((
                            ActionSource::MmoHotbar,
                            HotbarClick::NativeQuickItemSlot(er_slot),
                        ));
                    }
                    if !panel_out.system_log_notices.is_empty() {
                        let hm = local_wall_hm();
                        for msg in panel_out.system_log_notices {
                            self.chat_log.push_system_message(
                                hm,
                                ChatLineCategory::SystemNotice,
                                msg,
                            );
                        }
                    }
                    if editor_open && self.keybind_window_open.load(Ordering::Acquire) {
                        let mut next = self.hotbar_profile.clone();
                        for input in self.recorded_keys.drain() {
                            self.keybind_editor.record(&mut next, input);
                        }
                        let mut drk_ui = desktop_panels::DarkKnightAppearanceUi {
                            chaos_attire: self.darkknight_chaos_attire,
                            show_helmet: self.darkknight_show_helmet,
                        };
                        let prev_drk_ui = drk_ui;
                        let closed = desktop_panels::render_keybind_editor(
                            ui, tex_id, atlas, &hud_layout, &self.hotbar_catalog,
                            &mut next, &mut self.keybind_editor, &mut hotbar_move,
                            self.registry.active_plugin(), &mut drk_ui,
                        );
                        if drk_ui != prev_drk_ui {
                            self.darkknight_chaos_attire = drk_ui.chaos_attire;
                            self.darkknight_show_helmet = drk_ui.show_helmet;
                            self.combat_prefs_dirty = true;
                            self.sync_darkknight_attire();
                        }
                        if closed {
                            self.close_keybind_editor();
                            self.keybind_editor = KeybindEditorState::default();
                        } else {
                            self.keybind_recording.store(self.keybind_editor.recording, Ordering::Release);
                        }
                        edited_profile = Some(next);
                    }
                }
                if play_party_select_se {
                    self.play_target_ui_sound(DEFAULT_TARGET_SELECT_SE_ID);
                }
            }

            any_hud_hovered |= self.render_dummy_meter(ui, &hud_layout, w);

            let needs_ffxiv_path = self.ffxiv_root.as_os_str().is_empty();
            let path_hint = "未找到最终幻想 XIV 客户端的 game/sqpack。请在启动器中选定最终幻想 XIV 安装目录，然后重新启动游戏。";
            if editor_open && !show_debug {
                let is_ffxiv_job = self.registry.is_active();
                if let Some(director) = &mut self.bgm_director {
                    ui.window("FFXIV 音乐 [F10]")
                        .position([16.0, 76.0], Condition::FirstUseEver)
                        .size([380.0, 255.0], Condition::FirstUseEver)
                        .build(|| {
                            any_hud_hovered |= ui.is_window_hovered();
                            if needs_ffxiv_path {
                                ui.text_wrapped(path_hint);
                                ui.separator();
                            }
                            director.render_controls(ui, is_ffxiv_job);
                        });
                }
            }

            // 2. Collapsible Telemetry & Verifier Panel (Ctrl+F10 in combat, F10 while dormant).
            if show_debug {
                let total_hud_uploads = self.registry.total_hud_uploads();
                let active_job = self.registry.active_job();
                let switch_count = self.registry.switch_count();
                let active_cache = self
                    .registry
                    .active_plugin()
                    .map(|p| p.cache_stats())
                    .unwrap_or_default();
                let plugin_cache_lines: Vec<String> = self
                    .registry
                    .all_plugins()
                    .iter()
                    .map(|p| {
                        let c = p.cache_stats();
                        format!(
                            "{}: loaded={} hud_uploads={} avfx={}/{} scd={}/{}",
                            p.name_cn(),
                            c.assets_loaded,
                            c.hud_uploads,
                            c.avfx_skills_loaded,
                            c.avfx_textures_decoded,
                            c.scd_clips_cached,
                            c.scd_decodes,
                        )
                    })
                    .collect();

                ui.window("ERA-FFXIV Core Telemetry & Verifier [Ctrl+F10]")
                    .position([16.0, 76.0], Condition::FirstUseEver)
                    .size([650.0, 580.0], Condition::FirstUseEver)
                    .build(|| {
                        if ui.is_window_hovered() {
                            any_hud_hovered = true;
                        }
                        if needs_ffxiv_path {
                            ui.text_wrapped(path_hint);
                            ui.separator();
                        }
                        if let Some(director) = &mut self.bgm_director {
                            director.render_controls(ui, active_job.is_active_job());
                        }
                        crate::demo_mode::render_controls(
                            ui,
                            &mut self.unlock_all_skills,
                            &mut self.sim_rl_override,
                            &mut self.last_build,
                        );
                        let hook_ok = self.last_metrics.hook_cpu_p95_ms < 0.5;
                        let gpu_ok = self.last_metrics.gpu_pass_p95_ms < 1.0;
                        ui.text(format!(
                            "FPS: {:.1} | Mode: {} [F9] | [F8] HUD | [F10] Keybinds",
                            self.last_metrics.fps,
                            mode.label()
                        ));
                        if active_job.is_active_job() {
                            ui.same_line();
                            if ui.small_button("切模式 [F9]") {
                                toggle_mode = true;
                            }
                        }
                        ui.same_line();
                        if ui.small_button("收起遥测") {
                            toggle_debug = true;
                        }
                        #[cfg(feature = "w09a-probe")]
                        if self.last_game.in_world && !self.last_game.loading_or_cutscene
                            && !self.last_game.menu_open
                        {
                            ui.text("W09a 动作直测 · 右手单持普通刺剑");
                            for (index, &(label, _, _, _)) in anim_bridge::W09A_PROBES.iter().enumerate() {
                                if index != 0 && index != 4 {
                                    ui.same_line();
                                }
                                if ui.small_button(label) {
                                    if let Err(message) = anim_bridge::request_w09a_probe(index) {
                                        logging::log_info(&format!("W09a probe rejected: {message}"));
                                    }
                                }
                            }
                        }
                        let rstat = avfx_renderer::last_render_stats();
                        let ad = self
                            .audio_engine
                            .as_ref()
                            .map(WasapiAudioEngine::diagnostics)
                            .unwrap_or_else(AudioDiagnostics::default);
                        ui.text_colored(
                            if hook_ok && gpu_ok {
                                [0.35, 1.0, 0.45, 1.0]
                            } else {
                                [1.0, 0.35, 0.35, 1.0]
                            },
                            format!(
                                "Hook CPU p95: {:.4}ms (<0.50) | 3D+AVFX GPU p95: {:.4}ms (<1.00) | HUD Uploads={} | AVFX Tex={}/{} | SCD Decodes={}",
                                self.last_metrics.hook_cpu_p95_ms,
                                self.last_metrics.gpu_pass_p95_ms,
                                total_hud_uploads,
                                rstat.tex_cache.cached_textures,
                                rstat.tex_cache.total_uploads,
                                ad.scd_decodes,
                            ),
                        );
                        ui.text_colored(
                            if active_job.is_active_job() {
                                [0.40, 0.92, 1.0, 1.0]
                            } else {
                                [0.85, 0.85, 0.85, 1.0]
                            },
                            format!(
                                "ActiveJob: {} | Switches={} | AssetsLoaded={} | DormantYield={}",
                                active_job.label(),
                                switch_count,
                                active_cache.assets_loaded,
                                self.input_ctrl.is_dormant_yielded(),
                            ),
                        );
                        for line in &plugin_cache_lines {
                            ui.text_disabled(format!("  JobCache | {line}"));
                        }
                        ui.separator();

                        // Cross-job 3-segment Limit Break gauge strip (`W07b`)
                        {
                            let lb_snap = self.limit_break.snapshot();
                            imgui::ProgressBar::new(
                                lb_snap.points as f32 / lb_snap.max_points.max(1) as f32,
                            )
                            .size([300.0, 18.0])
                            .overlay_text(format!(
                                "极限技 LB{} ({} / {}) | 已释放={}",
                                lb_snap.tier,
                                lb_snap.points,
                                lb_snap.max_points,
                                self.limit_break.total_consumed_casts(),
                            ))
                            .build(ui);
                            ui.same_line();
                            if ui.small_button("一键满 LB3##lb_fill3") {
                                self.limit_break.debug_fill_lb3();
                            }
                            ui.same_line();
                            if ui.small_button("LB1##lb_fill1") {
                                self.limit_break.debug_set_tier(1);
                            }
                            ui.same_line();
                            if ui.small_button("LB2##lb_fill2") {
                                self.limit_break.debug_set_tier(2);
                            }
                            ui.same_line();
                            if ui.small_button("清空 LB##lb_reset") {
                                self.limit_break.reset();
                            }
                            ui.separator();
                        }

                        // Cross-job read-only Elden Ring build & scaling snapshot (`W07c` Gate a + Gate b)
                        ui.text_colored(
                            if self.last_build.valid {
                                [0.80, 0.94, 1.0, 1.0]
                            } else {
                                [0.70, 0.72, 0.78, 1.0]
                            },
                            self.last_build.compact_summary_cn(),
                        );
                        if ui.checkbox(
                            "一键全解锁（满级完全体体验，自动记忆、不改存档）##w07c_unlock_all",
                            &mut self.unlock_all_skills,
                        ) {
                            self.last_build.unlock_all_skills = self.unlock_all_skills;
                            self.combat_prefs_dirty = true;
                        }
                        ui.same_line();
                        ui.text_colored(
                            [0.95, 0.86, 0.56, 1.0],
                            format!("[当前解锁模式: {}]", self.last_build.progression_mode_label_cn()),
                        );
                        ui.set_next_item_width(220.0);
                        let mut sim_rl_i32 = self.sim_rl_override as i32;
                        if ui.slider_config("模拟 RL 覆盖 (0=跟随真实RL, 纯内存)##w07c_sim_rl", 0, 120)
                            .build(&mut sim_rl_i32)
                        {
                            self.sim_rl_override = sim_rl_i32.clamp(0, 120) as u32;
                            self.last_build.sim_rl_override = self.sim_rl_override;
                        }
                        for (lbl, val) in [
                            ("跟随真实##srl0", 0u32),
                            ("RL1##srl1", 1),
                            ("RL45##srl45", 45),
                            ("RL80##srl80", 80),
                            ("RL120##srl120", 120),
                        ] {
                            ui.same_line();
                            if ui.small_button(lbl) {
                                self.sim_rl_override = val;
                                self.last_build.sim_rl_override = val;
                            }
                        }
                        ui.separator();

                        // Job-specific debug panel (only when active)
                        if self.registry.is_active() {
                            let mut dctx = JobDebugContext {
                                quick_items: &self.last_quick_bar,
                                build: &self.last_build,
                                last_scanned_targets: self.last_scanned_targets,
                                baseline_ar: self.last_baseline_ar,
                                avfx_player: &self.avfx_player,
                                combat_engine: &mut self.combat_engine,
                                limit_break: &mut self.limit_break,
                            };
                            if let Some(plugin) = self.registry.active_plugin_mut() {
                                ui_clicks.extend(plugin.render_debug_panel(ui, &mut dctx));
                            }
                            ui.separator();
                        } else {
                            ui.text_disabled("当前处于 VanillaFallback 休眠态：所有职业 HUD/热键/MMO 指针已让权，游戏为 100% 原版操控。");
                            ui.separator();
                        }

                        // Native Elden Ring Quick-Item & Flask Bridge strip
                        let qb = &self.last_quick_bar;
                        let bdiag = native_items::bridge_diagnostics();
                        ui.text(format!(
                            "原生道具桥 (CSTask={}) | HP: {}/{} | FP: {}/{} | 当前选中槽: #{} | 脉冲={}",
                            if bdiag.task_registered { "ON" } else { "OFF" },
                            qb.player_hp,
                            qb.player_max_hp,
                            qb.player_fp,
                            qb.player_max_fp,
                            qb.selected_slot,
                            bdiag.pulses
                        ));
                        let mut shown_any = false;
                        for slot in &qb.slots {
                            if slot.kind == QuickItemKind::Empty {
                                continue;
                            }
                            if shown_any {
                                ui.same_line();
                            }
                            shown_any = true;
                            let sel_mark = if slot.is_selected { "*" } else { "" };
                            let btn_text = format!(
                                "{sel_mark}{} x{} (#{} id:{})##qslot_{}",
                                slot.kind.label_cn(),
                                slot.quantity,
                                slot.slot_index,
                                slot.param_id,
                                slot.slot_index
                            );
                            let color = match slot.kind {
                                QuickItemKind::CrimsonFlask if slot.usable => [0.68, 0.16, 0.16, 0.95],
                                QuickItemKind::CeruleanFlask if slot.usable => [0.14, 0.34, 0.68, 0.95],
                                QuickItemKind::WondrousPhysick if slot.usable => [0.52, 0.42, 0.14, 0.95],
                                _ if slot.usable => [0.24, 0.32, 0.24, 0.95],
                                _ => [0.16, 0.16, 0.16, 0.65],
                            };
                            let _tok = ui.push_style_color(StyleColor::Button, color);
                            if ui.button(&btn_text) {
                                ui_clicks.push((
                                    ActionSource::MmoHotbar,
                                    HotbarClick::NativeQuickItemSlot(slot.slot_index),
                                ));
                            }
                        }
                        if !shown_any {
                            ui.text_disabled("快捷栏暂无可识别道具（请在法环装备栏装备圣杯瓶或道具）");
                        }
                        ui.text_disabled(format!("Bridge: {}", bdiag.last_message));
                        ui.separator();

                        // Shared Havok HKB Animation Bridge strip
                        let ab = anim_bridge::diagnostics();
                        let astat_ab = self.avfx_player.stats();
                        ui.text(format!(
                            "动作播控 (CSTask={} | HKB={} | Phase={}) | 实时 anim={} ({:.2}s/{:.2}s)",
                            if ab.task_registered { "ON" } else { "OFF" },
                            if ab.hkb_fns_ready { "OK" } else { "ERR" },
                            ab.phase.label(),
                            self.last_game.anim_id,
                            self.last_game.anim_time,
                            self.last_game.anim_length,
                        ));
                        ui.text(format!(
                            "统计: req={} start={} native_roll_cancel={} timeout={} | ActionTimeline 同步={} (last={}@{:.2}s)",
                            ab.requests,
                            ab.started_count,
                            ab.roll_cancel_count,
                            ab.timeout_count,
                            astat_ab.timeline_sync_hits,
                            astat_ab.last_synced_anim_id,
                            astat_ab.last_synced_anim_time,
                        ));
                        let mut ab_en = ab.enabled;
                        if ui.checkbox("启用动作播控 (HKB)##ab_en", &mut ab_en) {
                            anim_bridge::set_enabled(ab_en);
                        }
                        ui.same_line();
                        if ui.small_button("直发当前 HKB 探针事件##ab_fire") {
                            let _ = anim_bridge::request_play_selected_probe();
                        }
                        ui.text_disabled(format!("AnimBridge: {}", ab.last_message));
                        ui.separator();

                        // Shared Damage Bridge & Training Dummy [F7] strip
                        let db = damage_bridge::diagnostics();
                        ui.text(format!(
                            "伤害桥接 (CSTask={} | 序言={} | 启用={}) | applied={} skip={} kills={} last_dmg={}",
                            if db.task_registered { "ON" } else { "OFF" },
                            if db.fns_ready { "OK" } else { "ERR" },
                            if db.enabled { "ON" } else { "OFF" },
                            db.total_applied,
                            db.total_skipped,
                            db.total_kills,
                            db.last_final_damage,
                        ));
                        let mut db_en = db.enabled;
                        if ui.checkbox("启用原生伤害结算##db_en", &mut db_en) {
                            damage_bridge::set_enabled(db_en);
                        }
                        let td = dummy::diagnostics();
                        let dps = dummy::dps_snapshot();
                        ui.text(format!(
                            "木桩校准台 [F7]: {} | HP={}/{} | 韧性={:.1}/{:.1} | 实时={:.1} DPS (30s={:.1} / 破韧={})",
                            if td.active {
                                format!("{} c{:04}", td.display_name, td.npc_id.max(0))
                            } else {
                                "未激活".to_string()
                            },
                            td.hp,
                            td.max_hp,
                            td.toughness,
                            td.toughness_max,
                            dps.live_dps,
                            dps.window_30s_dps,
                            dps.stance_break_count,
                        ));
                        ui.text_disabled(&td.last_message);
                        if ui.small_button("创建东方木人 / 锁定转木桩 [F7]##td_make") {
                            let hard_lock_h = if self.last_target.is_hard_locked() {
                                self.last_target.handle
                            } else {
                                TargetHandleKey::EMPTY
                            };
                            dummy::request_make_dummy(
                                hard_lock_h,
                                self.last_game.player_pos,
                                self.current_player_forward(),
                            );
                        }
                        ui.same_line();
                        if ui.small_button("回满木桩血量##td_refill") {
                            dummy::request_refill_dummy();
                        }
                        ui.same_line();
                        if ui.small_button("解除木桩##td_rel") {
                            self.vanilla_compare_pause = false;
                            dummy::request_release_dummy();
                        }
                        ui.same_line();
                        if ui.small_button("重置DPS##td_dps_rst") {
                            dummy::reset_dps_meter();
                        }
                        if !job_active {
                            ui.same_line();
                            if ui.small_button("存为原版基线##td_dps_base") {
                                dummy::save_current_as_vanilla_baseline();
                            }
                        }
                        let mut td_auto = td.auto_refill;
                        if ui.checkbox("低血自动回满##td_auto", &mut td_auto) {
                            dummy::set_auto_refill(td_auto);
                        }
                        ui.same_line();
                        if ui.checkbox(
                            "原版对照模式（挂起职业测原版 DPS）##td_van_cmp",
                            &mut self.vanilla_compare_pause,
                        ) {
                            dummy::reset_dps_meter();
                        }
                        if let Some(base) = dps.vanilla_baseline_dps {
                            ui.same_line();
                            if ui.small_button(format!("清除基线({base:.0})##td_clr_base")) {
                                dummy::clear_vanilla_baseline();
                            }
                        }
                        ui.separator();

                        // Shared WASAPI .scd Audio strip
                        ui.text_colored(
                            if ad.backend_ok && ad.underruns == 0 {
                                [0.45, 0.95, 0.70, 1.0]
                            } else {
                                [1.0, 0.75, 0.35, 1.0]
                            },
                            format!(
                                ".scd 原版音效 | WASAPI={} ({}Hz {}ch) | scd_cached={} (decodes={}) | voices={} | played={} | debounced={} | roll_fades={} | underruns={}",
                                if ad.backend_ok { "OK" } else { "OFF" },
                                ad.device_sample_rate,
                                ad.device_channels,
                                ad.scd_cached,
                                ad.scd_decodes,
                                ad.active_voices,
                                ad.total_played,
                                ad.debounced_clips,
                                ad.roll_fades,
                                ad.underruns,
                            ),
                        );
                        let mut vol_pct = (self.audio_master_volume * 100.0).round();
                        ui.set_next_item_width(210.0);
                        if ui
                            .slider_config("主音量 (%)##w04a_vol", 0.0, 100.0)
                            .display_format("%.0f%%")
                            .build(&mut vol_pct)
                        {
                            self.audio_master_volume = (vol_pct / 100.0).clamp(0.0, 1.0);
                            if let Some(ref engine) = self.audio_engine {
                                engine.set_master_volume(self.audio_master_volume);
                            }
                            self.audio_prefs_dirty = true;
                        }
                        ui.same_line();
                        if ui.checkbox("静音##w04a_mute", &mut self.audio_user_muted) {
                            if let Some(ref engine) = self.audio_engine {
                                engine.set_mute_state(
                                    self.audio_user_muted,
                                    !self.is_visible(),
                                    self.last_game.menu_open || self.last_game.loading_or_cutscene,
                                );
                            }
                            self.audio_prefs_dirty = true;
                        }
                        if ui.checkbox("量谱提示音##w05b_ui_cue", &mut self.audio_ui_cue_enabled) {
                            if let Some(ref engine) = self.audio_engine {
                                engine.set_ui_cue_settings(
                                    self.audio_ui_cue_enabled,
                                    self.audio_ui_cue_volume,
                                );
                            }
                            self.audio_prefs_dirty = true;
                        }
                        ui.same_line();
                        let mut ui_vol_pct = (self.audio_ui_cue_volume * 100.0).round();
                        ui.set_next_item_width(180.0);
                        if ui
                            .slider_config("提示音倍率 (%)##w05b_ui_vol", 0.0, 100.0)
                            .display_format("%.0f%%")
                            .build(&mut ui_vol_pct)
                        {
                            self.audio_ui_cue_volume = (ui_vol_pct / 100.0).clamp(0.0, 1.0);
                            if let Some(ref engine) = self.audio_engine {
                                engine.set_ui_cue_settings(
                                    self.audio_ui_cue_enabled,
                                    self.audio_ui_cue_volume,
                                );
                            }
                            self.audio_prefs_dirty = true;
                        }
                        if self.audio_prefs_dirty
                            && !ui.is_mouse_down(imgui::MouseButton::Left)
                        {
                            self.audio_prefs_dirty = false;
                            if let Some(director) = &mut self.bgm_director {
                                director.prefs.master_volume = self.audio_master_volume;
                                director.prefs.user_muted = self.audio_user_muted;
                                director.prefs.ui_cue_enabled = self.audio_ui_cue_enabled;
                                director.prefs.ui_cue_volume = self.audio_ui_cue_volume;
                            }
                        }
                        // Shared job-agnostic SE_UI.scd (CRI HCA 0x1A) auditioner for verifying exact UI/gauge Sound IDs (1..=80).
                        ui.text_disabled("SE_UI.scd 原版音库试听 (1..80):");
                        ui.same_line();
                        if ui.small_button("-##seui_dec") && self.se_ui_audition_id > 1 {
                            self.se_ui_audition_id -= 1;
                        }
                        ui.same_line();
                        let mut id_i32 = self.se_ui_audition_id as i32;
                        ui.set_next_item_width(110.0);
                        if ui
                            .slider_config("##seui_id", 1, 80)
                            .display_format("ID %d")
                            .build(&mut id_i32)
                        {
                            self.se_ui_audition_id = id_i32.clamp(1, 80) as u32;
                        }
                        ui.same_line();
                        if ui.small_button("+##seui_inc") && self.se_ui_audition_id < 80 {
                            self.se_ui_audition_id += 1;
                        }
                        ui.same_line();
                        if ui.small_button("试听##seui_play") {
                            let sid = self.se_ui_audition_id;
                            match (self.audio_store.as_mut(), self.audio_engine.as_ref()) {
                                (Some(store), Some(engine)) => match store.ensure_ui_sound(SE_UI_SCD_PATH, sid) {
                                    Ok(clip) => {
                                        engine.update_cache_stats(
                                            store.cached_clip_count(),
                                            store.decode_count(),
                                        );
                                        self.se_ui_audition_status = format!(
                                            "SE_UI[{sid}] -> wave={} ({}, {:.2}s, peak={:.2})",
                                            clip.track_index,
                                            clip.source_codec.label(),
                                            clip.duration_sec(),
                                            clip.peak_abs()
                                        );
                                        self.audio_scheduler.play_ui_cue(clip, 1.0, engine);
                                    }
                                    Err(e) => {
                                        self.se_ui_audition_status = format!("SE_UI[{sid}] 无效/空槽: {e}");
                                    }
                                },
                                _ => {
                                    self.se_ui_audition_status = "音频引擎或 SqPack 未初始化".to_string();
                                }
                            }
                        }
                        if !self.se_ui_audition_status.is_empty() {
                            ui.text_disabled(&self.se_ui_audition_status);
                        }
                        if !active_cache.audio_status.is_empty() {
                            ui.text_disabled(format!("AudioStore: {}", active_cache.audio_status));
                        }
                        ui.separator();

                        // Main-Hand Weapon Hot-Detection strip
                        let ws = &self.last_weapon;
                        let wep_col = match ws.predicted_job {
                            PredictedJob::Samurai => [0.40, 0.92, 1.00, 1.0],
                            PredictedJob::RedMage => [0.95, 0.36, 0.48, 1.0],
                            PredictedJob::Scholar => [0.52, 0.85, 0.55, 1.0],
                            PredictedJob::DarkKnight => [0.80, 0.42, 0.68, 1.0],
                            PredictedJob::VanillaFallback => [0.85, 0.85, 0.85, 1.0],
                        };
                        ui.text_colored(
                            wep_col,
                            format!(
                                "主手武器热检测 | 武器类型: {} (wepType={}) | 槽位预测: {} -> 实际激活: {}",
                                ws.wep_type_label(),
                                ws.wep_type,
                                ws.predicted_job.label(),
                                active_job.label(),
                            ),
                        );
                        ui.text_disabled(format!(
                            "weapon_id={} (param={}) | slot={} | style={} (2H={}) | mounted={} | debounce={}/{} | wep_tr={} | frozen={}",
                            ws.raw_weapon_id,
                            ws.normalized_param_id,
                            ws.active_slot_label(),
                            ws.arm_style_label(),
                            ws.is_two_handed,
                            ws.is_mounted,
                            ws.debounce_frames,
                            ws.debounce_target,
                            ws.transition_count,
                            ws.frozen_during_loading,
                        ));
                        #[cfg(feature = "dev-weapon-grant")]
                        {
                            if ui.small_button(
                                "发放测试主武器并解除能力值需求 (Dev Only)##w04b_grant_weps",
                            ) {
                                weapon_detect::request_grant_w04b_test_weapons();
                            }
                            let gstat = weapon_detect::last_grant_status();
                            if !gstat.is_empty() {
                                ui.text_disabled(gstat);
                            }
                        }
                        ui.separator();

                        // W06a Target Ring / Positional / Click-Tab & Safe Camera Zoom strip
                        let cd = camera::diagnostics();
                        if self.last_target.has_active_target() {
                            ui.text_colored(
                                [0.98, 0.80, 0.48, 1.0],
                                format!(
                                    "当前目标 [{}] {} | {:.1}m | 圈径={:.2}m | 身位={} | 点选={} Tab={}",
                                    self.last_target.source.label_cn(),
                                    self.last_target.display_name,
                                    self.last_target.distance,
                                    self.last_target.ring_radius,
                                    self.last_target.positional.label_cn(),
                                    self.last_click_picks,
                                    self.last_tab_cycles,
                                ),
                            );
                        } else {
                            ui.text_disabled(format!(
                                "当前无活动目标（锁定/MMO左键点怪/Tab切怪）| 点选={} Tab={}",
                                self.last_click_picks, self.last_tab_cycles
                            ));
                        }
                        if ui.checkbox("3D 目标圈##w06a_ring", &mut self.enable_target_ring) {
                            self.combat_prefs_dirty = true;
                        }
                        ui.same_line();
                        if ui.checkbox(
                            "身位扇区高亮##w06a_pos_sec",
                            &mut self.show_positional_sectors,
                        ) {
                            self.combat_prefs_dirty = true;
                        }
                        if ui.checkbox(
                            "MMO 施法自动面向目标 (零Hook)##w06a_auto_face",
                            &mut self.auto_face_target_on_cast,
                        ) {
                            if !self.auto_face_target_on_cast {
                                anim_bridge::cancel_auto_face();
                            }
                            self.combat_prefs_dirty = true;
                        }
                        ui.same_line();
                        let (af_req, af_cancel) = anim_bridge::auto_face_diagnostics();
                        ui.text_disabled(format!("(转向={af_req} 打断={af_cancel})"));
                        ui.text("技能移动模式");
                        skill_move_changed |= ui.radio_button(
                            "初版：原地硬直（移动/翻滚取消）",
                            &mut self.skill_move_mode,
                            SkillMoveMode::HardLock,
                        );
                        skill_move_changed |= ui.radio_button(
                            "新版：自由移动 + 短停",
                            &mut self.skill_move_mode,
                            SkillMoveMode::Glide,
                        );
                        if self.skill_move_mode == SkillMoveMode::Glide {
                            ui.set_next_item_width(210.0);
                            skill_move_changed |= ui
                                .slider_config("短停时长##skill_short_stop", 0, SKILL_SHORT_STOP_MAX_MS)
                                .display_format("%u ms")
                                .flags(imgui::SliderFlags::ALWAYS_CLAMP)
                                .build(&mut self.skill_short_stop_ms);
                        }
                        if skill_move_changed {
                            anim_bridge::set_skill_move_config(self.skill_move_mode, self.skill_short_stop_ms);
                            self.combat_prefs_dirty = true;
                        }
                        if ui.checkbox("自动投影当前职业外观到装备##job_appearance", &mut self.automatic_job_appearance) {
                            self.combat_prefs_dirty = true;
                            self.sync_job_appearance();
                            self.sync_seraphism_attire();
                        }
                        if self.automatic_job_appearance || matches!(self.registry.active_job(), JobId::Scholar | JobId::DarkKnight) {
                            ui.same_line();
                            ui.text_disabled(crate::appearance::status_label());
                        }
                        if self.registry.active_job() == JobId::DarkKnight {
                            let mut drk_changed = ui.checkbox(
                                "暗骑混沌套装 AF2 (e0264)##drk_chaos_attire",
                                &mut self.darkknight_chaos_attire,
                            );
                            ui.same_line();
                            drk_changed |= ui.checkbox(
                                "显示头盔（混沌轻盔）##drk_show_helmet",
                                &mut self.darkknight_show_helmet,
                            );
                            if drk_changed {
                                self.combat_prefs_dirty = true;
                                self.sync_darkknight_attire();
                            }
                        }
                        if ui.checkbox("自动职业移动姿势 (W09d)##w09d_auto_pose", &mut self.auto_job_pose) {
                            self.combat_prefs_dirty = true;
                            anim_bridge::set_auto_job_pose_enabled(self.auto_job_pose);
                        }
                        ui.same_line();
                        ui.text_disabled(anim_bridge::pose_override_status_label());
                        if ui.checkbox(
                            "锁敌/切换/取消音效 (锁死原生 SE_UI #15/#16)##w06a_tgt_se",
                            &mut self.target_sound_enabled,
                        ) {
                            self.combat_prefs_dirty = true;
                        }
                        if ui.checkbox(
                            "安全视角拉远 (零Hook)##w06a_cam_en",
                            &mut self.camera_zoom.enabled,
                        ) {
                            self.combat_prefs_dirty = true;
                        }
                        ui.same_line();
                        if ui.checkbox(
                            "MMO滚轮缩放##w06a_cam_wheel",
                            &mut self.camera_zoom.wheel_enabled,
                        ) {
                            self.combat_prefs_dirty = true;
                        }
                        let mut desired_zoom = self.camera_zoom.desired_mult();
                        ui.set_next_item_width(210.0);
                        if ui
                            .slider_config(
                                "视角距离倍率##w06a_cam_mult",
                                CAMERA_ZOOM_MIN,
                                CAMERA_ZOOM_MAX,
                            )
                            .display_format("%.2fx")
                            .build(&mut desired_zoom)
                        {
                            self.camera_zoom.set_desired_mult(desired_zoom);
                            self.combat_prefs_dirty = true;
                        }
                        ui.same_line();
                        if ui.small_button("恢复 1.0x##w06a_cam_reset") {
                            self.camera_zoom.reset_to_native();
                            self.combat_prefs_dirty = true;
                        }
                        ui.text_disabled(format!(
                            "SafeCam (CSTask={}) | 目标={:.2}x 生效={:.2}x 状态={} | LockCam行={} 写入={}",
                            if cd.task_registered { "ON" } else { "OFF" },
                            self.camera_zoom.desired_mult(),
                            cd.last_applied_mult,
                            self.camera_zoom.last_reason().label(),
                            cd.tracked_rows,
                            cd.apply_writes,
                        ));
                        ui.separator();

                        // W06b Authentic Enemy Cast Bar & Multi-Shape Omen Ground AOE strip
                        let tp = self.telegraph_probe.stats();
                        if ui.checkbox("敌方地面 AOE 预警 (原生 Omen)##w06b_aoe_en", &mut self.enemy_aoe_enabled) {
                            self.combat_prefs_dirty = true;
                        }
                        ui.same_line();
                        if ui.checkbox("敌方读条条 (仅当前目标)##w06b_cast_en", &mut self.enemy_castbar_enabled) {
                            self.combat_prefs_dirty = true;
                        }
                        if ui.checkbox("AOE 仅显示当前目标 (未勾=全周边活跃敌怪)##w06b_aoe_tgt_only", &mut self.enemy_aoe_target_only) {
                            self.combat_prefs_dirty = true;
                        }
                        if ui.checkbox("敌方真实判定胶囊对齐诊断 (1:1 轮廓叠画)##w06d_hitbox_diag", &mut self.enemy_hitbox_diag_enabled) {
                            self.combat_prefs_dirty = true;
                        }
                        let tp_ok = tp.scan_p95_us < 100.0;
                        ui.text_colored(
                            if tp_ok {
                                [0.40, 1.0, 0.55, 1.0]
                            } else {
                                [1.0, 0.35, 0.35, 1.0]
                            },
                            format!(
                                "Telegraph CPU p95: {:.2}us (<100us) | last={:.2}us max={:.2}us | foes={}/8 active={} seen={} | OmenTex={}",
                                tp.scan_p95_us,
                                tp.scan_last_us,
                                tp.scan_max_us,
                                tp.enemies_scanned,
                                tp.active_telegraphs,
                                tp.total_telegraphs_seen,
                                if self.omen_assets.is_some() { "SqPack OK" } else { "Fallback" },
                            ),
                        );
                        ui.text_disabled(format!(
                            "  SweepSolver: HavokFK={} | LiveObs={} | LiveDmy={} | Diag={}",
                            tp.havok_sweep_hits,
                            tp.live_obs_sweep_hits,
                            tp.fallback_sweep_hits,
                            if self.enemy_hitbox_diag_enabled { "ON (青绿=激活窗)" } else { "OFF" },
                        ));
                        if let Some(p) = self.telegraph_probe.primary_telegraph() {
                            ui.text_disabled(format!(
                                "  Live: c{:04} '{}' [{}x{} | {} | off=({:+.1},{:+.1})m yaw={:+.0}deg] prog={:.0}%",
                                p.npc_id,
                                p.action_label,
                                p.ring.shape.short_tag(),
                                p.rings.len(),
                                p.sweep_source.short_tag(),
                                p.offset_xz_m[0],
                                p.offset_xz_m[1],
                                p.yaw_offset_deg,
                                p.progress * 100.0,
                            ));
                        }
                        ui.separator();

                        // W06c Authentic FlyingText & Bottom-Left FFXIV Combat ChatLog strip
                        let (ev_dealt, ev_taken, ev_heals) = self.combat_events.counts();
                        ui.text_colored(
                            [0.98, 0.86, 0.45, 1.0],
                            format!(
                                "战斗事件 (W06c) | 造成={} 承伤={} 治疗={} | 浮字活跃={}/{} | 聊天栏={}/{}",
                                ev_dealt,
                                ev_taken,
                                ev_heals,
                                self.flying_text.active_count(),
                                MAX_ACTIVE_FLYING_TEXT,
                                self.chat_log.len(),
                                MAX_CHAT_LOG_ENTRIES,
                            ),
                        );
                        if ui.checkbox("伤害浮字 (FlyText)##w06c_fly_en", &mut self.flying_text_cfg.enabled) {
                            if !self.flying_text_cfg.enabled {
                                self.flying_text.clear();
                            }
                            self.combat_prefs_dirty = true;
                        }
                        ui.same_line();
                        if ui.checkbox("显示承伤浮字##w06c_fly_taken", &mut self.flying_text_cfg.show_damage_taken) {
                            self.combat_prefs_dirty = true;
                        }
                        ui.same_line();
                        if ui.checkbox("显示技能名##w06c_fly_names", &mut self.flying_text_cfg.show_action_names) {
                            self.combat_prefs_dirty = true;
                        }
                        ui.set_next_item_width(210.0);
                        if ui
                            .slider_config(
                                "浮字缩放##w06c_fly_scale",
                                FLYING_TEXT_SCALE_MIN,
                                FLYING_TEXT_SCALE_MAX,
                            )
                            .display_format("%.2fx")
                            .build(&mut self.flying_text_cfg.scale)
                        {
                            self.combat_prefs_dirty = true;
                        }
                        if ui.checkbox("左下角战斗聊天栏 (ChatLog)##w06c_chat_en", &mut self.chat_log_cfg.enabled) {
                            self.combat_prefs_dirty = true;
                        }
                        ui.same_line();
                        if ui.small_button("清空战斗记录##w06c_chat_clear") {
                            self.chat_log.clear();
                        }
                        ui.set_next_item_width(180.0);
                        if ui
                            .slider_config(
                                "背景不透明度##w06c_chat_alpha",
                                CHAT_LOG_BG_ALPHA_MIN,
                                CHAT_LOG_BG_ALPHA_MAX,
                            )
                            .display_format("%.2f")
                            .build(&mut self.chat_log_cfg.bg_alpha)
                        {
                            self.combat_prefs_dirty = true;
                        }
                        ui.same_line();
                        ui.set_next_item_width(150.0);
                        if ui
                            .slider_config(
                                "栏高倍率##w06c_chat_h",
                                CHAT_LOG_HEIGHT_SCALE_MIN,
                                CHAT_LOG_HEIGHT_SCALE_MAX,
                            )
                            .display_format("%.2fx")
                            .build(&mut self.chat_log_cfg.height_scale)
                        {
                            self.combat_prefs_dirty = true;
                        }
                        ui.separator();

                        // W06e Cross-Job FFXIV Combat Poise, Mitigation & Bidirectional TTK Pacing strip
                        let cp = combat_pacing::diagnostics();
                        let cp_col = if cp.hook_installed && !cp.hook_faulted {
                            if cp.runtime_active {
                                [0.40, 1.0, 0.55, 1.0]
                            } else {
                                [0.85, 0.85, 0.55, 1.0]
                            }
                        } else {
                            [1.0, 0.45, 0.45, 1.0]
                        };
                        ui.text_colored(
                            cp_col,
                            format!(
                                "FFXIV 战斗韧性与节奏 (W06e) | Hook={} | 预设={} | 受击={} (平A={} 橙圈={} 无圈重击={} 投技={} 环境={} 抗硬直={} 职业减伤={})",
                                if cp.hook_installed && !cp.hook_faulted {
                                    if cp.runtime_active { "ACTIVE" } else { "PASSTHROUGH" }
                                } else {
                                    "OFF"
                                },
                                self.combat_pacing_cfg.preset.label_cn(),
                                cp.total_player_hits,
                                cp.auto_attack_hits,
                                cp.omen_heavy_hits,
                                cp.unwarned_heavy_hits,
                                cp.throw_hits,
                                cp.env_passthrough_hits,
                                cp.poise_resisted_count,
                                cp.job_mitigation_procs,
                            ),
                        );
                        if ui.small_button("FFXIV 标准节奏（默认）##w06e_pre_std") {
                            self.combat_pacing_cfg = CombatPacingPreset::FfxivStandard.to_config();
                            self.combat_prefs_dirty = true;
                        }
                        ui.same_line();
                        if ui.small_button("原版魂系难度（一键回退）##w06e_pre_van") {
                            self.combat_pacing_cfg = CombatPacingPreset::VanillaSouls.to_config();
                            self.combat_prefs_dirty = true;
                        }
                        ui.same_line();
                        if ui.small_button("零式高难机制##w06e_pre_sav") {
                            self.combat_pacing_cfg = CombatPacingPreset::SavageHighThreat.to_config();
                            self.combat_prefs_dirty = true;
                        }
                        if ui.checkbox(
                            "抗敌方小平 A 硬直（保留橙圈/重击/投技打断）##w06e_poise",
                            &mut self.combat_pacing_cfg.poise_resist_auto_attack,
                        ) {
                            self.combat_pacing_cfg = self.combat_pacing_cfg.sanitized();
                            self.combat_prefs_dirty = true;
                        }
                        ui.set_next_item_width(175.0);
                        if ui
                            .slider_config(
                                "平 A 伤害倍率##w06e_auto_m",
                                AUTO_ATTACK_MULT_MIN,
                                AUTO_ATTACK_MULT_MAX,
                            )
                            .display_format("%.2fx")
                            .build(&mut self.combat_pacing_cfg.auto_attack_damage_mult)
                        {
                            self.combat_pacing_cfg = self.combat_pacing_cfg.sanitized();
                            self.combat_prefs_dirty = true;
                        }
                        ui.same_line();
                        ui.set_next_item_width(175.0);
                        if ui
                            .slider_config(
                                "橙圈/重击倍率##w06e_omen_m",
                                OMEN_DAMAGE_MULT_MIN,
                                OMEN_DAMAGE_MULT_MAX,
                            )
                            .display_format("%.2fx")
                            .build(&mut self.combat_pacing_cfg.omen_damage_mult)
                        {
                            self.combat_pacing_cfg = self.combat_pacing_cfg.sanitized();
                            self.combat_prefs_dirty = true;
                        }
                        ui.set_next_item_width(175.0);
                        if ui
                            .slider_config(
                                "玩家出伤节奏##w06e_out_m",
                                PLAYER_OUTGOING_MULT_MIN,
                                PLAYER_OUTGOING_MULT_MAX,
                            )
                            .display_format("%.2fx")
                            .build(&mut self.combat_pacing_cfg.player_outgoing_mult)
                        {
                            self.combat_pacing_cfg = self.combat_pacing_cfg.sanitized();
                            self.combat_prefs_dirty = true;
                        }
                        ui.same_line();
                        ui.set_next_item_width(175.0);
                        if ui
                            .slider_config(
                                "玩家韧性倍率##w06e_poise_m",
                                PLAYER_POISE_MULT_MIN,
                                PLAYER_POISE_MULT_MAX,
                            )
                            .display_format("%.2fx")
                            .build(&mut self.combat_pacing_cfg.player_poise_mult)
                        {
                            self.combat_pacing_cfg = self.combat_pacing_cfg.sanitized();
                            self.combat_prefs_dirty = true;
                        }
                        ui.text_disabled(format!(
                            "环境伤=1.00x(锁定) | 韧性={}x(削韧÷{:.2}) | 最近: {}",
                            format!("{:.2}", self.combat_pacing_cfg.player_poise_mult),
                            self.combat_pacing_cfg.player_poise_mult,
                            cp.last_hit_summary
                        ));
                        ui.separator();

                        // W08a Cross-Job FFXIV Desktop Immersion HUD Pack controls
                        ui.text_colored(
                            [0.72, 0.92, 1.0, 1.0],
                            format!(
                                "FFXIV 桌面沉浸包 (W08a) | 角色={} RL{} | 友灵={} | 消耗品={} | 雷达目标={}",
                                if self.desktop_snap.valid {
                                    self.desktop_snap.character_name.as_str()
                                } else {
                                    "未进世界"
                                },
                                self.desktop_snap.rune_level,
                                self.desktop_snap.allies.len(),
                                self.desktop_snap.consumables.len(),
                                self.compass_blips.len(),
                            ),
                        );
                        if ui.checkbox("血蓝体条 (Parameter)##w08a_param", &mut self.player_param_bar_enabled) {
                            self.combat_prefs_dirty = true;
                        }
                        ui.same_line();
                        if ui.checkbox("小队列表 (PartyList)##w08a_party", &mut self.party_list_enabled) {
                            self.combat_prefs_dirty = true;
                        }
                        ui.same_line();
                        if ui.checkbox("轻量罗盘 (NaviMap)##w08a_compass", &mut self.compass_enabled) {
                            self.combat_prefs_dirty = true;
                        }
                        ui.same_line();
                        if ui.checkbox("微菜单 (MainCmd)##w08a_menu", &mut self.micro_menu_enabled) {
                            self.combat_prefs_dirty = true;
                        }
                        ui.set_next_item_width(175.0);
                        if ui
                            .slider_config(
                                "桌面组件缩放##w08a_scale",
                                HUD_DESKTOP_SCALE_MIN,
                                HUD_DESKTOP_SCALE_MAX,
                            )
                            .display_format("%.2fx")
                            .build(&mut self.hud_desktop_scale)
                        {
                            self.combat_prefs_dirty = true;
                        }
                        ui.same_line();
                        ui.set_next_item_width(175.0);
                        if ui
                            .slider_config(
                                "罗盘半径(m)##w08a_crad",
                                COMPASS_RADIUS_MIN_M,
                                COMPASS_RADIUS_MAX_M,
                            )
                            .display_format("%.0fm")
                            .build(&mut self.compass_radius_m)
                        {
                            self.combat_prefs_dirty = true;
                        }
                        if ui.small_button("角色与装备(只读)##w08a_open_char") {
                            self.desktop_panels.character_open = !self.desktop_panels.character_open;
                        }
                        ui.same_line();
                        if ui.small_button("背包与消耗品(只读)##w08a_open_inv") {
                            self.desktop_panels.inventory_open = !self.desktop_panels.inventory_open;
                        }
                        ui.same_line();
                        if ui.small_button("一键重置桌面默认布局##w08a_reset") {
                            self.hud_desktop_scale = HUD_DESKTOP_SCALE_DEFAULT;
                            self.player_param_bar_enabled = true;
                            self.party_list_enabled = true;
                            self.compass_enabled = true;
                            self.compass_radius_m = COMPASS_RADIUS_DEFAULT_M;
                            self.micro_menu_enabled = true;
                            self.quick_item_ref_slots = [0; QUICK_BAR_REF_SLOT_COUNT];
                            self.combat_prefs_dirty = true;
                            self.chat_log.push_system_message(
                                local_wall_hm(),
                                ChatLineCategory::SystemNotice,
                                "已一键重置 FFXIV 桌面沉浸包默认布局与快捷栏引用。",
                            );
                        }
                        ui.separator();

                        // Collapsible Engine / Depth / Skeleton / AVFX Diagnostics
                        if ui.collapsing_header(
                            "Engine / Depth / Skeleton / AVFX Diagnostics",
                            imgui::TreeNodeFlags::empty(),
                        ) {
                            let g = &self.last_game;
                            let d = &self.last_depth;
                            let sk = &self.last_skeleton;
                            let astat = self.avfx_player.stats();
                            ui.text(format!(
                                "SHA-256: {}... | Depth={} ({}x{} res=0x{:x} clears={} stale={}f) | in_world={} menu={} move={} dodge={} anim={}",
                                &self.exe_sha256[..12.min(self.exe_sha256.len())],
                                d.locked,
                                d.width,
                                d.height,
                                d.resource_raw,
                                d.clear_count,
                                d.clear_age_frames,
                                g.in_world,
                                g.menu_open,
                                self.player_moving,
                                g.is_dodging,
                                g.anim_id
                            ));
                            ui.text(format!(
                                "Skeleton BPID->c0000: valid={} body_bones={} body_dmy={} wpn_bones={} wpn_dmy={} live_hits={}/9 fallbacks={}",
                                sk.valid,
                                sk.body_bone_count,
                                sk.body_dmy_group_count,
                                sk.weapon_bone_count,
                                sk.weapon_dmy_group_count,
                                sk.live_anchor_hits,
                                sk.fallback_count
                            ));
                            ui.text(format!(
                                "AVFX: {} | eff={} ptcl={} proj={} casts={} roll_fades={}",
                                active_cache.avfx_status,
                                astat.active_effects,
                                astat.active_particles,
                                astat.detached_projectiles,
                                astat.total_casts,
                                astat.roll_interrupts
                            ));
                            ui.checkbox("3D Ring", &mut self.enable_3d_ring);
                            ui.same_line();
                            let mut show_axes = self.show_skeleton_axes.load(Ordering::Acquire);
                            if ui.checkbox("Skeleton BPID Axes [F11]", &mut show_axes) {
                                self.show_skeleton_axes.store(show_axes, Ordering::Release);
                            }
                            ui.same_line();
                            ui.checkbox("Depth Occlusion", &mut self.depth_occlusion);
                            ui.same_line();
                            ui.checkbox("AVFX Layer", &mut self.enable_avfx);
                            ui.same_line();
                            ui.checkbox("Decal 深度盒调试", &mut self.decal_debug);
                            ui.same_line();
                            ui.checkbox("AVFX 触发日志", &mut self.avfx_trace_log);
                            ui.same_line();
                            ui.checkbox("Hide In Menu", &mut self.hide_in_menu);
                            ui.text(format!(
                                "HUD Atlas: {} | EXD: {} | Hover={}",
                                active_cache.asset_status, active_cache.exd_status, any_hud_hovered
                            ));
                        }
                    });
            }

            self.last_hud_hovered = any_hud_hovered;

            if let Some(aim) = self.ground_target_preview() {
                let with_cursor = mode == ControlMode::Mmo && !self.input_ctrl.is_rmb_dragging();
                ground_aim::draw_preview_hint(ui, aim, with_cursor);
            }

            if hotbar_move.is_some() || edited_profile.is_some() {
                let mut next = edited_profile.unwrap_or_else(|| self.hotbar_profile.clone());
                if let Some((from, to)) = hotbar_move {
                    next.swap_actions(from, to);
                }
                self.commit_hotbar_profile(next);
            }

            // MMO free-cursor world interaction (left-click picking + mouse-wheel safe camera zoom).
            // Strictly blocked when hovering any HUD panel, hotbar, verifier window, or during menus/RMB drag.
            if job_active
                && mode == ControlMode::Mmo
                && !editor_open
                && !self.input_ctrl.is_rmb_dragging()
                && !self.desktop_panels.is_dragging()
                && !any_hud_hovered
                && !ui.io().want_capture_mouse
            {
                let [mx, my] = ui.io().mouse_pos;
                if !hud_layout.is_point_over_interactive_hud_with_options(
                    mx,
                    my,
                    self.chat_log_cfg.enabled,
                    self.player_param_bar_enabled,
                    self.party_list_enabled,
                    self.compass_enabled,
                    self.micro_menu_enabled,
                ) {
                    let wheel = ui.io().mouse_wheel;
                    if wheel.abs() > 1e-4 && self.camera_zoom.apply_mmo_wheel_delta(wheel) {
                        self.combat_prefs_dirty = true;
                    }
                    if ui.is_mouse_clicked(imgui::MouseButton::Left) {
                        if let Some(aim) = self.ground_target_preview() {
                            if self.input_focused.load(Ordering::Acquire) && input_hooks::hotbar_input_active() {
                                self.dispatch_hotbar_click(
                                    ActionSource::MmoHotbar,
                                    HotbarClick::SkillSlot { slot_key: aim.action_id, action_id: aim.action_id },
                                );
                            }
                        } else if let (Some(vp), Some(ray_basis)) =
                            (self.last_view_proj, self.last_ray_basis)
                        {
                            self.handle_mmo_world_left_click(mx, my, w, h, vp, ray_basis);
                        }
                    }
                }
            }

            // Skill movement changes save on the edit frame. Other sliders save after dragging.
            if self.combat_prefs_dirty
                && (skill_move_changed || !ui.is_mouse_down(imgui::MouseButton::Left))
                && !self.combat_config_path.as_os_str().is_empty()
            {
                self.combat_prefs_dirty = false;
                let prefs = CombatPreferences {
                    target_ring_enabled: self.enable_target_ring,
                    positional_sectors_enabled: self.show_positional_sectors,
                    target_bar_positional_badge: self.show_target_positional_badge,
                    auto_face_target_on_cast: self.auto_face_target_on_cast,
                    automatic_job_appearance: self.automatic_job_appearance,
                    darkknight_chaos_attire: self.darkknight_chaos_attire,
                    darkknight_show_helmet: self.darkknight_show_helmet,
                    auto_job_pose: self.auto_job_pose,
                    skill_move_mode: self.skill_move_mode,
                    skill_short_stop_ms: self.skill_short_stop_ms,
                    enemy_aoe_enabled: self.enemy_aoe_enabled,
                    enemy_castbar_enabled: self.enemy_castbar_enabled,
                    enemy_aoe_target_only: self.enemy_aoe_target_only,
                    enemy_hitbox_diag_enabled: self.enemy_hitbox_diag_enabled,
                    target_sound_enabled: self.target_sound_enabled,
                    target_select_se_id: DEFAULT_TARGET_SELECT_SE_ID,
                    target_tab_se_id: DEFAULT_TARGET_TAB_SE_ID,
                    target_cancel_se_id: DEFAULT_TARGET_CANCEL_SE_ID,
                    camera_zoom_enabled: self.camera_zoom.enabled,
                    camera_zoom_wheel_enabled: self.camera_zoom.wheel_enabled,
                    camera_zoom_mult: self.camera_zoom.desired_mult(),
                    flying_text_enabled: self.flying_text_cfg.enabled,
                    flying_text_show_taken: self.flying_text_cfg.show_damage_taken,
                    flying_text_show_action_names: self.flying_text_cfg.show_action_names,
                    flying_text_scale: self.flying_text_cfg.scale,
                    chat_log_enabled: self.chat_log_cfg.enabled,
                    chat_log_bg_alpha: self.chat_log_cfg.bg_alpha,
                    chat_log_height_scale: self.chat_log_cfg.height_scale,
                    combat_pacing_preset: self.combat_pacing_cfg.preset,
                    poise_resist_auto_attack: self.combat_pacing_cfg.poise_resist_auto_attack,
                    auto_attack_damage_mult: self.combat_pacing_cfg.auto_attack_damage_mult,
                    omen_damage_mult: self.combat_pacing_cfg.omen_damage_mult,
                    player_outgoing_mult: self.combat_pacing_cfg.player_outgoing_mult,
                    player_poise_mult: self.combat_pacing_cfg.player_poise_mult,
                    unlock_all_skills: self.unlock_all_skills,
                    hud_desktop_scale: self.hud_desktop_scale,
                    player_param_bar_enabled: self.player_param_bar_enabled,
                    party_list_enabled: self.party_list_enabled,
                    compass_enabled: self.compass_enabled,
                    compass_radius_m: self.compass_radius_m,
                    micro_menu_enabled: self.micro_menu_enabled,
                    quick_item_ref_slots: self.quick_item_ref_slots,
                };
                if let Err(e) = prefs.save_to_path(&self.combat_config_path) {
                    logging::log_warn(&format!("Failed to persist CombatPreferences: {e}"));
                } else {
                    logging::log_info(&format!(
                        "Saved CombatPreferences: ring={} pos={} badge={} zoom={}({:.2}x wheel={}) -> {}",
                        prefs.target_ring_enabled,
                        prefs.positional_sectors_enabled,
                        prefs.target_bar_positional_badge,
                        prefs.camera_zoom_enabled,
                        prefs.camera_zoom_mult,
                        prefs.camera_zoom_wheel_enabled,
                        self.combat_config_path.display()
                    ));
                }
            }

            if toggle_mode {
                let next = self.input_ctrl.toggle_mode();
                logging::log_info(&format!("Control mode switched via UI: {next:?}"));
            }
            if toggle_debug {
                self.toggle_debug_verifier();
            }
            if !editor_open && !self.keybind_window_open.load(Ordering::Acquire) {
                for (src, click) in ui_clicks {
                    self.dispatch_hotbar_click(src, click);
                }
            }
            self.sync_seraphism_attire();
            self.flush_limit_break_audio_events();

            if self.should_draw_3d {
                d3d12_hooks::arm_3d_pass_for_current_thread();
            } else {
                d3d12_hooks::disarm_3d_pass();
            }
        }));
        if let Err(e) = result {
            if let Some(director) = &mut self.bgm_director {
                director.suspend();
            }
            trip_fault("ImguiRenderLoop::render", e);
        }
    }

    fn before_wnd_proc(
        &self,
        hwnd: HWND,
        umsg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> BeforeWndProc {
        if is_faulted() {
            return BeforeWndProc::Continue;
        }
        let result = panic::catch_unwind(AssertUnwindSafe(|| {
            self.input_ctrl.observe_wnd_msg(hwnd, umsg);
            if umsg == WM_KILLFOCUS || (umsg == WM_ACTIVATEAPP && wparam.0 == 0) {
                self.input_focused.store(false, Ordering::Release);
                input_hooks::suspend_hotbar_input();
                self.close_keybind_editor();
                self.hotkey_queue.clear();
            } else if umsg == WM_SETFOCUS || umsg == WM_ACTIVATEAPP {
                self.input_focused.store(true, Ordering::Release);
            }
            let side_vk = if matches!(umsg, WM_XBUTTONDOWN | WM_XBUTTONDBLCLK) {
                match (wparam.0 >> 16) as u16 {
                    XBUTTON1 => Some(keybinds::MOUSE_X1),
                    XBUTTON2 => Some(keybinds::MOUSE_X2),
                    _ => None,
                }
            } else {
                None
            };
            if umsg == WM_KEYDOWN || umsg == WM_SYSKEYDOWN || side_vk.is_some() {
                let vk = side_vk.unwrap_or(wparam.0 as u16);
                let editing = self.keybind_window_open.load(Ordering::Acquire);
                if vk == VK_ESCAPE.0
                    && !editing
                    && self.has_clearable_target.load(Ordering::Acquire)
                {
                    let is_repeat = side_vk.is_none() && (lparam.0 & (1 << 30)) != 0;
                    if !is_repeat {
                        self.pending_target_cancel.store(true, Ordering::Release);
                    }
                    return BeforeWndProc::Break;
                }
                if keybinds::is_menu_key(vk) {
                    input_hooks::suspend_hotbar_input();
                    self.close_keybind_editor();
                    self.hotkey_queue.clear();
                }
                let is_repeat = side_vk.is_none() && (lparam.0 & (1 << 30)) != 0;
                if !is_repeat {
                    let (shift, ctrl) = if side_vk.is_some() {
                        (wparam.0 & MK_SHIFT.0 as usize != 0, wparam.0 & MK_CONTROL.0 as usize != 0)
                    } else {
                        (
                            unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0,
                            unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0,
                        )
                    };
                    let alt = unsafe { GetKeyState(VK_MENU.0 as i32) } < 0
                        || (umsg == WM_SYSKEYDOWN && lparam.0 & (1 << 29) != 0);
                    let input = HotkeyInput { vk, shift, ctrl, alt };
                    if vk == VK_F7.0 && ctrl && shift && !alt {
                        if self.active_job_atomic.load(Ordering::Acquire) == JobId::Scholar as u8 {
                            test_spirit::request_toggle();
                        }
                        return BeforeWndProc::Continue;
                    }
                    if editing && self.keybind_recording.load(Ordering::Acquire)
                        && !keybinds::is_modifier(vk) && vk != VK_F8.0 && vk != VK_F10.0
                    {
                        self.recorded_keys.push(input);
                        return BeforeWndProc::Continue;
                    }
                    if vk == VK_F7.0 {
                        if shift {
                            self.pending_dummy_compare_toggle
                                .store(true, Ordering::Release);
                        } else if ctrl {
                            self.pending_dummy_save_baseline
                                .store(true, Ordering::Release);
                        } else if alt {
                            self.pending_dummy_reset.store(true, Ordering::Release);
                        } else {
                            self.pending_dummy_hotkey.store(true, Ordering::Release);
                        }
                    } else if vk == VK_F8.0 {
                        self.toggle_visible();
                    } else if vk == VK_F9.0 {
                        if self.has_active_job_lockfree()
                            || dummy::is_active()
                            || self.show_debug_verifier.load(Ordering::Acquire)
                        {
                            let next = self.input_ctrl.toggle_mode();
                            logging::log_info(&format!("Control mode toggled via F9: {next:?}"));
                        } else {
                            logging::log_info("F9 ignored while dormant in VanillaFallback");
                        }
                    } else if vk == VK_F10.0 {
                        if ctrl || !self.has_active_job_lockfree() {
                            self.toggle_debug_verifier();
                        } else if editing || (self.is_visible() && !self.input_ctrl.is_menu_yielded()) {
                            self.toggle_keybind_editor();
                        }
                    } else if vk == VK_F11.0 {
                        self.toggle_skeleton_axes();
                    } else if self.is_visible()
                        && self.has_active_job_lockfree()
                        && !editing
                        && input_hooks::hotbar_input_active()
                    {
                        if vk == VK_TAB.0 && !alt && !ctrl {
                            self.pending_tab_cycle
                                .store(if shift { -1 } else { 1 }, Ordering::Release);
                        } else if !shift && !ctrl && !alt && (VK_F1.0..=VK_F5.0).contains(&vk) {
                            self.pending_party_slot
                                .store((vk - VK_F1.0) as i8, Ordering::Release);
                        } else if input.chord().is_some() {
                            self.hotkey_queue.push(input);
                        }
                    }
                }
            }
            BeforeWndProc::Continue
        }));
        match result {
            Ok(flow) => flow,
            Err(e) => {
                trip_fault("ImguiRenderLoop::before_wnd_proc", e);
                BeforeWndProc::Continue
            }
        }
    }

    fn message_filter(&self, _io: &Io) -> MessageFilter {
        if is_faulted() {
            return MessageFilter::empty();
        }
        let result = panic::catch_unwind(AssertUnwindSafe(|| {
            self.input_ctrl.current_message_filter(self.is_visible())
        }));
        match result {
            Ok(filter) => filter,
            Err(e) => {
                trip_fault("ImguiRenderLoop::message_filter", e);
                MessageFilter::empty()
            }
        }
    }
}

pub(crate) fn resolve_seraphism_attire_for_sync(
    session_active: bool,
    player_dead: bool,
    attire: Option<SeraphismAttire>,
) -> Option<SeraphismAttire> {
    if !session_active {
        return None;
    }
    attire.map(|attire| {
        if player_dead {
            SeraphismAttire {
                timed: false,
                ..attire
            }
        } else {
            attire
        }
    })
}
