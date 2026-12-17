//! Safe read-only Elden Ring `c0000` & `ChrAsm` weapon skeleton / Dummy Poly world transform
//! reader and FFXIV `BPID` anchor mapper (`W02a` Gate b).
//!
//! Strictly read-only, zero hooks, null-guarded at every pointer hop, and wrapped in
//! `std::panic::catch_unwind`. Any unavailable or out-of-range anchor cleanly falls back
//! to the character root transform and increments the telemetry fallback counter.

use std::panic::{self, AssertUnwindSafe};
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use eldenring::cs::{ChrIns, WorldChrMan};
use fromsoftware_shared::{F32ModelMatrix, FromStatic, OwnedPtr};
use glam::{Mat4, Vec3, Vec4};

use crate::game_state::GameSnapshot;
use crate::logging;
use crate::ring_pass::RingVertex;

/// Maximum plausible distance (meters) from `player_pos` for a player or held-weapon bone/DummyPoly.
pub const MAX_ANCHOR_DISTANCE_M: f32 = 6.0;

static TOTAL_FALLBACK_COUNT: AtomicU64 = AtomicU64::new(0);
static FIRST_SKELETON_LOGGED: AtomicBool = AtomicBool::new(false);

pub fn total_fallback_count() -> u64 {
    TOTAL_FALLBACK_COUNT.load(Ordering::Relaxed)
}

/// Logical anatomical / weapon anchor categories mapped from FFXIV AVFX `BPID`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(usize)]
pub enum BpidAnchorKind {
    /// `BPID 0`: Character ground root (`c0000` root / feet).
    CharacterRoot = 0,
    /// `BPID 29, 26` (and default): Torso / waist / spine center (`n_hara`, `c0000` dmy 220/200).
    TorsoCenter = 1,
    /// `BPID 1..=5`: Head / upper chest (`c0000` dmy 100/130).
    ChestHead = 2,
    /// `BPID 16`: Centered chest-front launch anchor (`eid_c0101b0001.eid`: `n_root + (0, 1.28, 0.75)`).
    RightHand = 3,
    /// `BPID 30`: Main-hand katana hilt / weapon root (`ChrAsm` slot 11 bone 0 / dmy 100).
    RightWeaponHilt = 4,
    /// `BPID 77`: Main-hand katana blade / sword tip (`ChrAsm` slot 11 blade dmy 102 / tip).
    RightWeaponTip = 5,
    /// `BPID 17, 78`: Off-hand / left waist katana sheath (`Saya`, `ChrAsm` slot 13/12).
    LeftWeaponOrSheath = 6,
    /// `BPID 11, 35`: Left calf/foot (`j_asi_c_l` / `j_asi_d_l`).
    LeftFoot = 7,
    /// `BPID 10, 34`: Right calf/foot (`j_asi_c_r` / `j_asi_d_r`).
    RightFoot = 8,
    /// `BPID 30`: `n_hara_noanim_trans` + `(0, -0.032, +0.040)` (`Y ≈ 1.045m, Z ≈ 0.040m`, upright horizontal).
    TorsoNoAnim = 9,
    /// `BPID 32`: `j_te_r` + `(+0.060, 0, 0)` (right hand palm).
    RightHandPalm = 10,
    /// `BPID 33`: `j_te_l` + `(+0.060, 0, 0)` (left hand palm).
    LeftHand = 11,
    /// `BPID 6`: `j_sako_r` (right clavicle / shoulder, verified from `eid_c0101b0001.eid`).
    RightShoulder = 12,
    /// `BPID 7`: `j_sako_l` (left clavicle / shoulder, verified from `eid_c0101b0001.eid`).
    LeftShoulder = 13,
    /// `BPID 8`: `j_ude_b_r` (right forearm, verified from `eid_c0101b0001.eid`).
    RightForearm = 14,
    /// `BPID 9`: `j_ude_b_l` (left forearm, verified from `eid_c0101b0001.eid`).
    LeftForearm = 15,
    /// `BPID 43`: `j_kao + (+0.051, -0.032, -0.028)` (right eye, verified from `eid_c0101b0001.eid`).
    RightEye = 16,
    /// `BPID 44`: `j_kao + (+0.051, -0.032, +0.028)` (left eye, verified from `eid_c0101b0001.eid`).
    LeftEye = 17,
}

impl BpidAnchorKind {
    pub const COUNT: usize = 18;

    pub const ALL: [BpidAnchorKind; Self::COUNT] = [
        Self::CharacterRoot,
        Self::TorsoCenter,
        Self::ChestHead,
        Self::RightHand,
        Self::RightWeaponHilt,
        Self::RightWeaponTip,
        Self::LeftWeaponOrSheath,
        Self::LeftFoot,
        Self::RightFoot,
        Self::TorsoNoAnim,
        Self::RightHandPalm,
        Self::LeftHand,
        Self::RightShoulder,
        Self::LeftShoulder,
        Self::RightForearm,
        Self::LeftForearm,
        Self::RightEye,
        Self::LeftEye,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::CharacterRoot => "Root(BPID0)",
            Self::TorsoCenter => "Torso(BPID29)",
            Self::ChestHead => "Head(BPID3)",
            Self::RightHand => "ChestFront(BPID16)",
            Self::RightWeaponHilt => "KatanaHilt(BPID77)",
            Self::RightWeaponTip => "KatanaTip(BPID77Tip)",
            Self::LeftWeaponOrSheath => "Sheath(BPID78)",
            Self::LeftFoot => "LFoot(BPID35)",
            Self::RightFoot => "RFoot(BPID34)",
            Self::TorsoNoAnim => "TorsoNoAnim(BPID30)",
            Self::RightHandPalm => "RHand(BPID32)",
            Self::LeftHand => "LHand(BPID33)",
            Self::RightShoulder => "RShoulder(BPID6)",
            Self::LeftShoulder => "LShoulder(BPID7)",
            Self::RightForearm => "RForearm(BPID8)",
            Self::LeftForearm => "LForearm(BPID9)",
            Self::RightEye => "REye(BPID43)",
            Self::LeftEye => "LEye(BPID44)",
        }
    }

    /// Anatomical default local offset `(right_x, up_y, forward_z)` relative to character root
    /// when falling back or before live bone/DummyPoly lookup.
    pub const fn default_root_local_offset(self) -> Vec3 {
        match self {
            Self::CharacterRoot => Vec3::new(0.0, 0.08, 0.0),
            Self::TorsoCenter => Vec3::new(0.0, 1.045, 0.04),
            Self::ChestHead => Vec3::new(0.0, 1.55, 0.05),
            Self::RightHand => Vec3::new(0.0, 1.28, 0.75),
            Self::RightWeaponHilt => Vec3::new(0.30, 1.06, 0.36),
            Self::RightWeaponTip => Vec3::new(0.34, 1.38, 1.12),
            Self::LeftWeaponOrSheath => Vec3::new(-0.26, 0.96, -0.05),
            Self::LeftFoot => Vec3::new(-0.16, 0.24, 0.02),
            Self::RightFoot => Vec3::new(0.16, 0.24, 0.02),
            Self::TorsoNoAnim => Vec3::new(0.0, 1.045, 0.04),
            Self::RightHandPalm => Vec3::new(0.32, 1.15, 0.35),
            Self::LeftHand => Vec3::new(-0.32, 1.15, 0.35),
            Self::RightShoulder => Vec3::new(0.20, 1.38, 0.02),
            Self::LeftShoulder => Vec3::new(-0.20, 1.38, 0.02),
            Self::RightForearm => Vec3::new(0.30, 1.14, 0.16),
            Self::LeftForearm => Vec3::new(-0.30, 1.14, 0.16),
            Self::RightEye => Vec3::new(0.0282, 1.582, 0.1014),
            Self::LeftEye => Vec3::new(-0.0282, 1.582, 0.1014),
        }
    }
}

/// Telemetry tag indicating how an anchor transform was resolved on this frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnchorSource {
    /// Resolved from a live FLVER DummyPoly entry (`bone_world_mat * dmy_local_mat`).
    LiveDmyPoly,
    /// Resolved from a live `CSFD4LocationMtx43ArrayEntity` world bone matrix (`DL_MTX43`).
    LiveBone,
    /// Resolved from `ChrCtrl::model_matrix` + anatomical local offset.
    ModelMatrixOffset,
    /// Fallback to `CSChrPhysicsModule` root position/orientation + anatomical local offset.
    RootFallback,
}

/// Orthonormal world-space transform for a single resolved anchor.
#[derive(Debug, Clone, Copy)]
pub struct AnchorTransform {
    /// World transform matrix usable directly by AVFX binders (`col0=right, col1=up, col2=forward, col3=pos`).
    pub world_matrix: Mat4,
    /// True 3D local X/Y/Z axes of the underlying bone/DummyPoly for 3D debug coordinate visualization.
    pub debug_axes: [Vec3; 3],
    pub position: Vec3,
    pub right: Vec3,
    pub up: Vec3,
    pub forward: Vec3,
    pub source: AnchorSource,
}

impl AnchorTransform {
    pub const EMPTY: Self = Self {
        world_matrix: Mat4::IDENTITY,
        debug_axes: [Vec3::X, Vec3::Y, Vec3::Z],
        position: Vec3::ZERO,
        right: Vec3::X,
        up: Vec3::Y,
        forward: Vec3::Z,
        source: AnchorSource::RootFallback,
    };
}

