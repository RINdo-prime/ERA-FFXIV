//! Independent same-device D3D12 3D world-space ring + root debug cross pass.
//!
//! Renders a 1.5m glowing ring at the player's feet + a minimal root debug cross
//! with Reverse-Z hardware scene depth occlusion via SRV depth sampling (handling
//! arbitrary depth/back-buffer resolution mismatches via automatic UV scaling).
//! Uses a 3-frame timestamp query ring for non-stalling GPU pass duration measurement.

use std::ffi::c_void;
use std::mem::{self, offset_of, ManuallyDrop};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicU64, Ordering};

use glam::{Mat4, Vec3};
use parking_lot::Mutex;
use windows::core::{s, Interface};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, ID3DInclude, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::avfx;
use crate::companion_3d;
use crate::combat::target::TargetPositional;
use crate::combat::telegraph_probe::EnemyTelegraphRing;
use crate::d3d12_hooks::{self, ResourceBarrierFn};
use crate::skeleton::{self, PlayerSkeletonSnapshot};
use crate::{logging, metrics};

const NUM_RING_SLOTS: usize = 3;
const RING_SEGMENTS: usize = 96;
const TARGET_RING_QUADRANT_SEGS: usize = 24;
const TELEGRAPH_SEGMENTS: usize = 64;
/// Static upload vertex buffer capacity per swap slot (`8192 * 28B = 224 KB`):
/// comfortably holds player feet ring + root cross + skeleton BPID axes + FFXIV 3D target ring
/// with positional sectors & front arrow + telegraph ring without truncation.
pub const MAX_VERTICES: usize = 8192;

/// Per-frame parameters for the FFXIV-style 3D depth-occluded Target Ring & Positional Sectors (`W06a` Gate a).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TargetRingDraw {
    pub center: Vec3,
    pub forward: Vec3,
    pub radius: f32,
    pub positional: TargetPositional,
    pub show_positional_sectors: bool,
    pub is_hard_locked: bool,
    pub is_boss: bool,
    /// `false` = out of combat (FFXIV yellow-gold), `true` = in combat / engaged (FFXIV crimson-red).
    pub in_combat: bool,
    /// `true` = friendly party ally ring (FFXIV cyan-green closed 360° ring + front arrow, zero flank/rear gaps).
    pub is_friendly: bool,
    pub time_secs: f32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RingVertex {
    pub pos: [f32; 3],
    pub color: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct RingConstants {
    view_proj: [[f32; 4]; 4],
    /// xy = 1.0 / rt_size, z = depth_bias, w = depth_occlusion_enabled (1.0 or 0.0)
    params: [f32; 4],
}

#[derive(Clone, Copy)]
pub struct RingFrameParams {
    pub enabled: bool,
    pub depth_occlusion: bool,
    pub show_root_cross: bool,
    pub show_skeleton_axes: bool,
    pub show_weapon_blade_spine: bool,
    pub skeleton: PlayerSkeletonSnapshot,
    pub target_ring: Option<TargetRingDraw>,
    pub friendly_target_ring: Option<TargetRingDraw>,
    pub enemy_telegraph: Option<EnemyTelegraphRing>,
    pub view_proj: Mat4,
    pub player_pos: Vec3,
    pub radius: f32,
    pub flash_intensity: f32,
    pub depth_bias: f32,
    pub frame_index: u64,
}

impl Default for RingFrameParams {
    fn default() -> Self {
        Self {
            enabled: false,
            depth_occlusion: true,
            show_root_cross: true,
            show_skeleton_axes: false,
            show_weapon_blade_spine: true,
            skeleton: PlayerSkeletonSnapshot::EMPTY,
            target_ring: None,
            friendly_target_ring: None,
            enemy_telegraph: None,
            view_proj: Mat4::IDENTITY,
            player_pos: Vec3::ZERO,
            radius: 1.5,
            flash_intensity: 0.0,
            depth_bias: 0.00002,
            frame_index: 0,
        }
    }
}

static PENDING_PARAMS: Mutex<RingFrameParams> = Mutex::new(RingFrameParams {
    enabled: false,
    depth_occlusion: true,
    show_root_cross: true,
    show_skeleton_axes: false,
    show_weapon_blade_spine: true,
    skeleton: PlayerSkeletonSnapshot::EMPTY,
    target_ring: None,
    friendly_target_ring: None,
    enemy_telegraph: None,
    view_proj: Mat4::IDENTITY,
    player_pos: Vec3::ZERO,
    radius: 1.5,
    flash_intensity: 0.0,
    depth_bias: 0.00002,
    frame_index: 0,
});

/// One live enemy `AtkParam_Npc` hitbox capsule/sphere for `[F10]` 1:1 alignment diagnostics (`W06d` Gate c).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EnemyHitboxDiagCapsule {
    pub p1: Vec3,
    pub p2: Vec3,
    pub radius: f32,
    pub ground_y: f32,
    pub is_active_hit: bool,
}

/// One live enemy `BulletParam` launch ray & corridor width for `[F10]` 1:1 alignment diagnostics (`W06d` Gate c).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EnemyHitboxDiagRay {
    pub origin: Vec3,
    pub end: Vec3,
    pub radius: f32,
    pub ground_y: f32,
    pub is_active_hit: bool,
}

/// Per-frame diagnostic wireframe submission (empty by default, zero overhead when disabled).
#[derive(Clone, Debug, Default)]
pub struct EnemyHitboxDiagSubmission {
    pub capsules: Vec<EnemyHitboxDiagCapsule>,
    pub rays: Vec<EnemyHitboxDiagRay>,
}

impl EnemyHitboxDiagSubmission {
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.capsules.is_empty() && self.rays.is_empty()
    }
}

static PENDING_HITBOX_DIAG: Mutex<EnemyHitboxDiagSubmission> = Mutex::new(EnemyHitboxDiagSubmission {
    capsules: Vec::new(),
    rays: Vec::new(),
});

pub fn set_hitbox_diag_submission(sub: EnemyHitboxDiagSubmission) {
    *PENDING_HITBOX_DIAG.lock() = sub;
}

pub fn set_frame_params(params: RingFrameParams) {
    *PENDING_PARAMS.lock() = params;
}

struct GpuRingRenderer {
    device_raw: usize,
    rtv_format: DXGI_FORMAT,
    rtv_heap: ID3D12DescriptorHeap,
    srv_heap: ID3D12DescriptorHeap,
    root_signature: ID3D12RootSignature,
    pso: ID3D12PipelineState,
    vb_slots: [ID3D12Resource; NUM_RING_SLOTS],
    vb_ptrs: [*mut RingVertex; NUM_RING_SLOTS],
    /// Last depth resource bound to srv_heap[0] (recreated only when depth pointer/format changes).
    bound_depth_raw: usize,
    bound_depth_fmt: DXGI_FORMAT,
    /// Non-stalling GPU timestamp query ring (2 queries per slot).
    query_heap: Option<ID3D12QueryHeap>,
    query_readback: Option<ID3D12Resource>,
    query_readback_ptr: *const u64,
    gpu_timestamp_freq: u64,
    slot_has_query: [bool; NUM_RING_SLOTS],
}

unsafe impl Send for GpuRingRenderer {}

static RENDERER: Mutex<Option<GpuRingRenderer>> = Mutex::new(None);
static DRAW_COUNT: AtomicU64 = AtomicU64::new(0);

pub fn draw_count() -> u64 {
    DRAW_COUNT.load(Ordering::Relaxed)
}

pub fn reset_renderer() {
    *RENDERER.lock() = None;
    companion_3d::renderer::reset_renderer();
    avfx::renderer::reset_renderer();
}

fn normalize_rtv_format(fmt: DXGI_FORMAT) -> DXGI_FORMAT {
    match fmt {
        DXGI_FORMAT_R8G8B8A8_TYPELESS | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => {
            DXGI_FORMAT_R8G8B8A8_UNORM
        }
        DXGI_FORMAT_B8G8R8A8_TYPELESS | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => {
            DXGI_FORMAT_B8G8R8A8_UNORM
        }
        DXGI_FORMAT_R10G10B10A2_TYPELESS => DXGI_FORMAT_R10G10B10A2_UNORM,
        other => other,
    }
}

