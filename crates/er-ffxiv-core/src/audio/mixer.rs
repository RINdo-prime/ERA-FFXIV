//! Pure-Rust multi-voice stereo mixer, soft limiter, 140ms roll fade-out, and `ActionTimeline`-synced
//! skill audio scheduler (`W04a` Gate c).
//!
//! Completely decoupled from Win32 WASAPI I/O so all mixing, limiting, fade-out, detached immunity,
//! and timeline scheduling behaviors are exhaustively unit-tested offline.

use std::sync::Arc;

use crate::timeline::{ActionTimeline, TIMELINE_FPS};

use super::bgm_deck::BgmDeck;
use super::cache::LoadedSkillAudio;
use super::scd::DecodedScdClip;

/// Hard voice cap prevents runaway CPU/distortion under extreme rapid cast spam.
pub const MAX_CONCURRENT_VOICES: usize = 32;
/// Default master volume (40% calibrated for comfortable mix alongside Elden Ring game audio).
pub const DEFAULT_MASTER_VOLUME: f32 = 0.40;
/// Default relative volume for job gauge / UI cues (80% of skill SFX so authentic chimes cut through combat cleanly).
pub const DEFAULT_UI_CUE_VOLUME: f32 = 0.80;
/// Same-clip micro-debounce window (40ms): suppresses duplicate phase-aligned triggers of the exact
/// same cached `.scd` clip within 40ms to eliminate +6dB clipping spikes during burst combat.
pub const SAME_CLIP_DEBOUNCE_SEC: f32 = 0.040;
/// Smooth perceptual roll fade-out duration (240 ms with quadratic curve: -12 dB by 120 ms, silent by 240 ms).
pub const AUDIO_ROLL_FADE_SEC: f32 = 0.24;
/// Crisp anti-pop fade-out duration (50 ms) when interrupting or completing a cast-charge loop.
pub const AUDIO_CAST_STOP_FADE_SEC: f32 = 0.05;
/// Smooth dormancy fade-out duration (120 ms) when switching away to an unadapted weapon.
pub const AUDIO_DORMANCY_FADE_SEC: f32 = 0.12;
/// Anti-pop gain ramp duration (15ms) for F8/Esc mute and volume changes.
const GAIN_RAMP_SEC: f32 = 0.015;
/// Fast anti-pop stop fade (20ms) when exiting world or tripping fault.
const STOP_ALL_FADE_SEC: f32 = 0.020;

/// Logical audio bus category for loudness hierarchy and independent UI cue controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AudioCategory {
    #[default]
    Skill,
    UiCue,
}

/// Non-blocking control messages sent from the game/overlay thread to the WASAPI audio thread.
#[derive(Debug, Clone)]
pub enum AudioCommand {
    PlayClip {
        cast_id: u64,
        clip: Arc<DecodedScdClip>,
        detached: bool,
        gain: f32,
        category: AudioCategory,
    },
    /// Smoothly fade out all non-detached voices over 240ms on player dodge roll.
    FadeOutRoll,
    /// Smoothly fade out all voices belonging to a specific cast (e.g. cast interrupt or draw completion).
    FadeOutCast { cast_id: u64, fade_sec: f32 },
    /// Smoothly fade out ALL active voices (including detached/UI) over `fade_sec` (weapon-swap dormancy).
    FadeOutAll { fade_sec: f32 },
    /// Quick 20ms anti-pop stop of all voices (world exit / fault).
    StopAll,
    /// Set user master volume (clamped to `0.0..=1.5`).
    SetMasterVolume(f32),
    /// Configure gauge/UI cue enable toggle and relative volume multiplier (`0.0..=1.0`).
    SetUiCueSettings { enabled: bool, volume: f32 },
    /// Update composite mute state (user F10 checkbox, F8 overlay hide, Esc system menu).
    SetMuteState {
        user_muted: bool,
        f8_hidden: bool,
        menu_open: bool,
    },
    /// Cleanly exit the background WASAPI thread.
    Shutdown,
}

#[derive(Debug, Clone)]
struct ActiveVoice {
    cast_id: u64,
    detached: bool,
    category: AudioCategory,
    clip: Arc<DecodedScdClip>,
    /// Fractional sample-frame position in `clip.sample_rate`.
    pos_frames: f64,
    gain: f32,
    fading_out: bool,
    fade_progress: f32,
    fade_duration_sec: f32,
}

/// Smooth soft-knee limiter: 1:1 linear below `0.85`, smooth asymptotic compression into `[-0.98, 0.98]`.
#[inline]
pub fn soft_limit(x: f32) -> f32 {
    if !x.is_finite() {
        return 0.0;
    }
    const KNEE: f32 = 0.85;
    const CEIL: f32 = 0.98;
    let ax = x.abs();
    if ax <= KNEE {
        x
    } else {
        let excess = ax - KNEE;
        let head = CEIL - KNEE;
        let compressed = KNEE + head * (excess / (excess + head));
        compressed.copysign(x)
    }
}

