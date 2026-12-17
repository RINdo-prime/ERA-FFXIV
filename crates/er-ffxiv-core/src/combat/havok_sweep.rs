//! Zero-MinHook, zero-TLS Elden Ring 1.16 Havok `hkaAnimation` + `hkaDefaultAnimatedReferenceFrame`
//! real-time hitbox sweep trajectory sampler (`W06d` Gate a/b).
//!
//! Verified directly against `eldenring.exe` 1.16 (SHA-256 `f9118fea...`):
//! - `TaeAnimEntry` (`hvk_anim + 0xa0`, stride `0x48`):
//!   - `+0x08`: `*const hkaAnimationBinding` (`RVA 0x3c4abf`)
//! - `hkaAnimationBinding`:
//!   - `+0x20`: `m_animation: *const hkaAnimation` (`RVA 0x3c4ac8`)
//!   - `+0x28`: `m_transformTrackToBoneIndices.m_data: *const i16`, `+0x30`: `m_size: i32`
//!   - `+0x58`: `m_blendHint: u8` (`0 = Normal`, `1 = Additive`, `RVA 0x26518c`)
//! - `hkaAnimation`:
//!   - `+0x00`: `vtable` (whitelisted: Spline `0x2da16e0`, Interleaved `0x2d9e0f0`; Quantized `0x2da2058` safely skipped)
//!   - `+0x1c`: `m_duration: f32`, `+0x20`: `m_numberOfTransformTracks: i32`
//!   - `+0x28`: `m_extractedMotion: *const hkaDefaultAnimatedReferenceFrame` (`RVA 0x1665d40`)
//! - `hkaAnimation::vtable[4]` (`samplePartialTracks` — ER 1.16 packed spline `.hkx` strips
//!   `m_transformOffsets` at `+0x80` to NULL so `vtable[5] sampleIndividualTransformTracks` crashes;
//!   `vtable[4]` never touches `+0x80` and only calls `TlsGetValue` with a NULL-safe branch):
//!   - `hkaSplineCompressedAnimation`: `RVA 0x16756b0` (`gs_tls=0`, NULL-safe `TlsGetValue` only)
//!   - `hkaInterleavedUncompressedAnimation`: `RVA 0x167c000` (`gs_tls=0`, NULL-safe `TlsGetValue` only)
//! - `hkaDefaultAnimatedReferenceFrame` (`vtable = 0x2da1200`):
//!   - `+0x40`: `m_duration: f32`, `+0x48`: `m_referenceFrameSamples.m_data: *const [f32; 4]`, `+0x50`: `m_size: i32`
//! - `ChrIns + 0x398` (`anim_pose_importer`) & `+0x3a8` (`model_pose_importer`):
//!   - `+0x48`: embedded `hkaPose` -> `+0x00`: `*const hkaSkeleton`
//!   - `hkaSkeleton`: `+0x20/+0x28 m_parentIndices`, `+0x30/+0x38 m_bones (stride 16B)`, `+0x40/+0x48 m_referencePose`

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem;
use std::ptr;
use std::sync::OnceLock;

use eldenring::cs::ChrIns;
use glam::{Mat3, Mat4, Quat, Vec2, Vec3};
use windows::core::PCSTR;
use windows::Win32::System::LibraryLoader::GetModuleHandleA;

use crate::combat::target::safe_owned_ref;
use crate::logging;
use crate::skeleton::{self, unpack_f32_model_matrix, EnemyFlverBoneTable};

/// Elden Ring left-handed world horizontal right vector (`+Y × fwd`), matching `CSCamera`
/// (`det = +1.0`) and `skeleton::build_orthonormal_basis_mat4`.
///
/// Example: when facing `-Z` (ER identity orientation), `+right = (-1, 0, 0) = -X` (character's
/// right hand), while `+X` is character left.
#[inline]
pub fn er_horizontal_right(fwd: Vec3) -> Vec3 {
    let f = Vec3::new(fwd.x, 0.0, fwd.z).normalize_or_zero();
    let f = if f.length_squared() > 1e-4 {
        f
    } else {
        Vec3::NEG_Z
    };
    Vec3::Y.cross(f).normalize_or_zero()
}

/// Verified Elden Ring 1.16 Havok RVAs & 8-byte function prologues.
const RVA_HKA_SPLINE_VTABLE: usize = 0x2da16e0;
const RVA_HKA_INTERLEAVED_VTABLE: usize = 0x2d9e0f0;
const RVA_HKA_DEFAULT_REF_FRAME_VTABLE: usize = 0x2da1200;
/// Verified `CSFD4LocationAnimSkeletonToMdlObjIdxModifier` VMT (`ChrIns + 0x3B0`, `RVA 0x00b458b0`).
const RVA_ANIM_SKEL_TO_MDL_MODIFIER_VTABLE: usize = 0x02b7_1290;

const RVA_HKA_SPLINE_SAMPLE_PARTIAL: usize = 0x16756b0;
const PROLOGUE_HKA_SPLINE_SAMPLE_PARTIAL: [u8; 8] =
    [0x48, 0x89, 0x5c, 0x24, 0x20, 0x44, 0x89, 0x44];

const RVA_HKA_INTERLEAVED_SAMPLE_PARTIAL: usize = 0x167c000;
const PROLOGUE_HKA_INTERLEAVED_SAMPLE_PARTIAL: [u8; 8] =
    [0x48, 0x8b, 0xc4, 0x56, 0x48, 0x81, 0xec, 0xa0];

/// Number of evenly-spaced temporal samples across `[start_time, end_time]` on cache miss.
pub const SWEEP_SAMPLE_COUNT: usize = 9;
/// Hard safety cap on unique ancestor bones evaluated per animation sweep.
const MAX_ANCESTOR_BONES: usize = 64;
/// Hard safety cap on skeleton bone count.
const MAX_SKELETON_BONES: usize = 1024;
/// Hard safety cap on root-motion samples copied into cache.
const MAX_ROOT_MOTION_SAMPLES: usize = 512;

/// 16-byte aligned 48-byte Havok `hkQsTransform` ABI layout (`translation`, `rotation_xyzw`, `scale`).
#[repr(C, align(16))]
#[derive(Debug, Clone, Copy)]
pub struct HkQsTransform {
    pub trans: [f32; 4],
    pub rot: [f32; 4],
    pub scale: [f32; 4],
}

impl Default for HkQsTransform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl HkQsTransform {
    pub const IDENTITY: Self = Self {
        trans: [0.0, 0.0, 0.0, 0.0],
        rot: [0.0, 0.0, 0.0, 1.0],
        scale: [1.0, 1.0, 1.0, 0.0],
    };

    /// Convert to a sanitized `Mat4` (returns `None` if translation/rotation are non-finite).
    #[inline]
    pub fn to_mat4(self) -> Option<Mat4> {
        if !(self.trans[0].is_finite()
            && self.trans[1].is_finite()
            && self.trans[2].is_finite()
            && self.rot[0].is_finite()
            && self.rot[1].is_finite()
            && self.rot[2].is_finite()
            && self.rot[3].is_finite())
        {
            return None;
        }
        let q_raw = Quat::from_xyzw(self.rot[0], self.rot[1], self.rot[2], self.rot[3]);
        let q = if q_raw.length_squared() > 1e-8 {
            q_raw.normalize()
        } else {
            Quat::IDENTITY
        };
        let sx = if self.scale[0].is_finite() && self.scale[0].abs() > 1e-3 && self.scale[0].abs() < 20.0 {
            self.scale[0]
        } else {
            1.0
        };
        let sy = if self.scale[1].is_finite() && self.scale[1].abs() > 1e-3 && self.scale[1].abs() < 20.0 {
            self.scale[1]
        } else {
            1.0
        };
        let sz = if self.scale[2].is_finite() && self.scale[2].abs() > 1e-3 && self.scale[2].abs() < 20.0 {
            self.scale[2]
        } else {
            1.0
        };
        let t = Vec3::new(self.trans[0], self.trans[1], self.trans[2]);
        Some(Mat4::from_scale_rotation_translation(Vec3::new(sx, sy, sz), q, t))
    }

    /// Compose Havok additive track delta onto a reference pose (`m_blendHint == 1`).
    #[inline]
    pub fn mul_additive(reference: Self, delta: Self) -> Self {
        let qr = Quat::from_xyzw(reference.rot[0], reference.rot[1], reference.rot[2], reference.rot[3]);
        let qd = Quat::from_xyzw(delta.rot[0], delta.rot[1], delta.rot[2], delta.rot[3]);
        let qr = if qr.length_squared() > 1e-8 { qr.normalize() } else { Quat::IDENTITY };
        let qd = if qd.length_squared() > 1e-8 { qd.normalize() } else { Quat::IDENTITY };
        let q = (qr * qd).normalize();
        Self {
            trans: [
                reference.trans[0] + delta.trans[0],
                reference.trans[1] + delta.trans[1],
                reference.trans[2] + delta.trans[2],
                0.0,
            ],
            rot: [q.x, q.y, q.z, q.w],
            scale: [
                reference.scale[0] * delta.scale[0],
                reference.scale[1] * delta.scale[1],
                reference.scale[2] * delta.scale[2],
                0.0,
            ],
        }
    }
}

type SamplePartialTracksFn = unsafe extern "C" fn(
    this: *const c_void,
    time: f32,
    max_num_transform_tracks: u32,
    transform_tracks_out: *mut HkQsTransform,
    max_num_float_tracks: u32,
    float_tracks_out: *mut f32,
);

#[derive(Clone, Copy)]
struct VerifiedHavokAbis {
    exe_base: usize,
    spline_vtable: usize,
    interleaved_vtable: usize,
    ref_frame_vtable: usize,
    anim_to_mdl_vtable: usize,
    spline_sample_partial: SamplePartialTracksFn,
    interleaved_sample_partial: SamplePartialTracksFn,
}

static VERIFIED_HAVOK_ABIS: OnceLock<Option<VerifiedHavokAbis>> = OnceLock::new();

fn verified_havok_abis() -> Option<VerifiedHavokAbis> {
    *VERIFIED_HAVOK_ABIS.get_or_init(|| unsafe { resolve_verified_havok_abis() })
}

unsafe fn resolve_verified_havok_abis() -> Option<VerifiedHavokAbis> {
    let base = GetModuleHandleA(PCSTR(ptr::null())).ok()?.0 as usize;
    if base < 0x10000 {
        return None;
    }
    let va_spline_fn = base.checked_add(RVA_HKA_SPLINE_SAMPLE_PARTIAL)?;
    let va_interleaved_fn = base.checked_add(RVA_HKA_INTERLEAVED_SAMPLE_PARTIAL)?;
    if ptr::read_unaligned(va_spline_fn as *const [u8; 8]) != PROLOGUE_HKA_SPLINE_SAMPLE_PARTIAL {
        return None;
    }
    if ptr::read_unaligned(va_interleaved_fn as *const [u8; 8])
        != PROLOGUE_HKA_INTERLEAVED_SAMPLE_PARTIAL
    {
        return None;
    }
    Some(VerifiedHavokAbis {
        exe_base: base,
        spline_vtable: base.checked_add(RVA_HKA_SPLINE_VTABLE)?,
        interleaved_vtable: base.checked_add(RVA_HKA_INTERLEAVED_VTABLE)?,
        ref_frame_vtable: base.checked_add(RVA_HKA_DEFAULT_REF_FRAME_VTABLE)?,
        anim_to_mdl_vtable: base.checked_add(RVA_ANIM_SKEL_TO_MDL_MODIFIER_VTABLE)?,
        spline_sample_partial: mem::transmute::<usize, SamplePartialTracksFn>(va_spline_fn),
        interleaved_sample_partial: mem::transmute::<usize, SamplePartialTracksFn>(
            va_interleaved_fn,
        ),
    })
}

/// Source provenance tag for telemetry & `[F10]` diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SweepSourceKind {
    /// Sampled directly from Elden Ring 1.16 in-memory `hkaAnimation` + `hkaDefaultAnimatedReferenceFrame`.
    HavokRealTime,
    /// Learned from real live FLVER DummyPoly capsules observed during a previous active hit window.
    LiveObserved,
    /// Instantaneous live FLVER DummyPoly / Param fallback (first encounter when Havok track unavailable).
    InstantFallback,
}

impl SweepSourceKind {
    pub const fn short_tag(self) -> &'static str {
        match self {
            Self::HavokRealTime => "HavokFK",
            Self::LiveObserved => "LiveObs",
            Self::InstantFallback => "LiveDmy",
        }
    }
}

/// Single capsule sample in Havok character-local model space at time `time_s`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelSpaceCapsuleSample {
    pub time_s: f32,
    pub sample_idx: u8,
    pub capsule_slot: u8,
    pub p1_model: Vec3,
    pub p2_model: Vec3,
    pub radius: f32,
}

/// Capsule sample transformed into canonical horizontal enemy space (`+X=right, +Y=up, +Z=fwd`)
/// relative to the enemy's live position and facing at `t_now`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LocalSweptCapsule {
    pub p1: Vec3,
    pub p2: Vec3,
    pub radius: f32,
    pub sample_idx: u8,
    pub capsule_slot: u8,
}

/// Cached temporal sweep trajectory & extracted root-motion curve for 1 attack window.
#[derive(Debug, Clone)]
pub struct CachedSweepTrack {
    pub source: SweepSourceKind,
    pub window_start: f32,
    pub window_end: f32,
    /// Model-space -> canonical `(right = Y×fwd, up = +Y, fwd)` 3x3 linear matrix calibrated
    /// from un-eased `ChrCtrl::physics_model_matrix` + `ChrCtrl::model_matrix` scale.
    pub model_to_canon: Mat3,
    /// Sampled capsules in Havok model space across `[window_start, window_end]`.
    pub samples: Vec<ModelSpaceCapsuleSample>,
    /// Extracted root-motion samples `[x, y, z, yaw]` from `hkaDefaultAnimatedReferenceFrame`.
    pub root_motion_samples: Vec<[f32; 4]>,
    pub root_motion_duration: f32,
    /// Real `hkaDefaultAnimatedReferenceFrame::m_up` (`+0x20`) passed to `hkQuaternion::setAxisAngle`
    /// inside `eldenring.exe` `RVA 0x167b8d0` (`getReferenceFrame`).
    pub root_motion_up: Vec3,
    /// Real `hkaDefaultAnimatedReferenceFrame::m_forward` (`+0x30`, diagnostic metadata).
    pub root_motion_forward: Vec3,
}

/// Result of evaluating a cached sweep trajectory at `t_now`, including window-midpoint character
/// root pivot `(pivot_xz, pivot_yaw)` in canonical space for accurate polar ConeFan/Donut fitting
/// on lunging/charging weapon sweeps (`W06d-R2`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct EvaluatedSweepEnvelope {
    pub root_travel_m: f32,
    pub root_disp_canon: Vec3,
    pub pivot_xz: Vec2,
    pub pivot_yaw: f32,
}

impl CachedSweepTrack {
    #[inline]
    fn sanitized_rm_up(&self) -> Vec3 {
        if self.root_motion_up.is_finite() && self.root_motion_up.length_squared() > 0.25 {
            self.root_motion_up.normalize()
        } else {
            Vec3::Y
        }
    }