/// Build vertices for the 1.5m glowing ring around `center` + optional root debug cross.
pub fn build_ring_vertices(
    center: Vec3,
    radius: f32,
    flash: f32,
    show_cross: bool,
    out: &mut Vec<RingVertex>,
) {
    out.clear();
    let y = center.y + 0.05;
    let inner_r = (radius - 0.14).max(0.05);
    let outer_r = radius;

    // Base color: luminous FFXIV Samurai cyan-gold; flashes bright warm gold/white when triggered.
    let f = flash.clamp(0.0, 1.0);
    let inner_col = [
        0.15 + 0.85 * f,
        0.82 + 0.18 * f,
        1.00 - 0.35 * f,
        0.22 + 0.45 * f,
    ];
    let outer_col = [
        0.35 + 0.65 * f,
        0.92 + 0.08 * f,
        1.00 - 0.55 * f,
        0.85 + 0.15 * f,
    ];

    let step = std::f32::consts::TAU / (RING_SEGMENTS as f32);
    for i in 0..RING_SEGMENTS {
        let a0 = (i as f32) * step;
        let a1 = ((i + 1) as f32) * step;
        let (s0, c0) = a0.sin_cos();
        let (s1, c1) = a1.sin_cos();

        let p_in0 = [center.x + inner_r * c0, y, center.z + inner_r * s0];
        let p_out0 = [center.x + outer_r * c0, y, center.z + outer_r * s0];
        let p_in1 = [center.x + inner_r * c1, y, center.z + inner_r * s1];
        let p_out1 = [center.x + outer_r * c1, y, center.z + outer_r * s1];

        out.push(RingVertex { pos: p_in0, color: inner_col });
        out.push(RingVertex { pos: p_out0, color: outer_col });
        out.push(RingVertex { pos: p_out1, color: outer_col });

        out.push(RingVertex { pos: p_in0, color: inner_col });
        out.push(RingVertex { pos: p_out1, color: outer_col });
        out.push(RingVertex { pos: p_in1, color: inner_col });
    }

    if show_cross {
        // Minimal root debug cross to visually verify foot pinning and camera flick lag.
        let cy = center.y + 0.07;
        let arm = 0.35;
        let half_w = 0.025;
        let col_x = [1.0, 0.25, 0.85, 0.95];
        let col_z = [1.0, 0.92, 0.20, 0.95];

        // X-axis ribbon
        push_quad(
            out,
            [center.x - arm, cy, center.z - half_w],
            [center.x + arm, cy, center.z - half_w],
            [center.x + arm, cy, center.z + half_w],
            [center.x - arm, cy, center.z + half_w],
            col_x,
        );
        // Z-axis ribbon
        push_quad(
            out,
            [center.x - half_w, cy, center.z - arm],
            [center.x + half_w, cy, center.z - arm],
            [center.x + half_w, cy, center.z + arm],
            [center.x - half_w, cy, center.z + arm],
            col_z,
        );
    }
}

fn push_quad(out: &mut Vec<RingVertex>, p0: [f32; 3], p1: [f32; 3], p2: [f32; 3], p3: [f32; 3], color: [f32; 4]) {
    out.push(RingVertex { pos: p0, color });
    out.push(RingVertex { pos: p1, color });
    out.push(RingVertex { pos: p2, color });
    out.push(RingVertex { pos: p0, color });
    out.push(RingVertex { pos: p2, color });
    out.push(RingVertex { pos: p3, color });
}

fn push_arc_band(
    out: &mut Vec<RingVertex>,
    center: Vec3,
    y: f32,
    fwd: Vec3,
    right: Vec3,
    r_inner: f32,
    r_outer: f32,
    a_start: f32,
    a_end: f32,
    segs: usize,
    inner_col: [f32; 4],
    outer_col: [f32; 4],
) {
    let step = (a_end - a_start) / (segs as f32);
    for i in 0..segs {
        let a0 = a_start + (i as f32) * step;
        let a1 = a_start + ((i + 1) as f32) * step;
        let (s0, c0) = a0.sin_cos();
        let (s1, c1) = a1.sin_cos();
        let d0 = fwd * c0 + right * s0;
        let d1 = fwd * c1 + right * s1;

        let p_in0 = [center.x + d0.x * r_inner, y, center.z + d0.z * r_inner];
        let p_out0 = [center.x + d0.x * r_outer, y, center.z + d0.z * r_outer];
        let p_in1 = [center.x + d1.x * r_inner, y, center.z + d1.z * r_inner];
        let p_out1 = [center.x + d1.x * r_outer, y, center.z + d1.z * r_outer];

        out.push(RingVertex { pos: p_in0, color: inner_col });
        out.push(RingVertex { pos: p_out0, color: outer_col });
        out.push(RingVertex { pos: p_out1, color: outer_col });

        out.push(RingVertex { pos: p_in0, color: inner_col });
        out.push(RingVertex { pos: p_out1, color: outer_col });
        out.push(RingVertex { pos: p_in1, color: inner_col });
    }
}

