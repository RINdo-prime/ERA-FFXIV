//! Cold-path D3D12 depth capture & 3D pass injection hooks.
//!
//! Strict Hook Budget (<= 4 custom D3D12 hooks; we use exactly 3):
//! 1. `ID3D12Device::CreateDepthStencilView` (cold path — captures BOTH Committed & Placed depth
//!    resources AND maps `D3D12_CPU_DESCRIPTOR_HANDLE -> ID3D12Resource`).
//! 2. `ID3D12GraphicsCommandList::ClearDepthStencilView` (locks main scene depth on Reverse-Z `0.0`).
//! 3. `ID3D12GraphicsCommandList::ResourceBarrier` (zero-lock single-pointer atomic state tracking
//!    + triggers 3D ring pass once per frame right after `hudhook`'s `PRESENT -> RENDER_TARGET`).

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem;
use std::panic;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::OnceLock;

use hudhook::mh::{MH_ApplyQueued, MH_Initialize, MhHook, MH_STATUS};
use parking_lot::Mutex;
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_11_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory2, IDXGIFactory2, DXGI_CREATE_FACTORY_FLAGS};
use windows::Win32::System::Threading::GetCurrentThreadId;

use crate::{logging, metrics, overlay, ring_pass};

type CreateDepthStencilViewFn = unsafe extern "system" fn(
    this: *mut c_void,
    p_resource: *mut c_void,
    p_desc: *const D3D12_DEPTH_STENCIL_VIEW_DESC,
    dest_descriptor: D3D12_CPU_DESCRIPTOR_HANDLE,
);

type ClearDepthStencilViewFn = unsafe extern "system" fn(
    this: *mut c_void,
    dsv: D3D12_CPU_DESCRIPTOR_HANDLE,
    clear_flags: D3D12_CLEAR_FLAGS,
    depth: f32,
    stencil: u8,
    num_rects: u32,
    p_rects: *const windows::Win32::Foundation::RECT,
);

pub type ResourceBarrierFn = unsafe extern "system" fn(
    this: *mut c_void,
    num_barriers: u32,
    p_barriers: *const D3D12_RESOURCE_BARRIER,
);

struct HookTrampolines {
    create_dsv: CreateDepthStencilViewFn,
    clear_dsv: ClearDepthStencilViewFn,
    resource_barrier: ResourceBarrierFn,
}

static TRAMPOLINES: OnceLock<HookTrampolines> = OnceLock::new();
static HOOKS_INSTALLED: AtomicBool = AtomicBool::new(false);

// --- Lock-free hot-path atomics ---
/// Raw COM pointer (`*mut c_void` as `usize`) of the single locked main depth `ID3D12Resource`.
static TRACKED_DEPTH_PTR: AtomicUsize = AtomicUsize::new(0);
/// `D3D12_CPU_DESCRIPTOR_HANDLE.ptr` of the locked main depth DSV.
static LOCKED_DSV_PTR: AtomicUsize = AtomicUsize::new(0);
/// Latest known `D3D12_RESOURCE_STATES` of subresource 0 (depth plane) of `TRACKED_DEPTH_PTR`.
static TRACKED_DEPTH_STATE: AtomicU32 = AtomicU32::new(D3D12_RESOURCE_STATE_DEPTH_WRITE.0 as u32);
/// Number of Reverse-Z (0.0) clears observed on the locked depth resource.
static LOCKED_CLEAR_COUNT: AtomicU64 = AtomicU64::new(0);
/// Monotonic frame counter updated once per frame in `on_frame_begin()`.
static CURRENT_FRAME_INDEX: AtomicU64 = AtomicU64::new(0);
/// Frame index of the most recent `ClearDSV(0.0)` observed on the currently locked depth resource.
static LOCKED_LAST_CLEAR_FRAME: AtomicU64 = AtomicU64::new(0);
/// Frame index until which newly created actively-cleared full-res buffers may promote over
/// boot/title-screen/loading-screen buffers (armed when entering the playable world).
static WORLD_REACQUIRE_UNTIL_FRAME: AtomicU64 = AtomicU64::new(0);
/// Desired target viewport size (updated once per frame from ImGui `display_size`) for scoring depth candidates.
static TARGET_WIDTH: AtomicU32 = AtomicU32::new(2560);
static TARGET_HEIGHT: AtomicU32 = AtomicU32::new(1440);

/// Armed by `SamProbeOverlay::render()` right before `hudhook` records its command list.
static PENDING_3D_PASS_ARMED: AtomicBool = AtomicBool::new(false);
static PENDING_3D_PASS_TID: AtomicU32 = AtomicU32::new(0);

