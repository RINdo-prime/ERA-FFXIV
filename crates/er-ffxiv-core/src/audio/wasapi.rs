//! Dedicated background Windows WASAPI shared-mode audio output thread (`W04a` Gate c).
//!
//! Strictly observes Hard Constraint #6 & #3:
//! - ZERO audio MinHooks, ZERO modifications to Elden Ring Wwise `.bnk`/`.wem` files.
//! - Runs entirely on a dedicated background thread (`sam-audio-wasapi`) fed by a bounded
//!   non-blocking `SyncSender<AudioCommand>` (`try_send`) — NEVER blocks D3D12 `Present` or game threads.
//! - Entire thread entry wrapped in `catch_unwind`; missing audio devices or hotplug invalidation
//!   degrade cleanly to silent no-op and auto-recover without crashing the game.

use std::panic;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender, TryRecvError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use windows::core::GUID;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_E_DEVICE_INVALIDATED, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVE_FORMAT_PCM,
};
use windows::Win32::Media::KernelStreaming::WAVE_FORMAT_EXTENSIBLE;
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use crate::logging;

use super::bgm_deck::{BgmBridge, BgmDeck};
use super::mixer::{AudioCommand, AudioCommandSink, AudioMixer};

/// Standard Win32 KSDATAFORMAT_SUBTYPE_PCM (`{00000001-0000-0010-8000-00aa00389b71}`).
const SUBTYPE_PCM: GUID = GUID::from_u128(0x0000_0001_0000_0010_8000_00aa_0038_9b71);
/// Standard Win32 KSDATAFORMAT_SUBTYPE_IEEE_FLOAT (`{00000003-0000-0010-8000-00aa00389b71}`).
const SUBTYPE_IEEE_FLOAT: GUID = GUID::from_u128(0x0000_0003_0000_0010_8000_00aa_0038_9b71);

/// Bounded non-blocking command channel capacity.
const COMMAND_CHANNEL_CAP: usize = 256;
/// Requested shared-mode WASAPI buffer duration in 100-ns units (30 ms = 300,000).
/// Low latency (~10–20ms effective period) while eliminating underruns under heavy DX12 load.
const BUFFER_DURATION_HNS: i64 = 300_000;
/// Event wait timeout in ms so mute/shutdown commands are processed promptly even if device stalls.
const WAIT_TIMEOUT_MS: u32 = 40;

#[derive(Debug, Clone, Default)]
pub struct AudioDiagnostics {
    pub backend_ok: bool,
    pub device_sample_rate: u32,
    pub device_channels: u32,
    pub scd_cached: usize,
    pub scd_decodes: u64,
    pub active_voices: usize,
    pub total_played: u64,
    pub debounced_clips: u64,
    pub roll_fades: u64,
    pub underruns: u64,
    pub dropped_commands: u64,
}

struct SharedAudioTelemetry {
    backend_ok: AtomicBool,
    device_sample_rate: AtomicU32,
    device_channels: AtomicU32,
    scd_cached: AtomicU32,
    scd_decodes: AtomicU64,
    active_voices: AtomicU32,
    total_played: AtomicU64,
    debounced_clips: AtomicU64,
    roll_fades: AtomicU64,
    underruns: AtomicU64,
    dropped_commands: AtomicU64,
}

impl SharedAudioTelemetry {
    fn new(scd_cached: usize, scd_decodes: u64) -> Self {
        Self {
            backend_ok: AtomicBool::new(false),
            device_sample_rate: AtomicU32::new(0),
            device_channels: AtomicU32::new(0),
            scd_cached: AtomicU32::new(scd_cached as u32),
            scd_decodes: AtomicU64::new(scd_decodes),
            active_voices: AtomicU32::new(0),
            total_played: AtomicU64::new(0),
            debounced_clips: AtomicU64::new(0),
            roll_fades: AtomicU64::new(0),
            underruns: AtomicU64::new(0),
            dropped_commands: AtomicU64::new(0),
        }
    }

