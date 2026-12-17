use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use parking_lot::Mutex;
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

const WINDOW_SIZE: usize = 256;

static QPC_FREQ: OnceLock<f64> = OnceLock::new();

#[inline]
pub fn qpc_now() -> i64 {
    let mut counter = 0i64;
    unsafe {
        let _ = QueryPerformanceCounter(&mut counter);
    }
    counter
}

#[inline]
pub fn qpc_ticks_to_ms(ticks: u64) -> f64 {
    let freq = *QPC_FREQ.get_or_init(|| {
        let mut f = 1i64;
        unsafe {
            let _ = QueryPerformanceFrequency(&mut f);
        }
        (f.max(1)) as f64
    });
    (ticks as f64) * 1000.0 / freq
}

/// Lock-free per-frame accumulator for hook CPU ticks (accumulated across all hook calls in 1 frame).
static FRAME_HOOK_CPU_TICKS: AtomicU64 = AtomicU64::new(0);
static FRAME_BARRIER_CALLS: AtomicU64 = AtomicU64::new(0);
static FRAME_CLEAR_DSV_CALLS: AtomicU64 = AtomicU64::new(0);

#[inline]
pub fn record_hook_cpu_ticks(ticks: u64) {
    FRAME_HOOK_CPU_TICKS.fetch_add(ticks, Ordering::Relaxed);
}

#[inline]
pub fn inc_barrier_calls() {
    FRAME_BARRIER_CALLS.fetch_add(1, Ordering::Relaxed);
}

#[inline]
pub fn inc_clear_dsv_calls() {
    FRAME_CLEAR_DSV_CALLS.fetch_add(1, Ordering::Relaxed);
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MetricsSnapshot {
    pub hook_cpu_last_ms: f64,
    pub hook_cpu_p95_ms: f64,
    pub gpu_pass_last_ms: f64,
    pub gpu_pass_p95_ms: f64,
    /// Cumulative valid queries. Repeated values mean the GPU window did not advance.
    pub gpu_samples: u64,
    pub barrier_calls_per_frame: u64,
    pub clear_dsv_calls_per_frame: u64,
    pub fps: f32,
}

struct RollingWindow {
    buf: [f64; WINDOW_SIZE],
    len: usize,
    cursor: usize,
}

impl RollingWindow {
    const fn new() -> Self {
        Self {
            buf: [0.0; WINDOW_SIZE],
            len: 0,
            cursor: 0,
        }
    }

    fn push(&mut self, value: f64) {
        self.buf[self.cursor] = value;
        self.cursor = (self.cursor + 1) % WINDOW_SIZE;
        if self.len < WINDOW_SIZE {
            self.len += 1;
        }
    }

    fn p95(&self) -> f64 {
        if self.len == 0 {
            return 0.0;
        }
        let mut scratch = [0.0f64; WINDOW_SIZE];
        scratch[..self.len].copy_from_slice(&self.buf[..self.len]);
        let idx = ((self.len - 1) * 95) / 100;
        let (_, value, _) = scratch[..self.len].select_nth_unstable_by(idx, f64::total_cmp);
        *value
    }
}

struct MetricsState {
    hook_cpu_ms: RollingWindow,
    gpu_pass_ms: RollingWindow,
    last_snapshot: MetricsSnapshot,
}

static METRICS: Mutex<MetricsState> = Mutex::new(MetricsState {
    hook_cpu_ms: RollingWindow::new(),
    gpu_pass_ms: RollingWindow::new(),
    last_snapshot: MetricsSnapshot {
        hook_cpu_last_ms: 0.0,
        hook_cpu_p95_ms: 0.0,
        gpu_pass_last_ms: 0.0,
        gpu_pass_p95_ms: 0.0,
        gpu_samples: 0,
        barrier_calls_per_frame: 0,
        clear_dsv_calls_per_frame: 0,
        fps: 0.0,
    },
});

/// Called once per Present frame to roll up atomic hook counters into p95 metrics.
pub fn end_frame(fps: f32) -> MetricsSnapshot {
    let ticks = FRAME_HOOK_CPU_TICKS.swap(0, Ordering::Relaxed);
    let barriers = FRAME_BARRIER_CALLS.swap(0, Ordering::Relaxed);
    let clears = FRAME_CLEAR_DSV_CALLS.swap(0, Ordering::Relaxed);
    let hook_ms = qpc_ticks_to_ms(ticks);

    let mut state = METRICS.lock();
    state.hook_cpu_ms.push(hook_ms);
    let snap = MetricsSnapshot {
        hook_cpu_last_ms: hook_ms,
        hook_cpu_p95_ms: state.hook_cpu_ms.p95(),
        gpu_pass_last_ms: state.last_snapshot.gpu_pass_last_ms,
        // Only record_gpu_pass_ms advances the window and recomputes this percentile.
        gpu_pass_p95_ms: state.last_snapshot.gpu_pass_p95_ms,
        gpu_samples: state.last_snapshot.gpu_samples,
        barrier_calls_per_frame: barriers,
        clear_dsv_calls_per_frame: clears,
        fps,
    };
    state.last_snapshot = snap;
    snap
}

/// Record a resolved (non-stalling) GPU timestamp duration for the 3D pass.
pub fn record_gpu_pass_ms(ms: f64) {
    if !ms.is_finite() || ms < 0.0 || ms > 1000.0 {
        return;
    }
    let mut state = METRICS.lock();
    state.gpu_pass_ms.push(ms);
    state.last_snapshot.gpu_samples = state.last_snapshot.gpu_samples.saturating_add(1);
    state.last_snapshot.gpu_pass_last_ms = ms;
    state.last_snapshot.gpu_pass_p95_ms = state.gpu_pass_ms.p95();
}

pub fn snapshot() -> MetricsSnapshot {
    METRICS.lock().last_snapshot
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rolling_window_p95_computes_accurately() {
        let mut w = RollingWindow::new();
        for i in 1..=100 {
            w.push(i as f64);
        }
        assert_eq!(w.p95(), 95.0);
    }

    #[test]
    fn percentile_matches_sorted_reference_across_wraps() {
        let mut w = RollingWindow::new();
        let mut values = Vec::new();
        for i in 0..(3 * WINDOW_SIZE) {
            let value = ((i * 73) % 137) as f64 / 100.0;
            w.push(value);
            values.push(value);
            let mut sorted = values[values.len().saturating_sub(WINDOW_SIZE)..].to_vec();
            sorted.sort_by(f64::total_cmp);
            assert_eq!(w.p95(), sorted[(sorted.len() - 1) * 95 / 100]);
        }
    }

    #[test]
    fn rolling_window_handles_empty_and_wrap() {
        let mut w = RollingWindow::new();
        assert_eq!(w.p95(), 0.0);
        for _ in 0..300 {
            w.push(0.12);
        }
        assert!((w.p95() - 0.12).abs() < 1e-9);
    }
}