    /// Evaluate all cached sweep capsules in canonical horizontal enemy space (`+X=right, +Y=up, +Z=fwd`)
    /// relative to the enemy's live pose at `t_now`, accounting for future extracted root motion
    /// `(ref_frame(t_k) - ref_frame(t_now))` using the real `m_up` axis from `hkaDefaultAnimatedReferenceFrame`!
    pub fn evaluate_at_time(
        &self,
        t_now: f32,
        out: &mut Vec<LocalSweptCapsule>,
    ) -> EvaluatedSweepEnvelope {
        out.clear();
        if self.samples.is_empty() {
            return EvaluatedSweepEnvelope::default();
        }

        let has_rm = self.root_motion_samples.len() >= 2 && self.root_motion_duration > 1e-4;
        let rm_up = self.sanitized_rm_up();
        let (now_pos_m, now_yaw) = if has_rm {
            sample_default_ref_frame(
                &self.root_motion_samples,
                self.root_motion_duration,
                t_now,
            )
        } else {
            (Vec3::ZERO, 0.0)
        };
        let inv_now_rot = Quat::from_axis_angle(rm_up, -now_yaw);

        let (start_pos_m, _) = if has_rm {
            sample_default_ref_frame(
                &self.root_motion_samples,
                self.root_motion_duration,
                self.window_start,
            )
        } else {
            (Vec3::ZERO, 0.0)
        };
        let (end_pos_m, _) = if has_rm {
            sample_default_ref_frame(
                &self.root_motion_samples,
                self.root_motion_duration,
                self.window_end,
            )
        } else {
            (Vec3::ZERO, 0.0)
        };
        let win_delta_m = inv_now_rot * (end_pos_m - start_pos_m);
        let win_delta_canon = self.model_to_canon * win_delta_m;
        let root_travel_m = (win_delta_canon.x * win_delta_canon.x
            + win_delta_canon.z * win_delta_canon.z)
            .sqrt();

        // Compute window-midpoint character root pivot `(pivot_xz, pivot_yaw)` relative to `t_now`
        let (pivot_xz, pivot_yaw) = if has_rm {
            let t_mid = 0.5 * (self.window_start + self.window_end);
            let (mid_pos_m, mid_yaw) = sample_default_ref_frame(
                &self.root_motion_samples,
                self.root_motion_duration,
                t_mid,
            );
            let mid_shift_canon = self.model_to_canon * (inv_now_rot * (mid_pos_m - now_pos_m));
            let p_xz = if mid_shift_canon.x.is_finite() && mid_shift_canon.z.is_finite() {
                Vec2::new(mid_shift_canon.x, mid_shift_canon.z)
            } else {
                Vec2::ZERO
            };
            let det = self.model_to_canon.determinant();
            let model_fwd_m = if det.is_finite() && det.abs() > 1e-4 {
                let f = self.model_to_canon.inverse() * Vec3::Z;
                if f.is_finite() && f.length_squared() > 1e-4 {
                    f.normalize()
                } else {
                    Vec3::NEG_Z
                }
            } else {
                Vec3::NEG_Z
            };
            let rel_mid_rot = Quat::from_axis_angle(rm_up, mid_yaw - now_yaw);
            let fwd_c = self.model_to_canon * (rel_mid_rot * model_fwd_m);
            let p_yaw = if fwd_c.x.is_finite()
                && fwd_c.z.is_finite()
                && (fwd_c.x * fwd_c.x + fwd_c.z * fwd_c.z) > 1e-4
            {
                fwd_c.x.atan2(fwd_c.z)
            } else {
                0.0
            };
            (p_xz, p_yaw)
        } else {
            (Vec2::ZERO, 0.0)
        };

        for s in &self.samples {
            let (p1_m, p2_m) = if has_rm {
                let (rm_pos, rm_yaw) = sample_default_ref_frame(
                    &self.root_motion_samples,
                    self.root_motion_duration,
                    s.time_s,
                );
                let rel_rot = Quat::from_axis_angle(rm_up, rm_yaw - now_yaw);
                let rel_shift = inv_now_rot * (rm_pos - now_pos_m);
                (
                    rel_rot * s.p1_model + rel_shift,
                    rel_rot * s.p2_model + rel_shift,
                )
            } else {
                (s.p1_model, s.p2_model)
            };

            let p1 = self.model_to_canon * p1_m;
            let p2 = self.model_to_canon * p2_m;
            if p1.is_finite() && p2.is_finite() {
                out.push(LocalSweptCapsule {
                    p1,
                    p2,
                    radius: s.radius,
                    sample_idx: s.sample_idx,
                    capsule_slot: s.capsule_slot,
                });
            }
        }

        EvaluatedSweepEnvelope {
            root_travel_m,
            root_disp_canon: Vec3::new(win_delta_canon.x, 0.0, win_delta_canon.z),
            pivot_xz,
            pivot_yaw,
        }
    }

    /// Interpolate a single capsule slot's raw Havok model-space endpoints `(p1_model, p2_model, radius)`
    /// at exact animation timestamp `query_time` BEFORE applying `model_to_canon` or root motion
    /// (used for `[F10]` ground-truth diagnosis).
    pub fn evaluate_slot_raw_model_at_query_time(
        &self,
        query_time: f32,
        slot: u8,
    ) -> Option<(Vec3, Vec3, f32)> {
        let mut prev: Option<&ModelSpaceCapsuleSample> = None;
        let mut next: Option<&ModelSpaceCapsuleSample> = None;
        for s in &self.samples {
            if s.capsule_slot != slot {
                continue;
            }
            if s.time_s <= query_time {
                if prev.map_or(true, |p| s.time_s >= p.time_s) {
                    prev = Some(s);
                }
            }
            if s.time_s >= query_time {
                if next.map_or(true, |n| s.time_s <= n.time_s) {
                    next = Some(s);
                }
            }
        }
        match (prev, next) {
            (Some(a), Some(b)) if (b.time_s - a.time_s).abs() > 1e-5 => {
                let u = ((query_time - a.time_s) / (b.time_s - a.time_s)).clamp(0.0, 1.0);
                Some((
                    a.p1_model.lerp(b.p1_model, u),
                    a.p2_model.lerp(b.p2_model, u),
                    a.radius,
                ))
            }
            (Some(a), _) => Some((a.p1_model, a.p2_model, a.radius)),
            (None, Some(b)) => Some((b.p1_model, b.p2_model, b.radius)),
            (None, None) => None,
        }
    }

    /// Interpolate a single capsule slot's predicted canonical endpoints `(p1_canon, p2_canon, radius)`
    /// at exact animation timestamp `query_time`, expressed relative to the enemy pose at `t_ref`
    /// (used for `[F10]` 1:1 ground-truth alignment verification against `sample_enemy_live_capsules`).
    pub fn evaluate_slot_at_query_time(
        &self,
        query_time: f32,
        t_ref: f32,
        slot: u8,
    ) -> Option<(Vec3, Vec3, f32)> {
        let (p1_raw, p2_raw, rad) = self.evaluate_slot_raw_model_at_query_time(query_time, slot)?;

        let has_rm = self.root_motion_samples.len() >= 2 && self.root_motion_duration > 1e-4;
        let (p1_m, p2_m) = if has_rm {
            let rm_up = self.sanitized_rm_up();
            let (ref_pos, ref_yaw) = sample_default_ref_frame(
                &self.root_motion_samples,
                self.root_motion_duration,
                t_ref,
            );
            let (q_pos, q_yaw) = sample_default_ref_frame(
                &self.root_motion_samples,
                self.root_motion_duration,
                query_time,
            );
            let inv_ref_rot = Quat::from_axis_angle(rm_up, -ref_yaw);
            let rel_rot = Quat::from_axis_angle(rm_up, q_yaw - ref_yaw);
            let rel_shift = inv_ref_rot * (q_pos - ref_pos);
            (rel_rot * p1_raw + rel_shift, rel_rot * p2_raw + rel_shift)
        } else {
            (p1_raw, p2_raw)
        };

        let p1 = self.model_to_canon * p1_m;
        let p2 = self.model_to_canon * p2_m;
        (p1.is_finite() && p2.is_finite()).then_some((p1, p2, rad))
    }
}

/// Pure linear interpolator mirroring `hkaDefaultAnimatedReferenceFrame::getReferenceFrame`
/// (`eldenring.exe` `RVA 0x167b8d0`). Each sample is `[x, y, z, yaw_rad]`.
pub fn sample_default_ref_frame(samples: &[[f32; 4]], duration: f32, time: f32) -> (Vec3, f32) {
    let n = samples.len();
    if n == 0 {
        return (Vec3::ZERO, 0.0);
    }
    if n == 1 || !duration.is_finite() || duration <= 1e-5 || !time.is_finite() || time <= 0.0 {
        let s = samples[0];
        return (Vec3::new(s[0], s[1], s[2]), s[3]);
    }
    if time >= duration {
        let s = samples[n - 1];
        return (Vec3::new(s[0], s[1], s[2]), s[3]);
    }
    let f_idx = (time / duration) * ((n - 1) as f32);
    let i0 = (f_idx.floor() as usize).min(n - 2);
    let i1 = i0 + 1;
    let frac = (f_idx - (i0 as f32)).clamp(0.0, 1.0);
    let a = samples[i0];
    let b = samples[i1];
    let pos = Vec3::new(
        a[0] + (b[0] - a[0]) * frac,
        a[1] + (b[1] - a[1]) * frac,
        a[2] + (b[2] - a[2]) * frac,
    );
    // Shortest-arc angular interpolation for yaw
    let mut dy = b[3] - a[3];
    while dy > std::f32::consts::PI {
        dy -= std::f32::consts::TAU;
    }
    while dy < -std::f32::consts::PI {
        dy += std::f32::consts::TAU;
    }
    let yaw = a[3] + dy * frac;
    (pos, yaw)
}

/// Pure forward-kinematics composer along an ancestor chain (root-to-leaf order) returning
/// the leaf bone's model-space matrix.
pub fn compose_fk_chain(local_transforms: &[HkQsTransform]) -> Option<Mat4> {
    let mut acc = Mat4::IDENTITY;
    for qs in local_transforms {
        acc *= qs.to_mat4()?;
    }
    Some(acc)
}

/// Build `model_to_canon` 3x3 matrix mapping Havok character-local coordinates into canonical
/// horizontal enemy space (`+X = enemy_right = Y×fwd, +Y = world_up, +Z = enemy_fwd`), preserving
/// any `NpcParam` model scaling factor baked into `ChrCtrl::model_matrix` while avoiding transient
/// `ChrEasingModule` turn-lag by preferring `physics_model_matrix` for orientation axes.
pub fn calibrate_model_to_canon(model_world: Option<Mat4>, enemy_fwd: Vec3) -> Mat3 {
    let fwd = Vec3::new(enemy_fwd.x, 0.0, enemy_fwd.z).normalize_or_zero();
    let fwd = if fwd.length_squared() > 1e-4 {
        fwd
    } else {
        Vec3::NEG_Z
    };
    let right = er_horizontal_right(fwd);

    if let Some(m) = model_world {
        let cx = m.x_axis.truncate();
        let cy = m.y_axis.truncate();
        let cz = m.z_axis.truncate();
        let lx = cx.length();
        let ly = cy.length();
        let lz = cz.length();
        if cx.is_finite()
            && cy.is_finite()
            && cz.is_finite()
            && (0.2..=6.0).contains(&lx)
            && (0.2..=6.0).contains(&ly)
            && (0.2..=6.0).contains(&lz)
        {
            // Columns of Mat3 are images of Havok basis vectors (e_x, e_y, e_z) in (right, up, fwd):
            return Mat3::from_cols(
                Vec3::new(cx.dot(right), cx.y, cx.dot(fwd)),
                Vec3::new(cy.dot(right), cy.y, cy.dot(fwd)),
                Vec3::new(cz.dot(right), cz.y, cz.dot(fwd)),
            );
        }
    }
    // Standard Elden Ring Havok left-handed convention: +X = character LEFT (-right), +Y = up, -Z = forward (+fwd).
    Mat3::from_diagonal(Vec3::new(-1.0, 1.0, -1.0))
}

/// Combine un-eased `physics_model_matrix` orientation (aligned 1:1 with `physics.orientation`,
/// zero `ChrEasingModule` turn lag) with `NpcParam` scale factors from `model_matrix` / `scale_size`.
pub fn combine_physics_axes_with_model_scale(
    phys_mat: Option<Mat4>,
    mdl_mat: Option<Mat4>,
    scale_xyz: Option<Vec3>,
) -> Option<Mat4> {
    let valid_scale = |v: f32| v.is_finite() && (0.2..=6.0).contains(&v);
    let scale = if let Some(s) = scale_xyz {
        if valid_scale(s.x) && valid_scale(s.y) && valid_scale(s.z) {
            Some(s)
        } else {
            None
        }
    } else {
        None
    }
    .or_else(|| {
        mdl_mat.and_then(|m| {
            let sx = m.x_axis.truncate().length();
            let sy = m.y_axis.truncate().length();
            let sz = m.z_axis.truncate().length();
            (valid_scale(sx) && valid_scale(sy) && valid_scale(sz)).then_some(Vec3::new(sx, sy, sz))
        })
    })
    .unwrap_or(Vec3::ONE);

    if let Some(pm) = phys_mat {
        let px = pm.x_axis.truncate();
        let py = pm.y_axis.truncate();
        let pz = pm.z_axis.truncate();
        let lx = px.length();
        let ly = py.length();
        let lz = pz.length();
        if px.is_finite()
            && py.is_finite()
            && pz.is_finite()
            && (0.2..=6.0).contains(&lx)
            && (0.2..=6.0).contains(&ly)
            && (0.2..=6.0).contains(&lz)
        {
            return Some(Mat4::from_cols(
                (px / lx * scale.x).extend(0.0),
                (py / ly * scale.y).extend(0.0),
                (pz / lz * scale.z).extend(0.0),
                pm.w_axis,
            ));
        }
    }
    mdl_mat
}

#[inline]
fn is_valid_user_range(addr: usize, byte_len: usize, align: usize) -> bool {
    let a = align.clamp(1, 8);
    addr >= 0x10000
        && addr.saturating_add(byte_len) < 0x0000_7FFF_FFFF_0000
        && (addr % a) == 0
}

#[inline]
unsafe fn read_ptr_at(base: usize, offset: usize) -> Option<usize> {
    let addr = base.checked_add(offset)?;
    if !is_valid_user_range(addr, 8, 8) {
        return None;
    }
    let val = ptr::read_unaligned(addr as *const usize);
    is_valid_user_range(val, 16, 8).then_some(val)
}

/// Parsed read-only view of an in-memory Havok `hkaSkeleton`.
struct HkaSkeletonView {
    bone_count: usize,
    parents_ptr: *const i16,
    bones_ptr: usize,
    ref_pose_ptr: *const HkQsTransform,
    ref_pose_count: usize,
}