#[derive(Clone)]
pub struct DepthCandidate {
    pub resource_raw: usize,
    pub resource: ID3D12Resource,
    pub dsv_ptr: usize,
    pub width: u32,
    pub height: u32,
    pub res_format: DXGI_FORMAT,
    pub dsv_format: DXGI_FORMAT,
    pub srv_format: Option<DXGI_FORMAT>,
    pub deny_srv: bool,
    pub reverse_z_clears: u64,
    pub created_seq: u64,
    pub last_clear_frame: u64,
    pub logged_first_clear: bool,
}

#[derive(Debug, Clone)]
pub struct DepthInfo {
    pub locked: bool,
    pub resource_raw: usize,
    pub width: u32,
    pub height: u32,
    pub res_format: DXGI_FORMAT,
    pub dsv_format: DXGI_FORMAT,
    pub srv_format: Option<DXGI_FORMAT>,
    pub deny_srv: bool,
    pub tracked_state: D3D12_RESOURCE_STATES,
    pub clear_count: u64,
    pub clear_age_frames: u64,
    pub total_candidates: usize,
}

impl Default for DepthInfo {
    fn default() -> Self {
        Self {
            locked: false,
            resource_raw: 0,
            width: 0,
            height: 0,
            res_format: DXGI_FORMAT_UNKNOWN,
            dsv_format: DXGI_FORMAT_UNKNOWN,
            srv_format: None,
            deny_srv: false,
            tracked_state: D3D12_RESOURCE_STATE_COMMON,
            clear_count: 0,
            clear_age_frames: 0,
            total_candidates: 0,
        }
    }
}

struct ColdDepthRegistry {
    by_dsv: HashMap<usize, DepthCandidate>,
    locked: Option<DepthCandidate>,
    retired: Vec<(u64, ID3D12Resource)>,
    frame_counter: u64,
    next_seq: u64,
}

static DEPTH_REGISTRY: OnceLock<Mutex<ColdDepthRegistry>> = OnceLock::new();

fn registry() -> &'static Mutex<ColdDepthRegistry> {
    DEPTH_REGISTRY.get_or_init(|| {
        Mutex::new(ColdDepthRegistry {
            by_dsv: HashMap::with_capacity(64),
            locked: None,
            retired: Vec::new(),
            frame_counter: 0,
            next_seq: 0,
        })
    })
}

/// Map a depth resource / DSV format to a compatible SRV format for shader depth sampling.
pub fn depth_to_srv_format(res_fmt: DXGI_FORMAT, dsv_fmt: DXGI_FORMAT) -> Option<DXGI_FORMAT> {
    match res_fmt {
        DXGI_FORMAT_R32G8X24_TYPELESS | DXGI_FORMAT_D32_FLOAT_S8X24_UINT => {
            Some(DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS)
        }
        DXGI_FORMAT_R32_TYPELESS | DXGI_FORMAT_D32_FLOAT => Some(DXGI_FORMAT_R32_FLOAT),
        DXGI_FORMAT_R24G8_TYPELESS | DXGI_FORMAT_D24_UNORM_S8_UINT => {
            Some(DXGI_FORMAT_R24_UNORM_X8_TYPELESS)
        }
        DXGI_FORMAT_R16_TYPELESS | DXGI_FORMAT_D16_UNORM => Some(DXGI_FORMAT_R16_UNORM),
        _ => match dsv_fmt {
            DXGI_FORMAT_D32_FLOAT_S8X24_UINT => Some(DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS),
            DXGI_FORMAT_D32_FLOAT => Some(DXGI_FORMAT_R32_FLOAT),
            DXGI_FORMAT_D24_UNORM_S8_UINT => Some(DXGI_FORMAT_R24_UNORM_X8_TYPELESS),
            DXGI_FORMAT_D16_UNORM => Some(DXGI_FORMAT_R16_UNORM),
            _ => None,
        },
    }
}

