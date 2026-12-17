//! Unified target reader & positional classifier (`W02c` Gate a -> `W06a` Gate a).
//!
//! - Unifies Elden Ring native lock-on (`HardLock`) and MMO click/`Tab` selection (`SoftSelect`)
//!   into a single safe `LockedTargetSnapshot` ("ActiveTarget") consumed by HUD, 3D Target Ring,
//!   AVFX `t0t`, combat geometry, mobility skills, and enemy telegraphs.
//! - NEVER caches `*mut ChrIns` across frames; stores only value-type `TargetHandleKey`
//!   (`FieldInsHandle`) and re-resolves safely with pointer validation + `passes_target_safety_filter`
//!   on every tick.
//! - Resolves target display name natively from Elden Ring's in-memory `CSFeManImp` and
//!   `MsgRepositoryImp` (NpcName FMG), then uses bounded caches and a static Chinese fallback.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{align_of, offset_of, size_of};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr;
use std::sync::OnceLock;

use eldenring::cs::{
    BlockId, BossHealthDisplayEntry, CSChrPhysicsModule, CSFeManImp, ChrIns, ChrSet, ChrSetEntry,
    FieldInsHandle, FieldInsSelector, FrontEndViewValues, MenuString, MsgRepositoryImp, NpcParam,
    ParamResCap, PlayerGameData, PlayerIns, SoloParam, SoloParamHolder, SoloParamRepository,
    TagHudData, ThrowNodeState, WorldChrMan,
};
use eldenring::fd4::{FD4ParamResCap, ParamFile};
use fromsoftware_shared::{FromStatic, OwnedPtr, Subclass};
use glam::Vec3;
use parking_lot::Mutex;
use windows::Win32::System::Threading::GetCurrentProcess;

use crate::combat::enemy_names;
use crate::combat::world_scan::{passes_target_safety_filter, ScannedTarget, TargetSafetyInput};
use crate::game_state::forward_from_orientation_xyzw;
use crate::logging;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn ReadProcessMemory(
        process: *mut c_void,
        address: *const c_void,
        buffer: *mut c_void,
        size: usize,
        bytes_read: *mut usize,
    ) -> i32;
}

#[inline]
pub(crate) fn is_valid_user_ptr<T>(addr: usize) -> bool {
    let align = align_of::<T>().clamp(1, 8);
    addr >= 0x10000 && addr < 0x0000_7FFF_FFFF_0000 && (addr % align) == 0
}

#[inline]
pub unsafe fn safe_owned_ref<'a, T>(field_ptr: *const OwnedPtr<T>) -> Option<&'a T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_ptr::<T>(raw) {
        return None;
    }
    Some(&*(raw as *const T))
}

#[inline]
pub unsafe fn safe_owned_mut<'a, T>(field_ptr: *mut OwnedPtr<T>) -> Option<&'a mut T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_ptr::<T>(raw) {
        return None;
    }
    Some(&mut *(raw as *mut T))
}

#[inline]
pub(crate) unsafe fn safe_opt_owned_ref<'a, T>(
    field_ptr: *const Option<OwnedPtr<T>>,
) -> Option<&'a T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_ptr::<T>(raw) {
        return None;
    }
    Some(&*(raw as *const T))
}

#[inline]
pub unsafe fn safe_opt_owned_mut<'a, T>(
    field_ptr: *mut Option<OwnedPtr<T>>,
) -> Option<&'a mut T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_ptr::<T>(raw) {
        return None;
    }
    Some(&mut *(raw as *mut T))
}

/// Safe cross-frame value-type key corresponding 1:1 to Elden Ring's `FieldInsHandle`.
/// Prevents dangling `*mut ChrIns` crashes when enemies die, despawn, or unload across blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TargetHandleKey {
    pub selector_raw: u32,
    pub block_id_raw: i32,
}

impl TargetHandleKey {
    pub const EMPTY: Self = Self {
        selector_raw: u32::MAX,
        block_id_raw: -1,
    };

    #[inline]
    pub fn from_handle(h: FieldInsHandle) -> Self {
        Self {
            selector_raw: h.selector.0,
            block_id_raw: h.block_id.0,
        }
    }

    #[inline]
    pub fn to_handle(self) -> FieldInsHandle {
        FieldInsHandle {
            selector: FieldInsSelector(self.selector_raw),
            block_id: BlockId(self.block_id_raw),
        }
    }

    #[inline]
    pub const fn is_valid(self) -> bool {
        self.selector_raw != u32::MAX && self.selector_raw != 0
    }

    #[inline]
    pub fn container(self) -> u32 {
        FieldInsSelector(self.selector_raw).container()
    }

    #[inline]
    pub fn index(self) -> u32 {
        FieldInsSelector(self.selector_raw).index()
    }
}

/// Maximum distance (meters) from player before a soft-selected target automatically clears.
pub const MAX_SOFT_TARGET_DIST_M: f32 = 55.0;

/// Origin of the currently active combat target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TargetSource {
    #[default]
    None,
    /// Elden Ring native camera lock-on (`PlayerIns::is_locked_on`).
    HardLock,
    /// MMO cursor left-click or `Tab`/`Shift+Tab` soft target selection.
    SoftSelect,
}

impl TargetSource {
    #[inline]
    pub const fn label_cn(self) -> &'static str {
        match self {
            Self::None => "",
            Self::HardLock => "锁定",
            Self::SoftSelect => "选定",
        }
    }
}

/// FFXIV-standard 90° positional quadrant of the player relative to the target's facing direction:
/// - `Front`: front 90° (`[-45°, +45°]`)
/// - `FlankRight`: target's right 90° (`(+45°, +135°)`)
/// - `FlankLeft`: target's left 90° (`(-135°, -45°)`)
/// - `Rear`: rear 90° (`[+135°, +180°]` ∪ `[-180°, -135°]`)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TargetPositional {
    #[default]
    Unknown,
    Front,
    FlankLeft,
    FlankRight,
    Rear,
}

impl TargetPositional {
    #[inline]
    pub const fn is_flank(self) -> bool {
        matches!(self, Self::FlankLeft | Self::FlankRight)
    }

    #[inline]
    pub const fn is_rear(self) -> bool {
        matches!(self, Self::Rear)
    }

    #[inline]
    pub const fn label_cn(self) -> &'static str {
        match self {
            Self::Unknown => "",
            Self::Front => "正面",
            Self::FlankLeft => "左侧",
            Self::FlankRight => "右侧",
            Self::Rear => "背面",
        }
    }

    #[inline]
    pub const fn short_badge_cn(self) -> &'static str {
        match self {
            Self::Unknown => "",
            Self::Front => "正",
            Self::FlankLeft | Self::FlankRight => "侧",
            Self::Rear => "背",
        }
    }
}

/// Classify player position into FFXIV's exact 90° positional sectors relative to target's
/// horizontal facing direction (`target_forward`, where `right = target_forward × +Y`).
pub fn compute_target_positional(
    target_pos: Vec3,
    target_forward: Vec3,
    player_pos: Vec3,
) -> TargetPositional {
    let fwd = Vec3::new(target_forward.x, 0.0, target_forward.z);
    let fwd_len_sq = fwd.length_squared();
    if !fwd_len_sq.is_finite() || fwd_len_sq < 1e-6 {
        return TargetPositional::Unknown;
    }
    let fwd = fwd / fwd_len_sq.sqrt();

    let to_player = Vec3::new(player_pos.x - target_pos.x, 0.0, player_pos.z - target_pos.z);
    let dist_sq = to_player.length_squared();
    if !dist_sq.is_finite() || dist_sq < 1e-6 {
        return TargetPositional::Front;
    }
    let dir = to_player / dist_sq.sqrt();

    let fwd_dot = fwd.dot(dir).clamp(-1.0, 1.0);
    // cos(45°) = 1/sqrt(2) ≈ 0.70710678
    const COS_45: f32 = std::f32::consts::FRAC_1_SQRT_2;
    if fwd_dot >= COS_45 {
        TargetPositional::Front
    } else if fwd_dot <= -COS_45 {
        TargetPositional::Rear
    } else {
        // ER horizontal right vector for a character facing `fwd` (e.g. -Z -> +X): `fwd × +Y`.
        let right = fwd.cross(Vec3::Y);
        if dir.dot(right) >= 0.0 {
            TargetPositional::FlankRight
        } else {
            TargetPositional::FlankLeft
        }
    }
}

