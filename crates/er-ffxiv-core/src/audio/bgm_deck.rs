//! The decoder thread owns SqPack I/O and Vorbis state. The audio thread reads two bounded
//! source-rate rings and resamples them at the output rate, including through loop boundaries.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use ironworks::sqpack::{Install, SqPack};
use parking_lot::Mutex;

use super::bgm_catalog::track_by_row;
use super::config::AudioPreferences;
use super::vorbis_scd::{open_local, Stereo};
use crate::logging;

const BLOCK: usize = 1024;
const CAPACITY: usize = 32 * BLOCK;
const PRIME: usize = 8 * BLOCK;

struct Slot {
    row: u32,
    sample_rate: u32,
    track_gain: f32,
    samples: VecDeque<Stereo>,
    fraction: f64,
    failed: bool,
}

impl Slot {
    fn new() -> Self {
        Self {
            row: 0,
            sample_rate: 0,
            track_gain: 1.0,
            samples: VecDeque::with_capacity(CAPACITY),
            fraction: 0.0,
            failed: false,
        }
    }

    fn reset(&mut self, row: u32) {
        self.row = row;
        self.sample_rate = 0;
        self.track_gain = track_by_row(row)
            .map_or(1.0, |track| track.gain)
            .clamp(super::bgm_chronicle::GAIN_MIN, super::bgm_chronicle::GAIN_MAX);
        self.samples.clear();
        self.fraction = 0.0;
        self.failed = false;
    }

    fn ready(&self) -> bool {
        !self.failed && self.samples.len() >= PRIME
    }

    fn sample(&mut self, device_rate: u32) -> Stereo {
        let cursor = self.fraction + f64::from(self.sample_rate) / f64::from(device_rate);
        let advance = cursor.floor() as usize;
        if self.samples.len() < 2.max(advance) {
            return [0.0; 2];
        }
        let [a, b] = self.samples[0];
        let [c, d] = self.samples[1];
        let t = self.fraction as f32;
        self.fraction = cursor - advance as f64;
        self.samples.drain(..advance);
        [a + (c - a) * t, b + (d - b) * t]
    }
}

struct Buffers {
    slots: [Slot; 2],
    active: Option<usize>,
    incoming: Option<usize>,
}

pub struct BgmBridge {
    requested: AtomicU32,
    ready: AtomicU32,
    playing: AtomicU32,
    audible: AtomicBool,
    worker_alive: AtomicBool,
    settings: AtomicU64,
    saved: AtomicU64,
    failed_save: AtomicU64,
    buffers: Mutex<Buffers>,
}

impl BgmBridge {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            requested: AtomicU32::new(0),
            ready: AtomicU32::new(0),
            playing: AtomicU32::new(0),
            audible: AtomicBool::new(false),
            worker_alive: AtomicBool::new(false),
            settings: AtomicU64::new(0),
            saved: AtomicU64::new(0),
            failed_save: AtomicU64::new(0),
            buffers: Mutex::new(Buffers {
                slots: [Slot::new(), Slot::new()],
                active: None,
                incoming: None,
            }),
        })
    }

    pub fn request(&self, row: u32, volume: f32, crossfade: f32) {
        let settings = (u64::from(volume.to_bits()) << 32) | u64::from(crossfade.to_bits());
        self.settings.store(settings, Ordering::Relaxed);
        self.requested.store(row, Ordering::Release);
    }

    pub fn set_audible(&self, audible: bool) {
        self.audible.store(audible, Ordering::Release);
    }

    pub fn ready_for(&self, row: u32) -> bool {
        self.worker_alive.load(Ordering::Acquire)
            && (self.ready.load(Ordering::Acquire) == row || self.playing() != 0)
    }

    pub fn playing(&self) -> u32 {
        self.playing.load(Ordering::Acquire)
    }

    pub fn audible_for_ui(&self) -> bool {
        self.audible.load(Ordering::Acquire)
    }

    pub fn save_completed(&self, revision: u64) -> bool {
        self.saved.load(Ordering::Acquire) == revision
    }

    pub fn save_failed(&self, revision: u64) -> bool {
        self.failed_save.load(Ordering::Acquire) == revision
    }
}

pub type ConfigWrite = (u64, AudioPreferences);