    fn snapshot(&self) -> AudioDiagnostics {
        AudioDiagnostics {
            backend_ok: self.backend_ok.load(Ordering::Acquire),
            device_sample_rate: self.device_sample_rate.load(Ordering::Acquire),
            device_channels: self.device_channels.load(Ordering::Acquire),
            scd_cached: self.scd_cached.load(Ordering::Acquire) as usize,
            scd_decodes: self.scd_decodes.load(Ordering::Acquire),
            active_voices: self.active_voices.load(Ordering::Acquire) as usize,
            total_played: self.total_played.load(Ordering::Acquire),
            debounced_clips: self.debounced_clips.load(Ordering::Acquire),
            roll_fades: self.roll_fades.load(Ordering::Acquire),
            underruns: self.underruns.load(Ordering::Acquire),
            dropped_commands: self.dropped_commands.load(Ordering::Acquire),
        }
    }
}

/// Handle to the independent WASAPI background audio engine.
pub struct WasapiAudioEngine {
    tx: Option<SyncSender<AudioCommand>>,
    thread: Option<thread::JoinHandle<()>>,
    telemetry: Arc<SharedAudioTelemetry>,
}

impl WasapiAudioEngine {
    /// Spawn the background WASAPI shared-mode mixer thread.
    /// Never fails fatally: if audio hardware is missing, degrades cleanly to silent mode.
    pub fn spawn(scd_cached: usize, scd_decodes: u64) -> Self {
        Self::spawn_with_bgm(scd_cached, scd_decodes, None)
    }

    pub(crate) fn spawn_with_bgm(
        scd_cached: usize,
        scd_decodes: u64,
        bgm: Option<Arc<BgmBridge>>,
    ) -> Self {
        let (tx, rx) = mpsc::sync_channel::<AudioCommand>(COMMAND_CHANNEL_CAP);
        let telemetry = Arc::new(SharedAudioTelemetry::new(scd_cached, scd_decodes));
        let tel_bg = Arc::clone(&telemetry);

        let spawn_res = thread::Builder::new()
            .name("sam-audio-wasapi".to_string())
            .spawn(move || {
                let res = panic::catch_unwind(panic::AssertUnwindSafe(|| {
                    wasapi_thread_main(rx, &tel_bg, bgm);
                }));
                if let Err(_) = res {
                    tel_bg.backend_ok.store(false, Ordering::Release);
                    logging::log_error("PANIC caught in sam-audio-wasapi thread; audio degraded to silent.");
                }
            });

        let thread = spawn_res.map_err(|e| {
            logging::log_error(&format!(
                "Failed to spawn sam-audio-wasapi thread ({e}); continuing silently."
            ));
        }).ok();

        Self { tx: Some(tx), thread, telemetry }
    }

    pub fn diagnostics(&self) -> AudioDiagnostics {
        self.telemetry.snapshot()
    }

    pub fn backend_ok(&self) -> bool {
        self.telemetry.backend_ok.load(Ordering::Acquire)
    }

    /// Update reported `.scd` cache & decode counts after lazy per-job audio prewarm.
    pub fn update_cache_stats(&self, scd_cached: usize, scd_decodes: u64) {
        self.telemetry
            .scd_cached
            .store(scd_cached as u32, Ordering::Release);
        self.telemetry
            .scd_decodes
            .store(scd_decodes, Ordering::Release);
    }

    pub fn set_master_volume(&self, volume: f32) {
        self.send_command(AudioCommand::SetMasterVolume(volume));
    }

    pub fn set_ui_cue_settings(&self, enabled: bool, volume: f32) {
        self.send_command(AudioCommand::SetUiCueSettings { enabled, volume });
    }

    pub fn set_mute_state(&self, user_muted: bool, f8_hidden: bool, menu_open: bool) {
        self.send_command(AudioCommand::SetMuteState {
            user_muted,
            f8_hidden,
            menu_open,
        });
    }

    pub fn stop_all(&self) {
        self.send_command(AudioCommand::StopAll);
    }
}