/// Append an authentic FFXIV-style 3D ground target ring (`W06a` Round 2 refinement):
/// - Thin, razor-sharp luminous crimson-orange core ring flanked by smooth inner & outer bloom
///   feathers (`alpha -> 0` on both edges) so it glows naturally on ground like FFXIV's shader
/// - Iconic 270° open-rear silhouette (`-135°..+135°`): Rear 90° (`+135°..+225°`) stays cleanly OPEN
///   by default and softly illuminates with a feathered emerald-cyan guide arc ONLY when the player
///   stands inside Rear positional
/// - Classic 3-arrow silhouette: prominent Front directional chevron (`0°`), crisp Left/Right Flank
///   outward chevrons (`±90°`, lighting warm gold in active flank), sharp inward-angled `±135°`
///   rear-gap endcap barbs, and subtle `±45°` front/flank boundary pips
pub fn append_target_ring_vertices(
    ring: TargetRingDraw,
    out: &mut Vec<RingVertex>,
    max_vertices: usize,
) {
    // Up to 4 solid quadrants * (inner feather + core + outer feather = 18 verts/seg) + arrows/barbs/pips (48) = 1776
    const MAX_TARGET_RING_VERTS: usize = TARGET_RING_QUADRANT_SEGS * 4 * 18 + 48;
    if out.len() + MAX_TARGET_RING_VERTS > max_vertices {
        return;
    }

    let r = ring.radius.clamp(0.65, 8.0);
    let mut fwd = Vec3::new(ring.forward.x, 0.0, ring.forward.z);
    if !fwd.is_finite() || fwd.length_squared() < 1e-6 {
        fwd = Vec3::NEG_Z;
    } else {
        fwd = fwd.normalize();
    }
    let right = fwd.cross(Vec3::Y).normalize();

    let y = ring.center.y + 0.055;
    // Sleek native FFXIV ring proportions: crisp thin core + feathered outer & inner bloom skirts
    let core_half_w = (r * 0.028).clamp(0.026, 0.068);
    let inner_feather_w = (r * 0.095).clamp(0.085, 0.24);
    let outer_feather_w = (r * 0.048).clamp(0.045, 0.13);

    let r_core_in = (r - core_half_w).max(0.20);
    let r_core_out = r + core_half_w;
    let r_bloom_in = (r_core_in - inner_feather_w).max(0.08);
    let r_bloom_out = r_core_out + outer_feather_w;

    let pulse = 0.5 + 0.5 * (ring.time_secs * 3.2).sin();
    let lock_boost: f32 = if ring.is_hard_locked { 0.06 } else { 0.0 };

    // Authentic FFXIV palette: friendly cyan-green (closed 360° ring), yellow-gold (unengaged), crimson-red (in combat)
    let (base_core, base_bloom, active_front_core, active_front_bloom) = if ring.is_friendly {
        (
            [0.28, 1.00, 0.84, 0.94],
            [0.14, 0.86, 0.70, 0.34 + 0.06 * pulse],
            [0.28, 1.00, 0.84, 0.94],
            [0.14, 0.86, 0.70, 0.34 + 0.06 * pulse],
        )
    } else if ring.in_combat {
        (
            [1.00, 0.30, 0.18, (0.92 + lock_boost).min(0.98)],
            [0.96, 0.16, 0.10, 0.30 + 0.06 * pulse],
            [1.00, 0.42, 0.24, 0.96 + 0.03 * pulse],
            [1.00, 0.22, 0.14, 0.38 + 0.08 * pulse],
        )
    } else {
        (
            [1.00, 0.90, 0.28, (0.92 + lock_boost).min(0.98)],
            [0.98, 0.82, 0.16, 0.30 + 0.06 * pulse],
            [1.00, 0.96, 0.48, 0.96 + 0.03 * pulse],
            [1.00, 0.88, 0.28, 0.38 + 0.08 * pulse],
        )
    };

    // Restrained luminous gold-amber flank highlight when standing on left/right flank
    let active_flank_core = [1.00, 0.86, 0.30, 0.96 + 0.03 * pulse];
    let active_flank_bloom = [1.00, 0.68, 0.16, 0.40 + 0.10 * pulse];

    let show_pos = ring.show_positional_sectors && !ring.is_friendly;
    let front_active = show_pos && ring.positional == TargetPositional::Front;
    let left_active = show_pos && ring.positional == TargetPositional::FlankLeft;
    let right_active = show_pos && ring.positional == TargetPositional::FlankRight;
    let rear_active = show_pos && ring.positional == TargetPositional::Rear;

    let q45 = std::f32::consts::FRAC_PI_4;
    let q90 = std::f32::consts::FRAC_PI_2;
    let q135 = 3.0 * std::f32::consts::FRAC_PI_4;
    let q225 = 5.0 * std::f32::consts::FRAC_PI_4;

    let sectors = [
        (
            -q45,
            q45,
            if front_active { active_front_core } else { base_core },
            if front_active { active_front_bloom } else { base_bloom },
        ),
        (
            -q135,
            -q45,
            if left_active { active_flank_core } else { base_core },
            if left_active { active_flank_bloom } else { base_bloom },
        ),
        (
            q45,
            q135,
            if right_active { active_flank_core } else { base_core },
            if right_active { active_flank_bloom } else { base_bloom },
        ),
    ];

    for (a0, a1, core_col, bloom_col) in sectors {
        let bloom_zero = [bloom_col[0], bloom_col[1], bloom_col[2], 0.0];
        // 1. Soft inner feathered bloom (0 -> bloom_col)
        push_arc_band(
            out,
            ring.center,
            y,
            fwd,
            right,
            r_bloom_in,
            r_core_in,
            a0,
            a1,
            TARGET_RING_QUADRANT_SEGS,
            bloom_zero,
            bloom_col,
        );
        // 2. Soft outer feathered bloom (bloom_col -> 0)
        push_arc_band(
            out,
            ring.center,
            y,
            fwd,
            right,
            r_core_out,
            r_bloom_out,
            a0,
            a1,
            TARGET_RING_QUADRANT_SEGS,
            bloom_col,
            bloom_zero,
        );
        // 3. Razor-sharp glowing main core ring
        push_arc_band(
            out,
            ring.center,
            y + 0.005,
            fwd,
            right,
            r_core_in,
            r_core_out,
            a0,
            a1,
            TARGET_RING_QUADRANT_SEGS,
            core_col,
            core_col,
        );
    }

    // 4. Rear 90° quadrant (+135°..+225°):
    //    - Friendly ring: closed 360° cyan-green main ring (no positional rear gap!)
    //    - Hostile ring: strictly OPEN by default; emerald-cyan positional arc ONLY when in Rear.
    if ring.is_friendly {
        let bloom_zero = [base_bloom[0], base_bloom[1], base_bloom[2], 0.0];
        push_arc_band(
            out,
            ring.center,
            y,
            fwd,
            right,
            r_bloom_in,
            r_core_in,
            q135,
            q225,
            TARGET_RING_QUADRANT_SEGS,
            bloom_zero,
            base_bloom,
        );
        push_arc_band(
            out,
            ring.center,
            y,
            fwd,
            right,
            r_core_out,
            r_bloom_out,
            q135,
            q225,
            TARGET_RING_QUADRANT_SEGS,
            base_bloom,
            bloom_zero,
        );
        push_arc_band(
            out,
            ring.center,
            y + 0.005,
            fwd,
            right,
            r_core_in,
            r_core_out,
            q135,
            q225,
            TARGET_RING_QUADRANT_SEGS,
            base_core,
            base_core,
        );
    } else if rear_active {
        let rear_core = [0.38, 1.00, 0.78, 0.72 + 0.14 * pulse];
        let rear_zero = [0.22, 0.88, 0.66, 0.0];
        let rear_in = (r_core_in - inner_feather_w * 0.55).max(0.10);
        let rear_mid = r;
        let rear_out = r_core_out + outer_feather_w * 0.45;
        push_arc_band(
            out,
            ring.center,
            y + 0.004,
            fwd,
            right,
            rear_in,
            rear_mid,
            q135 + 0.05,
            q225 - 0.05,
            TARGET_RING_QUADRANT_SEGS,
            rear_zero,
            rear_core,
        );
        push_arc_band(
            out,
            ring.center,
            y + 0.004,
            fwd,
            right,
            rear_mid,
            rear_out,
            q135 + 0.05,
            q225 - 0.05,
            TARGET_RING_QUADRANT_SEGS,
            rear_core,
            rear_zero,
        );
    }

    // 5. Prominent Front Directional Chevron Arrow along `fwd` (theta = 0, native FFXIV front pointer)
    let arrow_len = (r * 0.32).clamp(0.28, 0.95);
    let arrow_half_w = (arrow_len * 0.60).clamp(0.16, 0.54);
    let arrow_base_r = r_core_out + 0.025;
    let arrow_tip_r = arrow_base_r + arrow_len;
    let ay = y + 0.010;

    let tip = ring.center + fwd * arrow_tip_r;
    let left_base = ring.center + fwd * arrow_base_r - right * arrow_half_w;
    let right_base = ring.center + fwd * arrow_base_r + right * arrow_half_w;
    let inner_notch = ring.center + fwd * (arrow_base_r + arrow_len * 0.30);

    let arrow_outer_col = if ring.is_friendly {
        [0.24, 0.96, 0.80, 0.96]
    } else if ring.is_boss {
        [1.00, 0.68, 0.22, 0.96]
    } else {
        [1.00, 0.30, 0.18, 0.96]
    };
    let arrow_core_col = if ring.is_friendly {
        [0.86, 1.00, 0.96, 0.98]
    } else {
        [1.00, 0.92, 0.68, 0.98]
    };

    out.push(RingVertex { pos: [tip.x, ay, tip.z], color: arrow_core_col });
    out.push(RingVertex { pos: [left_base.x, ay, left_base.z], color: arrow_outer_col });
    out.push(RingVertex { pos: [inner_notch.x, ay, inner_notch.z], color: arrow_outer_col });

    out.push(RingVertex { pos: [tip.x, ay, tip.z], color: arrow_core_col });
    out.push(RingVertex { pos: [inner_notch.x, ay, inner_notch.z], color: arrow_outer_col });
    out.push(RingVertex { pos: [right_base.x, ay, right_base.z], color: arrow_outer_col });

    // Luminous bright inner chevron core
    let core_tip = ring.center + fwd * (arrow_base_r + arrow_len * 0.85);
    let core_l = ring.center + fwd * (arrow_base_r + arrow_len * 0.18) - right * (arrow_half_w * 0.48);
    let core_r = ring.center + fwd * (arrow_base_r + arrow_len * 0.18) + right * (arrow_half_w * 0.48);
    let core_n = ring.center + fwd * (arrow_base_r + arrow_len * 0.38);
    let cy = ay + 0.003;
    out.push(RingVertex { pos: [core_tip.x, cy, core_tip.z], color: arrow_core_col });
    out.push(RingVertex { pos: [core_l.x, cy, core_l.z], color: arrow_core_col });
    out.push(RingVertex { pos: [core_n.x, cy, core_n.z], color: arrow_core_col });

    out.push(RingVertex { pos: [core_tip.x, cy, core_tip.z], color: arrow_core_col });
    out.push(RingVertex { pos: [core_n.x, cy, core_n.z], color: arrow_core_col });
    out.push(RingVertex { pos: [core_r.x, cy, core_r.z], color: arrow_core_col });

    if ring.is_friendly {
        return;
    }

    // 6. Iconic FFXIV Left/Right Side Outward Chevrons at ±90° (flank center pointers)
    let side_len = (r * 0.14).clamp(0.13, 0.38);
    let side_hw = (side_len * 0.62).clamp(0.08, 0.24);
    for &(ang, active) in &[(-q90, left_active), (q90, right_active)] {
        let (s, c) = ang.sin_cos();
        let rad = fwd * c + right * s;
        let tan = -fwd * s + right * c;
        let s_base = r_core_out + 0.015;
        let s_tip = ring.center + rad * (s_base + side_len);
        let s_l = ring.center + rad * s_base - tan * side_hw;
        let s_r = ring.center + rad * s_base + tan * side_hw;
        let s_notch = ring.center + rad * (s_base + side_len * 0.32);
        let s_col = if active { active_flank_core } else { base_core };
        let s_tip_col = if active { [1.0, 0.96, 0.72, 0.98] } else { [1.0, 0.62, 0.40, 0.94] };
        out.push(RingVertex { pos: [s_tip.x, ay, s_tip.z], color: s_tip_col });
        out.push(RingVertex { pos: [s_l.x, ay, s_l.z], color: s_col });
        out.push(RingVertex { pos: [s_notch.x, ay, s_notch.z], color: s_col });
        out.push(RingVertex { pos: [s_tip.x, ay, s_tip.z], color: s_tip_col });
        out.push(RingVertex { pos: [s_notch.x, ay, s_notch.z], color: s_col });
        out.push(RingVertex { pos: [s_r.x, ay, s_r.z], color: s_col });
    }

    // 7. Sharp FFXIV Rear-Gap Endcap Barbs at ±135° (framing the exact 90° rear opening)
    let barb_in = (r_core_in - core_half_w * 3.0).max(0.12);
    let barb_out = r_core_out + core_half_w * 2.6;
    let barb_w = (core_half_w * 1.4).clamp(0.035, 0.09);
    for &(ang, tang_sign) in &[(-q135, -1.0f32), (q135, 1.0f32)] {
        let (s, c) = ang.sin_cos();
        let rad = fwd * c + right * s;
        let tan = (-fwd * s + right * c) * tang_sign;
        let p_in = ring.center + rad * barb_in;
        let p_out = ring.center + rad * barb_out;
        let p_back = ring.center + rad * r - tan * barb_w;
        let p_front = ring.center + rad * r + tan * (barb_w * 0.45);
        let col = if rear_active {
            [0.45, 1.00, 0.82, 0.96]
        } else {
            [1.00, 0.86, 0.60, 0.92]
        };
        out.push(RingVertex { pos: [p_in.x, ay, p_in.z], color: col });
        out.push(RingVertex { pos: [p_out.x, ay, p_out.z], color: col });
        out.push(RingVertex { pos: [p_front.x, ay, p_front.z], color: col });
        out.push(RingVertex { pos: [p_in.x, ay, p_in.z], color: col });
        out.push(RingVertex { pos: [p_back.x, ay, p_back.z], color: col });
        out.push(RingVertex { pos: [p_out.x, ay, p_out.z], color: col });
    }

    // 8. Subtle Front/Flank positional seam pips at ±45°
    let pip_hw = (core_half_w * 0.65).clamp(0.018, 0.042);
    let pip_in = (r_core_in - core_half_w * 1.1).max(0.12);
    let pip_out = r_core_out + core_half_w * 1.1;
    let pip_col = [1.00, 0.92, 0.72, 0.78];
    for &ang in &[-q45, q45] {
        let (s, c) = ang.sin_cos();
        let rad = fwd * c + right * s;
        let tan = -fwd * s + right * c;
        let p0 = ring.center + rad * pip_in - tan * pip_hw;
        let p1 = ring.center + rad * pip_out - tan * pip_hw;
        let p2 = ring.center + rad * pip_out + tan * pip_hw;
        let p3 = ring.center + rad * pip_in + tan * pip_hw;
        push_quad(
            out,
            [p0.x, ay, p0.z],
            [p1.x, ay, p1.z],
            [p2.x, ay, p2.z],
            [p3.x, ay, p3.z],
            pip_col,
        );
    }
}