/// Compute an adaptive FFXIV 3D ground target-ring radius from the enemy's physical capsule.
/// Smoothly scales from small humanoids (~1.0m) through mounted bosses (~2.3m) to giants/dragons (<=7.5m).
pub fn compute_target_ring_radius(capsule_radius: f32, capsule_height: f32, is_boss: bool) -> f32 {
    let r = if capsule_radius.is_finite() {
        capsule_radius.clamp(0.2, 8.0)
    } else {
        0.45
    };
    let h = if capsule_height.is_finite() {
        capsule_height.clamp(0.4, 15.0)
    } else {
        1.8
    };
    let radius_driven = (r * 1.65 + 0.35).max(r + 0.55);
    let height_hint = (h * 0.36).clamp(0.85, 3.2);
    let mut ring_r = radius_driven.max(height_hint * 0.75);
    if is_boss {
        ring_r = ring_r.max(1.25);
    }
    ring_r.clamp(0.90, 7.50)
}

/// Pure cross-frame selection state storing ONLY value-type `TargetHandleKey`s (zero raw pointers!).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TargetSelectionState {
    soft_handle: TargetHandleKey,
    prev_hard_lock: TargetHandleKey,
    override_hard_lock: bool,
}

impl TargetSelectionState {
    pub const fn new() -> Self {
        Self {
            soft_handle: TargetHandleKey::EMPTY,
            prev_hard_lock: TargetHandleKey::EMPTY,
            override_hard_lock: false,
        }
    }

    #[inline]
    pub const fn soft_handle(&self) -> TargetHandleKey {
        self.soft_handle
    }

    /// Clear all selection state (on world exit, dormancy, or explicit deselect).
    pub fn clear(&mut self) {
        self.soft_handle = TargetHandleKey::EMPTY;
        self.prev_hard_lock = TargetHandleKey::EMPTY;
        self.override_hard_lock = false;
    }

    /// Synchronize with the current frame's native Elden Ring hard-lock handle.
    /// When native lock-on switches to a NEW target, it automatically takes over & syncs soft selection.
    /// When native lock-on releases (`A -> EMPTY`), clears the synced handle cleanly.
    pub fn sync_native_hard_lock(&mut self, live_hard_lock: TargetHandleKey) {
        if live_hard_lock != self.prev_hard_lock {
            self.prev_hard_lock = live_hard_lock;
            self.override_hard_lock = false;
            self.soft_handle = if live_hard_lock.is_valid() {
                live_hard_lock
            } else {
                TargetHandleKey::EMPTY
            };
        }
    }

    /// Apply an explicit MMO cursor click or `Tab` selection.
    /// Passing `TargetHandleKey::EMPTY` (e.g. clicking empty ground) clears soft selection when
    /// not hard-locked, or cancels a soft override back to native hard-lock if hard-locked.
    pub fn set_soft_target(&mut self, handle: TargetHandleKey) {
        if handle.is_valid() {
            self.soft_handle = handle;
            self.override_hard_lock =
                self.prev_hard_lock.is_valid() && handle != self.prev_hard_lock;
        } else {
            self.override_hard_lock = false;
            if !self.prev_hard_lock.is_valid() {
                self.soft_handle = TargetHandleKey::EMPTY;
            } else {
                self.soft_handle = self.prev_hard_lock;
            }
        }
    }

    /// Notify that the currently active soft handle failed liveness/safety/range validation.
    pub fn invalidate_soft_target(&mut self) {
        self.soft_handle = TargetHandleKey::EMPTY;
        self.override_hard_lock = false;
    }

    /// Determine which handle and source should be resolved on this frame.
    pub fn desired_target(&self, live_hard_lock: TargetHandleKey) -> (TargetHandleKey, TargetSource) {
        if live_hard_lock.is_valid() && !self.override_hard_lock {
            (live_hard_lock, TargetSource::HardLock)
        } else if self.soft_handle.is_valid() {
            (self.soft_handle, TargetSource::SoftSelect)
        } else if live_hard_lock.is_valid() {
            (live_hard_lock, TargetSource::HardLock)
        } else {
            (TargetHandleKey::EMPTY, TargetSource::None)
        }
    }
}

/// Read-only per-frame snapshot of the currently active enemy (HardLock or SoftSelect)
/// for HUD target bar, 3D target ring, positional display, combat geometry, and AVFX `t0t`.
#[derive(Debug, Clone, PartialEq)]
pub struct LockedTargetSnapshot {
    /// True whenever an active target exists (`HardLock` OR `SoftSelect`).
    pub locked_on: bool,
    pub source: TargetSource,
    pub handle: TargetHandleKey,
    pub hp: i32,
    pub max_hp: i32,
    /// Ground/root physics position of the target (`CSChrPhysicsModule::position`).
    pub world_pos: Vec3,
    /// Estimated center/lock-on point of the target for projectiles and impact bursts.
    pub center_pos: Vec3,
    /// Normalized horizontal facing vector of the target (`orientation * -Z`).
    pub forward: Vec3,
    /// Adaptive 3D ground target ring radius in meters.
    pub ring_radius: f32,
    /// Player's live FFXIV 90° positional quadrant relative to the target.
    pub positional: TargetPositional,
    pub capsule_height: f32,
    pub capsule_radius: f32,
    pub distance: f32,
    pub npc_id: i32,
    pub npc_param_id: i32,
    pub team_type: u8,
    pub is_alive: bool,
    pub is_boss: bool,
    /// `true` once the target is engaged in combat (aggroed/locked onto player, damaged, struck,
    /// boss encounter active, or actively attacking); `false` while unengaged out of combat
    /// (renders FFXIV yellow target ring + yellow overhead lock-on arrow instead of crimson-red).
    pub in_combat: bool,
    pub display_name: String,
    /// Remaining Higanbana DoT seconds on THIS specific target (`0.0` if none).
    pub higanbana_remaining: f32,
}

impl Default for LockedTargetSnapshot {
    fn default() -> Self {
        Self {
            locked_on: false,
            source: TargetSource::None,
            handle: TargetHandleKey::EMPTY,
            hp: 0,
            max_hp: 0,
            world_pos: Vec3::ZERO,
            center_pos: Vec3::ZERO,
            forward: Vec3::NEG_Z,
            ring_radius: 1.0,
            positional: TargetPositional::Unknown,
            capsule_height: 1.8,
            capsule_radius: 0.45,
            distance: 0.0,
            npc_id: 0,
            npc_param_id: 0,
            team_type: 0,
            is_alive: false,
            is_boss: false,
            in_combat: false,
            display_name: String::new(),
            higanbana_remaining: 0.0,
        }
    }
}

impl LockedTargetSnapshot {
    #[inline]
    pub fn has_active_target(&self) -> bool {
        self.locked_on && self.handle.is_valid()
    }

    #[inline]
    pub fn is_hard_locked(&self) -> bool {
        self.locked_on && self.source == TargetSource::HardLock
    }

    #[inline]
    pub fn is_soft_selected(&self) -> bool {
        self.locked_on && self.source == TargetSource::SoftSelect
    }

    #[inline]
    pub fn hp_fraction(&self) -> f32 {
        if self.max_hp <= 0 {
            0.0
        } else {
            (self.hp.max(0) as f32 / self.max_hp as f32).clamp(0.0, 1.0)
        }
    }

    #[inline]
    pub fn hp_percent(&self) -> f32 {
        self.hp_fraction() * 100.0
    }
}

/// Safely scan a single `ChrSet<ChrIns>` for `handle`, trying the O(1) `index_hint` slot first
/// and falling back to a bounded linear scan (required for `OpenFieldChrSet`, whose entries are
/// NOT linearly indexed by `FieldInsSelector::index()`).
unsafe fn safe_find_chr_in_set(
    chr_set: *const ChrSet<ChrIns>,
    handle: FieldInsHandle,
    index_hint: usize,
) -> Option<*mut ChrIns> {
    if !is_valid_user_ptr::<ChrSet<ChrIns>>(chr_set as usize) {
        return None;
    }
    let cap = (*chr_set).capacity as usize;
    if cap == 0 || cap > 4096 {
        return None;
    }
    let entries_raw = ptr::read_unaligned(ptr::addr_of!((*chr_set).entries) as *const usize);
    if !is_valid_user_ptr::<ChrSetEntry<ChrIns>>(entries_raw) {
        return None;
    }
    let entries = entries_raw as *const ChrSetEntry<ChrIns>;

    // 1. O(1) fast path for standard block ChrSets where `entries[index]` matches directly.
    if index_hint < cap {
        let chr_raw =
            ptr::read_unaligned(ptr::addr_of!((*entries.add(index_hint)).chr_ins) as *const usize);
        if is_valid_user_ptr::<ChrIns>(chr_raw) {
            let chr = chr_raw as *mut ChrIns;
            if (*chr).field_ins_handle == handle {
                return Some(chr);
            }
        }
    }

    // 2. Bounded linear scan for OpenFieldChrSet & non-linear handle slots (fits in L1/L2 cache).
    for i in 0..cap {
        if i == index_hint {
            continue;
        }
        let chr_raw = ptr::read_unaligned(ptr::addr_of!((*entries.add(i)).chr_ins) as *const usize);
        if !is_valid_user_ptr::<ChrIns>(chr_raw) {
            continue;
        }
        let chr = chr_raw as *mut ChrIns;
        if (*chr).field_ins_handle == handle {
            return Some(chr);
        }
    }

    None
}

