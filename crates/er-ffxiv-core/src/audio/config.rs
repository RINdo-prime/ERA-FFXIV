//! Persistent local audio preferences (`er_ffxiv_audio.toml`) stored beside runtime logs (`W05b` Gate b).
//!
//! - Zero external crates (pure Rust lenient TOML parser & serializer).
//! - Stored strictly in the gitignored `logs/` directory (never inside Steam game files, never committed to Git).
//! - 100% fault-tolerant: missing, truncated, corrupted, non-UTF8, or out-of-range files safely fall back
//!   to clean defaults without panicking or disrupting gameplay.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::logging;

use super::bgm_catalog::Theme;
use super::mixer::{DEFAULT_MASTER_VOLUME, DEFAULT_UI_CUE_VOLUME};

pub const AUDIO_CONFIG_FILENAME: &str = "er_ffxiv_audio.toml";

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BgmPreferences {
    pub enabled: bool,
    pub volume: f32,
    pub crossfade: f32,
    pub theme: Theme,
    pub keep_on_vanilla_weapon: bool,
    pub overworld_combat: bool,
    pub vanilla_music_volume_backup: Option<u8>,
    pub vanilla_music_volume_claimed: bool,
}

impl Default for BgmPreferences {
    fn default() -> Self {
        Self {
            enabled: true, volume: 0.55, crossfade: 1.5, theme: Theme::default(),
            keep_on_vanilla_weapon: false, overworld_combat: false,
            vanilla_music_volume_backup: None, vanilla_music_volume_claimed: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AudioPreferences {
    /// Master volume in `0.0..=1.0` (default `0.40` = 40%).
    pub master_volume: f32,
    /// User explicit mute toggle from `[F10]` panel (default `false`).
    pub user_muted: bool,
    /// Enable authentic gauge/proc UI chime cues (default `true`).
    pub ui_cue_enabled: bool,
    /// Relative volume multiplier for gauge/proc UI cues in `0.0..=1.0` (default `0.65` = 65%).
    pub ui_cue_volume: f32,
    pub bgm: BgmPreferences,
}

impl Default for AudioPreferences {
    fn default() -> Self {
        Self {
            master_volume: DEFAULT_MASTER_VOLUME,
            user_muted: false,
            ui_cue_enabled: true,
            ui_cue_volume: DEFAULT_UI_CUE_VOLUME,
            bgm: BgmPreferences::default(),
        }
    }
}

impl AudioPreferences {
    /// Clamp all numeric fields into valid finite bounds.
    pub fn sanitized(self) -> Self {
        let def = Self::default();
        Self {
            master_volume: if self.master_volume.is_finite() {
                self.master_volume.clamp(0.0, 1.0)
            } else {
                def.master_volume
            },
            user_muted: self.user_muted,
            ui_cue_enabled: self.ui_cue_enabled,
            ui_cue_volume: if self.ui_cue_volume.is_finite() {
                self.ui_cue_volume.clamp(0.0, 1.0)
            } else {
                def.ui_cue_volume
            },
            bgm: BgmPreferences {
                volume: if self.bgm.volume.is_finite() { self.bgm.volume.clamp(0.0, 1.0) } else { def.bgm.volume },
                crossfade: if self.bgm.crossfade.is_finite() { self.bgm.crossfade.clamp(1.0, 2.0) } else { def.bgm.crossfade },
                vanilla_music_volume_backup: self.bgm.vanilla_music_volume_backup.filter(|n| (1..=10).contains(n)),
                ..self.bgm
            },
        }
    }

    /// Serialize to a clean, human-editable TOML file.
    pub fn serialize_toml(&self) -> String {
        let s = self.sanitized();
        format!(
            "# ERA-FFXIV local audio preferences (auto-saved by [F10] panel; gitignored)\n\
             master_volume = {:.3}\n\
             user_muted = {}\n\
             ui_cue_enabled = {}\n\
             ui_cue_volume = {:.3}\n\
             bgm_enabled = {}\n\
             bgm_volume = {:.3}\n\
             bgm_crossfade_seconds = {:.3}\n\
             bgm_theme = \"{}\"\n\
             keep_bgm_on_vanilla_weapon = {}\n\
             bgm_overworld_combat = {}\n\
             vanilla_music_volume_backup = {}\n\
             vanilla_music_volume_claimed = {}\n",
            s.master_volume, s.user_muted, s.ui_cue_enabled, s.ui_cue_volume,
            s.bgm.enabled, s.bgm.volume, s.bgm.crossfade, s.bgm.theme.key(),
            s.bgm.keep_on_vanilla_weapon, s.bgm.overworld_combat,
            s.bgm.vanilla_music_volume_backup.unwrap_or(0), s.bgm.vanilla_music_volume_claimed,
        )
    }

    /// Parse TOML leniently: valid keys are loaded and clamped; invalid/corrupted lines fall back
    /// to safe defaults and emit human-readable warning strings.
    pub fn parse_toml_lenient(text: &str) -> (Self, Vec<String>) {
        let mut prefs = Self::default();
        let mut warnings = Vec::new();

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
                "master_volume" => match val.parse::<f32>() {
                    Ok(num) if num.is_finite() => prefs.master_volume = num.clamp(0.0, 1.0),
                    _ => warnings.push(format!("line {}: invalid master_volume '{val}'", line_idx + 1)),
                },
                "user_muted" => match val {
                    "true" => prefs.user_muted = true,
                    "false" => prefs.user_muted = false,
                    _ => warnings.push(format!("line {}: invalid user_muted '{val}'", line_idx + 1)),
                },
                "ui_cue_enabled" => match val {
                    "true" => prefs.ui_cue_enabled = true,
                    "false" => prefs.ui_cue_enabled = false,
                    _ => warnings.push(format!("line {}: invalid ui_cue_enabled '{val}'", line_idx + 1)),
                },
                "ui_cue_volume" => match val.parse::<f32>() {
                    Ok(num) if num.is_finite() => prefs.ui_cue_volume = num.clamp(0.0, 1.0),
                    _ => warnings.push(format!("line {}: invalid ui_cue_volume '{val}'", line_idx + 1)),
                },
                "bgm_enabled" => prefs.bgm.enabled = val.parse().unwrap_or(prefs.bgm.enabled),
                "bgm_volume" => prefs.bgm.volume = val.parse().unwrap_or(prefs.bgm.volume),
                "bgm_crossfade_seconds" => prefs.bgm.crossfade = val.parse().unwrap_or(prefs.bgm.crossfade),
                "bgm_theme" => prefs.bgm.theme = Theme::parse(val).unwrap_or_default(),
                "keep_bgm_on_vanilla_weapon" => prefs.bgm.keep_on_vanilla_weapon = val.parse().unwrap_or(false),
                "bgm_overworld_combat" => prefs.bgm.overworld_combat = val.parse().unwrap_or(false),
                "vanilla_music_volume_backup" => prefs.bgm.vanilla_music_volume_backup = val.parse().ok(),
                "vanilla_music_volume_claimed" => prefs.bgm.vanilla_music_volume_claimed = val.parse().unwrap_or(false),
                _ => {
                    // Forward-compatible: ignore unknown future keys silently.
                }
            }
        }

        (prefs.sanitized(), warnings)
    }

    /// Load audio preferences from `path`, falling back cleanly to `Default` on any missing/corrupt file.
    pub fn load_from_path(path: &Path) -> Self {
        if !path.exists() {
            return Self::default();
        }
        let bytes = match fs::read(path) {
            Ok(b) => b,
            Err(e) => {
                logging::log_warn(&format!(
                    "AudioPreferences read failed at {} ({e}); using defaults.",
                    path.display()
                ));
                return Self::default();
            }
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            logging::log_warn(&format!(
                "AudioPreferences at {} is non-UTF8/corrupt; falling back to defaults.",
                path.display()
            ));
            return Self::default();
        };
        let (prefs, warnings) = Self::parse_toml_lenient(text);
        if !warnings.is_empty() {
            logging::log_warn(&format!(
                "AudioPreferences at {} had {} warning(s): {:?}; applied safe fallback values.",
                path.display(),
                warnings.len(),
                warnings
            ));
        } else {
            logging::log_info(&format!(
                "Loaded AudioPreferences from {}: master={:.0}% muted={} ui_cue={}({:.0}%)",
                path.display(),
                prefs.master_volume * 100.0,
                prefs.user_muted,
                prefs.ui_cue_enabled,
                prefs.ui_cue_volume * 100.0,
            ));
        }
        prefs
    }

    /// Persist audio preferences to `path` (creates parent directory if needed).
    pub fn save_to_path(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create_dir_all({}) failed: {e}", parent.display()))?;
        }
        let body = self.serialize_toml();
        let pending = path.with_extension(format!("{}.tmp", std::process::id()));
        let result = (|| {
            let mut file = fs::File::create(&pending)?;
            file.write_all(body.as_bytes())?;
            file.sync_all()?;
            drop(file);
            fs::rename(&pending, path)
        })();
        if let Err(error) = result {
            let _ = fs::remove_file(pending);
            return Err(format!("write({}) failed: {error}", path.display()));
        }
        Ok(())
    }
}