impl Default for AnchorTransform {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// Complete per-frame snapshot of the player's `c0000` & weapon skeleton anchors.
#[derive(Debug, Clone, Copy)]
pub struct PlayerSkeletonSnapshot {
    pub valid: bool,
    pub root_matrix: Mat4,
    pub anchors: [AnchorTransform; BpidAnchorKind::COUNT],
    /// Native weapon EID 3/4/5 (base, center, tip) exported as FLVER dummies.
    subweapon_points: [Option<Mat4>; 3],
    pub body_bone_count: u32,
    pub body_dmy_group_count: u32,
    pub weapon_bone_count: u32,
    pub weapon_dmy_group_count: u32,
    pub live_anchor_hits: u32,
    pub fallback_count: u64,
}

impl PlayerSkeletonSnapshot {
    pub const EMPTY: Self = Self {
        valid: false,
        root_matrix: Mat4::IDENTITY,
        anchors: [AnchorTransform::EMPTY; BpidAnchorKind::COUNT],
        subweapon_points: [None; 3],
        body_bone_count: 0,
        body_dmy_group_count: 0,
        weapon_bone_count: 0,
        weapon_dmy_group_count: 0,
        live_anchor_hits: 0,
        fallback_count: 0,
    };
}

impl Default for PlayerSkeletonSnapshot {
    fn default() -> Self {
        Self::EMPTY
    }
}

/// Map a character AVFX `BPID` to an Elden Ring anchor.
///
/// Verified directly against local FFXIV `chara/human/c0101/skeleton/base/b0001/eid_c0101b0001.eid`
/// + `skl_c0101b0001.sklb`:
/// - `0`: `n_root` (ground, `Y = 0`)
/// - `1..=5, 25, 26, 27, 42`: `j_kao` / head
/// - `43`: right eye (`j_kao + (+0.051, -0.032, -0.028)`), `44`: left eye (`j_kao + (+0.051, -0.032, +0.028)`)
/// - `16`: `n_root` + `(0, 1.28, 0.75)` (chest-front launch point for projectiles)
/// - `18, 28, 29, 31`: `n_hara` / `j_sebo_c` / `n_root+(0, 1.045, 0.04)` / `j_kosi` (torso center)
/// - `30`: `n_hara_noanim_trans` (rest `Y = 1.0768m`) + `(0, -0.032, +0.04)` = `Y ≈ 1.045m, Z ≈ 0.04m`,
///         upright horizontal frame that tracks character translation without pitching during flips
/// - `32`: `j_te_r` + `(+0.06, 0, 0)` (right hand palm)
/// - `33`: `j_te_l` + `(+0.06, 0, 0)` (left hand palm, e.g. `7506` Corps-a-corps start)
/// - `34`: `j_asi_d_r` (right foot), `35`: `j_asi_d_l` (left foot)
/// - `77`: `n_buki_r` (main-hand right weapon), `78, 17`: `n_buki_l` (off-hand / left weapon)
pub const fn map_bpid_to_anchor(bpid: i32) -> BpidAnchorKind {
    match bpid {
        0 => BpidAnchorKind::CharacterRoot,
        1..=5 | 25 | 26 | 27 | 42 => BpidAnchorKind::ChestHead,
        43 => BpidAnchorKind::RightEye,
        44 => BpidAnchorKind::LeftEye,
        6 | 108 | 110 => BpidAnchorKind::RightShoulder,
        7 | 109 | 111 => BpidAnchorKind::LeftShoulder,
        8 => BpidAnchorKind::RightForearm,
        9 => BpidAnchorKind::LeftForearm,
        10 | 34 => BpidAnchorKind::RightFoot,
        11 | 35 => BpidAnchorKind::LeftFoot,
        16 => BpidAnchorKind::RightHand,
        17 | 78 => BpidAnchorKind::LeftWeaponOrSheath,
        30 => BpidAnchorKind::TorsoNoAnim,
        32 => BpidAnchorKind::RightHandPalm,
        33 => BpidAnchorKind::LeftHand,
        77 => BpidAnchorKind::RightWeaponHilt,
        18 | 28 | 29 | 31 | _ => BpidAnchorKind::TorsoCenter,
    }
}

/// Build a right-handed orthonormal basis `Mat4` from `pos`, horizontal/3D `fwd`, and reference `up_hint`.
pub fn build_orthonormal_basis_mat4(pos: Vec3, fwd: Vec3, up_hint: Vec3) -> (Mat4, Vec3, Vec3, Vec3) {
    let f = if fwd.length_squared() > 1e-5 && fwd.is_finite() {
        fwd.normalize()
    } else {
        Vec3::Z
    };
    let u_raw = if up_hint.length_squared() > 1e-5 && up_hint.is_finite() {
        up_hint.normalize()
    } else {
        Vec3::Y
    };
    let mut right = u_raw.cross(f);
    if right.length_squared() < 1e-5 {
        let alt_up = if f.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
        right = alt_up.cross(f);
    }
    right = right.normalize();
    let up = f.cross(right).normalize();
    let mat = Mat4::from_cols(
        Vec4::new(right.x, right.y, right.z, 0.0),
        Vec4::new(up.x, up.y, up.z, 0.0),
        Vec4::new(f.x, f.y, f.z, 0.0),
        Vec4::new(pos.x, pos.y, pos.z, 1.0),
    );
    (mat, right, up, f)
}

/// Convert an Elden Ring `DL_MTX43` (`F32PackedModelMatrix`: 3 rows of `[X.i, Y.i, Z.i, T.i]`)
/// into a column-major `glam::Mat4`.
///
/// Verified from `CSFD4LocationMtx44ChrEntity::vmt[5]` (`RVA 0xb43ef0`) and
/// `CSFD4LocationMtx43ArrayEntity::vmt[4]` (`RVA 0xb43c80`) in `eldenring.exe`.
pub fn unpack_dl_mtx43(c0: [f32; 4], c1: [f32; 4], c2: [f32; 4]) -> Option<Mat4> {
    if !(c0.iter().all(|v| v.is_finite())
        && c1.iter().all(|v| v.is_finite())
        && c2.iter().all(|v| v.is_finite()))
    {
        return None;
    }
    let col_x = Vec4::new(c0[0], c1[0], c2[0], 0.0);
    let col_y = Vec4::new(c0[1], c1[1], c2[1], 0.0);
    let col_z = Vec4::new(c0[2], c1[2], c2[2], 0.0);
    let col_t = Vec4::new(c0[3], c1[3], c2[3], 1.0);
    Some(Mat4::from_cols(col_x, col_y, col_z, col_t))
}

/// Convert an Elden Ring `DL_MTX44` (`F32ModelMatrix`: 4 rows `r0=X, r1=Y, r2=Z, r3=T`)
/// into a column-major `glam::Mat4`.
pub fn unpack_dl_mtx44(r0: [f32; 4], r1: [f32; 4], r2: [f32; 4], r3: [f32; 4]) -> Option<Mat4> {
    if !(r0.iter().all(|v| v.is_finite())
        && r1.iter().all(|v| v.is_finite())
        && r2.iter().all(|v| v.is_finite())
        && r3.iter().all(|v| v.is_finite()))
    {
        return None;
    }
    Some(Mat4::from_cols(
        Vec4::new(r0[0], r0[1], r0[2], 0.0),
        Vec4::new(r1[0], r1[1], r1[2], 0.0),
        Vec4::new(r2[0], r2[1], r2[2], 0.0),
        Vec4::new(r3[0], r3[1], r3[2], 1.0),
    ))
}

/// Validate that `mat` has finite non-degenerate axes and lies within `max_dist_m` of `player_pos`,
/// returning an orthonormalized column-major `Mat4`.
pub fn validate_world_transform(mat: Mat4, player_pos: Vec3, max_dist_m: f32) -> Option<Mat4> {
    let x = mat.x_axis.truncate();
    let y = mat.y_axis.truncate();
    let z = mat.z_axis.truncate();
    let pos = mat.w_axis.truncate();
    if !(x.is_finite() && y.is_finite() && z.is_finite() && pos.is_finite() && player_pos.is_finite()) {
        return None;
    }
    let lx = x.length_squared();
    let ly = y.length_squared();
    let lz = z.length_squared();
    if !(0.02..=25.0).contains(&lx) || !(0.02..=25.0).contains(&ly) || !(0.02..=25.0).contains(&lz) {
        return None;
    }
    if (pos - player_pos).length_squared() > max_dist_m * max_dist_m {
        return None;
    }
    let xn = x.normalize();
    let yn_raw = y.normalize();
    let mut zn = xn.cross(yn_raw);
    if zn.length_squared() < 1e-5 {
        return None;
    }
    // Preserve original handedness of z if needed, or enforce right-handed orthonormal basis
    if zn.dot(z) < 0.0 {
        zn = -zn;
    }
    zn = zn.normalize();
    let yn = zn.cross(xn).normalize();
    Some(Mat4::from_cols(
        Vec4::new(xn.x, xn.y, xn.z, 0.0),
        Vec4::new(yn.x, yn.y, yn.z, 0.0),
        Vec4::new(zn.x, zn.y, zn.z, 0.0),
        Vec4::new(pos.x, pos.y, pos.z, 1.0),
    ))
}

impl PlayerSkeletonSnapshot {
    /// Build a pure root-fallback skeleton snapshot from `(player_pos, player_fwd)` (used in unit tests
    /// or when live bone/DummyPoly structures are unavailable).
    pub fn from_root_pose(player_pos: Vec3, player_fwd: Vec3) -> Self {
        let horiz_fwd = Vec3::new(player_fwd.x, 0.0, player_fwd.z).normalize_or_zero();
        let fwd = if horiz_fwd.length_squared() > 1e-4 {
            horiz_fwd
        } else {
            Vec3::Z
        };
        let (root_mat, right, up, forward) = build_orthonormal_basis_mat4(player_pos, fwd, Vec3::Y);
        let mut anchors = [AnchorTransform::default(); BpidAnchorKind::COUNT];
        for kind in BpidAnchorKind::ALL {
            let local_off = kind.default_root_local_offset();
            let world_pos = root_mat.transform_point3(local_off);
            let (amat, ar, au, af) = build_orthonormal_basis_mat4(world_pos, forward, up);
            anchors[kind.index()] = AnchorTransform {
                world_matrix: amat,
                debug_axes: [ar, au, af],
                position: world_pos,
                right: ar,
                up: au,
                forward: af,
                source: AnchorSource::RootFallback,
            };
        }
        let _ = right;
        Self {
            valid: true,
            root_matrix: root_mat,
            anchors,
            subweapon_points: [None; 3],
            body_bone_count: 0,
            body_dmy_group_count: 0,
            weapon_bone_count: 0,
            weapon_dmy_group_count: 0,
            live_anchor_hits: 0,
            fallback_count: total_fallback_count(),
        }
    }

    #[inline]
    pub fn anchor(&self, kind: BpidAnchorKind) -> &AnchorTransform {
        &self.anchors[kind.index()]
    }

    /// Resolve a world-space binder matrix, position, and forward vector for an FFXIV `BPID`
    /// plus a local offset (`source_pos_offset + tmb_pos`), converting from FFXIV right-handed
    /// local space (`+X = character LEFT`, `+Y = UP`, `+Z = FORWARD`) into Elden Ring left-handed
    /// world space (`+right = up.cross(fwd) = screen RIGHT`, so FFXIV `+X` maps to `-a.right`).
    pub fn resolve_bpid_matrix(&self, bpid: i32, local_offset: Vec3) -> (Mat4, Vec3, Vec3) {
        let kind = map_bpid_to_anchor(bpid);
        let a = &self.anchors[kind.index()];
        let ffxiv_left = -a.right;
        let ffxiv_basis = Mat4::from_cols(
            Vec4::new(ffxiv_left.x, ffxiv_left.y, ffxiv_left.z, 0.0),
            Vec4::new(a.up.x, a.up.y, a.up.z, 0.0),
            Vec4::new(a.forward.x, a.forward.y, a.forward.z, 0.0),
            Vec4::new(a.position.x, a.position.y, a.position.z, 1.0),
        );
        let world_pos = ffxiv_basis.transform_point3(local_offset);
        let mut mat = ffxiv_basis;
        mat.w_axis = Vec4::new(world_pos.x, world_pos.y, world_pos.z, 1.0);
        (mat, world_pos, a.forward)
    }

    /// Returns `true` if a live FLVER subweapon DummyPoly (`3..=5`) was captured this frame.
    #[inline]
    pub fn has_subweapon_point(&self, bpid: i32) -> bool {
        bpid.checked_sub(3)
            .and_then(|index| self.subweapon_points.get(index as usize))
            .is_some_and(Option::is_some)
    }

    #[cfg(test)]
    pub(crate) fn set_subweapon_point_for_test(&mut self, bpid: i32, world_mat: Mat4) {
        if let Some(slot) = bpid
            .checked_sub(3)
            .and_then(|index| self.subweapon_points.get_mut(index as usize))
        {
            *slot = Some(world_mat);
        }
    }

    /// Resolve the internal EID of the weapon selected by the TMB subweapon slot.
    pub fn resolve_subweapon_bpid(&self, bpid: i32, local_offset: Vec3) -> (Mat4, Vec3, Vec3) {
        if let Some(dummy) = bpid.checked_sub(3)
            .and_then(|index| self.subweapon_points.get(index as usize))
            .copied().flatten()
        {
            let mut world = dummy * Mat4::from_scale(Vec3::new(-1.0, 1.0, 1.0));
            let pos = world.transform_point3(local_offset);
            world.w_axis = pos.extend(1.0);
            (world, pos, world.z_axis.truncate().normalize_or_zero())
        } else {
            self.resolve_bpid_matrix(78, local_offset)
        }
    }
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

#[inline]
unsafe fn safe_owned_ref<'a, T>(field_ptr: *const OwnedPtr<T>) -> Option<&'a T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_range(raw, std::mem::size_of::<T>(), std::mem::align_of::<T>().clamp(1, 8)) {
        return None;
    }
    Some(&*(raw as *const T))
}

#[inline]
unsafe fn safe_opt_owned_ref<'a, T>(field_ptr: *const Option<OwnedPtr<T>>) -> Option<&'a T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_range(raw, std::mem::size_of::<T>(), std::mem::align_of::<T>().clamp(1, 8)) {
        return None;
    }
    Some(&*(raw as *const T))
}

pub(crate) fn unpack_f32_model_matrix(m: &F32ModelMatrix) -> Option<Mat4> {
    unpack_dl_mtx44(
        [m.0.0, m.0.1, m.0.2, m.0.3],
        [m.1.0, m.1.1, m.1.2, m.1.3],
        [m.2.0, m.2.1, m.2.2, m.2.3],
        [m.3.0, m.3.1, m.3.2, m.3.3],
    )
}

/// Read-only view of `CSFD4ModelItem + 0x68` (`CSFD4FlverModelData`) bone hierarchy & rest matrices
/// (`eldenring.exe` 1.16 verified: `+0x502 total_bone_count: u16`, `+0x508 flver_bones_ptr (0x40 stride)`,
/// `+0x53C rest_bone_count: u32`, `+0x540 rest_model_matrices_ptr (0x30 DL_MTX43 stride)`).
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct EnemyFlverBoneTable {
    pub total_bone_count: usize,
    flver_bones_ptr: usize,
    pub rest_bone_count: usize,
    rest_mats_ptr: usize,
}

impl EnemyFlverBoneTable {
    pub(crate) unsafe fn from_model_item_addr(model_item_addr: usize) -> Option<Self> {
        if !is_valid_user_range(model_item_addr, 0x70, 8) {
            return None;
        }
        let flver_data = read_ptr_at(model_item_addr, 0x68)?;
        if !is_valid_user_range(flver_data, 0x560, 8) {
            return None;
        }
        let total_bones = ptr::read_unaligned((flver_data + 0x502) as *const u16) as usize;
        let bones_ptr = ptr::read_unaligned((flver_data + 0x508) as *const usize);
        let (total_bone_count, flver_bones_ptr) = if (1..=512).contains(&total_bones)
            && is_valid_user_range(bones_ptr, total_bones * 0x40, 8)
        {
            (total_bones, bones_ptr)
        } else {
            (0, 0)
        };

        let rest_cnt = ptr::read_unaligned((flver_data + 0x53c) as *const u32) as usize;
        let rest_ptr = ptr::read_unaligned((flver_data + 0x540) as *const usize);
        let (rest_bone_count, rest_mats_ptr) = if (1..=512).contains(&rest_cnt)
            && is_valid_user_range(rest_ptr, rest_cnt * 48, 4)
        {
            (rest_cnt, rest_ptr)
        } else {
            (0, 0)
        };

        if total_bone_count == 0 && rest_bone_count == 0 {
            return None;
        }
        Some(Self {
            total_bone_count,
            flver_bones_ptr,
            rest_bone_count,
            rest_mats_ptr,
        })
    }

    /// Construct from verified raw pointers (for offline unit tests).
    #[cfg(test)]
    pub(crate) fn from_raw_parts(
        total_bone_count: usize,
        flver_bones_ptr: usize,
        rest_bone_count: usize,
        rest_mats_ptr: usize,
    ) -> Self {
        Self {
            total_bone_count,
            flver_bones_ptr,
            rest_bone_count,
            rest_mats_ptr,
        }
    }

    #[inline]
    pub(crate) unsafe fn flver_bone_parent(&self, fb: usize) -> i16 {
        if fb >= self.total_bone_count || self.flver_bones_ptr == 0 {
            return -1;
        }
        ptr::read_unaligned((self.flver_bones_ptr + fb * 0x40 + 0x2c) as *const i16)
    }