/// Append 1 FFXIV-style enemy ground AOE warning circle (translucent fill + bright border + expanding
/// cast-progress ring) into the existing zero-hook depth-occluded `ring_pass` vertex stream.
pub fn append_enemy_telegraph_ring(
    tele: EnemyTelegraphRing,
    out: &mut Vec<RingVertex>,
    max_vertices: usize,
) {
    let radius = tele.radius.clamp(0.4, 20.0);
    let progress = tele.progress.clamp(0.0, 1.0);
    // Needs 3 rings of TELEGRAPH_SEGMENTS (fill disc: 3 verts/seg + border: 6 verts/seg + inner pulse: 6 verts/seg = 15 * 64 = 960 verts)
    if out.len() + TELEGRAPH_SEGMENTS * 15 > max_vertices {
        return;
    }

    let y = tele.center.y + 0.08;
    let c = [tele.center.x, y, tele.center.z];
    let step = std::f32::consts::TAU / (TELEGRAPH_SEGMENTS as f32);

    // FFXIV AOE orange-amber during wind-up; sharp crimson flash during active hit frames.
    let (fill_center_col, fill_edge_col, border_col, pulse_col) = if tele.is_active_hit {
        (
            [1.00, 0.12, 0.06, 0.30],
            [1.00, 0.22, 0.08, 0.48],
            [1.00, 0.35, 0.15, 0.96],
            [1.00, 0.85, 0.45, 0.85],
        )
    } else {
        (
            [1.00, 0.32, 0.05, 0.12 + 0.14 * progress],
            [1.00, 0.42, 0.08, 0.28 + 0.18 * progress],
            [1.00, 0.56, 0.12, 0.90],
            [1.00, 0.72, 0.20, 0.65],
        )
    };

    let border_w = (radius * 0.07).clamp(0.08, 0.22);
    let border_inner = (radius - border_w).max(0.10);
    let fill_r = (radius * progress).max(0.15);
    let fill_inner = (fill_r - border_w * 0.65).max(0.05);

    for i in 0..TELEGRAPH_SEGMENTS {
        let a0 = (i as f32) * step;
        let a1 = ((i + 1) as f32) * step;
        let (s0, c0) = a0.sin_cos();
        let (s1, c1) = a1.sin_cos();

        // 1. Translucent ground disc interior
        let p_edge0 = [tele.center.x + border_inner * c0, y, tele.center.z + border_inner * s0];
        let p_edge1 = [tele.center.x + border_inner * c1, y, tele.center.z + border_inner * s1];
        out.push(RingVertex { pos: c, color: fill_center_col });
        out.push(RingVertex { pos: p_edge0, color: fill_edge_col });
        out.push(RingVertex { pos: p_edge1, color: fill_edge_col });

        // 2. Crisp outer warning border ring
        let p_out0 = [tele.center.x + radius * c0, y + 0.01, tele.center.z + radius * s0];
        let p_out1 = [tele.center.x + radius * c1, y + 0.01, tele.center.z + radius * s1];
        let p_bi0 = [tele.center.x + border_inner * c0, y + 0.01, tele.center.z + border_inner * s0];
        let p_bi1 = [tele.center.x + border_inner * c1, y + 0.01, tele.center.z + border_inner * s1];
        out.push(RingVertex { pos: p_bi0, color: border_col });
        out.push(RingVertex { pos: p_out0, color: border_col });
        out.push(RingVertex { pos: p_out1, color: border_col });
        out.push(RingVertex { pos: p_bi0, color: border_col });
        out.push(RingVertex { pos: p_out1, color: border_col });
        out.push(RingVertex { pos: p_bi1, color: border_col });

        // 3. Expanding inner cast-progress ring (reaches outer edge as windup hits 1.0)
        let p_fi0 = [tele.center.x + fill_inner * c0, y + 0.02, tele.center.z + fill_inner * s0];
        let p_fi1 = [tele.center.x + fill_inner * c1, y + 0.02, tele.center.z + fill_inner * s1];
        let p_fo0 = [tele.center.x + fill_r * c0, y + 0.02, tele.center.z + fill_r * s0];
        let p_fo1 = [tele.center.x + fill_r * c1, y + 0.02, tele.center.z + fill_r * s1];
        out.push(RingVertex { pos: p_fi0, color: pulse_col });
        out.push(RingVertex { pos: p_fo0, color: pulse_col });
        out.push(RingVertex { pos: p_fo1, color: pulse_col });
        out.push(RingVertex { pos: p_fi0, color: pulse_col });
        out.push(RingVertex { pos: p_fo1, color: pulse_col });
        out.push(RingVertex { pos: p_fi1, color: pulse_col });
    }
}

/// Push a crisp ground-parallel line ribbon between `a` and `b` of half-width `hw`.
fn push_ground_segment(
    out: &mut Vec<RingVertex>,
    a: Vec3,
    b: Vec3,
    hw: f32,
    color: [f32; 4],
    max_vertices: usize,
) {
    if out.len() + 6 > max_vertices {
        return;
    }
    let dir = Vec3::new(b.x - a.x, 0.0, b.z - a.z);
    let len = dir.length();
    if !len.is_finite() || len < 1e-4 {
        return;
    }
    let n = Vec3::new(-dir.z / len, 0.0, dir.x / len) * hw;
    push_quad(
        out,
        [a.x - n.x, a.y, a.z - n.z],
        [b.x - n.x, b.y, b.z - n.z],
        [b.x + n.x, b.y, b.z + n.z],
        [a.x + n.x, a.y, a.z + n.z],
        color,
    );
}

/// Push a 3D ribbon segment between arbitrary 3D endpoints `a` and `b` (two crossed planes so it stays
/// visible from both overhead and horizontal camera angles).
fn push_3d_segment(
    out: &mut Vec<RingVertex>,
    a: Vec3,
    b: Vec3,
    hw: f32,
    color: [f32; 4],
    max_vertices: usize,
) {
    if out.len() + 12 > max_vertices {
        return;
    }
    let d = b - a;
    let len = d.length();
    if !len.is_finite() || len < 1e-4 {
        return;
    }
    let dir = d / len;
    let ref_up = if dir.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
    let u = dir.cross(ref_up).normalize_or_zero() * hw;
    let v = dir.cross(u.normalize_or_zero()).normalize_or_zero() * hw;
    push_quad(
        out,
        (a - u).to_array(),
        (b - u).to_array(),
        (b + u).to_array(),
        (a + u).to_array(),
        color,
    );
    push_quad(
        out,
        (a - v).to_array(),
        (b - v).to_array(),
        (b + v).to_array(),
        (a + v).to_array(),
        color,
    );
}