/// Core safe `FieldInsHandle -> *mut ChrIns` resolver supporting both standard block `ChrSet`s
/// and Elden Ring's `OpenFieldChrSet` without relying on unchecked raw pointer dereferences.
unsafe fn safe_resolve_chr_ins_raw(
    world: *const WorldChrMan,
    handle: FieldInsHandle,
) -> Option<*mut ChrIns> {
    if handle.is_empty() || !is_valid_user_ptr::<WorldChrMan>(world as usize) {
        return None;
    }
    let container = handle.selector.container() as usize;
    let index = handle.selector.index() as usize;

    // 1. Check the declared container ChrSet first (fast-path O(1) + non-linear scan).
    if let Some(chr_set_opt) = (*world).chr_sets.get(container) {
        if let Some(chr_set) =
            safe_opt_owned_ref(chr_set_opt as *const Option<OwnedPtr<ChrSet<ChrIns>>>)
        {
            if let Some(found) = safe_find_chr_in_set(chr_set as *const _, handle, index) {
                return Some(found);
            }
        }
    }

    // 2. Check `open_field_chr_set.base` explicitly (most Limgrave/overworld enemies live here).
    let open_field_ptr = ptr::addr_of!((*world).open_field_chr_set.base);
    if let Some(found) = safe_find_chr_in_set(open_field_ptr, handle, index) {
        return Some(found);
    }

    // 2b. Check `debug_chr_set` (holds standalone `[F7]` FFXIV Oriental Striking Dummy `c4351` spawned anywhere).
    let debug_set_ptr = ptr::addr_of!((*world).debug_chr_set);
    if let Some(found) = safe_find_chr_in_set(debug_set_ptr, handle, index) {
        return Some(found);
    }

    // 3. Final fallback across remaining active `chr_sets[0..196]`.
    for (ci, chr_set_opt) in (*world).chr_sets.iter().enumerate() {
        if ci == container {
            continue;
        }
        if let Some(chr_set) =
            safe_opt_owned_ref(chr_set_opt as *const Option<OwnedPtr<ChrSet<ChrIns>>>)
        {
            let set_ptr = chr_set as *const ChrSet<ChrIns>;
            if set_ptr == open_field_ptr {
                continue;
            }
            if let Some(found) = safe_find_chr_in_set(set_ptr, handle, index) {
                return Some(found);
            }
        }
    }

    None
}

/// Safely resolve a `FieldInsHandle` to `&ChrIns` inside `WorldChrMan`.
pub unsafe fn safe_resolve_chr_ins<'a>(
    world: &'a WorldChrMan,
    handle: FieldInsHandle,
) -> Option<&'a ChrIns> {
    safe_resolve_chr_ins_raw(world as *const WorldChrMan, handle).map(|p| &*p)
}

/// Safely resolve a `FieldInsHandle` to `&mut ChrIns` inside `WorldChrMan` (single-threaded safe barrier only!).
pub(crate) unsafe fn safe_resolve_chr_ins_mut<'a>(
    world: &'a mut WorldChrMan,
    handle: FieldInsHandle,
) -> Option<&'a mut ChrIns> {
    safe_resolve_chr_ins_raw(world as *const WorldChrMan, handle).map(|p| &mut *p)
}


/// Copy a bounded POD byte range through Windows' checked read so an inaccessible page
/// produces a miss. Rust's catch_unwind only handles Rust panics.
fn read_name_bytes<const N: usize>(address: usize) -> Option<[u8; N]> {
    if N == 0
        || !is_valid_user_ptr::<u8>(address)
        || !is_valid_user_ptr::<u8>(address.checked_add(N - 1)?)
    {
        return None;
    }
    let mut bytes = [0u8; N];
    let mut copied = 0;
    let ok = unsafe {
        ReadProcessMemory(
            GetCurrentProcess().0,
            address as *const c_void,
            bytes.as_mut_ptr().cast(),
            N,
            &mut copied,
        )
    };
    (ok != 0 && copied == N).then_some(bytes)
}

fn read_name_ptr(address: usize) -> Option<usize> {
    Some(usize::from_le_bytes(read_name_bytes(address)?))
}

fn decode_target_utf16(bytes: &[u8]) -> String {
    let mut text = [0u16; 64];
    for (out, pair) in text.iter_mut().zip(bytes.chunks_exact(2)) {
        *out = u16::from_le_bytes([pair[0], pair[1]]);
    }
    let end = text.iter().position(|&ch| ch == 0).unwrap_or(text.len());
    String::from_utf16_lossy(&text[..end])
}

fn read_target_utf16(address: usize) -> Option<String> {
    if !is_valid_user_ptr::<u16>(address) {
        return None;
    }
    if let Some(bytes) = read_name_bytes::<128>(address) {
        return Some(decode_target_utf16(&bytes));
    }

    // A short valid string can end just before a guard or unmapped page.
    let mut bytes = [0u8; 128];
    for (i, pair) in bytes.chunks_exact_mut(2).enumerate() {
        let raw = read_name_bytes::<2>(address + i * 2)?;
        if raw == [0, 0] {
            return Some(decode_target_utf16(&bytes[..i * 2]));
        }
        pair.copy_from_slice(&raw);
    }
    Some(decode_target_utf16(&bytes))
}

fn read_menu_string(address: usize) -> Option<String> {
    let static_ptr = read_name_ptr(address + offset_of!(MenuString, static_string))?;
    if let Some(name) = read_target_utf16(static_ptr).and_then(sanitize_fmg_name) {
        return Some(name);
    }

    // DLString's MSVC 2015 storage is allocator (8), SSO buffer (16), size (8), capacity (8).
    let storage = read_name_bytes::<40>(address + offset_of!(MenuString, allocated_string))?;
    let size = usize::from_le_bytes(storage[24..32].try_into().ok()?);
    let capacity = usize::from_le_bytes(storage[32..40].try_into().ok()?);
    if size == 0 || size > 64 || size > capacity {
        return None;
    }
    let name = if capacity < 8 {
        decode_target_utf16(&storage[8..8 + size * 2])
    } else {
        let data = usize::from_le_bytes(storage[8..16].try_into().ok()?);
        read_target_utf16(data)?
    };
    sanitize_fmg_name(name)
}

/// Elden Ring 1.16 NpcName categories in the native lookup order.
const NPC_NAME_FMG_CATEGORIES: [usize; 4] = [0x77, 0x12, 0x148, 0x1ac];
const NAME_CACHE_CAPACITY: usize = 512;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
struct TargetNameKey {
    param: i32,
    model: i32,
}

enum NativeName {
    Loading,
    Ready(Option<String>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum NameTier {
    T1,
    T2,
    T3,
    T4,
}

#[derive(Default)]
struct TargetNameCache {
    native: HashMap<i32, Option<String>>,
    fallback: HashMap<TargetNameKey, Option<&'static str>>,
    logged: HashMap<TargetNameKey, u8>,
    logged_tiers: u8,
}

impl TargetNameCache {
    fn cache_native(&mut self, param: i32, result: NativeName) -> Option<String> {
        let NativeName::Ready(name) = result else {
            return None;
        };
        if self.native.len() >= NAME_CACHE_CAPACITY && !self.native.contains_key(&param) {
            self.native.clear();
        }
        let cached = self.native.entry(param).or_insert_with(|| name.clone());
        if cached.is_none() && name.is_some() {
            *cached = name;
        }
        cached.clone()
    }

    fn static_name(&mut self, key: TargetNameKey) -> Option<&'static str> {
        if let Some(&name) = self.fallback.get(&key) {
            return name;
        }
        if self.fallback.len() >= NAME_CACHE_CAPACITY {
            self.fallback.clear();
        }
        let name = enemy_names::lookup_enemy_name(key.param as u32, key.model as u32);
        self.fallback.insert(key, name);
        name
    }

    fn first_hit(&mut self, key: TargetNameKey, tier: NameTier) -> bool {
        let bit = 1 << tier as u8;
        let first_tier = self.logged_tiers & bit == 0;
        self.logged_tiers |= bit;
        if self.logged.len() >= NAME_CACHE_CAPACITY && !self.logged.contains_key(&key) {
            return first_tier;
        }
        let seen = self.logged.entry(key).or_default();
        let first_hit = *seen & bit == 0;
        *seen |= bit;
        first_hit
    }
}

static TARGET_NAMES: OnceLock<Mutex<TargetNameCache>> = OnceLock::new();

fn sanitize_fmg_name(raw: String) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains("[ERROR]")
        || trimmed.eq_ignore_ascii_case("DLC dummy")
        || (trimmed.starts_with('?') && trimmed.ends_with('?'))
    {
        return None;
    }
    Some(trimmed.to_string())
}