/// Score a depth buffer candidate against target back buffer dimensions.
/// Prefers exact match, then matching aspect ratio & larger resolution, then SRV-readable.
pub fn score_depth_candidate(
    width: u32,
    height: u32,
    target_w: u32,
    target_h: u32,
    srv_readable: bool,
) -> i64 {
    if width < 320 || height < 180 {
        return -1_000_000;
    }
    let mut score: i64 = 0;
    if width == target_w && height == target_h {
        score += 100_000;
    }
    let cand_aspect = (width as f64) / (height as f64);
    let tgt_aspect = (target_w.max(1) as f64) / (target_h.max(1) as f64);
    let aspect_diff = (cand_aspect - tgt_aspect).abs();
    if aspect_diff < 0.05 {
        score += 20_000;
    } else if aspect_diff > 0.3 {
        // Likely square shadow map (e.g. 2048x2048) — penalize strongly!
        score -= 80_000;
    }
    if srv_readable {
        score += 5_000;
    }
    // Prefer larger area up to target size
    let area = (width as i64) * (height as i64);
    score += (area / 1000).min(15_000);
    score
}

/// Decide whether an actively cleared Reverse-Z candidate should replace the currently locked depth buffer.
///
/// Prevents locking forever onto a dead title-screen or loading-screen depth buffer that shares the
/// exact same score (`2560x1440`, `R32G8X24_TYPELESS`) as the real live world depth buffer:
/// 1. Higher score always wins.
/// 2. Equal score wins immediately if the currently locked buffer has not been cleared to `0.0` for
///    `>= 2` frames (`stale`).
/// 3. Equal score also wins during the post-world-enter reacquire window if the candidate is a newer
///    resource (`cand_seq > cur_seq`) actively receiving `ClearDSV(0.0)`.
pub fn should_switch_depth_candidate(
    cand_score: i64,
    cand_resource: usize,
    cand_seq: u64,
    cur_locked: Option<(i64, usize, u64)>,
    now_frame: u64,
    locked_last_clear_frame: u64,
    world_reacquire_until: u64,
) -> bool {
    let Some((cur_score, cur_resource, cur_seq)) = cur_locked else {
        return cand_score > 0;
    };
    if cand_score > cur_score {
        return true;
    }
    if cand_score == cur_score && cand_resource != cur_resource {
        let cur_stale = now_frame.saturating_sub(locked_last_clear_frame) >= 2;
        if cur_stale {
            return true;
        }
        if now_frame <= world_reacquire_until && cand_seq > cur_seq {
            return true;
        }
    }
    false
}

/// Called once per frame from `SamProbeOverlay::before_render()` with current swap-chain dimensions.
pub fn on_frame_begin(width: u32, height: u32, frame_counter: u64) {
    CURRENT_FRAME_INDEX.store(frame_counter, Ordering::Relaxed);
    let prev_w = TARGET_WIDTH.swap(width.max(1), Ordering::Relaxed);
    let prev_h = TARGET_HEIGHT.swap(height.max(1), Ordering::Relaxed);
    let resized = prev_w != width.max(1) || prev_h != height.max(1);

    if let Some(mut reg) = registry().try_lock() {
        reg.frame_counter = frame_counter;
        if resized {
            logging::log_info(&format!(
                "Viewport resize detected ({prev_w}x{prev_h} -> {width}x{height}); unlocking stale main depth for re-acquisition"
            ));
            if let Some(old) = reg.locked.take() {
                reg.retired.push((frame_counter + 4, old.resource));
            }
            TRACKED_DEPTH_PTR.store(0, Ordering::Release);
            LOCKED_DSV_PTR.store(0, Ordering::Release);
            LOCKED_CLEAR_COUNT.store(0, Ordering::Relaxed);
            LOCKED_LAST_CLEAR_FRAME.store(0, Ordering::Relaxed);
        }
        // Safely release retired depth resources after 4 frames in flight.
        reg.retired.retain(|(retire_frame, _)| *retire_frame > frame_counter);
    }
}

/// Called when the player enters the live 3D game world (`in_world: false -> true`) so any
/// boot/title-screen/loading-screen depth handle yields immediately to the newly created live world
/// scene depth buffer.
pub fn on_world_enter(frame_counter: u64) {
    WORLD_REACQUIRE_UNTIL_FRAME.store(frame_counter.saturating_add(180), Ordering::Release);
    logging::log_info(&format!(
        "World entry detected at frame={frame_counter}: armed 180-frame live depth re-acquisition window"
    ));
}

/// Arm the single-frame 3D pass trigger right before `hudhook` records its D3D12 command list.
pub fn arm_3d_pass_for_current_thread() {
    let tid = unsafe { GetCurrentThreadId() };
    PENDING_3D_PASS_TID.store(tid, Ordering::Release);
    PENDING_3D_PASS_ARMED.store(true, Ordering::Release);
}

pub fn disarm_3d_pass() {
    PENDING_3D_PASS_ARMED.store(false, Ordering::Release);
}