/// Append high-contrast 1:1 enemy real hitbox capsule ground stadium contours, 3D capsule axes,
/// and bullet corridor rails (`W06d` Gate c `[F10]` alignment verifier).
pub fn append_enemy_hitbox_diag_vertices(
    sub: &EnemyHitboxDiagSubmission,
    out: &mut Vec<RingVertex>,
    max_vertices: usize,
) {
    if sub.is_empty() {
        return;
    }
    const SEMI_SEGS: usize = 12;
    const CIRC_SEGS: usize = 24;

    for cap in &sub.capsules {
        if !(cap.p1.is_finite() && cap.p2.is_finite() && cap.radius.is_finite() && cap.radius > 0.02) {
            continue;
        }
        let r = cap.radius.clamp(0.05, 18.0);
        let gy = cap.ground_y + 0.095;
        let hw = if cap.is_active_hit { 0.032 } else { 0.020 };
        // Active hit = vivid neon cyan-green (unmistakable vs orange Omen); windup = translucent sky-cyan
        let ground_col = if cap.is_active_hit {
            [0.08, 1.00, 0.80, 0.96]
        } else {
            [0.20, 0.82, 1.00, 0.42]
        };
        let axis_col = if cap.is_active_hit {
            [1.00, 0.98, 0.35, 0.95]
        } else {
            [0.65, 0.90, 1.00, 0.35]
        };

        let g1 = Vec3::new(cap.p1.x, gy, cap.p1.z);
        let g2 = Vec3::new(cap.p2.x, gy, cap.p2.z);
        let seg_xz = Vec3::new(g2.x - g1.x, 0.0, g2.z - g1.z);
        let seg_len = seg_xz.length();

        if seg_len > 0.06 {
            let u = seg_xz / seg_len;
            let v = Vec3::new(-u.z, 0.0, u.x);
            // 2 straight tangent edges connecting the two semicircular endcaps
            push_ground_segment(out, g1 + v * r, g2 + v * r, hw, ground_col, max_vertices);
            push_ground_segment(out, g1 - v * r, g2 - v * r, hw, ground_col, max_vertices);
            // Semicircle around g2 (from +v through +u to -v)
            let step = std::f32::consts::PI / (SEMI_SEGS as f32);
            for i in 0..SEMI_SEGS {
                let a0 = -std::f32::consts::FRAC_PI_2 + (i as f32) * step;
                let a1 = a0 + step;
                let p0 = g2 + (u * a0.cos() + v * a0.sin()) * r;
                let p1 = g2 + (u * a1.cos() + v * a1.sin()) * r;
                push_ground_segment(out, p0, p1, hw, ground_col, max_vertices);
            }
            // Semicircle around g1 (from -v through -u to +v)
            for i in 0..SEMI_SEGS {
                let a0 = std::f32::consts::FRAC_PI_2 + (i as f32) * step;
                let a1 = a0 + step;
                let p0 = g1 + (u * a0.cos() + v * a0.sin()) * r;
                let p1 = g1 + (u * a1.cos() + v * a1.sin()) * r;
                push_ground_segment(out, p0, p1, hw, ground_col, max_vertices);
            }
            // 3D capsule axis connecting true world DummyPoly p1 -> p2
            push_3d_segment(out, cap.p1, cap.p2, hw * 0.85, axis_col, max_vertices);
        } else {
            // Point sphere projected onto ground circle
            let step = std::f32::consts::TAU / (CIRC_SEGS as f32);
            for i in 0..CIRC_SEGS {
                let a0 = (i as f32) * step;
                let a1 = ((i + 1) as f32) * step;
                let p0 = Vec3::new(g1.x + r * a0.cos(), gy, g1.z + r * a0.sin());
                let p1 = Vec3::new(g1.x + r * a1.cos(), gy, g1.z + r * a1.sin());
                push_ground_segment(out, p0, p1, hw, ground_col, max_vertices);
            }
            // Vertical drop line from sphere center to ground
            if (cap.p1.y - gy).abs() > 0.15 {
                push_3d_segment(out, cap.p1, g1, hw * 0.75, axis_col, max_vertices);
            }
        }
    }

    for ray in &sub.rays {
        if !(ray.origin.is_finite() && ray.end.is_finite() && ray.radius.is_finite()) {
            continue;
        }
        let gy = ray.ground_y + 0.095;
        let a = Vec3::new(ray.origin.x, gy, ray.origin.z);
        let b = Vec3::new(ray.end.x, gy, ray.end.z);
        let dir = Vec3::new(b.x - a.x, 0.0, b.z - a.z);
        let len = dir.length();
        if len < 0.1 {
            continue;
        }
        let n = Vec3::new(-dir.z / len, 0.0, dir.x / len) * ray.radius.clamp(0.1, 6.0);
        let col_center = if ray.is_active_hit {
            [1.00, 0.96, 0.30, 0.95]
        } else {
            [0.25, 0.95, 1.00, 0.72]
        };
        let col_rail = if ray.is_active_hit {
            [0.10, 1.00, 0.82, 0.92]
        } else {
            [0.18, 0.85, 1.00, 0.55]
        };
        push_ground_segment(out, a, b, 0.025, col_center, max_vertices);
        push_ground_segment(out, a + n, b + n, 0.024, col_rail, max_vertices);
        push_ground_segment(out, a - n, b - n, 0.024, col_rail, max_vertices);
        push_ground_segment(out, b - n, b + n, 0.024, col_rail, max_vertices);
    }
}

unsafe fn compile_hlsl(source: &str, target: windows::core::PCSTR) -> Result<ID3DBlob, String> {
    let mut shader: Option<ID3DBlob> = None;
    let mut err: Option<ID3DBlob> = None;
    let hr = D3DCompile(
        source.as_ptr() as *const c_void,
        source.len(),
        None,
        None,
        None::<&ID3DInclude>,
        s!("main"),
        target,
        0,
        0,
        &mut shader,
        Some(&mut err),
    );
    if let Err(e) = hr {
        let msg = err
            .map(|b| {
                let s = slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize());
                String::from_utf8_lossy(s).into_owned()
            })
            .unwrap_or_default();
        return Err(format!("D3DCompile failed ({e:?}): {msg}"));
    }
    shader.ok_or_else(|| "D3DCompile returned null blob".to_string())
}

unsafe fn create_upload_buffer(device: &ID3D12Device, byte_size: u64) -> Result<ID3D12Resource, String> {
    let heap_props = D3D12_HEAP_PROPERTIES {
        Type: D3D12_HEAP_TYPE_UPLOAD,
        CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
        MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
        CreationNodeMask: 0,
        VisibleNodeMask: 0,
    };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Alignment: 0,
        Width: byte_size,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: DXGI_FORMAT_UNKNOWN,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        Flags: D3D12_RESOURCE_FLAG_NONE,
    };
    let mut res: Option<ID3D12Resource> = None;
    device
        .CreateCommittedResource(
            &heap_props,
            D3D12_HEAP_FLAG_NONE,
            &desc,
            D3D12_RESOURCE_STATE_GENERIC_READ,
            None,
            &mut res,
        )
        .map_err(|e| format!("CreateCommittedResource(upload) failed: {e:?}"))?;
    res.ok_or_else(|| "CreateCommittedResource(upload) returned None".to_string())
}

impl GpuRingRenderer {
    unsafe fn new(device: &ID3D12Device, rtv_format: DXGI_FORMAT) -> Result<Self, String> {
        let rtv_heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
                NumDescriptors: 1,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_NONE,
                NodeMask: 0,
            })
            .map_err(|e| format!("CreateDescriptorHeap(RTV) failed: {e:?}"))?;

        let srv_heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: 1,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .map_err(|e| format!("CreateDescriptorHeap(SRV) failed: {e:?}"))?;

        // Root signature:
        // [0] 20 x 32-bit root constants (16 floats VP matrix + 4 floats params)
        // [1] Descriptor table: 1 SRV (t0 = scene depth texture)
        // Static point clamp sampler s0
        let srv_range = D3D12_DESCRIPTOR_RANGE {
            RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
            NumDescriptors: 1,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 0,
        };
        let params = [
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Constants: D3D12_ROOT_CONSTANTS {
                        ShaderRegister: 0,
                        RegisterSpace: 0,
                        Num32BitValues: 20,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                        NumDescriptorRanges: 1,
                        pDescriptorRanges: &srv_range,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
            },
        ];
        let static_sampler = D3D12_STATIC_SAMPLER_DESC {
            Filter: D3D12_FILTER_MIN_MAG_MIP_POINT,
            AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
            MipLODBias: 0.0,
            MaxAnisotropy: 1,
            ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
            BorderColor: D3D12_STATIC_BORDER_COLOR_OPAQUE_BLACK,
            MinLOD: 0.0,
            MaxLOD: 0.0,
            ShaderRegister: 0,
            RegisterSpace: 0,
            ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
        };
        let rs_desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: params.len() as u32,
            pParameters: params.as_ptr(),
            NumStaticSamplers: 1,
            pStaticSamplers: &static_sampler,
            Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
        };
        let mut rs_blob: Option<ID3DBlob> = None;
        let mut rs_err: Option<ID3DBlob> = None;
        D3D12SerializeRootSignature(
            &rs_desc,
            D3D_ROOT_SIGNATURE_VERSION_1_0,
            &mut rs_blob,
            Some(&mut rs_err),
        )
        .map_err(|e| format!("D3D12SerializeRootSignature failed: {e:?}"))?;
        let rs_blob = rs_blob.ok_or_else(|| "Root signature blob null".to_string())?;
        let root_signature: ID3D12RootSignature = device
            .CreateRootSignature(
                0,
                slice::from_raw_parts(
                    rs_blob.GetBufferPointer() as *const u8,
                    rs_blob.GetBufferSize(),
                ),
            )
            .map_err(|e| format!("CreateRootSignature failed: {e:?}"))?;

        const VS_SRC: &str = r#"
cbuffer RingCB : register(b0) {
    float4x4 gViewProj;
    float4   gParams; // xy = inv_rt_size, z = depth_bias, w = occlusion_enabled
};
struct VSIn {
    float3 pos : POSITION;
    float4 col : COLOR0;
};
struct VSOut {
    float4 pos : SV_POSITION;
    float4 col : COLOR0;
};
VSOut main(VSIn input) {
    VSOut o;
    o.pos = mul(gViewProj, float4(input.pos, 1.0f));
    o.col = input.col;
    return o;
}
"#;
        const PS_SRC: &str = r#"
cbuffer RingCB : register(b0) {
    float4x4 gViewProj;
    float4   gParams; // xy = inv_rt_size, z = depth_bias, w = occlusion_enabled
};
Texture2D<float> gDepthTex : register(t0);
SamplerState     gPointClamp : register(s0);