    /// Read ASCII bone name from UTF-16LE `FlverBoneInfo + 0x20` into fixed `[u8; 48]`
    /// (zero heap allocation, exact byte format matching `HkaSkeletonView::bone_name_bytes`).
    pub(crate) unsafe fn flver_bone_name_ascii(&self, fb: usize) -> Option<[u8; 48]> {
        if fb >= self.total_bone_count || self.flver_bones_ptr == 0 {
            return None;
        }
        let wptr = ptr::read_unaligned((self.flver_bones_ptr + fb * 0x40 + 0x20) as *const usize);
        if !is_valid_user_range(wptr, 2, 2) {
            return None;
        }
        let mut buf = [0u8; 48];
        for (i, slot) in buf.iter_mut().take(47).enumerate() {
            let addr = wptr.checked_add(i * 2)?;
            if !is_valid_user_range(addr, 2, 2) {
                return None;
            }
            let ch = ptr::read_unaligned(addr as *const u16);
            if ch == 0 {
                return (i > 0).then_some(buf);
            }
            if !(0x20..0x7f).contains(&ch) {
                return None;
            }
            *slot = ch as u8;
        }
        Some(buf)
    }

    /// Read model-space initial bind matrix `M_rest[fb]` (`CSFD4MdlMtx + 0x540`, `DL_MTX43` 48B stride).
    pub(crate) unsafe fn flver_bone_rest_model_mat(&self, fb: usize) -> Option<Mat4> {
        if fb >= self.rest_bone_count || self.rest_mats_ptr == 0 {
            return None;
        }
        let addr = self.rest_mats_ptr + fb * 48;
        let c0 = ptr::read_unaligned(addr as *const [f32; 4]);
        let c1 = ptr::read_unaligned((addr + 16) as *const [f32; 4]);
        let c2 = ptr::read_unaligned((addr + 32) as *const [f32; 4]);
        let m = unpack_dl_mtx43(c0, c1, c2)?;
        let x = m.x_axis.truncate();
        let y = m.y_axis.truncate();
        let z = m.z_axis.truncate();
        let t = m.w_axis.truncate();
        if !(x.is_finite() && y.is_finite() && z.is_finite() && t.is_finite()) {
            return None;
        }
        let lx = x.length();
        let ly = y.length();
        let lz = z.length();
        if !(1e-4..=100.0).contains(&lx)
            || !(1e-4..=100.0).contains(&ly)
            || !(1e-4..=100.0).contains(&lz)
        {
            return None;
        }
        Some(m)
    }
}

/// Resolve an enemy's `CSFD4ModelItem + 0x68` (`CSFD4FlverModelData`) bone hierarchy & rest matrices.
pub(crate) unsafe fn resolve_enemy_flver_bone_table(chr: &ChrIns) -> Option<EnemyFlverBoneTable> {
    safe_owned_ref(ptr::addr_of!(chr.chr_model_ins))
        .and_then(|cm| safe_owned_ref(ptr::addr_of!(cm.model_ins.model_item)))
        .and_then(|mi| EnemyFlverBoneTable::from_model_item_addr(mi as *const _ as usize))
}

/// Diagnostic probe returning `(model_item_addr, flver_data_addr, total_bones_u16, rest_cnt_u32)`
/// for one-shot `W06d-R2 FkFail` diagnostics when bone mapping fails.
pub(crate) unsafe fn diagnose_enemy_flver_bone_table(chr: &ChrIns) -> (usize, usize, u16, u32) {
    let Some(mi) = safe_owned_ref(ptr::addr_of!(chr.chr_model_ins))
        .and_then(|cm| safe_owned_ref(ptr::addr_of!(cm.model_ins.model_item)))
    else {
        return (0, 0, 0, 0);
    };
    let mi_addr = mi as *const _ as usize;
    if !is_valid_user_range(mi_addr, 0x70, 8) {
        return (mi_addr, 0, 0, 0);
    }
    let flver_data = ptr::read_unaligned((mi_addr + 0x68) as *const usize);
    if !is_valid_user_range(flver_data, 0x560, 8) {
        return (mi_addr, flver_data, 0, 0);
    }
    let total_bones = ptr::read_unaligned((flver_data + 0x502) as *const u16);
    let rest_cnt = ptr::read_unaligned((flver_data + 0x53c) as *const u32);
    (mi_addr, flver_data, total_bones, rest_cnt)
}

/// Parsed view of a `CSFD4ModelItem`'s world bone array (`+0x640`) and DummyPoly table (`+0x650`).
struct ModelItemTables {
    bone_count: u32,
    bones_ptr: usize,
    dmy_total_count: u32,
    dmy_group_count: u32,
    dmy_entries_ptr: usize,
    dmy_groups_ptr: usize,
    has_group_sentinel: bool,
}

impl ModelItemTables {
    unsafe fn from_model_item_addr(model_item_addr: usize) -> Option<Self> {
        if !is_valid_user_range(model_item_addr, 0x670, 8) {
            return None;
        }
        let mut bone_count = 0u32;
        let mut bones_ptr = 0usize;
        if let Some(mtx43_entity) = read_ptr_at(model_item_addr, 0x640) {
            if is_valid_user_range(mtx43_entity, 0x78, 8) {
                let cnt = ptr::read_unaligned((mtx43_entity + 0x68) as *const u32);
                let bptr = ptr::read_unaligned((mtx43_entity + 0x70) as *const usize);
                if (1..=512).contains(&cnt) && is_valid_user_range(bptr, (cnt as usize) * 48, 4) {
                    bone_count = cnt;
                    bones_ptr = bptr;
                }
            }
        }

        let mut dmy_total_count = 0u32;
        let mut dmy_group_count = 0u32;
        let mut dmy_entries_ptr = 0usize;
        let mut dmy_groups_ptr = 0usize;
        let mut has_group_sentinel = false;
        if let Some(dmy_mod) = read_ptr_at(model_item_addr, 0x650) {
            if let Some(dmy_table) = read_ptr_at(dmy_mod, 0x68) {
                if is_valid_user_range(dmy_table, 0x18, 8) {
                    let tot = ptr::read_unaligned(dmy_table as *const u32);
                    let grp = ptr::read_unaligned((dmy_table + 0x04) as *const u32);
                    let eptr = ptr::read_unaligned((dmy_table + 0x08) as *const usize);
                    let gptr = ptr::read_unaligned((dmy_table + 0x10) as *const usize);
                    // Verified `DmypolyTable::findGroupById` (`RVA 0x00b6ab10`):
                    // `dmy_groups_ptr` has 0x08-byte stride `{ dmy_id: i32, start_idx: i32 }`
                    // sorted ascending by `dmy_id` with trailing sentinel at `[grp]`.
                    let sentinel_ok =
                        is_valid_user_range(gptr, ((grp as usize) + 1) * 0x08, 4);
                    let base_ok = sentinel_ok || is_valid_user_range(gptr, (grp as usize) * 0x08, 4);
                    if (1..=2048).contains(&tot)
                        && (1..=2048).contains(&grp)
                        && is_valid_user_range(eptr, (tot as usize) * 0x50, 4)
                        && base_ok
                    {
                        dmy_total_count = tot;
                        dmy_group_count = grp;
                        dmy_entries_ptr = eptr;
                        dmy_groups_ptr = gptr;
                        has_group_sentinel = sentinel_ok;
                    }
                }
            }
        }

        if bone_count == 0 && dmy_group_count == 0 {
            return None;
        }
        Some(Self {
            bone_count,
            bones_ptr,
            dmy_total_count,
            dmy_group_count,
            dmy_entries_ptr,
            dmy_groups_ptr,
            has_group_sentinel,
        })
    }

    /// Binary-search ascending 0x08-byte `dmy_groups_ptr` table (`RVA 0x00b6ab10` / `0x00b6a7f0`),
    /// returning entry slice `(start_idx, end_idx)` for `dmy_id` (falling back to `dmy_id % 1000`
    /// when `dmy_id >= 1000`).
    unsafe fn find_dmypoly_group_range(&self, dmy_id: i32) -> Option<(u32, u32)> {
        if self.dmy_group_count == 0 || self.dmy_entries_ptr == 0 || self.dmy_groups_ptr == 0 {
            return None;
        }
        let bsearch = |target_id: i32| -> Option<usize> {
            let mut low = 0usize;
            let mut high = self.dmy_group_count as usize;
            while low < high {
                let mid = low + ((high - low) >> 1);
                let gid = ptr::read_unaligned((self.dmy_groups_ptr + mid * 0x08) as *const i32);
                if gid == target_id {
                    return Some(mid);
                } else if gid < target_id {
                    low = mid + 1;
                } else {
                    high = mid;
                }
            }
            None
        };

        let g = bsearch(dmy_id).or_else(|| {
            if dmy_id >= 1000 {
                bsearch(dmy_id.rem_euclid(1000))
            } else {
                None
            }
        })?;
        let start = ptr::read_unaligned((self.dmy_groups_ptr + g * 0x08 + 0x04) as *const i32);
        if start < 0 || (start as u32) >= self.dmy_total_count {
            return None;
        }
        if self.has_group_sentinel || g + 1 < self.dmy_group_count as usize {
            let next_start =
                ptr::read_unaligned((self.dmy_groups_ptr + (g + 1) * 0x08 + 0x04) as *const i32);
            if next_start > start && (next_start as u32) <= self.dmy_total_count {
                return Some((start as u32, next_start as u32));
            }
        }
        Some((start as u32, (start as u32) + 1))
    }

    unsafe fn read_bone_world_mat(&self, bone_idx: u32, player_pos: Vec3) -> Option<Mat4> {
        self.read_bone_world_mat_with_limit(bone_idx, player_pos, MAX_ANCHOR_DISTANCE_M)
    }

    unsafe fn read_bone_world_mat_with_limit(
        &self,
        bone_idx: u32,
        ref_pos: Vec3,
        max_dist_m: f32,
    ) -> Option<Mat4> {
        if bone_idx >= self.bone_count || self.bones_ptr == 0 {
            return None;
        }
        let addr = self.bones_ptr + (bone_idx as usize) * 48;
        let c0 = ptr::read_unaligned(addr as *const [f32; 4]);
        let c1 = ptr::read_unaligned((addr + 16) as *const [f32; 4]);
        let c2 = ptr::read_unaligned((addr + 32) as *const [f32; 4]);
        let raw = unpack_dl_mtx43(c0, c1, c2)?;
        validate_world_transform(raw, ref_pos, max_dist_m)
    }

    /// Look up a specific DummyPoly ID in this FLVER's DummyPoly table (`0x08`-byte group stride)
    /// and compute its world transform `bone_world_mat * dmy_local_mat`.
    unsafe fn read_dmypoly_world_mat(&self, dmy_id: i32, player_pos: Vec3) -> Option<Mat4> {
        self.read_dmypoly_world_mat_with_limit(dmy_id, player_pos, MAX_ANCHOR_DISTANCE_M)
    }

    unsafe fn read_dmypoly_world_mat_with_limit(
        &self,
        dmy_id: i32,
        ref_pos: Vec3,
        max_dist_m: f32,
    ) -> Option<Mat4> {
        let (start_idx, _end_idx) = self.find_dmypoly_group_range(dmy_id)?;
        self.read_dmypoly_entry_at_with_limit(start_idx, ref_pos, max_dist_m)
    }

    unsafe fn read_dmypoly_entry_at(&self, entry_idx: u32, player_pos: Vec3) -> Option<Mat4> {
        self.read_dmypoly_entry_at_with_limit(entry_idx, player_pos, MAX_ANCHOR_DISTANCE_M)
    }

    unsafe fn read_dmypoly_entry_at_with_limit(
        &self,
        entry_idx: u32,
        ref_pos: Vec3,
        max_dist_m: f32,
    ) -> Option<Mat4> {
        if entry_idx >= self.dmy_total_count || self.dmy_entries_ptr == 0 {
            return None;
        }
        let e_addr = self.dmy_entries_ptr + (entry_idx as usize) * 0x50;
        let attach_bone = ptr::read_unaligned((e_addr + 0x04) as *const i32);
        let r0 = ptr::read_unaligned((e_addr + 0x10) as *const [f32; 4]);
        let r1 = ptr::read_unaligned((e_addr + 0x20) as *const [f32; 4]);
        let r2 = ptr::read_unaligned((e_addr + 0x30) as *const [f32; 4]);
        let r3 = ptr::read_unaligned((e_addr + 0x40) as *const [f32; 4]);
        let local_mat = unpack_dl_mtx44(r0, r1, r2, r3)?;
        let bone_idx = if attach_bone >= 0 && (attach_bone as u32) < self.bone_count {
            attach_bone as u32
        } else {
            0
        };
        let bone_mat = self.read_bone_world_mat_with_limit(bone_idx, ref_pos, max_dist_m)?;
        let world_mat = bone_mat * local_mat;
        validate_world_transform(world_mat, ref_pos, max_dist_m)
    }

    unsafe fn read_dmypoly_local_attach(&self, dmy_id: i32) -> Option<(i32, Mat4)> {
        let (start_idx, _end_idx) = self.find_dmypoly_group_range(dmy_id)?;
        let e_addr = self.dmy_entries_ptr + (start_idx as usize) * 0x50;
        let attach_bone = ptr::read_unaligned((e_addr + 0x04) as *const i32);
        let r0 = ptr::read_unaligned((e_addr + 0x10) as *const [f32; 4]);
        let r1 = ptr::read_unaligned((e_addr + 0x20) as *const [f32; 4]);
        let r2 = ptr::read_unaligned((e_addr + 0x30) as *const [f32; 4]);
        let r3 = ptr::read_unaligned((e_addr + 0x40) as *const [f32; 4]);
        let local_mat = unpack_dl_mtx44(r0, r1, r2, r3)?;
        Some((attach_bone, local_mat))
    }

    unsafe fn try_dmypoly_candidates(&self, candidates: &[i32], player_pos: Vec3) -> Option<Mat4> {
        for &cid in candidates {
            if let Some(m) = self.read_dmypoly_world_mat(cid, player_pos) {
                return Some(m);
            }
        }
        None
    }
}