/// Find a name in a loaded FMG, whose offset array has been patched to a live pointer.
/// Outer None signals an unreadable or incomplete resource, inner None a completed miss.
fn read_fmg_name(base: usize, msg_id: u32) -> Option<Option<String>> {
    if !is_valid_user_ptr::<u64>(base) {
        return None;
    }
    let count = u32::from_le_bytes(read_name_bytes(base + 0x0c)?);
    if count == 0 || count > 65_536 {
        return None;
    }
    let offsets = read_name_ptr(base + 0x18)?;
    if !is_valid_user_ptr::<u64>(offsets) {
        return None;
    }

    let mut lo = 0;
    let mut hi = count;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let range = read_name_bytes::<12>(base + 0x28 + mid as usize * 16)?;
        let index = u32::from_le_bytes(range[0..4].try_into().ok()?);
        let first = u32::from_le_bytes(range[4..8].try_into().ok()?);
        let last = u32::from_le_bytes(range[8..12].try_into().ok()?);
        if first > last {
            return None;
        }
        if msg_id < first {
            hi = mid;
        } else if msg_id > last {
            lo = mid + 1;
        } else {
            let index = index.checked_add(msg_id - first)? as usize;
            if index > 2_000_000 {
                return None;
            }
            let offset = read_name_ptr(offsets + index * 8)?;
            if offset == 0 {
                return Some(None);
            }
            if offset >= 0x1000_0000 {
                return None;
            }
            return Some(sanitize_fmg_name(read_target_utf16(base + offset)?));
        }
    }
    Some(None)
}

pub(crate) unsafe fn lookup_fmg_entry_raw(fmg_base: usize, msg_id: u32) -> Option<String> {
    read_fmg_name(fmg_base, msg_id).flatten()
}

fn npc_message_bank() -> Option<(usize, usize)> {
    let address = MsgRepositoryImp::instance_ptr().ok()? as usize;
    if !is_valid_user_ptr::<usize>(address) {
        return None;
    }
    let categories = read_name_ptr(address + 0x08)?;
    let counts = read_name_bytes::<8>(address + 0x10)?;
    let version_count = u32::from_le_bytes(counts[0..4].try_into().ok()?);
    let category_count = u32::from_le_bytes(counts[4..8].try_into().ok()?) as usize;
    if !(1..=64).contains(&version_count)
        || !(0x13..=4096).contains(&category_count)
        || !is_valid_user_ptr::<usize>(categories)
    {
        return None;
    }
    let version = read_name_ptr(categories)?;
    is_valid_user_ptr::<usize>(version).then_some((version, category_count))
}

fn lookup_npc_message(bank: (usize, usize), msg_id: i32) -> NativeName {
    let (version, category_count) = bank;
    let read_category = |cat| {
        read_name_ptr(version + cat * 8).and_then(|base| read_fmg_name(base, msg_id.max(0) as u32))
    };
    if msg_id <= 0 {
        return if read_category(0x12).is_some() {
            NativeName::Ready(None)
        } else {
            NativeName::Loading
        };
    }

    let mut loading = false;
    for cat in NPC_NAME_FMG_CATEGORIES {
        if cat >= category_count {
            continue;
        }
        match read_category(cat) {
            Some(Some(name)) => return NativeName::Ready(Some(name)),
            Some(_) => {}
            None => loading = true,
        }
    }
    if loading {
        NativeName::Loading
    } else {
        NativeName::Ready(None)
    }
}

fn npc_param_file() -> Option<usize> {
    let repo = SoloParamRepository::instance_ptr().ok()? as usize;
    if !is_valid_user_ptr::<SoloParamRepository>(repo) {
        return None;
    }
    let holder = repo
        + offset_of!(SoloParamRepository, solo_param_holders)
        + NpcParam::INDEX as usize * size_of::<SoloParamHolder>();
    let count = u32::from_le_bytes(read_name_bytes(holder)?);
    if !(1..=8).contains(&count) {
        return None;
    }
    // SoloParamHolder's first resource pointer follows its count and 4-byte padding.
    let cap = read_name_ptr(holder + 8)?;
    if !is_valid_user_ptr::<ParamResCap>(cap) {
        return None;
    }
    let fd4 = read_name_ptr(cap + offset_of!(ParamResCap, param_res_cap))?;
    if !is_valid_user_ptr::<FD4ParamResCap>(fd4) {
        return None;
    }
    let file = read_name_ptr(fd4 + offset_of!(FD4ParamResCap, data))?;
    is_valid_user_ptr::<ParamFile>(file).then_some(file)
}

/// Read the same nameId field as NPC_PARAM_ST::name_id, using bounded copies.
/// ParamFile's live ID index follows the parameter type name at the next 16-byte boundary.
fn read_npc_name_id(file: usize, param: u32) -> Option<i32> {
    let header = read_name_bytes::<0x30>(file)?;
    let count = u16::from_le_bytes(header[0x0a..0x0c].try_into().ok()?) as usize;
    let format = header[0x2d];
    if count == 0 || header[0x2c] != 0 || format & 0x04 == 0 {
        return None;
    }
    let name_end = u32::from_le_bytes(read_name_bytes(file.checked_sub(0x10)?)?) as usize;
    let descriptors_end = 0x40 + count * 24;
    if !(descriptors_end..0x1000_0000).contains(&name_end) {
        return None;
    }
    let table = file + name_end.next_multiple_of(16);
    let mut lo = 0;
    let mut hi = count;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        let entry = read_name_bytes::<8>(table + mid * 8)?;
        let id = u32::from_le_bytes(entry[..4].try_into().ok()?);
        if param < id {
            hi = mid;
        } else if param > id {
            lo = mid + 1;
        } else {
            let index = u32::from_le_bytes(entry[4..].try_into().ok()?) as usize;
            if index >= count {
                return None;
            }
            let descriptor = read_name_bytes::<16>(file + 0x40 + index * 24)?;
            let id = u32::from_le_bytes(descriptor[..4].try_into().ok()?);
            let row = u64::from_le_bytes(descriptor[8..].try_into().ok()?) as usize;
            if id != param || !(descriptors_end..0x1000_0000).contains(&row) {
                return None;
            }
            return Some(i32::from_le_bytes(read_name_bytes(file + row + 0x0c)?));
        }
    }
    Some(0)
}

fn read_native_npc_name(param: i32) -> NativeName {
    let Some(name_id) = npc_param_file().and_then(|file| read_npc_name_id(file, param as u32))
    else {
        return NativeName::Loading;
    };
    npc_message_bank().map_or(NativeName::Loading, |bank| {
        lookup_npc_message(bank, name_id)
    })
}