struct PSIn {
    float4 pos : SV_POSITION;
    float4 col : COLOR0;
};
float4 main(PSIn input) : SV_TARGET {
    if (gParams.w > 0.5f) {
        // Automatic UV scaling handles depth/back-buffer resolution differences cleanly.
        float2 uv = input.pos.xy * gParams.xy;
        float sceneDepth = gDepthTex.SampleLevel(gPointClamp, uv, 0);
        // Reverse-Z: near = 1.0, far = 0.0 -> discard fragment if behind scene geometry.
        if (input.pos.z + gParams.z < sceneDepth) {
            discard;
        }
    }
    return input.col;
}
"#;

        let vs_blob = compile_hlsl(VS_SRC, s!("vs_5_0"))?;
        let ps_blob = compile_hlsl(PS_SRC, s!("ps_5_0"))?;

        let input_layout = [
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("POSITION"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32B32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: offset_of!(RingVertex, pos) as u32,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("COLOR"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: offset_of!(RingVertex, color) as u32,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
        ];

        let mut pso_desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
            pRootSignature: ManuallyDrop::new(Some(root_signature.clone())),
            VS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: vs_blob.GetBufferPointer(),
                BytecodeLength: vs_blob.GetBufferSize(),
            },
            PS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: ps_blob.GetBufferPointer(),
                BytecodeLength: ps_blob.GetBufferSize(),
            },
            BlendState: D3D12_BLEND_DESC {
                AlphaToCoverageEnable: false.into(),
                IndependentBlendEnable: false.into(),
                RenderTarget: [
                    D3D12_RENDER_TARGET_BLEND_DESC {
                        BlendEnable: true.into(),
                        LogicOpEnable: false.into(),
                        SrcBlend: D3D12_BLEND_SRC_ALPHA,
                        DestBlend: D3D12_BLEND_INV_SRC_ALPHA,
                        BlendOp: D3D12_BLEND_OP_ADD,
                        SrcBlendAlpha: D3D12_BLEND_ONE,
                        DestBlendAlpha: D3D12_BLEND_INV_SRC_ALPHA,
                        BlendOpAlpha: D3D12_BLEND_OP_ADD,
                        LogicOp: Default::default(),
                        RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
                    },
                    Default::default(),
                    Default::default(),
                    Default::default(),
                    Default::default(),
                    Default::default(),
                    Default::default(),
                    Default::default(),
                ],
            },
            SampleMask: u32::MAX,
            RasterizerState: D3D12_RASTERIZER_DESC {
                FillMode: D3D12_FILL_MODE_SOLID,
                CullMode: D3D12_CULL_MODE_NONE,
                FrontCounterClockwise: false.into(),
                DepthBias: 0,
                DepthBiasClamp: 0.0,
                SlopeScaledDepthBias: 0.0,
                DepthClipEnable: true.into(),
                MultisampleEnable: false.into(),
                AntialiasedLineEnable: false.into(),
                ForcedSampleCount: 0,
                ConservativeRaster: D3D12_CONSERVATIVE_RASTERIZATION_MODE_OFF,
            },
            DepthStencilState: D3D12_DEPTH_STENCIL_DESC {
                DepthEnable: false.into(),
                StencilEnable: false.into(),
                ..Default::default()
            },
            InputLayout: D3D12_INPUT_LAYOUT_DESC {
                pInputElementDescs: input_layout.as_ptr(),
                NumElements: input_layout.len() as u32,
            },
            PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
            NumRenderTargets: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            ..Default::default()
        };
        pso_desc.RTVFormats[0] = rtv_format;

        let pso = device
            .CreateGraphicsPipelineState(&pso_desc)
            .map_err(|e| format!("CreateGraphicsPipelineState failed: {e:?}"));
        let _ = ManuallyDrop::into_inner(pso_desc.pRootSignature);
        let pso = pso?;

        let vb_bytes = (MAX_VERTICES * mem::size_of::<RingVertex>()) as u64;
        let vb0 = create_upload_buffer(device, vb_bytes)?;
        let vb1 = create_upload_buffer(device, vb_bytes)?;
        let vb2 = create_upload_buffer(device, vb_bytes)?;
        let vb_slots = [vb0, vb1, vb2];
        let mut vb_ptrs = [ptr::null_mut(); NUM_RING_SLOTS];
        for i in 0..NUM_RING_SLOTS {
            let mut p = ptr::null_mut();
            vb_slots[i]
                .Map(0, None, Some(&mut p))
                .map_err(|e| format!("VB Map[{i}] failed: {e:?}"))?;
            vb_ptrs[i] = p as *mut RingVertex;
        }

        // Optional non-stalling GPU timestamp query ring
        let (query_heap, query_readback, query_readback_ptr, gpu_timestamp_freq) =
            Self::try_init_gpu_timer(device);

        logging::log_info(&format!(
            "GpuRingRenderer initialized (rtv_fmt={rtv_format:?}, gpu_timer_freq={gpu_timestamp_freq})"
        ));

        Ok(Self {
            device_raw: device.as_raw() as usize,
            rtv_format,
            rtv_heap,
            srv_heap,
            root_signature,
            pso,
            vb_slots,
            vb_ptrs,
            bound_depth_raw: 0,
            bound_depth_fmt: DXGI_FORMAT_UNKNOWN,
            query_heap,
            query_readback,
            query_readback_ptr,
            gpu_timestamp_freq,
            slot_has_query: [false; NUM_RING_SLOTS],
        })
    }

    unsafe fn try_init_gpu_timer(
        device: &ID3D12Device,
    ) -> (Option<ID3D12QueryHeap>, Option<ID3D12Resource>, *const u64, u64) {
        // Query DIRECT queue timestamp frequency once via a short-lived temp queue.
        let freq = device
            .CreateCommandQueue::<ID3D12CommandQueue>(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                Priority: 0,
                Flags: D3D12_COMMAND_QUEUE_FLAG_NONE,
                NodeMask: 0,
            })
            .ok()
            .and_then(|q| q.GetTimestampFrequency().ok())
            .unwrap_or(0);
        if freq == 0 {
            return (None, None, ptr::null(), 0);
        }

        let mut heap_opt: Option<ID3D12QueryHeap> = None;
        if device
            .CreateQueryHeap(
                &D3D12_QUERY_HEAP_DESC {
                    Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                    Count: (NUM_RING_SLOTS * 2) as u32,
                    NodeMask: 0,
                },
                &mut heap_opt,
            )
            .is_err()
        {
            return (None, None, ptr::null(), 0);
        }
        let Some(heap) = heap_opt else {
            return (None, None, ptr::null(), 0);
        };

        let mut rb_opt: Option<ID3D12Resource> = None;
        if device
            .CreateCommittedResource(
                &D3D12_HEAP_PROPERTIES {
                    Type: D3D12_HEAP_TYPE_READBACK,
                    CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_UNKNOWN,
                    MemoryPoolPreference: D3D12_MEMORY_POOL_UNKNOWN,
                    CreationNodeMask: 0,
                    VisibleNodeMask: 0,
                },
                D3D12_HEAP_FLAG_NONE,
                &D3D12_RESOURCE_DESC {
                    Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
                    Alignment: 0,
                    Width: (NUM_RING_SLOTS * 2 * mem::size_of::<u64>()) as u64,
                    Height: 1,
                    DepthOrArraySize: 1,
                    MipLevels: 1,
                    Format: DXGI_FORMAT_UNKNOWN,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
                    Flags: D3D12_RESOURCE_FLAG_NONE,
                },
                D3D12_RESOURCE_STATE_COPY_DEST,
                None,
                &mut rb_opt,
            )
            .is_err()
        {
            return (None, None, ptr::null(), 0);
        }
        let Some(rb) = rb_opt else {
            return (None, None, ptr::null(), 0);
        };

        let mut mapped = ptr::null_mut();
        if rb.Map(0, None, Some(&mut mapped)).is_err() || mapped.is_null() {
            return (None, None, ptr::null(), 0);
        }
        (Some(heap), Some(rb), mapped as *const u64, freq)
    }

    unsafe fn ensure_depth_srv(
        &mut self,
        device: &ID3D12Device,
        depth_res: &ID3D12Resource,
        depth_raw: usize,
        srv_fmt: DXGI_FORMAT,
    ) {
        if self.bound_depth_raw == depth_raw && self.bound_depth_fmt == srv_fmt {
            return;
        }
        let srv_desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: srv_fmt,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
                Texture2D: D3D12_TEX2D_SRV {
                    MostDetailedMip: 0,
                    MipLevels: 1,
                    PlaneSlice: 0,
                    ResourceMinLODClamp: 0.0,
                },
            },
        };
        let cpu_handle = self.srv_heap.GetCPUDescriptorHandleForHeapStart();
        device.CreateShaderResourceView(depth_res, Some(&srv_desc), cpu_handle);
        self.bound_depth_raw = depth_raw;
        self.bound_depth_fmt = srv_fmt;
    }
}

