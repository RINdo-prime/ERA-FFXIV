//! Authentic Samurai job-gauge edge-triggered `SE_UI.scd` audio cues (`W05b`).
//!
//! Pure state-transition detector + graceful SqPack clip holder strictly matching FFXIV Samurai:
//! - Fires strictly on rising edges:
//!   - Kenki full (`< 100 -> 100`) -> `SE_UI[79]` (`wave=153`)
//!   - Meditation full (`< 3 -> 3`) -> `SE_UI[80]` (`wave=155`)
//! - Sen gain, Kenki 50, spending, staying capped, and weapon swap / reset stay silent.
//! - Missing SqPack tracks degrade safely with `WARN` logging and never panic or block skill audio.

use std::sync::Arc;

use er_ffxiv_core::audio::cache::ScdAudioStore;
use er_ffxiv_core::audio::mixer::{AudioCommandSink, SkillAudioScheduler};
use er_ffxiv_core::audio::scd::{DecodedScdClip, SE_UI_SCD_PATH};
use er_ffxiv_core::logging;

use crate::assets::{SamGaugeCue, SAM_GAUGE_CUE_SPECS};

/// Full Kenki capacity cue (`< 100 -> 100`).
pub const KENKI_CUE_FULL: u8 = 100;
/// Full Meditation stack cue (`< 3 -> 3`, Shoha ready).
pub const MEDITATION_CUE_FULL: u8 = 3;

/// Statically cached gauge cue clips loaded ONCE from local CN FFXIV `sound/system/SE_UI.scd`.
#[derive(Debug, Default)]
pub struct LoadedSamGaugeCues {
    clips: [Option<(Arc<DecodedScdClip>, f32)>; SamGaugeCue::COUNT],
    loaded_count: usize,
}

impl LoadedSamGaugeCues {
    pub fn load_from_store(store: &mut ScdAudioStore) -> Self {
        let mut out = Self::default();
        for spec in &SAM_GAUGE_CUE_SPECS {
            match store.ensure_ui_sound(SE_UI_SCD_PATH, spec.se_ui_sound_id) {
                Ok(clip) => {
                    out.clips[spec.cue.index()] = Some((clip, spec.relative_gain));
                    out.loaded_count += 1;
                }
                Err(e) => {
                    logging::log_warn(&format!(
                        "Samurai gauge cue '{}' ({} SoundID={}) unavailable ({e}); degraded silently.",
                        spec.cue.label_cn(),
                        SE_UI_SCD_PATH,
                        spec.se_ui_sound_id
                    ));
                }
            }
        }
        out
    }

    pub fn loaded_count(&self) -> usize {
        self.loaded_count
    }

    pub fn get(&self, cue: SamGaugeCue) -> Option<(&Arc<DecodedScdClip>, f32)> {
        self.clips[cue.index()]
            .as_ref()
            .map(|(clip, gain)| (clip, *gain))
    }

    pub fn play<S: AudioCommandSink>(
        &self,
        cue: SamGaugeCue,
        scheduler: &SkillAudioScheduler,
        sink: &S,
    ) -> bool {
        if let Some((clip, gain)) = self.get(cue) {
            scheduler.play_ui_cue(Arc::clone(clip), gain, sink);
            true
        } else {
            false
        }
    }
}

/// Pure edge-triggered transition tracker for authentic Samurai Kenki-100 & Meditation-3 cues.
#[derive(Debug, Default, Clone)]
pub struct SamuraiGaugeAudioTracker {
    prev_kenki: u8,
    prev_meditation: u8,
    initialized: bool,
}

impl SamuraiGaugeAudioTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Synchronize baseline state WITHOUT emitting cues (used on weapon activation, reset, world exit).
    pub fn sync_without_firing(&mut self, kenki: u8, meditation: u8) {
        self.prev_kenki = kenki;
        self.prev_meditation = meditation;
        self.initialized = true;
    }

    /// Detect rising-edge transitions since last update and return cues to trigger (0..=2 cues).
    pub fn detect_transitions(&mut self, kenki: u8, meditation: u8) -> Vec<SamGaugeCue> {
        let mut cues = Vec::with_capacity(2);
        if !self.initialized {
            self.prev_kenki = kenki;
            self.prev_meditation = meditation;
            self.initialized = true;
            return cues;
        }

        if kenki >= KENKI_CUE_FULL && self.prev_kenki < KENKI_CUE_FULL {
            cues.push(SamGaugeCue::KenkiFull);
        }
        if meditation >= MEDITATION_CUE_FULL && self.prev_meditation < MEDITATION_CUE_FULL {
            cues.push(SamGaugeCue::MeditationFull);
        }

        self.prev_kenki = kenki;
        self.prev_meditation = meditation;
        cues
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use er_ffxiv_core::audio::cache::ScdAudioStore;
    use er_ffxiv_core::audio::scd::ScdCodec;
    use er_ffxiv_core::ffxiv_assets::DEFAULT_FFXIV_ROOT;

    use super::*;
    use crate::assets::{
        ACTION_IAIJUTSU_CAST, ACTION_IAIJUTSU_CAST_COMMON, ACTION_MELEE_LB_CAST, ACTION_OGI_CAST,
        ACTION_SAM_LB_CAST, ACTION_TENDO_MIDARE_CAST, ALL_SAMURAI_ACTION_IDS,
        SAM_CAST_AUDIO_ENTRIES, SAM_CAST_VFX_ENTRIES,
    };
    use er_ffxiv_core::avfx::loader::{is_camera_vfx_path, AvfxAssetStore};

    #[test]
    fn gauge_audio_tracker_fires_strictly_on_kenki_100_and_meditation_3_rising_edges() {
        let mut tracker = SamuraiGaugeAudioTracker::new();
        tracker.sync_without_firing(0, 0);

        // Intermediate Kenki (5, 50, 95) and Meditation (1, 2) -> silent
        assert!(tracker.detect_transitions(0, 0).is_empty());
        assert!(tracker.detect_transitions(5, 0).is_empty());
        assert!(tracker.detect_transitions(50, 1).is_empty());
        assert!(tracker.detect_transitions(95, 2).is_empty());

        // Reaching 100 Kenki -> KenkiFull
        assert_eq!(
            tracker.detect_transitions(100, 2),
            vec![SamGaugeCue::KenkiFull]
        );
        // Staying at 100 Kenki -> silent
        assert!(tracker.detect_transitions(100, 2).is_empty());

        // Reaching 3 Meditation -> MeditationFull
        assert_eq!(
            tracker.detect_transitions(100, 3),
            vec![SamGaugeCue::MeditationFull]
        );
        // Staying at 100 Kenki & 3 Meditation -> silent
        assert!(tracker.detect_transitions(100, 3).is_empty());

        // Spending Kenki & Meditation -> silent
        assert!(tracker.detect_transitions(50, 0).is_empty());

        // Simultaneous 100 Kenki + 3 Meditation jump (e.g. debug fill) -> both fire once
        assert_eq!(
            tracker.detect_transitions(100, 3),
            vec![SamGaugeCue::KenkiFull, SamGaugeCue::MeditationFull]
        );

        // Re-sync on weapon re-activation while capped -> zero spurious chimes!
        tracker.sync_without_firing(100, 3);
        assert!(tracker.detect_transitions(100, 3).is_empty());
    }

    #[test]
    fn full_46_samurai_skills_six_cast_and_gauge_cues_resolve_and_deduplicate_from_cn_sqpack() {
        let root = Path::new(DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        // 1. Verify ALL 46 executable Samurai skills + 6 cast entries load AVFX with 0 failures & 0 camera tracks!
        let mut avfx_store = AvfxAssetStore::open(root).expect("open CN FFXIV AVFX SqPack");
        let avfx_summary = avfx_store.preload_skills(&ALL_SAMURAI_ACTION_IDS, &SAM_CAST_VFX_ENTRIES);
        assert_eq!(
            avfx_summary.skills_loaded,
            ALL_SAMURAI_ACTION_IDS.len(),
            "all 46 Samurai AVFX skills must load cleanly; failed={:?}",
            avfx_summary.failed_skills
        );
        assert!(
            avfx_summary.failed_skills.is_empty(),
            "zero AVFX failures expected: {:?}",
            avfx_summary.failed_skills
        );
        // Guard against D3D12 SRV heap overflow (must fit all 46 skills + 6 casts + TargetRing + Omen with ample margin).
        let avfx_slot_capacity = (er_ffxiv_core::avfx::tex_cache::AVFX_TEX_SLOT_END
            - er_ffxiv_core::avfx::tex_cache::FIRST_AVFX_TEX_SLOT)
            as usize;
        assert!(
            avfx_summary.decoded_textures + 64 <= avfx_slot_capacity,
            "AVFX SRV heap capacity ({avfx_slot_capacity}) must fit all {} decoded textures + shared TargetRing/Omen headroom",
            avfx_summary.decoded_textures
        );
        for &aid in ALL_SAMURAI_ACTION_IDS
            .iter()
            .chain(SAM_CAST_VFX_ENTRIES.iter().map(|(id, _, _)| id))
        {
            let loaded = avfx_store
                .get_skill(aid)
                .unwrap_or_else(|| panic!("missing cached AVFX for Action {aid}"));
            for trig in &loaded.avfx_triggers {
                assert!(
                    !is_camera_vfx_path(&trig.trigger.path),
                    "camera VFX track '{}' must be skipped for Action {aid}",
                    trig.trigger.path
                );
            }
        }

        // 2. Verify ALL 46 executable Samurai skills + 6 cast entries + 2 gauge cues load SCD audio cleanly!
        let mut store = ScdAudioStore::open(root).expect("open CN FFXIV SqPack");
        let summary = store.prewarm_skills(&ALL_SAMURAI_ACTION_IDS, &SAM_CAST_AUDIO_ENTRIES);

        assert_eq!(
            summary.skills_loaded,
            ALL_SAMURAI_ACTION_IDS.len(),
            "all 46 Samurai skills must load cleanly; failed={:?}",
            summary.failed_skills
        );
        assert!(
            summary.failed_skills.is_empty(),
            "zero audio failures expected: {:?}",
            summary.failed_skills
        );
        assert_eq!(summary.cached_clips as u64, summary.total_decodes);

        // Verify all 6 cast-stance charging entries resolve with audible clips
        for (cast_id, expected_suffix) in [
            (ACTION_IAIJUTSU_CAST, "SE_VFX_Wep_Sam_FlowerfallCast_c.scd"),
            (ACTION_IAIJUTSU_CAST_COMMON, "SE_VFX_Wep_Sam_CastLp_c.scd"),
            (ACTION_SAM_LB_CAST, "SE_VFX_LBK_Sam_Lv3_Eisho_c.scd"),
            (ACTION_OGI_CAST, "SE_Vfx_Magic_Sam_cst01.scd"),
            (ACTION_TENDO_MIDARE_CAST, "SE_Vfx_Magic_Sam_mgc11_cast.scd"),
            (ACTION_MELEE_LB_CAST, "SE_VFX_LBK_Melee_Eisyou_start_c.scd"),
        ] {
            let cast_audio = store
                .get_skill(cast_id)
                .unwrap_or_else(|| panic!("missing cached cast audio {cast_id}"));
            assert!(
                !cast_audio.sound_events.is_empty(),
                "cast audio {cast_id} must have >= 1 sound event"
            );
            assert!(
                cast_audio
                    .sound_events
                    .iter()
                    .any(|e| e.scd_path.ends_with(expected_suffix)),
                "cast audio {cast_id} expected suffix '{expected_suffix}', got {:?}",
                cast_audio
                    .sound_events
                    .iter()
                    .map(|e| e.scd_path.as_str())
                    .collect::<Vec<_>>()
            );
            for ev in &cast_audio.sound_events {
                assert!(ev.clip.rms() > 0.005, "silent cast clip {}", ev.scd_path);
            }
        }

        // Verify every one of the 46 skills has >= 1 non-silent finite decoded clip
        for &aid in &ALL_SAMURAI_ACTION_IDS {
            let skill = store
                .get_skill(aid)
                .unwrap_or_else(|| panic!("missing cached audio for Action {aid}"));
            assert!(
                !skill.sound_events.is_empty(),
                "Action {aid} ('{}') has 0 sound events",
                skill.action_name
            );
            for ev in &skill.sound_events {
                assert!(ev.clip.rms() > 0.002, "silent clip {} on Action {aid}", ev.scd_path);
                assert!(ev.clip.peak_abs() > 0.01 && ev.clip.peak_abs() <= 1.0);
                assert!(ev.clip.samples_stereo.iter().all(|s| s.is_finite()));
            }
        }
        assert!(store.get_skill(7486).unwrap().is_detached_projectile);

        // Load the 2 authentic SE_UI.scd (CRI HCA 0x1A) Samurai gauge cues: 79 (Kenki 100) + 80 (Meditation 3)
        let cues = LoadedSamGaugeCues::load_from_store(&mut store);
        assert_eq!(cues.loaded_count(), SamGaugeCue::COUNT);
        for spec in &SAM_GAUGE_CUE_SPECS {
            let (clip, gain) = cues
                .get(spec.cue)
                .unwrap_or_else(|| panic!("missing gauge cue {:?}", spec.cue));
            assert!(gain > 0.0 && gain <= 1.0);
            assert_eq!(clip.path, SE_UI_SCD_PATH);
            assert_eq!(clip.source_codec, ScdCodec::CriHca);
            assert!(clip.duration_sec() >= 0.5 && clip.duration_sec() <= 3.0);
            assert!(
                clip.rms() > 0.10 && clip.peak_abs() >= 0.90 && clip.peak_abs() <= 1.0,
                "cue {:?} (SE_UI[{}]) must be full-range audible (got rms={}, peak={})",
                spec.cue,
                spec.se_ui_sound_id,
                clip.rms(),
                clip.peak_abs()
            );
            assert!(clip.samples_stereo.iter().all(|s| s.is_finite()));
        }

        // Repeated prewarm must perform ZERO new decodes!
        let decodes_before = store.decode_count();
        assert_eq!(store.cached_clip_count() as u64, decodes_before);
        for _ in 0..10 {
            let _ = store.prewarm_skills(&ALL_SAMURAI_ACTION_IDS, &SAM_CAST_AUDIO_ENTRIES);
            let _ = LoadedSamGaugeCues::load_from_store(&mut store);
        }
        assert_eq!(
            store.decode_count(),
            decodes_before,
            "repeated loads after prewarm must cause ZERO additional SCD decodes"
        );
    }
}