/// Measured live world-space extent of an enemy attack's `AtkParam_Npc` DummyPoly capsules
/// plus sampled body/mount longitudinal extents along `enemy_fwd` (`W06b` Gate b).
#[derive(Debug, Clone, Copy, Default)]
pub struct EnemyHitboxReach {
    /// Maximum 3D reach from enemy root/torso pivot to active weapon/body DummyPolys + `hit_radius`.
    pub max_reach_m: f32,
    /// Minimum horizontal XZ reach from enemy root to resolved DummyPolys (detects outer-ring sweeps).
    pub min_reach_m: f32,
    /// Maximum capsule length `|dmy2 - dmy1|` across active hitboxes (`0.0` for point spheres).
    pub max_capsule_len_m: f32,
    /// Mean horizontal XZ offset of resolved DummyPolys from `enemy_pos`.
    pub avg_dmy_xz_offset: Vec3,
    /// Number of valid DummyPoly points resolved on the enemy's live FLVER model.
    pub resolved_count: u32,
    /// Sampled body/mount bone longitudinal extent behind (`<=0`) and ahead (`>=0`) of root along `enemy_fwd`.
    pub body_min_fwd_m: f32,
    pub body_max_fwd_m: f32,
    /// Sampled body/mount maximum lateral half-width perpendicular to `enemy_fwd`.
    pub body_half_width_m: f32,
    /// Sampled body/mount maximum vertical height above `enemy_pos.y`.
    pub body_max_height_m: f32,
    /// Number of body/mount bones sampled for oriented-capsule exclusion.
    pub body_bones_sampled: u32,
}

/// Safely resolve `AtkParam_Npc` `(dmy_poly1, dmy_poly2, hit_radius)` capsules AND sample the
/// enemy/mount body longitudinal extents against its live FLVER skeleton in ONE pointer pass.
pub(crate) unsafe fn sample_enemy_hitbox_reach(
    chr: &ChrIns,
    enemy_pos: Vec3,
    enemy_fwd: Vec3,
    capsules: &[(i16, i16, f32)],
) -> EnemyHitboxReach {
    const MAX_BOSS_DMY_DIST_M: f32 = 18.0;
    let mut out = EnemyHitboxReach::default();
    let Some(tables) = safe_owned_ref(ptr::addr_of!(chr.chr_model_ins))
        .and_then(|cm| safe_owned_ref(ptr::addr_of!(cm.model_ins.model_item)))
        .and_then(|mi| ModelItemTables::from_model_item_addr(mi as *const _ as usize))
    else {
        return out;
    };

    // 1. Sample up to 32 evenly-strided body/mount bones (<= 4.5m from root, ignoring long weapon tips)
    //    to measure true mounted steed / large boss longitudinal span along `enemy_fwd` (< 1 us!).
    let fwd = Vec3::new(enemy_fwd.x, 0.0, enemy_fwd.z).normalize_or_zero();
    let fwd = if fwd.length_squared() > 1e-4 { fwd } else { Vec3::Z };
    let right = fwd.cross(Vec3::Y).normalize_or_zero();
    if tables.bone_count > 0 && tables.bones_ptr != 0 {
        let stride = (tables.bone_count / 32).max(1);
        let mut min_f = 0.0f32;
        let mut max_f = 0.0f32;
        let mut max_lat = 0.0f32;
        let mut max_h = 0.0f32;
        let mut sampled = 0u32;
        let mut idx = 0u32;
        while idx < tables.bone_count {
            if let Some(m) = tables.read_bone_world_mat_with_limit(idx, enemy_pos, 6.5) {
                let d = m.w_axis.truncate() - enemy_pos;
                let xz_sq = d.x * d.x + d.z * d.z;
                if d.y >= 0.15 && d.y <= 6.5 && xz_sq <= 3.6 * 3.6 {
                    let along = d.x * fwd.x + d.z * fwd.z;
                    let lat = (d.x * right.x + d.z * right.z).abs();
                    min_f = min_f.min(along);
                    max_f = max_f.max(along);
                    max_lat = max_lat.max(lat);
                    max_h = max_h.max(d.y);
                    sampled += 1;
                }
            }
            idx = idx.saturating_add(stride);
        }
        if sampled >= 3 {
            out.body_min_fwd_m = min_f;
            out.body_max_fwd_m = max_f;
            out.body_half_width_m = max_lat;
            out.body_max_height_m = max_h;
            out.body_bones_sampled = sampled;
        }
    }

    if capsules.is_empty() {
        return out;
    }

    // 2. Measure arm/weapon reach from approximate shoulder/chest height so overhead wind-ups still
    //    reflect the true full weapon swing arc length when it comes down to ground level!
    let pivot = enemy_pos + Vec3::new(0.0, 1.35, 0.0);
    let mut xz_sum = Vec3::ZERO;
    let mut min_r = f32::MAX;

    for &(dmy1, dmy2, hit_r) in capsules {
        if hit_r <= 0.01 || !hit_r.is_finite() {
            continue;
        }
        let p1 = if dmy1 >= 0 {
            tables
                .read_dmypoly_world_mat_with_limit(dmy1 as i32, enemy_pos, MAX_BOSS_DMY_DIST_M)
                .map(|m| m.w_axis.truncate())
        } else {
            None
        };
        let p2 = if dmy2 >= 0 && dmy2 != dmy1 {
            tables
                .read_dmypoly_world_mat_with_limit(dmy2 as i32, enemy_pos, MAX_BOSS_DMY_DIST_M)
                .map(|m| m.w_axis.truncate())
        } else {
            None
        };

        if let Some(v1) = p1 {
            let xz1 = Vec3::new(v1.x - enemy_pos.x, 0.0, v1.z - enemy_pos.z);
            let r1 = (v1 - pivot).length().max(xz1.length());
            out.max_reach_m = out.max_reach_m.max(r1 + hit_r);
            min_r = min_r.min(xz1.length());
            xz_sum += xz1;
            out.resolved_count += 1;
        }
        if let Some(v2) = p2 {
            let xz2 = Vec3::new(v2.x - enemy_pos.x, 0.0, v2.z - enemy_pos.z);
            let r2 = (v2 - pivot).length().max(xz2.length());
            out.max_reach_m = out.max_reach_m.max(r2 + hit_r);
            min_r = min_r.min(xz2.length());
            xz_sum += xz2;
            out.resolved_count += 1;
        }
        if let (Some(v1), Some(v2)) = (p1, p2) {
            out.max_capsule_len_m = out.max_capsule_len_m.max((v2 - v1).length());
        }
    }

    if out.resolved_count > 0 {
        out.avg_dmy_xz_offset = xz_sum / (out.resolved_count as f32);
        out.min_reach_m = if min_r.is_finite() { min_r } else { 0.0 };
    }
    out
}

/// FLVER DummyPoly bone-attachment metadata for real-time Havok FK sweep evaluation (`W06d`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct EnemyDmyAttach {
    pub attach_bone: i32,
    pub local_mat: Mat4,
    pub flver_bone_count: u32,
}

/// Live world-space capsule/sphere resolved directly from an enemy's active FLVER DummyPolys
/// (used both for `[F10]` 1:1 hitbox alignment diagnostic AND runtime self-observation fallback).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LiveHitCapsuleWorld {
    pub p1: Vec3,
    pub p2: Vec3,
    pub radius: f32,
    pub is_capsule: bool,
    pub dmy1: i16,
    pub dmy2: i16,
}

/// Read an enemy's live FLVER bone world matrix (`CSFD4ModelItem + 0x640`) for `[F10]` diagnostic
/// ground-truth verification (`W06d-R2` Gate 1).
pub(crate) unsafe fn sample_enemy_live_bone_world_mat(
    chr: &ChrIns,
    enemy_pos: Vec3,
    flver_bone_idx: i32,
) -> Option<Mat4> {
    if flver_bone_idx < 0 {
        return None;
    }
    let tables = safe_owned_ref(ptr::addr_of!(chr.chr_model_ins))
        .and_then(|cm| safe_owned_ref(ptr::addr_of!(cm.model_ins.model_item)))
        .and_then(|mi| ModelItemTables::from_model_item_addr(mi as *const _ as usize))?;
    tables.read_bone_world_mat_with_limit(flver_bone_idx as u32, enemy_pos, 20.0)
}

/// Look up an enemy FLVER DummyPoly's bone attachment `(attach_bone, local_mat, flver_bone_count)`.
pub(crate) unsafe fn resolve_enemy_dmy_local_info(
    chr: &ChrIns,
    dmy_id: i32,
) -> Option<EnemyDmyAttach> {
    if dmy_id < 0 {
        return None;
    }
    let tables = safe_owned_ref(ptr::addr_of!(chr.chr_model_ins))
        .and_then(|cm| safe_owned_ref(ptr::addr_of!(cm.model_ins.model_item)))
        .and_then(|mi| ModelItemTables::from_model_item_addr(mi as *const _ as usize))?;
    let (attach_bone, local_mat) = tables.read_dmypoly_local_attach(dmy_id)?;
    Some(EnemyDmyAttach {
        attach_bone,
        local_mat,
        flver_bone_count: tables.bone_count,
    })
}

/// Resolve a single DummyPoly world position on an enemy's live FLVER model (e.g. `Action 2` launch point).
pub(crate) unsafe fn sample_enemy_single_dmy_world_pos(
    chr: &ChrIns,
    enemy_pos: Vec3,
    dmy_id: i32,
) -> Option<Vec3> {
    if dmy_id < 0 {
        return None;
    }
    let tables = safe_owned_ref(ptr::addr_of!(chr.chr_model_ins))
        .and_then(|cm| safe_owned_ref(ptr::addr_of!(cm.model_ins.model_item)))
        .and_then(|mi| ModelItemTables::from_model_item_addr(mi as *const _ as usize))?;
    tables
        .read_dmypoly_world_mat_with_limit(dmy_id, enemy_pos, 18.0)
        .map(|m| m.w_axis.truncate())
}

/// Resolve all active `(dmy1, dmy2, radius)` hitbox capsules on an enemy's live FLVER model into
/// world-space coordinates (`W06d` Gate b/c).
pub(crate) unsafe fn sample_enemy_live_capsules(
    chr: &ChrIns,
    enemy_pos: Vec3,
    capsules: &[(i16, i16, f32)],
    out: &mut Vec<LiveHitCapsuleWorld>,
) {
    out.clear();
    if capsules.is_empty() {
        return;
    }
    const MAX_BOSS_DMY_DIST_M: f32 = 20.0;
    let Some(tables) = safe_owned_ref(ptr::addr_of!(chr.chr_model_ins))
        .and_then(|cm| safe_owned_ref(ptr::addr_of!(cm.model_ins.model_item)))
        .and_then(|mi| ModelItemTables::from_model_item_addr(mi as *const _ as usize))
    else {
        return;
    };

    for &(dmy1, dmy2, radius) in capsules {
        if !radius.is_finite() || radius <= 0.01 || radius > 50.0 {
            continue;
        }
        let p1 = if dmy1 >= 0 {
            tables
                .read_dmypoly_world_mat_with_limit(dmy1 as i32, enemy_pos, MAX_BOSS_DMY_DIST_M)
                .map(|m| m.w_axis.truncate())
        } else {
            None
        };
        let p2 = if dmy2 >= 0 && dmy2 != dmy1 {
            tables
                .read_dmypoly_world_mat_with_limit(dmy2 as i32, enemy_pos, MAX_BOSS_DMY_DIST_M)
                .map(|m| m.w_axis.truncate())
        } else {
            None
        };

        match (p1, p2) {
            (Some(v1), Some(v2)) => {
                out.push(LiveHitCapsuleWorld {
                    p1: v1,
                    p2: v2,
                    radius,
                    is_capsule: (v2 - v1).length_squared() > 1e-4,
                    dmy1,
                    dmy2,
                });
            }
            (Some(v1), None) => {
                out.push(LiveHitCapsuleWorld {
                    p1: v1,
                    p2: v1,
                    radius,
                    is_capsule: false,
                    dmy1,
                    dmy2,
                });
            }
            (None, Some(v2)) => {
                out.push(LiveHitCapsuleWorld {
                    p1: v2,
                    p2: v2,
                    radius,
                    is_capsule: false,
                    dmy1,
                    dmy2,
                });
            }
            (None, None) => {}
        }
    }
}

/// Extract a stabilized horizontal/3D forward direction from a raw bone/DummyPoly matrix
/// that stays consistent with the character's animated `model_fwd` hemisphere while reflecting
/// upper-body / bone yaw & pitch rotation.
fn extract_aligned_forward(raw_mat: Mat4, model_fwd: Vec3) -> Vec3 {
    let axes = [
        raw_mat.z_axis.truncate(),
        -raw_mat.z_axis.truncate(),
        raw_mat.x_axis.truncate(),
        -raw_mat.x_axis.truncate(),
        raw_mat.y_axis.truncate(),
        -raw_mat.y_axis.truncate(),
    ];
    let mut best_axis = model_fwd;
    let mut best_dot = -2.0f32;
    for a in axes {
        let horiz = Vec3::new(a.x, 0.0, a.z).normalize_or_zero();
        if horiz.length_squared() > 0.25 {
            let d = horiz.dot(model_fwd);
            if d > best_dot {
                best_dot = d;
                best_axis = horiz;
            }
        }
    }
    if best_dot > 0.25 {
        best_axis
    } else {
        model_fwd
    }
}