impl HkaSkeletonView {
    unsafe fn from_pose_importer_addr(importer_addr: usize) -> Option<Self> {
        if !is_valid_user_range(importer_addr, 0x90, 8) {
            return None;
        }
        // Embedded `hkaPose` starts at `+0x48`; its `+0x00` is `*const hkaSkeleton`.
        let skel_addr = read_ptr_at(importer_addr, 0x48)?;
        if !is_valid_user_range(skel_addr, 0x58, 8) {
            return None;
        }
        let parents_ptr = ptr::read_unaligned((skel_addr + 0x20) as *const usize);
        let parents_cnt = ptr::read_unaligned((skel_addr + 0x28) as *const i32);
        let bones_ptr = ptr::read_unaligned((skel_addr + 0x30) as *const usize);
        let bones_cnt = ptr::read_unaligned((skel_addr + 0x38) as *const i32);
        let ref_ptr = ptr::read_unaligned((skel_addr + 0x40) as *const usize);
        let ref_cnt = ptr::read_unaligned((skel_addr + 0x48) as *const i32);

        if parents_cnt <= 0
            || bones_cnt <= 0
            || parents_cnt != bones_cnt
            || (bones_cnt as usize) > MAX_SKELETON_BONES
            || ref_cnt <= 0
            || (ref_cnt as usize) > MAX_SKELETON_BONES
        {
            return None;
        }
        let n = bones_cnt as usize;
        let rn = ref_cnt as usize;
        if !is_valid_user_range(parents_ptr, n * 2, 2)
            || !is_valid_user_range(bones_ptr, n * 16, 8)
            || !is_valid_user_range(ref_ptr, rn * mem::size_of::<HkQsTransform>(), 4)
        {
            return None;
        }
        Some(Self {
            bone_count: n,
            parents_ptr: parents_ptr as *const i16,
            bones_ptr,
            ref_pose_ptr: ref_ptr as *const HkQsTransform,
            ref_pose_count: rn,
        })
    }

    #[inline]
    unsafe fn parent_of(&self, idx: usize) -> i16 {
        if idx >= self.bone_count {
            return -1;
        }
        ptr::read_unaligned(self.parents_ptr.add(idx))
    }

    #[inline]
    unsafe fn ref_pose_of(&self, idx: usize) -> HkQsTransform {
        if idx >= self.ref_pose_count {
            return HkQsTransform::IDENTITY;
        }
        ptr::read_unaligned(self.ref_pose_ptr.add(idx))
    }

    unsafe fn bone_name_bytes(&self, idx: usize) -> Option<[u8; 48]> {
        if idx >= self.bone_count {
            return None;
        }
        let str_ptr = ptr::read_unaligned((self.bones_ptr + idx * 16) as *const usize);
        if !is_valid_user_range(str_ptr, 2, 1) {
            return None;
        }
        let mut buf = [0u8; 48];
        for (i, slot) in buf.iter_mut().enumerate() {
            let b = ptr::read_unaligned((str_ptr + i) as *const u8);
            if b == 0 {
                return (i > 0).then_some(buf);
            }
            if !(0x20..0x7f).contains(&b) {
                return None;
            }
            *slot = b;
        }
        Some(buf)
    }

    unsafe fn find_bone_by_name(&self, needle: &[u8; 48]) -> Option<usize> {
        for i in 0..self.bone_count {
            if let Some(name) = self.bone_name_bytes(i) {
                if &name == needle {
                    return Some(i);
                }
            }
        }
        None
    }
}

/// Read-only view of Elden Ring 1.16's native `CSFD4LocationAnimSkeletonToMdlObjIdxModifier`
/// stored at `ChrIns + 0x3B0` (VMT `RVA 0x02b7_1290`, verified from `ChrIns::init` `0x003e85e2`
/// and `0x00b458b0..0x00b45b80`).
///
/// Maps any FLVER bone index `fb` (`0 <= fb < flver_bone_count`) directly to its exact upstream
/// `hkaSkeleton` bone index (`>= 0`, or `-1` for non-animated helper/cloth bones).
struct AnimToMdlMapView {
    flver_bone_count: usize,
    arr_ptr: *const i16,
}

impl AnimToMdlMapView {
    unsafe fn from_chr_addr(chr_addr: usize, expected_vtable: usize) -> Option<Self> {
        let mod_addr = read_ptr_at(chr_addr, 0x3b0)?;
        if !is_valid_user_range(mod_addr, 0x90, 8) {
            return None;
        }
        let vt = ptr::read_unaligned(mod_addr as *const usize);
        if vt != expected_vtable {
            return None;
        }
        let map_ptr = read_ptr_at(mod_addr, 0x88)?;
        if !is_valid_user_range(map_ptr, 0x10, 8) {
            return None;
        }
        let flver_bone_count = ptr::read_unaligned((map_ptr + 0x04) as *const u32) as usize;
        let arr_ptr = ptr::read_unaligned((map_ptr + 0x08) as *const usize);
        if !(1..=512).contains(&flver_bone_count)
            || !is_valid_user_range(arr_ptr, flver_bone_count * 2, 2)
        {
            return None;
        }
        Some(Self {
            flver_bone_count,
            arr_ptr: arr_ptr as *const i16,
        })
    }

    #[cfg(test)]
    fn from_slice(map: &[i16]) -> Self {
        Self {
            flver_bone_count: map.len(),
            arr_ptr: map.as_ptr(),
        }
    }

    #[inline]
    unsafe fn lookup(&self, fb: usize) -> Option<i16> {
        if fb >= self.flver_bone_count {
            return None;
        }
        Some(ptr::read_unaligned(self.arr_ptr.add(fb)))
    }
}

/// Decoupled extracted root-motion curve (`hkaDefaultAnimatedReferenceFrame`) independent of
/// skeleton bone mapping (`W06d-R2` P0: guarantees charge displacement like 10.9m is NEVER lost
/// even if a weapon bone falls back to `LiveObserved` or `InstantFallback`).
#[derive(Debug, Clone)]
pub(crate) struct ExtractedRootMotion {
    pub samples: Vec<[f32; 4]>,
    pub duration: f32,
    pub up: Vec3,
    pub forward: Vec3,
    pub model_to_canon: Mat3,
}

/// Feed 1 live frame into `LiveBoneCalibrationCache` for any capsule DummyPoly attach bones
/// when an enemy animation has not yet achieved `HavokRealTime` (cost `< 3 us`).
/// Returns `true` if `calib_cache.generation()` advanced (new bone just calibrated).
pub(crate) unsafe fn tick_live_bone_calibration(
    chr: &ChrIns,
    enemy_pos: Vec3,
    capsules: &[(i16, i16, f32)],
    calib_cache: &mut LiveBoneCalibrationCache,
) -> bool {
    if capsules.is_empty() {
        return false;
    }
    let chr_addr = chr as *const ChrIns as usize;
    let Some(anim_imp_addr) = read_ptr_at(chr_addr, 0x398) else {
        return false;
    };
    let Some(anim_skel) = HkaSkeletonView::from_pose_importer_addr(anim_imp_addr) else {
        return false;
    };
    let inv_chr_model_world = safe_owned_ref(ptr::addr_of!(chr.chr_ctrl))
        .and_then(|ctrl| unpack_f32_model_matrix(&ctrl.model_matrix))
        .and_then(|m| {
            let det = m.determinant();
            (det.is_finite() && det.abs() > 1e-6).then(|| m.inverse())
        });
    let Some(inv_m) = inv_chr_model_world else {
        return false;
    };
    let anim_poses = read_live_anim_model_poses(anim_imp_addr, anim_skel.bone_count);
    if anim_poses.is_empty() {
        return false;
    }

    let gen_before = calib_cache.generation();
    let npc_id = chr.npc_id;
    let mut seen_fb = [-1i32; 8];
    let mut seen_n = 0usize;
    for &(d1, d2, _) in capsules {
        for dmy in [d1 as i32, d2 as i32] {
            if dmy < 0 {
                continue;
            }
            let Some(info) = skeleton::resolve_enemy_dmy_local_info(chr, dmy) else {
                continue;
            };
            let fb = info.attach_bone;
            if fb < 0 || seen_fb[..seen_n].contains(&fb) {
                continue;
            }
            if seen_n < seen_fb.len() {
                seen_fb[seen_n] = fb;
                seen_n += 1;
            }
            if calib_cache.get(npc_id, fb).is_some() {
                continue;
            }
            if let Some(w_fb) = skeleton::sample_enemy_live_bone_world_mat(chr, enemy_pos, fb) {
                let s_fb = inv_m * w_fb;
                let _ = calib_cache.observe_live_bone_frame(npc_id, fb, s_fb, &anim_poses);
            }
        }
    }
    calib_cache.generation() != gen_before
}

/// Extract ONLY the animation's `hkaDefaultAnimatedReferenceFrame` root-motion curve and
/// `model_to_canon` basis without touching `hkaSkeleton`, `ChrIns+0x3B0`, `CSFD4ModelItem+0x68`,
/// or `samplePartialTracks`.
pub(crate) unsafe fn extract_havok_root_motion_only(
    chr: &ChrIns,
    hka_binding_addr: usize,
    enemy_fwd: Vec3,
) -> Option<ExtractedRootMotion> {
    if !is_valid_user_range(hka_binding_addr, 0x60, 8) {
        return None;
    }
    let abis = verified_havok_abis()?;
    let hka_anim_addr = read_ptr_at(hka_binding_addr, 0x20)?;
    if !is_valid_user_range(hka_anim_addr, 0x38, 8) {
        return None;
    }
    let (samples, duration, up, forward) =
        read_extracted_root_motion(hka_anim_addr, abis.ref_frame_vtable);
    if samples.len() < 2 || duration <= 1e-4 {
        return None;
    }
    let (phys_world, mdl_world, scale_xyz) = safe_owned_ref(ptr::addr_of!(chr.chr_ctrl))
        .map(|ctrl| {
            (
                unpack_f32_model_matrix(&ctrl.physics_model_matrix),
                unpack_f32_model_matrix(&ctrl.model_matrix),
                Some(Vec3::new(
                    ctrl.scale_size_x,
                    ctrl.scale_size_y,
                    ctrl.scale_size_z,
                )),
            )
        })
        .unwrap_or((None, None, None));
    let calib_world = combine_physics_axes_with_model_scale(phys_world, mdl_world, scale_xyz);
    let model_to_canon = calibrate_model_to_canon(calib_world, enemy_fwd);
    Some(ExtractedRootMotion {
        samples,
        duration,
        up,
        forward,
        model_to_canon,
    })
}

/// Pure 3D pose matcher: given a FLVER bone transform in Havok model space (`S_flver = M_chr^-1 * W_flver`)
/// and live `hkaPose::m_modelPose` transforms, return the exact matching `anim_bone` index when
/// position difference `< 3.0cm` and rotation difference `< 5.0 deg` (`|q_f · q_a| >= 0.9990`).
pub fn match_flver_pose_to_anim_pose(
    flver_model_mat: Mat4,
    anim_model_poses: &[Mat4],
) -> Option<usize> {
    let pf = flver_model_mat.w_axis.truncate();
    if !pf.is_finite() {
        return None;
    }
    let (_, rf, _) = flver_model_mat.to_scale_rotation_translation();
    let rf = if rf.is_finite() && rf.length_squared() > 1e-6 {
        rf.normalize()
    } else {
        return None;
    };

    let mut best_idx: Option<usize> = None;
    let mut best_score = f32::MAX;
    for (j, am) in anim_model_poses.iter().enumerate() {
        let pa = am.w_axis.truncate();
        if !pa.is_finite() {
            continue;
        }
        let dp = (pf - pa).length();
        if dp > 0.03 {
            continue;
        }
        let (_, ra, _) = am.to_scale_rotation_translation();
        if !ra.is_finite() || ra.length_squared() <= 1e-6 {
            continue;
        }
        let dot = rf.dot(ra.normalize()).abs().min(1.0);
        // cos(5 deg / 2) = cos(2.5 deg) ~= 0.999048
        if dot < 0.9990 {
            continue;
        }
        let rot_pen = (1.0 - dot) * 20.0;
        let score = dp + rot_pen;
        if score < best_score {
            best_score = score;
            best_idx = Some(j);
        }
    }
    best_idx
}

#[derive(Debug, Clone)]
struct RigidParentCandidate {
    anim_bone: usize,
    first_anim_rot: Quat,
    max_anim_rot_rad: f32,
    first_rel_pos: Vec3,
    first_rel_rot: Quat,
    max_rel_pos_dev: f32,
    max_rel_rot_dev_rad: f32,
    sum_rel_pos: Vec3,
    sum_rel_rot: Vec4QuatAccum,
    sample_count: u16,
}

#[derive(Debug, Clone, Copy, Default)]
struct Vec4QuatAccum {
    x: f32,
    y: f32,
    z: f32,
    w: f32,
}

impl Vec4QuatAccum {
    #[inline]
    fn add(&mut self, q: Quat, ref_q: Quat) {
        let qn = if q.dot(ref_q) < 0.0 { -q } else { q };
        self.x += qn.x;
        self.y += qn.y;
        self.z += qn.z;
        self.w += qn.w;
    }

    #[inline]
    fn mean_quat(self) -> Quat {
        let q = Quat::from_xyzw(self.x, self.y, self.z, self.w);
        if q.is_finite() && q.length_squared() > 1e-8 {
            q.normalize()
        } else {
            Quat::IDENTITY
        }
    }
}

/// Motion-verified calibrated mapping `(anim_bone, T_anc_to_orig)` for a FLVER bone.
#[derive(Debug, Clone, Copy)]
pub struct CalibratedBoneMap {
    pub anim_bone: usize,
    pub rel_mat: Mat4,
}

/// Bounded per-NPC live 3D pose bone calibration cache (`W06d-R2` P0/P3, zero hardcoding!).
///
/// Discovers rigid parent `anim_bone` and static offset `T_anc_to_orig = M_anim^-1 * S_flver`
/// for non-animated weapon/helper FLVER bones even when both `ChrIns+0x3B0` and
/// `CSFD4ModelItem+0x68` are unavailable on a boss/mount model.
#[derive(Debug, Default)]
pub struct LiveBoneCalibrationCache {
    resolved: HashMap<(i32, i32), CalibratedBoneMap>,
    pending: HashMap<(i32, i32), Vec<RigidParentCandidate>>,
    generation: u32,
}

impl LiveBoneCalibrationCache {
    pub fn clear(&mut self) {
        self.resolved.clear();
        self.pending.clear();
        self.generation = self.generation.wrapping_add(1);
    }

    #[inline]
    pub fn generation(&self) -> u32 {
        self.generation
    }

    #[inline]
    pub fn get(&self, npc_id: i32, flver_bone: i32) -> Option<CalibratedBoneMap> {
        self.resolved.get(&(npc_id, flver_bone)).copied()
    }