fn read_player_target_name(chr: &ChrIns) -> Option<String> {
    let address = chr as *const ChrIns as usize;
    if !is_valid_user_ptr::<PlayerIns>(address)
        || read_name_ptr(address)? != <PlayerIns as Subclass<ChrIns>>::vmt_va() as usize
    {
        return None;
    }
    let data = read_name_ptr(address + offset_of!(PlayerIns, player_game_data))?;
    if !is_valid_user_ptr::<PlayerGameData>(data) {
        return None;
    }
    let bytes = read_name_bytes::<34>(data + offset_of!(PlayerGameData, character_name))?;
    let name = decode_target_utf16(&bytes);
    let trimmed = name.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn fe_slot_handle(slot: &[u8], offset: usize) -> Option<FieldInsHandle> {
    let bytes = slot.get(offset..offset + 8)?;
    Some(FieldInsHandle {
        selector: FieldInsSelector(u32::from_le_bytes(bytes[0..4].try_into().ok()?)),
        block_id: BlockId(i32::from_le_bytes(bytes[4..8].try_into().ok()?)),
    })
}

fn find_fe_tag(slots: &[u8], address: usize, handle: FieldInsHandle) -> (Option<String>, bool) {
    let mut found = false;
    for (index, slot) in slots.chunks_exact(size_of::<TagHudData>()).enumerate() {
        if fe_slot_handle(slot, offset_of!(TagHudData, field_ins_handle)) == Some(handle) {
            found = true;
            let slot_address = address + index * size_of::<TagHudData>();
            if let Some(name) = read_menu_string(slot_address + offset_of!(TagHudData, chr_name)) {
                return (Some(name), true);
            }
        }
    }
    (None, found)
}

/// The live boss slots retain priority over popup tags and can change names per phase.
fn try_read_fe_target_name(handle: FieldInsHandle) -> (Option<String>, bool) {
    let Ok(fe) = CSFeManImp::instance_ptr() else {
        return (None, false);
    };
    let fe = fe as usize;
    if !is_valid_user_ptr::<CSFeManImp>(fe) || handle.is_empty() {
        return (None, false);
    }

    let boss_slots = fe + offset_of!(CSFeManImp, boss_health_displays);
    let mut is_boss = false;
    if let Some(bytes) = read_name_bytes::<{ size_of::<[BossHealthDisplayEntry; 3]>() }>(boss_slots)
    {
        for slot in bytes.chunks_exact(size_of::<BossHealthDisplayEntry>()) {
            if fe_slot_handle(slot, offset_of!(BossHealthDisplayEntry, field_ins_handle))
                != Some(handle)
            {
                continue;
            }
            is_boss = true;
            let offset = offset_of!(BossHealthDisplayEntry, fmg_id);
            let fmg_id = i32::from_le_bytes(slot[offset..offset + 4].try_into().unwrap());
            if fmg_id > 0 {
                if let Some(bank) = npc_message_bank() {
                    if let NativeName::Ready(Some(name)) = lookup_npc_message(bank, fmg_id) {
                        return (Some(name), true);
                    }
                }
            }
        }
    }

    let frontend = fe + offset_of!(CSFeManImp, frontend_values);
    let boss_tags = frontend + offset_of!(FrontEndViewValues, boss_list_tag_data);
    if let Some(bytes) = read_name_bytes::<{ size_of::<[TagHudData; 3]>() }>(boss_tags) {
        let (name, found) = find_fe_tag(&bytes, boss_tags, handle);
        is_boss |= found;
        if name.is_some() {
            return (name, is_boss);
        }
    }
    let enemy_tags = frontend + offset_of!(FrontEndViewValues, enemy_chr_tag_data);
    let name = read_name_bytes::<{ size_of::<[TagHudData; 8]>() }>(enemy_tags)
        .and_then(|bytes| find_fe_tag(&bytes, enemy_tags, handle).0);
    (name, is_boss)
}

/// Final label for targets without a native or static name.
pub fn format_fallback_target_name(npc_id: i32, is_boss: bool) -> String {
    if npc_id <= 0 {
        return "锁定目标".to_string();
    }
    let label = if is_boss { "强敌" } else { "敌对目标" };
    format!("{label} c{npc_id:04}")
}

fn choose_target_name(
    tier1: Option<String>,
    tier2: impl FnOnce() -> Option<String>,
    tier3: impl FnOnce() -> Option<&'static str>,
    tier4: impl FnOnce() -> String,
) -> (NameTier, String) {
    if let Some(name) = tier1 {
        (NameTier::T1, name)
    } else if let Some(name) = tier2() {
        (NameTier::T2, name)
    } else if let Some(name) = tier3() {
        (NameTier::T3, name.to_owned())
    } else {
        (NameTier::T4, tier4())
    }
}

unsafe fn resolve_target_name(
    handle: FieldInsHandle,
    key: TargetNameKey,
    chr: Option<&ChrIns>,
) -> (String, bool) {
    let cache = TARGET_NAMES.get_or_init(|| Mutex::new(TargetNameCache::default()));
    let (tier1, is_boss) = catch_unwind(AssertUnwindSafe(|| {
        if crate::combat::dummy::is_active_dummy_handle(TargetHandleKey::from_handle(handle)) {
            let name = if key.model == crate::combat::dummy::FFXIV_ORIENTAL_DUMMY_NPC_ID {
                "东方木人"
            } else {
                "训练木桩"
            };
            (Some(name.to_owned()), false)
        } else {
            try_read_fe_target_name(handle)
        }
    }))
    .unwrap_or((None, false));

    let (tier, name) = choose_target_name(
        tier1,
        || {
            if key.model == 0 {
                let player_name = catch_unwind(AssertUnwindSafe(|| {
                    let chr = match chr {
                        Some(chr) => chr,
                        None => {
                            let world = WorldChrMan::instance_ptr().ok()?;
                            let raw = safe_resolve_chr_ins_raw(world, handle)?;
                            &*raw
                        }
                    };
                    read_player_target_name(chr)
                }))
                .ok()
                .flatten();
                if player_name.is_some() {
                    return player_name;
                }
            }
            if key.param <= 0 {
                return None;
            }
            if let Some(cached) = cache.lock().native.get(&key.param).cloned() {
                return cached;
            }
            let result = catch_unwind(AssertUnwindSafe(|| read_native_npc_name(key.param)))
                .unwrap_or(NativeName::Loading);
            cache.lock().cache_native(key.param, result)
        },
        || cache.lock().static_name(key),
        || format_fallback_target_name(key.model, is_boss),
    );

    if cache.lock().first_hit(key, tier) {
        logging::log_info(&format!(
            "[TargetName] tier={tier:?} param={} chr=c{:04} -> {name}",
            key.param,
            key.model.max(0)
        ));
    }
    (name, is_boss)
}

/// Resolve a live character name using the same chain as the active target snapshot.
pub unsafe fn resolve_chr_display_name(
    handle: FieldInsHandle,
    npc_id: i32,
    npc_param_id: i32,
) -> String {
    let key = TargetNameKey {
        param: npc_param_id,
        model: npc_id,
    };
    resolve_target_name(handle, key, None).0
}

/// Pure FFXIV-style combat-engagement classifier for an active target:
/// returns `false` (yellow target ring & overhead arrow) while the target is unengaged out of combat,
/// and flips to `true` (crimson-red) the instant combat begins (boss fight active, enemy AI aggroed /
/// locked onto player, target damaged or struck, or target has struck the player).
#[inline]
pub const fn compute_target_in_combat(
    is_boss: bool,
    target_ai_locked_on: bool,
    target_has_last_hit_by: bool,
    hp: i32,
    max_hp: i32,
    player_last_hit_by_target: bool,
) -> bool {
    is_boss
        || target_ai_locked_on
        || target_has_last_hit_by
        || (max_hp > 0 && hp > 0 && hp < max_hp)
        || player_last_hit_by_target
}

/// Build a verified `LockedTargetSnapshot` for one specific handle (`HardLock` or `SoftSelect`).
/// Strictly enforces `world_scan::passes_target_safety_filter` for soft targets (and blocks
/// friendly/neutral/ghost/mount entities even on hard lock).
unsafe fn read_live_target<'a>(
    world: &'a WorldChrMan,
    player_handle: TargetHandleKey,
    mount_handle: TargetHandleKey,
    player_pos: Vec3,
    key: TargetHandleKey,
    source: TargetSource,
) -> Option<(&'a ChrIns, &'a CSChrPhysicsModule, ScannedTarget, i32)> {
    if !key.is_valid() {
        return None;
    }
    let handle = key.to_handle();
    let target = safe_resolve_chr_ins(world, handle)?;
    let modules = safe_owned_ref(ptr::addr_of!(target.modules))?;
    let data = safe_owned_ref(ptr::addr_of!(modules.data))?;
    let physics = safe_owned_ref(ptr::addr_of!(modules.physics))?;

    let p = physics.position;
    if !(p.0.is_finite() && p.1.is_finite() && p.2.is_finite()) {
        return None;
    }
    let world_pos = Vec3::new(p.0, p.1, p.2);
    let distance = world_pos.distance(player_pos);

    let perfect_invincibility = safe_owned_ref(ptr::addr_of!(modules.action_flag))
        .map(|af| {
            let f = af.action_modifiers_flags;
            f.perfect_invincibility()
                || f.invincible_during_throw_attacker()
                || f.invincible_excluding_throw_attacks_defender()
        })
        .unwrap_or(false);

    let throw_invincible = safe_owned_ref(ptr::addr_of!(modules.throw))
        .and_then(|tm| safe_owned_ref(ptr::addr_of!(tm.throw_node)))
        .map(|tn| {
            matches!(
                tn.throw_state,
                ThrowNodeState::InThrowAttacker
                    | ThrowNodeState::InThrowTarget
                    | ThrowNodeState::DeathAttacker
                    | ThrowNodeState::DeathTarget
            )
        })
        .unwrap_or(false);

    let is_hard = source == TargetSource::HardLock;
    let safety = TargetSafetyInput {
        handle: key,
        player_handle,
        mount_handle,
        npc_id: target.npc_id,
        team_type: target.team_type,
        chr_type: target.chr_type,
        is_active: target.chr_flags1c8.is_active(),
        hp: data.hp,
        death_flag: target.chr_flags1c5.death_flag(),
        is_invincible: target.chr_flags1c5.is_invincible(),
        perfect_invincibility,
        throw_invincible,
        disabled_hit: target.debug_flags.disabled_hit(),
        character_disabled: target.debug_flags.character_disabled(),
        is_locked_on_target: is_hard,
    };

    if is_hard {
        // Hard-locked target: still strictly refuse player/mount/friendly/neutral/ghost entities,
        // while allowing brief 0-HP display before native Elden Ring lock releases on kill.
        let mut relaxed = safety;
        relaxed.hp = relaxed.hp.max(1);
        relaxed.death_flag = false;
        relaxed.is_invincible = false;
        relaxed.perfect_invincibility = false;
        relaxed.throw_invincible = false;
        if !passes_target_safety_filter(&relaxed) {
            return None;
        }
    } else {
        // Soft-selected target: enforce full 5-point safety filter + distance bound.
        if distance > MAX_SOFT_TARGET_DIST_M || !passes_target_safety_filter(&safety) {
            return None;
        }
    }

    let raw_h = if physics.chr_hit_height.is_finite() && physics.chr_hit_height > 0.2 {
        physics.chr_hit_height
    } else if physics.hit_height.is_finite() && physics.hit_height > 0.2 {
        physics.hit_height
    } else {
        1.8
    };
    let raw_r = if physics.chr_hit_radius.is_finite() && physics.chr_hit_radius > 0.1 {
        physics.chr_hit_radius
    } else if physics.hit_radius.is_finite() && physics.hit_radius > 0.1 {
        physics.hit_radius
    } else {
        0.45
    };
    let capsule_height = raw_h.clamp(0.4, 15.0);
    let capsule_radius = raw_r.clamp(0.2, 8.0);

    let capsule = ScannedTarget {
        handle: key,
        pos: world_pos,
        radius: capsule_radius,
        height: capsule_height,
        hp: data.hp,
        is_locked: true,
    };
    Some((target, physics, capsule, data.max_hp))
}