/// Record our 3D depth-occluded ring pass directly into `hudhook`'s open command list
/// right after `render_target` transitions from `PRESENT -> RENDER_TARGET`.
pub unsafe fn record_into_cmd_list(
    cmd_list: &ID3D12GraphicsCommandList,
    render_target: &ID3D12Resource,
    orig_resource_barrier: ResourceBarrierFn,
) {
    let params = *PENDING_PARAMS.lock();
    let diag_sub = PENDING_HITBOX_DIAG.lock().clone();
    let ring_or_axes = params.enabled
        || params.show_skeleton_axes
        || params.target_ring.is_some()
        || params.friendly_target_ring.is_some()
        || params.enemy_telegraph.is_some()
        || !diag_sub.is_empty();
    let companion_active = companion_3d::renderer::has_pending_work();
    let avfx_active = avfx::renderer::has_pending_work();
    if !ring_or_axes && !companion_active && !avfx_active {
        return;
    }

    let mut device_opt: Option<ID3D12Device> = None;
    if render_target.GetDevice(&mut device_opt).is_err() {
        return;
    }
    let Some(device) = device_opt else {
        return;
    };

    let rt_desc = render_target.GetDesc();
    let rt_w = rt_desc.Width as u32;
    let rt_h = rt_desc.Height;
    if rt_w == 0 || rt_h == 0 {
        return;
    }
    let rtv_fmt = normalize_rtv_format(rt_desc.Format);

    let mut guard = RENDERER.lock();
    let needs_recreate = match guard.as_ref() {
        None => true,
        Some(r) => r.device_raw != (device.as_raw() as usize) || r.rtv_format != rtv_fmt,
    };
    if needs_recreate {
        match GpuRingRenderer::new(&device, rtv_fmt) {
            Ok(r) => *guard = Some(r),
            Err(e) => {
                logging::log_error(&format!("GpuRingRenderer init failed: {e}"));
                return;
            }
        }
    }
    let Some(renderer) = guard.as_mut() else {
        return;
    };

    let slot = (params.frame_index as usize) % NUM_RING_SLOTS;

    // 1. Read back GPU pass duration from 3 frames ago (already GPU-retired by hudhook's ring fence).
    if renderer.slot_has_query[slot] && !renderer.query_readback_ptr.is_null() && renderer.gpu_timestamp_freq > 0 {
        let t0 = *renderer.query_readback_ptr.add(slot * 2);
        let t1 = *renderer.query_readback_ptr.add(slot * 2 + 1);
        if t1 >= t0 {
            let ms = ((t1 - t0) as f64) * 1000.0 / (renderer.gpu_timestamp_freq as f64);
            metrics::record_gpu_pass_ms(ms);
        }
    }

    // 2. Build dynamic ring + skeleton BPID debug axes vertices into this slot's upload buffer.
    let mut vtx_count = 0usize;
    if ring_or_axes {
        let mut verts = Vec::with_capacity(MAX_VERTICES);
        if params.enabled {
            build_ring_vertices(
                params.player_pos,
                params.radius,
                params.flash_intensity,
                params.show_root_cross,
                &mut verts,
            );
        }
        if params.show_skeleton_axes {
            skeleton::append_skeleton_debug_axes(
                &params.skeleton,
                &mut verts,
                MAX_VERTICES,
                params.show_weapon_blade_spine,
            );
        }
        if let Some(tr) = params.target_ring {
            append_target_ring_vertices(tr, &mut verts, MAX_VERTICES);
        }
        if let Some(ftr) = params.friendly_target_ring {
            append_target_ring_vertices(ftr, &mut verts, MAX_VERTICES);
        }
        if let Some(tele) = params.enemy_telegraph {
            append_enemy_telegraph_ring(tele, &mut verts, MAX_VERTICES);
        }
        if !diag_sub.is_empty() {
            append_enemy_hitbox_diag_vertices(&diag_sub, &mut verts, MAX_VERTICES);
        }
        vtx_count = verts.len().min(MAX_VERTICES);
        if vtx_count > 0 {
            ptr::copy_nonoverlapping(verts.as_ptr(), renderer.vb_ptrs[slot], vtx_count);
        }
    }

    // 3. Create transient RTV for current back buffer (NEVER retain render_target across frames!).
    let rtv_handle = renderer.rtv_heap.GetCPUDescriptorHandleForHeapStart();
    device.CreateRenderTargetView(
        render_target,
        Some(&D3D12_RENDER_TARGET_VIEW_DESC {
            Format: rtv_fmt,
            ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D,
            ..Default::default()
        }),
        rtv_handle,
    );

    // 4. Prepare depth SRV + barrier if depth occlusion is enabled and depth is locked & SRV-readable.
    let depth_binding = if params.depth_occlusion {
        d3d12_hooks::locked_depth_snapshot().and_then(|(res, info)| {
            info.srv_format.map(|srv_fmt| (res, info, srv_fmt))
        })
    } else {
        None
    };

    let mut depth_transitioned: Option<(ID3D12Resource, D3D12_RESOURCE_STATES)> = None;
    let occlusion_flag = if let Some((ref depth_res, ref info, srv_fmt)) = depth_binding {
        renderer.ensure_depth_srv(&device, depth_res, info.resource_raw, srv_fmt);
        let cur_state = info.tracked_state;
        let need_barrier =
            (cur_state & D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE) == D3D12_RESOURCE_STATES(0);
        if need_barrier {
            let b = make_subresource0_barrier(
                depth_res,
                cur_state,
                D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            );
            orig_resource_barrier(cmd_list.as_raw(), 1, &b);
            drop_barrier(b);
            depth_transitioned = Some((depth_res.clone(), cur_state));
        }
        1.0f32
    } else {
        0.0f32
    };

    // 5. GPU start timestamp (measures combined 3D Ring + AVFX Pass)
    if let Some(ref qh) = renderer.query_heap {
        cmd_list.EndQuery(qh, D3D12_QUERY_TYPE_TIMESTAMP, (slot * 2) as u32);
    }

    // 6a. Issue 3D ring + skeleton axes draw commands (when enabled)
    if vtx_count > 0 {
        cmd_list.OMSetRenderTargets(1, Some(&rtv_handle), false, None);
        cmd_list.RSSetViewports(&[D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: rt_w as f32,
            Height: rt_h as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        }]);
        cmd_list.RSSetScissorRects(&[RECT {
            left: 0,
            top: 0,
            right: rt_w as i32,
            bottom: rt_h as i32,
        }]);
        cmd_list.SetPipelineState(&renderer.pso);
        cmd_list.SetGraphicsRootSignature(&renderer.root_signature);

        // Note: HLSL cbuffer matrix default is column-major, matching glam::Mat4::to_cols_array_2d().
        let constants = RingConstants {
            view_proj: params.view_proj.to_cols_array_2d(),
            params: [
                1.0 / (rt_w as f32),
                1.0 / (rt_h as f32),
                params.depth_bias,
                occlusion_flag,
            ],
        };
        cmd_list.SetGraphicsRoot32BitConstants(
            0,
            20,
            &constants as *const RingConstants as *const c_void,
            0,
        );

        if occlusion_flag > 0.5 {
            cmd_list.SetDescriptorHeaps(&[Some(renderer.srv_heap.clone())]);
            let gpu_srv = renderer.srv_heap.GetGPUDescriptorHandleForHeapStart();
            cmd_list.SetGraphicsRootDescriptorTable(1, gpu_srv);
        }

        cmd_list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        cmd_list.IASetVertexBuffers(
            0,
            Some(&[D3D12_VERTEX_BUFFER_VIEW {
                BufferLocation: renderer.vb_slots[slot].GetGPUVirtualAddress(),
                SizeInBytes: (vtx_count * mem::size_of::<RingVertex>()) as u32,
                StrideInBytes: mem::size_of::<RingVertex>() as u32,
            }]),
        );
        cmd_list.DrawInstanced(vtx_count as u32, 1, 0, 0);
        let n = DRAW_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
        if n == 1 {
            logging::log_info(&format!(
                "3D Ring Pass FIRST DRAW recorded: rt={rt_w}x{rt_h} rtv_fmt={rtv_fmt:?} occlusion={occlusion_flag} vtx={vtx_count}"
            ));
        }
    }

    // 6a.5. Issue independent same-device 3D skinned companion pass (between Ring and AVFX).
    if companion_active {
        let depth_tuple = depth_binding
            .as_ref()
            .map(|(res, info, srv_fmt)| (res, info.resource_raw, *srv_fmt));
        companion_3d::renderer::record_into_shared_3d_pass(
            &device,
            cmd_list,
            rtv_handle,
            rt_w,
            rt_h,
            rtv_fmt,
            depth_tuple,
            orig_resource_barrier,
        );
    }

    // 6b. Issue independent same-device AVFX pass (shares RTV, depth SRV state, and GPU timer).
    if avfx_active {
        let depth_tuple = depth_binding
            .as_ref()
            .map(|(res, info, srv_fmt)| (res, info.resource_raw, *srv_fmt));
        avfx::renderer::record_into_shared_3d_pass(
            &device,
            cmd_list,
            rtv_handle,
            rt_w,
            rt_h,
            rtv_fmt,
            depth_tuple,
            orig_resource_barrier,
        );
    }

    // 7. GPU end timestamp + resolve
    if let (Some(ref qh), Some(ref rb)) = (&renderer.query_heap, &renderer.query_readback) {
        cmd_list.EndQuery(qh, D3D12_QUERY_TYPE_TIMESTAMP, (slot * 2 + 1) as u32);
        cmd_list.ResolveQueryData(
            qh,
            D3D12_QUERY_TYPE_TIMESTAMP,
            (slot * 2) as u32,
            2,
            rb,
            (slot * 2 * mem::size_of::<u64>()) as u64,
        );
        renderer.slot_has_query[slot] = true;
    }

    // 8. Restore depth plane 0 back to its original D3D12 resource state.
    if let Some((depth_res, prev_state)) = depth_transitioned {
        let b = make_subresource0_barrier(
            &depth_res,
            D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE,
            prev_state,
        );
        orig_resource_barrier(cmd_list.as_raw(), 1, &b);
        drop_barrier(b);
    }
}

