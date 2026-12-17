//! Persistent local combat, target-ring & safe camera zoom preferences (`er_ffxiv_combat.toml`)
//! stored beside runtime logs (`W06a` Gate c).
//!
//! - Zero external crates (pure Rust lenient TOML parser & serializer, matching `audio/config.rs`).
//! - Stored strictly in gitignored `logs/` directory (never inside Steam game files, never committed).
//! - 100% fault-tolerant: missing, truncated, corrupted, non-UTF8, NaN, or out-of-range files safely
//!   fall back to clean defaults without panicking.

use std::fs;
use std::path::{Path, PathBuf};

use crate::camera::{CAMERA_ZOOM_DEFAULT, CAMERA_ZOOM_MAX, CAMERA_ZOOM_MIN};
use crate::combat::combat_pacing::{
    CombatPacingConfig, CombatPacingPreset, AUTO_ATTACK_MULT_MAX, AUTO_ATTACK_MULT_MIN,
    OMEN_DAMAGE_MULT_MAX, OMEN_DAMAGE_MULT_MIN, PLAYER_OUTGOING_MULT_MAX, PLAYER_OUTGOING_MULT_MIN,
    PLAYER_POISE_MULT_MAX, PLAYER_POISE_MULT_MIN,
};
use crate::hud::chat_log::{
    CHAT_LOG_BG_ALPHA_DEFAULT, CHAT_LOG_BG_ALPHA_MAX, CHAT_LOG_BG_ALPHA_MIN,
    CHAT_LOG_HEIGHT_SCALE_DEFAULT, CHAT_LOG_HEIGHT_SCALE_MAX, CHAT_LOG_HEIGHT_SCALE_MIN,
};
use crate::hud::compass::{COMPASS_RADIUS_DEFAULT_M, COMPASS_RADIUS_MAX_M, COMPASS_RADIUS_MIN_M};
use crate::hud::flying_text::{
    FLYING_TEXT_SCALE_DEFAULT, FLYING_TEXT_SCALE_MAX, FLYING_TEXT_SCALE_MIN,
};
use crate::logging;

pub const HUD_DESKTOP_SCALE_MIN: f32 = 0.80;
pub const HUD_DESKTOP_SCALE_MAX: f32 = 1.25;
pub const HUD_DESKTOP_SCALE_DEFAULT: f32 = 1.00;

pub const COMBAT_CONFIG_FILENAME: &str = "er_ffxiv_combat.toml";
/// Default authentic FFXIV `SE_UI.scd` SoundID for MMO click target select (`Target Confirm`).
pub const DEFAULT_TARGET_SELECT_SE_ID: u32 = 15;
/// Default authentic FFXIV `SE_UI.scd` SoundID for `Tab`/`Shift+Tab` target cycling (`Target Switch`).
pub const DEFAULT_TARGET_TAB_SE_ID: u32 = 15;
/// Default authentic FFXIV `SE_UI.scd` SoundID for deselecting a target (`Target Cancel`).
pub const DEFAULT_TARGET_CANCEL_SE_ID: u32 = 16;
pub const SKILL_SHORT_STOP_DEFAULT_MS: u32 = 125;
pub const SKILL_SHORT_STOP_MAX_MS: u32 = 1500;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum SkillMoveMode {
    #[default]
    HardLock,
    Glide,
}