/// Verified single-entry `c0000.flver` DummyPoly ID tables (`backups/.../c0000.chrbnd/attachments.tsv`):
/// every ID is single-entry on its named anatomical bone (zero weapon-hit `110/120/130`, zero multi-entry `200`).
pub(crate) const C0000_UPPER_TORSO_DMYS: &[i32] = &[266, 838, 220, 8]; // Spine2 (y≈1.24-1.32m)
pub(crate) const C0000_PELVIS_DMYS: &[i32] = &[835, 9]; // Pelvis (y≈0.97m)
pub(crate) const C0000_HEAD_DMYS: &[i32] = &[832, 191, 500, 7, 255]; // Head (y≈1.48-1.59m)
pub(crate) const C0000_RIGHT_HAND_DMYS: &[i32] = &[836, 1, 43, 26, 17]; // R_Hand
pub(crate) const C0000_LEFT_HAND_DMYS: &[i32] = &[837, 2, 3, 44, 14]; // L_Hand
pub(crate) const C0000_RIGHT_FOREARM_DMYS: &[i32] = &[830, 152, 842]; // R_Forearm
pub(crate) const C0000_LEFT_FOREARM_DMYS: &[i32] = &[831, 153]; // L_Forearm
pub(crate) const C0000_RIGHT_FOOT_DMYS: &[i32] = &[5, 135, 522]; // R_Foot
pub(crate) const C0000_LEFT_FOOT_DMYS: &[i32] = &[6, 136, 521]; // L_Foot

/// Resolve humanoid `c0000` body DummyPoly anchors onto `snap` using verified single-entry IDs.
///
/// Extracted as a pure helper so both live `read_player_skeleton_inner` and offline regression
/// tests execute the exact same shoulder/torso/head/limb derivation without unsafe pointers.
pub(crate) fn apply_c0000_body_dmy_anchors(
    snap: &mut PlayerSkeletonSnapshot,
    model_pos: Vec3,
    model_fwd: Vec3,
    root_right: Vec3,
    root_b0: Option<Mat4>,
    lookup_dmy: impl Fn(i32) -> Option<Mat4>,
) -> u32 {
    let try_cands = |ids: &[i32]| ids.iter().copied().find_map(&lookup_dmy);
    let mut hits = 0u32;

    let upper_torso_dmy = try_cands(C0000_UPPER_TORSO_DMYS);
    let pelvis_dmy = try_cands(C0000_PELVIS_DMYS);

    // CharacterRoot (BPID 0), chest-front launch (BPID 16), and upright TorsoNoAnim (BPID 30).
    if let Some(b0) = root_b0 {
        let mut ground_b0 = b0;
        ground_b0.w_axis.y = model_pos.y + 0.06;
        snap.anchors[BpidAnchorKind::CharacterRoot.index()] =
            make_anchor_from_live_mat(ground_b0, model_fwd, Vec3::Y, AnchorSource::LiveBone);
        hits += 1;

        let root_lift_y = (b0.w_axis.y - model_pos.y).max(0.0);
        let torso_lift_y = upper_torso_dmy
            .map(|tm| (tm.w_axis.y - (model_pos.y + 1.35)).max(0.0))
            .unwrap_or(0.0);
        let jump_lift_y = root_lift_y.max(torso_lift_y).min(4.0);

        let bp16_pos = Vec3::new(ground_b0.w_axis.x, model_pos.y + jump_lift_y, ground_b0.w_axis.z)
            + Vec3::Y * 1.28
            + model_fwd * 0.75;
        let (bp16_mat, bp16_r, bp16_u, bp16_f) =
            build_orthonormal_basis_mat4(bp16_pos, model_fwd, Vec3::Y);
        snap.anchors[BpidAnchorKind::RightHand.index()] = AnchorTransform {
            world_matrix: bp16_mat,
            debug_axes: [bp16_r, bp16_u, bp16_f],
            position: bp16_pos,
            right: bp16_r,
            up: bp16_u,
            forward: bp16_f,
            source: AnchorSource::LiveBone,
        };
        hits += 1;

        let bp30_pos = Vec3::new(ground_b0.w_axis.x, model_pos.y + jump_lift_y, ground_b0.w_axis.z)
            + Vec3::Y * 1.045
            + model_fwd * 0.04;
        let (bp30_mat, bp30_r, bp30_u, bp30_f) =
            build_orthonormal_basis_mat4(bp30_pos, model_fwd, Vec3::Y);
        snap.anchors[BpidAnchorKind::TorsoNoAnim.index()] = AnchorTransform {
            world_matrix: bp30_mat,
            debug_axes: [bp30_r, bp30_u, bp30_f],
            position: bp30_pos,
            right: bp30_r,
            up: bp30_u,
            forward: bp30_f,
            source: AnchorSource::LiveBone,
        };
        hits += 1;
    }

    // RightHandPalm (BPID 32) & LeftHand (BPID 33): true R_Hand / L_Hand DummyPolys.
    if let Some(mut m) = try_cands(C0000_RIGHT_HAND_DMYS) {
        let shift = extract_aligned_forward(m, model_fwd) * 0.06;
        m.w_axis.x += shift.x;
        m.w_axis.y += shift.y;
        m.w_axis.z += shift.z;
        snap.anchors[BpidAnchorKind::RightHandPalm.index()] =
            make_anchor_from_live_mat(m, model_fwd, Vec3::Y, AnchorSource::LiveDmyPoly);
        hits += 1;
    }
    if let Some(mut m) = try_cands(C0000_LEFT_HAND_DMYS) {
        let shift = extract_aligned_forward(m, model_fwd) * 0.06;
        m.w_axis.x += shift.x;
        m.w_axis.y += shift.y;
        m.w_axis.z += shift.z;
        snap.anchors[BpidAnchorKind::LeftHand.index()] =
            make_anchor_from_live_mat(m, model_fwd, Vec3::Y, AnchorSource::LiveDmyPoly);
        hits += 1;
    }

    // TorsoCenter (BPID 18, 28, 29, 31): live Pelvis (`dmy 835` at rest y=0.970m) tracks exact
    // waist height while grounded AND lifts naturally during jumps/levitation without clamping.
    if let Some(pmat) = pelvis_dmy {
        snap.anchors[BpidAnchorKind::TorsoCenter.index()] =
            make_anchor_from_live_mat(pmat, model_fwd, Vec3::Y, AnchorSource::LiveDmyPoly);
        hits += 1;
    } else if let Some(mut umat) = upper_torso_dmy {
        // Fallback when only Spine2 is present: preserve ~0.32m pelvis-below-chest offset without capping lift.
        umat.w_axis.y -= 0.32;
        snap.anchors[BpidAnchorKind::TorsoCenter.index()] =
            make_anchor_from_live_mat(umat, model_fwd, Vec3::Y, AnchorSource::LiveDmyPoly);
        hits += 1;
    }

    // ChestHead (BPID 1..=5, 25, 26, 27, 42): true Head DummyPolys (never weapon-hit 110/120/130
    // and no dy >= 1.20m filter that drops deep bows back to static rest height).
    if let Some(hmat) = try_cands(C0000_HEAD_DMYS) {
        let hfwd = extract_aligned_forward(hmat, model_fwd);
        snap.anchors[BpidAnchorKind::ChestHead.index()] =
            make_anchor_from_live_mat(hmat, hfwd, Vec3::Y, AnchorSource::LiveDmyPoly);
        hits += 1;
    }

    // RightEye (BPID 43) & LeftEye (BPID 44): derived bilaterally from live ChestHead.
    let head_a = snap.anchors[BpidAnchorKind::ChestHead.index()];
    for (kind, side_sign) in [
        (BpidAnchorKind::RightEye, 1.0f32),
        (BpidAnchorKind::LeftEye, -1.0f32),
    ] {
        let eye_pos = head_a.position
            + head_a.right * (0.0282 * side_sign)
            + head_a.up * 0.0322
            + head_a.forward * 0.0514;
        let (emat, er, eu, ef) = build_orthonormal_basis_mat4(eye_pos, head_a.forward, head_a.up);
        snap.anchors[kind.index()] = AnchorTransform {
            world_matrix: emat,
            debug_axes: [er, eu, ef],
            position: eye_pos,
            right: er,
            up: eu,
            forward: ef,
            source: head_a.source,
        };
    }

    // Right/Left Shoulder (BPID 6/7 & 108..111): anchor directly to live Spine2 -> Head clavicle
    // height (`Spine2.lerp(Head, 0.30)`, matching c0000 L/R_Clavicle y=1.391m to ~1mm) with live
    // sagittal torso pitch (`sh_up` along `Spine2 -> Head`) so wings stay centered on the upper
    // back during deep bows, T-pose arms, and airborne levitation.
    let head_p = snap.anchors[BpidAnchorKind::ChestHead.index()].position;
    let torso_p = snap.anchors[BpidAnchorKind::TorsoCenter.index()].position;
    let upper_p = upper_torso_dmy
        .map(|m| m.w_axis.truncate())
        .unwrap_or_else(|| torso_p + Vec3::Y * 0.32);
    let sh_center = upper_p.lerp(head_p, 0.30);

    let spine_delta = head_p - upper_p;
    let spine_len = spine_delta.length();
    let sh_right = root_right.normalize_or(Vec3::X);
    let (sh_up, sh_fwd) = if (0.08..=0.55).contains(&spine_len) {
        let proj = spine_delta - sh_right * spine_delta.dot(sh_right);
        let u = proj.normalize_or(Vec3::Y);
        if u.dot(Vec3::Y) > -0.20 {
            let f = sh_right.cross(u).normalize_or(model_fwd);
            (u, f)
        } else {
            (Vec3::Y, model_fwd)
        }
    } else {
        (Vec3::Y, model_fwd)
    };
    let rs_pos = sh_center + sh_right * 0.20;
    let ls_pos = sh_center - sh_right * 0.20;
    for (kind, pos) in [
        (BpidAnchorKind::RightShoulder, rs_pos),
        (BpidAnchorKind::LeftShoulder, ls_pos),
    ] {
        let m = Mat4::from_cols(
            Vec4::new(sh_right.x, sh_right.y, sh_right.z, 0.0),
            Vec4::new(sh_up.x, sh_up.y, sh_up.z, 0.0),
            Vec4::new(sh_fwd.x, sh_fwd.y, sh_fwd.z, 0.0),
            Vec4::new(pos.x, pos.y, pos.z, 1.0),
        );
        snap.anchors[kind.index()] = AnchorTransform {
            world_matrix: m,
            debug_axes: [sh_right, sh_up, sh_fwd],
            position: pos,
            right: sh_right,
            up: sh_up,
            forward: sh_fwd,
            source: AnchorSource::LiveDmyPoly,
        };
    }

    // Right/Left Forearm (BPID 8/9): prefer direct live R_Forearm / L_Forearm DummyPolys.
    let rh_pos = snap.anchors[BpidAnchorKind::RightHandPalm.index()].position;
    let lh_pos = snap.anchors[BpidAnchorKind::LeftHand.index()].position;
    let rf_pos = try_cands(C0000_RIGHT_FOREARM_DMYS)
        .map(|m| m.w_axis.truncate())
        .unwrap_or_else(|| rs_pos.lerp(rh_pos, 0.55));
    let lf_pos = try_cands(C0000_LEFT_FOREARM_DMYS)
        .map(|m| m.w_axis.truncate())
        .unwrap_or_else(|| ls_pos.lerp(lh_pos, 0.55));
    for (kind, pos) in [
        (BpidAnchorKind::RightForearm, rf_pos),
        (BpidAnchorKind::LeftForearm, lf_pos),
    ] {
        let (m, r, u, f) = build_orthonormal_basis_mat4(pos, model_fwd, Vec3::Y);
        snap.anchors[kind.index()] = AnchorTransform {
            world_matrix: m,
            debug_axes: [r, u, f],
            position: pos,
            right: r,
            up: u,
            forward: f,
            source: AnchorSource::LiveDmyPoly,
        };
    }

    // Right/Left Foot (BPID 10/34 & 11/35): live R_Foot / L_Foot DummyPolys (`dmy 5 / 6`).
    if let Some(m) = try_cands(C0000_RIGHT_FOOT_DMYS) {
        snap.anchors[BpidAnchorKind::RightFoot.index()] =
            make_anchor_from_live_mat(m, model_fwd, Vec3::Y, AnchorSource::LiveDmyPoly);
        hits += 1;
    }
    if let Some(m) = try_cands(C0000_LEFT_FOOT_DMYS) {
        snap.anchors[BpidAnchorKind::LeftFoot.index()] =
            make_anchor_from_live_mat(m, model_fwd, Vec3::Y, AnchorSource::LiveDmyPoly);
        hits += 1;
    }

    hits
}

fn make_anchor_from_live_mat(
    raw_mat: Mat4,
    binder_fwd: Vec3,
    up_hint: Vec3,
    source: AnchorSource,
) -> AnchorTransform {
    let pos = raw_mat.w_axis.truncate();
    let (world_matrix, right, up, forward) = build_orthonormal_basis_mat4(pos, binder_fwd, up_hint);
    let debug_axes = [
        raw_mat.x_axis.truncate().normalize_or_zero(),
        raw_mat.y_axis.truncate().normalize_or_zero(),
        raw_mat.z_axis.truncate().normalize_or_zero(),
    ];
    AnchorTransform {
        world_matrix,
        debug_axes,
        position: pos,
        right,
        up,
        forward,
        source,
    }
}