/// Pure-Rust real-time stereo audio mixer executed exclusively on the background audio thread.
pub struct AudioMixer {
    voices: Vec<ActiveVoice>,
    bgm: Option<BgmDeck>,
    master_volume: f32,
    ui_cue_enabled: bool,
    ui_cue_volume: f32,
    user_muted: bool,
    f8_hidden: bool,
    menu_open: bool,
    current_gain: f32,
    current_bus_scale: f32,
    total_played: u64,
    debounced_clips: u64,
    roll_fades: u64,
}

impl Default for AudioMixer {
    fn default() -> Self {
        Self::new()
    }
}

impl AudioMixer {
    pub fn new() -> Self {
        Self {
            voices: Vec::with_capacity(MAX_CONCURRENT_VOICES),
            bgm: None,
            master_volume: DEFAULT_MASTER_VOLUME,
            ui_cue_enabled: true,
            ui_cue_volume: DEFAULT_UI_CUE_VOLUME,
            user_muted: false,
            f8_hidden: false,
            menu_open: false,
            current_gain: DEFAULT_MASTER_VOLUME,
            current_bus_scale: 1.0,
            total_played: 0,
            debounced_clips: 0,
            roll_fades: 0,
        }
    }

    pub fn active_voice_count(&self) -> usize {
        self.voices.len()
    }

    pub(super) fn with_bgm(mut self, bgm: Option<BgmDeck>) -> Self {
        self.bgm = bgm;
        self
    }

    fn mix_bgm_and_limit(&mut self, output: &mut [f32], rate: u32) {
        if let Some(deck) = &mut self.bgm {
            deck.mix(output, rate);
        }
        for sample in output {
            *sample = soft_limit(*sample);
        }
    }

    pub fn total_played(&self) -> u64 {
        self.total_played
    }

    pub fn debounced_clips(&self) -> u64 {
        self.debounced_clips
    }

    pub fn roll_fades(&self) -> u64 {
        self.roll_fades
    }

    pub fn is_effectively_muted(&self) -> bool {
        self.user_muted || self.f8_hidden || self.menu_open
    }

    pub fn target_gain(&self) -> f32 {
        if self.is_effectively_muted() {
            0.0
        } else {
            self.master_volume
        }
    }

    /// Apply a single control command. Returns `true` if `Shutdown` was requested.
    pub fn apply_command(&mut self, cmd: AudioCommand) -> bool {
        match cmd {
            AudioCommand::PlayClip {
                cast_id,
                clip,
                detached,
                gain,
                category,
            } => {
                if clip.frame_count() == 0 {
                    return false;
                }
                if category == AudioCategory::UiCue && (!self.ui_cue_enabled || self.ui_cue_volume <= 0.001) {
                    return false;
                }
                // Same-clip micro-debounce: suppress phase-aligned duplicate triggers of the exact
                // same cached Arc<DecodedScdClip> within 40ms to prevent +6 dB burst clipping.
                let is_duplicate_burst = self.voices.iter().any(|v| {
                    !v.fading_out
                        && Arc::ptr_eq(&v.clip, &clip)
                        && (v.pos_frames / (v.clip.sample_rate.max(1) as f64))
                            < (SAME_CLIP_DEBOUNCE_SEC as f64)
                });
                if is_duplicate_burst {
                    self.debounced_clips = self.debounced_clips.saturating_add(1);
                    return false;
                }
                if self.voices.len() >= MAX_CONCURRENT_VOICES {
                    // Prefer evicting the oldest already-fading voice before stealing an active voice.
                    if let Some(fading_idx) = self.voices.iter().position(|v| v.fading_out) {
                        self.voices.remove(fading_idx);
                    } else {
                        self.voices.remove(0);
                    }
                }
                self.voices.push(ActiveVoice {
                    cast_id,
                    detached,
                    category,
                    clip,
                    pos_frames: 0.0,
                    gain: gain.clamp(0.0, 2.0),
                    fading_out: false,
                    fade_progress: 0.0,
                    fade_duration_sec: AUDIO_ROLL_FADE_SEC,
                });
                self.total_played = self.total_played.saturating_add(1);
            }
            AudioCommand::FadeOutRoll => {
                let mut faded_any = false;
                for v in &mut self.voices {
                    if !v.detached && !v.fading_out {
                        v.fading_out = true;
                        v.fade_duration_sec = AUDIO_ROLL_FADE_SEC;
                        faded_any = true;
                    }
                }
                if faded_any {
                    self.roll_fades = self.roll_fades.saturating_add(1);
                }
            }
            AudioCommand::FadeOutCast { cast_id, fade_sec } => {
                let dur = fade_sec.clamp(0.015, 1.0);
                for v in &mut self.voices {
                    if v.cast_id == cast_id && !v.fading_out {
                        v.fading_out = true;
                        v.fade_duration_sec = dur;
                    }
                }
            }
            AudioCommand::FadeOutAll { fade_sec } => {
                let dur = fade_sec.clamp(0.015, 1.0);
                for v in &mut self.voices {
                    if !v.fading_out || v.fade_duration_sec > dur {
                        v.fading_out = true;
                        v.fade_duration_sec = dur;
                    }
                }
            }
            AudioCommand::StopAll => {
                for v in &mut self.voices {
                    v.fading_out = true;
                    v.fade_duration_sec = STOP_ALL_FADE_SEC;
                }
            }
            AudioCommand::SetMasterVolume(vol) => {
                if vol.is_finite() {
                    self.master_volume = vol.clamp(0.0, 1.5);
                }
            }
            AudioCommand::SetUiCueSettings { enabled, volume } => {
                self.ui_cue_enabled = enabled;
                if volume.is_finite() {
                    self.ui_cue_volume = volume.clamp(0.0, 1.0);
                }
                if !self.ui_cue_enabled {
                    for v in &mut self.voices {
                        if v.category == AudioCategory::UiCue && !v.fading_out {
                            v.fading_out = true;
                            v.fade_duration_sec = STOP_ALL_FADE_SEC;
                        }
                    }
                }
            }
            AudioCommand::SetMuteState {
                user_muted,
                f8_hidden,
                menu_open,
            } => {
                self.user_muted = user_muted;
                self.f8_hidden = f8_hidden;
                self.menu_open = menu_open;
            }
            AudioCommand::Shutdown => return true,
        }
        false
    }