/// Resolve the default local path for `er_ffxiv_audio.toml` (beside `sam_runtime.log` in gitignored `logs/`).
pub fn resolve_audio_config_path() -> PathBuf {
    logging::config_dir().join(AUDIO_CONFIG_FILENAME)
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
            "era_ffxiv_audio_cfg_test_{}_{}_{}.toml",
            std::process::id(),
            tag,
            nanos
        ))
    }

    #[test]
    fn audio_preferences_round_trip_persists_and_restores_cleanly() {
        let path = unique_temp_path("roundtrip");
        let saved = AudioPreferences {
            master_volume: 0.72,
            user_muted: true,
            ui_cue_enabled: false,
            ui_cue_volume: 0.35,
            bgm: BgmPreferences {
                theme: Theme::Endwalker,
                vanilla_music_volume_backup: Some(7),
                vanilla_music_volume_claimed: true,
                ..BgmPreferences::default()
            },
        };
        saved.save_to_path(&path).expect("save audio config");
        // Claim updates must replace the previous file, including on Windows.
        let claimed = AudioPreferences {
            bgm: BgmPreferences { vanilla_music_volume_backup: Some(8), ..saved.bgm },
            ..saved
        };
        claimed.save_to_path(&path).expect("replace existing audio config");
        let loaded = AudioPreferences::load_from_path(&path);
        let _ = fs::remove_file(&path);

        assert!((loaded.master_volume - 0.72).abs() < 1e-3);
        assert_eq!(loaded.user_muted, true);
        assert_eq!(loaded.ui_cue_enabled, false);
        assert!((loaded.ui_cue_volume - 0.35).abs() < 1e-3);
        assert_eq!(loaded.bgm, claimed.bgm);
    }

    #[test]
    fn missing_corrupt_nan_and_out_of_range_configs_fallback_safely_without_panic() {
        // 1. Missing file -> exact default
        let missing = unique_temp_path("missing");
        let _ = fs::remove_file(&missing);
        assert_eq!(AudioPreferences::load_from_path(&missing), AudioPreferences::default());

        // 2. Non-UTF8 binary garbage -> exact default
        let binary_path = unique_temp_path("binary");
        fs::write(&binary_path, [0xFFu8, 0xFE, 0x00, 0x80, 0x99]).unwrap();
        assert_eq!(AudioPreferences::load_from_path(&binary_path), AudioPreferences::default());
        let _ = fs::remove_file(&binary_path);

        // 3. Corrupted / NaN / out-of-range fields -> clamp valid, fallback invalid
        let bad_toml = "\
            # corrupted config\n\
            not_even_a_kv_pair\n\
            master_volume = NaN\n\
            user_muted = maybe\n\
            ui_cue_enabled = false\n\
            ui_cue_volume = 999.0\n\
            unknown_future_key = 42\n";
        let (parsed, warnings) = AudioPreferences::parse_toml_lenient(bad_toml);
        assert_eq!(warnings.len(), 3);
        assert!((parsed.master_volume - DEFAULT_MASTER_VOLUME).abs() < 1e-6);
        assert_eq!(parsed.user_muted, false);
        assert_eq!(parsed.ui_cue_enabled, false);
        assert!((parsed.ui_cue_volume - 1.0).abs() < 1e-6);
        assert_eq!(parsed.bgm.theme, Theme::ExpansionChronicle);
    }

    #[test]
    fn legacy_classic_mix_theme_remains_backward_compatible() {
        let legacy_toml = "bgm_enabled = true\nbgm_theme = \"ClassicMix\"\n";
        let (parsed, warnings) = AudioPreferences::parse_toml_lenient(legacy_toml);
        assert!(warnings.is_empty());
        assert_eq!(parsed.bgm.theme, Theme::ClassicMix);

        let default_prefs = AudioPreferences::default();
        assert_eq!(default_prefs.bgm.theme, Theme::ExpansionChronicle);
    }
}