/// Safely read the player's live `c0000` & weapon skeleton / DummyPoly transforms from Elden Ring.
pub fn read_player_skeleton_snapshot(game: &GameSnapshot) -> PlayerSkeletonSnapshot {
    if !game.in_world {
        return PlayerSkeletonSnapshot::from_root_pose(game.player_pos, game.player_forward);
    }

    let res = panic::catch_unwind(AssertUnwindSafe(|| unsafe {
        read_player_skeleton_inner(game)
    }));

    match res {
        Ok(Some(snap)) => snap,
        Ok(None) | Err(_) => {
            TOTAL_FALLBACK_COUNT.fetch_add(1, Ordering::Relaxed);
            PlayerSkeletonSnapshot::from_root_pose(game.player_pos, game.player_forward)
        }
    }
}

unsafe fn read_player_skeleton_inner(game: &GameSnapshot) -> Option<PlayerSkeletonSnapshot> {
    let world = WorldChrMan::instance().ok()?;
    let player = safe_opt_owned_ref(ptr::addr_of!(world.main_player))?;
    let player_addr = player as *const _ as usize;

    let mut snap = PlayerSkeletonSnapshot::from_root_pose(game.player_pos, game.player_forward);
    let mut model_fwd = Vec3::new(game.player_forward.x, 0.0, game.player_forward.z).normalize_or_zero();
    if model_fwd.length_squared() < 1e-4 {
        model_fwd = Vec3::Z;
    }
    let mut model_pos = game.player_pos;
    let mut has_chr_ctrl_mat = false;

    // 1. Read ChrCtrl::model_matrix (+0x230) & physics_model_matrix (+0x1B0) for true animated model facing
    if let Some(chr_ctrl) = safe_owned_ref(ptr::addr_of!(player.chr_ins.chr_ctrl)) {
        if let (Some(phys_mat), Some(mdl_mat)) = (
            unpack_f32_model_matrix(&chr_ctrl.physics_model_matrix),
            unpack_f32_model_matrix(&chr_ctrl.model_matrix),
        ) {
            if let Some(valid_mdl) = validate_world_transform(mdl_mat, game.player_pos, 3.0) {
                let phys_z = phys_mat.z_axis.truncate();
                let z_sign = if phys_z.dot(model_fwd) < 0.0 { -1.0 } else { 1.0 };
                let anim_fwd = Vec3::new(
                    valid_mdl.z_axis.x * z_sign,
                    0.0,
                    valid_mdl.z_axis.z * z_sign,
                )
                .normalize_or_zero();
                if anim_fwd.length_squared() > 1e-4 {
                    model_fwd = anim_fwd;
                }
                model_pos = valid_mdl.w_axis.truncate();
                has_chr_ctrl_mat = true;
            }
        }
    }

    // Rebuild baseline root pose using animated `ChrCtrl::model_matrix` pose
    let (root_mat, root_right, root_up, root_fwd) =
        build_orthonormal_basis_mat4(model_pos, model_fwd, Vec3::Y);
    snap.root_matrix = root_mat;
    for kind in BpidAnchorKind::ALL {
        let local_off = kind.default_root_local_offset();
        let world_pos = root_mat.transform_point3(local_off);
        let (amat, ar, au, af) = build_orthonormal_basis_mat4(world_pos, root_fwd, root_up);
        snap.anchors[kind.index()] = AnchorTransform {
            world_matrix: amat,
            debug_axes: [ar, au, af],
            position: world_pos,
            right: ar,
            up: au,
            forward: af,
            source: if has_chr_ctrl_mat {
                AnchorSource::ModelMatrixOffset
            } else {
                AnchorSource::RootFallback
            },
        };
    }
    let _ = root_right;

    let mut live_hits = if has_chr_ctrl_mat { 1u32 } else { 0u32 };
    let mut local_fallbacks = 0u64;

    // 2. Read c0000 body CSFD4ModelItem (`player.chr_ins.chr_model_ins.model_ins.model_item`)
    let body_tables = safe_owned_ref(ptr::addr_of!(player.chr_ins.chr_model_ins))
        .and_then(|cm| safe_owned_ref(ptr::addr_of!(cm.model_ins.model_item)))
        .and_then(|mi| ModelItemTables::from_model_item_addr(mi as *const _ as usize));

    if let Some(ref bt) = body_tables {
        snap.body_bone_count = bt.bone_count;
        snap.body_dmy_group_count = bt.dmy_group_count;

        let root_b0 = bt.read_bone_world_mat(0, game.player_pos);
        let body_hits = apply_c0000_body_dmy_anchors(
            &mut snap,
            model_pos,
            model_fwd,
            root_right,
            root_b0,
            |id| bt.read_dmypoly_world_mat(id, game.player_pos),
        );
        live_hits += body_hits;

        // Bone-table fallback for TorsoCenter only when neither Pelvis nor Spine2 DummyPolys resolved.
        if !matches!(
            snap.anchors[BpidAnchorKind::TorsoCenter.index()].source,
            AnchorSource::LiveDmyPoly
        ) {
            let mut found_spine = None;
            for b_idx in 1..bt.bone_count.min(24) {
                if let Some(bmat) = bt.read_bone_world_mat(b_idx, game.player_pos) {
                    let dy = bmat.w_axis.y - model_pos.y;
                    let horiz_d = Vec3::new(
                        bmat.w_axis.x - model_pos.x,
                        0.0,
                        bmat.w_axis.z - model_pos.z,
                    )
                    .length();
                    if (0.85..=1.25).contains(&dy) && horiz_d < 0.45 {
                        found_spine = Some(bmat);
                        break;
                    }
                }
            }
            if let Some(smat) = found_spine {
                snap.anchors[BpidAnchorKind::TorsoCenter.index()] =
                    make_anchor_from_live_mat(smat, model_fwd, Vec3::Y, AnchorSource::LiveBone);
                live_hits += 1;
            } else {
                local_fallbacks += 1;
            }
        }
    } else {
        local_fallbacks += 1;
    }

    // 3. Read Equipped Right-Hand Weapon (slot 11, +0x80) & Left-Hand/Sheath (slot 13 +0x90 / slot 12 +0x88)
    // from `PlayerIns::chr_asm_model_ins` (at `player_addr + 0x648`, verified from RVA 0xb67650)
    let mut right_wep_resolved = false;
    if let Some(chr_asm_model_ins) = read_ptr_at(player_addr, 0x648) {
        // Slot 11 (+0x28 + 11*8 = +0x80): Right-hand primary weapon CSModelIns
        if let Some(r_wep_model_ins) = read_ptr_at(chr_asm_model_ins, 0x80) {
            if let Some(r_wep_model_item) = read_ptr_at(r_wep_model_ins, 0x10) {
                if let Some(wt) = ModelItemTables::from_model_item_addr(r_wep_model_item) {
                    snap.weapon_bone_count = wt.bone_count;
                    snap.weapon_dmy_group_count = wt.dmy_group_count;

                    // In Elden Ring katana FLVERs, weapon bone 0 sits directly at the right hand grip / hilt,
                    // whereas DummyPoly 100 often sits near the blade tip! Always prefer bone 0 for `RightWeaponHilt`
                    // (`BPID 77` hand-grip glow during Iaijutsu cast-sheathe & Ikishoten).
                    let hilt_mat = wt
                        .read_bone_world_mat(0, game.player_pos)
                        .or_else(|| wt.try_dmypoly_candidates(&[100, 110, 200], game.player_pos));

                    if let Some(hmat) = hilt_mat {
                        let hilt_pos = hmat.w_axis.truncate();
                        // Scan ALL weapon DummyPolys (preferred IDs + full entry table) and always
                        // pick the FURTHEST valid DummyPoly from `hilt_pos` so we lock onto the true
                        // katana tip (~0.95-1.4m) instead of stopping early on a mid-blade DummyPoly!
                        let mut best_tip_mat: Option<Mat4> = None;
                        let mut best_tip_dist = 0.30f32;
                        for cand in [102, 103, 101, 104, 120, 111, 105, 100] {
                            if let Some(dm) = wt.read_dmypoly_world_mat(cand, game.player_pos) {
                                let d = (dm.w_axis.truncate() - hilt_pos).length();
                                if d > best_tip_dist && d < 2.6 {
                                    best_tip_dist = d;
                                    best_tip_mat = Some(dm);
                                }
                            }
                        }
                        for e_idx in 0..wt.dmy_total_count.min(32) {
                            if let Some(dm) = wt.read_dmypoly_entry_at(e_idx, game.player_pos) {
                                let d = (dm.w_axis.truncate() - hilt_pos).length();
                                if d > best_tip_dist && d < 2.6 {
                                    best_tip_dist = d;
                                    best_tip_mat = Some(dm);
                                }
                            }
                        }

                        // Determine real-time 3D katana blade axis from hilt -> tip (or weapon bone axis)
                        let blade_dir = if let Some(tmat) = best_tip_mat {
                            (tmat.w_axis.truncate() - hilt_pos)
                                .try_normalize()
                                .unwrap_or_else(|| hmat.y_axis.truncate())
                        } else {
                            hmat.y_axis.truncate().normalize_or_zero()
                        };

                        let tip_pos = best_tip_mat
                            .map(|m| m.w_axis.truncate())
                            .unwrap_or_else(|| hilt_pos + blade_dir * 0.88);

                        // Build a true 3D weapon debug frame where +Z runs along the katana blade!
                        let (_, dbg_rx, dbg_uy, dbg_fz) =
                            build_orthonormal_basis_mat4(hilt_pos, blade_dir, hmat.x_axis.truncate());

                        // Binder forward tracks the upper-body / torso forward blended with horizontal swing direction
                        let torso_fwd = snap.anchors[BpidAnchorKind::TorsoCenter.index()].forward;
                        let horiz_blade = Vec3::new(blade_dir.x, 0.0, blade_dir.z).normalize_or_zero();
                        let wep_binder_fwd = if horiz_blade.length_squared() > 0.25
                            && horiz_blade.dot(torso_fwd) > 0.15
                        {
                            (torso_fwd * 0.65 + horiz_blade * 0.35).normalize_or_zero()
                        } else {
                            torso_fwd
                        };
                        let wep_binder_fwd = if wep_binder_fwd.length_squared() > 1e-4 {
                            wep_binder_fwd
                        } else {
                            model_fwd
                        };

                        // RightWeaponHilt (`BPID 77`, e.g. Shinten red blade aura, Ikishoten blade lightning
                        // `elc_line_01s` at `Pos.y = +0.55`, Iaijutsu hilt glow): in FFXIV `n_buki_r`,
                        // local `+Y` points along the katana blade from hilt -> tip (`blade_dir`)!
                        // Derive the orthogonal blade-edge reference directly from the live weapon bone matrix
                        // `hmat` so wrist twists never cause a 180-degree flip mid-swing.
                        let up_blade = if blade_dir.length_squared() > 1e-4 {
                            blade_dir.normalize()
                        } else {
                            Vec3::Y
                        };
                        let h_x = hmat.x_axis.truncate().normalize_or_zero();
                        let h_z = hmat.z_axis.truncate().normalize_or_zero();
                        let h_y = hmat.y_axis.truncate().normalize_or_zero();
                        let ref_edge = if h_x.length_squared() > 0.5 && h_x.dot(up_blade).abs() < 0.85 {
                            h_x
                        } else if h_z.length_squared() > 0.5 && h_z.dot(up_blade).abs() < 0.85 {
                            h_z
                        } else if h_y.length_squared() > 0.5 && h_y.dot(up_blade).abs() < 0.85 {
                            h_y
                        } else if wep_binder_fwd.dot(up_blade).abs() < 0.92 {
                            wep_binder_fwd
                        } else {
                            Vec3::Y
                        };
                        let wep_right = up_blade.cross(ref_edge).normalize();
                        let wep_fwd = wep_right.cross(up_blade).normalize();
                        let hilt_binder_mat = Mat4::from_cols(
                            Vec4::new(wep_right.x, wep_right.y, wep_right.z, 0.0),
                            Vec4::new(up_blade.x, up_blade.y, up_blade.z, 0.0),
                            Vec4::new(wep_fwd.x, wep_fwd.y, wep_fwd.z, 0.0),
                            Vec4::new(hilt_pos.x, hilt_pos.y, hilt_pos.z, 1.0),
                        );
                        snap.anchors[BpidAnchorKind::RightWeaponHilt.index()] = AnchorTransform {
                            world_matrix: hilt_binder_mat,
                            debug_axes: [dbg_rx, dbg_uy, dbg_fz],
                            position: hilt_pos,
                            right: wep_right,
                            up: up_blade,
                            forward: wep_fwd,
                            source: AnchorSource::LiveBone,
                        };

                        let tip_binder_mat = Mat4::from_cols(
                            Vec4::new(wep_right.x, wep_right.y, wep_right.z, 0.0),
                            Vec4::new(up_blade.x, up_blade.y, up_blade.z, 0.0),
                            Vec4::new(wep_fwd.x, wep_fwd.y, wep_fwd.z, 0.0),
                            Vec4::new(tip_pos.x, tip_pos.y, tip_pos.z, 1.0),
                        );
                        snap.anchors[BpidAnchorKind::RightWeaponTip.index()] = AnchorTransform {
                            world_matrix: tip_binder_mat,
                            debug_axes: [dbg_rx, dbg_uy, dbg_fz],
                            position: tip_pos,
                            right: wep_right,
                            up: up_blade,
                            forward: wep_fwd,
                            source: if best_tip_mat.is_some() {
                                AnchorSource::LiveDmyPoly
                            } else {
                                AnchorSource::LiveBone
                            },
                        };

                        right_wep_resolved = true;
                        live_hits += 2;
                    }
                }
            }
        }

        // Slot 13 (+0x90, Right Weapon Sheath) or Slot 12 (+0x88, Left Weapon)
        let mut subweapon_root_found = false;
        for slot_off in [0x90usize, 0x88usize] {
            if let Some(l_model_ins) = read_ptr_at(chr_asm_model_ins, slot_off) {
                if let Some(l_model_item) = read_ptr_at(l_model_ins, 0x10) {
                    if let Some(lt) = ModelItemTables::from_model_item_addr(l_model_item) {
                        let points = [3, 4, 5].map(|id| lt.read_dmypoly_world_mat(id, game.player_pos));
                        let has_sub_points = points.iter().any(Option::is_some);
                        if !subweapon_root_found || has_sub_points {
                            if let Some(lmat) = lt.read_bone_world_mat(0, game.player_pos) {
                                let lfwd = snap.anchors[BpidAnchorKind::TorsoCenter.index()].forward;
                                snap.anchors[BpidAnchorKind::LeftWeaponOrSheath.index()] =
                                    make_anchor_from_live_mat(lmat, lfwd, Vec3::Y, AnchorSource::LiveBone);
                                if !subweapon_root_found {
                                    live_hits += 1;
                                }
                                subweapon_root_found = true;
                            }
                        }
                        if has_sub_points {
                            snap.subweapon_points = points;
                            break;
                        }
                    }
                }
            }
        }
    }

    // Fallback for WeaponHilt from c0000 body DummyPolys if slot 11 weapon wasn't found
    if !right_wep_resolved {
        if let Some(ref bt) = body_tables {
            if let Some(rh_mat) = bt.try_dmypoly_candidates(&[70, 71, 10, 11, 12], game.player_pos) {
                let rfwd = snap.anchors[BpidAnchorKind::TorsoCenter.index()].forward;
                let anchor = make_anchor_from_live_mat(rh_mat, rfwd, Vec3::Y, AnchorSource::LiveDmyPoly);
                snap.anchors[BpidAnchorKind::RightWeaponHilt.index()] = anchor;
                live_hits += 1;
            } else {
                local_fallbacks += 1;
            }
        } else {
            local_fallbacks += 1;
        }
    }

    if local_fallbacks > 0 {
        TOTAL_FALLBACK_COUNT.fetch_add(local_fallbacks, Ordering::Relaxed);
    }
    snap.live_anchor_hits = live_hits;
    snap.fallback_count = total_fallback_count();

    if live_hits >= 2 && !FIRST_SKELETON_LOGGED.swap(true, Ordering::AcqRel) {
        let root_p = snap.anchor(BpidAnchorKind::CharacterRoot).position;
        let torso_p = snap.anchor(BpidAnchorKind::TorsoCenter).position;
        let hilt_p = snap.anchor(BpidAnchorKind::RightWeaponHilt).position;
        let tip_p = snap.anchor(BpidAnchorKind::RightWeaponTip).position;
        logging::log_info(&format!(
            "W02a Skeleton BPID bridge locked: body(bones={}, dmy_groups={}) wep(bones={}, dmy_groups={}) live_anchors={} root=({:.2},{:.2},{:.2}) torso=({:.2},{:.2},{:.2}) hilt=({:.2},{:.2},{:.2}) tip=({:.2},{:.2},{:.2})",
            snap.body_bone_count,
            snap.body_dmy_group_count,
            snap.weapon_bone_count,
            snap.weapon_dmy_group_count,
            snap.live_anchor_hits,
            root_p.x, root_p.y, root_p.z,
            torso_p.x, torso_p.y, torso_p.z,
            hilt_p.x, hilt_p.y, hilt_p.z,
            tip_p.x, tip_p.y, tip_p.z,
        ));
    }

    Some(snap)
}