    /// Observe 1 live frame `(S_flver, anim_model_poses)` for `(npc_id, flver_bone)`.
    /// Returns `Some(CalibratedBoneMap)` immediately on direct 3D match (`< 3cm, < 5 deg`), or
    /// once a rigid parent candidate demonstrates `>= 15 deg` real animation rotation across `>= 6`
    /// frames while keeping `T_k = M_anim^-1 * S_flver` rigid (`< 1.5cm, < 2.5 deg`).
    pub fn observe_live_bone_frame(
        &mut self,
        npc_id: i32,
        flver_bone: i32,
        flver_model_mat: Mat4,
        anim_model_poses: &[Mat4],
    ) -> Option<CalibratedBoneMap> {
        let key = (npc_id, flver_bone);
        if let Some(&hit) = self.resolved.get(&key) {
            return Some(hit);
        }
        if anim_model_poses.is_empty() || !flver_model_mat.w_axis.truncate().is_finite() {
            return None;
        }
        if self.resolved.len() >= 128 {
            self.resolved.clear();
        }

        // Fast Pass: direct 1-frame 3D pose match (animated bone)
        if let Some(direct_idx) = match_flver_pose_to_anim_pose(flver_model_mat, anim_model_poses) {
            let map = CalibratedBoneMap {
                anim_bone: direct_idx,
                rel_mat: Mat4::IDENTITY,
            };
            self.resolved.insert(key, map);
            self.pending.remove(&key);
            self.generation = self.generation.wrapping_add(1);
            return Some(map);
        }

        if self.pending.len() >= 64 && !self.pending.contains_key(&key) {
            self.pending.clear();
        }
        let pf = flver_model_mat.w_axis.truncate();
        let cands = self.pending.entry(key).or_insert_with(|| {
            // Seed up to 16 nearest animated bones within 4.0m of `S_flver`
            let mut near: Vec<(usize, f32)> = anim_model_poses
                .iter()
                .enumerate()
                .filter_map(|(j, m)| {
                    let p = m.w_axis.truncate();
                    let d = (p - pf).length();
                    (p.is_finite() && d <= 4.0 && m.determinant().abs() > 1e-5).then_some((j, d))
                })
                .collect();
            near.sort_by(|a, b| a.1.total_cmp(&b.1));
            near.truncate(16);
            near.into_iter()
                .filter_map(|(j, _)| {
                    let am = anim_model_poses[j];
                    let (_, a_rot, _) = am.to_scale_rotation_translation();
                    let rel = am.inverse() * flver_model_mat;
                    let (_, rel_rot, rel_pos) = rel.to_scale_rotation_translation();
                    if !(a_rot.is_finite() && rel_rot.is_finite() && rel_pos.is_finite()) {
                        return None;
                    }
                    let a_rot = a_rot.normalize();
                    let rel_rot = rel_rot.normalize();
                    let mut accum = Vec4QuatAccum::default();
                    accum.add(rel_rot, rel_rot);
                    Some(RigidParentCandidate {
                        anim_bone: j,
                        first_anim_rot: a_rot,
                        max_anim_rot_rad: 0.0,
                        first_rel_pos: rel_pos,
                        first_rel_rot: rel_rot,
                        max_rel_pos_dev: 0.0,
                        max_rel_rot_dev_rad: 0.0,
                        sum_rel_pos: rel_pos,
                        sum_rel_rot: accum,
                        sample_count: 1,
                    })
                })
                .collect()
        });

        let mut best_confirmed: Option<(usize, f32, Mat4)> = None;
        for c in cands.iter_mut() {
            let Some(&am) = anim_model_poses.get(c.anim_bone) else {
                continue;
            };
            if am.determinant().abs() <= 1e-5 {
                continue;
            }
            let (_, a_rot, _) = am.to_scale_rotation_translation();
            let rel = am.inverse() * flver_model_mat;
            let (_, rel_rot, rel_pos) = rel.to_scale_rotation_translation();
            if !(a_rot.is_finite() && rel_rot.is_finite() && rel_pos.is_finite()) {
                continue;
            }
            let a_rot = a_rot.normalize();
            let rel_rot = rel_rot.normalize();
            let anim_ang = (a_rot.dot(c.first_anim_rot).abs().min(1.0)).acos() * 2.0;
            c.max_anim_rot_rad = c.max_anim_rot_rad.max(anim_ang);

            let dp = (rel_pos - c.first_rel_pos).length();
            let dr = (rel_rot.dot(c.first_rel_rot).abs().min(1.0)).acos() * 2.0;
            c.max_rel_pos_dev = c.max_rel_pos_dev.max(dp);
            c.max_rel_rot_dev_rad = c.max_rel_rot_dev_rad.max(dr);
            c.sum_rel_pos += rel_pos;
            c.sum_rel_rot.add(rel_rot, c.first_rel_rot);
            c.sample_count = c.sample_count.saturating_add(1);

            // Confirm rigid attachment once ancestor moved >= 15 deg across >= 6 samples
            // while relative offset stayed within < 1.5cm and < 2.5 deg!
            if c.sample_count >= 6
                && c.max_anim_rot_rad >= 15.0f32.to_radians()
                && c.max_rel_pos_dev <= 0.015
                && c.max_rel_rot_dev_rad <= 2.5f32.to_radians()
            {
                let score = c.max_rel_pos_dev + c.max_rel_rot_dev_rad * 0.2;
                let mean_p = c.sum_rel_pos / (c.sample_count as f32);
                let mean_r = c.sum_rel_rot.mean_quat();
                let mean_m = Mat4::from_rotation_translation(mean_r, mean_p);
                if best_confirmed.is_none_or(|(_, bs, _)| score < bs) {
                    best_confirmed = Some((c.anim_bone, score, mean_m));
                }
            }
        }

        if let Some((anim_bone, _, rel_mat)) = best_confirmed {
            let map = CalibratedBoneMap { anim_bone, rel_mat };
            self.resolved.insert(key, map);
            self.pending.remove(&key);
            self.generation = self.generation.wrapping_add(1);
            return Some(map);
        }
        None
    }
}

/// Helper: read live `hkaPose::m_modelPose` matrices from `anim_imp_addr + 0x48 + 0x18`.
unsafe fn read_live_anim_model_poses(anim_imp_addr: usize, max_bones: usize) -> Vec<Mat4> {
    let pose_base = anim_imp_addr + 0x48;
    if !is_valid_user_range(pose_base, 0x28, 8) {
        return Vec::new();
    }
    let mp_ptr = ptr::read_unaligned((pose_base + 0x18) as *const usize);
    let mp_cnt = ptr::read_unaligned((pose_base + 0x20) as *const i32);
    if mp_cnt <= 0
        || (mp_cnt as usize) > MAX_SKELETON_BONES
        || !is_valid_user_range(mp_ptr, (mp_cnt as usize) * mem::size_of::<HkQsTransform>(), 4)
    {
        return Vec::new();
    }
    let n = (mp_cnt as usize).min(max_bones);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let qs = ptr::read_unaligned((mp_ptr as *const HkQsTransform).add(i));
        out.push(qs.to_mat4().unwrap_or(Mat4::IDENTITY));
    }
    out
}

/// Live-frame pose context passed into `map_flver_bone_to_anim_bone` for zero-fragility
/// 3D pose fallback when `rest_mats` (`+0x53C`) or `ChrIns+0x3B0` is unavailable.
struct LivePoseFallbackCtx<'a> {
    chr: &'a ChrIns,
    npc_id: i32,
    enemy_pos: Vec3,
    inv_chr_model_world: Option<Mat4>,
    anim_model_poses: &'a [Mat4],
    calib_cache: Option<&'a mut LiveBoneCalibrationCache>,
}

/// Map a FLVER `attach_bone` index + `local_mat` into `(anim_bone_idx, effective_local_mat)` using
/// a 4-tier zero-blind-index cascade:
/// 1. Native `ChrIns + 0x3B0` (`CSFD4LocationAnimSkeletonToMdlObjIdxModifier`) & exact FLVER UTF-16 name;
/// 2. Non-animated FLVER helper child walk up `parent_idx` using `M_rest` OR live `M_mp[anc]^-1 * S_orig`
///    (works even when `rest_bone_count == 0`!);
/// 3. Direct 3D live-pose match (`S_flver` vs `hkaPose::m_modelPose`, `< 3cm / < 5 deg`);
/// 4. Motion-verified `LiveBoneCalibrationCache` rigid parent discovery (`>= 15 deg` rotation).
unsafe fn map_flver_bone_to_anim_bone(
    flver_bone: i32,
    dmy_local_mat: Mat4,
    anim_skel: &HkaSkeletonView,
    model_skel: Option<&HkaSkeletonView>,
    anim_to_mdl_map: Option<&AnimToMdlMapView>,
    flver_table: Option<&EnemyFlverBoneTable>,
    mut live_ctx: Option<&mut LivePoseFallbackCtx<'_>>,
) -> Option<(usize, Mat4)> {
    if flver_bone < 0 {
        return None;
    }
    let orig_fb = flver_bone as usize;

    // Resolve a `model_skel` (`ChrIns + 0x3A8`) bone index to `anim_skel` (`ChrIns + 0x398`) by name,
    // walking up `model_skel.parentIndices` if needed.
    let resolve_model_skel_to_anim = |ms: &HkaSkeletonView, start_ms_idx: usize| -> Option<(usize, Mat4)> {
        if start_ms_idx >= ms.bone_count {
            return None;
        }
        let mut cur = start_ms_idx as i32;
        let mut extra = Mat4::IDENTITY;
        for _ in 0..16 {
            if cur < 0 || (cur as usize) >= ms.bone_count {
                break;
            }
            let cu = cur as usize;
            if let Some(nm) = ms.bone_name_bytes(cu) {
                if let Some(anim_idx) = anim_skel.find_bone_by_name(&nm) {
                    return Some((anim_idx, extra));
                }
            }
            let ref_mat = ms.ref_pose_of(cu).to_mat4().unwrap_or(Mat4::IDENTITY);
            extra = ref_mat * extra;
            let parent = ms.parent_of(cu);
            if parent < 0 || parent as i32 == cur {
                break;
            }
            cur = parent as i32;
        }
        None
    };

    // Helper: compute live model-space matrix `S_fb = M_chr^-1 * W_fb` for any FLVER bone
    let live_flver_model_mat = |ctx: &LivePoseFallbackCtx<'_>, fb: usize| -> Option<Mat4> {
        let inv_m = ctx.inv_chr_model_world?;
        let w = skeleton::sample_enemy_live_bone_world_mat(ctx.chr, ctx.enemy_pos, fb as i32)?;
        Some(inv_m * w)
    };

    let mut cur_fb = orig_fb;
    for _ in 0..64 {
        // Path A: Native `ChrIns + 0x3B0` (`CSFD4LocationAnimSkeletonToMdlObjIdxModifier`) table
        let mut hit: Option<(usize, Mat4)> = None;
        if let Some(map) = anim_to_mdl_map {
            if let Some(mapped) = map.lookup(cur_fb) {
                if mapped >= 0 {
                    let mapped_u = mapped as usize;
                    if let Some(ms) = model_skel {
                        hit = resolve_model_skel_to_anim(ms, mapped_u);
                    } else if mapped_u < anim_skel.bone_count {
                        hit = Some((mapped_u, Mat4::IDENTITY));
                    }
                }
            }
        }

        // Path B: Dual-insurance exact UTF-16 FLVER bone name -> `anim_skel` name lookup
        if hit.is_none() {
            if let Some(ft) = flver_table {
                if let Some(nm) = ft.flver_bone_name_ascii(cur_fb) {
                    if let Some(anim_idx) = anim_skel.find_bone_by_name(&nm) {
                        hit = Some((anim_idx, Mat4::IDENTITY));
                    }
                }
            }
        }

        // Path C: Instant live 3D pose match against `hkaPose::m_modelPose` (zero struct fragility!)
        if hit.is_none() {
            if let Some(ref ctx) = live_ctx {
                if !ctx.anim_model_poses.is_empty() {
                    if let Some(s_cur) = live_flver_model_mat(ctx, cur_fb) {
                        if let Some(anim_idx) =
                            match_flver_pose_to_anim_pose(s_cur, ctx.anim_model_poses)
                        {
                            hit = Some((anim_idx, Mat4::IDENTITY));
                        }
                    }
                }
            }
        }

        if let Some((anim_idx, ms_extra_mat)) = hit {
            let eff_local_mat = if cur_fb == orig_fb {
                ms_extra_mat * dmy_local_mat
            } else {
                // Non-animated FLVER helper child bone: prefer `M_rest[anc]^-1 * M_rest[orig]`,
                // falling back seamlessly to live `M_mp[anim_idx]^-1 * S_orig` when `rest_mats` is empty!
                let rest_rel = flver_table.and_then(|ft| {
                    let m_anc = ft.flver_bone_rest_model_mat(cur_fb)?;
                    let m_orig = ft.flver_bone_rest_model_mat(orig_fb)?;
                    let det = m_anc.determinant();
                    (det.is_finite() && det.abs() > 1e-6).then(|| m_anc.inverse() * m_orig)
                });
                let t_anc_to_orig = if let Some(rr) = rest_rel {
                    rr
                } else if let Some(ref ctx) = live_ctx {
                    let s_orig = live_flver_model_mat(ctx, orig_fb)?;
                    let m_anc_live = *ctx.anim_model_poses.get(anim_idx)?;
                    let det = m_anc_live.determinant();
                    if !det.is_finite() || det.abs() <= 1e-6 {
                        return None;
                    }
                    m_anc_live.inverse() * s_orig
                } else {
                    return None;
                };
                ms_extra_mat * t_anc_to_orig * dmy_local_mat
            };
            return Some((anim_idx, eff_local_mat));
        }

        // Walk up FLVER parent chain if `cur_fb` is a non-animated helper/cloth bone
        let Some(ft) = flver_table else {
            break;
        };
        let parent = ft.flver_bone_parent(cur_fb);
        if parent < 0 || (parent as usize) == cur_fb || (parent as usize) >= ft.total_bone_count {
            break;
        }
        cur_fb = parent as usize;
    }

    // Path D: Multi-frame motion-verified rigid parent discovery (`LiveBoneCalibrationCache`)
    if let Some(ctx) = live_ctx.as_mut() {
        if !ctx.anim_model_poses.is_empty() {
            if let Some(s_orig) = live_flver_model_mat(ctx, orig_fb) {
                if let Some(cache) = ctx.calib_cache.as_deref_mut() {
                    if let Some(cal) =
                        cache.observe_live_bone_frame(ctx.npc_id, flver_bone, s_orig, ctx.anim_model_poses)
                    {
                        return Some((cal.anim_bone, cal.rel_mat * dmy_local_mat));
                    }
                }
            }
        }
    }

    None
}