    /// Mix all active voices into `out_stereo` (`frames * 2` interleaved `[L, R]` samples) at
    /// `device_sample_rate` Hz with smooth gain ramping, per-voice resampling, 140ms roll fade-out,
    /// and soft-knee limiting.
    pub fn render_stereo_f32(&mut self, out_stereo: &mut [f32], device_sample_rate: u32) {
        let frames = out_stereo.len() / 2;
        if frames == 0 || device_sample_rate == 0 {
            return;
        }
        out_stereo.fill(0.0);

        let sr = device_sample_rate as f64;
        let target_gain = self.target_gain();
        let gain_step = (1.0 / (GAIN_RAMP_SEC * device_sample_rate as f32)).max(1e-5);

        if self.voices.is_empty() {
            // Still converge gain & bus scale smoothly even while idle so unmuting later never jumps.
            let delta = (target_gain - self.current_gain).clamp(
                -gain_step * frames as f32,
                gain_step * frames as f32,
            );
            self.current_gain += delta;
            let b_delta = (1.0 - self.current_bus_scale).clamp(
                -gain_step * frames as f32,
                gain_step * frames as f32,
            );
            self.current_bus_scale += b_delta;
            if self.bgm.is_some() {
                self.mix_bgm_and_limit(out_stereo, device_sample_rate);
            }
            return;
        }

        // Smooth concurrency headroom scaling: 100% punch for 1-2 overlapping skill voices,
        // gentle sqrt headroom compression for 3+ concurrent burst voices to prevent clipping.
        let active_skill_voices = self
            .voices
            .iter()
            .filter(|v| !v.fading_out && v.category == AudioCategory::Skill)
            .count();
        let target_bus_scale = if active_skill_voices <= 2 {
            1.0
        } else {
            1.0 / (1.0 + 0.14 * (active_skill_voices - 2) as f32).sqrt()
        };

        // Accumulate all active voices into out_stereo.
        for voice in &mut self.voices {
            let clip_frames = voice.clip.frame_count();
            if clip_frames == 0 {
                continue;
            }
            let samples = &voice.clip.samples_stereo;
            let step = (voice.clip.sample_rate as f64) / sr;
            let fade_step = if voice.fading_out {
                1.0 / (voice.fade_duration_sec.max(1e-4) * device_sample_rate as f32)
            } else {
                0.0
            };

            for i in 0..frames {
                let idx0 = voice.pos_frames.floor() as usize;
                if idx0 >= clip_frames {
                    break;
                }
                let fade_mul = if voice.fading_out {
                    // Perceptual quadratic ease-out curve `(1 - p)^2`: drops cleanly in dB
                    // so roll/cast-interrupt fade-outs are immediately noticeable and silky smooth.
                    let rem = (1.0 - voice.fade_progress).clamp(0.0, 1.0);
                    let m = rem * rem;
                    voice.fade_progress = (voice.fade_progress + fade_step).min(1.0);
                    if m <= 1e-5 {
                        voice.fade_progress = 1.0;
                        break;
                    }
                    m
                } else {
                    1.0
                };

                let idx1 = (idx0 + 1).min(clip_frames - 1);
                let frac = (voice.pos_frames - idx0 as f64) as f32;
                let l0 = samples[idx0 * 2];
                let r0 = samples[idx0 * 2 + 1];
                let l1 = samples[idx1 * 2];
                let r1 = samples[idx1 * 2 + 1];

                let cat_gain = match voice.category {
                    AudioCategory::Skill => 1.0,
                    AudioCategory::UiCue => {
                        if self.ui_cue_enabled {
                            self.ui_cue_volume
                        } else {
                            0.0
                        }
                    }
                };
                let scale = voice.gain * cat_gain * fade_mul;
                out_stereo[i * 2] += (l0 + (l1 - l0) * frac) * scale;
                out_stereo[i * 2 + 1] += (r0 + (r1 - r0) * frac) * scale;

                voice.pos_frames += step;
            }
        }

        // Remove completed or fully faded voices.
        self.voices.retain(|v| {
            let clip_done = (v.pos_frames.floor() as usize) >= v.clip.frame_count();
            let fade_done = v.fading_out && v.fade_progress >= 0.999;
            !clip_done && !fade_done
        });

        // Apply anti-pop master gain ramp + concurrency headroom ramp + soft limiter per stereo frame.
        for i in 0..frames {
            let diff = target_gain - self.current_gain;
            if diff.abs() <= gain_step {
                self.current_gain = target_gain;
            } else {
                self.current_gain += gain_step.copysign(diff);
            }
            let b_diff = target_bus_scale - self.current_bus_scale;
            if b_diff.abs() <= gain_step {
                self.current_bus_scale = target_bus_scale;
            } else {
                self.current_bus_scale += gain_step.copysign(b_diff);
            }
            let combined_gain = self.current_gain * self.current_bus_scale;
            out_stereo[i * 2] *= combined_gain;
            out_stereo[i * 2 + 1] *= combined_gain;
        }
        self.mix_bgm_and_limit(out_stereo, device_sample_rate);
    }
}