impl SkillMoveMode {
    fn key(self) -> &'static str {
        match self {
            Self::HardLock => "hard_lock",
            Self::Glide => "glide",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CombatPreferences {
    /// Enable FFXIV 3D depth-occluded target ring under active target (default `true`).
    pub target_ring_enabled: bool,
    /// Enable 90° flank/rear positional sector coloring & active-sector highlights (default `true`).
    pub positional_sectors_enabled: bool,
    /// Show compact `[正/侧/背]` positional badge on the top-center target bar (default `true`).
    pub target_bar_positional_badge: bool,
    /// Enable authentic FFXIV `SE_UI.scd` sounds on MMO click select / Tab switch / cancel (default `true`).
    pub target_sound_enabled: bool,
    /// `SE_UI.scd` SoundID (`1..=80`) played on MMO target click select (default `15`).
    pub target_select_se_id: u32,
    /// `SE_UI.scd` SoundID (`1..=80`) played on `Tab`/`Shift+Tab` target switch (default `15`).
    pub target_tab_se_id: u32,
    /// `SE_UI.scd` SoundID (`1..=80`) played on target cancel/deselect (default `16`).
    pub target_cancel_se_id: u32,
    /// Enable safe zero-MinHook camera follow distance zoom-out (default `true`).
    pub camera_zoom_enabled: bool,
    /// Allow mouse wheel zoom adjustment in MMO free-cursor mode when not over HUD/menu (default `true`).
    pub camera_zoom_wheel_enabled: bool,
    /// Preferred camera follow distance multiplier in `1.00..=5.00` (default `1.00` = vanilla).
    pub camera_zoom_mult: f32,
    /// Auto-face the active target (HardLock or MMO SoftSelect) on Frame 0 of offensive/cast skills
    /// (skips pure self-buffs; immediately yields on roll/stagger/death/menu; default `true`).
    pub auto_face_target_on_cast: bool,
    /// Project the active job's weapon in the native player model (default `false`).
    pub automatic_job_appearance: bool,
    /// Project Dark Knight 3.0 Chaos AF2 (`*_9370`) attire while holding a greatsword (default `true`).
    pub darkknight_chaos_attire: bool,
    /// Show Chaos Burgeonet helm (`hd_*_9370`) when Dark Knight Chaos AF2 is projected; when `false`,
    /// only `bd/am/lg_9370` are projected so the player's native sculpted face & hair remain visible (default `true`).
    pub darkknight_show_helmet: bool,
    /// Automatically override ground Idle/RunFront/DashFront poses for active jobs (`W09d`; default `true`).
    pub auto_job_pose: bool,
    pub skill_move_mode: SkillMoveMode,
    pub skill_short_stop_ms: u32,
    /// Enable authentic CN FFXIV multi-shape ground Omen AOE warnings (`W06b`; default `true`).
    pub enemy_aoe_enabled: bool,
    /// Enable authentic `TargetInfoCastBar.uld` active-target enemy cast bar (`W06b`; default `true`).
    pub enemy_castbar_enabled: bool,
    /// When `true`, render ground AOE Omens ONLY for the currently active target (`HardLock`/`SoftSelect`);
    /// when `false` (default), render Omens for all nearby hostile enemies (`<= 8`).
    pub enemy_aoe_target_only: bool,
    /// Debug alignment overlay (`W06d` Gate c): project live `AtkParam_Npc` hitbox capsules and
    /// `BulletParam` rays onto ground Omens for 1:1 visual verification (default `false`).
    pub enemy_hitbox_diag_enabled: bool,
    /// Enable authentic FFXIV floating combat text (`W06c`; default `true`).
    pub flying_text_enabled: bool,
    /// Show incoming damage-taken numbers on player (`W06c`; default `true`).
    pub flying_text_show_taken: bool,
    /// Show skill/source names beside flying numbers (`W06c`; default `true`).
    pub flying_text_show_action_names: bool,
    /// User scale multiplier for flying combat text in `0.70..=1.60` (`W06c`; default `1.00`).
    pub flying_text_scale: f32,
    /// Enable authentic 1:1 `.uld` bottom-left FFXIV combat chat log (`W06c`; default `true`).
    pub chat_log_enabled: bool,
    /// Bottom-left chat log background opacity in `0.15..=0.92` (`W06c`; default `0.62`).
    pub chat_log_bg_alpha: f32,
    /// Bottom-left chat log height scale in `0.70..=1.50` (`W06c`; default `1.00`).
    pub chat_log_height_scale: f32,
    /// Cross-job FFXIV combat pacing preset (`W06e`; default `FfxivStandard`).
    pub combat_pacing_preset: CombatPacingPreset,
    /// Resist light/medium flinch on ordinary non-Omen enemy auto-attacks (`W06e`; default `true`).
    pub poise_resist_auto_attack: bool,
    /// Incoming damage multiplier on ordinary non-Omen enemy auto-attacks (`W06e`; default `0.50`).
    pub auto_attack_damage_mult: f32,
    /// Incoming damage multiplier on `W06d` orange Omens, throws, and heavy hits (`W06e`; default `1.15`).
    pub omen_damage_mult: f32,
    /// Outgoing player damage pacing multiplier (`W06e`; default `0.90`, range `0.20..=5.00`).
    pub player_outgoing_mult: f32,
    /// Defensive player poise multiplier (`W06e`; default `1.50`, range `0.50..=10.00`).
    pub player_poise_mult: f32,
    /// Persistent `[F10]` toggle: bypass RL progression gating for full max-level kit (`W07c`; default `false`).
    pub unlock_all_skills: bool,
    /// Desktop immersion HUD pack scale multiplier in `0.80..=1.25` (`W08a`; default `1.00`).
    pub hud_desktop_scale: f32,
    /// Enable bottom-center FFXIV player HP/MP/SP Parameter Bar (`W08a`; default `true`).
    pub player_param_bar_enabled: bool,
    /// Enable top-left FFXIV Party List beneath Limit Break bar (`W08a`; default `true`).
    pub party_list_enabled: bool,
    /// Enable top-right lightweight FFXIV NaviMap compass (`W08a`; default `true`).
    pub compass_enabled: bool,
    /// Top-right compass detection radius in meters `15.0..=60.0` (`W08a`; default `35.0`).
    pub compass_radius_m: f32,
    /// Enable bottom-right FFXIV MainCommand micro-menu (`W08a`; default `true`).
    pub micro_menu_enabled: bool,
    /// Safe read-only quick-item reference bindings (`param_id`s, `0` = auto) for right-side quick bar top 3 slots (`W08a`).
    pub quick_item_ref_slots: [u32; 3],
}

impl Default for CombatPreferences {
    fn default() -> Self {
        let pacing = CombatPacingConfig::default();
        Self {
            target_ring_enabled: true,
            positional_sectors_enabled: true,
            target_bar_positional_badge: false,
            target_sound_enabled: true,
            target_select_se_id: DEFAULT_TARGET_SELECT_SE_ID,
            target_tab_se_id: DEFAULT_TARGET_TAB_SE_ID,
            target_cancel_se_id: DEFAULT_TARGET_CANCEL_SE_ID,
            camera_zoom_enabled: true,
            camera_zoom_wheel_enabled: true,
            camera_zoom_mult: CAMERA_ZOOM_DEFAULT,
            auto_face_target_on_cast: true,
            automatic_job_appearance: false,
            darkknight_chaos_attire: true,
            darkknight_show_helmet: true,
            auto_job_pose: true,
            skill_move_mode: SkillMoveMode::default(),
            skill_short_stop_ms: SKILL_SHORT_STOP_DEFAULT_MS,
            enemy_aoe_enabled: true,
            enemy_castbar_enabled: true,
            enemy_aoe_target_only: false,
            enemy_hitbox_diag_enabled: false,
            flying_text_enabled: true,
            flying_text_show_taken: true,
            flying_text_show_action_names: true,
            flying_text_scale: FLYING_TEXT_SCALE_DEFAULT,
            chat_log_enabled: true,
            chat_log_bg_alpha: CHAT_LOG_BG_ALPHA_DEFAULT,
            chat_log_height_scale: CHAT_LOG_HEIGHT_SCALE_DEFAULT,
            combat_pacing_preset: pacing.preset,
            poise_resist_auto_attack: pacing.poise_resist_auto_attack,
            auto_attack_damage_mult: pacing.auto_attack_damage_mult,
            omen_damage_mult: pacing.omen_damage_mult,
            player_outgoing_mult: pacing.player_outgoing_mult,
            player_poise_mult: pacing.player_poise_mult,
            unlock_all_skills: false,
            hud_desktop_scale: HUD_DESKTOP_SCALE_DEFAULT,
            player_param_bar_enabled: true,
            party_list_enabled: true,
            compass_enabled: true,
            compass_radius_m: COMPASS_RADIUS_DEFAULT_M,
            micro_menu_enabled: true,
            quick_item_ref_slots: [0, 0, 0],
        }
    }
}

impl CombatPreferences {
    /// Extract sanitized `CombatPacingConfig` (`W06e`).
    pub fn combat_pacing_config(&self) -> CombatPacingConfig {
        CombatPacingConfig {
            preset: self.combat_pacing_preset,
            poise_resist_auto_attack: self.poise_resist_auto_attack,
            auto_attack_damage_mult: self.auto_attack_damage_mult,
            omen_damage_mult: self.omen_damage_mult,
            player_outgoing_mult: self.player_outgoing_mult,
            player_poise_mult: self.player_poise_mult,
        }
        .sanitized()
    }

    /// Clamp numeric fields into valid finite bounds and enforce locked native FFXIV target SE IDs
    /// (Select/Tab = `#15`, Cancel = `#16`).
    pub fn sanitized(self) -> Self {
        let def = Self::default();
        let pacing = CombatPacingConfig {
            preset: self.combat_pacing_preset,
            poise_resist_auto_attack: self.poise_resist_auto_attack,
            auto_attack_damage_mult: self.auto_attack_damage_mult,
            omen_damage_mult: self.omen_damage_mult,
            player_outgoing_mult: self.player_outgoing_mult,
            player_poise_mult: self.player_poise_mult,
        }
        .sanitized();
        Self {
            target_ring_enabled: self.target_ring_enabled,
            positional_sectors_enabled: self.positional_sectors_enabled,
            target_bar_positional_badge: self.target_bar_positional_badge,
            target_sound_enabled: self.target_sound_enabled,
            target_select_se_id: DEFAULT_TARGET_SELECT_SE_ID,
            target_tab_se_id: DEFAULT_TARGET_TAB_SE_ID,
            target_cancel_se_id: DEFAULT_TARGET_CANCEL_SE_ID,
            camera_zoom_enabled: self.camera_zoom_enabled,
            camera_zoom_wheel_enabled: self.camera_zoom_wheel_enabled,
            camera_zoom_mult: if self.camera_zoom_mult.is_finite() {
                self.camera_zoom_mult.clamp(CAMERA_ZOOM_MIN, CAMERA_ZOOM_MAX)
            } else {
                def.camera_zoom_mult
            },
            auto_face_target_on_cast: self.auto_face_target_on_cast,
            automatic_job_appearance: self.automatic_job_appearance,
            darkknight_chaos_attire: self.darkknight_chaos_attire,
            darkknight_show_helmet: self.darkknight_show_helmet,
            auto_job_pose: self.auto_job_pose,
            skill_move_mode: self.skill_move_mode,
            skill_short_stop_ms: self.skill_short_stop_ms.min(SKILL_SHORT_STOP_MAX_MS),
            enemy_aoe_enabled: self.enemy_aoe_enabled,
            enemy_castbar_enabled: self.enemy_castbar_enabled,
            enemy_aoe_target_only: self.enemy_aoe_target_only,
            enemy_hitbox_diag_enabled: self.enemy_hitbox_diag_enabled,
            flying_text_enabled: self.flying_text_enabled,
            flying_text_show_taken: self.flying_text_show_taken,
            flying_text_show_action_names: self.flying_text_show_action_names,
            flying_text_scale: if self.flying_text_scale.is_finite() {
                self.flying_text_scale
                    .clamp(FLYING_TEXT_SCALE_MIN, FLYING_TEXT_SCALE_MAX)
            } else {
                def.flying_text_scale
            },
            chat_log_enabled: self.chat_log_enabled,
            chat_log_bg_alpha: if self.chat_log_bg_alpha.is_finite() {
                self.chat_log_bg_alpha
                    .clamp(CHAT_LOG_BG_ALPHA_MIN, CHAT_LOG_BG_ALPHA_MAX)
            } else {
                def.chat_log_bg_alpha
            },
            chat_log_height_scale: if self.chat_log_height_scale.is_finite() {
                self.chat_log_height_scale
                    .clamp(CHAT_LOG_HEIGHT_SCALE_MIN, CHAT_LOG_HEIGHT_SCALE_MAX)
            } else {
                def.chat_log_height_scale
            },
            combat_pacing_preset: pacing.preset,
            poise_resist_auto_attack: pacing.poise_resist_auto_attack,
            auto_attack_damage_mult: pacing.auto_attack_damage_mult,
            omen_damage_mult: pacing.omen_damage_mult,
            player_outgoing_mult: pacing.player_outgoing_mult,
            player_poise_mult: pacing.player_poise_mult,
            unlock_all_skills: self.unlock_all_skills,
            hud_desktop_scale: if self.hud_desktop_scale.is_finite() {
                self.hud_desktop_scale
                    .clamp(HUD_DESKTOP_SCALE_MIN, HUD_DESKTOP_SCALE_MAX)
            } else {
                def.hud_desktop_scale
            },
            player_param_bar_enabled: self.player_param_bar_enabled,
            party_list_enabled: self.party_list_enabled,
            compass_enabled: self.compass_enabled,
            compass_radius_m: if self.compass_radius_m.is_finite() {
                self.compass_radius_m
                    .clamp(COMPASS_RADIUS_MIN_M, COMPASS_RADIUS_MAX_M)
            } else {
                def.compass_radius_m
            },
            micro_menu_enabled: self.micro_menu_enabled,
            quick_item_ref_slots: self.quick_item_ref_slots,
        }
    }

    /// Serialize to a clean, human-editable TOML file.
    pub fn serialize_toml(&self) -> String {
        let s = self.sanitized();
        format!(
            "# ERA-FFXIV local combat, target-ring & safe camera preferences (auto-saved; gitignored)\n\
             target_ring_enabled = {}\n\
             positional_sectors_enabled = {}\n\
             target_bar_positional_badge = {}\n\
             target_sound_enabled = {}\n\
             target_select_se_id = {}\n\
             target_tab_se_id = {}\n\
             target_cancel_se_id = {}\n\
             camera_zoom_enabled = {}\n\
             camera_zoom_wheel_enabled = {}\n\
             camera_zoom_mult = {:.3}\n\
             auto_face_target_on_cast = {}\n\
             automatic_job_appearance = {}\n\
             darkknight_chaos_attire = {}\n\
             darkknight_show_helmet = {}\n\
             auto_job_pose = {}\n\
             skill_move_mode = \"{}\"\n\
             skill_short_stop_ms = {}\n\
             enemy_aoe_enabled = {}\n\
             enemy_castbar_enabled = {}\n\
             enemy_aoe_target_only = {}\n\
             enemy_hitbox_diag_enabled = {}\n\
             flying_text_enabled = {}\n\
             flying_text_show_taken = {}\n\
             flying_text_show_action_names = {}\n\
             flying_text_scale = {:.3}\n\
             chat_log_enabled = {}\n\
             chat_log_bg_alpha = {:.3}\n\
             chat_log_height_scale = {:.3}\n\
             combat_pacing_preset = \"{}\"\n\
             poise_resist_auto_attack = {}\n\
             auto_attack_damage_mult = {:.3}\n\
             omen_damage_mult = {:.3}\n\
             player_outgoing_mult = {:.3}\n\
             player_poise_mult = {:.3}\n\
             unlock_all_skills = {}\n\
             hud_desktop_scale = {:.3}\n\
             player_param_bar_enabled = {}\n\
             party_list_enabled = {}\n\
             compass_enabled = {}\n\
             compass_radius_m = {:.1}\n\
             micro_menu_enabled = {}\n\
             quick_item_ref_slot_0 = {}\n\
             quick_item_ref_slot_1 = {}\n\
             quick_item_ref_slot_2 = {}\n",
            s.target_ring_enabled,
            s.positional_sectors_enabled,
            s.target_bar_positional_badge,
            s.target_sound_enabled,
            s.target_select_se_id,
            s.target_tab_se_id,
            s.target_cancel_se_id,
            s.camera_zoom_enabled,
            s.camera_zoom_wheel_enabled,
            s.camera_zoom_mult,
            s.auto_face_target_on_cast,
            s.automatic_job_appearance,
            s.darkknight_chaos_attire,
            s.darkknight_show_helmet,
            s.auto_job_pose,
            s.skill_move_mode.key(),
            s.skill_short_stop_ms,
            s.enemy_aoe_enabled,
            s.enemy_castbar_enabled,
            s.enemy_aoe_target_only,
            s.enemy_hitbox_diag_enabled,
            s.flying_text_enabled,
            s.flying_text_show_taken,
            s.flying_text_show_action_names,
            s.flying_text_scale,
            s.chat_log_enabled,
            s.chat_log_bg_alpha,
            s.chat_log_height_scale,
            s.combat_pacing_preset.key(),
            s.poise_resist_auto_attack,
            s.auto_attack_damage_mult,
            s.omen_damage_mult,
            s.player_outgoing_mult,
            s.player_poise_mult,
            s.unlock_all_skills,
            s.hud_desktop_scale,
            s.player_param_bar_enabled,
            s.party_list_enabled,
            s.compass_enabled,
            s.compass_radius_m,
            s.micro_menu_enabled,
            s.quick_item_ref_slots[0],
            s.quick_item_ref_slots[1],
            s.quick_item_ref_slots[2],
        )
    }

    /// Parse TOML leniently: valid keys are loaded & clamped; malformed lines emit warnings and keep defaults.
    pub fn parse_toml_lenient(text: &str) -> (Self, Vec<String>) {
        let mut prefs = Self::default();
        let mut warnings = Vec::new();
        let mut explicit_preset: Option<CombatPacingPreset> = None;

        for (line_idx, raw_line) in text.lines().enumerate() {
            let line = raw_line.split('#').next().unwrap_or("").trim();
            if line.is_empty() || line.starts_with('[') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                warnings.push(format!("line {}: missing '='", line_idx + 1));
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            match key {
                "target_ring_enabled" => match val {
                    "true" => prefs.target_ring_enabled = true,
                    "false" => prefs.target_ring_enabled = false,
                    _ => warnings.push(format!(
                        "line {}: invalid target_ring_enabled '{val}'",
                        line_idx + 1
                    )),
                },
                "positional_sectors_enabled" => match val {
                    "true" => prefs.positional_sectors_enabled = true,
                    "false" => prefs.positional_sectors_enabled = false,
                    _ => warnings.push(format!(
                        "line {}: invalid positional_sectors_enabled '{val}'",
                        line_idx + 1
                    )),
                },
                "target_bar_positional_badge" => match val {
                    "true" => prefs.target_bar_positional_badge = true,
                    "false" => prefs.target_bar_positional_badge = false,
                    _ => warnings.push(format!(
                        "line {}: invalid target_bar_positional_badge '{val}'",
                        line_idx + 1
                    )),
                },
                "target_sound_enabled" => match val {
                    "true" => prefs.target_sound_enabled = true,
                    "false" => prefs.target_sound_enabled = false,
                    _ => warnings.push(format!(
                        "line {}: invalid target_sound_enabled '{val}'",
                        line_idx + 1
                    )),
                },
                "target_select_se_id" => match val.parse::<u32>() {
                    Ok(id) => prefs.target_select_se_id = id.clamp(1, 80),
                    _ => warnings.push(format!(
                        "line {}: invalid target_select_se_id '{val}'",
                        line_idx + 1
                    )),
                },
                "target_tab_se_id" => match val.parse::<u32>() {
                    Ok(id) => prefs.target_tab_se_id = id.clamp(1, 80),
                    _ => warnings.push(format!(
                        "line {}: invalid target_tab_se_id '{val}'",
                        line_idx + 1
                    )),
                },
                "target_cancel_se_id" => match val.parse::<u32>() {
                    Ok(id) => prefs.target_cancel_se_id = id.clamp(1, 80),
                    _ => warnings.push(format!(
                        "line {}: invalid target_cancel_se_id '{val}'",
                        line_idx + 1
                    )),
                },
                "camera_zoom_enabled" => match val {
                    "true" => prefs.camera_zoom_enabled = true,
                    "false" => prefs.camera_zoom_enabled = false,
                    _ => warnings.push(format!(
                        "line {}: invalid camera_zoom_enabled '{val}'",
                        line_idx + 1
                    )),
                },
                "camera_zoom_wheel_enabled" => match val {
                    "true" => prefs.camera_zoom_wheel_enabled = true,
                    "false" => prefs.camera_zoom_wheel_enabled = false,
                    _ => warnings.push(format!(
                        "line {}: invalid camera_zoom_wheel_enabled '{val}'",
                        line_idx + 1
                    )),
                },
                "camera_zoom_mult" => match val.parse::<f32>() {
                    Ok(num) if num.is_finite() => {
                        prefs.camera_zoom_mult = num.clamp(CAMERA_ZOOM_MIN, CAMERA_ZOOM_MAX);
                    }
                    _ => warnings.push(format!(
                        "line {}: invalid camera_zoom_mult '{val}'",
                        line_idx + 1
                    )),
                },
                "auto_face_target_on_cast" => match val {
                    "true" => prefs.auto_face_target_on_cast = true,
                    "false" => prefs.auto_face_target_on_cast = false,
                    _ => warnings.push(format!(
                        "line {}: invalid auto_face_target_on_cast '{val}'",
                        line_idx + 1
                    )),
                },
                "automatic_job_appearance" => match val {
                    "true" => prefs.automatic_job_appearance = true,
                    "false" => prefs.automatic_job_appearance = false,
                    _ => warnings.push(format!("line {}: invalid automatic_job_appearance '{val}'", line_idx + 1)),
                },
                "darkknight_chaos_attire" => match val {
                    "true" => prefs.darkknight_chaos_attire = true,
                    "false" => prefs.darkknight_chaos_attire = false,
                    _ => warnings.push(format!("line {}: invalid darkknight_chaos_attire '{val}'", line_idx + 1)),
                },
                "darkknight_show_helmet" => match val {
                    "true" => prefs.darkknight_show_helmet = true,
                    "false" => prefs.darkknight_show_helmet = false,
                    _ => warnings.push(format!("line {}: invalid darkknight_show_helmet '{val}'", line_idx + 1)),
                },
                "auto_job_pose" => match val {
                    "true" => prefs.auto_job_pose = true,
                    "false" => prefs.auto_job_pose = false,
                    _ => warnings.push(format!("line {}: invalid auto_job_pose '{val}'", line_idx + 1)),
                },
                "skill_move_mode" => match val {
                    "\"hard_lock\"" | "'hard_lock'" => prefs.skill_move_mode = SkillMoveMode::HardLock,
                    "\"glide\"" | "'glide'" => prefs.skill_move_mode = SkillMoveMode::Glide,
                    _ => warnings.push(format!("line {}: invalid skill_move_mode '{val}'", line_idx + 1)),
                },
                "skill_short_stop_ms" => match val.parse::<i64>() {
                    Ok(ms) => prefs.skill_short_stop_ms = ms.clamp(0, i64::from(SKILL_SHORT_STOP_MAX_MS)) as u32,
                    _ => warnings.push(format!("line {}: invalid skill_short_stop_ms '{val}'", line_idx + 1)),
                },
                "enemy_aoe_enabled" => match val {
                    "true" => prefs.enemy_aoe_enabled = true,
                    "false" => prefs.enemy_aoe_enabled = false,
                    _ => warnings.push(format!(
                        "line {}: invalid enemy_aoe_enabled '{val}'",
                        line_idx + 1
                    )),
                },
                "enemy_castbar_enabled" => match val {
                    "true" => prefs.enemy_castbar_enabled = true,
                    "false" => prefs.enemy_castbar_enabled = false,
                    _ => warnings.push(format!(
                        "line {}: invalid enemy_castbar_enabled '{val}'",
                        line_idx + 1
                    )),
                },
                "enemy_aoe_target_only" => match val {
                    "true" => prefs.enemy_aoe_target_only = true,
                    "false" => prefs.enemy_aoe_target_only = false,
                    _ => warnings.push(format!(
                        "line {}: invalid enemy_aoe_target_only '{val}'",
                        line_idx + 1
                    )),
                },
                "enemy_hitbox_diag_enabled" => match val {
                    "true" => prefs.enemy_hitbox_diag_enabled = true,
                    "false" => prefs.enemy_hitbox_diag_enabled = false,
                    _ => warnings.push(format!(
                        "line {}: invalid enemy_hitbox_diag_enabled '{val}'",
                        line_idx + 1
                    )),
                },
                "flying_text_enabled" => match val {
                    "true" => prefs.flying_text_enabled = true,
                    "false" => prefs.flying_text_enabled = false,
                    _ => warnings.push(format!(
                        "line {}: invalid flying_text_enabled '{val}'",
                        line_idx + 1
                    )),
                },
                "flying_text_show_taken" => match val {
                    "true" => prefs.flying_text_show_taken = true,
                    "false" => prefs.flying_text_show_taken = false,
                    _ => warnings.push(format!(
                        "line {}: invalid flying_text_show_taken '{val}'",
                        line_idx + 1
                    )),
                },
                "flying_text_show_action_names" => match val {
                    "true" => prefs.flying_text_show_action_names = true,
                    "false" => prefs.flying_text_show_action_names = false,
                    _ => warnings.push(format!(
                        "line {}: invalid flying_text_show_action_names '{val}'",
                        line_idx + 1
                    )),
                },
                "flying_text_scale" => match val.parse::<f32>() {
                    Ok(num) if num.is_finite() => {
                        prefs.flying_text_scale =
                            num.clamp(FLYING_TEXT_SCALE_MIN, FLYING_TEXT_SCALE_MAX);
                    }
                    _ => warnings.push(format!(
                        "line {}: invalid flying_text_scale '{val}'",
                        line_idx + 1
                    )),
                },
                "chat_log_enabled" => match val {
                    "true" => prefs.chat_log_enabled = true,
                    "false" => prefs.chat_log_enabled = false,
                    _ => warnings.push(format!(
                        "line {}: invalid chat_log_enabled '{val}'",
                        line_idx + 1
                    )),
                },
                "chat_log_bg_alpha" => match val.parse::<f32>() {
                    Ok(num) if num.is_finite() => {
                        prefs.chat_log_bg_alpha =
                            num.clamp(CHAT_LOG_BG_ALPHA_MIN, CHAT_LOG_BG_ALPHA_MAX);
                    }
                    _ => warnings.push(format!(
                        "line {}: invalid chat_log_bg_alpha '{val}'",
                        line_idx + 1
                    )),
                },
                "chat_log_height_scale" => match val.parse::<f32>() {
                    Ok(num) if num.is_finite() => {
                        prefs.chat_log_height_scale =
                            num.clamp(CHAT_LOG_HEIGHT_SCALE_MIN, CHAT_LOG_HEIGHT_SCALE_MAX);
                    }
                    _ => warnings.push(format!(
                        "line {}: invalid chat_log_height_scale '{val}'",
                        line_idx + 1
                    )),
                },
                "combat_pacing_preset" => {
                    let unquoted = val.trim_matches('"').trim_matches('\'');
                    match CombatPacingPreset::from_key(unquoted) {
                        Some(preset) => {
                            explicit_preset = Some(preset);
                            let pc = preset.to_config();
                            prefs.combat_pacing_preset = preset;
                            if preset != CombatPacingPreset::Custom {
                                prefs.poise_resist_auto_attack = pc.poise_resist_auto_attack;
                                prefs.auto_attack_damage_mult = pc.auto_attack_damage_mult;
                                prefs.omen_damage_mult = pc.omen_damage_mult;
                                prefs.player_outgoing_mult = pc.player_outgoing_mult;
                                prefs.player_poise_mult = pc.player_poise_mult;
                            }
                        }
                        None => warnings.push(format!(
                            "line {}: invalid combat_pacing_preset '{val}'",
                            line_idx + 1
                        )),
                    }
                }
                "poise_resist_auto_attack" => match val {
                    "true" => prefs.poise_resist_auto_attack = true,
                    "false" => prefs.poise_resist_auto_attack = false,
                    _ => warnings.push(format!(
                        "line {}: invalid poise_resist_auto_attack '{val}'",
                        line_idx + 1
                    )),
                },
                "auto_attack_damage_mult" => match val.parse::<f32>() {
                    Ok(num) if num.is_finite() => {
                        prefs.auto_attack_damage_mult =
                            num.clamp(AUTO_ATTACK_MULT_MIN, AUTO_ATTACK_MULT_MAX);
                    }
                    _ => warnings.push(format!(
                        "line {}: invalid auto_attack_damage_mult '{val}'",
                        line_idx + 1
                    )),
                },
                "omen_damage_mult" => match val.parse::<f32>() {
                    Ok(num) if num.is_finite() => {
                        prefs.omen_damage_mult =
                            num.clamp(OMEN_DAMAGE_MULT_MIN, OMEN_DAMAGE_MULT_MAX);
                    }
                    _ => warnings.push(format!(
                        "line {}: invalid omen_damage_mult '{val}'",
                        line_idx + 1
                    )),
                },
                "player_outgoing_mult" => match val.parse::<f32>() {
                    Ok(num) if num.is_finite() => {
                        prefs.player_outgoing_mult =
                            num.clamp(PLAYER_OUTGOING_MULT_MIN, PLAYER_OUTGOING_MULT_MAX);
                    }
                    _ => warnings.push(format!(
                        "line {}: invalid player_outgoing_mult '{val}'",
                        line_idx + 1
                    )),
                },
                "player_poise_mult" => match val.parse::<f32>() {
                    Ok(num) if num.is_finite() => {
                        prefs.player_poise_mult =
                            num.clamp(PLAYER_POISE_MULT_MIN, PLAYER_POISE_MULT_MAX);
                    }
                    _ => warnings.push(format!(
                        "line {}: invalid player_poise_mult '{val}'",
                        line_idx + 1
                    )),
                },
                "unlock_all_skills" => match val {
                    "true" => prefs.unlock_all_skills = true,
                    "false" => prefs.unlock_all_skills = false,
                    _ => warnings.push(format!(
                        "line {}: invalid unlock_all_skills '{val}'",
                        line_idx + 1
                    )),
                },
                "hud_desktop_scale" => match val.parse::<f32>() {
                    Ok(num) if num.is_finite() => {
                        prefs.hud_desktop_scale =
                            num.clamp(HUD_DESKTOP_SCALE_MIN, HUD_DESKTOP_SCALE_MAX);
                    }
                    _ => warnings.push(format!(
                        "line {}: invalid hud_desktop_scale '{val}'",
                        line_idx + 1
                    )),
                },
                "player_param_bar_enabled" => match val {
                    "true" => prefs.player_param_bar_enabled = true,
                    "false" => prefs.player_param_bar_enabled = false,
                    _ => warnings.push(format!(
                        "line {}: invalid player_param_bar_enabled '{val}'",
                        line_idx + 1
                    )),
                },
                "party_list_enabled" => match val {
                    "true" => prefs.party_list_enabled = true,
                    "false" => prefs.party_list_enabled = false,
                    _ => warnings.push(format!(
                        "line {}: invalid party_list_enabled '{val}'",
                        line_idx + 1
                    )),
                },
                "compass_enabled" => match val {
                    "true" => prefs.compass_enabled = true,
                    "false" => prefs.compass_enabled = false,
                    _ => warnings.push(format!(
                        "line {}: invalid compass_enabled '{val}'",
                        line_idx + 1
                    )),
                },
                "compass_radius_m" => match val.parse::<f32>() {
                    Ok(num) if num.is_finite() => {
                        prefs.compass_radius_m =
                            num.clamp(COMPASS_RADIUS_MIN_M, COMPASS_RADIUS_MAX_M);
                    }
                    _ => warnings.push(format!(
                        "line {}: invalid compass_radius_m '{val}'",
                        line_idx + 1
                    )),
                },
                "micro_menu_enabled" => match val {
                    "true" => prefs.micro_menu_enabled = true,
                    "false" => prefs.micro_menu_enabled = false,
                    _ => warnings.push(format!(
                        "line {}: invalid micro_menu_enabled '{val}'",
                        line_idx + 1
                    )),
                },
                "quick_item_ref_slot_0" => match val.parse::<u32>() {
                    Ok(id) => prefs.quick_item_ref_slots[0] = id,
                    _ => warnings.push(format!(
                        "line {}: invalid quick_item_ref_slot_0 '{val}'",
                        line_idx + 1
                    )),
                },
                "quick_item_ref_slot_1" => match val.parse::<u32>() {
                    Ok(id) => prefs.quick_item_ref_slots[1] = id,
                    _ => warnings.push(format!(
                        "line {}: invalid quick_item_ref_slot_1 '{val}'",
                        line_idx + 1
                    )),
                },
                "quick_item_ref_slot_2" => match val.parse::<u32>() {
                    Ok(id) => prefs.quick_item_ref_slots[2] = id,
                    _ => warnings.push(format!(
                        "line {}: invalid quick_item_ref_slot_2 '{val}'",
                        line_idx + 1
                    )),
                },
                _ => {
                    // Ignore unknown and retired preferences silently.
                }
            }
        }

        // Seamless migration for legacy W06e v1 `ffxiv_standard` defaults `(true, 0.50, 1.15, 0.90, 1.50)`
        // so existing user `er_ffxiv_combat.toml` files upgrade automatically to the rebalanced
        // `FfxivStandard` `(true, 0.20, 1.05, 1.65, 3.00)` without overwriting true `Custom` tweaks!
        if explicit_preset == Some(CombatPacingPreset::FfxivStandard)
            && prefs.poise_resist_auto_attack
            && (prefs.auto_attack_damage_mult - 0.50).abs() < 1e-3
            && (prefs.omen_damage_mult - 1.15).abs() < 1e-3
            && (prefs.player_outgoing_mult - 0.90).abs() < 1e-3
            && (prefs.player_poise_mult - 1.50).abs() < 1e-3
        {
            let upgraded = CombatPacingPreset::FfxivStandard.to_config();
            prefs.auto_attack_damage_mult = upgraded.auto_attack_damage_mult;
            prefs.omen_damage_mult = upgraded.omen_damage_mult;
            prefs.player_outgoing_mult = upgraded.player_outgoing_mult;
            prefs.player_poise_mult = upgraded.player_poise_mult;
        }

        (prefs.sanitized(), warnings)
    }

    /// Load combat/camera preferences from `path`, falling back cleanly to `Default` on any error.
    pub fn load_from_path(path: &Path) -> Self {
        if !path.exists() {
            return Self::default();
        }
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(e) => {
                logging::log_warn(&format!(
                    "CombatPreferences read failed at {} ({e}); using defaults.",
                    path.display()
                ));
                return Self::default();
            }
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            logging::log_warn(&format!(
                "CombatPreferences at {} is non-UTF8/corrupt; falling back to defaults.",
                path.display()
            ));
            return Self::default();
        };
        let (prefs, warnings) = Self::parse_toml_lenient(text);
        if !warnings.is_empty() {
            logging::log_warn(&format!(
                "CombatPreferences at {} had {} warning(s): {:?}; applied safe fallback values.",
                path.display(),
                warnings.len(),
                warnings
            ));
        } else {
            logging::log_info(&format!(
                "Loaded CombatPreferences from {}: ring={} pos_sec={} badge={} cam_zoom={}({:.2}x wheel={})",
                path.display(),
                prefs.target_ring_enabled,
                prefs.positional_sectors_enabled,
                prefs.target_bar_positional_badge,
                prefs.camera_zoom_enabled,
                prefs.camera_zoom_mult,
                prefs.camera_zoom_wheel_enabled,
            ));
        }
        prefs
    }

    /// Persist combat/camera preferences to `path`.
    pub fn save_to_path(&self, path: &Path) -> Result<(), String> {
        let body = self.serialize_toml();
        crate::config_io::write_config_atomically(path, body.as_bytes())
            .map_err(|e| format!("write({}) failed: {e}", path.display()))
    }
}

/// Resolve the default local path for `er_ffxiv_combat.toml` (beside `sam_runtime.log` in gitignored `logs/`).
pub fn resolve_combat_config_path() -> PathBuf {
    logging::config_dir().join(COMBAT_CONFIG_FILENAME)
}

#[cfg(test)]
mod tests {
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::*;