/// Read the current capsule for the identity captured by an MMO cast.
/// Called at the simulation barrier without consulting mutable UI selection.
pub(crate) unsafe fn resolve_mmo_cast_target(
    world: &WorldChrMan,
    player_handle: TargetHandleKey,
    mount_handle: TargetHandleKey,
    player_pos: Vec3,
    key: TargetHandleKey,
) -> Option<ScannedTarget> {
    read_live_target(world, player_handle, mount_handle, player_pos, key, TargetSource::SoftSelect)
        .map(|(_, _, capsule, _)| capsule)
}

unsafe fn resolve_single_target_snapshot(
    world: &WorldChrMan,
    player_handle: TargetHandleKey,
    player_last_hit_by: TargetHandleKey,
    mount_handle: TargetHandleKey,
    player_pos: Vec3,
    lock_reticle_world: Vec3,
    key: TargetHandleKey,
    source: TargetSource,
) -> Option<LockedTargetSnapshot> {
    let (target, physics, capsule, max_hp) =
        read_live_target(world, player_handle, mount_handle, player_pos, key, source)?;
    let world_pos = capsule.pos;
    let distance = world_pos.distance(player_pos);
    let capsule_height = capsule.height;
    let capsule_radius = capsule.radius;
    let is_hard = source == TargetSource::HardLock;
    let handle = key.to_handle();
    let q = physics.orientation;
    let forward = forward_from_orientation_xyzw(q.0, q.1, q.2, q.3).unwrap_or(Vec3::NEG_Z);

    // Prefer Elden Ring's exact lock-on reticle world point ONLY when hard-locked & sane, else torso center.
    let max_lock_off = (capsule_height + capsule_radius + 3.0).max(5.0);
    let center_pos = if is_hard
        && lock_reticle_world.is_finite()
        && lock_reticle_world.length_squared() > 1e-4
        && lock_reticle_world.distance(world_pos) <= max_lock_off
    {
        lock_reticle_world
    } else {
        world_pos + Vec3::Y * (capsule_height * 0.55).clamp(0.6, 3.5)
    };

    let (display_name, is_boss) = resolve_target_name(
        handle,
        TargetNameKey {
            param: target.npc_param_id,
            model: target.npc_id,
        },
        Some(target),
    );

    let hp = capsule.hp.max(0);
    let max_hp = max_hp.max(1);
    let is_alive = hp > 0 && !target.chr_flags1c5.death_flag();
    let in_combat = compute_target_in_combat(
        is_boss,
        target.is_locked_on,
        !target.last_hit_by.is_empty(),
        hp,
        max_hp,
        player_last_hit_by == key,
    );
    let ring_radius = compute_target_ring_radius(capsule_radius, capsule_height, is_boss);
    let positional = compute_target_positional(world_pos, forward, player_pos);

    Some(LockedTargetSnapshot {
        locked_on: true,
        source,
        handle: key,
        hp,
        max_hp,
        world_pos,
        center_pos,
        forward,
        ring_radius,
        positional,
        capsule_height,
        capsule_radius,
        distance,
        npc_id: target.npc_id,
        npc_param_id: target.npc_param_id,
        team_type: target.team_type,
        is_alive,
        is_boss,
        in_combat,
        display_name,
        higanbana_remaining: 0.0,
    })
}

/// Unified per-frame active target resolver combining Elden Ring native lock-on (`HardLock`)
/// and MMO click/`Tab` soft selection (`SoftSelect`).
pub fn resolve_active_target_snapshot(
    player_pos: Vec3,
    mount_handle: TargetHandleKey,
    selection: &mut TargetSelectionState,
) -> LockedTargetSnapshot {
    unsafe {
        let Ok(world) = WorldChrMan::instance() else {
            selection.clear();
            return LockedTargetSnapshot::default();
        };
        let Some(player) = safe_opt_owned_ref(ptr::addr_of!(world.main_player)) else {
            selection.clear();
            return LockedTargetSnapshot::default();
        };
        let player_handle = TargetHandleKey::from_handle(player.chr_ins.field_ins_handle);
        let player_last_hit_by = TargetHandleKey::from_handle(player.chr_ins.last_hit_by);

        let live_hard_lock =
            if player.chr_ins.is_locked_on && !player.locked_on_enemy.is_empty() {
                TargetHandleKey::from_handle(player.locked_on_enemy)
            } else {
                TargetHandleKey::EMPTY
            };
        selection.sync_native_hard_lock(live_hard_lock);

        let lp = player.chr_ins.lock_on_target_position;
        let lock_reticle = Vec3::new(lp.0, lp.1, lp.2);

        let (desired_key, desired_src) = selection.desired_target(live_hard_lock);
        if desired_key.is_valid() {
            if let Some(snap) = resolve_single_target_snapshot(
                world,
                player_handle,
                player_last_hit_by,
                mount_handle,
                player_pos,
                lock_reticle,
                desired_key,
                desired_src,
            ) {
                return snap;
            }
            if desired_src == TargetSource::SoftSelect {
                selection.invalidate_soft_target();
                // If native hard lock is still active, fall back cleanly to it.
                if live_hard_lock.is_valid() {
                    if let Some(snap) = resolve_single_target_snapshot(
                        world,
                        player_handle,
                        player_last_hit_by,
                        mount_handle,
                        player_pos,
                        lock_reticle,
                        live_hard_lock,
                        TargetSource::HardLock,
                    ) {
                        return snap;
                    }
                }
            }
        }
    }

    LockedTargetSnapshot::default()
}

/// Safely read the current native locked-on enemy snapshot (compatibility wrapper).
pub fn read_locked_target_snapshot(player_pos: Vec3) -> LockedTargetSnapshot {
    let mut temp = TargetSelectionState::new();
    resolve_active_target_snapshot(player_pos, TargetHandleKey::EMPTY, &mut temp)
}