/// Sink abstraction allowing `SkillAudioScheduler` to drive either the live WASAPI engine
/// or an in-memory recording sink during unit tests.
pub trait AudioCommandSink {
    fn send_command(&self, cmd: AudioCommand);
}

#[derive(Debug, Clone)]
struct ScheduledSkillCast {
    cast_id: u64,
    skill: Arc<LoadedSkillAudio>,
    fired_mask: u64,
    fallback_elapsed_sec: f32,
    wait_for_target_hit: bool,
    target_hit_confirmed: bool,
    cancelled: bool,
}

/// Synchronizes `.tmb` `C063` sound triggers with the live `ActionTimeline` (`frame_30fps`) so
/// skill audio fires in frame-exact lockstep with animation & AVFX and respects roll cancellation.
#[derive(Debug, Default)]
pub struct SkillAudioScheduler {
    active: Vec<ScheduledSkillCast>,
}

impl SkillAudioScheduler {
    pub fn new() -> Self {
        Self { active: Vec::new() }
    }

    pub fn active_cast_count(&self) -> usize {
        self.active.len()
    }

    pub fn schedule_cast(&mut self, cast_id: u64, skill: Arc<LoadedSkillAudio>) {
        self.schedule(cast_id, skill, false);
    }

    /// Caster cues follow the release clock. Target cues require an actual combat impact.
    pub fn schedule_hit_bound_cast(&mut self, cast_id: u64, skill: Arc<LoadedSkillAudio>) {
        self.schedule(cast_id, skill, true);
    }

    fn schedule(&mut self, cast_id: u64, skill: Arc<LoadedSkillAudio>, wait_for_target_hit: bool) {
        if skill.sound_events.is_empty() {
            return;
        }
        self.active.push(ScheduledSkillCast {
            cast_id,
            skill,
            fired_mask: 0,
            fallback_elapsed_sec: 0.0,
            wait_for_target_hit,
            target_hit_confirmed: false,
            cancelled: false,
        });
    }

    pub fn confirm_cast_target_hit(&mut self, cast_id: u64) {
        if let Some(cast) = self.active.iter_mut().find(|cast| cast.cast_id == cast_id) {
            cast.target_hit_confirmed = true;
        }
    }