fn make_subresource0_barrier(
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                pResource: ManuallyDrop::new(Some(resource.clone())),
                Subresource: 0, // Depth plane only (safe for R32G8X24 depth+stencil)
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

fn drop_barrier(barrier: D3D12_RESOURCE_BARRIER) {
    let transition = ManuallyDrop::into_inner(unsafe { barrier.Anonymous.Transition });
    let _ = ManuallyDrop::into_inner(transition.pResource);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_geometry_has_expected_radius_and_vertex_count() {
        let mut verts = Vec::new();
        build_ring_vertices(Vec3::new(10.0, 2.0, -5.0), 1.5, 0.0, true, &mut verts);
        assert_eq!(verts.len(), RING_SEGMENTS * 6 + 12);
        // Check first outer vertex lies at radius 1.5m from center on XZ plane
        let v = verts[1];
        let dx = v.pos[0] - 10.0;
        let dz = v.pos[2] - (-5.0);
        let r = (dx * dx + dz * dz).sqrt();
        assert!((r - 1.5).abs() < 1e-4);
        assert!((v.pos[1] - 2.05).abs() < 1e-4);
    }

    #[test]
    fn enemy_telegraph_ring_fits_vertex_budget_and_scales_with_radius() {
        let mut verts = Vec::new();
        let tele = EnemyTelegraphRing {
            center: Vec3::new(3.0, 1.0, 4.0),
            forward: Vec3::NEG_Z,
            radius: 3.2,
            shape: crate::combat::telegraph_probe::TelegraphShape::Circle { radius: 3.2 },
            danger: crate::combat::boss_telegraph_table::TelegraphDangerTier::Normal,
            exclusion: crate::combat::telegraph_probe::EnemyExclusionVolume::default(),
            progress: 0.65,
            is_active_hit: false,
            fade_alpha: 1.0,
        };
        append_enemy_telegraph_ring(tele, &mut verts, MAX_VERTICES);
        assert_eq!(verts.len(), TELEGRAPH_SEGMENTS * 15);
        assert!(verts.len() <= MAX_VERTICES);
        // Outer border vertices should reach radius 3.2m
        let max_r = verts
            .iter()
            .map(|v| ((v.pos[0] - 3.0).powi(2) + (v.pos[2] - 4.0).powi(2)).sqrt())
            .fold(0.0f32, f32::max);
        assert!((max_r - 3.2).abs() < 1e-3, "expected outer radius 3.2, got {max_r}");
    }

    #[test]
    fn target_ring_geometry_fits_budget_points_forward_and_highlights_sectors() {
        let mut verts = Vec::new();
        // Combined worst-case: player feet ring + target ring + telegraph ring must fit MAX_VERTICES.
        build_ring_vertices(Vec3::ZERO, 1.5, 0.0, true, &mut verts);
        let before_target = verts.len();

        let tr = TargetRingDraw {
            center: Vec3::new(5.0, 2.0, -3.0),
            forward: Vec3::NEG_Z,
            radius: 2.0,
            positional: TargetPositional::Rear,
            show_positional_sectors: true,
            is_hard_locked: true,
            is_boss: true,
            in_combat: true,
            is_friendly: false,
            time_secs: 1.0,
        };
        append_target_ring_vertices(tr, &mut verts, MAX_VERTICES);
        let target_vtx_count = verts.len() - before_target;
        assert_eq!(
            target_vtx_count,
            TARGET_RING_QUADRANT_SEGS * 3 * 18 + TARGET_RING_QUADRANT_SEGS * 12 + 48
        );

        let tele = EnemyTelegraphRing {
            center: Vec3::new(5.0, 2.0, -3.0),
            forward: Vec3::NEG_Z,
            radius: 4.0,
            shape: crate::combat::telegraph_probe::TelegraphShape::Circle { radius: 4.0 },
            danger: crate::combat::boss_telegraph_table::TelegraphDangerTier::Normal,
            exclusion: crate::combat::telegraph_probe::EnemyExclusionVolume::default(),
            progress: 0.5,
            is_active_hit: false,
            fade_alpha: 1.0,
        };
        append_enemy_telegraph_ring(tele, &mut verts, MAX_VERTICES);
        assert!(
            verts.len() <= MAX_VERTICES,
            "combined vertex count {} exceeded MAX_VERTICES {}",
            verts.len(),
            MAX_VERTICES
        );

        // Front arrow tip must extend beyond outer radius along target forward (-Z)
        let target_slice = &verts[before_target..before_target + target_vtx_count];
        let min_z = target_slice
            .iter()
            .map(|v| v.pos[2])
            .fold(f32::INFINITY, f32::min);
        let core_half_w = (2.0f32 * 0.028).clamp(0.026, 0.068);
        let expected_tip_z = -3.0 - (2.0 + core_half_w + 0.025 + (2.0 * 0.32));
        assert!(
            (min_z - expected_tip_z).abs() < 1e-3,
            "expected front arrow tip at z={expected_tip_z}, got {min_z}"
        );

        // Rear sector highlight (emerald-cyan) must appear ONLY when positional == Rear
        let has_rear_highlight = target_slice
            .iter()
            .any(|v| v.color[1] > 0.90 && v.color[2] > 0.70 && v.color[0] < 0.50);
        assert!(has_rear_highlight, "expected emerald-cyan rear sector highlight");

        // Flank sector highlight (warm gold) & open rear gap (no rear arc vertices) when positional == FlankRight
        let mut flank_verts = Vec::new();
        let mut tr_flank = tr;
        tr_flank.positional = TargetPositional::FlankRight;
        append_target_ring_vertices(tr_flank, &mut flank_verts, MAX_VERTICES);
        assert_eq!(
            flank_verts.len(),
            TARGET_RING_QUADRANT_SEGS * 3 * 18 + 48,
            "rear gap must stay cleanly open when not standing in Rear"
        );
        let has_flank_gold = flank_verts
            .iter()
            .any(|v| v.color[0] > 0.95 && v.color[1] > 0.80 && v.color[2] < 0.35);
        assert!(has_flank_gold, "expected warm gold flank highlight");

        // Friendly ring emits closed 360° (4 quadrants) + front arrow ONLY in cyan-green, zero flank/barbs/pips
        let mut ally_verts = Vec::new();
        let ally_tr = TargetRingDraw {
            is_friendly: true,
            positional: TargetPositional::Rear,
            show_positional_sectors: true,
            ..tr
        };
        append_target_ring_vertices(ally_tr, &mut ally_verts, MAX_VERTICES);
        assert_eq!(
            ally_verts.len(),
            TARGET_RING_QUADRANT_SEGS * 4 * 18 + 12,
            "friendly ring must emit full 4 quadrants + front arrow only"
        );
        assert!(
            ally_verts.iter().any(|v| v.color[1] > 0.95 && v.color[2] > 0.75 && v.color[0] < 0.35),
            "friendly ring must use cyan-green palette"
        );
        // Verify rear (+Z from center at -3.0 -> z > -1.05) has solid ring vertices (no rear gap)
        let has_rear_ring = ally_verts
            .iter()
            .any(|v| v.pos[2] > -3.0 + 1.85 && (v.pos[0] - 5.0).abs() < 0.35);
        assert!(has_rear_ring, "friendly ring must close the rear 90° sector");
    }

    #[test]
    fn enemy_hitbox_diag_generates_bounded_stadium_circle_and_ray_wireframes() {
        let mut empty_verts = Vec::new();
        append_enemy_hitbox_diag_vertices(
            &EnemyHitboxDiagSubmission::default(),
            &mut empty_verts,
            MAX_VERTICES,
        );
        assert!(empty_verts.is_empty());

        let sub = EnemyHitboxDiagSubmission {
            capsules: vec![
                // Weapon blade capsule
                EnemyHitboxDiagCapsule {
                    p1: Vec3::new(0.0, 1.2, -1.0),
                    p2: Vec3::new(1.5, 1.0, -3.5),
                    radius: 0.65,
                    ground_y: 0.0,
                    is_active_hit: true,
                },
                // Point sphere slam
                EnemyHitboxDiagCapsule {
                    p1: Vec3::new(-0.8, 0.4, -2.0),
                    p2: Vec3::new(-0.8, 0.4, -2.0),
                    radius: 2.5,
                    ground_y: 0.0,
                    is_active_hit: false,
                },
            ],
            rays: vec![EnemyHitboxDiagRay {
                origin: Vec3::new(0.0, 1.3, 0.0),
                end: Vec3::new(0.0, 1.3, -14.0),
                radius: 0.45,
                ground_y: 0.0,
                is_active_hit: true,
            }],
        };
        let mut verts = Vec::new();
        append_enemy_hitbox_diag_vertices(&sub, &mut verts, MAX_VERTICES);
        assert!(verts.len() > 100 && verts.len() < MAX_VERTICES);
        assert!(verts
            .iter()
            .all(|v| v.pos.iter().all(|x| x.is_finite()) && v.color.iter().all(|c| c.is_finite())));
        // Active hit capsule must emit vivid neon cyan-green vertices
        assert!(verts
            .iter()
            .any(|v| v.color[0] < 0.15 && v.color[1] > 0.95 && v.color[2] > 0.75));
    }
}