impl AudioCommandSink for WasapiAudioEngine {
    #[inline]
    fn send_command(&self, cmd: AudioCommand) {
        // Strictly non-blocking: NEVER stalls Present or game threads.
        if self.tx.as_ref().is_some_and(|tx| tx.try_send(cmd).is_err()) {
            self.telemetry
                .dropped_commands
                .fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl Drop for WasapiAudioEngine {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            let _ = tx.try_send(AudioCommand::Shutdown);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OutputSampleFormat {
    Float32,
    Int16,
}

struct ComGuard(bool);
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                CoUninitialize();
            }
        }
    }
}

struct CoTaskMemGuard(*mut WAVEFORMATEX);
impl Drop for CoTaskMemGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CoTaskMemFree(Some(self.0 as *const std::ffi::c_void));
            }
        }
    }
}

struct EventHandleGuard(HANDLE);
impl Drop for EventHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

unsafe fn detect_sample_format(mix_fmt: *const WAVEFORMATEX) -> Result<(u32, u16, OutputSampleFormat), String> {
    let wf = &*mix_fmt;
    let sr = wf.nSamplesPerSec;
    let ch = wf.nChannels;
    let bps = wf.wBitsPerSample;
    let tag = wf.wFormatTag as u32;

    if sr == 0 || ch == 0 {
        return Err(format!("invalid WASAPI mix format sr={sr} ch={ch}"));
    }

    let fmt = if tag == WAVE_FORMAT_IEEE_FLOAT && bps == 32 {
        OutputSampleFormat::Float32
    } else if tag == WAVE_FORMAT_PCM && bps == 16 {
        OutputSampleFormat::Int16
    } else if tag == WAVE_FORMAT_EXTENSIBLE {
        let ext = &*(mix_fmt as *const WAVEFORMATEXTENSIBLE);
        let sub: GUID = std::ptr::addr_of!(ext.SubFormat).read_unaligned();
        if sub == SUBTYPE_IEEE_FLOAT && bps == 32 {
            OutputSampleFormat::Float32
        } else if sub == SUBTYPE_PCM && bps == 16 {
            OutputSampleFormat::Int16
        } else {
            return Err(format!(
                "unsupported WASAPI extensible subformat {:?} bps={bps}",
                sub
            ));
        }
    } else {
        return Err(format!("unsupported WASAPI format tag=0x{tag:x} bps={bps}"));
    };

    Ok((sr, ch, fmt))
}

struct ActiveWasapiSession {
    audio_client: IAudioClient,
    render_client: IAudioRenderClient,
    event: EventHandleGuard,
    buffer_frames: u32,
    sample_rate: u32,
    channels: u16,
    sample_format: OutputSampleFormat,
    first_fill: bool,
}

impl Drop for ActiveWasapiSession {
    fn drop(&mut self) {
        unsafe {
            let _ = self.audio_client.Stop();
        }
    }
}