    pub fn update<'a, F, S>(&mut self, dt_sec: f32, mut find_timeline: F, sink: &S)
    where
        F: FnMut(u64) -> Option<&'a ActionTimeline>,
        S: AudioCommandSink,
    {
        let dt = if dt_sec.is_finite() && dt_sec > 0.0 {
            dt_sec.clamp(0.0, 0.1)
        } else {
            0.0
        };

        for cast in &mut self.active {
            if cast.cancelled {
                continue;
            }
            let current_frame = if let Some(tl) = find_timeline(cast.cast_id) {
                if tl.cancelled_by_roll && !cast.skill.is_detached_projectile {
                    cast.cancelled = true;
                    continue;
                }
                tl.frame_30fps
            } else {
                cast.fallback_elapsed_sec += dt;
                cast.fallback_elapsed_sec * TIMELINE_FPS
            };

            for (idx, ev) in cast.skill.sound_events.iter().enumerate().take(64) {
                let bit = 1u64 << idx;
                if (cast.fired_mask & bit) != 0 {
                    continue;
                }
                if ev.actor_type == 2 && cast.wait_for_target_hit && !cast.target_hit_confirmed {
                    continue;
                }
                if current_frame >= ev.trigger_frame as f32 {
                    cast.fired_mask |= bit;
                    sink.send_command(AudioCommand::PlayClip {
                        cast_id: cast.cast_id,
                        clip: Arc::clone(&ev.clip),
                        detached: cast.skill.is_detached_projectile,
                        gain: 1.0,
                        category: AudioCategory::Skill,
                    });
                }
            }
        }

        // Prune casts whose sound events have all fired, been cancelled, or timed out.
        self.active.retain(|c| {
            if c.cancelled {
                return false;
            }
            let total = c.skill.sound_events.len().min(64);
            let all_mask = if total == 64 {
                u64::MAX
            } else {
                (1u64 << total) - 1
            };
            let all_fired = (c.fired_mask & all_mask) == all_mask;
            let max_sec = (c.skill.duration_frames as f32 / TIMELINE_FPS) + 1.5;
            !all_fired && c.fallback_elapsed_sec < max_sec
        });
    }

    /// Cancel unfired events on attached casts and instruct the mixer to smoothly fade out
    /// attached playing voices (detached projectiles remain unaffected).
    pub fn notify_roll<S: AudioCommandSink>(&mut self, sink: &S) {
        for cast in &mut self.active {
            if !cast.skill.is_detached_projectile {
                cast.cancelled = true;
            }
        }
        self.active.retain(|c| !c.cancelled);
        sink.send_command(AudioCommand::FadeOutRoll);
    }

    /// Cancel a specific cast with standard roll fade duration.
    pub fn cancel_cast<S: AudioCommandSink>(&mut self, cast_id: u64, sink: &S) {
        self.cancel_cast_with_fade(cast_id, AUDIO_ROLL_FADE_SEC, sink);
    }

    /// Cancel a specific cast (e.g., Iaijutsu Phase-1 charging audio on interrupt or draw completion)
    /// using a crisp 50ms anti-pop fade so charging hum never bleeds into the draw slash or roll.
    pub fn cancel_cast_fast<S: AudioCommandSink>(&mut self, cast_id: u64, sink: &S) {
        self.cancel_cast_with_fade(cast_id, AUDIO_CAST_STOP_FADE_SEC, sink);
    }

    fn cancel_cast_with_fade<S: AudioCommandSink>(&mut self, cast_id: u64, fade_sec: f32, sink: &S) {
        for cast in &mut self.active {
            if cast.cast_id == cast_id {
                cast.cancelled = true;
            }
        }
        self.active.retain(|c| !c.cancelled);
        sink.send_command(AudioCommand::FadeOutCast { cast_id, fade_sec });
    }

    /// Play a non-blocking one-shot UI / job gauge cue clip immediately (immune to roll cancellation).
    pub fn play_ui_cue<S: AudioCommandSink>(
        &self,
        clip: Arc<DecodedScdClip>,
        gain: f32,
        sink: &S,
    ) {
        sink.send_command(AudioCommand::PlayClip {
            cast_id: 0,
            clip,
            detached: true,
            gain,
            category: AudioCategory::UiCue,
        });
    }

    /// Enter job dormancy (e.g. switched to unadapted weapon): clear ALL pending scheduled triggers
    /// and smoothly fade out ALL active voices (including detached projectiles & UI cues).
    pub fn enter_dormancy<S: AudioCommandSink>(&mut self, sink: &S) {
        self.active.clear();
        sink.send_command(AudioCommand::FadeOutAll {
            fade_sec: AUDIO_DORMANCY_FADE_SEC,
        });
    }