/// Extract raw `[x, y, z, yaw]` samples + `m_up (+0x20)` + `m_forward (+0x30)` from
/// `hkaAnimation + 0x28` (`hkaDefaultAnimatedReferenceFrame`, verified from `RVA 0x167b8d0`).
unsafe fn read_extracted_root_motion(
    hka_anim_addr: usize,
    ref_frame_vtable: usize,
) -> (Vec<[f32; 4]>, f32, Vec3, Vec3) {
    let Some(rm_addr) = read_ptr_at(hka_anim_addr, 0x28) else {
        return (Vec::new(), 0.0, Vec3::Y, Vec3::NEG_Z);
    };
    if !is_valid_user_range(rm_addr, 0x58, 8) {
        return (Vec::new(), 0.0, Vec3::Y, Vec3::NEG_Z);
    }
    let vt = ptr::read_unaligned(rm_addr as *const usize);
    if vt != ref_frame_vtable {
        return (Vec::new(), 0.0, Vec3::Y, Vec3::NEG_Z);
    }
    let up_raw = ptr::read_unaligned((rm_addr + 0x20) as *const [f32; 4]);
    let fwd_raw = ptr::read_unaligned((rm_addr + 0x30) as *const [f32; 4]);
    let up_v = Vec3::new(up_raw[0], up_raw[1], up_raw[2]);
    let rm_up = if up_v.is_finite() && up_v.length_squared() > 0.25 {
        up_v.normalize()
    } else {
        Vec3::Y
    };
    let fwd_v = Vec3::new(fwd_raw[0], fwd_raw[1], fwd_raw[2]);
    let rm_fwd = if fwd_v.is_finite() && fwd_v.length_squared() > 0.25 {
        fwd_v.normalize()
    } else {
        Vec3::NEG_Z
    };

    let duration = ptr::read_unaligned((rm_addr + 0x40) as *const f32);
    let data_ptr = ptr::read_unaligned((rm_addr + 0x48) as *const usize);
    let count = ptr::read_unaligned((rm_addr + 0x50) as *const i32);
    if !duration.is_finite()
        || duration <= 1e-4
        || duration > 60.0
        || count < 2
        || (count as usize) > MAX_ROOT_MOTION_SAMPLES
        || !is_valid_user_range(data_ptr, (count as usize) * 16, 4)
    {
        return (Vec::new(), 0.0, rm_up, rm_fwd);
    }
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..(count as usize) {
        let s = ptr::read_unaligned((data_ptr + i * 16) as *const [f32; 4]);
        if !s.iter().all(|v| v.is_finite()) || s[0].abs() > 80.0 || s[1].abs() > 80.0 || s[2].abs() > 80.0 {
            return (Vec::new(), 0.0, rm_up, rm_fwd);
        }
        out.push(s);
    }
    (out, duration, rm_up, rm_fwd)
}