pub fn current_depth_info() -> DepthInfo {
    let tracked_state = D3D12_RESOURCE_STATES(TRACKED_DEPTH_STATE.load(Ordering::Relaxed) as i32);
    let clear_count = LOCKED_CLEAR_COUNT.load(Ordering::Relaxed);
    let now_frame = CURRENT_FRAME_INDEX.load(Ordering::Relaxed);
    let last_clear = LOCKED_LAST_CLEAR_FRAME.load(Ordering::Relaxed);
    let clear_age_frames = now_frame.saturating_sub(last_clear);
    let Some(reg) = registry().try_lock() else {
        return DepthInfo {
            locked: TRACKED_DEPTH_PTR.load(Ordering::Relaxed) != 0,
            resource_raw: TRACKED_DEPTH_PTR.load(Ordering::Relaxed),
            tracked_state,
            clear_count,
            clear_age_frames,
            ..Default::default()
        };
    };
    if let Some(ref c) = reg.locked {
        DepthInfo {
            locked: true,
            resource_raw: c.resource_raw,
            width: c.width,
            height: c.height,
            res_format: c.res_format,
            dsv_format: c.dsv_format,
            srv_format: c.srv_format,
            deny_srv: c.deny_srv,
            tracked_state,
            clear_count,
            clear_age_frames,
            total_candidates: reg.by_dsv.len(),
        }
    } else {
        DepthInfo {
            locked: false,
            total_candidates: reg.by_dsv.len(),
            ..Default::default()
        }
    }
}

/// Borrow a cloned handle + metadata for the currently locked main depth resource.
pub fn locked_depth_snapshot() -> Option<(ID3D12Resource, DepthInfo)> {
    let tracked_state = D3D12_RESOURCE_STATES(TRACKED_DEPTH_STATE.load(Ordering::Acquire) as i32);
    let clear_count = LOCKED_CLEAR_COUNT.load(Ordering::Relaxed);
    let now_frame = CURRENT_FRAME_INDEX.load(Ordering::Relaxed);
    let last_clear = LOCKED_LAST_CLEAR_FRAME.load(Ordering::Relaxed);
    let clear_age_frames = now_frame.saturating_sub(last_clear);
    let reg = registry().try_lock()?;
    let c = reg.locked.as_ref()?;
    let info = DepthInfo {
        locked: true,
        resource_raw: c.resource_raw,
        width: c.width,
        height: c.height,
        res_format: c.res_format,
        dsv_format: c.dsv_format,
        srv_format: c.srv_format,
        deny_srv: c.deny_srv,
        tracked_state,
        clear_count,
        clear_age_frames,
        total_candidates: reg.by_dsv.len(),
    };
    Some((c.resource.clone(), info))
}