    pub fn clear<S: AudioCommandSink>(&mut self, sink: &S) {
        self.active.clear();
        sink.send_command(AudioCommand::StopAll);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::audio::cache::LoadedSoundEvent;
    use crate::audio::scd::{ScdCodec, STANDARD_SAMPLE_RATE};

    fn make_const_clip(val: f32, frames: usize) -> Arc<DecodedScdClip> {
        Arc::new(DecodedScdClip {
            path: "test/const.scd".to_string(),
            track_index: 0,
            source_codec: ScdCodec::Pcm16,
            source_sample_rate: STANDARD_SAMPLE_RATE,
            source_channels: 1,
            sample_rate: STANDARD_SAMPLE_RATE,
            samples_stereo: vec![val; frames * 2],
        })
    }

    #[test]
    fn soft_limiter_is_linear_below_knee_and_bounded_under_heavy_mix() {
        assert!((soft_limit(0.5) - 0.5).abs() < 1e-6);
        assert!((soft_limit(-0.84) - (-0.84)).abs() < 1e-6);
        assert!(soft_limit(5.0) < 0.98 && soft_limit(5.0) > 0.90);
        assert!(soft_limit(-10.0) > -0.98 && soft_limit(-10.0) < -0.90);
        assert_eq!(soft_limit(f32::NAN), 0.0);

        let mut mixer = AudioMixer::new();
        mixer.apply_command(AudioCommand::SetMasterVolume(1.0));
        for cid in 1..=8u64 {
            let distinct_clip = make_const_clip(0.8, 4800);
            mixer.apply_command(AudioCommand::PlayClip {
                cast_id: cid,
                clip: distinct_clip,
                detached: false,
                gain: 1.0,
                category: AudioCategory::Skill,
            });
        }
        assert_eq!(mixer.active_voice_count(), 8);
        let mut buf = vec![0.0f32; 480 * 2];
        mixer.render_stereo_f32(&mut buf, 48_000);
        assert!(buf.iter().all(|s| s.is_finite() && s.abs() <= 0.981));
        assert!(buf.last().copied().unwrap() > 0.85);
    }

    #[test]
    fn same_clip_micro_debounce_suppresses_burst_duplicates_and_allows_retrigger_after_40ms() {
        let mut mixer = AudioMixer::new();
        let clip = make_const_clip(0.4, 48_000);

        // First trigger plays; 3 same-frame duplicate triggers of identical Arc clip are debounced!
        for cid in 1..=4u64 {
            mixer.apply_command(AudioCommand::PlayClip {
                cast_id: cid,
                clip: Arc::clone(&clip),
                detached: false,
                gain: 1.0,
                category: AudioCategory::Skill,
            });
        }
        assert_eq!(mixer.active_voice_count(), 1);
        assert_eq!(mixer.total_played(), 1);
        assert_eq!(mixer.debounced_clips(), 3);

        // Advance 20ms (960f < 40ms) -> still debounced
        let mut buf = vec![0.0f32; 960 * 2];
        mixer.render_stereo_f32(&mut buf, 48_000);
        mixer.apply_command(AudioCommand::PlayClip {
            cast_id: 5,
            clip: Arc::clone(&clip),
            detached: false,
            gain: 1.0,
            category: AudioCategory::Skill,
        });
        assert_eq!(mixer.active_voice_count(), 1);
        assert_eq!(mixer.debounced_clips(), 4);

        // Advance another 25ms (total 45ms >= 40ms) -> re-trigger now allowed!
        let mut buf2 = vec![0.0f32; 1200 * 2];
        mixer.render_stereo_f32(&mut buf2, 48_000);
        mixer.apply_command(AudioCommand::PlayClip {
            cast_id: 6,
            clip: Arc::clone(&clip),
            detached: false,
            gain: 1.0,
            category: AudioCategory::Skill,
        });
        assert_eq!(mixer.active_voice_count(), 2);
        assert_eq!(mixer.total_played(), 2);
    }

    #[test]
    fn cast_fast_stop_and_dormancy_fade_all_voices_and_clear_queue() {
        let mut mixer = AudioMixer::new();
        mixer.apply_command(AudioCommand::SetMasterVolume(1.0));
        let cast_clip = make_const_clip(0.5, 48_000);
        let enpi_clip = make_const_clip(0.4, 48_000);
        let ui_clip = make_const_clip(0.3, 48_000);

        mixer.apply_command(AudioCommand::PlayClip {
            cast_id: 77,
            clip: cast_clip,
            detached: false,
            gain: 1.0,
            category: AudioCategory::Skill,
        });
        mixer.apply_command(AudioCommand::PlayClip {
            cast_id: 78,
            clip: enpi_clip,
            detached: true,
            gain: 1.0,
            category: AudioCategory::Skill,
        });
        mixer.apply_command(AudioCommand::PlayClip {
            cast_id: 0,
            clip: ui_clip,
            detached: true,
            gain: 1.0,
            category: AudioCategory::UiCue,
        });
        assert_eq!(mixer.active_voice_count(), 3);

        // Fast 50ms stop of cast 77 removes only cast 77 after 60ms (2880 frames)
        mixer.apply_command(AudioCommand::FadeOutCast {
            cast_id: 77,
            fade_sec: AUDIO_CAST_STOP_FADE_SEC,
        });
        let mut buf = vec![0.0f32; 2880 * 2];
        mixer.render_stereo_f32(&mut buf, 48_000);
        assert_eq!(
            mixer.active_voice_count(),
            2,
            "cast 77 must finish 50ms fast fade-out while detached & UI voices continue"
        );

        // Enter dormancy (weapon swap): FadeOutAll fades ALL remaining voices (including detached & UI) within 130ms!
        mixer.apply_command(AudioCommand::FadeOutAll {
            fade_sec: AUDIO_DORMANCY_FADE_SEC,
        });
        let mut dorm_buf = vec![0.0f32; 6240 * 2];
        mixer.render_stereo_f32(&mut dorm_buf, 48_000);
        assert_eq!(
            mixer.active_voice_count(),
            0,
            "dormancy FadeOutAll must cleanly silence detached projectiles & UI cues too"
        );
        assert_eq!(dorm_buf[dorm_buf.len() - 1], 0.0);
    }

    #[test]
    fn ui_cue_category_respects_toggle_and_relative_volume() {
        let mut mixer = AudioMixer::new();
        mixer.apply_command(AudioCommand::SetMasterVolume(1.0));
        mixer.apply_command(AudioCommand::SetUiCueSettings {
            enabled: true,
            volume: 0.50,
        });
        let ui_clip = make_const_clip(0.4, 48_000);
        mixer.apply_command(AudioCommand::PlayClip {
            cast_id: 0,
            clip: Arc::clone(&ui_clip),
            detached: true,
            gain: 1.0,
            category: AudioCategory::UiCue,
        });
        // Render 25ms (1200f > 15ms master ramp) -> expected output = 0.4 * 0.5 = 0.2
        let mut buf = vec![0.0f32; 1200 * 2];
        mixer.render_stereo_f32(&mut buf, 48_000);
        assert!((buf[buf.len() - 1] - 0.20).abs() < 0.02);

        // Disable UI cues -> fades playing UI cue and rejects new UI cues!
        mixer.apply_command(AudioCommand::SetUiCueSettings {
            enabled: false,
            volume: 0.50,
        });
        let mut buf2 = vec![0.0f32; 1200 * 2];
        mixer.render_stereo_f32(&mut buf2, 48_000);
        assert_eq!(mixer.active_voice_count(), 0);

        let ui_clip2 = make_const_clip(0.4, 48_000);
        mixer.apply_command(AudioCommand::PlayClip {
            cast_id: 0,
            clip: ui_clip2,
            detached: true,
            gain: 1.0,
            category: AudioCategory::UiCue,
        });
        assert_eq!(mixer.active_voice_count(), 0, "disabled UI cue must not spawn voice");
    }

    #[test]
    fn roll_fade_out_silences_attached_voice_in_140ms_while_preserving_detached_voice() {
        let mut mixer = AudioMixer::new();
        mixer.apply_command(AudioCommand::SetMasterVolume(1.0));
        let clip = make_const_clip(0.5, 48_000); // 1.0s clip

        // Attached Yukikaze voice + Detached Enpi voice (distinct cached clips)
        let clip_enpi = make_const_clip(0.5, 48_000);
        mixer.apply_command(AudioCommand::PlayClip {
            cast_id: 1,
            clip: Arc::clone(&clip),
            detached: false,
            gain: 1.0,
            category: AudioCategory::Skill,
        });
        mixer.apply_command(AudioCommand::PlayClip {
            cast_id: 2,
            clip: clip_enpi,
            detached: true,
            gain: 1.0,
            category: AudioCategory::Skill,
        });
        assert_eq!(mixer.active_voice_count(), 2);

        // Trigger roll fade-out
        mixer.apply_command(AudioCommand::FadeOutRoll);
        assert_eq!(mixer.roll_fades(), 1);

        // Advance 120ms (5760 frames @ 48kHz = 50% of 240ms) -> quadratic curve attenuates attached voice to ~25% (-12 dB)!
        let mut mid_buf = vec![0.0f32; 5760 * 2];
        mixer.render_stereo_f32(&mut mid_buf, 48_000);
        assert_eq!(mixer.active_voice_count(), 2);
        let mid_tail = mid_buf[mid_buf.len() - 1];
        assert!(
            (mid_tail - (0.5 + 0.5 * 0.25)).abs() < 0.05,
            "at midpoint of quadratic roll fade, attached voice must be attenuated to ~25%, got combined {mid_tail}"
        );

        // Advance remaining 130ms (6240 frames -> total 250ms > 240ms) -> attached voice expires; detached survives!
        let mut buf = vec![0.0f32; 6240 * 2];
        mixer.render_stereo_f32(&mut buf, 48_000);
        assert_eq!(
            mixer.active_voice_count(),
            1,
            "attached voice must expire after 240ms roll fade while detached Enpi survives"
        );
        // After fade completes, only detached 0.5 amplitude remains
        let tail = buf[buf.len() - 1];
        assert!((tail - 0.5).abs() < 0.02, "expected detached 0.5 tail, got {tail}");
    }

    #[test]
    fn f8_and_esc_menu_mute_ramps_smoothly_to_zero() {
        let mut mixer = AudioMixer::new();
        mixer.apply_command(AudioCommand::SetMasterVolume(1.0));
        let clip = make_const_clip(0.5, 48_000);
        mixer.apply_command(AudioCommand::PlayClip {
            cast_id: 10,
            clip,
            detached: false,
            gain: 1.0,
            category: AudioCategory::Skill,
        });

        mixer.apply_command(AudioCommand::SetMuteState {
            user_muted: false,
            f8_hidden: true,
            menu_open: false,
        });
        // Render 25ms (1200 frames > 15ms ramp)
        let mut buf = vec![0.0f32; 1200 * 2];
        mixer.render_stereo_f32(&mut buf, 48_000);
        assert_eq!(buf[buf.len() - 1], 0.0, "F8 hidden must ramp output to exact silence");

        // Unmute F8, then open Esc menu -> still muted
        mixer.apply_command(AudioCommand::SetMuteState {
            user_muted: false,
            f8_hidden: false,
            menu_open: true,
        });
        mixer.render_stereo_f32(&mut buf, 48_000);
        assert_eq!(buf[buf.len() - 1], 0.0, "Esc menu must keep audio muted");

        // Close Esc menu -> smoothly restores to 0.5
        mixer.apply_command(AudioCommand::SetMuteState {
            user_muted: false,
            f8_hidden: false,
            menu_open: false,
        });
        mixer.render_stereo_f32(&mut buf, 48_000);
        assert!((buf[buf.len() - 1] - 0.5).abs() < 0.02);
    }

    struct RecordingSink {
        cmds: RefCell<Vec<AudioCommand>>,
    }
    impl AudioCommandSink for RecordingSink {
        fn send_command(&self, cmd: AudioCommand) {
            self.cmds.borrow_mut().push(cmd);
        }
    }

    #[test]
    fn hit_bound_target_audio_requires_confirmation_and_plays_once() {
        let skill = Arc::new(LoadedSkillAudio {
            action_id: 7503,
            action_name: "Jolt".into(),
            tmb_path: "jolt.tmb".into(),
            duration_frames: 30,
            is_detached_projectile: false,
            sound_events: vec![LoadedSoundEvent {
                trigger_frame: 6,
                actor_type: 2,
                scd_path: "target.scd".into(),
                track_index: 0,
                clip: make_const_clip(0.4, 1000),
            }],
        });
        let mut scheduler = SkillAudioScheduler::new();
        let sink = RecordingSink { cmds: RefCell::new(Vec::new()) };
        scheduler.schedule_hit_bound_cast(7, Arc::clone(&skill));
        scheduler.schedule_hit_bound_cast(8, skill);
        for _ in 0..4 {
            scheduler.update(0.1, |_| None, &sink);
        }
        assert!(sink.cmds.borrow().is_empty());
        scheduler.confirm_cast_target_hit(8);
        for _ in 0..28 {
            scheduler.update(0.1, |_| None, &sink);
        }
        assert!(matches!(sink.cmds.borrow().as_slice(), [AudioCommand::PlayClip { cast_id: 8, .. }]));
        assert_eq!(scheduler.active_cast_count(), 0);
    }

    #[test]
    fn scheduler_triggers_at_exact_tmb_frames_and_cancels_unfired_attached_on_roll() {
        let clip = make_const_clip(0.4, 2400);
        let yuki = Arc::new(LoadedSkillAudio {
            action_id: 7480,
            action_name: "雪风".to_string(),
            tmb_path: "chara/action/ws/bt_2kt_emp/ws_s04.tmb".to_string(),
            duration_frames: 70,
            is_detached_projectile: false,
            sound_events: vec![
                LoadedSoundEvent {
                    trigger_frame: 11,
                    actor_type: 1,
                    scd_path: "c.scd".to_string(),
                    track_index: 0,
                    clip: Arc::clone(&clip),
                },
                LoadedSoundEvent {
                    trigger_frame: 21,
                    actor_type: 2,
                    scd_path: "t.scd".to_string(),
                    track_index: 0,
                    clip: Arc::clone(&clip),
                },
            ],
        });

        let mut sched = SkillAudioScheduler::new();
        let sink = RecordingSink {
            cmds: RefCell::new(Vec::new()),
        };
        sched.schedule_cast(101, yuki);

        let mut tl = ActionTimeline::new(101, 7480, 2.33, false);
        // Step 5 frames (1/30s each, respecting ActionTimeline's 0.1s per-step clamp) -> nothing fired yet
        for _ in 0..5 {
            tl.step(1.0 / 30.0);
        }
        sched.update(1.0 / 60.0, |_| Some(&tl), &sink);
        assert_eq!(sink.cmds.borrow().len(), 0);

        // Step 7 more frames -> frame 12 >= 11f -> first trigger (11f) fires!
        for _ in 0..7 {
            tl.step(1.0 / 30.0);
        }
        sched.update(1.0 / 60.0, |_| Some(&tl), &sink);
        assert_eq!(sink.cmds.borrow().len(), 1);

        // Player rolls before 21f -> cancels pending 21f trigger and emits FadeOutRoll!
        sched.notify_roll(&sink);
        assert_eq!(sched.active_cast_count(), 0);
        assert!(matches!(
            sink.cmds.borrow().last(),
            Some(AudioCommand::FadeOutRoll)
        ));
    }
}