/// Append 3D RGB coordinate axis triads (`X=Red, Y=Green, Z=Blue/Cyan`) for key skeleton/weapon anchors
/// into `out` (reusing `ring_pass`'s zero-hook 3D debug vertex pipeline).
pub fn append_skeleton_debug_axes(
    skel: &PlayerSkeletonSnapshot,
    out: &mut Vec<RingVertex>,
    max_vertices: usize,
    show_weapon_blade_spine: bool,
) {
    if !skel.valid {
        return;
    }

    // Key Samurai BPID anchors to visualize in 3D:
    // Root(0), Torso(29), KatanaHilt(30/16), KatanaTip(77), Sheath(78), Head(3)
    let key_anchors: [(BpidAnchorKind, f32, f32); 6] = [
        (BpidAnchorKind::CharacterRoot, 0.24, 0.016),
        (BpidAnchorKind::TorsoCenter, 0.26, 0.018),
        (BpidAnchorKind::RightWeaponHilt, 0.28, 0.018),
        (BpidAnchorKind::RightWeaponTip, 0.22, 0.015),
        (BpidAnchorKind::LeftWeaponOrSheath, 0.20, 0.014),
        (BpidAnchorKind::ChestHead, 0.18, 0.013),
    ];

    for (kind, axis_len, half_w) in key_anchors {
        if out.len() + 36 > max_vertices {
            break;
        }
        let a = skel.anchor(kind);
        let origin = a.position;
        let [ax_x, ax_y, ax_z] = a.debug_axes;
        let x_dir = if ax_x.length_squared() > 1e-4 { ax_x } else { a.right };
        let y_dir = if ax_y.length_squared() > 1e-4 { ax_y } else { a.up };
        let z_dir = if ax_z.length_squared() > 1e-4 { ax_z } else { a.forward };

        // +X axis (Red-Orange)
        push_3d_axis_ribbon(out, origin, x_dir, y_dir, z_dir, axis_len, half_w, [1.0, 0.22, 0.22, 0.95]);
        // +Y axis (Bright Green)
        push_3d_axis_ribbon(out, origin, y_dir, z_dir, x_dir, axis_len, half_w, [0.22, 1.0, 0.35, 0.95]);
        // +Z axis (Cyan-Blue — forward / blade direction)
        push_3d_axis_ribbon(out, origin, z_dir, x_dir, y_dir, axis_len * 1.15, half_w, [0.20, 0.85, 1.0, 0.98]);
    }

    // Also draw a glowing gold katana blade spine connecting RightWeaponHilt (BPID 30) -> RightWeaponTip (BPID 77)
    if show_weapon_blade_spine && out.len() + 12 <= max_vertices {
        let hilt = skel.anchor(BpidAnchorKind::RightWeaponHilt);
        let tip = skel.anchor(BpidAnchorKind::RightWeaponTip);
        let blade_vec = tip.position - hilt.position;
        let blade_len = blade_vec.length();
        if (0.15..=2.8).contains(&blade_len) {
            let dir = blade_vec / blade_len;
            push_3d_axis_ribbon(
                out,
                hilt.position,
                dir,
                hilt.right,
                hilt.up,
                blade_len,
                0.012,
                [1.0, 0.88, 0.28, 0.92],
            );
        }
    }
}