thread_local! {
    /// Set around internal `CreateDepthStencilView` calls (e.g. our self-owned half-res
    /// Early-Z DSV) so `create_dsv_detour` ignores them and never pollutes game depth tracking.
    static IN_INTERNAL_CREATE_DSV: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Execute `f` while instructing `create_dsv_detour` to bypass depth-candidate registration.
pub fn with_internal_dsv_guard<R>(f: impl FnOnce() -> R) -> R {
    struct Reset(bool);
    impl Drop for Reset {
        fn drop(&mut self) {
            IN_INTERNAL_CREATE_DSV.with(|c| c.set(self.0));
        }
    }
    let prev = IN_INTERNAL_CREATE_DSV.with(|c| {
        let old = c.get();
        c.set(true);
        old
    });
    let _guard = Reset(prev);
    f()
}

unsafe extern "system" fn create_dsv_detour(
    this: *mut c_void,
    p_resource: *mut c_void,
    p_desc: *const D3D12_DEPTH_STENCIL_VIEW_DESC,
    dest_descriptor: D3D12_CPU_DESCRIPTOR_HANDLE,
) {
    let orig = TRAMPOLINES.get().unwrap().create_dsv;
    orig(this, p_resource, p_desc, dest_descriptor);

    if IN_INTERNAL_CREATE_DSV.with(|c| c.get()) || overlay::is_faulted() || p_resource.is_null() {
        return;
    }

    let _ = panic::catch_unwind(|| {
        let Some(res) = ID3D12Resource::from_raw_borrowed(&p_resource) else {
            return;
        };
        let desc = res.GetDesc();
        if desc.Dimension != D3D12_RESOURCE_DIMENSION_TEXTURE2D
            || desc.SampleDesc.Count != 1
            || (desc.Flags & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL) == D3D12_RESOURCE_FLAG_NONE
            || desc.Width < 320
            || desc.Height < 180
        {
            return;
        }
        let dsv_format = if p_desc.is_null() {
            desc.Format
        } else {
            (*p_desc).Format
        };
        let deny_srv =
            (desc.Flags & D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE) != D3D12_RESOURCE_FLAG_NONE;
        let srv_format = if deny_srv {
            None
        } else {
            depth_to_srv_format(desc.Format, dsv_format)
        };

        let mut reg = registry().lock();
        reg.next_seq = reg.next_seq.wrapping_add(1);
        let created_seq = reg.next_seq;
        let candidate = DepthCandidate {
            resource_raw: p_resource as usize,
            resource: res.clone(),
            dsv_ptr: dest_descriptor.ptr,
            width: desc.Width as u32,
            height: desc.Height,
            res_format: desc.Format,
            dsv_format,
            srv_format,
            deny_srv,
            reverse_z_clears: 0,
            created_seq,
            last_clear_frame: 0,
            logged_first_clear: false,
        };

        let is_new = !reg.by_dsv.contains_key(&dest_descriptor.ptr);
        if let Some(old) = reg.by_dsv.insert(dest_descriptor.ptr, candidate) {
            if old.resource_raw != p_resource as usize {
                let retire_at = reg.frame_counter + 4;
                reg.retired.push((retire_at, old.resource));
            }
        }
        if is_new {
            logging::log_info(&format!(
                "Cold DSV candidate registered: seq={created_seq} dsv=0x{:x} res=0x{:x} {}x{} res_fmt={:?} dsv_fmt={:?} srv_fmt={:?} deny_srv={}",
                dest_descriptor.ptr,
                p_resource as usize,
                desc.Width,
                desc.Height,
                desc.Format,
                dsv_format,
                srv_format,
                deny_srv
            ));
        }
    });
}

unsafe extern "system" fn clear_dsv_detour(
    this: *mut c_void,
    dsv: D3D12_CPU_DESCRIPTOR_HANDLE,
    clear_flags: D3D12_CLEAR_FLAGS,
    depth: f32,
    stencil: u8,
    num_rects: u32,
    p_rects: *const windows::Win32::Foundation::RECT,
) {
    let t0 = metrics::qpc_now();
    metrics::inc_clear_dsv_calls();

    if !overlay::is_faulted()
        && (clear_flags & D3D12_CLEAR_FLAG_DEPTH) != D3D12_CLEAR_FLAGS(0)
        && depth == 0.0
    {
        let now_frame = CURRENT_FRAME_INDEX.load(Ordering::Relaxed);
        // Ultra-fast lock-free path if this is already our locked main depth DSV.
        if dsv.ptr == LOCKED_DSV_PTR.load(Ordering::Relaxed) && dsv.ptr != 0 {
            TRACKED_DEPTH_STATE.store(D3D12_RESOURCE_STATE_DEPTH_WRITE.0 as u32, Ordering::Relaxed);
            LOCKED_CLEAR_COUNT.fetch_add(1, Ordering::Relaxed);
            LOCKED_LAST_CLEAR_FRAME.store(now_frame, Ordering::Relaxed);
        } else {
            // Cold candidate evaluation path (only when unlocked or a different DSV clears to 0.0).
            let _ = panic::catch_unwind(|| {
                let Some(mut reg) = registry().try_lock() else {
                    return;
                };
                let target_w = TARGET_WIDTH.load(Ordering::Relaxed);
                let target_h = TARGET_HEIGHT.load(Ordering::Relaxed);

                let Some(cand) = reg.by_dsv.get_mut(&dsv.ptr) else {
                    return;
                };
                cand.reverse_z_clears += 1;
                cand.last_clear_frame = now_frame;
                let cand_score = score_depth_candidate(
                    cand.width,
                    cand.height,
                    target_w,
                    target_h,
                    cand.srv_format.is_some(),
                );
                if !cand.logged_first_clear && cand_score >= 100_000 {
                    cand.logged_first_clear = true;
                    logging::log_info(&format!(
                        "Full-res ClearDSV(0.0) candidate active: seq={} dsv=0x{:x} res=0x{:x} {}x{} score={cand_score} frame={now_frame}",
                        cand.created_seq,
                        cand.dsv_ptr,
                        cand.resource_raw,
                        cand.width,
                        cand.height,
                    ));
                }
                let cand_clone = cand.clone();

                // If another DSV handle aliases the exact same locked resource, refresh its liveness.
                if let Some(ref cur) = reg.locked {
                    if cur.resource_raw == cand_clone.resource_raw {
                        TRACKED_DEPTH_STATE
                            .store(D3D12_RESOURCE_STATE_DEPTH_WRITE.0 as u32, Ordering::Relaxed);
                        LOCKED_CLEAR_COUNT.fetch_add(1, Ordering::Relaxed);
                        LOCKED_LAST_CLEAR_FRAME.store(now_frame, Ordering::Relaxed);
                        return;
                    }
                }

                let cur_locked = reg.locked.as_ref().map(|cur| {
                    let cur_score = score_depth_candidate(
                        cur.width,
                        cur.height,
                        target_w,
                        target_h,
                        cur.srv_format.is_some(),
                    );
                    (cur_score, cur.resource_raw, cur.created_seq)
                });
                let locked_last_clear = LOCKED_LAST_CLEAR_FRAME.load(Ordering::Relaxed);
                let reacquire_until = WORLD_REACQUIRE_UNTIL_FRAME.load(Ordering::Relaxed);
                let should_switch = should_switch_depth_candidate(
                    cand_score,
                    cand_clone.resource_raw,
                    cand_clone.created_seq,
                    cur_locked,
                    now_frame,
                    locked_last_clear,
                    reacquire_until,
                );

                if should_switch {
                    let prev_res = reg.locked.as_ref().map(|c| c.resource_raw).unwrap_or(0);
                    let prev_stale = now_frame.saturating_sub(locked_last_clear);
                    logging::log_info(&format!(
                        "Locked main depth on ClearDSV(0.0): seq={} dsv=0x{:x} res=0x{:x} (prev=0x{:x} stale={}f) {}x{} res_fmt={:?} srv_fmt={:?} score={cand_score}",
                        cand_clone.created_seq,
                        cand_clone.dsv_ptr,
                        cand_clone.resource_raw,
                        prev_res,
                        prev_stale,
                        cand_clone.width,
                        cand_clone.height,
                        cand_clone.res_format,
                        cand_clone.srv_format,
                    ));
                    TRACKED_DEPTH_PTR.store(cand_clone.resource_raw, Ordering::Release);
                    LOCKED_DSV_PTR.store(cand_clone.dsv_ptr, Ordering::Release);
                    TRACKED_DEPTH_STATE
                        .store(D3D12_RESOURCE_STATE_DEPTH_WRITE.0 as u32, Ordering::Release);
                    LOCKED_CLEAR_COUNT.store(cand_clone.reverse_z_clears.max(1), Ordering::Relaxed);
                    LOCKED_LAST_CLEAR_FRAME.store(now_frame, Ordering::Relaxed);
                    if let Some(old) = reg.locked.replace(cand_clone) {
                        let retire_at = reg.frame_counter + 4;
                        reg.retired.push((retire_at, old.resource));
                    }
                }
            });
        }
    }

    let t1 = metrics::qpc_now();
    metrics::record_hook_cpu_ticks((t1 - t0).max(0) as u64);

    let orig = TRAMPOLINES.get().unwrap().clear_dsv;
    orig(this, dsv, clear_flags, depth, stencil, num_rects, p_rects);
}

unsafe extern "system" fn resource_barrier_detour(
    this: *mut c_void,
    num_barriers: u32,
    p_barriers: *const D3D12_RESOURCE_BARRIER,
) {
    let t0 = metrics::qpc_now();
    metrics::inc_barrier_calls();

    let orig = TRAMPOLINES.get().unwrap().resource_barrier;

    // 1. Ultra-hot lock-free single-pointer state tracking (ZERO locks, ZERO logging).
    let tracked_ptr = TRACKED_DEPTH_PTR.load(Ordering::Relaxed);
    if tracked_ptr != 0 && !p_barriers.is_null() && num_barriers > 0 && num_barriers <= 64 {
        let slice = std::slice::from_raw_parts(p_barriers, num_barriers as usize);
        for b in slice {
            if b.Type == D3D12_RESOURCE_BARRIER_TYPE_TRANSITION {
                let tr = &b.Anonymous.Transition;
                // Read raw COM pointer without touching refcount.
                let res_raw = tr
                    .pResource
                    .as_ref()
                    .map(|r| r.as_raw() as usize)
                    .unwrap_or(0);
                if res_raw == tracked_ptr
                    && (tr.Subresource == D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES
                        || tr.Subresource == 0)
                {
                    TRACKED_DEPTH_STATE.store(tr.StateAfter.0 as u32, Ordering::Relaxed);
                }
            }
        }
    }

    // 2. Check if hudhook just issued PRESENT -> RENDER_TARGET on the Present thread.
    let mut trigger_render_target_raw: usize = 0;
    if PENDING_3D_PASS_ARMED.load(Ordering::Acquire)
        && num_barriers == 1
        && !p_barriers.is_null()
        && GetCurrentThreadId() == PENDING_3D_PASS_TID.load(Ordering::Acquire)
    {
        let b = &*p_barriers;
        if b.Type == D3D12_RESOURCE_BARRIER_TYPE_TRANSITION {
            let tr = &b.Anonymous.Transition;
            if tr.StateBefore == D3D12_RESOURCE_STATE_PRESENT
                && tr.StateAfter == D3D12_RESOURCE_STATE_RENDER_TARGET
            {
                if PENDING_3D_PASS_ARMED.swap(false, Ordering::AcqRel) {
                    trigger_render_target_raw = tr
                        .pResource
                        .as_ref()
                        .map(|r| r.as_raw() as usize)
                        .unwrap_or(0);
                }
            }
        }
    }

    let t1 = metrics::qpc_now();
    metrics::record_hook_cpu_ticks((t1 - t0).max(0) as u64);

    // Always invoke original ResourceBarrier first so render_target is now in RENDER_TARGET state.
    orig(this, num_barriers, p_barriers);

    // 3. Inject our independent 3D pass into hudhook's open command list BEFORE ImGui draws!
    if trigger_render_target_raw != 0 && !overlay::is_faulted() {
        let res = panic::catch_unwind(|| {
            let Some(cmd_list) = ID3D12GraphicsCommandList::from_raw_borrowed(&this) else {
                return;
            };
            let rt_ptr = trigger_render_target_raw as *mut c_void;
            let Some(rt_res) = ID3D12Resource::from_raw_borrowed(&rt_ptr) else {
                return;
            };
            ring_pass::record_into_cmd_list(cmd_list, rt_res, orig);
        });
        if let Err(e) = res {
            overlay::trip_fault("d3d12_hooks::resource_barrier_3d_pass", e);
        }
    }
}

/// Resolve vtable addresses using a temporary D3D12 device + command list and install our 3 hooks.
pub fn install_d3d12_hooks() -> Result<(), String> {
    if HOOKS_INSTALLED.load(Ordering::Acquire) {
        return Ok(());
    }

    unsafe {
        match MH_Initialize() {
            MH_STATUS::MH_OK | MH_STATUS::MH_ERROR_ALREADY_INITIALIZED => {}
            st => return Err(format!("MH_Initialize failed: {st:?}")),
        }

        let factory: IDXGIFactory2 = CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0))
            .map_err(|e| format!("CreateDXGIFactory2 failed: {e:?}"))?;
        let adapter = factory
            .EnumAdapters(0)
            .map_err(|e| format!("EnumAdapters(0) failed: {e:?}"))?;

        let mut device_opt: Option<ID3D12Device> = None;
        D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device_opt)
            .map_err(|e| format!("D3D12CreateDevice failed: {e:?}"))?;
        let device = device_opt.ok_or_else(|| "D3D12CreateDevice returned None".to_string())?;

        let allocator: ID3D12CommandAllocator = device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .map_err(|e| format!("CreateCommandAllocator failed: {e:?}"))?;
        let cmd_list: ID3D12GraphicsCommandList = device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)
            .map_err(|e| format!("CreateCommandList failed: {e:?}"))?;
        let _ = cmd_list.Close();

        let create_dsv_addr = device.vtable().CreateDepthStencilView as *mut c_void;
        let clear_dsv_addr = cmd_list.vtable().ClearDepthStencilView as *mut c_void;
        let resource_barrier_addr = cmd_list.vtable().ResourceBarrier as *mut c_void;

        logging::log_info(&format!(
            "Installing 3 custom D3D12 hooks (budget <= 4): CreateDSV={create_dsv_addr:p}, ClearDSV={clear_dsv_addr:p}, ResourceBarrier={resource_barrier_addr:p}"
        ));

        let hook_create_dsv = MhHook::new(create_dsv_addr, create_dsv_detour as *mut c_void)
            .map_err(|e| format!("MhHook CreateDepthStencilView failed: {e:?}"))?;
        let hook_clear_dsv = MhHook::new(clear_dsv_addr, clear_dsv_detour as *mut c_void)
            .map_err(|e| format!("MhHook ClearDepthStencilView failed: {e:?}"))?;
        let hook_barrier = MhHook::new(resource_barrier_addr, resource_barrier_detour as *mut c_void)
            .map_err(|e| format!("MhHook ResourceBarrier failed: {e:?}"))?;

        let _ = TRAMPOLINES.set(HookTrampolines {
            create_dsv: mem::transmute::<*mut c_void, CreateDepthStencilViewFn>(
                hook_create_dsv.trampoline(),
            ),
            clear_dsv: mem::transmute::<*mut c_void, ClearDepthStencilViewFn>(
                hook_clear_dsv.trampoline(),
            ),
            resource_barrier: mem::transmute::<*mut c_void, ResourceBarrierFn>(
                hook_barrier.trampoline(),
            ),
        });

        hook_create_dsv
            .queue_enable()
            .map_err(|e| format!("queue_enable CreateDSV failed: {e:?}"))?;
        hook_clear_dsv
            .queue_enable()
            .map_err(|e| format!("queue_enable ClearDSV failed: {e:?}"))?;
        hook_barrier
            .queue_enable()
            .map_err(|e| format!("queue_enable ResourceBarrier failed: {e:?}"))?;
        MH_ApplyQueued()
            .ok()
            .map_err(|e| format!("MH_ApplyQueued failed: {e:?}"))?;

        // Leak MhHook handles intentionally for process lifetime (disabled only if DLL unloads).
        mem::forget(hook_create_dsv);
        mem::forget(hook_clear_dsv);
        mem::forget(hook_barrier);

        HOOKS_INSTALLED.store(true, Ordering::Release);
    }

    logging::log_info("3 custom D3D12 cold-path depth hooks installed & enabled");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn depth_to_srv_format_maps_known_formats() {
        assert_eq!(
            depth_to_srv_format(
                DXGI_FORMAT_R32G8X24_TYPELESS,
                DXGI_FORMAT_D32_FLOAT_S8X24_UINT
            ),
            Some(DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS)
        );
        assert_eq!(
            depth_to_srv_format(DXGI_FORMAT_R32_TYPELESS, DXGI_FORMAT_D32_FLOAT),
            Some(DXGI_FORMAT_R32_FLOAT)
        );
        assert_eq!(
            depth_to_srv_format(DXGI_FORMAT_R24G8_TYPELESS, DXGI_FORMAT_D24_UNORM_S8_UINT),
            Some(DXGI_FORMAT_R24_UNORM_X8_TYPELESS)
        );
    }

    #[test]
    fn depth_scoring_prefers_main_depth_over_square_shadow_map() {
        let main_depth = score_depth_candidate(2560, 1440, 2560, 1440, true);
        let half_res = score_depth_candidate(1280, 720, 2560, 1440, true);
        let shadow_map = score_depth_candidate(2048, 2048, 2560, 1440, true);
        assert!(main_depth > half_res);
        assert!(half_res > shadow_map);
    }

    #[test]
    fn round7_depth_switcher_replaces_stale_title_buffer_and_promotes_on_world_enter() {
        let score = score_depth_candidate(2560, 1440, 2560, 1440, true);
        // Same-score title buffer locked at frame 10; by frame 15 it is stale (>=2f without clear)
        // -> active Limgrave world buffer MUST take over immediately!
        assert!(should_switch_depth_candidate(
            score,
            0x24c1_56d3_870,
            52,
            Some((score, 0x24a8_2d42_650, 9)),
            15,
            10,
            0
        ));
        // If current world buffer IS actively cleared this frame (stale=0) and outside reacquire window,
        // another equal-score candidate must NOT thrash the lock!
        assert!(!should_switch_depth_candidate(
            score,
            0x24c1_56c4_cd0,
            42,
            Some((score, 0x24c1_56d3_870, 52)),
            1800,
            1800,
            0
        ));
        // During world-entry reacquire window, a newer actively-cleared full-res resource promotes over
        // an older boot/title resource even if the boot resource still got cleared recently.
        assert!(should_switch_depth_candidate(
            score,
            0x24c1_56d3_870,
            52,
            Some((score, 0x24a8_2d42_650, 9)),
            1805,
            1805,
            1980
        ));
        // An older resource NEVER steals the lock back from a newer resource during reacquire.
        assert!(!should_switch_depth_candidate(
            score,
            0x24a8_2d42_650,
            9,
            Some((score, 0x24c1_56d3_870, 52)),
            1805,
            1805,
            1980
        ));
    }
}