/// Safely resolve a dotted target handle in `WorldChrMan` to check if it is still loaded & alive.
pub fn resolve_live_dot_target(key: TargetHandleKey) -> Option<Vec3> {
    if !key.is_valid() {
        return None;
    }
    unsafe {
        let world = WorldChrMan::instance().ok()?;
        let chr = safe_resolve_chr_ins(world, key.to_handle())?;
        if chr.chr_flags1c5.death_flag() || !chr.chr_flags1c8.is_active() {
            return None;
        }
        let modules = safe_owned_ref(ptr::addr_of!(chr.modules))?;
        let data = safe_owned_ref(ptr::addr_of!(modules.data))?;
        if data.hp <= 0 {
            return None;
        }
        let physics = safe_owned_ref(ptr::addr_of!(modules.physics))?;
        let p = physics.position;
        if !(p.0.is_finite() && p.1.is_finite() && p.2.is_finite()) {
            return None;
        }
        let h = if physics.chr_hit_height.is_finite() && physics.chr_hit_height > 0.2 {
            physics.chr_hit_height.clamp(0.4, 15.0)
        } else {
            1.8
        };
        Some(Vec3::new(p.0, p.1 + (h * 0.55).clamp(0.5, 2.5), p.2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_handle(index: u32) -> TargetHandleKey {
        TargetHandleKey {
            selector_raw: 0x1010_0000 | index,
            block_id_raw: 100,
        }
    }

    #[test]
    fn target_name_tiers_are_lazy_and_live_names_win_each_time() {
        for phase in ["“米凯拉的锋刃”玛莲妮亚", "“腐败女神”玛莲妮亚"] {
            assert_eq!(
                choose_target_name(
                    Some(phase.to_owned()),
                    || unreachable!(),
                    || unreachable!(),
                    || unreachable!()
                ),
                (NameTier::T1, phase.to_owned())
            );
        }
        assert_eq!(
            choose_target_name(
                None,
                || Some("亚基尔".into()),
                || unreachable!(),
                || unreachable!()
            ),
            (NameTier::T2, "亚基尔".into())
        );
        assert_eq!(
            choose_target_name(
                None,
                || None,
                || enemy_names::lookup_enemy_name(32_510_010, 3251),
                || unreachable!()
            ),
            (NameTier::T3, "大树守卫".into())
        );
        assert_eq!(
            choose_target_name(
                None,
                || None,
                || None,
                || format_fallback_target_name(9999, true)
            ),
            (NameTier::T4, "强敌 c9999".into())
        );
    }

    #[test]
    fn loading_native_repositories_do_not_create_a_negative_entry() {
        let mut cache = TargetNameCache::default();
        let key = TargetNameKey {
            param: 45_000_010,
            model: 4500,
        };
        assert_eq!(cache.cache_native(key.param, NativeName::Loading), None);
        assert!(!cache.native.contains_key(&key.param));
        assert_eq!(cache.static_name(key), Some("“飞龙”亚基尔"));
        assert_eq!(
            cache
                .cache_native(key.param, NativeName::Ready(Some("亚基尔".into())))
                .as_deref(),
            Some("亚基尔")
        );
        assert_eq!(cache.native[&key.param].as_deref(), Some("亚基尔"));
        assert_eq!(cache.cache_native(23, NativeName::Ready(None)), None);
        assert_eq!(cache.native.get(&23), Some(&None));
    }

    #[test]
    fn native_param_name_id_uses_the_live_sorted_index() {
        const FILE: usize = 0x10;
        const DESCRIPTORS: usize = FILE + 0x40;
        const ROW: usize = 0x90;
        const INDEX: usize = 0xc0;
        const ID: u32 = 20_300_000;
        let mut bytes = [0u8; 0x100];
        bytes[..4].copy_from_slice(&((INDEX - FILE) as u32).to_le_bytes());
        bytes[FILE + 0x0a..FILE + 0x0c].copy_from_slice(&1u16.to_le_bytes());
        bytes[FILE + 0x2d] = 0x85;
        bytes[DESCRIPTORS..DESCRIPTORS + 4].copy_from_slice(&ID.to_le_bytes());
        bytes[DESCRIPTORS + 8..DESCRIPTORS + 16]
            .copy_from_slice(&((ROW - FILE) as u64).to_le_bytes());
        bytes[ROW + 0x0c..ROW + 0x10].copy_from_slice(&120_000i32.to_le_bytes());
        bytes[INDEX..INDEX + 4].copy_from_slice(&ID.to_le_bytes());

        let address = bytes.as_ptr() as usize + FILE;
        assert_eq!(read_npc_name_id(address, ID), Some(120_000));
        assert_eq!(read_npc_name_id(address, ID + 1), Some(0));
        bytes[INDEX + 4] = 1;
        let changed_address = std::hint::black_box(bytes.as_ptr()) as usize + FILE;
        assert_eq!(read_npc_name_id(changed_address, ID), None);
    }

    #[test]
    fn fallback_cache_keys_include_the_model_and_stay_bounded() {
        let mut cache = TargetNameCache::default();
        let tree = TargetNameKey {
            param: 99_999_999,
            model: 3251,
        };
        let wolf = TargetNameKey {
            model: 4070,
            ..tree
        };
        let unknown = TargetNameKey {
            model: 9999,
            ..tree
        };
        assert_eq!(cache.static_name(tree), Some("大树守卫"));
        assert_eq!(cache.static_name(wolf), Some("狼"));
        assert_eq!(cache.static_name(unknown), None);
        assert_eq!(cache.fallback.get(&unknown), Some(&None));
        assert_eq!(cache.static_name(tree), Some("大树守卫"));
        for param in 1..=NAME_CACHE_CAPACITY as i32 {
            assert_eq!(cache.static_name(TargetNameKey { param, ..unknown }), None);
            assert!(cache.fallback.len() <= NAME_CACHE_CAPACITY);
        }
        assert_eq!(format_fallback_target_name(9999, false), "敌对目标 c9999");
        assert_eq!(format_fallback_target_name(0, true), "锁定目标");
        assert!(cache.first_hit(tree, NameTier::T3));
        assert!(!cache.first_hit(tree, NameTier::T3));
        assert!(cache.first_hit(tree, NameTier::T1));
    }

    #[test]
    fn target_handle_key_roundtrips_and_validates_empty() {
        assert!(!TargetHandleKey::EMPTY.is_valid());
        assert!(!TargetHandleKey::default().is_valid());

        let sel = FieldInsSelector::from_parts(eldenring::cs::FieldInsType::Chr, 12, 345);
        let raw_h = FieldInsHandle {
            selector: sel,
            block_id: BlockId(0x10203040),
        };
        let key = TargetHandleKey::from_handle(raw_h);
        assert!(key.is_valid());
        assert_eq!(key.container(), 12);
        assert_eq!(key.index(), 345);
        assert_eq!(key.to_handle(), raw_h);
    }

    #[test]
    fn locked_target_snapshot_hp_math_and_fallback_names_work() {
        let mut s = LockedTargetSnapshot {
            locked_on: true,
            source: TargetSource::HardLock,
            handle: mk_handle(1),
            hp: 450,
            max_hp: 1000,
            ..Default::default()
        };
        assert!(s.has_active_target());
        assert!(s.is_hard_locked());
        assert!(!s.is_soft_selected());
        assert!((s.hp_fraction() - 0.45).abs() < 1e-5);
        assert!((s.hp_percent() - 45.0).abs() < 1e-4);

        s.hp = -50;
        assert_eq!(s.hp_fraction(), 0.0);
        s.max_hp = 0;
        assert_eq!(s.hp_fraction(), 0.0);

        assert_eq!(format_fallback_target_name(4310, false), "敌对目标 c4310");
        assert_eq!(format_fallback_target_name(2100, true), "强敌 c2100");
        assert_eq!(format_fallback_target_name(0, false), "锁定目标");
    }

    #[test]
    fn positional_quadrants_and_45_135_boundaries_match_ffxiv_standard() {
        // Target at origin facing -Z (ER default forward):
        // Front = -Z (0°), FlankRight = +X (+90°), FlankLeft = -X (-90°), Rear = +Z (±180°).
        let t_pos = Vec3::ZERO;
        let t_fwd = Vec3::NEG_Z;

        // Cardinal directions
        assert_eq!(
            compute_target_positional(t_pos, t_fwd, Vec3::new(0.0, 0.0, -3.0)),
            TargetPositional::Front
        );
        assert_eq!(
            compute_target_positional(t_pos, t_fwd, Vec3::new(3.0, 0.0, 0.0)),
            TargetPositional::FlankRight
        );
        assert_eq!(
            compute_target_positional(t_pos, t_fwd, Vec3::new(-3.0, 0.0, 0.0)),
            TargetPositional::FlankLeft
        );
        assert_eq!(
            compute_target_positional(t_pos, t_fwd, Vec3::new(0.0, 0.0, 3.0)),
            TargetPositional::Rear
        );

        // Exact 44° vs 46° boundaries (Front vs Flank)
        let deg = |d: f32| {
            let r = d.to_radians();
            // angle measured from -Z toward +X (right)
            Vec3::new(r.sin() * 4.0, 0.5, -r.cos() * 4.0)
        };
        assert_eq!(compute_target_positional(t_pos, t_fwd, deg(44.0)), TargetPositional::Front);
        assert_eq!(compute_target_positional(t_pos, t_fwd, deg(-44.0)), TargetPositional::Front);
        assert_eq!(compute_target_positional(t_pos, t_fwd, deg(46.0)), TargetPositional::FlankRight);
        assert_eq!(compute_target_positional(t_pos, t_fwd, deg(-46.0)), TargetPositional::FlankLeft);

        // Exact 134° vs 136° boundaries (Flank vs Rear)
        assert_eq!(compute_target_positional(t_pos, t_fwd, deg(134.0)), TargetPositional::FlankRight);
        assert_eq!(compute_target_positional(t_pos, t_fwd, deg(-134.0)), TargetPositional::FlankLeft);
        assert_eq!(compute_target_positional(t_pos, t_fwd, deg(136.0)), TargetPositional::Rear);
        assert_eq!(compute_target_positional(t_pos, t_fwd, deg(-136.0)), TargetPositional::Rear);

        // Rotated target facing +X (right = +Z, left = -Z, rear = -X)
        let fwd_x = Vec3::X;
        assert_eq!(
            compute_target_positional(t_pos, fwd_x, Vec3::new(2.0, 0.0, 0.0)),
            TargetPositional::Front
        );
        assert_eq!(
            compute_target_positional(t_pos, fwd_x, Vec3::new(0.0, 0.0, 2.0)),
            TargetPositional::FlankRight
        );
        assert_eq!(
            compute_target_positional(t_pos, fwd_x, Vec3::new(0.0, 0.0, -2.0)),
            TargetPositional::FlankLeft
        );
        assert_eq!(
            compute_target_positional(t_pos, fwd_x, Vec3::new(-2.0, 0.0, 0.0)),
            TargetPositional::Rear
        );

        // Zero/invalid forward -> Unknown
        assert_eq!(
            compute_target_positional(t_pos, Vec3::ZERO, Vec3::new(1.0, 0.0, 0.0)),
            TargetPositional::Unknown
        );
    }

    #[test]
    fn adaptive_target_ring_radius_scales_smoothly_from_soldier_to_large_boss() {
        let soldier = compute_target_ring_radius(0.42, 1.8, false);
        let mounted = compute_target_ring_radius(1.25, 3.2, true);
        let dragon = compute_target_ring_radius(4.5, 9.0, true);

        assert!(soldier >= 0.90 && soldier <= 1.20, "soldier={soldier}");
        assert!(mounted >= 2.10 && mounted <= 2.80, "mounted={mounted}");
        assert!(dragon >= 6.50 && dragon <= 7.50, "dragon={dragon}");
        assert!(soldier < mounted && mounted < dragon);
    }

    #[test]
    fn selection_state_unifies_hard_lock_and_soft_select_with_auto_sync() {
        let a = mk_handle(1);
        let b = mk_handle(2);
        let c = mk_handle(3);
        let mut st = TargetSelectionState::new();

        // 1. Soft select B while unlocked
        st.sync_native_hard_lock(TargetHandleKey::EMPTY);
        st.set_soft_target(b);
        assert_eq!(st.desired_target(TargetHandleKey::EMPTY), (b, TargetSource::SoftSelect));

        // 2. Native hard-lock on A automatically takes over and syncs soft selection
        st.sync_native_hard_lock(a);
        assert_eq!(st.desired_target(a), (a, TargetSource::HardLock));
        assert_eq!(st.soft_handle(), a);

        // 3. Explicit Tab/click onto C while hard-locked on A overrides to SoftSelect(C)
        st.set_soft_target(c);
        assert_eq!(st.desired_target(a), (c, TargetSource::SoftSelect));

        // 4. Native hard-lock switches to B -> automatically overrides soft selection to HardLock(B)
        st.sync_native_hard_lock(b);
        assert_eq!(st.desired_target(b), (b, TargetSource::HardLock));

        // 5. Native hard-lock unlocks -> cleanly clears target
        st.sync_native_hard_lock(TargetHandleKey::EMPTY);
        assert_eq!(
            st.desired_target(TargetHandleKey::EMPTY),
            (TargetHandleKey::EMPTY, TargetSource::None)
        );

        // 6. Soft select C then click empty ground -> clears cleanly
        st.set_soft_target(c);
        assert_eq!(st.desired_target(TargetHandleKey::EMPTY), (c, TargetSource::SoftSelect));
        st.set_soft_target(TargetHandleKey::EMPTY);
        assert_eq!(
            st.desired_target(TargetHandleKey::EMPTY),
            (TargetHandleKey::EMPTY, TargetSource::None)
        );
    }

    #[test]
    fn target_in_combat_is_yellow_out_of_combat_and_crimson_once_engaged() {
        // Unengaged full-HP mob -> out of combat (false -> yellow target ring & overhead arrow)
        assert!(!compute_target_in_combat(false, false, false, 100, 100, false));
        // Enemy AI aggroed / locked onto player -> in combat (red)
        assert!(compute_target_in_combat(false, true, false, 100, 100, false));
        // Target struck by player -> in combat (red)
        assert!(compute_target_in_combat(false, false, true, 100, 100, false));
        // Target damaged (HP < MaxHP) -> in combat (red)
        assert!(compute_target_in_combat(false, false, false, 80, 100, false));
        // Target struck the player -> in combat (red)
        assert!(compute_target_in_combat(false, false, false, 100, 100, true));
        // Active boss encounter -> in combat (red)
        assert!(compute_target_in_combat(true, false, false, 5000, 5000, false));
    }

    #[test]
    fn fmg_v2_binary_search_reads_utf16_npc_names_and_rejects_placeholders() {
        // Synthesize an exact Elden Ring 1.16 64-bit FMG v2 in-memory buffer with 2 ranges:
        // Range 0: offset_idx=0, ids 325100..=325101 -> ["大树守卫", "?NpcName?"]
        // Range 1: offset_idx=2, ids 431000..=431000 -> ["葛瑞克士兵"]
        let mut buf = vec![0u8; 512];
        // Header: +0x0c range_count = 2
        buf[0x0c..0x10].copy_from_slice(&2u32.to_le_bytes());

        // Strings placed at offsets 0x100, 0x120, 0x140
        let write_u16 = |b: &mut [u8], off: usize, s: &str| {
            let mut cur = off;
            for ch in s.encode_utf16().chain(std::iter::once(0u16)) {
                b[cur..cur + 2].copy_from_slice(&ch.to_le_bytes());
                cur += 2;
            }
        };
        write_u16(&mut buf, 0x100, "大树守卫");
        write_u16(&mut buf, 0x120, "?NpcName?");
        write_u16(&mut buf, 0x140, "葛瑞克士兵");

        // Ranges at +0x28 (16B each):
        // Range 0: offset_idx=0, first=325100, last=325101
        buf[0x28..0x2c].copy_from_slice(&0u32.to_le_bytes());
        buf[0x2c..0x30].copy_from_slice(&325100u32.to_le_bytes());
        buf[0x30..0x34].copy_from_slice(&325101u32.to_le_bytes());
        // Range 1: offset_idx=2, first=431000, last=431000
        buf[0x38..0x3c].copy_from_slice(&2u32.to_le_bytes());
        buf[0x3c..0x40].copy_from_slice(&431000u32.to_le_bytes());
        buf[0x40..0x44].copy_from_slice(&431000u32.to_le_bytes());

        // String offsets table (3 entries of u64 relative to fmg_base), patched pointer stored at +0x18
        let offsets: [u64; 3] = [0x100, 0x120, 0x140];
        let offsets_ptr = offsets.as_ptr() as usize;
        buf[0x18..0x20].copy_from_slice(&(offsets_ptr as u64).to_le_bytes());

        let base = buf.as_ptr() as usize;
        unsafe {
            assert_eq!(
                lookup_fmg_entry_raw(base, 325100).as_deref(),
                Some("大树守卫")
            );
            assert_eq!(lookup_fmg_entry_raw(base, 325101), None); // placeholder filtered
            assert_eq!(
                lookup_fmg_entry_raw(base, 431000).as_deref(),
                Some("葛瑞克士兵")
            );
            assert_eq!(lookup_fmg_entry_raw(base, 100), None);
            assert_eq!(lookup_fmg_entry_raw(base, 999999), None);
        }
        let mut categories = [0usize; 0x13];
        let unloaded = (categories.as_ptr() as usize, categories.len());
        assert!(matches!(
            lookup_npc_message(unloaded, 0),
            NativeName::Loading
        ));
        categories[0x12] = base;
        let loaded = (categories.as_ptr() as usize, categories.len());
        assert!(matches!(
            lookup_npc_message(loaded, 0),
            NativeName::Ready(None)
        ));
        assert!(
            matches!(lookup_npc_message(loaded, 325100), NativeName::Ready(Some(name)) if name == "大树守卫")
        );
        assert_eq!(sanitize_fmg_name("DLC dummy".into()), None);
    }
}