unsafe fn open_default_wasapi_session() -> Result<ActiveWasapiSession, String> {
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            .map_err(|e| format!("CoCreateInstance(MMDeviceEnumerator) failed: {e:?}"))?;
    let device = enumerator
        .GetDefaultAudioEndpoint(eRender, eConsole)
        .map_err(|e| format!("GetDefaultAudioEndpoint failed: {e:?}"))?;
    let audio_client: IAudioClient = device
        .Activate(CLSCTX_ALL, None)
        .map_err(|e| format!("IMMDevice::Activate(IAudioClient) failed: {e:?}"))?;

    let mix_fmt_ptr = audio_client
        .GetMixFormat()
        .map_err(|e| format!("IAudioClient::GetMixFormat failed: {e:?}"))?;
    let _fmt_guard = CoTaskMemGuard(mix_fmt_ptr);

    let (sample_rate, channels, sample_format) = detect_sample_format(mix_fmt_ptr)?;

    audio_client
        .Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            BUFFER_DURATION_HNS,
            0,
            mix_fmt_ptr,
            None,
        )
        .map_err(|e| format!("IAudioClient::Initialize failed: {e:?}"))?;

    let event_handle = CreateEventW(None, false, false, None)
        .map_err(|e| format!("CreateEventW failed: {e:?}"))?;
    let event = EventHandleGuard(event_handle);

    audio_client
        .SetEventHandle(event.0)
        .map_err(|e| format!("IAudioClient::SetEventHandle failed: {e:?}"))?;

    let buffer_frames = audio_client
        .GetBufferSize()
        .map_err(|e| format!("IAudioClient::GetBufferSize failed: {e:?}"))?;
    let render_client: IAudioRenderClient = audio_client
        .GetService()
        .map_err(|e| format!("IAudioClient::GetService(IAudioRenderClient) failed: {e:?}"))?;

    // Pre-fill initial buffer with silence so Start() begins glitch-free.
    let ptr = render_client
        .GetBuffer(buffer_frames)
        .map_err(|e| format!("initial GetBuffer failed: {e:?}"))?;
    let bytes_per_sample = match sample_format {
        OutputSampleFormat::Float32 => 4usize,
        OutputSampleFormat::Int16 => 2usize,
    };
    let total_bytes = (buffer_frames as usize) * (channels as usize) * bytes_per_sample;
    std::ptr::write_bytes(ptr, 0, total_bytes);
    render_client
        .ReleaseBuffer(buffer_frames, 0)
        .map_err(|e| format!("initial ReleaseBuffer failed: {e:?}"))?;

    audio_client
        .Start()
        .map_err(|e| format!("IAudioClient::Start failed: {e:?}"))?;

    Ok(ActiveWasapiSession {
        audio_client,
        render_client,
        event,
        buffer_frames,
        sample_rate,
        channels,
        sample_format,
        first_fill: true,
    })
}

fn write_stereo_to_wasapi_buffer(
    dst: *mut u8,
    stereo: &[f32],
    frames: usize,
    dst_channels: u16,
    fmt: OutputSampleFormat,
) {
    let ch = dst_channels as usize;
    match fmt {
        OutputSampleFormat::Float32 => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst as *mut f32, frames * ch) };
            if ch == 2 {
                out.copy_from_slice(&stereo[..frames * 2]);
            } else if ch == 1 {
                for i in 0..frames {
                    out[i] = 0.5 * (stereo[i * 2] + stereo[i * 2 + 1]);
                }
            } else {
                out.fill(0.0);
                for i in 0..frames {
                    out[i * ch] = stereo[i * 2];
                    out[i * ch + 1] = stereo[i * 2 + 1];
                }
            }
        }
        OutputSampleFormat::Int16 => {
            let out = unsafe { std::slice::from_raw_parts_mut(dst as *mut i16, frames * ch) };
            let to_i16 = |v: f32| -> i16 { (v.clamp(-1.0, 1.0) * 32767.0).round() as i16 };
            if ch == 2 {
                for i in 0..frames {
                    out[i * 2] = to_i16(stereo[i * 2]);
                    out[i * 2 + 1] = to_i16(stereo[i * 2 + 1]);
                }
            } else if ch == 1 {
                for i in 0..frames {
                    out[i] = to_i16(0.5 * (stereo[i * 2] + stereo[i * 2 + 1]));
                }
            } else {
                out.fill(0);
                for i in 0..frames {
                    out[i * ch] = to_i16(stereo[i * 2]);
                    out[i * ch + 1] = to_i16(stereo[i * 2 + 1]);
                }
            }
        }
    }
}

fn drain_commands(rx: &mpsc::Receiver<AudioCommand>, mixer: &mut AudioMixer) -> bool {
    loop {
        match rx.try_recv() {
            Ok(cmd) => {
                if mixer.apply_command(cmd) {
                    return true;
                }
            }
            Err(TryRecvError::Empty) => return false,
            Err(TryRecvError::Disconnected) => return true,
        }
    }
}