fn push_3d_axis_ribbon(
    out: &mut Vec<RingVertex>,
    origin: Vec3,
    dir: Vec3,
    perp1: Vec3,
    perp2: Vec3,
    len: f32,
    half_w: f32,
    color: [f32; 4],
) {
    let end = origin + dir * len;
    // Crossed two-plane ribbon so the axis is clearly visible from any camera angle
    for p in [perp1, perp2] {
        let off = p.normalize_or_zero() * half_w;
        let p0 = (origin - off).to_array();
        let p1 = (origin + off).to_array();
        let p2 = (end + off).to_array();
        let p3 = (end - off).to_array();
        out.push(RingVertex { pos: p0, color });
        out.push(RingVertex { pos: p1, color });
        out.push(RingVertex { pos: p2, color });
        out.push(RingVertex { pos: p0, color });
        out.push(RingVertex { pos: p2, color });
        out.push(RingVertex { pos: p3, color });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bpid_mapping_covers_all_ffxiv_samurai_bind_points() {
        assert_eq!(map_bpid_to_anchor(0), BpidAnchorKind::CharacterRoot);
        assert_eq!(map_bpid_to_anchor(29), BpidAnchorKind::TorsoCenter);
        assert_eq!(map_bpid_to_anchor(30), BpidAnchorKind::TorsoNoAnim);
        assert_eq!(map_bpid_to_anchor(32), BpidAnchorKind::RightHandPalm);
        assert_eq!(map_bpid_to_anchor(33), BpidAnchorKind::LeftHand);
        assert_eq!(map_bpid_to_anchor(-1), BpidAnchorKind::TorsoCenter);
        assert_eq!(map_bpid_to_anchor(3), BpidAnchorKind::ChestHead);
        assert_eq!(map_bpid_to_anchor(26), BpidAnchorKind::ChestHead);
        assert_eq!(map_bpid_to_anchor(16), BpidAnchorKind::RightHand);
        assert_eq!(map_bpid_to_anchor(77), BpidAnchorKind::RightWeaponHilt);
        assert_eq!(map_bpid_to_anchor(78), BpidAnchorKind::LeftWeaponOrSheath);
        assert_eq!(map_bpid_to_anchor(17), BpidAnchorKind::LeftWeaponOrSheath);
        assert_eq!(map_bpid_to_anchor(6), BpidAnchorKind::RightShoulder);
        assert_eq!(map_bpid_to_anchor(7), BpidAnchorKind::LeftShoulder);
        assert_eq!(map_bpid_to_anchor(108), BpidAnchorKind::RightShoulder);
        assert_eq!(map_bpid_to_anchor(109), BpidAnchorKind::LeftShoulder);
        assert_eq!(map_bpid_to_anchor(110), BpidAnchorKind::RightShoulder);
        assert_eq!(map_bpid_to_anchor(111), BpidAnchorKind::LeftShoulder);
        assert_eq!(map_bpid_to_anchor(8), BpidAnchorKind::RightForearm);
        assert_eq!(map_bpid_to_anchor(9), BpidAnchorKind::LeftForearm);
        assert_eq!(map_bpid_to_anchor(10), BpidAnchorKind::RightFoot);
        assert_eq!(map_bpid_to_anchor(11), BpidAnchorKind::LeftFoot);
    }

    #[test]
    fn unpack_dl_mtx43_transposes_rotation_columns_and_preserves_translation() {
        // 90 deg rotation where X=(0,0,-1), Y=(0,1,0), Z=(1,0,0) and T=(10, 2, -5)
        // Packed in DL_MTX43 as c0=[X.x, Y.x, Z.x, T.x], c1=[X.y, Y.y, Z.y, T.y], c2=[X.z, Y.z, Z.z, T.z]
        let c0 = [0.0, 0.0, 1.0, 10.0];
        let c1 = [0.0, 1.0, 0.0, 2.0];
        let c2 = [-1.0, 0.0, 0.0, -5.0];
        let m = unpack_dl_mtx43(c0, c1, c2).expect("valid mtx43");
        assert!((m.x_axis.truncate() - Vec3::new(0.0, 0.0, -1.0)).length() < 1e-5);
        assert!((m.y_axis.truncate() - Vec3::Y).length() < 1e-5);
        assert!((m.z_axis.truncate() - Vec3::X).length() < 1e-5);
        assert!((m.w_axis.truncate() - Vec3::new(10.0, 2.0, -5.0)).length() < 1e-5);
    }

    #[test]
    fn validate_world_transform_rejects_nan_degenerate_and_out_of_range_matrices() {
        let player_pos = Vec3::new(100.0, 10.0, -50.0);
        let valid = Mat4::from_translation(player_pos + Vec3::new(0.4, 1.1, 0.3));
        assert!(validate_world_transform(valid, player_pos, MAX_ANCHOR_DISTANCE_M).is_some());

        // Out of range (20m away from player) -> rejected
        let far = Mat4::from_translation(player_pos + Vec3::new(20.0, 0.0, 0.0));
        assert!(validate_world_transform(far, player_pos, MAX_ANCHOR_DISTANCE_M).is_none());

        // Degenerate zero column -> rejected
        let degen = Mat4::ZERO;
        assert!(validate_world_transform(degen, player_pos, MAX_ANCHOR_DISTANCE_M).is_none());

        // NaN component -> rejected
        let nan_mat = Mat4::from_translation(Vec3::new(f32::NAN, 10.0, -50.0));
        assert!(validate_world_transform(nan_mat, player_pos, MAX_ANCHOR_DISTANCE_M).is_none());
    }

    #[test]
    fn resolve_bpid_matrix_applies_local_offset_in_anchor_space_and_tracks_rotated_skeleton() {
        let player_pos = Vec3::new(10.0, 0.0, 5.0);
        // Capsule root faces +Z, but during a turn-slash the katana / torso anchor (BPID 30) has rotated to face +X!
        let mut skel = PlayerSkeletonSnapshot::from_root_pose(player_pos, Vec3::Z);
        let hilt_pos = player_pos + Vec3::new(0.3, 1.1, 0.2);
        // Facing +X: right = -Z, up = +Y, forward = +X
        let rot_mat = Mat4::from_cols(
            glam::Vec4::new(0.0, 0.0, -1.0, 0.0),
            glam::Vec4::new(0.0, 1.0, 0.0, 0.0),
            glam::Vec4::new(1.0, 0.0, 0.0, 0.0),
            glam::Vec4::new(hilt_pos.x, hilt_pos.y, hilt_pos.z, 1.0),
        );
        skel.anchors[BpidAnchorKind::RightWeaponHilt.index()] = AnchorTransform {
            world_matrix: rot_mat,
            debug_axes: [Vec3::NEG_Z, Vec3::Y, Vec3::X],
            position: hilt_pos,
            right: Vec3::NEG_Z,
            up: Vec3::Y,
            forward: Vec3::X,
            source: AnchorSource::LiveBone,
        };

        // Offset of +2.0m along local +Z (forward) must project along +X in world space!
        let (mat, world_p, world_fwd) = skel.resolve_bpid_matrix(77, Vec3::new(0.0, 0.0, 2.0));
        assert!((world_fwd - Vec3::X).length() < 1e-5);
        assert!((world_p - (hilt_pos + Vec3::new(2.0, 0.0, 0.0))).length() < 1e-5);
        assert!((mat.w_axis.truncate() - world_p).length() < 1e-5);

        // Handedness conversion check (FFXIV RH +X = character LEFT -> ER LH -right = screen LEFT):
        // For anchor facing +X with ER right = -Z, ER character LEFT is +Z!
        let (mat_x, world_left, _) = skel.resolve_bpid_matrix(77, Vec3::new(1.0, 0.0, 0.0));
        assert!(
            (world_left - (hilt_pos + Vec3::Z)).length() < 1e-5,
            "FFXIV +X (character LEFT) must map to ER -right (+Z), got {world_left:?}"
        );
        assert!(
            (mat_x.x_axis.truncate() - Vec3::Z).length() < 1e-5,
            "FFXIV binder col0 must equal ER character LEFT (-right)"
        );
    }

    #[test]
    fn append_skeleton_debug_axes_emits_rgb_xyz_triads_within_vertex_budget() {
        let skel = PlayerSkeletonSnapshot::from_root_pose(Vec3::new(1.0, 2.0, 3.0), Vec3::Z);
        let mut verts = Vec::new();
        append_skeleton_debug_axes(&skel, &mut verts, 2048, true);
        assert!(
            verts.len() >= 90,
            "should emit 3D axis ribbons for key anchors, got {}",
            verts.len()
        );
        assert!(verts.len() <= 2048);
        let mut book_axes = Vec::new();
        append_skeleton_debug_axes(&skel, &mut book_axes, 2048, false);
        assert_eq!(verts.len() - book_axes.len(), 12);
        assert!(book_axes.iter().all(|v| v.color != [1.0, 0.88, 0.28, 0.92]));
    }

    #[test]
    fn bpid16_matches_ffxiv_eid_centered_chest_front_with_zero_lateral_bias() {
        let player_pos = Vec3::new(4.0, 1.0, -2.0);
        let fwd = Vec3::new(0.0, 0.0, 1.0);
        let skel = PlayerSkeletonSnapshot::from_root_pose(player_pos, fwd);
        let (_, bp16_pos, bp16_fwd) = skel.resolve_bpid_matrix(16, Vec3::ZERO);
        // eid_c0101b0001.eid: BPID 16 = n_root + (0.0, 1.28, 0.75) -> exact X=0 lateral center!
        assert!(
            (bp16_pos.x - player_pos.x).abs() < 1e-5,
            "BPID 16 must have zero lateral bias (expected x={}, got x={})",
            player_pos.x,
            bp16_pos.x
        );
        assert!((bp16_pos.y - (player_pos.y + 1.28)).abs() < 1e-5);
        assert!((bp16_pos.z - (player_pos.z + 0.75)).abs() < 1e-5);
        assert!((bp16_fwd - fwd).length() < 1e-5);

        // Verify FFXIV RH +X offset still maps to ER character LEFT (-X when facing +Z)
        let (_, left_pos, _) = skel.resolve_bpid_matrix(16, Vec3::new(0.35, 0.0, 0.0));
        assert!(
            (left_pos.x - (player_pos.x - 0.35)).abs() < 1e-5,
            "FFXIV +X offset on BPID 16 must shift toward character LEFT (-X), got {:?}",
            left_pos
        );
    }

    #[test]
    fn dmypoly_group_table_uses_8byte_stride_with_sentinel_and_modulo_fallback() {
        // Construct simulated ascending 0x08-byte DmypolyTable groups with trailing sentinel {-1, total}:
        // group 0: id=10 -> [0..1)
        // group 1: id=11 -> [1..3) (odd index previously skipped by buggy 0x10 stride!)
        // group 2: id=51 -> [3..4)
        // group 3: id=184 -> [4..6)
        // group 4: id=204 -> [6..7)
        // sentinel: id=-1 -> 7
        let groups: [[i32; 2]; 6] = [
            [10, 0],
            [11, 1],
            [51, 3],
            [184, 4],
            [204, 6],
            [-1, 7],
        ];
        let dummy_entries = vec![0u8; 7 * 0x50];
        let tbl = ModelItemTables {
            bone_count: 0,
            bones_ptr: 0,
            dmy_total_count: 7,
            dmy_group_count: 5,
            dmy_entries_ptr: dummy_entries.as_ptr() as usize,
            dmy_groups_ptr: groups.as_ptr() as usize,
            has_group_sentinel: true,
        };
        unsafe {
            assert_eq!(tbl.find_dmypoly_group_range(10), Some((0, 1)));
            assert_eq!(tbl.find_dmypoly_group_range(11), Some((1, 3)));
            assert_eq!(tbl.find_dmypoly_group_range(51), Some((3, 4)));
            assert_eq!(tbl.find_dmypoly_group_range(184), Some((4, 6)));
            assert_eq!(tbl.find_dmypoly_group_range(204), Some((6, 7)));
            // >= 1000 weapon-prefixed DummyPoly ID falls back to dmy_id % 1000
            assert_eq!(tbl.find_dmypoly_group_range(1011), Some((1, 3)));
            assert_eq!(tbl.find_dmypoly_group_range(2184), Some((4, 6)));
            // Absent ID returns None cleanly
            assert_eq!(tbl.find_dmypoly_group_range(99), None);
        }
    }

    #[test]
    fn c0000_body_dmy_anchors_ignore_weapon_hit_130_120_and_track_levitation_and_bow() {
        let model_pos = Vec3::ZERO;
        let model_fwd = Vec3::Z;
        let (_, root_right, _, _) = build_orthonormal_basis_mat4(model_pos, model_fwd, Vec3::Y);
        assert!((root_right - Vec3::X).length() < 1e-5);

        // 1. Levitating T-pose (37014 f35..45): L_Weapon(130) outstretched -0.60m (ER left),
        //    R_Weapon(120) outstretched +0.60m (ER right), both above y=1.20m; Pelvis=1.65m, Spine2=1.97m, Head=2.21m.
        let mut lev = PlayerSkeletonSnapshot::from_root_pose(model_pos, model_fwd);
        let lookup_lev = |id: i32| -> Option<Mat4> {
            let p = match id {
                266 | 220 => Vec3::new(0.0, 1.97, 0.0),   // Spine2
                835 => Vec3::new(0.0, 1.65, 0.0),         // Pelvis
                832 => Vec3::new(0.0, 2.21, 0.0),         // Head
                836 => Vec3::new(0.61, 1.85, 0.0),        // R_Hand
                837 => Vec3::new(-0.61, 1.85, 0.0),       // L_Hand
                830 => Vec3::new(0.37, 1.90, 0.0),        // R_Forearm
                831 => Vec3::new(-0.37, 1.90, 0.0),       // L_Forearm
                5 => Vec3::new(0.10, 0.65, 0.0),          // R_Foot
                6 => Vec3::new(-0.10, 0.65, 0.0),         // L_Foot
                // Decoy c0000 weapon-hit / pelvis-storage dummies that previously poisoned Head/Hands!
                130 => Vec3::new(-0.60, 1.85, 0.0),       // L_Weapon
                120 | 110 => Vec3::new(0.60, 1.85, 0.0),  // R_Weapon
                70 => Vec3::new(-0.21, 1.65, -0.21),      // Pelvis storage
                72 => Vec3::new(0.21, 1.16, -0.52),       // Static root
                _ => return None,
            };
            Some(Mat4::from_translation(p))
        };
        apply_c0000_body_dmy_anchors(
            &mut lev,
            model_pos,
            model_fwd,
            root_right,
            Some(Mat4::from_translation(Vec3::new(0.0, 0.65, 0.0))),
            lookup_lev,
        );
        // Head must NOT be hijacked by L_Weapon (dmy 130 at x=-0.60m)
        let head = lev.anchor(BpidAnchorKind::ChestHead).position;
        assert!(head.x.abs() < 1e-4 && (head.y - 2.21).abs() < 1e-4, "bad head={head:?}");
        // TorsoCenter must lift naturally with Pelvis (y=1.65m, NOT clamped at 0.98m)
        let torso = lev.anchor(BpidAnchorKind::TorsoCenter).position;
        assert!((torso.y - 1.65).abs() < 1e-4, "TorsoCenter clamped: {torso:?}");
        // Shoulders (BPID 6/7 & 108/109) must center at x=0 and clavicle height 1.97.lerp(2.21,0.30)=2.042m
        let (_, wing_l_root, _) = lev.resolve_bpid_matrix(7, Vec3::new(-0.20, -0.10, -0.30));
        let (_, wing_r_root, _) = lev.resolve_bpid_matrix(6, Vec3::new(0.20, -0.10, -0.30));
        assert!(wing_l_root.x.abs() < 1e-4 && wing_r_root.x.abs() < 1e-4);
        assert!((wing_l_root - wing_r_root).length() < 1e-4);
        assert!((wing_l_root.y - 1.942).abs() < 1e-3, "wing_l_root={wing_l_root:?}");
        // BPID 108/109 must resolve to bilateral shoulders at levitation height (0.40m apart)
        let (_, b108, _) = lev.resolve_bpid_matrix(108, Vec3::ZERO);
        let (_, b109, _) = lev.resolve_bpid_matrix(109, Vec3::ZERO);
        assert!(((b108.x - b109.x).abs() - 0.40).abs() < 1e-4);
        assert!((b108.y - 2.042).abs() < 1e-3 && (b109.y - 2.042).abs() < 1e-3);
        // Hands must resolve to R_Hand/L_Hand (x=±0.61), not Pelvis storage (dmy 70)
        assert!((lev.anchor(BpidAnchorKind::RightHandPalm).position.x - 0.61).abs() < 1e-3);
        assert!((lev.anchor(BpidAnchorKind::LeftHand).position.x + 0.61).abs() < 1e-3);

        // 2. Deep forward bow (37014 f12): Head drops to y=1.17m (<1.20m!), Spine2 at (0, 1.05, +0.08).
        let mut bow = PlayerSkeletonSnapshot::from_root_pose(model_pos, model_fwd);
        apply_c0000_body_dmy_anchors(
            &mut bow,
            model_pos,
            model_fwd,
            root_right,
            Some(Mat4::from_translation(Vec3::ZERO)),
            |id| match id {
                266 => Some(Mat4::from_translation(Vec3::new(0.0, 1.05, 0.08))),
                835 => Some(Mat4::from_translation(Vec3::new(0.0, 0.88, -0.04))),
                832 => Some(Mat4::from_translation(Vec3::new(0.0, 1.17, 0.29))),
                _ => None,
            },
        );
        let bow_head = bow.anchor(BpidAnchorKind::ChestHead).position;
        assert!((bow_head.y - 1.17).abs() < 1e-4, "bow head fell back to static: {bow_head:?}");
        let rsh = bow.anchor(BpidAnchorKind::RightShoulder);
        assert!(rsh.up.z > 0.75 && rsh.forward.y < -0.75, "shoulder failed to pitch on bow: up={:?} fwd={:?}", rsh.up, rsh.forward);
        let (_, bow_wing_root, _) = bow.resolve_bpid_matrix(7, Vec3::new(-0.20, -0.10, -0.30));
        assert!(bow_wing_root.y > 1.20, "bow wing root sank too low: {bow_wing_root:?}");
    }
}
    #[test]
    fn crystal_eid_tip_tracks_both_packed_cast_poses() {
        // Dummy 21 sampled from the packed 702002 f20 and 702003 f10 HKX.
        let poses = [
            (
                Vec3::new(0.129967, 1.7587095, -0.3612527),
                Vec3::new(0.40442392, -0.43717974, 0.8033151),
                Vec3::new(-0.10406745, -0.894644, -0.43449062),
                Vec3::new(0.9086315, 0.092119455, -0.40731162),
                Vec3::new(0.14430536, 1.8819734, -0.30138868),
            ),
            (
                Vec3::new(0.048676854, 1.4088967, -0.6843217),
                Vec3::new(0.99800485, -0.05754642, -0.025975239),
                Vec3::new(-0.05907724, -0.99628735, -0.06262139),
                Vec3::new(-0.022275165, 0.064031, -0.99769926),
                Vec3::new(0.056816503, 1.546165, -0.6756937),
            ),
        ];
        for (position, right, up, forward, expected) in poses {
            let attach_world = Mat4::from_cols(
                right.extend(0.0), up.extend(0.0), forward.extend(0.0), position.extend(1.0),
            );
            // wp_a_0250_1 node 0 and MDL EID 5, expressed in the bone's local space.
            let bone_y = -0.255859375;
            let crystal_tip_y = -0.13777977;
            let bone_world = attach_world * Mat4::from_translation(Vec3::Y * bone_y);
            let tip_local = Mat4::from_rotation_translation(
                glam::Quat::from_rotation_z(std::f32::consts::PI), Vec3::Y * (crystal_tip_y - bone_y),
            );
            let mut snapshot = PlayerSkeletonSnapshot::from_root_pose(Vec3::ZERO, Vec3::Z);
            let sheath = snapshot.resolve_bpid_matrix(78, Vec3::ZERO).1;
            assert_eq!(snapshot.resolve_subweapon_bpid(5, Vec3::ZERO).1, sheath);
            snapshot.subweapon_points[2] = Some(bone_world * tip_local);
            let (_, tip, direction) = snapshot.resolve_subweapon_bpid(5, Vec3::ZERO);
            assert!(tip.distance(expected) < 1e-5);
            assert!(tip.distance(bone_world.w_axis.truncate()) > 0.1);
            assert!(tip.distance(snapshot.resolve_bpid_matrix(77, Vec3::ZERO).1) > 0.5);
            assert!(direction.distance(forward) < 1e-5);
        }
    }