    fn unique_temp_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!(
            "era_ffxiv_combat_cfg_test_{}_{}_{}.toml",
            std::process::id(),
            tag,
            nanos
        ))
    }

    #[test]
    fn retired_mmo_short_stop_does_not_change_combat_preferences() {
        let active = "target_ring_enabled = false\nauto_face_target_on_cast = false\ncamera_zoom_mult = 1.25\n";
        let (expected, warnings) = CombatPreferences::parse_toml_lenient(active);
        assert!(warnings.is_empty());
        let expected = expected.serialize_toml();

        for value in ["0", "125", "1500", "\"legacy\""] {
            let config = format!("{active}mmo_short_stop_ms = {value}\n");
            let (prefs, warnings) = CombatPreferences::parse_toml_lenient(&config);
            assert!(warnings.is_empty(), "legacy value {value}: {warnings:?}");
            assert_eq!(prefs.serialize_toml(), expected, "legacy value {value}");
            assert!(!prefs.target_ring_enabled);
            assert!(!prefs.auto_face_target_on_cast);
            assert_eq!(prefs.camera_zoom_mult, 1.25);
        }
        assert!(!expected.lines().any(|line| line.starts_with("mmo_short_stop_ms =")));
    }

    #[test]
    fn skill_move_preferences_default_and_clamp() {
        let (defaults, warnings) = CombatPreferences::parse_toml_lenient("");
        assert!(warnings.is_empty());
        assert_eq!(defaults.skill_move_mode, SkillMoveMode::HardLock);
        assert_eq!(defaults.skill_short_stop_ms, 125);
        assert!(defaults.serialize_toml().contains("skill_move_mode = \"hard_lock\"\n"));

        for (raw, expected) in [(-1, 0), (0, 0), (125, 125), (1500, 1500), (1501, 1500)] {
            let text = format!("skill_move_mode = \"glide\"\nskill_short_stop_ms = {raw}\n");
            let (prefs, warnings) = CombatPreferences::parse_toml_lenient(&text);
            assert!(warnings.is_empty());
            assert_eq!(prefs.skill_move_mode, SkillMoveMode::Glide);
            assert_eq!(prefs.skill_short_stop_ms, expected);
            assert_eq!(CombatPreferences::parse_toml_lenient(&prefs.serialize_toml()), (prefs, Vec::new()));
        }

        let (invalid, warnings) = CombatPreferences::parse_toml_lenient(
            "skill_move_mode = \"unknown\"\nskill_short_stop_ms = 0.125\n",
        );
        assert_eq!(invalid, defaults);
        assert_eq!(warnings.len(), 2);
        let oversized = CombatPreferences { skill_short_stop_ms: u32::MAX, ..defaults };
        assert_eq!(oversized.sanitized().skill_short_stop_ms, 1500);
    }

    #[test]
    fn combat_preferences_round_trip_persists_and_restores_cleanly() {
        let path = unique_temp_path("roundtrip");
        let saved = CombatPreferences {
            target_ring_enabled: false,
            positional_sectors_enabled: true,
            target_bar_positional_badge: false,
            target_sound_enabled: true,
            target_select_se_id: 4,
            target_tab_se_id: 3,
            target_cancel_se_id: 2,
            camera_zoom_enabled: true,
            camera_zoom_wheel_enabled: false,
            camera_zoom_mult: 1.42,
            auto_face_target_on_cast: false,
            automatic_job_appearance: true,
            darkknight_chaos_attire: false,
            darkknight_show_helmet: false,
            auto_job_pose: false,
            skill_move_mode: SkillMoveMode::Glide,
            skill_short_stop_ms: 0,
            enemy_aoe_enabled: false,
            enemy_castbar_enabled: true,
            enemy_aoe_target_only: true,
            enemy_hitbox_diag_enabled: true,
            flying_text_enabled: false,
            flying_text_show_taken: false,
            flying_text_show_action_names: false,
            flying_text_scale: 1.35,
            chat_log_enabled: false,
            chat_log_bg_alpha: 0.45,
            chat_log_height_scale: 1.25,
            combat_pacing_preset: CombatPacingPreset::SavageHighThreat,
            poise_resist_auto_attack: true,
            auto_attack_damage_mult: 0.65,
            omen_damage_mult: 1.35,
            player_outgoing_mult: 0.80,
            player_poise_mult: 1.25,
            unlock_all_skills: true,
            hud_desktop_scale: 1.12,
            player_param_bar_enabled: false,
            party_list_enabled: false,
            compass_enabled: false,
            compass_radius_m: 48.0,
            micro_menu_enabled: false,
            quick_item_ref_slots: [2000, 1005, 0],
        };
        saved.save_to_path(&path).expect("save combat config");
        let loaded = CombatPreferences::load_from_path(&path);
        let _ = fs::remove_file(&path);

        assert_eq!(loaded.hud_desktop_scale, 1.12);
        assert_eq!(loaded.player_param_bar_enabled, false);
        assert_eq!(loaded.party_list_enabled, false);
        assert_eq!(loaded.compass_enabled, false);
        assert!((loaded.compass_radius_m - 48.0).abs() < 1e-3);
        assert_eq!(loaded.micro_menu_enabled, false);
        assert_eq!(loaded.quick_item_ref_slots, [2000, 1005, 0]);

        assert_eq!(loaded.target_ring_enabled, false);
        assert_eq!(loaded.positional_sectors_enabled, true);
        assert_eq!(loaded.target_bar_positional_badge, false);
        assert_eq!(loaded.target_sound_enabled, true);
        // Target UI SE IDs are strictly locked to authentic FFXIV #15 (Select/Tab) & #16 (Cancel).
        assert_eq!(loaded.target_select_se_id, 15);
        assert_eq!(loaded.target_tab_se_id, 15);
        assert_eq!(loaded.target_cancel_se_id, 16);
        assert_eq!(loaded.camera_zoom_enabled, true);
        assert_eq!(loaded.camera_zoom_wheel_enabled, false);
        assert!((loaded.camera_zoom_mult - 1.42).abs() < 1e-3);
        assert_eq!(loaded.auto_face_target_on_cast, false);
        assert!(loaded.automatic_job_appearance);
        assert!(!loaded.darkknight_chaos_attire);
        assert!(!loaded.darkknight_show_helmet);
        assert!(!loaded.auto_job_pose);
        assert_eq!(loaded.skill_move_mode, SkillMoveMode::Glide);
        assert_eq!(loaded.skill_short_stop_ms, 0);
        assert_eq!(loaded.enemy_aoe_enabled, false);
        assert_eq!(loaded.enemy_castbar_enabled, true);
        assert_eq!(loaded.enemy_aoe_target_only, true);
        assert_eq!(loaded.enemy_hitbox_diag_enabled, true);
        assert_eq!(loaded.flying_text_enabled, false);
        assert_eq!(loaded.flying_text_show_taken, false);
        assert_eq!(loaded.flying_text_show_action_names, false);
        assert!((loaded.flying_text_scale - 1.35).abs() < 1e-3);
        assert_eq!(loaded.chat_log_enabled, false);
        assert!((loaded.chat_log_bg_alpha - 0.45).abs() < 1e-3);
        assert!((loaded.chat_log_height_scale - 1.25).abs() < 1e-3);
        assert_eq!(loaded.combat_pacing_preset, CombatPacingPreset::SavageHighThreat);
        assert_eq!(loaded.poise_resist_auto_attack, true);
        assert!((loaded.auto_attack_damage_mult - 0.65).abs() < 1e-3);
        assert!((loaded.omen_damage_mult - 1.35).abs() < 1e-3);
        assert!((loaded.player_outgoing_mult - 0.80).abs() < 1e-3);
        assert!((loaded.player_poise_mult - 1.25).abs() < 1e-3);

        // Backwards compatibility: W06a–W06d config without W06e keys defaults cleanly to FfxivStandard
        let (legacy, warns) = CombatPreferences::parse_toml_lenient("target_ring_enabled = true\ncamera_zoom_mult = 1.25\n");
        assert!(warns.is_empty());
        assert_eq!(legacy.auto_face_target_on_cast, true);
        assert!(!legacy.automatic_job_appearance);
        assert!(legacy.darkknight_chaos_attire);
        assert!(legacy.darkknight_show_helmet);
        assert!(legacy.auto_job_pose);
        assert_eq!(legacy.enemy_aoe_enabled, true);
        assert_eq!(legacy.enemy_castbar_enabled, true);
        assert_eq!(legacy.enemy_aoe_target_only, false);
        assert_eq!(legacy.enemy_hitbox_diag_enabled, false);
        assert_eq!(legacy.flying_text_enabled, true);
        assert_eq!(legacy.flying_text_show_taken, true);
        assert_eq!(legacy.flying_text_show_action_names, true);
        assert!((legacy.flying_text_scale - FLYING_TEXT_SCALE_DEFAULT).abs() < 1e-6);
        assert_eq!(legacy.chat_log_enabled, true);
        assert!((legacy.chat_log_bg_alpha - CHAT_LOG_BG_ALPHA_DEFAULT).abs() < 1e-6);
        assert!((legacy.chat_log_height_scale - CHAT_LOG_HEIGHT_SCALE_DEFAULT).abs() < 1e-6);
        assert_eq!(legacy.combat_pacing_preset, CombatPacingPreset::FfxivStandard);
        assert_eq!(legacy.poise_resist_auto_attack, true);
        assert!((legacy.auto_attack_damage_mult - 0.20).abs() < 1e-6);
        assert!((legacy.omen_damage_mult - 1.05).abs() < 1e-6);
        assert!((legacy.player_outgoing_mult - 1.65).abs() < 1e-6);
        assert!((legacy.player_poise_mult - 3.00).abs() < 1e-6);
        assert_eq!(legacy.target_select_se_id, 15);
        assert_eq!(legacy.target_tab_se_id, 15);
        assert_eq!(legacy.target_cancel_se_id, 16);

        // Legacy W06e v1 `ffxiv_standard` TOML auto-upgrades cleanly to new FfxivStandard defaults
        let (migrated, mig_warns) = CombatPreferences::parse_toml_lenient(
            "combat_pacing_preset = \"ffxiv_standard\"\npoise_resist_auto_attack = true\nauto_attack_damage_mult = 0.500\nomen_damage_mult = 1.150\nplayer_outgoing_mult = 0.900\nplayer_poise_mult = 1.500\n",
        );
        assert!(mig_warns.is_empty());
        assert_eq!(migrated.combat_pacing_preset, CombatPacingPreset::FfxivStandard);
        assert!((migrated.auto_attack_damage_mult - 0.20).abs() < 1e-6);
        assert!((migrated.omen_damage_mult - 1.05).abs() < 1e-6);
        assert!((migrated.player_outgoing_mult - 1.65).abs() < 1e-6);
        assert!((migrated.player_poise_mult - 3.00).abs() < 1e-6);

        // Preset-only TOML ("vanilla_souls") populates exact 1.00x passthrough values
        let (van, van_warns) = CombatPreferences::parse_toml_lenient("combat_pacing_preset = \"vanilla_souls\"\n");
        assert!(van_warns.is_empty());
        assert!(van.combat_pacing_config().is_vanilla_passthrough());
        assert_eq!(van.combat_pacing_preset, CombatPacingPreset::VanillaSouls);
    }

    #[test]
    fn missing_corrupt_nan_and_out_of_range_combat_configs_fallback_safely() {
        let missing = unique_temp_path("missing");
        let _ = fs::remove_file(&missing);
        assert_eq!(
            CombatPreferences::load_from_path(&missing),
            CombatPreferences::default()
        );

        let binary_path = unique_temp_path("binary");
        fs::write(&binary_path, [0xFFu8, 0xFE, 0x00, 0x80]).unwrap();
        assert_eq!(
            CombatPreferences::load_from_path(&binary_path),
            CombatPreferences::default()
        );
        let _ = fs::remove_file(&binary_path);

        let bad_toml = "\
            # malformed\n\
            broken_line_no_eq\n\
            target_ring_enabled = maybe\n\
            camera_zoom_mult = NaN\n\
            camera_zoom_wheel_enabled = false\n\
            future_key = 999\n";
        let (parsed, warnings) = CombatPreferences::parse_toml_lenient(bad_toml);
        assert_eq!(warnings.len(), 3);
        assert_eq!(parsed.target_ring_enabled, true);
        assert_eq!(parsed.camera_zoom_wheel_enabled, false);
        assert!((parsed.camera_zoom_mult - CAMERA_ZOOM_DEFAULT).abs() < 1e-6);

        // Out-of-range zoom & W06c sliders clamp strictly to safe bounds
        let (clamped_hi, _) = CombatPreferences::parse_toml_lenient(
            "camera_zoom_mult = 9.0\nflying_text_scale = 9.0\nchat_log_bg_alpha = 2.0\nchat_log_height_scale = 4.0\n",
        );
        assert!((clamped_hi.camera_zoom_mult - CAMERA_ZOOM_MAX).abs() < 1e-6);
        assert!((clamped_hi.flying_text_scale - FLYING_TEXT_SCALE_MAX).abs() < 1e-6);
        assert!((clamped_hi.chat_log_bg_alpha - CHAT_LOG_BG_ALPHA_MAX).abs() < 1e-6);
        assert!((clamped_hi.chat_log_height_scale - CHAT_LOG_HEIGHT_SCALE_MAX).abs() < 1e-6);
        let (clamped_lo, _) = CombatPreferences::parse_toml_lenient(
            "camera_zoom_mult = 0.2\nflying_text_scale = 0.1\nchat_log_bg_alpha = 0.0\nchat_log_height_scale = 0.1\n",
        );
        assert!((clamped_lo.camera_zoom_mult - CAMERA_ZOOM_MIN).abs() < 1e-6);
        assert!((clamped_lo.flying_text_scale - FLYING_TEXT_SCALE_MIN).abs() < 1e-6);
        assert!((clamped_lo.chat_log_bg_alpha - CHAT_LOG_BG_ALPHA_MIN).abs() < 1e-6);
        assert!((clamped_lo.chat_log_height_scale - CHAT_LOG_HEIGHT_SCALE_MIN).abs() < 1e-6);

        // W07c Gate b: unlock_all_skills defaults false and persists cleanly
        assert!(!CombatPreferences::default().unlock_all_skills);
        let mut custom = CombatPreferences::default();
        custom.unlock_all_skills = true;
        let toml = custom.serialize_toml();
        let (rt, warns) = CombatPreferences::parse_toml_lenient(&toml);
        assert!(warns.is_empty());
        assert!(rt.unlock_all_skills);
    }
}