pub fn worker(
    bridge: Arc<BgmBridge>,
    root: PathBuf,
    config: PathBuf,
) -> Option<(SyncSender<ConfigWrite>, JoinHandle<()>)> {
    let (tx, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("era-bgm-vorbis".into())
        .spawn(move || {
            bridge.worker_alive.store(true, Ordering::Release);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                decode_worker(&bridge, &root, &config, rx);
            }));
            bridge.worker_alive.store(false, Ordering::Release);
            if result.is_err() {
                logging::log_error("W10c Vorbis worker terminated after panic");
            }
        })
        .map(|handle| (tx, handle))
        .map_err(|error| logging::log_error(&format!("W10c Vorbis worker: {error}")))
        .ok()
}

fn decode_worker(bridge: &BgmBridge, root: &Path, config: &Path, saves: Receiver<ConfigWrite>) {
    let pack = SqPack::new(Install::at(root));
    let mut source = [None, None];
    let mut rows = [0, 0];
    let mut block = [[0.0; 2]; BLOCK];
    loop {
        match saves.try_recv() {
            Ok((revision, prefs)) => match prefs.save_to_path(config) {
                Ok(()) => bridge.saved.store(revision, Ordering::Release),
                Err(error) => {
                    logging::log_warn(&format!("W10c audio config: {error}"));
                    bridge.failed_save.store(revision, Ordering::Release);
                }
            },
            Err(TryRecvError::Disconnected) => break,
            Err(TryRecvError::Empty) => {}
        }
        let row = bridge.requested.load(Ordering::Acquire);
        let work = {
            let mut buffers = bridge.buffers.lock();
            if row != 0 && !buffers.slots.iter().any(|slot| slot.row == row) {
                let free =
                    (0..2).find(|&i| buffers.active != Some(i) && buffers.incoming != Some(i));
                if let Some(i) = free {
                    buffers.slots[i].reset(row);
                }
            }

            let [a, b] = &buffers.slots;
            let slot_work = |i, slot: &Slot| {
                let used = buffers.active == Some(i) || buffers.incoming == Some(i);
                if row != 0
                    && !slot.failed
                    && (used || slot.row == row)
                    && slot.samples.len() <= CAPACITY - BLOCK
                {
                    slot.row
                } else {
                    0
                }
            };
            [slot_work(0, a), slot_work(1, b)]
        };

        let mut produced = false;
        for (i, row) in work.into_iter().enumerate() {
            if row == 0 {
                // A reserved slot can still be draining a full ring.
                let assigned = bridge.buffers.lock().slots[i].row;
                if assigned != rows[i] {
                    source[i] = None;
                    rows[i] = 0;
                }
                continue;
            }
            let result = (|| {
                if rows[i] != row {
                    let track = track_by_row(row)
                        .ok_or_else(|| std::io::Error::other("unknown BGM row"))?;
                    source[i] = Some(open_local(&pack, track.path, true)?);
                    rows[i] = row;
                }
                let decoder = source[i].as_mut().expect("assigned decoder");
                let count = decoder.read_playback_frames(&mut block)?;
                Ok::<_, std::io::Error>((decoder.info().sample_rate, count))
            })();
            let mut buffers = bridge.buffers.lock();
            let slot = &mut buffers.slots[i];
            if slot.row != row {
                continue;
            }
            match result {
                Ok((rate, count)) => {
                    slot.sample_rate = rate;
                    slot.samples.extend(&block[..count]);
                    produced = true;
                }
                Err(error) => {
                    slot.failed = true;
                    logging::log_warn(&format!("W10c BGM row {row}: {error}"));
                }
            }
        }

        let row = bridge.requested.load(Ordering::Acquire);
        let ready = bridge
            .buffers
            .lock()
            .slots
            .iter()
            .any(|slot| slot.row == row && slot.ready());
        bridge
            .ready
            .store(if ready { row } else { 0 }, Ordering::Release);
        if !produced {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// Equal-power crossfade. Only this object advances the two playback cursors.
pub struct BgmDeck {
    bridge: Arc<BgmBridge>,
    fade: f64,
    fade_seconds: f32,
    gain: f32,
}

impl BgmDeck {
    pub fn new(bridge: Arc<BgmBridge>) -> Self {
        Self {
            bridge,
            fade: 0.0,
            fade_seconds: 1.5,
            gain: 0.0,
        }
    }

    pub fn mix(&mut self, stereo: &mut [f32], rate: u32) {
        let bridge = &self.bridge;
        let row = bridge.requested.load(Ordering::Acquire);
        let audible = bridge.audible.load(Ordering::Acquire);
        if row == 0 || !audible {
            if row == 0 {
                let mut buffers = bridge.buffers.lock();
                buffers.active = None;
                buffers.incoming = None;
                for slot in &mut buffers.slots {
                    if slot.row != 0 {
                        slot.reset(0);
                    }
                }
            }
            bridge.playing.store(0, Ordering::Release);
            self.gain = 0.0;
            return;
        }

        let mut buffers = bridge.buffers.lock();
        if let Some(i) = buffers.active {
            if buffers.slots[i].failed && buffers.slots[i].samples.len() < 2 {
                buffers.active = buffers.incoming.take();
            }
        }
        if let Some(i) = buffers.incoming {
            if buffers.slots[i].failed && buffers.slots[i].samples.len() < 2 {
                buffers.incoming = None;
            }
        }

        let settings = bridge.settings.load(Ordering::Relaxed);
        if buffers.incoming.is_none() {
            if let Some(i) = buffers
                .slots
                .iter()
                .position(|slot| slot.row == row && slot.ready())
            {
                match buffers.active {
                    None => buffers.active = Some(i),
                    Some(current) if current != i => {
                        buffers.incoming = Some(i);
                        self.fade = 0.0;
                        self.fade_seconds = f32::from_bits(settings as u32).clamp(1.0, 2.0);
                    }
                    Some(_) => {}
                }
            }
        }
        let Some(mut active) = buffers.active else {
            bridge.playing.store(0, Ordering::Release);
            return;
        };
        let mut incoming = buffers.incoming;
        let target_gain = f32::from_bits((settings >> 32) as u32);
        let gain_step = 1.0 / (0.025 * rate as f32);
        let fade_step = 1.0 / (f64::from(self.fade_seconds) * f64::from(rate));
        for frame in stereo.chunks_exact_mut(2) {
            self.gain += (target_gain - self.gain).clamp(-gain_step, gain_step);
            let active_gain = buffers.slots[active].track_gain;
            let [mut left, mut right] = buffers.slots[active].sample(rate);
            left *= active_gain;
            right *= active_gain;
            if let Some(next) = incoming {
                let next_gain = buffers.slots[next].track_gain;
                let [new_l, new_r] = buffers.slots[next].sample(rate);
                let (fade_in, fade_out) =
                    ((self.fade * std::f64::consts::FRAC_PI_2) as f32).sin_cos();
                left = left * fade_out + new_l * next_gain * fade_in;
                right = right * fade_out + new_r * next_gain * fade_in;
                self.fade += fade_step;
                if self.fade >= 1.0 {
                    buffers.slots[active].reset(0);
                    active = next;
                    incoming = None;
                }
            }
            frame[0] += left * self.gain;
            frame[1] += right * self.gain;
        }
        buffers.active = Some(active);
        buffers.incoming = incoming;
        let displayed = incoming.filter(|_| self.fade >= 0.5).unwrap_or(active);
        bridge
            .playing
            .store(buffers.slots[displayed].row, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crossfade_preserves_power_between_uncorrelated_stereo_decks() {
        let bridge = BgmBridge::new();
        let mut deck = BgmDeck::new(Arc::clone(&bridge));
        let rate = 8_000;
        {
            let mut b = bridge.buffers.lock();
            for (i, slot) in b.slots.iter_mut().enumerate() {
                slot.row = i as u32 + 1;
                slot.sample_rate = rate;
                let mut frame = [0.0, 0.0];
                frame[i] = 0.4;
                slot.samples.extend(std::iter::repeat_n(frame, CAPACITY));
            }
            b.active = Some(0);
        }
        bridge.request(2, 1.0, 1.5);
        bridge.set_audible(true);
        deck.gain = 1.0;
        let mut pcm = vec![0.0; 12_002 * 2];
        deck.mix(&mut pcm, rate);
        for frame in pcm.chunks_exact(2) {
            assert!((frame[0].powi(2) + frame[1].powi(2) - 0.16).abs() < 1e-6);
        }
        assert_eq!(bridge.playing(), 2);
        assert!(pcm[0] > 0.39 && pcm[1].abs() < 1e-6);
        assert!(pcm[pcm.len() - 1] > 0.39);
    }

    #[test]
    fn track_static_gain_applies_during_deck_mix() {
        let bridge = BgmBridge::new();
        let mut deck = BgmDeck::new(Arc::clone(&bridge));
        let rate = 8_000;
        {
            let mut b = bridge.buffers.lock();
            b.slots[0].reset(110); // 海风飘香 gain = 1.35
            b.slots[0].sample_rate = rate;
            b.slots[0].samples.extend(std::iter::repeat_n([0.2, -0.2], CAPACITY));
            b.active = Some(0);
        }
        bridge.request(110, 1.0, 1.5);
        bridge.set_audible(true);
        deck.gain = 1.0;
        let mut pcm = [0.0; 16];
        deck.mix(&mut pcm, rate);
        assert!((pcm[0] - 0.27).abs() < 1e-5, "expected 0.2 * 1.35 = 0.27, got {}", pcm[0]);
        assert!((pcm[1] + 0.27).abs() < 1e-5);
    }

    #[test]
    fn source_cursor_interpolates_between_last_and_first_loop_frame() {
        let mut slot = Slot::new();
        slot.sample_rate = 44_100;
        slot.samples
            .extend([[0.1, -0.1], [0.2, -0.2], [0.3, -0.3], [0.2, -0.2]]);
        slot.fraction = 0.5;
        let [l, r] = slot.sample(48_000);
        assert!((l - 0.15).abs() < 1e-6 && (r + 0.15).abs() < 1e-6);
        assert!((slot.fraction - 0.41875).abs() < 1e-8);
    }

    #[test]
    fn real_cn_worker_primes_two_decks_while_the_first_keeps_playing() {
        use crate::audio::bgm_catalog::{Cue, Theme};
        use crate::ffxiv_assets::{normalize_ffxiv_root, resolve_ffxiv_root};
        use std::time::Instant;

        let root = normalize_ffxiv_root(&resolve_ffxiv_root());
        if !root.join("game/sqpack").is_dir() {
            eprintln!(
                "BGM assets unavailable at {}. Dual-deck check skipped.",
                root.display()
            );
            return;
        }
        let bridge = BgmBridge::new();
        // This load path does not send any config writes.
        let (tx, task) = worker(Arc::clone(&bridge), root, PathBuf::new()).unwrap();
        let mut deck = BgmDeck::new(Arc::clone(&bridge));
        let wait_for = |row| {
            let until = Instant::now() + Duration::from_secs(5);
            while bridge.ready.load(Ordering::Acquire) != row {
                assert!(Instant::now() < until, "BGM row {row} not ready");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let limgrave = Theme::ClassicMix.track(Cue::Limgrave).row;
        let remembrance = Theme::ClassicMix.track(Cue::Remembrance).row;
        bridge.request(limgrave, 0.55, 1.5);
        wait_for(limgrave);
        bridge.set_audible(true);
        let mut output = [0.0; 2048];
        deck.mix(&mut output, 48_000);
        assert_eq!(bridge.playing(), limgrave);
        assert!(output.iter().any(|&sample| sample != 0.0));

        bridge.request(remembrance, 0.55, 1.5);
        wait_for(remembrance);
        output.fill(0.0);
        deck.mix(&mut output, 48_000);
        assert_eq!(bridge.playing(), limgrave);
        assert!(output.iter().any(|&sample| sample != 0.0));
        let buffers = bridge.buffers.lock();
        assert!(buffers.active.is_some() && buffers.incoming.is_some());
        let pcm_bytes = buffers
            .slots
            .iter()
            .map(|slot| slot.samples.capacity() * std::mem::size_of::<Stereo>())
            .sum::<usize>();
        assert_eq!(pcm_bytes, 524_288);
        println!("W10c bounded rings = {pcm_bytes} bytes");
        drop(buffers);
        drop(tx);
        task.join().unwrap();
    }
}
