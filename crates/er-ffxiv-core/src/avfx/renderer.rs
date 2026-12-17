//! Same-device D3D12 generic AVFX renderer (Model Mesh + Billboard/Quad/Disc + Deferred Box Decals).
//!
//! Strictly reuses `W00a`'s 3 cold-path D3D12 hooks (ZERO new hooks), shared Reverse-Z
//! scene depth SRV (`R32_FLOAT_X8X24_TYPELESS`, read-only), and `GpuAvfxTexCache`
//! (one-time static `Texture2D` + hardware BC7 / RGBA8 mipmap uploads, ZERO per-frame re-uploads).

use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::{self, offset_of, ManuallyDrop};
use std::ptr;
use std::slice;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use glam::{DMat4, DVec3, DVec4, Mat4, Vec3, Vec4};
use parking_lot::Mutex;
use windows::core::{s, Interface};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::Fxc::{D3DCompile, D3DCOMPILE_OPTIMIZATION_LEVEL3};
use windows::Win32::Graphics::Direct3D::{ID3DBlob, ID3DInclude, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::avfx::loader::{DecodedAvfxTexture, OmenAssets, TargetRingAssets};
use crate::avfx::parser::AvfxBlendMode;
use crate::avfx::tex_cache::{
    GpuAvfxTexCache, TexCacheStats, UploadOutcome, DEPTH_SRV_SLOT, MAX_SRV_SLOTS, WHITE_SRV_SLOT,
};
use crate::combat::target::TargetPositional;
use crate::combat::telegraph_probe::{EnemyExclusionVolume, EnemyTelegraphRing, TelegraphShape};
use crate::d3d12_hooks::ResourceBarrierFn;
use crate::game_state::CameraRayBasis;
use crate::logging;
use crate::ring_pass::TargetRingDraw;

const NUM_RING_SLOTS: usize = 3;
/// Measured single-cast demand exceeds 98k vertices. Keep a bounded 7.5 MiB
/// per upload slot (60 bytes/vertex), including headroom for overlapping casts.
pub const MAX_AVFX_VERTICES: usize = 131_072;
/// Maximum deferred screen-space projected decals (`PrVT=10/11`) rendered per frame.
pub const MAX_AVFX_DECALS: usize = 64;
/// 512-byte aligned per-decal CBV stride (D3D12 requires >= 256-byte CBV alignment).
const DECAL_CB_STRIDE: usize = 512;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AvfxVertex {
    pub pos: [f32; 3],
    pub color: [f32; 4],
    pub uv1: [f32; 2],
    pub uv2: [f32; 2],
    pub uv3: [f32; 2],
    pub uv4: [f32; 2],
    pub uv_td: [f32; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UvAddressMode {
    Clamp,
    Wrap,
    Mirror,
    WrapUClampV,
    ClampUWrapV,
    WrapUMirrorV,
    MirrorUWrapV,
    ClampUMirrorV,
    MirrorUClampV,
}

impl UvAddressMode {
    /// Map all 9 FFXIV AVFX `(TBUT, TBVT)` combinations (`0=Wrap, 1=Clamp, 2=Mirror`)
    /// to dedicated hardware static samplers (`s1..s9`) with zero runtime overhead.
    #[inline]
    pub const fn from_border(border_u: i32, border_v: i32) -> Self {
        match (border_u, border_v) {
            (0, 0) => Self::Wrap,
            (0, 1) => Self::WrapUClampV,
            (0, 2) => Self::WrapUMirrorV,
            (1, 0) => Self::ClampUWrapV,
            (1, 2) => Self::ClampUMirrorV,
            (2, 0) => Self::MirrorUWrapV,
            (2, 1) => Self::MirrorUClampV,
            (2, 2) => Self::Mirror,
            _ => Self::Clamp,
        }
    }

    #[inline]
    pub const fn shader_code(self) -> f32 {
        match self {
            Self::Clamp => 1.0,
            Self::Wrap => 2.0,
            Self::Mirror => 3.0,
            Self::WrapUClampV => 4.0,
            Self::ClampUWrapV => 5.0,
            Self::WrapUMirrorV => 6.0,
            Self::MirrorUWrapV => 7.0,
            Self::ClampUMirrorV => 8.0,
            Self::MirrorUClampV => 9.0,
        }
    }

    /// 0-based index into the 9-entry hardware linear sampler descriptor heap (`s2..s6`).
    #[inline]
    pub const fn sampler_slot(self) -> u32 {
        match self {
            Self::Clamp => 0,
            Self::Wrap => 1,
            Self::Mirror => 2,
            Self::WrapUClampV => 3,
            Self::ClampUWrapV => 4,
            Self::WrapUMirrorV => 5,
            Self::MirrorUWrapV => 6,
            Self::ClampUMirrorV => 7,
            Self::MirrorUClampV => 8,
        }
    }
}

#[derive(Clone)]
pub struct AvfxDrawBatch {
    pub blend_mode: AvfxBlendMode,
    pub tex1_path: Option<String>,
    pub tex2_path: Option<String>,
    pub tex3_path: Option<String>,
    pub tex4_path: Option<String>,
    pub td_path: Option<String>,
    pub color_to_alpha_1: bool,
    pub color_to_alpha_2: bool,
    pub color_to_alpha_3: bool,
    pub color_to_alpha_4: bool,
    /// FFXIV `TC1.TCCT == 5` (`TexColorCalc::None`: keep vertex/particle RGB directly, use TC1 purely as alpha mask).
    pub tc1_color_none: bool,
    /// FFXIV `TC1.TCAT == 3` (`TexAlphaCalc::None`: keep vertex/particle alpha directly, ignore TC1 alpha channel).
    pub tc1_alpha_none: bool,
    /// Texture addressing mode for TC1..TC4 and TD.
    pub uv1_mode: UvAddressMode,
    pub uv2_mode: UvAddressMode,
    pub uv3_mode: UvAddressMode,
    pub uv4_mode: UvAddressMode,
    pub td_mode: UvAddressMode,
    /// Packed FFXIV `TCCT` + `TCAT` channel combine mode (`0=MulRGBA, 1=AlphaOnly, 2=MulRGB,
    /// 3=AddRGB+MulA, 4=AddRGB, 5=MaxRGB+MulA, 6=MaxRGB, 7=None`).
    pub tc2_ch_mode: u8,
    pub tc3_ch_mode: u8,
    pub tc4_ch_mode: u8,
    /// Distortion power (`TD.DPow`) and target bitmask (`bit0=TC1, bit1=TC2, bit2=TC3, bit3=TC4`).
    pub td_power: f32,
    pub td_affect_mask: u8,
    /// Inverse UV scale (`1 / max(|Scl|, 1)`) for TC1/TC2 so `TD` distortion stays in unit UV space.
    pub td_uv1_scale_inv: [f32; 2],
    pub td_uv2_scale_inv: [f32; 2],
    /// Native FFXIV soft-particle depth fade (`DsSp != 0`) for smooth silhouette blending.
    pub soft_particle: bool,
    pub start_vertex: u32,
    pub vertex_count: u32,
}

/// UV transform snapshot (`scale`, `scroll`, `rot_rad`) evaluated at a decal's current age frame.
#[derive(Clone, Copy, Default)]
pub struct DecalUvTransform {
    pub scale: [f32; 2],
    pub scroll: [f32; 2],
    pub rot_rad: f32,
}

impl DecalUvTransform {
    pub const IDENTITY: Self = Self {
        scale: [1.0, 1.0],
        scroll: [0.0, 0.0],
        rot_rad: 0.0,
    };
}

/// Deferred screen-space projected ground decal (`PrVT=10 Decal` & `PrVT=11 DecalRing`).
/// Reconstructs real Elden Ring terrain surface position from Reverse-Z `gDepthTex` so ground
/// fissures, frost rings, and circles drape seamlessly over slopes, rocks, and stairs.
#[derive(Clone)]
pub struct AvfxDecalDraw {
    pub sort_order: u8,
    pub blend_mode: AvfxBlendMode,
    /// Transform from local unit box `[-0.5, 0.5]^3` into world space.
    pub box_world: Mat4,
    /// Inverse of `box_world` (`worldPos -> local [-0.5, 0.5]^3`).
    pub inv_box_world: Mat4,
    pub color: [f32; 4],
    pub is_ring: bool,
    /// When `true`, renders an authentic CN FFXIV multi-shape terrain-projected Omen decal
    /// (`gDecalParams.x = 2..5`: Circle / Donut / ConeFan / LineRect), sampling static SqPack
    /// `msk_grd1bf` / `msk_grd0f` / `squa_s001df` / `squa_s001bf` textures with oriented mount
    /// capsule exclusion and grass-immune slope-adaptive height-band clipping (`W06b` Gate a/b).
    pub is_telegraph: bool,
    /// Shader shape selector for `is_telegraph`: `2.0=Circle, 3.0=Donut, 4.0=ConeFan, 5.0=LineRect`.
    pub telegraph_shape_code: f32,
    /// Per-shape parameters `[p0, p1, danger_level, fade_alpha]` passed via `gUvSS[0]` for Omens.
    pub telegraph_params: [f32; 4],
    /// Authentic `Omen.exd` AVFX palette `[body_rgba, rim_rgba, wave_rgba]` passed via `gUvSS[1..4]`.
    pub telegraph_colors: [[f32; 4]; 3],
    /// Elapsed overlay time (seconds) for crisp active-hit flash modulation.
    pub telegraph_time_secs: f32,
    /// Optional per-decal enemy/mount oriented-capsule exclusion volume (overrides `sub.target_capsule`
    /// so every concurrent casting enemy excludes its OWN steed/body!).
    pub enemy_exclusion: Option<EnemyExclusionVolume>,
    /// When `true`, marks an authentic FFXIV target-ring decal (`gUvRot4.z = 1.0`) using
    /// grass-immune foot-plane fallback projection so dense Limgrave grass/bushes never cut out
    /// or shred the target ring while keeping character capsules and tall walls properly occluded.
    pub is_target_ring: bool,
    pub(crate) is_caster_light: bool,
    pub ring_width: f32,
    pub ring_fan: f32,
    pub tex1_path: Option<String>,
    pub tex2_path: Option<String>,
    pub tex3_path: Option<String>,
    pub tex4_path: Option<String>,
    pub td_path: Option<String>,
    pub color_to_alpha_1: bool,
    pub color_to_alpha_2: bool,
    pub color_to_alpha_3: bool,
    pub color_to_alpha_4: bool,
    pub uv1_mode: UvAddressMode,
    pub uv2_mode: UvAddressMode,
    pub uv3_mode: UvAddressMode,
    pub uv4_mode: UvAddressMode,
    pub td_mode: UvAddressMode,
    pub tc2_ch_mode: u8,
    pub tc3_ch_mode: u8,
    pub tc4_ch_mode: u8,
    pub td_power: f32,
    pub td_affect_mask: u8,
    pub uv1_xform: DecalUvTransform,
    pub uv2_xform: DecalUvTransform,
    pub uv3_xform: DecalUvTransform,
    pub uv4_xform: DecalUvTransform,
    pub uv_td_xform: DecalUvTransform,
}

impl AvfxDecalDraw {
    /// Build a 100% authentic CN FFXIV multi-shape ground Omen telegraph decal (`±3.5m` vertical
    /// slope-drape box) backed by `Omen.exd` SqPack `.atex` masks (`msk_grd1bf` / `msk_grd0f` /
    /// `squa_s001df` / `squa_s001bf`) and per-caster oriented mount-capsule exclusion (`W06b`).
    pub fn authentic_enemy_telegraph(
        tele: &EnemyTelegraphRing,
        omen: Option<&OmenAssets>,
        time_secs: f32,
    ) -> Self {
        let mut fwd = Vec3::new(tele.forward.x, 0.0, tele.forward.z);
        if !fwd.is_finite() || fwd.length_squared() < 1e-6 {
            fwd = Vec3::NEG_Z;
        } else {
            fwd = fwd.normalize();
        }
        // ER left-handed world horizontal right (`+Y x fwd`), matching `havok_sweep` & `telegraph_probe`
        let right = Vec3::Y.cross(fwd).normalize();
        const DRAPE_H: f32 = 14.0;

        let (box_world, shape_code, shape_p0, shape_p1, is_rect) = match tele.shape {
            TelegraphShape::Circle { radius } => {
                let r = radius.clamp(0.4, 20.0);
                let bw = Mat4::from_cols(
                    (right * (r * 2.0)).extend(0.0),
                    Vec3::new(0.0, DRAPE_H, 0.0).extend(0.0),
                    (fwd * (r * 2.0)).extend(0.0),
                    tele.center.extend(1.0),
                );
                (bw, 2.0f32, 0.0f32, 0.0f32, false)
            }
            TelegraphShape::Donut {
                inner_radius,
                outer_radius,
            } => {
                let r_out = outer_radius.clamp(0.8, 20.0);
                let r_in_ratio = (inner_radius / r_out).clamp(0.15, 0.85);
                let bw = Mat4::from_cols(
                    (right * (r_out * 2.0)).extend(0.0),
                    Vec3::new(0.0, DRAPE_H, 0.0).extend(0.0),
                    (fwd * (r_out * 2.0)).extend(0.0),
                    tele.center.extend(1.0),
                );
                (bw, 3.0f32, r_in_ratio, 0.0f32, false)
            }
            TelegraphShape::ConeFan {
                inner_radius,
                radius,
                half_angle_rad,
            } => {
                let r = radius.clamp(0.6, 20.0);
                let r_in_ratio = if inner_radius.is_finite() && inner_radius > 0.05 {
                    (inner_radius / r).clamp(0.0, 0.85)
                } else {
                    0.0
                };
                let ha = half_angle_rad.clamp(0.18, std::f32::consts::PI * 0.95);
                // Local +Z = +fwd (may already include asymmetric `yaw_offset_rad`), local +X = +right
                let bw = Mat4::from_cols(
                    (right * (r * 2.0)).extend(0.0),
                    Vec3::new(0.0, DRAPE_H, 0.0).extend(0.0),
                    (fwd * (r * 2.0)).extend(0.0),
                    tele.center.extend(1.0),
                );
                (bw, 4.0f32, r_in_ratio, ha, false)
            }
            TelegraphShape::LineRect { half_width, length } => {
                let hw = half_width.clamp(0.45, 8.0);
                let len = length.clamp(1.5, 24.0);
                let aspect = (len / (hw * 2.0)).clamp(0.25, 16.0);
                let bw = Mat4::from_cols(
                    (right * (hw * 2.0)).extend(0.0),
                    Vec3::new(0.0, DRAPE_H, 0.0).extend(0.0),
                    (fwd * len).extend(0.0),
                    tele.center.extend(1.0),
                );
                (bw, 5.0f32, aspect, 0.0f32, true)
            }
        };

        let (tex1, tex2, tex3, body_col, rim_col, wave_col) = if let Some(oa) = omen {
            if is_rect {
                (
                    Some(oa.rect_body_tex.clone()),
                    Some(oa.rect_border_tex.clone()),
                    Some(oa.wave_mask_tex.clone()),
                    oa.rect_body_color,
                    oa.rect_rim_color,
                    oa.wave_color,
                )
            } else {
                (
                    Some(oa.radial_mask_tex.clone()),
                    Some(oa.wave_mask_tex.clone()),
                    None,
                    oa.body_color,
                    oa.rim_color,
                    oa.wave_color,
                )
            }
        } else {
            (
                None,
                None,
                None,
                [1.20, 0.514, 0.134, 0.635],
                [1.20, 1.107, 0.522, 0.502],
                [1.20, 0.574, 0.330, 0.600],
            )
        };

        let inv_box_world = box_world.inverse();
        Self {
            sort_order: 0,
            blend_mode: AvfxBlendMode::AlphaBlend,
            box_world,
            inv_box_world,
            color: [1.0, 0.45, 0.08, 1.0],
            is_ring: false,
            is_telegraph: true,
            telegraph_shape_code: shape_code,
            telegraph_params: [
                shape_p0,
                shape_p1,
                tele.danger.shader_danger_level(),
                tele.fade_alpha.clamp(0.0, 1.0),
            ],
            telegraph_colors: [body_col, rim_col, wave_col],
            telegraph_time_secs: time_secs,
            enemy_exclusion: Some(tele.exclusion),
            is_target_ring: false,
            is_caster_light: false,
            ring_width: tele.progress.clamp(0.0, 1.0),
            ring_fan: if tele.is_active_hit { 1.0 } else { 0.0 },
            tex1_path: tex1,
            tex2_path: tex2,
            tex3_path: tex3,
            tex4_path: None,
            td_path: None,
            color_to_alpha_1: false,
            color_to_alpha_2: false,
            color_to_alpha_3: false,
            color_to_alpha_4: false,
            uv1_mode: UvAddressMode::Clamp,
            uv2_mode: UvAddressMode::Clamp,
            uv3_mode: UvAddressMode::Clamp,
            uv4_mode: UvAddressMode::Clamp,
            td_mode: UvAddressMode::Clamp,
            tc2_ch_mode: 0,
            tc3_ch_mode: 0,
            tc4_ch_mode: 0,
            td_power: 0.0,
            td_affect_mask: 0,
            uv1_xform: DecalUvTransform::IDENTITY,
            uv2_xform: DecalUvTransform::IDENTITY,
            uv3_xform: DecalUvTransform::IDENTITY,
            uv4_xform: DecalUvTransform::IDENTITY,
            uv_td_xform: DecalUvTransform::IDENTITY,
        }
    }

    /// Backwards-compatible circular enemy telegraph builder.
    pub fn enemy_telegraph(center: Vec3, radius: f32, progress: f32, is_active_hit: bool) -> Self {
        let tele = EnemyTelegraphRing {
            center,
            forward: Vec3::NEG_Z,
            radius,
            shape: TelegraphShape::Circle { radius },
            danger: crate::combat::boss_telegraph_table::TelegraphDangerTier::Normal,
            exclusion: EnemyExclusionVolume {
                root_pos: center,
                ..Default::default()
            },
            progress,
            is_active_hit,
            fade_alpha: 1.0,
        };
        Self::authentic_enemy_telegraph(&tele, None, 0.0)
    }

    pub(super) fn caster_light(box_world: Mat4, color: [f32; 4], order: u8) -> Self {
        let mut draw = Self::single_tex_decal(
            order, AvfxBlendMode::Additive, box_world, color, false,
            0.0, 0.0, "", false, DecalUvTransform::IDENTITY,
        );
        draw.tex1_path = None;
        draw.is_target_ring = false;
        draw.is_caster_light = true;
        draw
    }

    fn single_tex_decal(
        sort_order: u8,
        blend_mode: AvfxBlendMode,
        box_world: Mat4,
        color: [f32; 4],
        is_ring: bool,
        ring_width: f32,
        ring_fan: f32,
        tex_path: &str,
        color_to_alpha: bool,
        uv1_xform: DecalUvTransform,
    ) -> Self {
        Self {
            sort_order,
            blend_mode,
            box_world,
            inv_box_world: box_world.inverse(),
            color,
            is_ring,
            is_telegraph: false,
            telegraph_shape_code: 0.0,
            telegraph_params: [0.0; 4],
            telegraph_colors: [[0.0; 4]; 3],
            telegraph_time_secs: 0.0,
            enemy_exclusion: None,
            is_target_ring: true,
            is_caster_light: false,
            ring_width,
            ring_fan,
            tex1_path: Some(tex_path.to_string()),
            tex2_path: None,
            tex3_path: None,
            tex4_path: None,
            td_path: None,
            color_to_alpha_1: color_to_alpha,
            color_to_alpha_2: false,
            color_to_alpha_3: false,
            color_to_alpha_4: false,
            uv1_mode: UvAddressMode::Clamp,
            uv2_mode: UvAddressMode::Clamp,
            uv3_mode: UvAddressMode::Clamp,
            uv4_mode: UvAddressMode::Clamp,
            td_mode: UvAddressMode::Clamp,
            tc2_ch_mode: 0,
            tc3_ch_mode: 0,
            tc4_ch_mode: 0,
            td_power: 0.0,
            td_affect_mask: 0,
            uv1_xform,
            uv2_xform: DecalUvTransform::IDENTITY,
            uv3_xform: DecalUvTransform::IDENTITY,
            uv4_xform: DecalUvTransform::IDENTITY,
            uv_td_xform: DecalUvTransform::IDENTITY,
        }
    }

    /// Append 100% authentic CN FFXIV SqPack ground target ring decals (`ui_tgl001a_o` +
    /// `ui_tgl001b_o`) projected onto real Elden Ring terrain via Reverse-Z `PS_DECAL` (`W06a-R1`
    /// Gate a):
    /// - Shadow underlay (`AlphaBlend`: `uitgl02_o` / `uitgl06_o` / `uitgl11_o`) for crisp legibility
    ///   on bright Limgrave grass/stone
    /// - Luminous core (`Additive`: `uitgl01_o` double concentric 270° open-rear ring, `uitgl05_o`
    ///   front spearhead arrow, `uitgl10_o` ±90° flank chevrons)
    /// - Restrained positional highlights (warm gold-amber active flank chevron; optional sleek
    ///   emerald-cyan rear guide arc ONLY when standing inside Rear positional)
    pub fn append_authentic_target_ring(
        out: &mut Vec<Self>,
        assets: &TargetRingAssets,
        ring: &TargetRingDraw,
    ) {
        let r = ring.radius.clamp(0.65, 8.0);
        let center = ring.center + Vec3::Y * 0.03;
        let mut fwd = Vec3::new(ring.forward.x, 0.0, ring.forward.z);
        if !fwd.is_finite() || fwd.length_squared() < 1e-6 {
            fwd = Vec3::NEG_Z;
        } else {
            fwd = fwd.normalize();
        }
        let right = fwd.cross(Vec3::Y).normalize();
        let drape_h = (r * 2.2).clamp(3.6, 6.0);

        // Ring outer diameter: slightly widen band (`>= 0.29`) for crisp legibility at 1.0x..1.75x
        // zoom while pinning `uitgl01_o` primary thick band (U~0.49) accurately onto `r`.
        let ring_w = assets.ring_width.max(0.29);
        let r_outer = r / ((1.0 - ring_w) + 0.49 * ring_w).max(0.5);
        let ring_box = Mat4::from_cols(
            (-fwd * (r_outer * 2.0)).extend(0.0), // +X = Rear -> atan2=0 -> V=0/1 (native 90° open rear gap)
            Vec3::new(0.0, drape_h, 0.0).extend(0.0),
            (-right * (r_outer * 2.0)).extend(0.0), // det = (-fwd x Y) . (-right) = +1
            center.extend(1.0),
        );

        // Front spearhead arrow (`uitgl05_o`/`uitgl06_o`): points along -V (-Z in local box -> +fwd).
        let front_size = (r * 0.82).clamp(0.76, 3.10);
        let front_center = center + fwd * (r * 1.02);
        let front_box = Mat4::from_cols(
            (right * front_size).extend(0.0),
            Vec3::new(0.0, drape_h, 0.0).extend(0.0),
            (-fwd * front_size).extend(0.0),
            front_center.extend(1.0),
        );

        // Friendly party ally ring: FFXIV cyan-green closed 360° ring + front arrow ONLY
        // (zero flank chevrons and zero rear positional gap, mapping 360° onto `uitgl01_o`
        // solid mid-band `[0.40..0.60]` via `scale.y = 0.20`).
        if ring.is_friendly {
            let shadow_col = [0.01, 0.10, 0.08, 0.86];
            let core_col = [0.28, 1.38, 1.12, 1.0];
            let closed_ring_uv = DecalUvTransform {
                scale: [1.0, 0.20],
                scroll: [0.0, 0.0],
                rot_rad: 0.0,
            };
            out.push(Self::single_tex_decal(
                0,
                AvfxBlendMode::AlphaBlend,
                ring_box,
                shadow_col,
                true,
                ring_w,
                1.0,
                &assets.ring_shadow_tex,
                false,
                closed_ring_uv,
            ));
            out.push(Self::single_tex_decal(
                0,
                AvfxBlendMode::AlphaBlend,
                front_box,
                shadow_col,
                false,
                0.0,
                1.0,
                &assets.front_arrow_shadow_tex,
                false,
                DecalUvTransform::IDENTITY,
            ));
            out.push(Self::single_tex_decal(
                1,
                AvfxBlendMode::Additive,
                ring_box,
                core_col,
                true,
                ring_w,
                1.0,
                &assets.ring_glow_tex,
                true,
                closed_ring_uv,
            ));
            out.push(Self::single_tex_decal(
                1,
                AvfxBlendMode::Additive,
                front_box,
                core_col,
                false,
                0.0,
                1.0,
                &assets.front_arrow_glow_tex,
                true,
                DecalUvTransform::IDENTITY,
            ));
            return;
        }

        // Flank chevrons (`uitgl10_o`/`uitgl11_o`): centered at V~0.66, pointing along +U (+X in local box).
        let flank_size = (r * 0.72).clamp(0.66, 2.60);
        let flank_uv = DecalUvTransform {
            scale: [1.0, 1.0],
            scroll: [0.0, 0.16],
            rot_rad: 0.0,
        };
        let right_flank_box = Mat4::from_cols(
            (right * flank_size).extend(0.0),
            Vec3::new(0.0, drape_h, 0.0).extend(0.0),
            (-fwd * flank_size).extend(0.0),
            (center + right * (r * 1.04)).extend(1.0),
        );
        let left_flank_box = Mat4::from_cols(
            (-right * flank_size).extend(0.0),
            Vec3::new(0.0, drape_h, 0.0).extend(0.0),
            (fwd * flank_size).extend(0.0),
            (center - right * (r * 1.04)).extend(1.0),
        );

        let pulse = 0.5 + 0.5 * (ring.time_secs * 3.2).sin();
        let lock_boost: f32 = if ring.is_hard_locked { 0.10 } else { 0.0 };
        let boss_boost: f32 = if ring.is_boss { 0.08 } else { 0.0 };

        // Authentic FFXIV combat-state palette:
        // - Out of combat (`!ring.in_combat`): vivid luminous yellow-gold (matching native FFXIV unengaged mob)
        // - In combat (`ring.in_combat`): vivid luminous hostile crimson-red (HDR pre-tonemap glow)
        let (shadow_col, core_col, front_active_col, flank_active_col) = if ring.in_combat {
            (
                [0.10, 0.01, 0.01, (0.86 + 0.06 * lock_boost).min(0.94)],
                [
                    1.48 + lock_boost + 0.10 * pulse,
                    0.26 + 0.05 * boss_boost,
                    0.14,
                    1.0,
                ],
                [1.65, 0.48, 0.24, 1.0],
                [1.55, 1.12, 0.30, 1.0],
            )
        } else {
            (
                [0.12, 0.10, 0.01, (0.84 + 0.06 * lock_boost).min(0.92)],
                [
                    1.45 + lock_boost + 0.10 * pulse,
                    1.34 + 0.06 * pulse,
                    0.30,
                    1.0,
                ],
                [1.62, 1.50, 0.50, 1.0],
                [1.64, 1.56, 0.72, 1.0],
            )
        };
        let front_active = ring.show_positional_sectors && ring.positional == TargetPositional::Front;
        let left_active = ring.show_positional_sectors && ring.positional == TargetPositional::FlankLeft;
        let right_active = ring.show_positional_sectors && ring.positional == TargetPositional::FlankRight;
        let rear_active = ring.show_positional_sectors && ring.positional == TargetPositional::Rear;

        let front_col = if front_active { front_active_col } else { core_col };
        let left_col = if left_active { flank_active_col } else { core_col };
        let right_col = if right_active { flank_active_col } else { core_col };

        // 1. AlphaBlend Shadow Underlays (rendered first)
        out.push(Self::single_tex_decal(
            0,
            AvfxBlendMode::AlphaBlend,
            ring_box,
            shadow_col,
            true,
            ring_w,
            1.0,
            &assets.ring_shadow_tex,
            false,
            DecalUvTransform::IDENTITY,
        ));
        out.push(Self::single_tex_decal(
            0,
            AvfxBlendMode::AlphaBlend,
            front_box,
            shadow_col,
            false,
            0.0,
            1.0,
            &assets.front_arrow_shadow_tex,
            false,
            DecalUvTransform::IDENTITY,
        ));
        out.push(Self::single_tex_decal(
            0,
            AvfxBlendMode::AlphaBlend,
            left_flank_box,
            shadow_col,
            false,
            0.0,
            1.0,
            &assets.flank_arrow_shadow_tex,
            false,
            flank_uv,
        ));
        out.push(Self::single_tex_decal(
            0,
            AvfxBlendMode::AlphaBlend,
            right_flank_box,
            shadow_col,
            false,
            0.0,
            1.0,
            &assets.flank_arrow_shadow_tex,
            false,
            flank_uv,
        ));

        // 2. Additive Luminous Core Layers (authentic FFXIV double ring + front arrow + ±90° flanks)
        out.push(Self::single_tex_decal(
            1,
            AvfxBlendMode::Additive,
            ring_box,
            core_col,
            true,
            ring_w,
            1.0,
            &assets.ring_glow_tex,
            true,
            DecalUvTransform::IDENTITY,
        ));
        out.push(Self::single_tex_decal(
            1,
            AvfxBlendMode::Additive,
            front_box,
            front_col,
            false,
            0.0,
            1.0,
            &assets.front_arrow_glow_tex,
            true,
            DecalUvTransform::IDENTITY,
        ));
        out.push(Self::single_tex_decal(
            1,
            AvfxBlendMode::Additive,
            left_flank_box,
            left_col,
            false,
            0.0,
            1.0,
            &assets.flank_arrow_glow_tex,
            false,
            flank_uv,
        ));
        out.push(Self::single_tex_decal(
            1,
            AvfxBlendMode::Additive,
            right_flank_box,
            right_col,
            false,
            0.0,
            1.0,
            &assets.flank_arrow_glow_tex,
            false,
            flank_uv,
        ));

        // 3. Optional Rear Positional Guide Arc (ONLY when standing in Rear 90°; stays cleanly OPEN otherwise!)
        //    Rotates +X to +138° (Rear-Right boundary) and sweeps 84° (ring_fan = 84/360 = 0.2333)
        //    sampling the solid luminous mid-band [0.38..0.61] of the same authentic `uitgl01_o.atex`.
        if rear_active {
            let start_ang = 42.0f32.to_radians();
            let (sa, ca) = start_ang.sin_cos();
            let rear_x = (-fwd * ca + right * sa).normalize();
            let rear_z = (-right * ca - fwd * sa).normalize();
            let rear_box = Mat4::from_cols(
                (rear_x * (r_outer * 2.0)).extend(0.0),
                Vec3::new(0.0, drape_h, 0.0).extend(0.0),
                (rear_z * (r_outer * 2.0)).extend(0.0),
                center.extend(1.0),
            );
            let rear_uv = DecalUvTransform {
                scale: [1.0, 1.0],
                scroll: [0.0, 0.38],
                rot_rad: 0.0,
            };
            let rear_col = [0.36, 1.38, 0.96, 0.88 + 0.12 * pulse];
            out.push(Self::single_tex_decal(
                1,
                AvfxBlendMode::Additive,
                rear_box,
                rear_col,
                true,
                ring_w,
                84.0 / 360.0,
                &assets.ring_glow_tex,
                true,
                rear_uv,
            ));
        }
    }
}

#[derive(Clone, Default)]
pub struct AvfxFrameSubmission {
    pub enabled: bool,
    pub depth_occlusion: bool,
    pub decal_debug: bool,
    pub view_proj: Mat4,
    /// Exact paired camera-relative ray & Reverse-Z linear-depth basis for Pass A deferred decals.
    pub ray_basis: Option<CameraRayBasis>,
    pub player_pos: [f32; 3],
    /// Live player torso bone world position (tracks Kaeshi/Midare lunges for character-free decals).
    pub player_torso_pos: [f32; 3],
    /// Optional locked-on enemy capsule `[x, y, z, radius]` to prevent decals bleeding onto targets.
    pub target_capsule: Option<[f32; 4]>,
    /// Optional oriented capsule exclusion for the active target (covers mounted steed length!).
    pub target_exclusion: Option<EnemyExclusionVolume>,
    pub depth_bias: f32,
    pub frame_index: u64,
    /// Nontransparent geometry rejected by CPU batching before GPU upload.
    pub rejected_vertices: usize,
    pub vertices: Vec<AvfxVertex>,
    pub batches: Vec<AvfxDrawBatch>,
    pub decals: Vec<AvfxDecalDraw>,
    /// Newly needed decoded textures (only populated for paths not yet on GPU).
    pub pending_textures: Vec<Arc<DecodedAvfxTexture>>,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct AvfxRenderStats {
    pub last_draw_calls: u32,
    pub last_decal_draws: u32,
    pub last_vertex_count: u32,
    pub vb_overflow_count: u64,
    pub tex_cache: TexCacheStats,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AvfxConstants {
    view_proj: [[f32; 4]; 4],
    /// xy = inv_rt_size, z = depth_bias, w = occlusion_enabled
    params: [f32; 4],
    /// x = tex1_mode (0..5), y = c2a_1, z = tex2_mode (0..5), w = c2a_2
    mat_flags: [f32; 4],
    /// x = tex3_mode (0..5), y = c2a_3, z = tc2_ch_mode, w = tc3_ch_mode
    mat_flags2: [f32; 4],
    /// x = tex4_mode (0..5), y = c2a_4, z = tc4_ch_mode, w = td_mode (0..5)
    mat_flags3: [f32; 4],
    /// x = td_power, y = td_mask (bitmask 0..15), z = soft_fade_m, w = near_plane
    mat_flags4: [f32; 4],
    /// xy = 1 / max(|uv1_scl|, 1), zw = 1 / max(|uv2_scl|, 1) for unit-space TD distortion
    td_scale_inv: [f32; 4],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AvfxDecalCB {
    /// Inverse of camera-relative decal box (`Translate(-cam_pos) * box_world`, inverted in f64).
    inv_box_rel: [[f32; 4]; 4],
    /// 3D bounding-box MVP (`view_proj * box_raster` with guaranteed positive `view*box` det)
    /// for tight back-face-only unit-cube rasterization (cuts pixel overdraw 3x-5x vs 2D AABB quad).
    box_mvp: [[f32; 4]; 4],
    /// Camera world forward basis vector (`xyz`), `w = 0`.
    cam_fwd: [f32; 4],
    /// Camera world right vector scaled by `tan(fov_x / 2)` (`xyz`), `w = 0`.
    cam_right_tan: [f32; 4],
    /// Camera world up vector scaled by `tan(fov_y / 2)` (`xyz`), `w = 0`.
    cam_up_tan: [f32; 4],
    /// `[p23, 0.0, -p22, infinite_flag]` so `viewZ = depth_params.x / (sceneDepth + depth_params.z)`.
    depth_params: [f32; 4],
    /// xy = inv_rt_size
    params: [f32; 4],
    /// Camera-relative player feet position (`xyz`), `w = 1.0` when character capsule exclusion active.
    player_root_rel: [f32; 4],
    /// Camera-relative live player torso bone position (`xyz`), `w = 0`.
    player_torso_rel: [f32; 4],
    /// Camera-relative locked/casting enemy feet position (`xyz`), `w = lateral capsule_radius` (`0` if none).
    target_rel: [f32; 4],
    /// Oriented capsule exclusion forward axis (`xyz`, normalized horizontal) + `w = half_length` (`0` = cylinder).
    enemy_excl_axis: [f32; 4],
    /// `[height_max, fwd_shift, ground_band_base_h, ground_y_rel]` for mount OBB + slope-adaptive height band.
    enemy_excl_bounds: [f32; 4],
    color: [f32; 4],
    /// x = is_ring (0/1), y = ring_width, z = ring_fan, w = decal_debug (0/1)
    decal_params: [f32; 4],
    mat_flags: [f32; 4],
    mat_flags2: [f32; 4],
    mat_flags3: [f32; 4],
    mat_flags4: [f32; 4],
    /// `[scl_x, scl_y, scr_x, scr_y]` for TC1, TC2, TC3, TC4, TD
    uv_ss: [[f32; 4]; 5],
    /// `[cos_r, sin_r, 0, 0]` for TC1, TC2, TC3, TC4, TD (packed: [cos0, sin0, cos1, sin1], ...)
    uv_rot01: [f32; 4],
    uv_rot23: [f32; 4],
    uv_rot4: [f32; 4],
}

const _: () = assert!(mem::size_of::<AvfxDecalCB>() <= DECAL_CB_STRIDE);

struct PendingFrameSlot {
    dirty: bool,
    sub: AvfxFrameSubmission,
}

static PENDING_FRAME: Mutex<PendingFrameSlot> = Mutex::new(PendingFrameSlot {
    dirty: false,
    sub: AvfxFrameSubmission {
        enabled: false,
        depth_occlusion: true,
        decal_debug: false,
        view_proj: Mat4::IDENTITY,
        ray_basis: None,
        player_pos: [0.0; 3],
        player_torso_pos: [0.0; 3],
        target_capsule: None,
        target_exclusion: None,
        depth_bias: 0.00002,
        frame_index: 0,
        rejected_vertices: 0,
        vertices: Vec::new(),
        batches: Vec::new(),
        decals: Vec::new(),
        pending_textures: Vec::new(),
    },
});

static LAST_STATS: Mutex<AvfxRenderStats> = Mutex::new(AvfxRenderStats {
    last_draw_calls: 0,
    last_decal_draws: 0,
    last_vertex_count: 0,
    vb_overflow_count: 0,
    tex_cache: TexCacheStats {
        cached_textures: 0,
        total_uploads: 0,
        total_evictions: 0,
        pending_retire_buffers: 0,
    },
});

pub fn set_frame_submission(mut sub: AvfxFrameSubmission) {
    if !sub.enabled || (sub.batches.is_empty() && sub.decals.is_empty()) {
        if let Some(mut st) = LAST_STATS.try_lock() {
            st.last_draw_calls = 0;
            st.last_decal_draws = 0;
            st.last_vertex_count = 0;
        }
    }
    let mut g = PENDING_FRAME.lock();
    // Preserve any unconsumed one-time texture uploads if a frame was skipped before swap.
    if !g.sub.pending_textures.is_empty() {
        let mut carried = std::mem::take(&mut g.sub.pending_textures);
        carried.append(&mut sub.pending_textures);
        sub.pending_textures = carried;
    }
    std::mem::swap(&mut g.sub, &mut sub);
    g.dirty = true;
}

pub fn has_pending_work() -> bool {
    match PENDING_FRAME.try_lock() {
        Some(g) => {
            g.sub.enabled
                && (!g.sub.batches.is_empty()
                    || !g.sub.decals.is_empty()
                    || !g.sub.pending_textures.is_empty())
        }
        None => true,
    }
}

pub fn last_render_stats() -> AvfxRenderStats {
    *LAST_STATS.lock()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum GeomShaderTier {
    /// Zero bound textures (glow orbs, untextured sparks): ~12 GPU instructions, zero tex fetches!
    Untex,
    /// Single `TC1` texture with `tc1_flags == 0` (no c2a/skip flags): direct `input.col * t1`!
    Fast1Plain,
    /// Single `TC1` texture with `tc1_flags != 0` (`c2a1`/`skipRgb1`/`skipA1`).
    Fast1,
    /// Single `TC1` + active `TD` distortion (`TC2..TC4` unbound): 2 direct fetches, 0 `apply_channel`!
    Fast1Td,
    /// Dual `TC1 + TC2` textures, zero active `TC3/TC4/TD`: 2 direct fetches, 1 `apply_channel`!
    Fast2,
    /// Dual `TC1 + TC2` + active `TD` distorting `TC1` only (`(mask & 3) == 1`):
    /// zero-branch `tc1_flags == 0 && !c2a2 && tc2_ch_mode == 0` (`col = input.col * t1; col *= t2`).
    Fast2TdTc1PlainMul,
    /// Dual `TC1 + TC2` + active `TD` distorting `TC1` only (`(mask & 3) == 1`):
    /// alpha-mask `TC2` (`(tc1_flags & 6) == 0 && tc2_ch_mode == 20`), skipping `apply_channel`.
    Fast2TdTc1Mask,
    /// Dual `TC1 + TC2` + active `TD` distorting `TC1` only (`(mask & 3) == 1`): generic flags.
    Fast2TdTc1Only,
    /// Dual `TC1 + TC2` + active `TD` distorting `TC2` only (`(mask & 3) == 2`):
    /// zero-branch `tc1_flags == 0 && !c2a2 && tc2_ch_mode == 0`.
    Fast2TdTc2PlainMul,
    /// Dual `TC1 + TC2` + active `TD` distorting `TC2` only (`(mask & 3) == 2`): generic flags.
    Fast2TdTc2Only,
    /// Dual `TC1 + TC2` + active `TD` distorting both `TC1` and `TC2` (`(mask & 3) == 3`):
    /// zero-branch `tc1_flags == 0 && !c2a2 && tc2_ch_mode == 0`.
    Fast2TdPlainMul,
    /// Dual `TC1 + TC2` + active `TD` distorting both `TC1` and `TC2` (`(mask & 3) == 3`): generic flags.
    Fast2Td,
    /// Full `TC1..TC4 + TD` multi-layer distortion shader.
    Uber,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ResolvedMaterialSlots {
    pub slot1: u32,
    pub mode1: f32,
    pub slot2: u32,
    pub mode2: f32,
    pub slot3: u32,
    pub mode3: f32,
    pub slot4: u32,
    pub mode4: f32,
    pub slot_td: u32,
    pub mode_td: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum MaterialSlotResolution {
    Ready(ResolvedMaterialSlots),
    /// One or more declared texture paths (`Some(path)`) were not resident in GPU SRV cache.
    /// Callers MUST skip drawing the batch/decal instead of falling back to `Untex` solid blocks
    /// or stripping `TC2..TC4` / `TD` alpha/distortion masks.
    MissingTextures(Vec<String>),
}

pub(crate) fn resolve_material_slots<F>(
    tex1_path: &Option<String>,
    uv1_mode: UvAddressMode,
    tex2_path: &Option<String>,
    uv2_mode: UvAddressMode,
    tex3_path: &Option<String>,
    uv3_mode: UvAddressMode,
    tex4_path: &Option<String>,
    uv4_mode: UvAddressMode,
    td_path: &Option<String>,
    td_mode: UvAddressMode,
    mut lookup: F,
) -> MaterialSlotResolution
where
    F: FnMut(&str) -> Option<u32>,
{
    let mut missing = Vec::new();
    let mut resolve_one = |p: &Option<String>, mode: UvAddressMode| -> (u32, f32) {
        match p.as_deref() {
            None => (WHITE_SRV_SLOT, 0.0f32),
            Some(path) => match lookup(path) {
                Some(sl) => (sl, mode.shader_code()),
                None => {
                    if !missing.iter().any(|m: &String| m == path) {
                        missing.push(path.to_string());
                    }
                    (WHITE_SRV_SLOT, 0.0f32)
                }
            },
        }
    };
    let (slot1, mode1) = resolve_one(tex1_path, uv1_mode);
    let (slot2, mode2) = resolve_one(tex2_path, uv2_mode);
    let (slot3, mode3) = resolve_one(tex3_path, uv3_mode);
    let (slot4, mode4) = resolve_one(tex4_path, uv4_mode);
    let (slot_td, mode_td) = resolve_one(td_path, td_mode);
    if !missing.is_empty() {
        MaterialSlotResolution::MissingTextures(missing)
    } else {
        MaterialSlotResolution::Ready(ResolvedMaterialSlots {
            slot1,
            mode1,
            slot2,
            mode2,
            slot3,
            mode3,
            slot4,
            mode4,
            slot_td,
            mode_td,
        })
    }
}

pub(crate) fn select_geom_shader_tier(
    slots: &ResolvedMaterialSlots,
    td_power: f32,
    td_affect_mask: u8,
) -> GeomShaderTier {
    let has1 = slots.mode1 > 0.5;
    let has2 = slots.mode2 > 0.5;
    let has3 = slots.mode3 > 0.5;
    let has4 = slots.mode4 > 0.5;
    let td_active = slots.mode_td > 0.5 && td_power.abs() > 1e-4;
    if !has1 && !has2 && !has3 && !has4 {
        GeomShaderTier::Untex
    } else if has1 && !has2 && !has3 && !has4 {
        if td_active && (td_affect_mask & 1) != 0 {
            GeomShaderTier::Fast1Td
        } else {
            GeomShaderTier::Fast1
        }
    } else if has1 && has2 && !has3 && !has4 {
        if td_active {
            match td_affect_mask & 3 {
                1 => GeomShaderTier::Fast2TdTc1Only,
                2 => GeomShaderTier::Fast2TdTc2Only,
                3 => GeomShaderTier::Fast2Td,
                _ => GeomShaderTier::Fast2,
            }
        } else {
            GeomShaderTier::Fast2
        }
    } else {
        GeomShaderTier::Uber
    }
}

#[inline]
pub(crate) fn specialize_geom_shader_tier(
    tier: GeomShaderTier,
    tc1_flags: u8,
    color_to_alpha_2: bool,
    tc2_ch_mode: u8,
) -> GeomShaderTier {
    match tier {
        GeomShaderTier::Fast1 if tc1_flags == 0 => GeomShaderTier::Fast1Plain,
        GeomShaderTier::Fast2TdTc1Only
            if tc1_flags == 0 && !color_to_alpha_2 && tc2_ch_mode == 0 =>
        {
            GeomShaderTier::Fast2TdTc1PlainMul
        }
        GeomShaderTier::Fast2TdTc1Only if (tc1_flags & 6) == 0 && tc2_ch_mode == 20 => {
            GeomShaderTier::Fast2TdTc1Mask
        }
        GeomShaderTier::Fast2TdTc2Only
            if tc1_flags == 0 && !color_to_alpha_2 && tc2_ch_mode == 0 =>
        {
            GeomShaderTier::Fast2TdTc2PlainMul
        }
        GeomShaderTier::Fast2Td if tc1_flags == 0 && !color_to_alpha_2 && tc2_ch_mode == 0 => {
            GeomShaderTier::Fast2TdPlainMul
        }
        _ => tier,
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn resolve_geom_batch_routing_with_td<F>(
    tex1_path: &Option<String>,
    uv1_mode: UvAddressMode,
    tex2_path: &Option<String>,
    uv2_mode: UvAddressMode,
    tex3_path: &Option<String>,
    uv3_mode: UvAddressMode,
    tex4_path: &Option<String>,
    uv4_mode: UvAddressMode,
    td_path: &Option<String>,
    td_mode: UvAddressMode,
    td_power: f32,
    td_affect_mask: u8,
    lookup: F,
) -> Result<(ResolvedMaterialSlots, GeomShaderTier), Vec<String>>
where
    F: FnMut(&str) -> Option<u32>,
{
    match resolve_material_slots(
        tex1_path, uv1_mode, tex2_path, uv2_mode, tex3_path, uv3_mode, tex4_path, uv4_mode,
        td_path, td_mode, lookup,
    ) {
        MaterialSlotResolution::MissingTextures(missing) => Err(missing),
        MaterialSlotResolution::Ready(slots) => {
            let tier = select_geom_shader_tier(&slots, td_power, td_affect_mask);
            Ok((slots, tier))
        }
    }
}

#[cfg(test)]
pub(crate) fn resolve_geom_batch_routing<F>(
    tex1_path: &Option<String>,
    uv1_mode: UvAddressMode,
    tex2_path: &Option<String>,
    uv2_mode: UvAddressMode,
    tex3_path: &Option<String>,
    uv3_mode: UvAddressMode,
    tex4_path: &Option<String>,
    uv4_mode: UvAddressMode,
    td_path: &Option<String>,
    td_mode: UvAddressMode,
    lookup: F,
) -> Result<(ResolvedMaterialSlots, GeomShaderTier), Vec<String>>
where
    F: FnMut(&str) -> Option<u32>,
{
    resolve_geom_batch_routing_with_td(
        tex1_path,
        uv1_mode,
        tex2_path,
        uv2_mode,
        tex3_path,
        uv3_mode,
        tex4_path,
        uv4_mode,
        td_path,
        td_mode,
        1.0,
        0x0F,
        lookup,
    )
}

#[derive(Default)]
pub(crate) struct TexCacheFeedback {
    pub reset_all: bool,
    pub invalidated: Vec<String>,
    pub urgent_reupload: Vec<String>,
}

struct TexCacheFeedbackQueue {
    reset_all: bool,
    invalidated: HashSet<String>,
    urgent_reupload: HashSet<String>,
}

const MAX_FEEDBACK_PATHS: usize = 2048;

static HAS_TEX_CACHE_FEEDBACK: AtomicBool = AtomicBool::new(false);
static TEX_CACHE_FEEDBACK: Mutex<Option<TexCacheFeedbackQueue>> = Mutex::new(None);

fn record_tex_cache_reset() {
    let mut g = TEX_CACHE_FEEDBACK.lock();
    let q = g.get_or_insert_with(|| TexCacheFeedbackQueue {
        reset_all: false,
        invalidated: HashSet::new(),
        urgent_reupload: HashSet::new(),
    });
    q.reset_all = true;
    HAS_TEX_CACHE_FEEDBACK.store(true, Ordering::Release);
}

fn record_invalidated_tex_path(path: String) {
    let mut g = TEX_CACHE_FEEDBACK.lock();
    let q = g.get_or_insert_with(|| TexCacheFeedbackQueue {
        reset_all: false,
        invalidated: HashSet::new(),
        urgent_reupload: HashSet::new(),
    });
    if q.invalidated.len() < MAX_FEEDBACK_PATHS {
        q.invalidated.insert(path);
        HAS_TEX_CACHE_FEEDBACK.store(true, Ordering::Release);
    }
}

fn record_urgent_reupload_paths(paths: Vec<String>) {
    if paths.is_empty() {
        return;
    }
    let mut g = TEX_CACHE_FEEDBACK.lock();
    let q = g.get_or_insert_with(|| TexCacheFeedbackQueue {
        reset_all: false,
        invalidated: HashSet::new(),
        urgent_reupload: HashSet::new(),
    });
    for p in paths {
        if q.urgent_reupload.len() < MAX_FEEDBACK_PATHS {
            q.urgent_reupload.insert(p);
        }
    }
    HAS_TEX_CACHE_FEEDBACK.store(true, Ordering::Release);
}

pub(crate) fn drain_tex_cache_feedback() -> TexCacheFeedback {
    if !HAS_TEX_CACHE_FEEDBACK.load(Ordering::Acquire) {
        return TexCacheFeedback::default();
    }
    let Some(mut g) = TEX_CACHE_FEEDBACK.try_lock() else {
        return TexCacheFeedback::default();
    };
    HAS_TEX_CACHE_FEEDBACK.store(false, Ordering::Release);
    let Some(q) = g.as_mut() else {
        return TexCacheFeedback::default();
    };
    let reset_all = std::mem::take(&mut q.reset_all);
    let invalidated = q.invalidated.drain().collect();
    let urgent_reupload = q.urgent_reupload.drain().collect();
    TexCacheFeedback {
        reset_all,
        invalidated,
        urgent_reupload,
    }
}

struct GpuAvfxRenderer {
    device_raw: usize,
    rtv_format: DXGI_FORMAT,
    srv_heap: ID3D12DescriptorHeap,
    sampler_heap: ID3D12DescriptorHeap,
    sampler_inc_size: u32,
    root_signature: ID3D12RootSignature,
    psos: HashMap<(AvfxBlendMode, GeomShaderTier), ID3D12PipelineState>,
    decal_root_sig: ID3D12RootSignature,
    /// Keyed by `(blend_mode, is_fast1)` so 1-texture decals (e.g. Shoha's 10 cracks) run the lean shader.
    decal_psos: HashMap<(AvfxBlendMode, bool), ID3D12PipelineState>,
    vb_slots: [ID3D12Resource; NUM_RING_SLOTS],
    vb_ptrs: [*mut AvfxVertex; NUM_RING_SLOTS],
    decal_cb_slots: [ID3D12Resource; NUM_RING_SLOTS],
    decal_cb_ptrs: [*mut u8; NUM_RING_SLOTS],
    tex_cache: GpuAvfxTexCache,
    bound_depth_raw: usize,
    bound_depth_fmt: DXGI_FORMAT,
    /// Double-buffered render-thread snapshot swapped with `PENDING_FRAME` (zero per-frame `Vec::clone`).
    cached_sub: AvfxFrameSubmission,
    vb_overflow_count: u64,
    decal_diag_frames: u64,
}

unsafe impl Send for GpuAvfxRenderer {}

static AVFX_RENDERER: Mutex<Option<GpuAvfxRenderer>> = Mutex::new(None);

pub fn reset_renderer() {
    *AVFX_RENDERER.lock() = None;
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
        D3DCOMPILE_OPTIMIZATION_LEVEL3,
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
        return Err(format!("AVFX D3DCompile failed ({e:?}): {msg}"));
    }
    shader.ok_or_else(|| "AVFX D3DCompile returned null blob".to_string())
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
        .map_err(|e| format!("AVFX CreateCommittedResource(upload) failed: {e:?}"))?;
    res.ok_or_else(|| "AVFX CreateCommittedResource(upload) returned None".to_string())
}

fn blend_desc_for_mode(mode: AvfxBlendMode) -> D3D12_RENDER_TARGET_BLEND_DESC {
    match mode {
        AvfxBlendMode::AlphaBlend => D3D12_RENDER_TARGET_BLEND_DESC {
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
        AvfxBlendMode::Additive => D3D12_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            LogicOpEnable: false.into(),
            SrcBlend: D3D12_BLEND_SRC_ALPHA,
            DestBlend: D3D12_BLEND_ONE,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ZERO,
            DestBlendAlpha: D3D12_BLEND_ONE,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            LogicOp: Default::default(),
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
        },
        AvfxBlendMode::Screen => D3D12_RENDER_TARGET_BLEND_DESC {
            // True premultiplied Screen: PS outputs `(saturate(rgb)*a, a)`, so transparent
            // corners `(a=0)` produce `(0,0,0)` -> `0 + Dest*(1-0) = Dest` (ZERO black boxes!).
            BlendEnable: true.into(),
            LogicOpEnable: false.into(),
            SrcBlend: D3D12_BLEND_ONE,
            DestBlend: D3D12_BLEND_INV_SRC_COLOR,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ZERO,
            DestBlendAlpha: D3D12_BLEND_ONE,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            LogicOp: Default::default(),
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
        },
        AvfxBlendMode::Multiply => D3D12_RENDER_TARGET_BLEND_DESC {
            // True hardware Multiply (`RMT=1`): PS outputs `lerp(1.0, saturate(rgb), a)` so
            // transparent pixels (`a=0`) output `1.0` -> `Dest * 1.0 = Dest` (ZERO gray boxes!),
            // while dark/colored contrast layers cleanly tint & darken the background!
            BlendEnable: true.into(),
            LogicOpEnable: false.into(),
            SrcBlend: D3D12_BLEND_DEST_COLOR,
            DestBlend: D3D12_BLEND_ZERO,
            BlendOp: D3D12_BLEND_OP_ADD,
            SrcBlendAlpha: D3D12_BLEND_ZERO,
            DestBlendAlpha: D3D12_BLEND_ONE,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            LogicOp: Default::default(),
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
        },
        AvfxBlendMode::Subtract => D3D12_RENDER_TARGET_BLEND_DESC {
            BlendEnable: true.into(),
            LogicOpEnable: false.into(),
            SrcBlend: D3D12_BLEND_SRC_ALPHA,
            DestBlend: D3D12_BLEND_ONE,
            BlendOp: D3D12_BLEND_OP_REV_SUBTRACT,
            SrcBlendAlpha: D3D12_BLEND_ZERO,
            DestBlendAlpha: D3D12_BLEND_ONE,
            BlendOpAlpha: D3D12_BLEND_OP_ADD,
            LogicOp: Default::default(),
            RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
        },
    }
}

fn static_sampler_descs() -> [D3D12_STATIC_SAMPLER_DESC; 2] {
    let make = |reg: u32, filter, u, v, max_lod| D3D12_STATIC_SAMPLER_DESC {
        Filter: filter,
        AddressU: u,
        AddressV: v,
        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        MipLODBias: 0.0,
        MaxAnisotropy: 1,
        ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
        BorderColor: D3D12_STATIC_BORDER_COLOR_TRANSPARENT_BLACK,
        MinLOD: 0.0,
        MaxLOD: max_lod,
        ShaderRegister: reg,
        RegisterSpace: 0,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
    };
    let cl = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
    [
        // s0: Point Clamp for Reverse-Z depth buffer
        make(0, D3D12_FILTER_MIN_MAG_MIP_POINT, cl, cl, 0.0),
        // s1: Linear Clamp for TargetRing radial supersampling & Omen masks
        make(1, D3D12_FILTER_MIN_MAG_MIP_LINEAR, cl, cl, f32::MAX),
    ]
}

fn linear_sampler_heap_descs() -> [D3D12_SAMPLER_DESC; 9] {
    let make = |u, v| D3D12_SAMPLER_DESC {
        Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: u,
        AddressV: v,
        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        MipLODBias: 0.0,
        MaxAnisotropy: 1,
        ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
        BorderColor: [0.0; 4],
        MinLOD: 0.0,
        MaxLOD: f32::MAX,
    };
    let cl = D3D12_TEXTURE_ADDRESS_MODE_CLAMP;
    let wr = D3D12_TEXTURE_ADDRESS_MODE_WRAP;
    let mr = D3D12_TEXTURE_ADDRESS_MODE_MIRROR;
    // Exact 0..9 order matching `UvAddressMode::sampler_slot()`
    [
        make(cl, cl), // 0: Clamp
        make(wr, wr), // 1: Wrap
        make(mr, mr), // 2: Mirror
        make(wr, cl), // 3: WrapUClampV
        make(cl, wr), // 4: ClampUWrapV
        make(wr, mr), // 5: WrapUMirrorV
        make(mr, wr), // 6: MirrorUWrapV
        make(cl, mr), // 7: ClampUMirrorV
        make(mr, cl), // 8: MirrorUClampV
    ]
}

fn srv_range(base_reg: u32) -> D3D12_DESCRIPTOR_RANGE {
    D3D12_DESCRIPTOR_RANGE {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
        NumDescriptors: 1,
        BaseShaderRegister: base_reg,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: 0,
    }
}

fn sampler_range(base_reg: u32) -> D3D12_DESCRIPTOR_RANGE {
    D3D12_DESCRIPTOR_RANGE {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER,
        NumDescriptors: 1,
        BaseShaderRegister: base_reg,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: 0,
    }
}

fn descriptor_table_param(range: *const D3D12_DESCRIPTOR_RANGE) -> D3D12_ROOT_PARAMETER {
    D3D12_ROOT_PARAMETER {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                NumDescriptorRanges: 1,
                pDescriptorRanges: range,
            },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_PIXEL,
    }
}

/// Common HLSL helper snippet shared by geometry & decal pixel shaders for TC1..TC4 + TD distortion.
pub(crate) const HLSL_COMMON_SAMPLERS: &str = include_str!("shaders/common_samplers.hlsl");

const GEOM_VS_SRC: &str = include_str!("shaders/geom_vs.hlsl");

const DECAL_VS_SRC: &str = include_str!("shaders/decal_vs.hlsl");

/// Lossless blend-aware early-discard condition + final output expression for each FFXIV blend mode.
/// Discarding zero-contribution pixels (`< 1/255`) BEFORE the 29.5 MB depth read & ROP blend cuts
/// VRAM depth bandwidth and framebuffer RMW overdraw by 60%–85% with ZERO visual difference!
fn blend_early_discard_and_output(mode: AvfxBlendMode) -> (&'static str, &'static str) {
    match mode {
        AvfxBlendMode::AlphaBlend => (
            "if (!(all(col == col)) || any(abs(col) > 65000.0f) || col.a <= 0.004f) { discard; }",
            "if (!(all(col == col)) || any(abs(col) > 65000.0f)) { discard; } return float4(clamp(col.rgb, 0.0f, 60000.0f), saturate(col.a));",
        ),
        AvfxBlendMode::Additive | AvfxBlendMode::Subtract => (
            "if (!(all(col == col)) || any(abs(col) > 65000.0f) || col.a <= 0.004f || max(col.r, max(col.g, col.b)) * saturate(col.a) <= 0.004f) { discard; }",
            "if (!(all(col == col)) || any(abs(col) > 65000.0f)) { discard; } return float4(clamp(col.rgb, 0.0f, 60000.0f), saturate(col.a));",
        ),
        AvfxBlendMode::Screen => (
            "if (!(all(col == col)) || any(abs(col) > 65000.0f) || col.a <= 0.004f || max(col.r, max(col.g, col.b)) * saturate(col.a) <= 0.004f) { discard; }",
            "if (!(all(col == col)) || any(abs(col) > 65000.0f)) { discard; } float3 pm = saturate(col.rgb) * saturate(col.a); float st = max(pm.r, max(pm.g, pm.b)); return float4(pm, st);",
        ),
        AvfxBlendMode::Multiply => (
            "if (!(all(col == col)) || any(abs(col) > 65000.0f) || col.a <= 0.004f || (1.0f - min(saturate(col.r), min(saturate(col.g), saturate(col.b)))) * saturate(col.a) <= 0.004f) { discard; }",
            "if (!(all(col == col)) || any(abs(col) > 65000.0f)) { return float4(1.0f, 1.0f, 1.0f, 1.0f); } float3 m = lerp(float3(1.0f, 1.0f, 1.0f), saturate(col.rgb), saturate(col.a)); return float4(m, 1.0f);",
        ),
    }
}

fn geom_output_expr(mode: AvfxBlendMode) -> &'static str {
    match mode {
        AvfxBlendMode::AlphaBlend | AvfxBlendMode::Additive | AvfxBlendMode::Subtract => {
            "return float4(clamp(col.rgb, 0.0f, 60000.0f), saturate(col.a));"
        }
        AvfxBlendMode::Screen => {
            "float3 pm = saturate(col.rgb) * saturate(col.a); float st = max(pm.r, max(pm.g, pm.b)); return float4(pm, st);"
        }
        AvfxBlendMode::Multiply => {
            "float3 m = lerp(float3(1.0f, 1.0f, 1.0f), saturate(col.rgb), saturate(col.a)); return float4(m, 1.0f);"
        }
    }
}

fn fast2_td_tc1_mat_stage(variant: u8) -> &'static str {
    match variant {
        1 => r#"
    float4 col = input.col * t1;
    col *= t2;"#,
        2 => r#"
    float t2a = t2.a;
    [branch] if (gMatFlags.w > 0.5f) {
        t2a = saturate(max(t2.r, max(t2.g, t2.b)));
    }
    [branch] if (gMatFlags.y > 0.5f) {
        t1.a = saturate(max(t1.r, max(t1.g, t1.b)));
    }
    float4 col = input.col * t1;
    col.a *= t2a;"#,
        _ => r#"
    [branch] if (gMatFlags.w > 0.5f) {
        t2.a = saturate(max(t2.r, max(t2.g, t2.b)));
    }
    float4 col = input.col;
    int f1 = (int)(gMatFlags.y + 0.5f);
    [branch] if (f1 != 0) {
        [branch] if ((f1 & 1) != 0) {
            t1.a = saturate(max(t1.r, max(t1.g, t1.b)));
        }
        if ((f1 & 2) == 0) { col.rgb *= t1.rgb; }
        if ((f1 & 4) == 0) { col.a *= t1.a; }
    } else {
        col *= t1;
    }
    apply_channel(col, t2, gMatFlags2.z);"#,
    }
}

fn fast2_td_tc2_stage(mode: AvfxBlendMode, plain_mul: bool) -> &'static str {
    match (mode, plain_mul) {
        (AvfxBlendMode::Additive | AvfxBlendMode::Subtract | AvfxBlendMode::Screen, true) => r#"
    float4 col = input.col * t1;
    if (col.a <= 0.004f || (all(col.rgb >= 0.0f) && max(col.r, max(col.g, col.b)) * saturate(col.a) <= 0.004f)) {
        discard;
    }
    float4 t2 = gTex2.Sample(gSamp2, uv2);
    col *= t2;"#,
        (AvfxBlendMode::AlphaBlend | AvfxBlendMode::Multiply, true) => r#"
    float4 t2 = gTex2.Sample(gSamp2, uv2);
    float4 col = input.col * t1;
    col *= t2;"#,
        (AvfxBlendMode::Additive | AvfxBlendMode::Subtract | AvfxBlendMode::Screen, false) => r#"
    float4 col = input.col;
    int f1 = (int)(gMatFlags.y + 0.5f);
    [branch] if (f1 != 0) {
        [branch] if ((f1 & 1) != 0) {
            t1.a = saturate(max(t1.r, max(t1.g, t1.b)));
        }
        if ((f1 & 2) == 0) { col.rgb *= t1.rgb; }
        if ((f1 & 4) == 0) { col.a *= t1.a; }
    } else {
        col *= t1;
    }
    int m2 = (int)(gMatFlags2.z + 0.5f);
    int c2 = m2 >> 2;
    int a2 = m2 & 3;
    if (a2 != 1 && (col.a <= 0.004f || (c2 != 1 && c2 != 3 && all(col.rgb >= 0.0f) && max(col.r, max(col.g, col.b)) * saturate(col.a) <= 0.004f))) {
        discard;
    }
    float4 t2 = gTex2.Sample(gSamp2, uv2);
    [branch] if (gMatFlags.w > 0.5f) {
        t2.a = saturate(max(t2.r, max(t2.g, t2.b)));
    }
    apply_channel_decoded(col, t2, c2, a2);"#,
        (AvfxBlendMode::AlphaBlend | AvfxBlendMode::Multiply, false) => r#"
    float4 t2 = gTex2.Sample(gSamp2, uv2);
    float4 col = input.col;
    int f1 = (int)(gMatFlags.y + 0.5f);
    [branch] if (f1 != 0) {
        [branch] if ((f1 & 1) != 0) {
            t1.a = saturate(max(t1.r, max(t1.g, t1.b)));
        }
        if ((f1 & 2) == 0) { col.rgb *= t1.rgb; }
        if ((f1 & 4) == 0) { col.a *= t1.a; }
    } else {
        col *= t1;
    }
    [branch] if (gMatFlags.w > 0.5f) {
        t2.a = saturate(max(t2.r, max(t2.g, t2.b)));
    }
    apply_channel(col, t2, gMatFlags2.z);"#,
    }
}

const GEOM_PS_UNTEX_TMPL: &str = include_str!("shaders/geom_ps_untex.hlsl");
const GEOM_PS_FAST1_PLAIN_TMPL: &str = include_str!("shaders/geom_ps_fast1_plain.hlsl");
const GEOM_PS_FAST1_TMPL: &str = include_str!("shaders/geom_ps_fast1.hlsl");
const GEOM_PS_FAST1_TD_TMPL: &str = include_str!("shaders/geom_ps_fast1_td.hlsl");
const GEOM_PS_FAST2_TMPL: &str = include_str!("shaders/geom_ps_fast2.hlsl");
const GEOM_PS_FAST2_TD_TC1_TMPL: &str = include_str!("shaders/geom_ps_fast2_td_tc1.hlsl");
const GEOM_PS_FAST2_TD_TC2_TMPL: &str = include_str!("shaders/geom_ps_fast2_td_tc2.hlsl");
const GEOM_PS_FAST2_TD_TMPL: &str = include_str!("shaders/geom_ps_fast2_td.hlsl");
const GEOM_PS_UBER_TMPL: &str = include_str!("shaders/geom_ps_uber.hlsl");
const DECAL_PS_TMPL: &str = include_str!("shaders/decal_ps.hlsl");
const DECAL_PS_OMEN_TMPL: &str = include_str!("shaders/decal_ps_omen.hlsl");
const DECAL_PS_EVAL_FAST1: &str = include_str!("shaders/decal_ps_eval_fast1.hlsl");
const DECAL_PS_EVAL_UBER: &str = include_str!("shaders/decal_ps_eval_uber.hlsl");

fn build_geom_vs_src(tier: GeomShaderTier) -> &'static str {
    match tier {
        GeomShaderTier::Untex => r#"
cbuffer AvfxCB : register(b0) { float4x4 gViewProj; };
struct VSIn { float3 pos : POSITION; float4 col : COLOR0; };
struct VSOut { float4 pos : SV_POSITION; float4 col : COLOR0; };
VSOut main(VSIn input) {
    VSOut o;
    o.pos = mul(gViewProj, float4(input.pos, 1.0f));
    o.col = input.col;
    return o;
}
"#,
        GeomShaderTier::Fast1Plain | GeomShaderTier::Fast1 => r#"
cbuffer AvfxCB : register(b0) { float4x4 gViewProj; };
struct VSIn { float3 pos : POSITION; float4 col : COLOR0; float2 uv1 : TEXCOORD0; };
struct VSOut { float4 pos : SV_POSITION; float4 col : COLOR0; float2 uv1 : TEXCOORD0; };
VSOut main(VSIn input) {
    VSOut o;
    o.pos = mul(gViewProj, float4(input.pos, 1.0f));
    o.col = input.col;
    o.uv1 = input.uv1;
    return o;
}
"#,
        GeomShaderTier::Fast1Td => r#"
cbuffer AvfxCB : register(b0) { float4x4 gViewProj; };
struct VSIn { float3 pos : POSITION; float4 col : COLOR0; float2 uv1 : TEXCOORD0; float2 uv_td : TEXCOORD4; };
struct VSOut { float4 pos : SV_POSITION; float4 col : COLOR0; float2 uv1 : TEXCOORD0; float2 uv_td : TEXCOORD4; };
VSOut main(VSIn input) {
    VSOut o;
    o.pos = mul(gViewProj, float4(input.pos, 1.0f));
    o.col = input.col;
    o.uv1 = input.uv1;
    o.uv_td = input.uv_td;
    return o;
}
"#,
        GeomShaderTier::Fast2 => r#"
cbuffer AvfxCB : register(b0) { float4x4 gViewProj; };
struct VSIn { float3 pos : POSITION; float4 col : COLOR0; float2 uv1 : TEXCOORD0; float2 uv2 : TEXCOORD1; };
struct VSOut { float4 pos : SV_POSITION; float4 col : COLOR0; float2 uv1 : TEXCOORD0; float2 uv2 : TEXCOORD1; };
VSOut main(VSIn input) {
    VSOut o;
    o.pos = mul(gViewProj, float4(input.pos, 1.0f));
    o.col = input.col;
    o.uv1 = input.uv1;
    o.uv2 = input.uv2;
    return o;
}
"#,
        GeomShaderTier::Fast2TdTc1PlainMul
        | GeomShaderTier::Fast2TdTc1Mask
        | GeomShaderTier::Fast2TdTc1Only
        | GeomShaderTier::Fast2TdTc2PlainMul
        | GeomShaderTier::Fast2TdTc2Only
        | GeomShaderTier::Fast2TdPlainMul
        | GeomShaderTier::Fast2Td => r#"
cbuffer AvfxCB : register(b0) { float4x4 gViewProj; };
struct VSIn { float3 pos : POSITION; float4 col : COLOR0; float2 uv1 : TEXCOORD0; float2 uv2 : TEXCOORD1; float2 uv_td : TEXCOORD4; };
struct VSOut { float4 pos : SV_POSITION; float4 col : COLOR0; float2 uv1 : TEXCOORD0; float2 uv2 : TEXCOORD1; float2 uv_td : TEXCOORD4; };
VSOut main(VSIn input) {
    VSOut o;
    o.pos = mul(gViewProj, float4(input.pos, 1.0f));
    o.col = input.col;
    o.uv1 = input.uv1;
    o.uv2 = input.uv2;
    o.uv_td = input.uv_td;
    return o;
}
"#,
        GeomShaderTier::Uber => GEOM_VS_SRC,
    }
}

fn build_geom_ps_untex(mode: AvfxBlendMode) -> String {
    let (early_discard, _) = blend_early_discard_and_output(mode);
    GEOM_PS_UNTEX_TMPL
        .replace("__EARLY_DISCARD__", early_discard)
        .replace("__OUTPUT_EXPR__", geom_output_expr(mode))
}

fn build_geom_ps_fast1_plain(mode: AvfxBlendMode) -> String {
    let (early_discard, _) = blend_early_discard_and_output(mode);
    GEOM_PS_FAST1_PLAIN_TMPL
        .replace("__COMMON_SAMPLERS__", HLSL_COMMON_SAMPLERS)
        .replace("__EARLY_DISCARD__", early_discard)
        .replace("__OUTPUT_EXPR__", geom_output_expr(mode))
}

fn build_geom_ps_fast1(mode: AvfxBlendMode) -> String {
    let (early_discard, _) = blend_early_discard_and_output(mode);
    GEOM_PS_FAST1_TMPL
        .replace("__COMMON_SAMPLERS__", HLSL_COMMON_SAMPLERS)
        .replace("__EARLY_DISCARD__", early_discard)
        .replace("__OUTPUT_EXPR__", geom_output_expr(mode))
}

fn build_geom_ps_fast1_td(mode: AvfxBlendMode) -> String {
    let (early_discard, _) = blend_early_discard_and_output(mode);
    GEOM_PS_FAST1_TD_TMPL
        .replace("__COMMON_SAMPLERS__", HLSL_COMMON_SAMPLERS)
        .replace("__EARLY_DISCARD__", early_discard)
        .replace("__OUTPUT_EXPR__", geom_output_expr(mode))
}

fn build_geom_ps_fast2(mode: AvfxBlendMode) -> String {
    let (early_discard, _) = blend_early_discard_and_output(mode);
    GEOM_PS_FAST2_TMPL
        .replace("__COMMON_SAMPLERS__", HLSL_COMMON_SAMPLERS)
        .replace("__EARLY_DISCARD__", early_discard)
        .replace("__OUTPUT_EXPR__", geom_output_expr(mode))
}

fn build_geom_ps_fast2_td_tc1_variant(mode: AvfxBlendMode, variant: u8) -> String {
    let (early_discard, _) = blend_early_discard_and_output(mode);
    GEOM_PS_FAST2_TD_TC1_TMPL
        .replace("__COMMON_SAMPLERS__", HLSL_COMMON_SAMPLERS)
        .replace("__MAT_STAGE__", fast2_td_tc1_mat_stage(variant))
        .replace("__EARLY_DISCARD__", early_discard)
        .replace("__OUTPUT_EXPR__", geom_output_expr(mode))
}

fn build_geom_ps_fast2_td_tc1(mode: AvfxBlendMode) -> String {
    build_geom_ps_fast2_td_tc1_variant(mode, 0)
}

fn build_geom_ps_fast2_td_tc2_variant(mode: AvfxBlendMode, plain_mul: bool) -> String {
    let (early_discard, _) = blend_early_discard_and_output(mode);
    GEOM_PS_FAST2_TD_TC2_TMPL
        .replace("__COMMON_SAMPLERS__", HLSL_COMMON_SAMPLERS)
        .replace("__TC2_STAGE__", fast2_td_tc2_stage(mode, plain_mul))
        .replace("__EARLY_DISCARD__", early_discard)
        .replace("__OUTPUT_EXPR__", geom_output_expr(mode))
}

fn build_geom_ps_fast2_td_tc2(mode: AvfxBlendMode) -> String {
    build_geom_ps_fast2_td_tc2_variant(mode, false)
}

fn build_geom_ps_fast2_td_variant(mode: AvfxBlendMode, plain_mul: bool) -> String {
    let (early_discard, _) = blend_early_discard_and_output(mode);
    GEOM_PS_FAST2_TD_TMPL
        .replace("__COMMON_SAMPLERS__", HLSL_COMMON_SAMPLERS)
        .replace("__TC2_STAGE__", fast2_td_tc2_stage(mode, plain_mul))
        .replace("__EARLY_DISCARD__", early_discard)
        .replace("__OUTPUT_EXPR__", geom_output_expr(mode))
}

fn build_geom_ps_fast2_td(mode: AvfxBlendMode) -> String {
    build_geom_ps_fast2_td_variant(mode, false)
}

fn build_geom_ps_uber(mode: AvfxBlendMode) -> String {
    let (early_discard, _) = blend_early_discard_and_output(mode);
    GEOM_PS_UBER_TMPL
        .replace("__COMMON_SAMPLERS__", HLSL_COMMON_SAMPLERS)
        .replace("__EARLY_DISCARD__", early_discard)
        .replace("__OUTPUT_EXPR__", geom_output_expr(mode))
}

fn build_decal_ps(mode: AvfxBlendMode, fast1: bool) -> String {
    let (early_discard, output_expr) = blend_early_discard_and_output(mode);
    let omen_block = if fast1 {
        String::new()
    } else {
        DECAL_PS_OMEN_TMPL
            .replace("__EARLY_DISCARD__", early_discard)
            .replace("__OUTPUT_EXPR__", output_expr)
    };
    let eval_block = if fast1 {
        DECAL_PS_EVAL_FAST1
    } else {
        DECAL_PS_EVAL_UBER
    };
    DECAL_PS_TMPL
        .replace("__COMMON_SAMPLERS__", HLSL_COMMON_SAMPLERS)
        .replace("__OMEN_BLOCK__", &omen_block)
        .replace("__EVAL_BLOCK__", eval_block)
        .replace("__EARLY_DISCARD__", early_discard)
        .replace("__OUTPUT_EXPR__", output_expr)
}

/// Build the 3D bounding-box MVP matrix (`view_proj * box_raster`) for back-face-only
/// deferred decal cube rasterization, ensuring `det(view * box_raster) > 0` by flipping X
/// on the symmetric `[-0.5, 0.5]^3` cube whenever `det(cam) * det(box_world) < 0`.
/// Does NOT affect `inv_box_rel` or decal UVs!
pub(crate) fn build_decal_box_mvp(
    box_world: Mat4,
    view_proj: Mat4,
    rb: &CameraRayBasis,
) -> Mat4 {
    let cam_det = rb.right_tan_x.cross(rb.up_tan_y).dot(rb.view_fwd);
    let box_det = box_world.determinant();
    let mut box_raster = box_world;
    if cam_det * box_det < 0.0 {
        box_raster.x_axis = -box_raster.x_axis;
    }
    view_proj * box_raster
}

/// Mirror of `PS_DECAL` oriented-capsule & slope-adaptive height-band exclusion (for unit-test verification).
#[cfg(test)]
pub(crate) fn is_pixel_excluded_by_mount_and_height_band(
    pos_rel: Vec3,
    target_rel: Vec4,
    excl_axis: Vec4,
    excl_bounds: Vec4,
    is_omen: bool,
) -> bool {
    if target_rel.w > 0.1 {
        let d_tgt = pos_rel - target_rel.truncate();
        let half_len = excl_axis.w.max(0.0);
        let shift = excl_bounds.y;
        let max_h = excl_bounds.x.max(3.20);
        let (along, clamped, closest_x, closest_z) = if half_len > 0.01 {
            let a = d_tgt.x * excl_axis.x + d_tgt.z * excl_axis.z - shift;
            let c = a.clamp(-half_len, half_len);
            (a, c, excl_axis.x * (c + shift), excl_axis.z * (c + shift))
        } else {
            (0.0, 0.0, 0.0, 0.0)
        };
        let _ = along;
        let px = d_tgt.x - closest_x;
        let pz = d_tgt.z - closest_z;
        let min_h = 0.14 + 0.18 * clamped.abs();
        if d_tgt.y > min_h && d_tgt.y < max_h && (px * px + pz * pz) < target_rel.w * target_rel.w {
            return true;
        }
    }
    if is_omen && excl_bounds.z > 0.05 {
        let dx = pos_rel.x - target_rel.x;
        let dz = pos_rel.z - target_rel.z;
        let horiz_dist = (dx * dx + dz * dz).sqrt();
        let dy_signed = pos_rel.y - excl_bounds.w;
        let max_up_band = excl_bounds.z + 1.05 * horiz_dist;
        let max_down_band = excl_bounds.z + 2.60 + 1.15 * horiz_dist;
        if dy_signed > max_up_band || dy_signed < -max_down_band {
            return true;
        }
        let near_body_r = (target_rel.w + excl_axis.w + 0.45).max(1.35);
        if horiz_dist < near_body_r && dy_signed > (0.58 + 0.16 * horiz_dist) {
            return true;
        }
    }
    false
}

/// Mirror of `PS_DECAL` character/target body capsule exclusion (for unit-test verification).
#[cfg(test)]
pub(crate) fn is_pixel_excluded_by_character_capsules(
    pos_rel: Vec3,
    player_root_rel: Vec4,
    player_torso_rel: Vec4,
    target_rel: Vec4,
) -> bool {
    if player_root_rel.w > 0.5 {
        let dp = pos_rel - player_root_rel.truncate();
        if dp.y > 0.08 && dp.y < 2.25 && (dp.x * dp.x + dp.z * dp.z) < 0.3844 {
            return true;
        }
        let dt = pos_rel - player_torso_rel.truncate();
        let dt_rad_sq = if dp.y > 0.40 { 0.7744 } else { 0.3844 };
        if dp.y > 0.12 && dt.y > -1.05 && dt.y < 1.30 && (dt.x * dt.x + dt.z * dt.z) < dt_rad_sq {
            return true;
        }
    }
    if target_rel.w > 0.1 {
        let d_tgt = pos_rel - target_rel.truncate();
        if d_tgt.y > 0.10
            && d_tgt.y < 3.20
            && (d_tgt.x * d_tgt.x + d_tgt.z * d_tgt.z) < target_rel.w * target_rel.w
        {
            return true;
        }
    }
    false
}

/// Compute camera-relative inverse decal box matrix (`(Translate(-cam_pos) * box_world).inverse()`)
/// in double precision (`f64`) before casting to `f32`, eliminating open-world coordinate cancellation.
pub(crate) fn compute_inv_box_rel_f64(box_world: Mat4, cam_pos: Vec3) -> Option<Mat4> {
    let c0 = box_world.x_axis;
    let c1 = box_world.y_axis;
    let c2 = box_world.z_axis;
    let c3 = box_world.w_axis;
    let rel_t = DVec3::new(
        c3.x as f64 - cam_pos.x as f64,
        c3.y as f64 - cam_pos.y as f64,
        c3.z as f64 - cam_pos.z as f64,
    );
    let box_rel = DMat4::from_cols(
        DVec4::new(c0.x as f64, c0.y as f64, c0.z as f64, 0.0),
        DVec4::new(c1.x as f64, c1.y as f64, c1.z as f64, 0.0),
        DVec4::new(c2.x as f64, c2.y as f64, c2.z as f64, 0.0),
        DVec4::new(rel_t.x, rel_t.y, rel_t.z, 1.0),
    );
    if box_rel.determinant().abs() <= 1e-12 {
        return None;
    }
    let inv = box_rel.inverse();
    let out = Mat4::from_cols_array(&inv.to_cols_array().map(|x| x as f32));
    if out.to_cols_array().iter().all(|v| v.is_finite()) {
        Some(out)
    } else {
        None
    }
}

/// Invert a `Mat4` in double precision (`f64`) so Reverse-Z `view_proj` inversion with large
/// open-world coordinates and `far = 25000` suffers zero `f32` precision cancellation.
#[cfg(test)]
pub(crate) fn invert_mat4_f64(m: Mat4) -> Option<Mat4> {
    let cols = m.to_cols_array();
    let d = DMat4::from_cols_array(&cols.map(|x| x as f64));
    if d.determinant().abs() <= 1e-14 {
        return None;
    }
    let inv = d.inverse();
    let out = Mat4::from_cols_array(&inv.to_cols_array().map(|x| x as f32));
    if out.to_cols_array().iter().all(|v| v.is_finite()) {
        Some(out)
    } else {
        None
    }
}

/// Project a decal's 3D world bounding box `[-0.5, 0.5]^3` into a tight 2D screen NDC quad
/// `[min_x, min_y, max_x, max_y]`, clipping all 12 cube edges against the near plane `clip.w = 0.05`
/// so large ground boxes (like Shoha 5x11m) never degenerate into wasteful full-screen quads unless
/// the camera is actually inside the box!
pub(crate) fn project_decal_ndc_bounds(
    box_world: Mat4,
    inv_box_world: Mat4,
    view_proj: Mat4,
    cam_pos: Option<Vec3>,
) -> Option<[f32; 4]> {
    if let Some(cp) = cam_pos {
        let lp = inv_box_world.transform_point3(cp);
        if lp.x.abs() <= 0.55 && lp.y.abs() <= 0.55 && lp.z.abs() <= 0.55 {
            return Some([-1.0, -1.0, 1.0, 1.0]);
        }
    }
    let mvp = view_proj * box_world;
    let corners_local = [
        Vec4::new(-0.5, -0.5, -0.5, 1.0),
        Vec4::new(0.5, -0.5, -0.5, 1.0),
        Vec4::new(-0.5, 0.5, -0.5, 1.0),
        Vec4::new(0.5, 0.5, -0.5, 1.0),
        Vec4::new(-0.5, -0.5, 0.5, 1.0),
        Vec4::new(0.5, -0.5, 0.5, 1.0),
        Vec4::new(-0.5, 0.5, 0.5, 1.0),
        Vec4::new(0.5, 0.5, 0.5, 1.0),
    ];
    let mut clips = [Vec4::ZERO; 8];
    let mut any_in_front = false;
    for (i, c) in corners_local.iter().enumerate() {
        clips[i] = mvp * *c;
        if clips[i].w > 0.05 {
            any_in_front = true;
        }
    }
    if !any_in_front {
        return None;
    }

    let mut min_x = f32::MAX;
    let mut min_y = f32::MAX;
    let mut max_x = f32::MIN;
    let mut max_y = f32::MIN;
    let mut include = |clip: Vec4| {
        if clip.w > 0.01 {
            let nx = clip.x / clip.w;
            let ny = clip.y / clip.w;
            if nx.is_finite() && ny.is_finite() {
                min_x = min_x.min(nx);
                min_y = min_y.min(ny);
                max_x = max_x.max(nx);
                max_y = max_y.max(ny);
            }
        }
    };

    for &c in &clips {
        if c.w > 0.05 {
            include(c);
        }
    }
    const EDGES: [(usize, usize); 12] = [
        (0, 1), (2, 3), (4, 5), (6, 7),
        (0, 2), (1, 3), (4, 6), (5, 7),
        (0, 4), (1, 5), (2, 6), (3, 7),
    ];
    const NEAR_W: f32 = 0.05;
    for (i0, i1) in EDGES {
        let a = clips[i0];
        let b = clips[i1];
        let a_in = a.w > NEAR_W;
        let b_in = b.w > NEAR_W;
        if a_in != b_in {
            let denom = b.w - a.w;
            if denom.abs() > 1e-6 {
                let t = ((NEAR_W - a.w) / denom).clamp(0.0, 1.0);
                include(a + (b - a) * t);
            }
        }
    }

    if min_x > max_x || max_x < -1.0 || min_x > 1.0 || max_y < -1.0 || min_y > 1.0 {
        return None;
    }
    Some([
        min_x.clamp(-1.0, 1.0),
        min_y.clamp(-1.0, 1.0),
        max_x.clamp(-1.0, 1.0),
        max_y.clamp(-1.0, 1.0),
    ])
}

impl GpuAvfxRenderer {
    unsafe fn new(device: &ID3D12Device, rtv_format: DXGI_FORMAT) -> Result<Self, String> {
        let srv_heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
                NumDescriptors: MAX_SRV_SLOTS,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .map_err(|e| format!("AVFX CreateDescriptorHeap(SRV) failed: {e:?}"))?;

        let sampler_heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER,
                NumDescriptors: 9,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .map_err(|e| format!("AVFX CreateDescriptorHeap(SAMPLER) failed: {e:?}"))?;
        let sampler_inc_size =
            device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER);
        let sampler_cpu_base = sampler_heap.GetCPUDescriptorHandleForHeapStart();
        for (idx, desc) in linear_sampler_heap_descs().iter().enumerate() {
            let h = D3D12_CPU_DESCRIPTOR_HANDLE {
                ptr: sampler_cpu_base.ptr + idx * (sampler_inc_size as usize),
            };
            device.CreateSampler(desc, h);
        }

        let r_depth = srv_range(0);
        let r_t1 = srv_range(1);
        let r_t2 = srv_range(2);
        let r_t3 = srv_range(3);
        let r_t4 = srv_range(4);
        let r_td = srv_range(5);
        let r_s1 = sampler_range(2);
        let r_s2 = sampler_range(3);
        let r_s3 = sampler_range(4);
        let r_s4 = sampler_range(5);
        let r_std = sampler_range(6);
        let static_samplers = static_sampler_descs();

        // 1. Main geometry Root Signature: 40 DWORD Root Constants + 6 SRV tables + 5 Sampler tables (51 <= 64 DWORDs).
        let geom_params = [
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Constants: D3D12_ROOT_CONSTANTS {
                        ShaderRegister: 0,
                        RegisterSpace: 0,
                        Num32BitValues: 40,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            descriptor_table_param(&r_depth),
            descriptor_table_param(&r_t1),
            descriptor_table_param(&r_t2),
            descriptor_table_param(&r_t3),
            descriptor_table_param(&r_t4),
            descriptor_table_param(&r_td),
            descriptor_table_param(&r_s1),
            descriptor_table_param(&r_s2),
            descriptor_table_param(&r_s3),
            descriptor_table_param(&r_s4),
            descriptor_table_param(&r_std),
        ];
        let geom_rs_desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: geom_params.len() as u32,
            pParameters: geom_params.as_ptr(),
            NumStaticSamplers: static_samplers.len() as u32,
            pStaticSamplers: static_samplers.as_ptr(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
        };
        let mut rs_blob: Option<ID3DBlob> = None;
        let mut rs_err: Option<ID3DBlob> = None;
        D3D12SerializeRootSignature(
            &geom_rs_desc,
            D3D_ROOT_SIGNATURE_VERSION_1,
            &mut rs_blob,
            Some(&mut rs_err),
        )
        .map_err(|e| format!("AVFX D3D12SerializeRootSignature(geom) failed: {e:?}"))?;
        let rs_blob = rs_blob.ok_or_else(|| "AVFX geom root signature blob null".to_string())?;
        let root_signature: ID3D12RootSignature = device
            .CreateRootSignature(
                0,
                slice::from_raw_parts(
                    rs_blob.GetBufferPointer() as *const u8,
                    rs_blob.GetBufferSize(),
                ),
            )
            .map_err(|e| format!("AVFX CreateRootSignature(geom) failed: {e:?}"))?;

        // 2. Deferred Decal Root Signature: 1 Root CBV (b0) + 6 SRV tables + 5 Sampler tables (13 <= 64 DWORDs).
        let decal_params = [
            D3D12_ROOT_PARAMETER {
                ParameterType: D3D12_ROOT_PARAMETER_TYPE_CBV,
                Anonymous: D3D12_ROOT_PARAMETER_0 {
                    Descriptor: D3D12_ROOT_DESCRIPTOR {
                        ShaderRegister: 0,
                        RegisterSpace: 0,
                    },
                },
                ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
            },
            descriptor_table_param(&r_depth),
            descriptor_table_param(&r_t1),
            descriptor_table_param(&r_t2),
            descriptor_table_param(&r_t3),
            descriptor_table_param(&r_t4),
            descriptor_table_param(&r_td),
            descriptor_table_param(&r_s1),
            descriptor_table_param(&r_s2),
            descriptor_table_param(&r_s3),
            descriptor_table_param(&r_s4),
            descriptor_table_param(&r_std),
        ];
        let decal_rs_desc = D3D12_ROOT_SIGNATURE_DESC {
            NumParameters: decal_params.len() as u32,
            pParameters: decal_params.as_ptr(),
            NumStaticSamplers: static_samplers.len() as u32,
            pStaticSamplers: static_samplers.as_ptr(),
            Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
        };
        let mut drs_blob: Option<ID3DBlob> = None;
        let mut drs_err: Option<ID3DBlob> = None;
        D3D12SerializeRootSignature(
            &decal_rs_desc,
            D3D_ROOT_SIGNATURE_VERSION_1,
            &mut drs_blob,
            Some(&mut drs_err),
        )
        .map_err(|e| format!("AVFX D3D12SerializeRootSignature(decal) failed: {e:?}"))?;
        let drs_blob = drs_blob.ok_or_else(|| "AVFX decal root signature blob null".to_string())?;
        let decal_root_sig: ID3D12RootSignature = device
            .CreateRootSignature(
                0,
                slice::from_raw_parts(
                    drs_blob.GetBufferPointer() as *const u8,
                    drs_blob.GetBufferSize(),
                ),
            )
            .map_err(|e| format!("AVFX CreateRootSignature(decal) failed: {e:?}"))?;

        let vs_untex = compile_hlsl(build_geom_vs_src(GeomShaderTier::Untex), s!("vs_5_0"))?;
        let vs_fast1 = compile_hlsl(build_geom_vs_src(GeomShaderTier::Fast1), s!("vs_5_0"))?;
        let vs_fast1_td = compile_hlsl(build_geom_vs_src(GeomShaderTier::Fast1Td), s!("vs_5_0"))?;
        let vs_fast2 = compile_hlsl(build_geom_vs_src(GeomShaderTier::Fast2), s!("vs_5_0"))?;
        let vs_fast2_td = compile_hlsl(build_geom_vs_src(GeomShaderTier::Fast2Td), s!("vs_5_0"))?;
        let vs_uber = compile_hlsl(build_geom_vs_src(GeomShaderTier::Uber), s!("vs_5_0"))?;
        let dvs_blob = compile_hlsl(DECAL_VS_SRC, s!("vs_5_0"))?;

        let input_layout = [
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("POSITION"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32B32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: offset_of!(AvfxVertex, pos) as u32,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("COLOR"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32B32A32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: offset_of!(AvfxVertex, color) as u32,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("TEXCOORD"),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: offset_of!(AvfxVertex, uv1) as u32,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("TEXCOORD"),
                SemanticIndex: 1,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: offset_of!(AvfxVertex, uv2) as u32,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("TEXCOORD"),
                SemanticIndex: 2,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: offset_of!(AvfxVertex, uv3) as u32,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("TEXCOORD"),
                SemanticIndex: 3,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: offset_of!(AvfxVertex, uv4) as u32,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
            D3D12_INPUT_ELEMENT_DESC {
                SemanticName: s!("TEXCOORD"),
                SemanticIndex: 4,
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: offset_of!(AvfxVertex, uv_td) as u32,
                InputSlotClass: D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            },
        ];

        let il_fast1_td = [input_layout[0], input_layout[1], input_layout[2], input_layout[6]];
        let il_fast2_td = [
            input_layout[0],
            input_layout[1],
            input_layout[2],
            input_layout[3],
            input_layout[6],
        ];

        let mut psos = HashMap::new();
        let mut decal_psos = HashMap::new();
        for mode in [
            AvfxBlendMode::AlphaBlend,
            AvfxBlendMode::Additive,
            AvfxBlendMode::Screen,
            AvfxBlendMode::Multiply,
            AvfxBlendMode::Subtract,
        ] {
            for tier in [
                GeomShaderTier::Untex,
                GeomShaderTier::Fast1Plain,
                GeomShaderTier::Fast1,
                GeomShaderTier::Fast1Td,
                GeomShaderTier::Fast2,
                GeomShaderTier::Fast2TdTc1PlainMul,
                GeomShaderTier::Fast2TdTc1Mask,
                GeomShaderTier::Fast2TdTc1Only,
                GeomShaderTier::Fast2TdTc2PlainMul,
                GeomShaderTier::Fast2TdTc2Only,
                GeomShaderTier::Fast2TdPlainMul,
                GeomShaderTier::Fast2Td,
                GeomShaderTier::Uber,
            ] {
                let (vs_blob, tier_il): (&ID3DBlob, &[D3D12_INPUT_ELEMENT_DESC]) = match tier {
                    GeomShaderTier::Untex => (&vs_untex, &input_layout[..2]),
                    GeomShaderTier::Fast1Plain | GeomShaderTier::Fast1 => (&vs_fast1, &input_layout[..3]),
                    GeomShaderTier::Fast1Td => (&vs_fast1_td, &il_fast1_td),
                    GeomShaderTier::Fast2 => (&vs_fast2, &input_layout[..4]),
                    GeomShaderTier::Fast2TdTc1PlainMul
                    | GeomShaderTier::Fast2TdTc1Mask
                    | GeomShaderTier::Fast2TdTc1Only
                    | GeomShaderTier::Fast2TdTc2PlainMul
                    | GeomShaderTier::Fast2TdTc2Only
                    | GeomShaderTier::Fast2TdPlainMul
                    | GeomShaderTier::Fast2Td => (&vs_fast2_td, &il_fast2_td),
                    GeomShaderTier::Uber => (&vs_uber, &input_layout[..]),
                };
                let ps_src = match tier {
                    GeomShaderTier::Untex => build_geom_ps_untex(mode),
                    GeomShaderTier::Fast1Plain => build_geom_ps_fast1_plain(mode),
                    GeomShaderTier::Fast1 => build_geom_ps_fast1(mode),
                    GeomShaderTier::Fast1Td => build_geom_ps_fast1_td(mode),
                    GeomShaderTier::Fast2 => build_geom_ps_fast2(mode),
                    GeomShaderTier::Fast2TdTc1PlainMul => build_geom_ps_fast2_td_tc1_variant(mode, 1),
                    GeomShaderTier::Fast2TdTc1Mask => build_geom_ps_fast2_td_tc1_variant(mode, 2),
                    GeomShaderTier::Fast2TdTc1Only => build_geom_ps_fast2_td_tc1(mode),
                    GeomShaderTier::Fast2TdTc2PlainMul => build_geom_ps_fast2_td_tc2_variant(mode, true),
                    GeomShaderTier::Fast2TdTc2Only => build_geom_ps_fast2_td_tc2(mode),
                    GeomShaderTier::Fast2TdPlainMul => build_geom_ps_fast2_td_variant(mode, true),
                    GeomShaderTier::Fast2Td => build_geom_ps_fast2_td(mode),
                    GeomShaderTier::Uber => build_geom_ps_uber(mode),
                };
                let ps_blob = compile_hlsl(&ps_src, s!("ps_5_0"))?;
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
                            blend_desc_for_mode(mode),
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
                        pInputElementDescs: tier_il.as_ptr(),
                        NumElements: tier_il.len() as u32,
                    },
                    PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                    NumRenderTargets: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    ..Default::default()
                };
                pso_desc.RTVFormats[0] = rtv_format;
                let pso_res = device
                    .CreateGraphicsPipelineState(&pso_desc)
                    .map_err(|e| format!("AVFX CreateGraphicsPipelineState({mode:?},{tier:?}) failed: {e:?}"));
                let _ = ManuallyDrop::into_inner(pso_desc.pRootSignature);
                psos.insert((mode, tier), pso_res?);
            }

            for is_fast1 in [true, false] {
                let dps_src = build_decal_ps(mode, is_fast1);
                let dps_blob = compile_hlsl(&dps_src, s!("ps_5_0"))?;
                let mut dpso_desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
                    pRootSignature: ManuallyDrop::new(Some(decal_root_sig.clone())),
                    VS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: dvs_blob.GetBufferPointer(),
                        BytecodeLength: dvs_blob.GetBufferSize(),
                    },
                    PS: D3D12_SHADER_BYTECODE {
                        pShaderBytecode: dps_blob.GetBufferPointer(),
                        BytecodeLength: dps_blob.GetBufferSize(),
                    },
                    BlendState: D3D12_BLEND_DESC {
                        AlphaToCoverageEnable: false.into(),
                        IndependentBlendEnable: false.into(),
                        RenderTarget: [
                            blend_desc_for_mode(mode),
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
                        CullMode: D3D12_CULL_MODE_BACK,
                        FrontCounterClockwise: false.into(),
                        DepthBias: 0,
                        DepthBiasClamp: 0.0,
                        SlopeScaledDepthBias: 0.0,
                        DepthClipEnable: false.into(),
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
                        pInputElementDescs: ptr::null(),
                        NumElements: 0,
                    },
                    PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
                    NumRenderTargets: 1,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    ..Default::default()
                };
                dpso_desc.RTVFormats[0] = rtv_format;
                let dpso_res = device
                    .CreateGraphicsPipelineState(&dpso_desc)
                    .map_err(|e| format!("AVFX CreateGraphicsPipelineState(decal {mode:?},fast1={is_fast1}) failed: {e:?}"));
                let _ = ManuallyDrop::into_inner(dpso_desc.pRootSignature);
                decal_psos.insert((mode, is_fast1), dpso_res?);
            }
        }

        let vb_bytes = (MAX_AVFX_VERTICES * mem::size_of::<AvfxVertex>()) as u64;
        let vb_slots = [
            create_upload_buffer(device, vb_bytes)?,
            create_upload_buffer(device, vb_bytes)?,
            create_upload_buffer(device, vb_bytes)?,
        ];
        let mut vb_ptrs = [ptr::null_mut(); NUM_RING_SLOTS];
        for i in 0..NUM_RING_SLOTS {
            let mut p = ptr::null_mut();
            vb_slots[i]
                .Map(0, None, Some(&mut p))
                .map_err(|e| format!("AVFX VB Map[{i}] failed: {e:?}"))?;
            vb_ptrs[i] = p as *mut AvfxVertex;
        }

        let dcb_bytes = (MAX_AVFX_DECALS * DECAL_CB_STRIDE) as u64;
        let decal_cb_slots = [
            create_upload_buffer(device, dcb_bytes)?,
            create_upload_buffer(device, dcb_bytes)?,
            create_upload_buffer(device, dcb_bytes)?,
        ];
        let mut decal_cb_ptrs = [ptr::null_mut(); NUM_RING_SLOTS];
        for i in 0..NUM_RING_SLOTS {
            let mut p = ptr::null_mut();
            decal_cb_slots[i]
                .Map(0, None, Some(&mut p))
                .map_err(|e| format!("AVFX DecalCB Map[{i}] failed: {e:?}"))?;
            decal_cb_ptrs[i] = p as *mut u8;
        }

        let tex_cache = GpuAvfxTexCache::new(device);

        logging::log_info(&format!(
            "GpuAvfxRenderer initialized (rtv_fmt={rtv_format:?}, full-res tiered O3 PSOs, TC1..TC4+TD, max_verts={MAX_AVFX_VERTICES})"
        ));

        Ok(Self {
            device_raw: device.as_raw() as usize,
            rtv_format,
            srv_heap,
            sampler_heap,
            sampler_inc_size,
            root_signature,
            psos,
            decal_root_sig,
            decal_psos,
            vb_slots,
            vb_ptrs,
            decal_cb_slots,
            decal_cb_ptrs,
            tex_cache,
            bound_depth_raw: 0,
            bound_depth_fmt: DXGI_FORMAT_UNKNOWN,
            cached_sub: AvfxFrameSubmission::default(),
            vb_overflow_count: 0,
            decal_diag_frames: 0,
        })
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

    unsafe fn gpu_handle_for_slot(&self, slot: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        debug_assert!(
            slot < MAX_SRV_SLOTS,
            "AVFX SRV slot {slot} out of bounds (< {MAX_SRV_SLOTS})"
        );
        let safe_slot = if slot < MAX_SRV_SLOTS { slot } else { WHITE_SRV_SLOT };
        let mut h = self.srv_heap.GetGPUDescriptorHandleForHeapStart();
        h.ptr += (safe_slot as u64) * (self.tex_cache.descriptor_inc_size() as u64);
        h
    }

    unsafe fn gpu_sampler_handle(&self, mode: UvAddressMode) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        let mut h = self.sampler_heap.GetGPUDescriptorHandleForHeapStart();
        h.ptr += (mode.sampler_slot() as u64) * (self.sampler_inc_size as u64);
        h
    }
}

/// Build 4 screen-space ground depth calibration probes around `ground_anchor` (retained for test coverage).
#[cfg(test)]
pub(crate) fn build_decal_calib_probes(ground_anchor: [f32; 3], view_proj: Mat4) -> [[f32; 4]; 4] {
    let offsets = [
        [0.75f32, 0.0, 0.75],
        [-0.75, 0.0, 0.75],
        [0.75, 0.0, -0.75],
        [-0.75, 0.0, -0.75],
    ];
    let mut out = [[0.0f32; 4]; 4];
    for (i, off) in offsets.iter().enumerate() {
        let pw = Vec4::new(
            ground_anchor[0] + off[0],
            ground_anchor[1] + off[1],
            ground_anchor[2] + off[2],
            1.0,
        );
        let clip = view_proj * pw;
        if clip.w > 0.25 && clip.w.is_finite() {
            let nx = clip.x / clip.w;
            let ny = clip.y / clip.w;
            let nz = clip.z / clip.w;
            let uv_x = nx * 0.5 + 0.5;
            let uv_y = 0.5 - ny * 0.5;
            if (0.02..=0.98).contains(&uv_x)
                && (0.02..=0.98).contains(&uv_y)
                && nz.is_finite()
                && nz > 1e-5
            {
                out[i] = [uv_x, uv_y, nz, 1.0];
            }
        }
    }
    out
}

/// Record AVFX static texture one-time uploads, deferred ground decals, and batched 3D draw calls
/// inside the shared 3D pass.
pub unsafe fn record_into_shared_3d_pass(
    device: &ID3D12Device,
    cmd_list: &ID3D12GraphicsCommandList,
    rtv_handle: D3D12_CPU_DESCRIPTOR_HANDLE,
    rt_w: u32,
    rt_h: u32,
    rtv_fmt: DXGI_FORMAT,
    depth_res: Option<(&ID3D12Resource, usize, DXGI_FORMAT)>,
    orig_barrier: ResourceBarrierFn,
) {
    let mut guard = AVFX_RENDERER.lock();
    let needs_recreate = match guard.as_ref() {
        None => true,
        Some(r) => r.device_raw != (device.as_raw() as usize) || r.rtv_format != rtv_fmt,
    };
    if needs_recreate {
        let had_previous = guard.is_some();
        match GpuAvfxRenderer::new(device, rtv_fmt) {
            Ok(r) => {
                *guard = Some(r);
                if had_previous {
                    record_tex_cache_reset();
                }
            }
            Err(e) => {
                logging::log_error(&format!("GpuAvfxRenderer init failed: {e}"));
                return;
            }
        }
    }
    let Some(renderer) = guard.as_mut() else {
        return;
    };

    // Zero-copy double-buffer handoff: `try_lock` + `mem::swap` so the D3D12 render thread NEVER
    // blocks on the simulation lock and performs ZERO per-frame `Vec::clone` heap allocations!
    if let Some(mut g) = PENDING_FRAME.try_lock() {
        if g.dirty {
            std::mem::swap(&mut renderer.cached_sub, &mut g.sub);
            // Count each consumed submission once, even if a cached frame is redrawn.
            let sub = &renderer.cached_sub;
            let rejected = sub.rejected_vertices
                .saturating_add(sub.vertices.len().saturating_sub(MAX_AVFX_VERTICES));
            if rejected > 0 {
                renderer.vb_overflow_count = renderer.vb_overflow_count.saturating_add(1);
                if renderer.vb_overflow_count == 1 || renderer.vb_overflow_count % 60 == 0 {
                    logging::log_warn(&format!(
                        "AVFX VB frame={} requested={} accepted={} rejected={} overflows={}",
                        sub.frame_index, sub.vertices.len().saturating_add(sub.rejected_vertices),
                        sub.vertices.len().min(MAX_AVFX_VERTICES), rejected, renderer.vb_overflow_count
                    ));
                }
            }
            g.sub.pending_textures.clear();
            g.dirty = false;
        }
    }
    if !renderer.cached_sub.enabled {
        return;
    }
    let frame_index = renderer.cached_sub.frame_index;
    let pending_textures = std::mem::take(&mut renderer.cached_sub.pending_textures);

    // 1. Retire old one-time staging buffers & evicted GPU textures (>= 8 frames old, zero fence stall).
    renderer.tex_cache.retire_old_uploads(frame_index);
    renderer.tex_cache.ensure_white_fallback(
        device,
        cmd_list,
        &renderer.srv_heap,
        orig_barrier,
        frame_index,
    );

    // 2. Upload any newly discovered `.atex` textures ONCE (zero growth on repeated casts!).
    for tex in &pending_textures {
        match renderer.tex_cache.ensure_uploaded(
            device,
            cmd_list,
            &renderer.srv_heap,
            tex,
            orig_barrier,
            frame_index,
        ) {
            UploadOutcome::Resident(_) => {}
            UploadOutcome::Replaced { evicted_path, .. } => {
                record_invalidated_tex_path(evicted_path);
            }
            UploadOutcome::DeferredInFlight | UploadOutcome::Failed => {
                record_invalidated_tex_path(tex.path.clone());
            }
        }
    }

    let has_geom =
        !renderer.cached_sub.vertices.is_empty() && !renderer.cached_sub.batches.is_empty();
    let has_decals = !renderer.cached_sub.decals.is_empty();
    if !has_geom && !has_decals {
        if let Some(mut st) = LAST_STATS.try_lock() {
            *st = AvfxRenderStats {
                last_draw_calls: 0,
                last_decal_draws: 0,
                last_vertex_count: 0,
                vb_overflow_count: renderer.vb_overflow_count,
                tex_cache: renderer.tex_cache.stats(),
            };
        }
        return;
    }

    // 3. Bind the scene depth SRV at slot 0 if available.
    let has_depth = if let Some((d_res, d_raw, d_srv_fmt)) = depth_res {
        renderer.ensure_depth_srv(device, d_res, d_raw, d_srv_fmt);
        true
    } else {
        false
    };
    let vb_overflow_count = renderer.vb_overflow_count;
    let mut decal_diag_frames = renderer.decal_diag_frames;
    let sub = &renderer.cached_sub;
    let occlusion_flag = if sub.depth_occlusion && has_depth { 1.0f32 } else { 0.0f32 };
    let slot = (sub.frame_index as usize) % NUM_RING_SLOTS;

    // Upload the frame's 3D vertex buffer ONCE for all subpasses.
    let mut vtx_count = 0usize;
    if has_geom {
        vtx_count = sub.vertices.len().min(MAX_AVFX_VERTICES);
        ptr::copy_nonoverlapping(sub.vertices.as_ptr(), renderer.vb_ptrs[slot], vtx_count);
    }

    cmd_list.SetDescriptorHeaps(&[
        Some(renderer.srv_heap.clone()),
        Some(renderer.sampler_heap.clone()),
    ]);
    cmd_list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);

    let mut draw_calls = 0u32;
    let mut decal_draws = 0u32;
    let mut decal_idx = 0usize;
    let mut first_bounds: Option<[f32; 4]> = None;
    let mut first_rt_err: Option<f32> = None;
    let mut first_rel_center: Option<[f32; 3]> = None;

    // Record decals before geometry at the native backbuffer resolution.
    {
        let inv_w = 1.0 / (rt_w as f32);
        let inv_h = 1.0 / (rt_h as f32);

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

        // Pass A: Deferred 3D Back-Face Box Decals
        if has_decals && has_depth {
            if let Some(rb) = sub.ray_basis {
                let mut bound_decal_rs = false;
                let cb_base_ptr = renderer.decal_cb_ptrs[slot];
                let cb_base_gpu = renderer.decal_cb_slots[slot].GetGPUVirtualAddress();
                let mut cur_decal_pso: Option<(AvfxBlendMode, bool)> = None;

                for dec in &sub.decals {
                    if decal_idx >= MAX_AVFX_DECALS {
                        break;
                    }
                    let active_blend = if sub.decal_debug {
                        AvfxBlendMode::AlphaBlend
                    } else {
                        dec.blend_mode
                    };
                    let Some(inv_box_rel) = compute_inv_box_rel_f64(dec.box_world, rb.cam_pos) else {
                        continue;
                    };
                    let Some(bounds) = project_decal_ndc_bounds(
                        dec.box_world,
                        dec.inv_box_world,
                        sub.view_proj,
                        Some(rb.cam_pos),
                    ) else {
                        continue;
                    };
                    // Tight per-decal screen-space scissor rect derived from projected 3D box bounds
                    // (cuts TargetRing's 8 decals + ground Omen overdraw to their exact screen footprint).
                    let sc_left = (((bounds[0] * 0.5 + 0.5) * (rt_w as f32)).floor() as i32 - 2)
                        .clamp(0, rt_w as i32);
                    let sc_right = (((bounds[2] * 0.5 + 0.5) * (rt_w as f32)).ceil() as i32 + 2)
                        .clamp(0, rt_w as i32);
                    let sc_top = (((0.5 - bounds[3] * 0.5) * (rt_h as f32)).floor() as i32 - 2)
                        .clamp(0, rt_h as i32);
                    let sc_bottom = (((0.5 - bounds[1] * 0.5) * (rt_h as f32)).ceil() as i32 + 2)
                        .clamp(0, rt_h as i32);
                    if sc_left >= sc_right || sc_top >= sc_bottom {
                        continue;
                    }
                    let slots = match resolve_material_slots(
                        &dec.tex1_path,
                        dec.uv1_mode,
                        &dec.tex2_path,
                        dec.uv2_mode,
                        &dec.tex3_path,
                        dec.uv3_mode,
                        &dec.tex4_path,
                        dec.uv4_mode,
                        &dec.td_path,
                        dec.td_mode,
                        |s| renderer.tex_cache.lookup_slot(s, frame_index),
                    ) {
                        MaterialSlotResolution::Ready(s) => s,
                        MaterialSlotResolution::MissingTextures(missing) => {
                            record_urgent_reupload_paths(missing);
                            continue;
                        }
                    };
                    cmd_list.RSSetScissorRects(&[RECT {
                        left: sc_left,
                        top: sc_top,
                        right: sc_right,
                        bottom: sc_bottom,
                    }]);
                    let (s1, m1) = (slots.slot1, slots.mode1);
                    let (s2, m2) = (slots.slot2, slots.mode2);
                    let (s3, m3) = (slots.slot3, slots.mode3);
                    let (s4, m4) = (slots.slot4, slots.mode4);
                    let (std, mtd) = (slots.slot_td, slots.mode_td);
                    let is_fast1 = !dec.is_telegraph
                        && (m1 > 0.5 && m2 < 0.5 && m3 < 0.5 && m4 < 0.5 && mtd < 0.5);

                    if !bound_decal_rs {
                        cmd_list.SetGraphicsRootSignature(&renderer.decal_root_sig);
                        cmd_list.SetGraphicsRootDescriptorTable(
                            1,
                            renderer.gpu_handle_for_slot(DEPTH_SRV_SLOT),
                        );
                        bound_decal_rs = true;
                    }
                    let pso_key = (active_blend, is_fast1);
                    if cur_decal_pso != Some(pso_key) {
                        if let Some(pso) = renderer.decal_psos.get(&pso_key) {
                            cmd_list.SetPipelineState(pso);
                            cur_decal_pso = Some(pso_key);
                        } else {
                            continue;
                        }
                    }

                    if first_bounds.is_none() {
                        first_bounds = Some(bounds);
                        let c_w = dec.box_world.w_axis.truncate();
                        let rel_c = c_w - rb.cam_pos;
                        first_rel_center = Some(rel_c.to_array());
                        let clip = sub.view_proj * c_w.extend(1.0);
                        if clip.w > 1e-4 {
                            let ndc_x = clip.x / clip.w;
                            let ndc_y = clip.y / clip.w;
                            let ndc_z = clip.z / clip.w;
                            let ray = rb.view_fwd + rb.right_tan_x * ndc_x + rb.up_tan_y * ndc_y;
                            let vz = rb.depth_params[0] / (ndc_z + rb.depth_params[2]).max(1e-7);
                            let back_rel = ray * vz;
                            let lp = inv_box_rel.transform_point3(back_rel);
                            first_rt_err = Some((back_rel - rel_c).length() + lp.length());
                        }
                    }

                    let (s0, c0) = dec.uv1_xform.rot_rad.sin_cos();
                    let (s1r, c1r) = dec.uv2_xform.rot_rad.sin_cos();
                    let (s2r, c2r) = dec.uv3_xform.rot_rad.sin_cos();
                    let (s3r, c3r) = dec.uv4_xform.rot_rad.sin_cos();
                    let (s4r, c4r) = dec.uv_td_xform.rot_rad.sin_cos();

                    let box_mvp = build_decal_box_mvp(dec.box_world, sub.view_proj, &rb);
                    let p_root = Vec3::from_array(sub.player_pos) - rb.cam_pos;
                    let p_torso = Vec3::from_array(sub.player_torso_pos) - rb.cam_pos;
                    let p_active = if p_root.is_finite() && p_torso.is_finite() { 1.0 } else { 0.0 };
                    let (target_rel, enemy_excl_axis, enemy_excl_bounds) =
                        if let Some(ex) = dec.enemy_exclusion.or(sub.target_exclusion) {
                            let tr = ex.root_pos - rb.cam_pos;
                            let ef = Vec3::new(ex.forward.x, 0.0, ex.forward.z).normalize_or_zero();
                            let ef = if ef.length_squared() > 1e-4 { ef } else { Vec3::NEG_Z };
                            if tr.is_finite() && ex.radius > 0.1 {
                                let band_h = if dec.is_telegraph { 0.62 } else { 0.0 };
                                (
                                    [tr.x, tr.y, tr.z, ex.radius],
                                    [ef.x, 0.0, ef.z, ex.half_length.max(0.0)],
                                    [ex.height_max.max(2.6), ex.fwd_shift, band_h, tr.y],
                                )
                            } else {
                                ([0.0; 4], [0.0, 0.0, -1.0, 0.0], [3.2, 0.0, 0.0, 0.0])
                            }
                        } else if let Some(tc) = sub.target_capsule {
                            let tr = Vec3::new(tc[0], tc[1], tc[2]) - rb.cam_pos;
                            if tr.is_finite() && tc[3] > 0.1 {
                                (
                                    [tr.x, tr.y, tr.z, tc[3]],
                                    [0.0, 0.0, -1.0, 0.0],
                                    [3.2, 0.0, if dec.is_telegraph { 0.62 } else { 0.0 }, tr.y],
                                )
                            } else {
                                ([0.0; 4], [0.0, 0.0, -1.0, 0.0], [3.2, 0.0, 0.0, 0.0])
                            }
                        } else {
                            ([0.0; 4], [0.0, 0.0, -1.0, 0.0], [3.2, 0.0, 0.0, 0.0])
                        };

                    let uv_ss_data = if dec.is_telegraph {
                        [
                            dec.telegraph_params,
                            dec.telegraph_colors[0],
                            dec.telegraph_colors[1],
                            dec.telegraph_colors[2],
                            [0.0; 4],
                        ]
                    } else {
                        [
                            [dec.uv1_xform.scale[0], dec.uv1_xform.scale[1], dec.uv1_xform.scroll[0], dec.uv1_xform.scroll[1]],
                            [dec.uv2_xform.scale[0], dec.uv2_xform.scale[1], dec.uv2_xform.scroll[0], dec.uv2_xform.scroll[1]],
                            [dec.uv3_xform.scale[0], dec.uv3_xform.scale[1], dec.uv3_xform.scroll[0], dec.uv3_xform.scroll[1]],
                            [dec.uv4_xform.scale[0], dec.uv4_xform.scale[1], dec.uv4_xform.scroll[0], dec.uv4_xform.scroll[1]],
                            [dec.uv_td_xform.scale[0], dec.uv_td_xform.scale[1], dec.uv_td_xform.scroll[0], dec.uv_td_xform.scroll[1]],
                        ]
                    };

                    let cb = AvfxDecalCB {
                        inv_box_rel: inv_box_rel.to_cols_array_2d(),
                        box_mvp: box_mvp.to_cols_array_2d(),
                        cam_fwd: [rb.view_fwd.x, rb.view_fwd.y, rb.view_fwd.z, 0.0],
                        cam_right_tan: [rb.right_tan_x.x, rb.right_tan_x.y, rb.right_tan_x.z, 0.0],
                        cam_up_tan: [rb.up_tan_y.x, rb.up_tan_y.y, rb.up_tan_y.z, 0.0],
                        depth_params: rb.depth_params,
                        params: [inv_w, inv_h, 0.0, 0.0],
                        player_root_rel: [p_root.x, p_root.y, p_root.z, p_active],
                        player_torso_rel: [p_torso.x, p_torso.y, p_torso.z, 0.0],
                        target_rel,
                        enemy_excl_axis,
                        enemy_excl_bounds,
                        color: dec.color,
                        decal_params: [
                            if dec.is_caster_light {
                                -1.0
                            } else if dec.is_telegraph {
                                dec.telegraph_shape_code.max(2.0)
                            } else if dec.is_ring {
                                1.0
                            } else {
                                0.0
                            },
                            dec.ring_width,
                            dec.ring_fan,
                            if sub.decal_debug { 1.0 } else { 0.0 },
                        ],
                        mat_flags: [
                            m1,
                            if dec.color_to_alpha_1 { 1.0 } else { 0.0 },
                            m2,
                            if dec.color_to_alpha_2 { 1.0 } else { 0.0 },
                        ],
                        mat_flags2: [
                            m3,
                            if dec.color_to_alpha_3 { 1.0 } else { 0.0 },
                            dec.tc2_ch_mode as f32,
                            dec.tc3_ch_mode as f32,
                        ],
                        mat_flags3: [
                            m4,
                            if dec.color_to_alpha_4 { 1.0 } else { 0.0 },
                            dec.tc4_ch_mode as f32,
                            mtd,
                        ],
                        mat_flags4: [dec.td_power, dec.td_affect_mask as f32, 0.0, 0.0],
                        uv_ss: uv_ss_data,
                        uv_rot01: [c0, s0, c1r, s1r],
                        uv_rot23: [c2r, s2r, c3r, s3r],
                        uv_rot4: [
                            c4r,
                            s4r,
                            if dec.is_target_ring { 1.0 } else { 0.0 },
                            dec.telegraph_time_secs,
                        ],
                    };

                    let offset = decal_idx * DECAL_CB_STRIDE;
                    ptr::write(cb_base_ptr.add(offset) as *mut AvfxDecalCB, cb);

                    cmd_list.SetGraphicsRootConstantBufferView(0, cb_base_gpu + offset as u64);
                    cmd_list.SetGraphicsRootDescriptorTable(2, renderer.gpu_handle_for_slot(s1));
                    cmd_list.SetGraphicsRootDescriptorTable(7, renderer.gpu_sampler_handle(dec.uv1_mode));
                    if !is_fast1 {
                        cmd_list.SetGraphicsRootDescriptorTable(3, renderer.gpu_handle_for_slot(s2));
                        cmd_list.SetGraphicsRootDescriptorTable(4, renderer.gpu_handle_for_slot(s3));
                        cmd_list.SetGraphicsRootDescriptorTable(5, renderer.gpu_handle_for_slot(s4));
                        cmd_list.SetGraphicsRootDescriptorTable(6, renderer.gpu_handle_for_slot(std));
                        cmd_list.SetGraphicsRootDescriptorTable(8, renderer.gpu_sampler_handle(dec.uv2_mode));
                        cmd_list.SetGraphicsRootDescriptorTable(9, renderer.gpu_sampler_handle(dec.uv3_mode));
                        cmd_list.SetGraphicsRootDescriptorTable(10, renderer.gpu_sampler_handle(dec.uv4_mode));
                        cmd_list.SetGraphicsRootDescriptorTable(11, renderer.gpu_sampler_handle(dec.td_mode));
                    }
                    cmd_list.DrawInstanced(36, 1, 0, 0);
                    decal_idx += 1;
                    decal_draws += 1;
                    draw_calls += 1;
                }
            }
        }

        // Pass B: Standard 3D AVFX Geometry
        if has_geom && vtx_count > 0 {
            cmd_list.RSSetScissorRects(&[RECT {
                left: 0,
                top: 0,
                right: rt_w as i32,
                bottom: rt_h as i32,
            }]);
            let vp_cols = sub.view_proj.to_cols_array_2d();
            let mut bound_geom_rs = false;
            let mut cur_pso: Option<(AvfxBlendMode, GeomShaderTier)> = None;

            for batch in &sub.batches {
                if batch.vertex_count == 0
                    || (batch.start_vertex as usize) + (batch.vertex_count as usize) > vtx_count
                {
                    continue;
                }

                let (slots, tier) = match resolve_geom_batch_routing_with_td(
                    &batch.tex1_path,
                    batch.uv1_mode,
                    &batch.tex2_path,
                    batch.uv2_mode,
                    &batch.tex3_path,
                    batch.uv3_mode,
                    &batch.tex4_path,
                    batch.uv4_mode,
                    &batch.td_path,
                    batch.td_mode,
                    batch.td_power,
                    batch.td_affect_mask,
                    |s| renderer.tex_cache.lookup_slot(s, frame_index),
                ) {
                    Ok(resolved) => resolved,
                    Err(missing) => {
                        record_urgent_reupload_paths(missing);
                        continue;
                    }
                };
                let (slot1, tex1_mode) = (slots.slot1, slots.mode1);
                let (slot2, tex2_mode) = (slots.slot2, slots.mode2);
                let (slot3, tex3_mode) = (slots.slot3, slots.mode3);
                let (slot4, tex4_mode) = (slots.slot4, slots.mode4);
                let (slot_td, td_mode) = (slots.slot_td, slots.mode_td);
                let tc1_flags = (if batch.color_to_alpha_1 { 1 } else { 0 })
                    | (if batch.tc1_color_none
                        || (batch.blend_mode == AvfxBlendMode::Multiply && batch.color_to_alpha_1)
                    {
                        2
                    } else {
                        0
                    })
                    | (if batch.tc1_alpha_none { 4 } else { 0 });
                let tier = specialize_geom_shader_tier(
                    tier,
                    tc1_flags,
                    batch.color_to_alpha_2,
                    batch.tc2_ch_mode,
                );
                let pso_key = (batch.blend_mode, tier);
                let Some(pso) = renderer.psos.get(&pso_key) else {
                    continue;
                };
                if !bound_geom_rs {
                    cmd_list.SetGraphicsRootSignature(&renderer.root_signature);
                    cmd_list.SetGraphicsRootDescriptorTable(
                        1,
                        renderer.gpu_handle_for_slot(DEPTH_SRV_SLOT),
                    );
                    cmd_list.IASetVertexBuffers(
                        0,
                        Some(&[D3D12_VERTEX_BUFFER_VIEW {
                            BufferLocation: renderer.vb_slots[slot].GetGPUVirtualAddress(),
                            SizeInBytes: (vtx_count * mem::size_of::<AvfxVertex>()) as u32,
                            StrideInBytes: mem::size_of::<AvfxVertex>() as u32,
                        }]),
                    );
                    bound_geom_rs = true;
                }
                if cur_pso != Some(pso_key) {
                    cmd_list.SetPipelineState(pso);
                    cur_pso = Some(pso_key);
                }

                // Native `DsSp=1` uses 0.45m smooth depth feather; non-DsSp glowing slashes get a
                // subtle 0.10m micro-feather so 3D slash planes bisecting an enemy's shaggy fur or
                // armor never produce harsh 1-bit speckled Z-cutouts.
                let soft_fade_m = if batch.soft_particle { 0.45f32 } else { 0.10f32 };
                let near_plane = sub
                    .ray_basis
                    .map(|rb| rb.depth_params[0].abs().max(0.01))
                    .unwrap_or(0.0501);
                let constants = AvfxConstants {
                    view_proj: vp_cols,
                    params: [inv_w, inv_h, sub.depth_bias, occlusion_flag],
                    mat_flags: [
                        tex1_mode,
                        tc1_flags as f32,
                        tex2_mode,
                        if batch.color_to_alpha_2 { 1.0 } else { 0.0 },
                    ],
                    mat_flags2: [
                        tex3_mode,
                        if batch.color_to_alpha_3 { 1.0 } else { 0.0 },
                        batch.tc2_ch_mode as f32,
                        batch.tc3_ch_mode as f32,
                    ],
                    mat_flags3: [
                        tex4_mode,
                        if batch.color_to_alpha_4 { 1.0 } else { 0.0 },
                        batch.tc4_ch_mode as f32,
                        td_mode,
                    ],
                    mat_flags4: [
                        batch.td_power,
                        batch.td_affect_mask as f32,
                        soft_fade_m,
                        near_plane,
                    ],
                    td_scale_inv: [
                        batch.td_uv1_scale_inv[0],
                        batch.td_uv1_scale_inv[1],
                        batch.td_uv2_scale_inv[0],
                        batch.td_uv2_scale_inv[1],
                    ],
                };
                cmd_list.SetGraphicsRoot32BitConstants(
                    0,
                    40,
                    &constants as *const AvfxConstants as *const c_void,
                    0,
                );
                match tier {
                    GeomShaderTier::Untex => {}
                    GeomShaderTier::Fast1Plain | GeomShaderTier::Fast1 => {
                        cmd_list.SetGraphicsRootDescriptorTable(2, renderer.gpu_handle_for_slot(slot1));
                        cmd_list.SetGraphicsRootDescriptorTable(7, renderer.gpu_sampler_handle(batch.uv1_mode));
                    }
                    GeomShaderTier::Fast1Td => {
                        cmd_list.SetGraphicsRootDescriptorTable(2, renderer.gpu_handle_for_slot(slot1));
                        cmd_list.SetGraphicsRootDescriptorTable(6, renderer.gpu_handle_for_slot(slot_td));
                        cmd_list.SetGraphicsRootDescriptorTable(7, renderer.gpu_sampler_handle(batch.uv1_mode));
                        cmd_list.SetGraphicsRootDescriptorTable(11, renderer.gpu_sampler_handle(batch.td_mode));
                    }
                    GeomShaderTier::Fast2 => {
                        cmd_list.SetGraphicsRootDescriptorTable(2, renderer.gpu_handle_for_slot(slot1));
                        cmd_list.SetGraphicsRootDescriptorTable(3, renderer.gpu_handle_for_slot(slot2));
                        cmd_list.SetGraphicsRootDescriptorTable(7, renderer.gpu_sampler_handle(batch.uv1_mode));
                        cmd_list.SetGraphicsRootDescriptorTable(8, renderer.gpu_sampler_handle(batch.uv2_mode));
                    }
                    GeomShaderTier::Fast2TdTc1PlainMul
                    | GeomShaderTier::Fast2TdTc1Mask
                    | GeomShaderTier::Fast2TdTc1Only
                    | GeomShaderTier::Fast2TdTc2PlainMul
                    | GeomShaderTier::Fast2TdTc2Only
                    | GeomShaderTier::Fast2TdPlainMul
                    | GeomShaderTier::Fast2Td => {
                        cmd_list.SetGraphicsRootDescriptorTable(2, renderer.gpu_handle_for_slot(slot1));
                        cmd_list.SetGraphicsRootDescriptorTable(3, renderer.gpu_handle_for_slot(slot2));
                        cmd_list.SetGraphicsRootDescriptorTable(6, renderer.gpu_handle_for_slot(slot_td));
                        cmd_list.SetGraphicsRootDescriptorTable(7, renderer.gpu_sampler_handle(batch.uv1_mode));
                        cmd_list.SetGraphicsRootDescriptorTable(8, renderer.gpu_sampler_handle(batch.uv2_mode));
                        cmd_list.SetGraphicsRootDescriptorTable(11, renderer.gpu_sampler_handle(batch.td_mode));
                    }
                    GeomShaderTier::Uber => {
                        cmd_list.SetGraphicsRootDescriptorTable(2, renderer.gpu_handle_for_slot(slot1));
                        cmd_list.SetGraphicsRootDescriptorTable(3, renderer.gpu_handle_for_slot(slot2));
                        cmd_list.SetGraphicsRootDescriptorTable(4, renderer.gpu_handle_for_slot(slot3));
                        cmd_list.SetGraphicsRootDescriptorTable(5, renderer.gpu_handle_for_slot(slot4));
                        cmd_list.SetGraphicsRootDescriptorTable(6, renderer.gpu_handle_for_slot(slot_td));
                        cmd_list.SetGraphicsRootDescriptorTable(7, renderer.gpu_sampler_handle(batch.uv1_mode));
                        cmd_list.SetGraphicsRootDescriptorTable(8, renderer.gpu_sampler_handle(batch.uv2_mode));
                        cmd_list.SetGraphicsRootDescriptorTable(9, renderer.gpu_sampler_handle(batch.uv3_mode));
                        cmd_list.SetGraphicsRootDescriptorTable(10, renderer.gpu_sampler_handle(batch.uv4_mode));
                        cmd_list.SetGraphicsRootDescriptorTable(11, renderer.gpu_sampler_handle(batch.td_mode));
                    }
                }

                cmd_list.DrawInstanced(batch.vertex_count, 1, batch.start_vertex, 0);
                draw_calls += 1;
            }
        }
    }

    if has_decals && has_depth {
        if let Some(rb) = sub.ray_basis {
            if decal_diag_frames == 0 || decal_diag_frames % 180 == 0 {
                let dinfo = crate::d3d12_hooks::current_depth_info();
                logging::log_info(&format!(
                    "PassA DecalDiag: submitted={} drawn={} debug={} rt={}x{} depth_raw=0x{:x} clears={} stale={}f near={:.4} far={:.1} bounds={:?} rel_center={:?} ray_rt_err={:?}m",
                    sub.decals.len(),
                    decal_draws,
                    sub.decal_debug,
                    rt_w,
                    rt_h,
                    renderer.bound_depth_raw,
                    dinfo.clear_count,
                    dinfo.clear_age_frames,
                    rb.near,
                    rb.far,
                    first_bounds,
                    first_rel_center,
                    first_rt_err
                ));
            }
            decal_diag_frames = decal_diag_frames.wrapping_add(1);
        }
    }

    let tex_stats = renderer.tex_cache.stats();
    renderer.decal_diag_frames = decal_diag_frames;

    if let Some(mut st) = LAST_STATS.try_lock() {
        *st = AvfxRenderStats {
            last_draw_calls: draw_calls,
            last_decal_draws: decal_draws,
            last_vertex_count: vtx_count as u32,
            vb_overflow_count,
            tex_cache: tex_stats,
        };
    }
}

#[cfg(test)]
#[path = "renderer_tests.rs"]
mod tests;