/// Sample `[start_time, end_time]` real hitbox capsule trajectories directly from Elden Ring 1.16's
/// in-memory Havok animation (`TaeAnimEntry + 0x08 -> hkaAnimationBinding -> hkaAnimation`) and
/// `ChrIns` skeleton hierarchy.
///
/// Strictly read-only, zero MinHooks, zero TLS, zero heap allocation inside Havok, bounds-guarded
/// at every pointer hop. Returns `None` cleanly for `hkaQuantizedAnimation` or unavailable poses so
/// the caller seamlessly falls back to live-observed / instant FLVER DummyPoly geometry.
#[allow(clippy::too_many_arguments)]
pub(crate) unsafe fn sample_havok_sweep_track(
    chr: &ChrIns,
    hka_binding_addr: usize,
    enemy_pos: Vec3,
    enemy_fwd: Vec3,
    window_start: f32,
    window_end: f32,
    capsules: &[(i16, i16, f32)],
    calib_cache: &mut LiveBoneCalibrationCache,
    diag_log: bool,
    diag_anim_id: i32,
) -> Option<CachedSweepTrack> {
    if capsules.is_empty()
        || !window_start.is_finite()
        || !window_end.is_finite()
        || window_end <= window_start
        || !is_valid_user_range(hka_binding_addr, 0x60, 8)
    {
        return None;
    }

    let abis = verified_havok_abis()?;

    // 1. Resolve `hkaAnimationBinding -> m_animation (+0x20)` & validate whitelisted vtable + data guards.
    let hka_anim_addr = read_ptr_at(hka_binding_addr, 0x20)?;
    if !is_valid_user_range(hka_anim_addr, 0xb0, 8) {
        return None;
    }
    let anim_vt = ptr::read_unaligned(hka_anim_addr as *const usize);
    let duration = ptr::read_unaligned((hka_anim_addr + 0x1c) as *const f32);
    let num_transform_tracks = ptr::read_unaligned((hka_anim_addr + 0x20) as *const i32);
    if !duration.is_finite()
        || duration <= 0.02
        || duration > 60.0
        || num_transform_tracks <= 0
        || num_transform_tracks > MAX_SKELETON_BONES as i32
    {
        return None;
    }

    let sample_fn = if anim_vt == abis.spline_vtable {
        // Pre-validate every `hkaSplineCompressedAnimation` array read unconditionally by
        // `samplePartialTracks` (`RVA 0x16756b0`):
        // - `+0x40 m_numFrames >= 2`, `+0x44 m_numBlocks > 0`, `+0x48 m_maxFramesPerBlock > 1`
        // - `+0x60/+0x68 m_blockOffsets` (size >= m_numBlocks)
        // - `+0x70/+0x78 m_floatBlockOffsets` (size >= m_numBlocks, read even when float_tracks == 0!)
        // - `+0xa0/+0xa8 m_data` (size > 0)
        let num_frames = ptr::read_unaligned((hka_anim_addr + 0x40) as *const i32);
        let num_blocks = ptr::read_unaligned((hka_anim_addr + 0x44) as *const i32);
        let max_frames_per_block = ptr::read_unaligned((hka_anim_addr + 0x48) as *const i32);
        let block_off_ptr = ptr::read_unaligned((hka_anim_addr + 0x60) as *const usize);
        let block_off_cnt = ptr::read_unaligned((hka_anim_addr + 0x68) as *const i32);
        let float_off_ptr = ptr::read_unaligned((hka_anim_addr + 0x70) as *const usize);
        let float_off_cnt = ptr::read_unaligned((hka_anim_addr + 0x78) as *const i32);
        let data_ptr = ptr::read_unaligned((hka_anim_addr + 0xa0) as *const usize);
        let data_cnt = ptr::read_unaligned((hka_anim_addr + 0xa8) as *const i32);
        if num_frames < 2
            || num_blocks <= 0
            || num_blocks > 4096
            || max_frames_per_block <= 1
            || block_off_cnt < num_blocks
            || float_off_cnt < num_blocks
            || data_cnt <= 0
            || !is_valid_user_range(block_off_ptr, (num_blocks as usize) * 4, 4)
            || !is_valid_user_range(float_off_ptr, (num_blocks as usize) * 4, 4)
            || !is_valid_user_range(data_ptr, data_cnt as usize, 1)
        {
            return None;
        }
        abis.spline_sample_partial
    } else if anim_vt == abis.interleaved_vtable {
        // Pre-validate `hkaInterleavedUncompressedAnimation::m_transforms` (`+0x40/+0x48`).
        let xform_ptr = ptr::read_unaligned((hka_anim_addr + 0x40) as *const usize);
        let xform_cnt = ptr::read_unaligned((hka_anim_addr + 0x48) as *const i32);
        if xform_cnt < num_transform_tracks
            || !is_valid_user_range(
                xform_ptr,
                (xform_cnt as usize) * mem::size_of::<HkQsTransform>(),
                16,
            )
        {
            return None;
        }
        abis.interleaved_sample_partial
    } else {
        // e.g. hkaQuantizedAnimation (uses hkMemoryRouter) -> fall back safely
        return None;
    };
    let blend_hint = ptr::read_unaligned((hka_binding_addr + 0x58) as *const u8);

    // Track -> bone mapping (`+0x28 data`, `+0x30 size`). Empty means identity (`track == bone`).
    let t2b_ptr = ptr::read_unaligned((hka_binding_addr + 0x28) as *const usize);
    let t2b_cnt = ptr::read_unaligned((hka_binding_addr + 0x30) as *const i32);
    let has_t2b = t2b_cnt > 0
        && t2b_cnt <= MAX_SKELETON_BONES as i32
        && is_valid_user_range(t2b_ptr, (t2b_cnt as usize) * 2, 2);

    // 2. Read `anim_hkaSkeleton` (`ChrIns + 0x398`), optional secondary `model_hkaSkeleton` (`ChrIns + 0x3a8`),
    //    native `CSFD4LocationAnimSkeletonToMdlObjIdxModifier` (`ChrIns + 0x3b0`), and `CSFD4FlverModelData` (`+0x68`).
    let chr_addr = chr as *const ChrIns as usize;
    let anim_imp_addr = read_ptr_at(chr_addr, 0x398)?;
    let anim_skel = HkaSkeletonView::from_pose_importer_addr(anim_imp_addr)?;
    let model_skel = read_ptr_at(chr_addr, 0x3a8)
        .and_then(|addr| HkaSkeletonView::from_pose_importer_addr(addr));
    let anim_to_mdl_map = AnimToMdlMapView::from_chr_addr(chr_addr, abis.anim_to_mdl_vtable);
    let flver_table = skeleton::resolve_enemy_flver_bone_table(chr);

    // Prepare live 3D pose fallback context (`S_flver = model_matrix^-1 * W_flver` vs `hkaPose::m_modelPose`)
    // so bone mapping succeeds even if `ChrIns+0x3B0` vtable differs or `rest_bone_count == 0`!
    let live_anim_poses = read_live_anim_model_poses(anim_imp_addr, anim_skel.bone_count);
    let inv_chr_model_world = safe_owned_ref(ptr::addr_of!(chr.chr_ctrl))
        .and_then(|ctrl| unpack_f32_model_matrix(&ctrl.model_matrix))
        .and_then(|m| {
            let det = m.determinant();
            (det.is_finite() && det.abs() > 1e-6).then(|| m.inverse())
        });
    let mut live_ctx = LivePoseFallbackCtx {
        chr,
        npc_id: chr.npc_id,
        enemy_pos,
        inv_chr_model_world,
        anim_model_poses: &live_anim_poses,
        calib_cache: Some(calib_cache),
    };

    // Build reverse lookup: `bone_to_track[bone_idx] = Some(track_idx)`.
    let mut bone_to_track = [-1i16; MAX_SKELETON_BONES];
    if has_t2b {
        for t in 0..(t2b_cnt as usize).min(num_transform_tracks as usize) {
            let b = ptr::read_unaligned((t2b_ptr as *const i16).add(t));
            if b >= 0 && (b as usize) < anim_skel.bone_count {
                bone_to_track[b as usize] = t as i16;
            }
        }
    } else {
        for b in 0..anim_skel.bone_count.min(num_transform_tracks as usize) {
            bone_to_track[b] = b as i16;
        }
    }

    // 3. Resolve every hitbox capsule's DummyPoly -> `(anim_bone_idx, local_mat)` and collect
    //    the minimal unique ancestor bone chain needed for FK.
    struct ResolvedEndpoint {
        anim_bone: usize,
        local_pos: Vec3,
    }
    struct ResolvedCap {
        slot: u8,
        radius: f32,
        p1: ResolvedEndpoint,
        p2: Option<ResolvedEndpoint>,
    }

    let mut resolved_caps: Vec<ResolvedCap> = Vec::with_capacity(capsules.len());
    let mut needed_bones: Vec<usize> = Vec::with_capacity(32);

    let mut add_chain = |leaf_bone: usize| -> bool {
        let mut cur = leaf_bone as i32;
        for _ in 0..32 {
            if cur < 0 || (cur as usize) >= anim_skel.bone_count {
                break;
            }
            let cu = cur as usize;
            if !needed_bones.contains(&cu) {
                if needed_bones.len() >= MAX_ANCESTOR_BONES {
                    return false;
                }
                needed_bones.push(cu);
            }
            let p = anim_skel.parent_of(cu);
            if p < 0 || p as i32 == cur {
                break;
            }
            cur = p as i32;
        }
        true
    };

    let mut first_failed_dmy = -1i32;
    let mut first_failed_attach = -1i32;
    for (slot_idx, &(d1, d2, rad)) in capsules.iter().enumerate() {
        if !rad.is_finite() || rad <= 0.01 || rad > 50.0 {
            continue;
        }
        let ep1 = skeleton::resolve_enemy_dmy_local_info(chr, d1 as i32).and_then(|info| {
            let mapped = map_flver_bone_to_anim_bone(
                info.attach_bone,
                info.local_mat,
                &anim_skel,
                model_skel.as_ref(),
                anim_to_mdl_map.as_ref(),
                flver_table.as_ref(),
                Some(&mut live_ctx),
            );
            if mapped.is_none() && first_failed_dmy < 0 {
                first_failed_dmy = d1 as i32;
                first_failed_attach = info.attach_bone;
            }
            let (ab, lm) = mapped?;
            Some(ResolvedEndpoint {
                anim_bone: ab,
                local_pos: lm.w_axis.truncate(),
            })
        });
        let ep2 = if d2 >= 0 && d2 != d1 {
            skeleton::resolve_enemy_dmy_local_info(chr, d2 as i32).and_then(|info| {
                let mapped = map_flver_bone_to_anim_bone(
                    info.attach_bone,
                    info.local_mat,
                    &anim_skel,
                    model_skel.as_ref(),
                    anim_to_mdl_map.as_ref(),
                    flver_table.as_ref(),
                    Some(&mut live_ctx),
                );
                if mapped.is_none() && first_failed_dmy < 0 {
                    first_failed_dmy = d2 as i32;
                    first_failed_attach = info.attach_bone;
                }
                let (ab, lm) = mapped?;
                Some(ResolvedEndpoint {
                    anim_bone: ab,
                    local_pos: lm.w_axis.truncate(),
                })
            })
        } else {
            None
        };

        let (p1, p2) = match (ep1, ep2) {
            (Some(a), b) => (a, b),
            (None, Some(b)) => (b, None),
            (None, None) => continue,
        };
        if !add_chain(p1.anim_bone) {
            break;
        }
        if let Some(ref b) = p2 {
            if !add_chain(b.anim_bone) {
                break;
            }
        }
        resolved_caps.push(ResolvedCap {
            slot: slot_idx as u8,
            radius: rad,
            p1,
            p2,
        });
    }

    if resolved_caps.is_empty() || needed_bones.is_empty() {
        if diag_log {
            let mod3b0_ptr = read_ptr_at(chr_addr, 0x3b0).unwrap_or(0);
            let mod3b0_vt_rva = if is_valid_user_range(mod3b0_ptr, 8, 8) {
                let vt = ptr::read_unaligned(mod3b0_ptr as *const usize);
                vt.saturating_sub(abis.exe_base)
            } else {
                0
            };
            let (mi_addr, flver_data, fb_tot, rest_n) = skeleton::diagnose_enemy_flver_bone_table(chr);
            logging::log_info(&format!(
                "W06d-R2 FkFail: npc=c{:04} anim={} reason=AttachUnmapped dmy={} attach_b={} anim_n={} mp_n={} mod3b0={:#x} vt_rva={:#x} map3b0={} mi={:#x} flver_data={:#x} flver_n={} rest_n={}",
                chr.npc_id.max(0),
                diag_anim_id,
                first_failed_dmy,
                first_failed_attach,
                anim_skel.bone_count,
                live_anim_poses.len(),
                mod3b0_ptr,
                mod3b0_vt_rva,
                u8::from(anim_to_mdl_map.is_some()),
                mi_addr,
                flver_data,
                fb_tot,
                rest_n,
            ));
        }
        return None;
    }

    // Sort `needed_bones` ascending so parents ALWAYS precede children in Havok skeletons!
    needed_bones.sort_unstable();

    // Collect animation track indices to sample via `samplePartialTracks` (`0..max_tracks_to_sample`).
    let mut track_ids = [0usize; MAX_ANCESTOR_BONES];
    let mut track_to_needed_idx = [0usize; MAX_ANCESTOR_BONES];
    let mut num_tracks = 0usize;
    let mut max_track_id = 0usize;
    for (ni, &bone_idx) in needed_bones.iter().enumerate() {
        let tid = bone_to_track[bone_idx];
        if tid >= 0 && (tid as i32) < num_transform_tracks {
            let tid_u = tid as usize;
            track_ids[num_tracks] = tid_u;
            track_to_needed_idx[num_tracks] = ni;
            num_tracks += 1;
            if tid_u > max_track_id {
                max_track_id = tid_u;
            }
        }
    }
    let partial_track_count = if num_tracks > 0 {
        (max_track_id + 1).min(num_transform_tracks as usize)
    } else {
        0
    };

    // 4. Calibrate `model_to_canon` using un-eased `physics_model_matrix` orientation + `model_matrix` scale
    //    (eliminating transient `ChrEasingModule` turn-lag that would otherwise freeze into the cache!).
    let (phys_world, mdl_world, scale_xyz) = safe_owned_ref(ptr::addr_of!(chr.chr_ctrl))
        .map(|ctrl| {
            (
                unpack_f32_model_matrix(&ctrl.physics_model_matrix),
                unpack_f32_model_matrix(&ctrl.model_matrix),
                Some(Vec3::new(
                    ctrl.scale_size_x,
                    ctrl.scale_size_y,
                    ctrl.scale_size_z,
                )),
            )
        })
        .unwrap_or((None, None, None));
    let calib_world = combine_physics_axes_with_model_scale(phys_world, mdl_world, scale_xyz);
    let model_to_canon = calibrate_model_to_canon(calib_world, enemy_fwd);

    // 5. Read extracted root motion + real `m_up` / `m_forward` (pure read-only, zero vcalls).
    let (root_motion_samples, root_motion_duration, root_motion_up, root_motion_forward) =
        read_extracted_root_motion(hka_anim_addr, abis.ref_frame_vtable);

    if diag_log {
        let right = er_horizontal_right(enemy_fwd);
        let p_det = phys_world.map(|m| m.determinant()).unwrap_or(0.0);
        let m_det = mdl_world.map(|m| m.determinant()).unwrap_or(0.0);
        let c_det = model_to_canon.determinant();
        let px = phys_world.map(|m| m.x_axis.truncate()).unwrap_or(Vec3::ZERO);
        let pz = phys_world.map(|m| m.z_axis.truncate()).unwrap_or(Vec3::ZERO);
        let mx = mdl_world.map(|m| m.x_axis.truncate()).unwrap_or(Vec3::ZERO);
        let mz = mdl_world.map(|m| m.z_axis.truncate()).unwrap_or(Vec3::ZERO);
        let rm_first = root_motion_samples.first().copied().unwrap_or([0.0; 4]);
        let rm_last = root_motion_samples.last().copied().unwrap_or([0.0; 4]);
        logging::log_info(&format!(
            "W06d-R1 HavokCalib: npc=c{:04} anim={} fwd=({:+.2},{:+.2}) right=({:+.2},{:+.2}) phys_x=({:+.2},{:+.2},{:+.2}) phys_z=({:+.2},{:+.2},{:+.2}) mdl_x=({:+.2},{:+.2},{:+.2}) mdl_z=({:+.2},{:+.2},{:+.2}) det(phys={:+.2} mdl={:+.2} m2c={:+.2}) m2c_x=({:+.2},{:+.2},{:+.2}) m2c_z=({:+.2},{:+.2},{:+.2}) rm(n={} dur={:.2}s up=({:+.1},{:+.1},{:+.1}) fwd=({:+.1},{:+.1},{:+.1}) s0=({:+.2},{:+.2},{:+.2},yaw={:+.1}deg) sn=({:+.2},{:+.2},{:+.2},yaw={:+.1}deg))",
            chr.npc_id.max(0),
            diag_anim_id,
            enemy_fwd.x,
            enemy_fwd.z,
            right.x,
            right.z,
            px.x, px.y, px.z,
            pz.x, pz.y, pz.z,
            mx.x, mx.y, mx.z,
            mz.x, mz.y, mz.z,
            p_det,
            m_det,
            c_det,
            model_to_canon.x_axis.x,
            model_to_canon.x_axis.y,
            model_to_canon.x_axis.z,
            model_to_canon.z_axis.x,
            model_to_canon.z_axis.y,
            model_to_canon.z_axis.z,
            root_motion_samples.len(),
            root_motion_duration,
            root_motion_up.x,
            root_motion_up.y,
            root_motion_up.z,
            root_motion_forward.x,
            root_motion_forward.y,
            root_motion_forward.z,
            rm_first[0],
            rm_first[1],
            rm_first[2],
            rm_first[3].to_degrees(),
            rm_last[0],
            rm_last[1],
            rm_last[2],
            rm_last[3].to_degrees(),
        ));
    }

    // 6. Sample `SWEEP_SAMPLE_COUNT` timestamps evenly across `[window_start, window_end]`!
    let t0 = window_start.clamp(0.0, duration);
    let t1 = window_end.clamp(t0, duration);
    // 16-byte aligned buffer (`HkQsTransform` has `align(16)`) sized only up to the highest needed track.
    let mut sampled_qs = if partial_track_count > 0 {
        vec![HkQsTransform::IDENTITY; partial_track_count]
    } else {
        Vec::new()
    };
    let mut bone_local = [HkQsTransform::IDENTITY; MAX_ANCESTOR_BONES];
    let mut bone_model_mat = [Mat4::IDENTITY; MAX_ANCESTOR_BONES];
    let mut samples = Vec::with_capacity(SWEEP_SAMPLE_COUNT * resolved_caps.len());

    for k in 0..SWEEP_SAMPLE_COUNT {
        let u = if SWEEP_SAMPLE_COUNT > 1 {
            (k as f32) / ((SWEEP_SAMPLE_COUNT - 1) as f32)
        } else {
            0.0
        };
        let tk = t0 + (t1 - t0) * u;

        // Initialize all needed bones with their Havok reference pose
        for (ni, &bone_idx) in needed_bones.iter().enumerate() {
            bone_local[ni] = anim_skel.ref_pose_of(bone_idx);
        }

        // Sample tracks `0..partial_track_count` in one call (no `+0x80 m_transformOffsets` dereference!).
        if partial_track_count > 0 {
            sample_fn(
                hka_anim_addr as *const c_void,
                tk,
                partial_track_count as u32,
                sampled_qs.as_mut_ptr(),
                0,
                ptr::null_mut(),
            );
            for ti in 0..num_tracks {
                let ni = track_to_needed_idx[ti];
                let tid = track_ids[ti];
                if tid < sampled_qs.len() {
                    bone_local[ni] = if blend_hint == 1 {
                        HkQsTransform::mul_additive(bone_local[ni], sampled_qs[tid])
                    } else {
                        sampled_qs[tid]
                    };
                }
            }
        }

        // Forward kinematics over our sorted minimal ancestor subset
        for (ni, &bone_idx) in needed_bones.iter().enumerate() {
            let local_m = bone_local[ni].to_mat4()?;
            let parent = anim_skel.parent_of(bone_idx);
            let parent_m = if parent >= 0 {
                needed_bones
                    .binary_search(&(parent as usize))
                    .ok()
                    .map(|pi| bone_model_mat[pi])
                    .unwrap_or(Mat4::IDENTITY)
            } else {
                Mat4::IDENTITY
            };
            bone_model_mat[ni] = parent_m * local_m;
        }

        for cap in &resolved_caps {
            let ni1 = needed_bones.binary_search(&cap.p1.anim_bone).ok()?;
            let p1_m = bone_model_mat[ni1].transform_point3(cap.p1.local_pos);
            let p2_m = if let Some(ref ep2) = cap.p2 {
                let ni2 = needed_bones.binary_search(&ep2.anim_bone).ok()?;
                bone_model_mat[ni2].transform_point3(ep2.local_pos)
            } else {
                p1_m
            };
            if !(p1_m.is_finite()
                && p2_m.is_finite()
                && p1_m.length_squared() <= 22.0 * 22.0
                && p2_m.length_squared() <= 22.0 * 22.0)
            {
                return None;
            }
            samples.push(ModelSpaceCapsuleSample {
                time_s: tk,
                sample_idx: k as u8,
                capsule_slot: cap.slot,
                p1_model: p1_m,
                p2_model: p2_m,
                radius: cap.radius,
            });
        }
    }

    if samples.is_empty() {
        return None;
    }

    Some(CachedSweepTrack {
        source: SweepSourceKind::HavokRealTime,
        window_start: t0,
        window_end: t1,
        model_to_canon,
        samples,
        root_motion_samples,
        root_motion_duration,
        root_motion_up,
        root_motion_forward,
    })
}

    /// One-shot `[F10]` Gate 1 bisection diagnostic: compare our `samplePartialTracks` + FK at the
    /// exact live frame `anim_time` directly against the engine's own live `hkaPose` (`ChrIns + 0x398/0x3a8`)
    /// and live `CSFD4ModelItem` FLVER bone world transform to isolate any mismatch to the exact layer.
    pub(crate) unsafe fn log_live_fk_bisection(
        chr: &ChrIns,
        hka_binding_addr: usize,
        enemy_pos: Vec3,
        enemy_fwd: Vec3,
        anim_id: i32,
        anim_time: f32,
        dmy_id: i32,
        live_dmy_world: Vec3,
    ) {
        let Some(abis) = verified_havok_abis() else { return };
        if !is_valid_user_range(hka_binding_addr, 0x60, 8) { return; }
        let Some(hka_anim_addr) = read_ptr_at(hka_binding_addr, 0x20) else { return };
        if !is_valid_user_range(hka_anim_addr, 0xb0, 8) { return; }
        let anim_vt = ptr::read_unaligned(hka_anim_addr as *const usize);
        let duration = ptr::read_unaligned((hka_anim_addr + 0x1c) as *const f32);
        let num_transform_tracks = ptr::read_unaligned((hka_anim_addr + 0x20) as *const i32);
        let sample_fn = if anim_vt == abis.spline_vtable {
            abis.spline_sample_partial
        } else if anim_vt == abis.interleaved_vtable {
            abis.interleaved_sample_partial
        } else {
            return;
        };
        let blend_hint = ptr::read_unaligned((hka_binding_addr + 0x58) as *const u8);
        let t2b_ptr = ptr::read_unaligned((hka_binding_addr + 0x28) as *const usize);
        let t2b_cnt = ptr::read_unaligned((hka_binding_addr + 0x30) as *const i32);
        let has_t2b = t2b_cnt > 0
            && t2b_cnt <= MAX_SKELETON_BONES as i32
            && is_valid_user_range(t2b_ptr, (t2b_cnt as usize) * 2, 2);

        let chr_addr = chr as *const ChrIns as usize;
        let Some(anim_imp_addr) = read_ptr_at(chr_addr, 0x398) else { return };
        let Some(anim_skel) = HkaSkeletonView::from_pose_importer_addr(anim_imp_addr) else { return };
        let model_imp_addr = read_ptr_at(chr_addr, 0x3a8);
        let model_skel = model_imp_addr.and_then(|a| HkaSkeletonView::from_pose_importer_addr(a));
        let anim_to_mdl_map = AnimToMdlMapView::from_chr_addr(chr_addr, abis.anim_to_mdl_vtable);
        let flver_table = skeleton::resolve_enemy_flver_bone_table(chr);
        let Some(dmy_info) = skeleton::resolve_enemy_dmy_local_info(chr, dmy_id) else { return };
        let live_anim_poses = read_live_anim_model_poses(anim_imp_addr, anim_skel.bone_count);
        let inv_chr_model_world = safe_owned_ref(ptr::addr_of!(chr.chr_ctrl))
            .and_then(|ctrl| unpack_f32_model_matrix(&ctrl.model_matrix))
            .and_then(|m| {
                let det = m.determinant();
                (det.is_finite() && det.abs() > 1e-6).then(|| m.inverse())
            });
        let mut live_ctx = LivePoseFallbackCtx {
            chr,
            npc_id: chr.npc_id,
            enemy_pos,
            inv_chr_model_world,
            anim_model_poses: &live_anim_poses,
            calib_cache: None,
        };
        let Some((anim_bone, eff_local_mat)) = map_flver_bone_to_anim_bone(
            dmy_info.attach_bone,
            dmy_info.local_mat,
            &anim_skel,
            model_skel.as_ref(),
            anim_to_mdl_map.as_ref(),
            flver_table.as_ref(),
            Some(&mut live_ctx),
        ) else { return };

        let right = er_horizontal_right(enemy_fwd);
        let to_canon = |w: Vec3| {
            let d = w - enemy_pos;
            Vec3::new(d.dot(right), d.y, d.dot(enemy_fwd))
        };
        let live_dmy_c = to_canon(live_dmy_world);
        let live_bone_mat = skeleton::sample_enemy_live_bone_world_mat(chr, enemy_pos, dmy_info.attach_bone);
        let live_bone_c = live_bone_mat.map(|m| to_canon(m.w_axis.truncate())).unwrap_or(Vec3::ZERO);

        // Read live `hkaPose` arrays at `anim_imp_addr + 0x48`:
        // +0x00 m_skeleton, +0x08 m_localPose (ptr+size), +0x18 m_modelPose (ptr+size)
        let pose_base = anim_imp_addr + 0x48;
        let live_lp_ptr = ptr::read_unaligned((pose_base + 0x08) as *const usize);
        let live_lp_cnt = ptr::read_unaligned((pose_base + 0x10) as *const i32);
        let live_mp_ptr = ptr::read_unaligned((pose_base + 0x18) as *const usize);
        let live_mp_cnt = ptr::read_unaligned((pose_base + 0x20) as *const i32);
        let has_live_lp = live_lp_cnt > 0
            && (live_lp_cnt as usize) <= MAX_SKELETON_BONES
            && is_valid_user_range(live_lp_ptr, (live_lp_cnt as usize) * mem::size_of::<HkQsTransform>(), 4);
        let has_live_mp = live_mp_cnt > 0
            && (live_mp_cnt as usize) <= MAX_SKELETON_BONES
            && is_valid_user_range(live_mp_ptr, (live_mp_cnt as usize) * mem::size_of::<HkQsTransform>(), 4);

        let (phys_world, mdl_world, scale_xyz) = safe_owned_ref(ptr::addr_of!(chr.chr_ctrl))
            .map(|ctrl| (
                unpack_f32_model_matrix(&ctrl.physics_model_matrix),
                unpack_f32_model_matrix(&ctrl.model_matrix),
                Some(Vec3::new(ctrl.scale_size_x, ctrl.scale_size_y, ctrl.scale_size_z)),
            ))
            .unwrap_or((None, None, None));
        let m2c = calibrate_model_to_canon(
            combine_physics_axes_with_model_scale(phys_world, mdl_world, scale_xyz),
            enemy_fwd,
        );

        let live_mp_bone_c = if has_live_mp && anim_bone < live_mp_cnt as usize {
            let qs = ptr::read_unaligned((live_mp_ptr as *const HkQsTransform).add(anim_bone));
            m2c * Vec3::new(qs.trans[0], qs.trans[1], qs.trans[2])
        } else {
            Vec3::splat(f32::NAN)
        };
        let live_mp_dmy_c = if has_live_mp && anim_bone < live_mp_cnt as usize {
            let qs = ptr::read_unaligned((live_mp_ptr as *const HkQsTransform).add(anim_bone));
            qs.to_mat4()
                .map(|bm| m2c * bm.transform_point3(eff_local_mat.w_axis.truncate()))
                .unwrap_or(Vec3::splat(f32::NAN))
        } else {
            Vec3::splat(f32::NAN)
        };

        // Build ancestor chain & sample `sample_fn` at exact `anim_time` and across 24 candidate timestamps
        let mut chain: Vec<usize> = Vec::new();
        let mut cur = anim_bone as i32;
        let mut parent_gt_child = false;
        for _ in 0..32 {
            if cur < 0 || (cur as usize) >= anim_skel.bone_count { break; }
            let cu = cur as usize;
            chain.push(cu);
            let p = anim_skel.parent_of(cu);
            if p >= 0 && (p as usize) > cu {
                parent_gt_child = true;
            }
            if p < 0 || p as i32 == cur { break; }
            cur = p as i32;
        }
        chain.reverse(); // root -> leaf order!

        let mut bone_to_track = [-1i16; MAX_SKELETON_BONES];
        if has_t2b {
            for t in 0..(t2b_cnt as usize).min(num_transform_tracks as usize) {
                let b = ptr::read_unaligned((t2b_ptr as *const i16).add(t));
                if b >= 0 && (b as usize) < anim_skel.bone_count {
                    bone_to_track[b as usize] = t as i16;
                }
            }
        } else {
            for b in 0..anim_skel.bone_count.min(num_transform_tracks as usize) {
                bone_to_track[b] = b as i16;
            }
        }
        let max_tid = chain
            .iter()
            .filter_map(|&b| (bone_to_track[b] >= 0).then_some(bone_to_track[b] as usize))
            .max()
            .unwrap_or(0);
        let n_samp = (max_tid + 1).min(num_transform_tracks as usize);
        let mut sampled_qs = vec![HkQsTransform::IDENTITY; n_samp];
        sample_fn(
            hka_anim_addr as *const c_void,
            anim_time.clamp(0.0, duration),
            n_samp as u32,
            sampled_qs.as_mut_ptr(),
            0,
            ptr::null_mut(),
        );

        let mut first_diff = String::from("none");
        let mut fk_acc = Mat4::IDENTITY;
        let mut fk_acc_conj = Mat4::IDENTITY;
        let mut fk_acc_live_lp = Mat4::IDENTITY;
        for &b in &chain {
            let tid = bone_to_track[b];
            let qs = if tid >= 0 && (tid as usize) < sampled_qs.len() {
                if blend_hint == 1 {
                    HkQsTransform::mul_additive(anim_skel.ref_pose_of(b), sampled_qs[tid as usize])
                } else {
                    sampled_qs[tid as usize]
                }
            } else {
                anim_skel.ref_pose_of(b)
            };
            if let Some(m) = qs.to_mat4() {
                fk_acc *= m;
            }
            let mut qs_conj = qs;
            qs_conj.rot[0] = -qs_conj.rot[0];
            qs_conj.rot[1] = -qs_conj.rot[1];
            qs_conj.rot[2] = -qs_conj.rot[2];
            if let Some(mc) = qs_conj.to_mat4() {
                fk_acc_conj *= mc;
            }
            if has_live_lp && b < live_lp_cnt as usize {
                let lqs = ptr::read_unaligned((live_lp_ptr as *const HkQsTransform).add(b));
                if let Some(lm) = lqs.to_mat4() {
                    fk_acc_live_lp *= lm;
                }
                if first_diff == "none" {
                    let dt = (Vec3::new(qs.trans[0], qs.trans[1], qs.trans[2])
                        - Vec3::new(lqs.trans[0], lqs.trans[1], lqs.trans[2]))
                    .length();
                    let q1 = Quat::from_xyzw(qs.rot[0], qs.rot[1], qs.rot[2], qs.rot[3]).normalize();
                    let q2 = Quat::from_xyzw(lqs.rot[0], lqs.rot[1], lqs.rot[2], lqs.rot[3]).normalize();
                    let ang_deg = (q1.dot(q2).abs().min(1.0).acos() * 2.0).to_degrees();
                    if dt > 0.05 || ang_deg > 10.0 {
                        let bname = anim_skel
                            .bone_name_bytes(b)
                            .map(|arr| {
                                let end = arr.iter().position(|&c| c == 0).unwrap_or(arr.len());
                                String::from_utf8_lossy(&arr[..end]).into_owned()
                            })
                            .unwrap_or_else(|| "?".to_string());
                        first_diff = format!("b={b}({bname}) tid={tid} dt={dt:.3}m dang={ang_deg:.1}deg");
                    }
                }
            }
        }
        let lp = eff_local_mat.w_axis.truncate();
        let fk_bone_c = m2c * fk_acc.w_axis.truncate();
        let fk_dmy_c = m2c * fk_acc.transform_point3(lp);
        let fk_conj_dmy_c = m2c * fk_acc_conj.transform_point3(lp);
        let fk_livelp_dmy_c = m2c * fk_acc_live_lp.transform_point3(lp);

        // Scan 24 timestamps across [0, duration] to see if our FK matches live_dmy_c at a shifted time!
        let mut best_t = -1.0f32;
        let mut best_t_err = f32::MAX;
        for si in 0..=24 {
            let ts = duration * (si as f32) / 24.0;
            sample_fn(
                hka_anim_addr as *const c_void,
                ts,
                n_samp as u32,
                sampled_qs.as_mut_ptr(),
                0,
                ptr::null_mut(),
            );
            let mut acc = Mat4::IDENTITY;
            for &b in &chain {
                let tid = bone_to_track[b];
                let qs = if tid >= 0 && (tid as usize) < sampled_qs.len() {
                    if blend_hint == 1 {
                        HkQsTransform::mul_additive(anim_skel.ref_pose_of(b), sampled_qs[tid as usize])
                    } else {
                        sampled_qs[tid as usize]
                    }
                } else {
                    anim_skel.ref_pose_of(b)
                };
                if let Some(m) = qs.to_mat4() {
                    acc *= m;
                }
            }
            let p_c = m2c * acc.transform_point3(lp);
            let e = (p_c - live_dmy_c).length();
            if e < best_t_err {
                best_t_err = e;
                best_t = ts;
            }
        }

        let aname = anim_skel
            .bone_name_bytes(anim_bone)
            .map(|arr| {
                let end = arr.iter().position(|&c| c == 0).unwrap_or(arr.len());
                String::from_utf8_lossy(&arr[..end]).into_owned()
            })
            .unwrap_or_else(|| "?".to_string());
        let flver_bname = flver_table
            .as_ref()
            .and_then(|ft| ft.flver_bone_name_ascii(dmy_info.attach_bone.max(0) as usize))
            .or_else(|| {
                model_skel
                    .as_ref()
                    .and_then(|ms| ms.bone_name_bytes(dmy_info.attach_bone.max(0) as usize))
            })
            .map(|arr| {
                let end = arr.iter().position(|&c| c == 0).unwrap_or(arr.len());
                String::from_utf8_lossy(&arr[..end]).into_owned()
            })
            .unwrap_or_else(|| "none".to_string());

        logging::log_info(&format!(
            "W06d-R2 FkBisect: anim={} t={:.2}/{:.2}s dmy={} attach_b={}({})->anim_b={}({}) map3b0={} flver_n={} anim_n={} mdl_n={} t2b={}({}) blend={} p>c={} dmy_lp=({:+.2},{:+.2},{:+.2}) | live_bone=({:+.2},{:+.2},{:+.2}) live_mp_bone=({:+.2},{:+.2},{:+.2}) fk_bone=({:+.2},{:+.2},{:+.2}) | live_dmy=({:+.2},{:+.2},{:+.2}) live_mp_dmy=({:+.2},{:+.2},{:+.2}) live_lp_fk=({:+.2},{:+.2},{:+.2}) fk_dmy=({:+.2},{:+.2},{:+.2}) fk_conj=({:+.2},{:+.2},{:+.2}) | best_t={:.2}s(err={:.2}m) first_lp_diff=[{}]",
            anim_id, anim_time, duration, dmy_id,
            dmy_info.attach_bone, flver_bname, anim_bone, aname,
            u8::from(anim_to_mdl_map.is_some()),
            dmy_info.flver_bone_count, anim_skel.bone_count,
            model_skel.as_ref().map(|m| m.bone_count).unwrap_or(0),
            u8::from(has_t2b), t2b_cnt, blend_hint, u8::from(parent_gt_child),
            lp.x, lp.y, lp.z,
            live_bone_c.x, live_bone_c.y, live_bone_c.z,
            live_mp_bone_c.x, live_mp_bone_c.y, live_mp_bone_c.z,
            fk_bone_c.x, fk_bone_c.y, fk_bone_c.z,
            live_dmy_c.x, live_dmy_c.y, live_dmy_c.z,
            live_mp_dmy_c.x, live_mp_dmy_c.y, live_mp_dmy_c.z,
            fk_livelp_dmy_c.x, fk_livelp_dmy_c.y, fk_livelp_dmy_c.z,
            fk_dmy_c.x, fk_dmy_c.y, fk_dmy_c.z,
            fk_conj_dmy_c.x, fk_conj_dmy_c.y, fk_conj_dmy_c.z,
            best_t, best_t_err, first_diff,
        ));
    }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_ref_frame_interpolates_translation_and_shortest_arc_yaw() {
        let samples = [
            [0.0, 0.0, 0.0, 0.0],
            [0.0, 0.0, -4.0, 0.5],
            [0.0, 0.0, -10.0, 1.0],
        ];
        // Midpoint between sample 0 and 1 (t = 0.25 of duration 1.0)
        let (p_mid, y_mid) = sample_default_ref_frame(&samples, 1.0, 0.25);
        assert!((p_mid.z - (-2.0)).abs() < 1e-4);
        assert!((y_mid - 0.25).abs() < 1e-4);

        // End clamp
        let (p_end, y_end) = sample_default_ref_frame(&samples, 1.0, 2.0);
        assert!((p_end.z - (-10.0)).abs() < 1e-4);
        assert!((y_end - 1.0).abs() < 1e-4);

        // Shortest-arc yaw wrap across +/- PI boundary
        let wrap_samples = [
            [0.0, 0.0, 0.0, 3.0],
            [0.0, 0.0, 0.0, -3.0],
        ];
        let (_, y_wrap) = sample_default_ref_frame(&wrap_samples, 1.0, 0.5);
        assert!(
            y_wrap.abs() > 3.1,
            "expected shortest-arc interpolation near +/-PI, got {y_wrap}"
        );
    }

    #[test]
    fn fk_chain_and_root_motion_pin_charge_envelope_to_world_ground() {
        // Parent rotates 90 deg around Y, child extends 2.0m along -Z -> rotates to -X
        let q90 = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let parent = HkQsTransform {
            trans: [0.0, 1.0, 0.0, 0.0],
            rot: [q90.x, q90.y, q90.z, q90.w],
            scale: [1.0, 1.0, 1.0, 0.0],
        };
        let child = HkQsTransform {
            trans: [0.0, 0.0, -2.0, 0.0],
            rot: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0, 0.0],
        };
        let mat = compose_fk_chain(&[parent, child]).expect("fk");
        let tip = mat.transform_point3(Vec3::ZERO);
        assert!((tip.x - (-2.0)).abs() < 1e-4);
        assert!((tip.y - 1.0).abs() < 1e-4);
        assert!(tip.z.abs() < 1e-4);

        // CachedSweepTrack with 10m forward root motion (`-Z` in ER Havok -> `+Z` canonical forward)
        let track = CachedSweepTrack {
            source: SweepSourceKind::HavokRealTime,
            window_start: 1.0,
            window_end: 2.0,
            model_to_canon: calibrate_model_to_canon(None, Vec3::NEG_Z),
            samples: vec![
                ModelSpaceCapsuleSample {
                    time_s: 1.0,
                    sample_idx: 0,
                    capsule_slot: 0,
                    p1_model: Vec3::new(0.0, 1.0, -1.5),
                    p2_model: Vec3::new(0.0, 1.0, -2.5),
                    radius: 0.8,
                },
                ModelSpaceCapsuleSample {
                    time_s: 2.0,
                    sample_idx: 1,
                    capsule_slot: 0,
                    p1_model: Vec3::new(0.0, 1.0, -1.5),
                    p2_model: Vec3::new(0.0, 1.0, -2.5),
                    radius: 0.8,
                },
            ],
            root_motion_samples: vec![
                [0.0, 0.0, 0.0, 0.0],
                [0.0, 0.0, -2.0, 0.0],
                [0.0, 0.0, -12.0, 0.0],
            ],
            root_motion_duration: 2.0,
            root_motion_up: Vec3::Y,
            root_motion_forward: Vec3::NEG_Z,
        };

        let mut out_t0 = Vec::new();
        let eval_t0 = track.evaluate_at_time(0.0, &mut out_t0);
        assert!(
            (eval_t0.root_travel_m - 10.0).abs() < 1e-3,
            "expected 10m charge travel, got {}",
            eval_t0.root_travel_m
        );
        assert!((eval_t0.root_disp_canon.z - 10.0).abs() < 1e-3);
        // Window midpoint t_mid = 1.5s is at root -7.0m -> pivot_xz = (0.0, +7.0m), pivot_yaw = 0
        assert!((eval_t0.pivot_xz.y - 7.0).abs() < 1e-3);
        assert!(eval_t0.pivot_yaw.abs() < 1e-4);
        // At t_now=0.0, sample at t=1.0 starts at 2.0 + 1.5 = 3.5m fwd; sample at t=2.0 ends at 12.0 + 2.5 = 14.5m fwd
        assert!((out_t0[0].p1.z - 3.5).abs() < 1e-3);
        assert!((out_t0[1].p2.z - 14.5).abs() < 1e-3);

        // At t_now=1.5 (halfway through charge, root is at -7.0m), remaining end is 5.0 + 2.5 = 7.5m ahead!
        let mut out_tmid = Vec::new();
        track.evaluate_at_time(1.5, &mut out_tmid);
        assert!((out_tmid[1].p2.z - 7.5).abs() < 1e-3);
    }

    #[test]
    fn calibrate_model_to_canon_preserves_npc_scale_and_er_left_handed_axes() {
        // ER left-handed world: enemy facing +X has true world right = Y x (+X) = (0, 0, -1),
        // character LEFT = +X_model = (0, 0, +1) = -right, and +Z_model = -fwd = (-1, 0, 0).
        // With 1.5x Giant NpcParam model scale:
        let fwd = Vec3::X;
        let right = er_horizontal_right(fwd); // (0, 0, -1)
        assert!((right - Vec3::NEG_Z).length() < 1e-5);
        let left = -right; // (0, 0, +1)
        let model_world = Mat4::from_cols(
            (left * 1.5).extend(0.0),
            (Vec3::Y * 1.5).extend(0.0),
            (-fwd * 1.5).extend(0.0),
            Vec3::new(100.0, 20.0, -50.0).extend(1.0),
        );
        let m = calibrate_model_to_canon(Some(model_world), fwd);
        assert!(
            (m.determinant() - (1.5f32.powi(3))).abs() < 1e-3,
            "proper orientation+scale must preserve positive det, got {}",
            m.determinant()
        );
        // Right-hand weapon in ER Havok sits at p_model = (-1.0, +2.0, -3.0) (x=-1 -> right side, z=-3 -> forward)
        let p = m * Vec3::new(-1.0, 2.0, -3.0);
        assert!((p.x - 1.5).abs() < 1e-4, "ER -X_model must map to +right, got {}", p.x);
        assert!((p.y - 3.0).abs() < 1e-4);
        assert!((p.z - 4.5).abs() < 1e-4, "ER -Z_model must map to +fwd, got {}", p.z);

        // Fallback (model_world = None) must agree with 1.0x ER Havok left-handed convention!
        let fb = calibrate_model_to_canon(None, fwd);
        let p_fb = fb * Vec3::new(-1.0, 2.0, -3.0);
        assert!((p_fb - Vec3::new(1.0, 2.0, 3.0)).length() < 1e-4);
    }

    #[test]
    fn combine_physics_axes_with_model_scale_eliminates_easing_turn_lag() {
        // Enemy physics faces -Z (`physics_model_matrix` aligned with -Z), while eased `model_matrix`
        // still lags 40 deg behind with 1.5x Giant NpcParam scale.
        let fwd = Vec3::NEG_Z;
        let phys = Mat4::IDENTITY; // ER identity: +X=Left, +Y=Up, +Z=-fwd
        let lagged = Mat4::from_scale_rotation_translation(
            Vec3::splat(1.5),
            Quat::from_rotation_y(40.0f32.to_radians()),
            Vec3::new(10.0, 0.0, 5.0),
        );
        let combined = combine_physics_axes_with_model_scale(Some(phys), Some(lagged), None).unwrap();
        let m2c = calibrate_model_to_canon(Some(combined), fwd);
        // Must have ZERO 40-deg rotation skew and exact 1.5x scale!
        let p = m2c * Vec3::new(-1.0, 1.0, -2.0);
        assert!((p - Vec3::new(1.5, 1.5, 3.0)).length() < 1e-4, "got {p:?}");
    }

    #[test]
    fn root_motion_turning_charge_respects_m_up_and_matches_world_ground_truth() {
        // Simulate an ER enemy facing oblique direction `fwd` executing a curving charge that turns
        // +30 deg toward its RIGHT in ER Havok (`Quat::from_axis_angle(m_up, +30deg) * (-Z) = (-sin 30, 0, -cos 30)`).
        let fwd = Vec3::new(0.6, 0.0, -0.8).normalize();
        let right = er_horizontal_right(fwd);
        let left = -right;
        let enemy_root_t0 = Vec3::new(12.0, 1.0, -7.0);
        let model_world_t0 = Mat4::from_cols(
            left.extend(0.0),
            Vec3::Y.extend(0.0),
            (-fwd).extend(0.0),
            enemy_root_t0.extend(1.0),
        );

        let yaw_lock = 20.0f32.to_radians();
        let yaw_hit = 35.0f32.to_radians();
        let pos_lock_m = Vec3::new(-0.5, 0.0, -2.0);
        let pos_hit_m = Vec3::new(-2.8, 0.0, -8.5);
        // Right-hand halberd tip in model space (`x = -1.2` = right side, `z = -2.0` = forward)
        let halberd_m = Vec3::new(-1.2, 1.4, -2.0);

        for rm_up in [Vec3::Y, Vec3::NEG_Y] {
            let track = CachedSweepTrack {
                source: SweepSourceKind::HavokRealTime,
                window_start: 2.0,
                window_end: 3.0,
                model_to_canon: calibrate_model_to_canon(Some(model_world_t0), fwd),
                samples: vec![
                    ModelSpaceCapsuleSample {
                        time_s: 2.0,
                        sample_idx: 0,
                        capsule_slot: 0,
                        p1_model: halberd_m,
                        p2_model: halberd_m + Vec3::new(-0.3, 0.0, -1.0),
                        radius: 0.75,
                    },
                    ModelSpaceCapsuleSample {
                        time_s: 3.0,
                        sample_idx: 1,
                        capsule_slot: 0,
                        p1_model: halberd_m,
                        p2_model: halberd_m + Vec3::new(-0.3, 0.0, -1.0),
                        radius: 0.75,
                    },
                ],
                root_motion_samples: vec![
                    [0.0, 0.0, 0.0, 0.0],
                    [pos_lock_m.x, 0.0, pos_lock_m.z, yaw_lock],
                    [pos_hit_m.x, 0.0, pos_hit_m.z, yaw_hit],
                ],
                root_motion_duration: 3.0,
                root_motion_up: rm_up,
                root_motion_forward: Vec3::NEG_Z,
            };

            // Ground truth in world space at t_lock (1.5s) and t_hit (3.0s):
            let q_lock = Quat::from_axis_angle(rm_up, yaw_lock);
            let q_hit = Quat::from_axis_angle(rm_up, yaw_hit);
            let world_pos_lock = model_world_t0.transform_point3(pos_lock_m);
            let world_fwd_lock = model_world_t0.transform_vector3(q_lock * Vec3::NEG_Z).normalize();
            let world_right_lock = er_horizontal_right(world_fwd_lock);
            let true_halberd_world_at_hit =
                model_world_t0.transform_point3(q_hit * halberd_m + pos_hit_m);

            // Evaluate track relative to t_lock = 1.5s and reconstruct world point from locked pose:
            let (pred_p1_canon, _, _) = track
                .evaluate_slot_at_query_time(3.0, 1.5, 0)
                .expect("slot 0");
            let pred_world = world_pos_lock
                + world_right_lock * pred_p1_canon.x
                + Vec3::Y * pred_p1_canon.y
                + world_fwd_lock * pred_p1_canon.z;

            assert!(
                (pred_world - true_halberd_world_at_hit).length() < 1e-3,
                "rm_up={rm_up:?}: pred={pred_world:?} vs true={true_halberd_world_at_hit:?}"
            );
        }
    }

    #[test]
    fn flver_bone_mapper_walks_non_animated_helper_child_and_never_blindly_indexes_unmapped() {
        // Simulated anim_skel with 3 bones: [0]="Master", [1]="[Support]_Head_Horse", [2]="R_Weapon"
        let n0 = b"Master\0";
        let n1 = b"[Support]_Head_Horse\0";
        let n2 = b"R_Weapon\0";
        let parents: [i16; 3] = [-1, 0, 0];
        let bones: [[usize; 2]; 3] = [
            [n0.as_ptr() as usize, 0],
            [n1.as_ptr() as usize, 0],
            [n2.as_ptr() as usize, 0],
        ];
        let ref_poses = [HkQsTransform::IDENTITY; 3];
        let anim_skel = HkaSkeletonView {
            bone_count: 3,
            parents_ptr: parents.as_ptr(),
            bones_ptr: bones.as_ptr() as usize,
            ref_pose_ptr: ref_poses.as_ptr(),
            ref_pose_count: 3,
        };

        // Simulated FLVER bone table with 4 bones (stride 0x40):
        //   fb=0 ("Master", parent=-1)
        //   fb=1 ("R_Weapon", parent=0) -> mapped via 0x3B0 to anim_idx=2!
        //   fb=2 ("R_Weapon_Helper", parent=1) -> unmapped (-1) in 0x3B0, must walk up to fb=1!
        //   fb=3 ("Orphan_Cloth", parent=-1) -> unmapped (-1) & name absent -> MUST return None!
        let w0: Vec<u16> = "Master\0".encode_utf16().collect();
        let w1: Vec<u16> = "R_Weapon\0".encode_utf16().collect();
        let w2: Vec<u16> = "R_Weapon_Helper\0".encode_utf16().collect();
        let w3: Vec<u16> = "Orphan_Cloth\0".encode_utf16().collect();
        let mut flver_buf = vec![0u8; 4 * 0x40];
        let write_fb = |buf: &mut [u8], idx: usize, wptr: usize, parent: i16| {
            let base = idx * 0x40;
            buf[base + 0x20..base + 0x28].copy_from_slice(&wptr.to_le_bytes());
            buf[base + 0x2c..base + 0x2e].copy_from_slice(&parent.to_le_bytes());
        };
        write_fb(&mut flver_buf, 0, w0.as_ptr() as usize, -1);
        write_fb(&mut flver_buf, 1, w1.as_ptr() as usize, 0);
        write_fb(&mut flver_buf, 2, w2.as_ptr() as usize, 1);
        write_fb(&mut flver_buf, 3, w3.as_ptr() as usize, -1);

        // Rest model matrices (DL_MTX43 = 3 rows of [X.i, Y.i, Z.i, T.i]):
        //   M_rest[1] = R_y(90 deg) + T(1.0, 2.0, 0.0)
        //   M_rest[2] = M_rest[1] * T(0.0, 0.0, 1.5)
        let m_anc = Mat4::from_rotation_translation(
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            Vec3::new(1.0, 2.0, 0.0),
        );
        let t_rel = Mat4::from_translation(Vec3::new(0.0, 0.0, 1.5));
        let m_orig = m_anc * t_rel;
        let pack_mtx43 = |m: Mat4| -> [[f32; 4]; 3] {
            [
                [m.x_axis.x, m.y_axis.x, m.z_axis.x, m.w_axis.x],
                [m.x_axis.y, m.y_axis.y, m.z_axis.y, m.w_axis.y],
                [m.x_axis.z, m.y_axis.z, m.z_axis.z, m.w_axis.z],
            ]
        };
        let rest_mats: [[[f32; 4]; 3]; 4] = [
            pack_mtx43(Mat4::IDENTITY),
            pack_mtx43(m_anc),
            pack_mtx43(m_orig),
            pack_mtx43(Mat4::IDENTITY),
        ];

        let flver_table = EnemyFlverBoneTable::from_raw_parts(
            4,
            flver_buf.as_ptr() as usize,
            4,
            rest_mats.as_ptr() as usize,
        );
        let map_arr: [i16; 4] = [0, 2, -1, -1];
        let map_view = AnimToMdlMapView::from_slice(&map_arr);
        let dmy_local = Mat4::from_translation(Vec3::new(0.25, 0.0, 2.0));

        unsafe {
            // 1. Direct 0x3B0 lookup: fb=1 maps to anim_idx=2 ("R_Weapon"), NOT anim_idx=1 ("[Support]_Head_Horse")!
            let (idx1, mat1) = map_flver_bone_to_anim_bone(
                1,
                dmy_local,
                &anim_skel,
                None,
                Some(&map_view),
                Some(&flver_table),
                None,
            )
            .expect("fb=1 must map via 0x3B0");
            assert_eq!(idx1, 2);
            assert!((mat1.w_axis.truncate() - dmy_local.w_axis.truncate()).length() < 1e-5);

            // 2. Non-animated helper child fb=2 walks up to parent fb=1 (anim_idx=2) and composes
            //    `M_rest[1]^{-1} * M_rest[2] * dmy_local` == `t_rel * dmy_local` to < 1e-5!
            let (idx2, mat2) = map_flver_bone_to_anim_bone(
                2,
                dmy_local,
                &anim_skel,
                None,
                Some(&map_view),
                Some(&flver_table),
                None,
            )
            .expect("fb=2 helper must walk up to animated parent fb=1");
            assert_eq!(idx2, 2);
            let expected_pos = (t_rel * dmy_local).w_axis.truncate();
            assert!(
                (mat2.w_axis.truncate() - expected_pos).length() < 1e-5,
                "expected {expected_pos:?}, got {:?}",
                mat2.w_axis.truncate()
            );

            // 3. Unmapped bone (even when fb < anim_skel.bone_count with no map & no flver_table)
            //    MUST return None instead of blindly indexing anim_skel[fb]!
            assert!(
                map_flver_bone_to_anim_bone(1, dmy_local, &anim_skel, None, None, None, None)
                    .is_none(),
                "unverified fb < anim_skel.bone_count must NEVER blindly index anim_skel!"
            );
            assert!(
                map_flver_bone_to_anim_bone(
                    3,
                    dmy_local,
                    &anim_skel,
                    None,
                    Some(&map_view),
                    Some(&flver_table),
                    None,
                )
                .is_none(),
                "unmapped orphan FLVER bone must return None cleanly"
            );
        }
    }

    #[test]
    fn live_pose_calibrator_matches_direct_bones_and_discovers_rigid_weapon_parent_across_motion() {
        let mut cache = LiveBoneCalibrationCache::default();

        // 1. Direct animated bone match (< 3cm, < 5 deg) resolves on frame 0!
        let anim_poses_0 = [
            Mat4::from_translation(Vec3::new(0.0, 1.0, 0.0)),
            Mat4::from_rotation_translation(
                Quat::from_rotation_y(0.6),
                Vec3::new(-1.2, 2.0, -0.5),
            ),
            Mat4::from_translation(Vec3::new(1.5, 2.0, 0.0)),
        ];
        let hit_direct = cache
            .observe_live_bone_frame(3251, 42, anim_poses_0[1], &anim_poses_0)
            .expect("direct 3D pose match must succeed immediately");
        assert_eq!(hit_direct.anim_bone, 1);
        assert!(hit_direct.rel_mat.w_axis.truncate().length() < 1e-5);

        // 2. Non-animated rigid weapon bone (fb=169) attached at offset (0.15, 0.0, -1.4) to anim_bone=1:
        //    bone=0 stays static, bone=2 rotates differently, bone=1 swings 40 deg across 8 frames!
        let true_rel = Mat4::from_rotation_translation(
            Quat::from_rotation_x(0.35),
            Vec3::new(0.15, 0.0, -1.4),
        );
        let mut calibrated = None;
        for f in 0..8 {
            let ang = (f as f32) * (40.0f32.to_radians() / 7.0);
            let m0 = Mat4::from_translation(Vec3::new(0.0, 1.0, 0.0));
            let m1 = Mat4::from_rotation_translation(
                Quat::from_rotation_y(ang),
                Vec3::new(-1.0, 2.0, -0.4),
            );
            let m2 = Mat4::from_rotation_translation(
                Quat::from_rotation_z(-ang * 0.7),
                Vec3::new(-0.8, 2.1, -0.3),
            );
            let poses = [m0, m1, m2];
            let s_weapon = m1 * true_rel;
            if let Some(cal) = cache.observe_live_bone_frame(3251, 169, s_weapon, &poses) {
                calibrated = Some(cal);
                break;
            }
        }
        let cal = calibrated.expect("rigid weapon parent must calibrate once rotation >= 15 deg");
        assert_eq!(cal.anim_bone, 1, "must pick true rigid parent anim_bone=1");
        assert!(
            (cal.rel_mat.w_axis.truncate() - true_rel.w_axis.truncate()).length() < 1e-3,
            "calibrated static offset must match true_rel to < 1mm"
        );
    }
}