fn wasapi_thread_main(
    rx: mpsc::Receiver<AudioCommand>,
    tel: &SharedAudioTelemetry,
    bgm: Option<Arc<BgmBridge>>,
) {
    let com_hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let _com_guard = ComGuard(com_hr.is_ok());

    let mut mixer = AudioMixer::new().with_bgm(bgm.map(BgmDeck::new));
    let mut scratch_stereo: Vec<f32> = Vec::with_capacity(4096 * 2);
    let mut session: Option<ActiveWasapiSession> = None;
    let mut last_open_attempt = Instant::now() - Duration::from_secs(10);
    let mut logged_open_err = false;

    loop {
        if drain_commands(&rx, &mut mixer) {
            break;
        }

        // Lazy open / hotplug recovery every 2 seconds if no active session.
        if session.is_none() && last_open_attempt.elapsed() >= Duration::from_secs(2) {
            last_open_attempt = Instant::now();
            match unsafe { open_default_wasapi_session() } {
                Ok(s) => {
                    tel.device_sample_rate.store(s.sample_rate, Ordering::Release);
                    tel.device_channels.store(s.channels as u32, Ordering::Release);
                    tel.backend_ok.store(true, Ordering::Release);
                    logged_open_err = false;
                    logging::log_info(&format!(
                        "W04a WASAPI shared-mode audio started: {}Hz {}ch {:?} buf={}f",
                        s.sample_rate, s.channels, s.sample_format, s.buffer_frames
                    ));
                    session = Some(s);
                }
                Err(e) => {
                    tel.backend_ok.store(false, Ordering::Release);
                    if !logged_open_err {
                        logging::log_warn(&format!(
                            "W04a WASAPI audio unavailable ({e}); silently degraded with auto-retry."
                        ));
                        logged_open_err = true;
                    }
                }
            }
        }

        if let Some(ref mut s) = session {
            unsafe {
                let _ = WaitForSingleObject(s.event.0, WAIT_TIMEOUT_MS);
            }
            if drain_commands(&rx, &mut mixer) {
                break;
            }

            let padding_res = unsafe { s.audio_client.GetCurrentPadding() };
            let padding = match padding_res {
                Ok(p) => p,
                Err(e) => {
                    if e.code() == AUDCLNT_E_DEVICE_INVALIDATED {
                        logging::log_warn("WASAPI audio device invalidated (hotplug); reconnecting...");
                    } else {
                        logging::log_warn(&format!("WASAPI GetCurrentPadding failed ({e:?}); resetting..."));
                    }
                    tel.backend_ok.store(false, Ordering::Release);
                    session = None;
                    continue;
                }
            };

            if !s.first_fill && padding == 0 && mixer.active_voice_count() > 0 {
                tel.underruns.fetch_add(1, Ordering::Relaxed);
            }
            s.first_fill = false;

            let frames_avail = s.buffer_frames.saturating_sub(padding);
            if frames_avail > 0 {
                let needed = (frames_avail as usize) * 2;
                if scratch_stereo.len() < needed {
                    scratch_stereo.resize(needed, 0.0);
                }
                mixer.render_stereo_f32(&mut scratch_stereo[..needed], s.sample_rate);

                let write_res: windows::core::Result<()> = (|| unsafe {
                    let ptr = s.render_client.GetBuffer(frames_avail)?;
                    write_stereo_to_wasapi_buffer(
                        ptr,
                        &scratch_stereo[..needed],
                        frames_avail as usize,
                        s.channels,
                        s.sample_format,
                    );
                    s.render_client.ReleaseBuffer(frames_avail, 0)
                })();
                if let Err(e) = write_res {
                    logging::log_warn(&format!("WASAPI render buffer error ({e:?}); resetting..."));
                    tel.backend_ok.store(false, Ordering::Release);
                    session = None;
                }
            }

            tel.active_voices
                .store(mixer.active_voice_count() as u32, Ordering::Release);
            tel.total_played
                .store(mixer.total_played(), Ordering::Release);
            tel.debounced_clips
                .store(mixer.debounced_clips(), Ordering::Release);
            tel.roll_fades.store(mixer.roll_fades(), Ordering::Release);
        } else {
            // Silent degraded standby: drain commands cleanly without busy spinning.
            thread::sleep(Duration::from_millis(50));
            tel.active_voices.store(0, Ordering::Release);
        }
    }

    tel.backend_ok.store(false, Ordering::Release);
}
