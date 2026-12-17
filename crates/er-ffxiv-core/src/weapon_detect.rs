//! W04b Gate a: Zero-MinHook read-only main-hand weapon hot-detection probe.
//!
//! Reads the local player's active main-hand weapon from `GameDataMan::main_player_game_data`
//! (`equipment.chr_asm`) and resolves `EquipParamWeapon.wepType` via `SoloParamRepository`
//! (with full per-hop pointer validation, `catch_unwind`, upgrade/infusion ID normalization,
//! and a multi-frame debounce state machine immune to loading/teleport glitches).
//!
//! **W04b Boundary**: Strictly read-only telemetry preview for `F10` and `M5` design validation.
//! Never toggles, hides, or switches active Samurai HUD/skills in `W04b`.

use std::mem::align_of;
use std::panic::{self, AssertUnwindSafe};
use std::ptr;

use eldenring::cs::{
    ChrAsmArmStyle, ChrAsmHand, ChrAsmSlot, EquipParamWeapon, GameDataMan, SoloParam,
    SoloParamRepository, WorldChrMan,
};
use eldenring::fd4::ParamFile;
use fromsoftware_shared::{FromStatic, OwnedPtr};

use crate::game_state::GameSnapshot;

/// Bare fists / unarmed weapon param ID in Elden Ring 1.16 (`wepType = 35` Fist in param table).
pub const UNARMED_WEAPON_PARAM_ID: i32 = 110_000;

/// Verified Elden Ring 1.16 `EquipParamWeapon.wepType` constants (Smithbox ER `WEP_TYPE.json`).
pub const WEP_TYPE_NONE: u16 = 0;
pub const WEP_TYPE_DAGGER: u16 = 1;
pub const WEP_TYPE_STRAIGHT_SWORD: u16 = 3;
pub const WEP_TYPE_GREATSWORD: u16 = 5;
pub const WEP_TYPE_COLOSSAL_SWORD: u16 = 7;
pub const WEP_TYPE_CURVED_SWORD: u16 = 9;
pub const WEP_TYPE_CURVED_GREATSWORD: u16 = 11;
pub const WEP_TYPE_KATANA: u16 = 13;
pub const WEP_TYPE_TWINBLADE: u16 = 14;
pub const WEP_TYPE_THRUSTING_SWORD: u16 = 15;
pub const WEP_TYPE_HEAVY_THRUSTING_SWORD: u16 = 16;
pub const WEP_TYPE_AXE: u16 = 17;
pub const WEP_TYPE_GREATAXE: u16 = 19;
pub const WEP_TYPE_HAMMER: u16 = 21;
pub const WEP_TYPE_GREAT_HAMMER: u16 = 23;
pub const WEP_TYPE_FLAIL: u16 = 24;
pub const WEP_TYPE_SPEAR: u16 = 25;
pub const WEP_TYPE_HEAVY_SPEAR: u16 = 28;
pub const WEP_TYPE_HALBERD: u16 = 29;
pub const WEP_TYPE_SCYTHE: u16 = 31;
pub const WEP_TYPE_FIST: u16 = 35;
pub const WEP_TYPE_CLAW: u16 = 37;
pub const WEP_TYPE_WHIP: u16 = 39;
pub const WEP_TYPE_COLOSSAL_WEAPON: u16 = 41;
pub const WEP_TYPE_LIGHT_BOW: u16 = 50;
pub const WEP_TYPE_BOW: u16 = 51;
pub const WEP_TYPE_GREATBOW: u16 = 53;
pub const WEP_TYPE_CROSSBOW: u16 = 55;
pub const WEP_TYPE_BALLISTA: u16 = 56;
pub const WEP_TYPE_STAFF: u16 = 57;
pub const WEP_TYPE_SEAL: u16 = 61;
pub const WEP_TYPE_SMALL_SHIELD: u16 = 65;
pub const WEP_TYPE_MEDIUM_SHIELD: u16 = 67;
pub const WEP_TYPE_GREATSHIELD: u16 = 69;
pub const WEP_TYPE_TORCH: u8 = 87;
pub const WEP_TYPE_GREAT_KATANA: u16 = 94;

/// Consecutive identical samples required before committing a weapon/job change (~66ms @ 60 FPS).
pub const DEFAULT_DEBOUNCE_FRAMES: u32 = 4;

/// Preview job classification predicted from the player's held main-hand weapon (`M5`/`M9`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum PredictedJob {
    /// `wepType == 13` (Katana)
    Samurai,
    /// `wepType == 15` (Thrusting Sword / Rapier) -> Red Mage (`M9`); Glintstone Staff (`57`) falls back to vanilla
    RedMage,
    /// `wepType == 61` (Sacred Seal in the right hand).
    Scholar,
    /// Greatsword in right-hand 1H or 2H-R stance.
    DarkKnight,
    /// Any other weapon (including Glintstone Staff `57`), shield, bow, unarmed, or invalid/unavailable weapon ID
    #[default]
    VanillaFallback,
}

impl PredictedJob {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Samurai => "Samurai (武士)",
            Self::RedMage => "RedMage (赤魔法师)",
            Self::Scholar => "Scholar (学者)",
            Self::DarkKnight => "DarkKnight (暗黑骑士)",
            Self::VanillaFallback => "VanillaFallback (原版回退)",
        }
    }
}

/// Raw single-frame weapon reading before debouncing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RawWeaponSample {
    pub valid: bool,
    pub raw_weapon_id: i32,
    pub normalized_param_id: u32,
    pub wep_type: u16,
    pub weapon_category: u8,
    pub wepmotion_category: u8,
    pub is_two_handed: bool,
    pub arm_style_raw: u32,
    pub active_slot_idx: u8,
    pub is_mounted: bool,
    pub is_unarmed: bool,
    pub raw_job: PredictedJob,
}

impl Default for RawWeaponSample {
    fn default() -> Self {
        Self {
            valid: false,
            raw_weapon_id: -1,
            normalized_param_id: 0,
            wep_type: WEP_TYPE_NONE,
            weapon_category: 0,
            wepmotion_category: 0,
            is_two_handed: false,
            arm_style_raw: 0,
            active_slot_idx: 1,
            is_mounted: false,
            is_unarmed: true,
            raw_job: PredictedJob::VanillaFallback,
        }
    }
}

/// Stable debounced weapon hot-detection snapshot exposed to `F10` telemetry and diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeaponHotSnapshot {
    pub valid: bool,
    pub raw_weapon_id: i32,
    pub normalized_param_id: u32,
    pub wep_type: u16,
    pub weapon_category: u8,
    pub wepmotion_category: u8,
    pub is_two_handed: bool,
    pub arm_style_raw: u32,
    pub active_slot_idx: u8,
    pub is_mounted: bool,
    pub is_unarmed: bool,
    pub raw_job: PredictedJob,
    pub predicted_job: PredictedJob,
    pub debounce_frames: u32,
    pub debounce_target: u32,
    pub transition_count: u64,
    pub frozen_during_loading: bool,
}

impl Default for WeaponHotSnapshot {
    fn default() -> Self {
        Self {
            valid: false,
            raw_weapon_id: -1,
            normalized_param_id: 0,
            wep_type: WEP_TYPE_NONE,
            weapon_category: 0,
            wepmotion_category: 0,
            is_two_handed: false,
            arm_style_raw: 0,
            active_slot_idx: 1,
            is_mounted: false,
            is_unarmed: true,
            raw_job: PredictedJob::VanillaFallback,
            predicted_job: PredictedJob::VanillaFallback,
            debounce_frames: 0,
            debounce_target: DEFAULT_DEBOUNCE_FRAMES,
            transition_count: 0,
            frozen_during_loading: false,
        }
    }
}

impl WeaponHotSnapshot {
    pub const fn arm_style_label(&self) -> &'static str {
        match self.arm_style_raw {
            0 => "Empty",
            1 => "1H",
            2 => "2H-L",
            3 => "2H-R",
            _ => "Unk",
        }
    }

    pub const fn active_slot_label(&self) -> &'static str {
        match self.active_slot_idx {
            0 => "L1",
            1 => "R1",
            2 => "L2",
            3 => "R2",
            4 => "L3",
            5 => "R3",
            _ => "?",
        }
    }

    pub const fn wep_type_label(&self) -> &'static str {
        wep_type_label(self.wep_type, self.is_unarmed)
    }
}

/// Normalize an Elden Ring weapon param ID (stripping `+0..+25` upgrade level via `(id / 100) * 100`,
/// with fallback to base weapon `(id / 10_000) * 10_000`). Returns `None` for empty/illegal IDs.
#[inline]
pub const fn normalize_weapon_param_candidates(raw_weapon_id: i32) -> Option<[u32; 3]> {
    if raw_weapon_id <= 0 || raw_weapon_id > 100_000_000 {
        return None;
    }
    let id = raw_weapon_id as u32;
    let infusion_id = (id / 100) * 100;
    let base_id = (id / 10_000) * 10_000;
    Some([infusion_id, base_id, id])
}

/// Returns true if `raw_weapon_id` represents empty hands / Elden Ring bare fists (`110000`).
#[inline]
pub const fn is_unarmed_weapon_id(raw_weapon_id: i32) -> bool {
    raw_weapon_id <= 0 || raw_weapon_id == UNARMED_WEAPON_PARAM_ID
}

/// Pure classifier mapping `(wep_type, is_unarmed)` to the job category (`M9`: Rapier=RedMage, Staff=Vanilla).
#[inline]
pub const fn classify_weapon_job(wep_type: u16, is_unarmed: bool) -> PredictedJob {
    if is_unarmed {
        return PredictedJob::VanillaFallback;
    }
    match wep_type {
        WEP_TYPE_KATANA => PredictedJob::Samurai,
        WEP_TYPE_THRUSTING_SWORD => PredictedJob::RedMage,
        WEP_TYPE_SEAL => PredictedJob::Scholar,
        WEP_TYPE_GREATSWORD => PredictedJob::DarkKnight,
        _ => PredictedJob::VanillaFallback,
    }
}

/// Ignore left-hand two-handing and require a valid right-hand stance for Dark Knight.
pub(crate) const fn weapon_type_for_job(wep_type: u16, arm_style_raw: u32) -> u16 {
    if arm_style_raw == ChrAsmArmStyle::LeftBothHands as u32
        || (wep_type == WEP_TYPE_GREATSWORD && !matches!(arm_style_raw, 1 | 3))
    {
        WEP_TYPE_NONE
    } else {
        wep_type
    }
}

/// Bilingual human-readable weapon class name verified against Smithbox ER `WEP_TYPE.json`.
pub const fn wep_type_label(wep_type: u16, is_unarmed: bool) -> &'static str {
    if is_unarmed {
        return "Unarmed / 空手";
    }
    match wep_type {
        WEP_TYPE_NONE => "None / 无",
        WEP_TYPE_DAGGER => "Dagger / 匕首",
        WEP_TYPE_STRAIGHT_SWORD => "Straight Sword / 直剑",
        WEP_TYPE_GREATSWORD => "Greatsword / 大剑",
        WEP_TYPE_COLOSSAL_SWORD => "Colossal Sword / 特大剑",
        WEP_TYPE_CURVED_SWORD => "Curved Sword / 曲剑",
        WEP_TYPE_CURVED_GREATSWORD => "Curved Greatsword / 大曲剑",
        WEP_TYPE_KATANA => "Katana / 太刀",
        WEP_TYPE_TWINBLADE => "Twinblade / 双头剑",
        WEP_TYPE_THRUSTING_SWORD => "Thrusting Sword / 刺剑",
        WEP_TYPE_HEAVY_THRUSTING_SWORD => "Heavy Thrusting Sword / 重刺剑",
        WEP_TYPE_AXE => "Axe / 斧",
        WEP_TYPE_GREATAXE => "Greataxe / 大斧",
        WEP_TYPE_HAMMER => "Hammer / 锤",
        WEP_TYPE_GREAT_HAMMER => "Great Hammer / 大锤",
        WEP_TYPE_FLAIL => "Flail / 连枷",
        WEP_TYPE_SPEAR => "Spear / 矛",
        WEP_TYPE_HEAVY_SPEAR => "Heavy Spear / 大矛",
        WEP_TYPE_HALBERD => "Halberd / 戟",
        WEP_TYPE_SCYTHE => "Scythe / 镰刀",
        WEP_TYPE_FIST => "Fist / 拳套",
        WEP_TYPE_CLAW => "Claw / 爪",
        WEP_TYPE_WHIP => "Whip / 软鞭",
        WEP_TYPE_COLOSSAL_WEAPON => "Colossal Weapon / 特大武器",
        WEP_TYPE_LIGHT_BOW => "Light Bow / 小弓",
        WEP_TYPE_BOW => "Bow / 长弓",
        WEP_TYPE_GREATBOW => "Greatbow / 大弓",
        WEP_TYPE_CROSSBOW => "Crossbow / 弩",
        WEP_TYPE_BALLISTA => "Ballista / 弩炮",
        WEP_TYPE_STAFF => "Glintstone Staff / 辉石杖",
        WEP_TYPE_SEAL => "Sacred Seal / 圣印记",
        WEP_TYPE_SMALL_SHIELD => "Small Shield / 小盾",
        WEP_TYPE_MEDIUM_SHIELD => "Medium Shield / 中盾",
        WEP_TYPE_GREATSHIELD => "Greatshield / 大盾",
        87 => "Torch / 火把",
        88 => "Hand-to-Hand / 格斗术",
        89 => "Perfume Bottle / 调香瓶",
        90 => "Thrusting Shield / 突刺盾",
        91 => "Throwing Blade / 投掷剑",
        92 => "Reverse-hand Blade / 反手剑",
        93 => "Light Greatsword / 轻大剑",
        WEP_TYPE_GREAT_KATANA => "Great Katana / 大太刀",
        95 => "Beast Claw / 兽爪",
        _ => "Other / 其他",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DebounceKey {
    normalized_param_id: u32,
    wep_type: u16,
    is_two_handed: bool,
    is_unarmed: bool,
    raw_job: PredictedJob,
}

impl DebounceKey {
    fn from_sample(s: &RawWeaponSample) -> Self {
        Self {
            normalized_param_id: s.normalized_param_id,
            wep_type: s.wep_type,
            is_two_handed: s.is_two_handed,
            is_unarmed: s.is_unarmed,
            raw_job: s.raw_job,
        }
    }
}

/// Multi-frame debouncer preventing transient flicker during weapon swaps, mounts, or Grace warps.
pub struct WeaponHotDetector {
    debounce_target: u32,
    committed_key: Option<DebounceKey>,
    pending_key: Option<DebounceKey>,
    pending_streak: u32,
    snapshot: WeaponHotSnapshot,
}

impl WeaponHotDetector {
    pub fn new(debounce_target: u32) -> Self {
        let target = debounce_target.max(1);
        Self {
            debounce_target: target,
            committed_key: None,
            pending_key: None,
            pending_streak: 0,
            snapshot: WeaponHotSnapshot {
                debounce_target: target,
                ..WeaponHotSnapshot::default()
            },
        }
    }

    pub fn snapshot(&self) -> WeaponHotSnapshot {
        self.snapshot
    }

    /// Feed a pure `RawWeaponSample` (fully unit-testable offline) with world/loading gate.
    pub fn update_with_sample(
        &mut self,
        in_world: bool,
        loading_or_cutscene: bool,
        sample: RawWeaponSample,
    ) -> WeaponHotSnapshot {
        if !in_world || loading_or_cutscene || !sample.valid {
            // Freeze committed state across loading screens / Grace teleports so transient null
            // frames never emit spurious VanillaFallback flips.
            self.pending_key = None;
            self.pending_streak = 0;
            self.snapshot.frozen_during_loading = !in_world || loading_or_cutscene;
            self.snapshot.debounce_frames = 0;
            return self.snapshot;
        }

        self.snapshot.frozen_during_loading = false;
        self.snapshot.is_mounted = sample.is_mounted;
        self.snapshot.arm_style_raw = sample.arm_style_raw;
        self.snapshot.active_slot_idx = sample.active_slot_idx;
        self.snapshot.raw_job = sample.raw_job;

        let key = DebounceKey::from_sample(&sample);

        // First valid sample after startup commits immediately so telemetry is never stuck blank.
        if self.committed_key.is_none() {
            self.commit(key, &sample, false);
            return self.snapshot;
        }

        if self.committed_key == Some(key) {
            self.pending_key = None;
            self.pending_streak = 0;
            self.snapshot.raw_weapon_id = sample.raw_weapon_id;
            self.snapshot.debounce_frames = self.debounce_target;
            return self.snapshot;
        }

        if self.pending_key == Some(key) {
            self.pending_streak = self.pending_streak.saturating_add(1);
        } else {
            self.pending_key = Some(key);
            self.pending_streak = 1;
        }

        self.snapshot.debounce_frames = self.pending_streak;
        if self.pending_streak >= self.debounce_target {
            let job_or_type_changed = self
                .committed_key
                .map(|c| c.wep_type != key.wep_type || c.raw_job != key.raw_job || c.is_unarmed != key.is_unarmed)
                .unwrap_or(true);
            self.commit(key, &sample, job_or_type_changed);
        }

        self.snapshot
    }

    fn commit(&mut self, key: DebounceKey, sample: &RawWeaponSample, count_transition: bool) {
        self.committed_key = Some(key);
        self.pending_key = None;
        self.pending_streak = 0;
        if count_transition {
            self.snapshot.transition_count = self.snapshot.transition_count.saturating_add(1);
        }
        self.snapshot.valid = true;
        self.snapshot.raw_weapon_id = sample.raw_weapon_id;
        self.snapshot.normalized_param_id = sample.normalized_param_id;
        self.snapshot.wep_type = sample.wep_type;
        self.snapshot.weapon_category = sample.weapon_category;
        self.snapshot.wepmotion_category = sample.wepmotion_category;
        self.snapshot.is_two_handed = sample.is_two_handed;
        self.snapshot.arm_style_raw = sample.arm_style_raw;
        self.snapshot.active_slot_idx = sample.active_slot_idx;
        self.snapshot.is_mounted = sample.is_mounted;
        self.snapshot.is_unarmed = sample.is_unarmed;
        self.snapshot.raw_job = sample.raw_job;
        self.snapshot.predicted_job = sample.raw_job;
        self.snapshot.debounce_frames = self.debounce_target;
    }

    /// Read live Elden Ring memory safely (zero hooks, null-guarded, `catch_unwind`) and update.
    pub fn poll_live(&mut self, game: &GameSnapshot) -> WeaponHotSnapshot {
        if !game.in_world || game.loading_or_cutscene {
            return self.update_with_sample(game.in_world, game.loading_or_cutscene, RawWeaponSample::default());
        }
        let sample = read_live_main_hand_weapon();
        self.update_with_sample(game.in_world, game.loading_or_cutscene, sample)
    }
}

impl Default for WeaponHotDetector {
    fn default() -> Self {
        Self::new(DEFAULT_DEBOUNCE_FRAMES)
    }
}

#[inline]
fn is_valid_user_ptr<T>(addr: usize) -> bool {
    let align = align_of::<T>().clamp(1, 8);
    addr >= 0x10000 && addr < 0x0000_7FFF_FFFF_0000 && (addr % align) == 0
}

#[inline]
unsafe fn safe_owned_ref<'a, T>(field_ptr: *const OwnedPtr<T>) -> Option<&'a T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_ptr::<T>(raw) {
        return None;
    }
    Some(&*(raw as *const T))
}

#[inline]
unsafe fn safe_opt_owned_ref<'a, T>(field_ptr: *const Option<OwnedPtr<T>>) -> Option<&'a T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_ptr::<T>(raw) {
        return None;
    }
    Some(&*(raw as *const T))
}

/// Safely obtain a mutable `ParamFile` reference from `SoloParamRepository` with per-hop guards.
/// Must only be invoked on a single-threaded game simulation barrier (e.g. `CSTaskImp`).
pub(crate) unsafe fn safe_solo_param_file_mut<'a, P: SoloParam>(
    repo: &'a mut SoloParamRepository,
) -> Option<&'a mut ParamFile> {
    let holder = repo.solo_param_holders.get_mut(P::INDEX as usize)?;
    if holder.res_cap_count == 0 {
        return None;
    }
    let holder_base = holder as *mut _ as usize;
    let first_rc_ptr = ptr::read_unaligned((holder_base + 8) as *const usize);
    if !is_valid_user_ptr::<eldenring::cs::ParamResCap>(first_rc_ptr) {
        return None;
    }
    let res_cap = &mut *(first_rc_ptr as *mut eldenring::cs::ParamResCap);
    let fd4_rc_raw = ptr::read_unaligned(ptr::addr_of!(res_cap.param_res_cap) as *const usize);
    if !is_valid_user_ptr::<eldenring::fd4::FD4ParamResCap>(fd4_rc_raw) {
        return None;
    }
    let fd4_rc = &mut *(fd4_rc_raw as *mut eldenring::fd4::FD4ParamResCap);
    let param_file_raw = ptr::read_unaligned(ptr::addr_of!(fd4_rc.data) as *const usize);
    if !is_valid_user_ptr::<ParamFile>(param_file_raw) {
        return None;
    }
    Some(&mut *(param_file_raw as *mut ParamFile))
}

/// Safely obtain a `ParamFile` reference from `SoloParamRepository` with per-hop null/range guards.
pub(crate) unsafe fn safe_solo_param_file<'a, P: SoloParam>(
    repo: &'a SoloParamRepository,
) -> Option<&'a ParamFile> {
    let holder = repo.solo_param_holders.get(P::INDEX as usize)?;
    if holder.res_cap_count == 0 {
        return None;
    }
    // `SoloParamHolder::res_caps` starts at offset +8 (immediately after `res_cap_count: u32` + 4B pad).
    let holder_base = holder as *const _ as usize;
    let first_rc_ptr = ptr::read_unaligned((holder_base + 8) as *const usize);
    if !is_valid_user_ptr::<eldenring::cs::ParamResCap>(first_rc_ptr) {
        return None;
    }
    let res_cap = &*(first_rc_ptr as *const eldenring::cs::ParamResCap);
    let fd4_rc = safe_owned_ref(ptr::addr_of!(res_cap.param_res_cap))?;
    let param_file = safe_owned_ref(ptr::addr_of!(fd4_rc.data))?;
    Some(param_file)
}

/// Read the local player's active main-hand weapon & `EquipParamWeapon.wepType` safely.
pub fn read_live_main_hand_weapon() -> RawWeaponSample {
    let res = panic::catch_unwind(AssertUnwindSafe(|| unsafe {
        read_live_main_hand_weapon_inner()
    }));
    match res {
        Ok(Some(s)) => s,
        Ok(None) | Err(_) => RawWeaponSample::default(),
    }
}

unsafe fn read_live_main_hand_weapon_inner() -> Option<RawWeaponSample> {
    let gdm = GameDataMan::instance().ok()?;
    let pgd = safe_owned_ref(ptr::addr_of!(gdm.main_player_game_data))?;
    let chr_asm = &pgd.equipment.chr_asm;

    // Validate `arm_style` raw u32 before matching to guard against mid-transition garbage.
    let arm_style_raw = ptr::read_unaligned(ptr::addr_of!(chr_asm.equipment.arm_style) as *const u32);
    let arm_style = match arm_style_raw {
        0 => ChrAsmArmStyle::EmptyHanded,
        1 => ChrAsmArmStyle::OneHanded,
        2 => ChrAsmArmStyle::LeftBothHands,
        3 => ChrAsmArmStyle::RightBothHands,
        _ => return None,
    };
    let is_two_handed = matches!(
        arm_style,
        ChrAsmArmStyle::LeftBothHands | ChrAsmArmStyle::RightBothHands
    );

    let active_slot = match arm_style {
        ChrAsmArmStyle::LeftBothHands => {
            match chr_asm.equipment.selected_slots.left_weapon_slot {
                0 => ChrAsmSlot::WeaponLeft1,
                1 => ChrAsmSlot::WeaponLeft2,
                2 => ChrAsmSlot::WeaponLeft3,
                _ => ChrAsmSlot::WeaponLeft1,
            }
        }
        _ => chr_asm.equipment.active_weapon_slot(ChrAsmHand::Right),
    };
    let active_slot_idx = active_slot as usize;
    if active_slot_idx >= chr_asm.equipment_param_ids.len() {
        return None;
    }

    let raw_weapon_id = chr_asm.equipment_param_ids[active_slot_idx];

    // Check mounted status (Torrent) safely via WorldChrMan -> main_player -> modules.ride
    let is_mounted = WorldChrMan::instance()
        .ok()
        .and_then(|w| safe_opt_owned_ref(ptr::addr_of!(w.main_player)))
        .and_then(|p| safe_owned_ref(ptr::addr_of!(p.chr_ins.modules)))
        .and_then(|m| safe_owned_ref(ptr::addr_of!(m.ride)))
        .map(|r| r.is_mounted || r.is_mounting)
        .unwrap_or(false);

    let is_unarmed = is_unarmed_weapon_id(raw_weapon_id) || arm_style == ChrAsmArmStyle::EmptyHanded;
    if is_unarmed {
        return Some(RawWeaponSample {
            valid: true,
            raw_weapon_id,
            normalized_param_id: if raw_weapon_id > 0 { raw_weapon_id as u32 } else { 0 },
            wep_type: WEP_TYPE_NONE,
            weapon_category: 0,
            wepmotion_category: 0,
            is_two_handed,
            arm_style_raw,
            active_slot_idx: active_slot_idx as u8,
            is_mounted,
            is_unarmed: true,
            raw_job: PredictedJob::VanillaFallback,
        });
    }

    let candidates = normalize_weapon_param_candidates(raw_weapon_id)?;
    let repo = SoloParamRepository::instance().ok()?;
    let param_file = safe_solo_param_file::<EquipParamWeapon>(repo)?;

    let mut matched: Option<(u32, &eldenring::param::EQUIP_PARAM_WEAPON_ST)> = None;
    for cand in candidates {
        if cand == 0 {
            continue;
        }
        if let Some(row) = param_file.get_row_by_id::<eldenring::param::EQUIP_PARAM_WEAPON_ST>(cand)
        {
            matched = Some((cand, row));
            break;
        }
    }

    let Some((norm_id, row)) = matched else {
        // Unknown / unmapped weapon ID -> safe VanillaFallback (never crashes or misclassifies).
        return Some(RawWeaponSample {
            valid: true,
            raw_weapon_id,
            normalized_param_id: candidates[0],
            wep_type: WEP_TYPE_NONE,
            weapon_category: 0,
            wepmotion_category: 0,
            is_two_handed,
            arm_style_raw,
            active_slot_idx: active_slot_idx as u8,
            is_mounted,
            is_unarmed: false,
            raw_job: PredictedJob::VanillaFallback,
        });
    };

    let wep_type = row.wep_type();
    let raw_job = classify_weapon_job(weapon_type_for_job(wep_type, arm_style_raw), false);

    Some(RawWeaponSample {
        valid: true,
        raw_weapon_id,
        normalized_param_id: norm_id,
        wep_type,
        weapon_category: row.weapon_category(),
        wepmotion_category: row.wepmotion_category(),
        is_two_handed,
        arm_style_raw,
        active_slot_idx: active_slot_idx as u8,
        is_mounted,
        is_unarmed: false,
        raw_job,
    })
}

/// Resolve the local player's currently equipped main-hand weapon's `EquipParamWeapon::absorp_param_id`
/// (e.g. row `29` for Katanas) safely via `GameDataMan` + `SoloParamRepository`.
pub(crate) unsafe fn read_active_weapon_absorp_param_id() -> Option<u32> {
    let gdm = GameDataMan::instance().ok()?;
    let pgd = safe_owned_ref(ptr::addr_of!(gdm.main_player_game_data))?;
    let chr_asm = &pgd.equipment.chr_asm;
    let active_slot = chr_asm.equipment.active_weapon_slot(ChrAsmHand::Right) as usize;
    if active_slot >= chr_asm.equipment_param_ids.len() {
        return None;
    }
    let raw_weapon_id = chr_asm.equipment_param_ids[active_slot];
    if is_unarmed_weapon_id(raw_weapon_id) {
        return None;
    }
    let candidates = normalize_weapon_param_candidates(raw_weapon_id)?;
    let repo = SoloParamRepository::instance().ok()?;
    let param_file = safe_solo_param_file::<EquipParamWeapon>(repo)?;
    for cand in candidates {
        if cand == 0 {
            continue;
        }
        if let Some(row) = param_file.get_row_by_id::<eldenring::param::EQUIP_PARAM_WEAPON_ST>(cand) {
            let aid = row.absorp_param_id();
            if aid >= 0 {
                return Some(aid as u32);
            }
        }
    }
    None
}

// ============================================================================
// Dev-Only Native Test Weapon Grant Helper (strictly isolated behind
// `#[cfg(feature = "dev-weapon-grant")]` — NEVER compiled in default/release!)
// ============================================================================

#[cfg(feature = "dev-weapon-grant")]
mod dev_grant {
    use std::mem;
    use std::panic;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, Ordering};

    use eldenring::cs::{
        CSTaskGroupIndex, CSTaskImp, EquipParamWeapon, GameDataMan, ItemCategory, ItemId,
        MapItemMan, SoloParamRepository,
    };
    use eldenring::fd4::FD4TaskData;
    use eldenring::param::EQUIP_PARAM_WEAPON_ST;
    use fromsoftware_shared::{FromStatic, SharedTaskImpExt};
    use parking_lot::Mutex;
    use windows::core::PCSTR;
    use windows::Win32::System::LibraryLoader::GetModuleHandleA;

    use crate::logging;
    use super::{is_valid_user_ptr, safe_owned_ref, safe_solo_param_file};

    /// Verified Elden Ring 1.16 (`eldenring.exe` SHA-256 `f9118fea...`) RVA & prologue
    /// for `CS::MapItemMan::GrantItem` (the game's own native item-acquisition routine).
    const RVA_MAP_ITEM_MAN_GRANT_ITEM: usize = 0x5618b0;
    const PROLOGUE_MAP_ITEM_MAN_GRANT_ITEM: [u8; 8] =
        [0x40, 0x55, 0x56, 0x57, 0x41, 0x54, 0x41, 0x55];

    /// Representative Elden Ring 1.16 main-hand test weapons across key `wepType` classes
    /// (verified against Smithbox `EquipParamWeapon.json` & `WEP_TYPE.json`).
    pub const W04B_TEST_WEAPONS: &[(u32, &str)] = &[
        (33_130_000, "观星杖 (Staff wepType=57)"),
        (5_020_000, "细剑 (ThrustingSword wepType=15)"),
        (3_180_000, "大剑 Claymore (Greatsword wepType=5)"),
        (3_000_000, "混种大剑 Bastard Sword (Greatsword wepType=5)"),
        (2_000_000, "长剑 Longsword (StraightSword wepType=3)"),
        (4_000_000, "巨剑 (ColossalSword wepType=7)"),
        (34_000_000, "指头圣印记 (SacredSeal wepType=61)"),
        (14_000_000, "战斧 (Axe wepType=17)"),
        (16_000_000, "短矛 (Spear wepType=25)"),
    ];

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct ItemGiveEntry {
    item_id: u32,
    quantity: u32,
    durability: i32,
    gem_id: i32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub(super) struct ItemGiveBuffer {
    count: u32,
    entries: [ItemGiveEntry; 10],
}

impl Default for ItemGiveBuffer {
    fn default() -> Self {
        Self {
            count: 0,
            entries: [ItemGiveEntry::default(); 10],
        }
    }
}

type MapItemManGrantItemFn = unsafe extern "C" fn(
    map_item_man: *mut MapItemMan,
    buffer: *const ItemGiveBuffer,
    out_info: *mut u32,
    flags: u32,
);

static GRANT_TASK_REGISTERED: AtomicBool = AtomicBool::new(false);
static PENDING_TEST_WEAPON_GRANT: AtomicBool = AtomicBool::new(false);
static LAST_GRANT_STATUS: Mutex<String> = Mutex::new(String::new());

/// Request Elden Ring's native `MapItemMan::GrantItem` (on the next simulation-thread
/// `ChrIns_PreBehaviorSafe` tick) to grant 1 copy of each missing `W04B_TEST_WEAPONS` weapon.
pub fn request_grant_w04b_test_weapons() {
    ensure_grant_task_registered();
    PENDING_TEST_WEAPON_GRANT.store(true, Ordering::Release);
    *LAST_GRANT_STATUS.lock() = "已排队通过法环原生 MapItemMan 发放测试主武器...".to_string();
}

pub fn last_grant_status() -> String {
    LAST_GRANT_STATUS.lock().clone()
}

pub fn ensure_grant_task_registered() {
    if GRANT_TASK_REGISTERED.load(Ordering::Acquire) {
        return;
    }
    let _ = panic::catch_unwind(|| unsafe {
        let Ok(task_imp) = CSTaskImp::instance() else {
            return;
        };
        if GRANT_TASK_REGISTERED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        task_imp.run_recurring(
            |_data: &FD4TaskData| {
                let _ = panic::catch_unwind(|| {
                    if PENDING_TEST_WEAPON_GRANT.swap(false, Ordering::AcqRel) {
                        execute_grant_w04b_test_weapons_on_sim_thread();
                    }
                });
            },
            CSTaskGroupIndex::ChrIns_PreBehaviorSafe,
        );
    });
}

unsafe fn resolve_grant_item_fn() -> Option<MapItemManGrantItemFn> {
    let base = GetModuleHandleA(PCSTR(ptr::null())).ok()?.0 as usize;
    if base < 0x10000 {
        return None;
    }
    let va = base.checked_add(RVA_MAP_ITEM_MAN_GRANT_ITEM)?;
    let actual = ptr::read_unaligned(va as *const [u8; 8]);
    if actual != PROLOGUE_MAP_ITEM_MAN_GRANT_ITEM {
        logging::log_error(&format!(
            "W04b MapItemMan::GrantItem prologue mismatch: expected={PROLOGUE_MAP_ITEM_MAN_GRANT_ITEM:02x?} actual={actual:02x?}"
        ));
        return None;
    }
    Some(mem::transmute::<usize, MapItemManGrantItemFn>(va))
}

/// Zeroes STR/DEX/INT/FAI/ARC equip requirements strictly in runtime RAM for the 8 W04b test
/// weapons so low-level test saves can freely equip and test Staff/Rapier/Greatsword/Seal without
/// red-X stat warnings. Never touches save files or `regulation.bin`; resets cleanly on game exit.
unsafe fn unlock_w04b_test_weapon_stat_requirements_in_ram() -> usize {
    let Ok(repo) = SoloParamRepository::instance() else {
        return 0;
    };
    let Some(param_file) = safe_solo_param_file::<EquipParamWeapon>(repo) else {
        return 0;
    };
    let mut unlocked = 0usize;
    for &(param_id, _) in W04B_TEST_WEAPONS {
        if let Some(row_ref) = param_file.get_row_by_id::<EQUIP_PARAM_WEAPON_ST>(param_id) {
            let row_ptr = row_ref as *const EQUIP_PARAM_WEAPON_ST as *mut EQUIP_PARAM_WEAPON_ST;
            (*row_ptr).set_proper_strength(0);
            (*row_ptr).set_proper_agility(0);
            (*row_ptr).set_proper_magic(0);
            (*row_ptr).set_proper_faith(0);
            (*row_ptr).set_proper_luck(0);
            unlocked += 1;
        }
    }
    unlocked
}

unsafe fn execute_grant_w04b_test_weapons_on_sim_thread() {
    let unlocked = unlock_w04b_test_weapon_stat_requirements_in_ram();

    let Some(grant_fn) = resolve_grant_item_fn() else {
        *LAST_GRANT_STATUS.lock() = format!(
            "已解除 {unlocked} 把测试武器能力值需求；但 MapItemMan::GrantItem 序言校验未通过"
        );
        return;
    };
    let Ok(map_item_man) = MapItemMan::instance() else {
        *LAST_GRANT_STATUS.lock() = format!(
            "已解除 {unlocked} 把测试武器能力值需求；但 MapItemMan 单例暂不可用"
        );
        return;
    };

    // Read-only deduplication against current player inventory so repeated clicks never duplicate.
    let mut owned_param_ids: Vec<u32> = Vec::new();
    if let Ok(gdm) = GameDataMan::instance() {
        if let Some(pgd) = safe_owned_ref(ptr::addr_of!(gdm.main_player_game_data)) {
            let inv = &pgd.equipment.equip_inventory_data.items_data;
            let cap = inv.normal_items_capacity as usize;
            let head = ptr::read_unaligned(ptr::addr_of!(inv.normal_items_head) as *const usize);
            if cap > 0 && cap <= 4096 && is_valid_user_ptr::<u8>(head) {
                for entry in inv.items() {
                    if entry.item_id.category() == ItemCategory::Weapon {
                        let base = (entry.item_id.param_id() / 100) * 100;
                        owned_param_ids.push(base);
                    }
                }
            }
        }
    }

    let mut buf = ItemGiveBuffer::default();
    let mut granted_names: Vec<&'static str> = Vec::new();
    for &(param_id, label) in W04B_TEST_WEAPONS {
        let base = (param_id / 100) * 100;
        if owned_param_ids.contains(&base) {
            continue;
        }
        if (buf.count as usize) >= buf.entries.len() {
            break;
        }
        if let Ok(item_id) = ItemId::new(ItemCategory::Weapon, param_id) {
            let idx = buf.count as usize;
            buf.entries[idx] = ItemGiveEntry {
                item_id: item_id.into_inner(),
                quantity: 1,
                durability: -1,
                gem_id: -1,
            };
            buf.count += 1;
            granted_names.push(label);
        }
    }

    if buf.count == 0 {
        let msg = format!(
            "已解除 {unlocked} 把测试主武器能力值需求（本次运行内存，不改存档）；背包已拥有全部测试主武器"
        );
        logging::log_info(&format!("W04b TestWeaponGrant: {msg}"));
        *LAST_GRANT_STATUS.lock() = msg;
        return;
    }

    let mut out_info = [0u32; 16];
    grant_fn(
        map_item_man as *const MapItemMan as *mut MapItemMan,
        &buf,
        out_info.as_mut_ptr(),
        0,
    );
    let msg = format!(
        "已发放 {} 把测试主武器并解除 {} 把能力值需求（本次运行内存，不改存档）：{}",
        buf.count,
        unlocked,
        granted_names.join("、")
    );
    logging::log_info(&format!("W04b TestWeaponGrant: {msg}"));
    *LAST_GRANT_STATUS.lock() = msg;
}
} // mod dev_grant

#[cfg(feature = "dev-weapon-grant")]
pub use dev_grant::{
    ensure_grant_task_registered, last_grant_status, request_grant_w04b_test_weapons,
    W04B_TEST_WEAPONS,
};

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(raw_id: i32, norm_id: u32, wep_type: u16, two_handed: bool) -> RawWeaponSample {
        let unarmed = is_unarmed_weapon_id(raw_id);
        RawWeaponSample {
            valid: true,
            raw_weapon_id: raw_id,
            normalized_param_id: norm_id,
            wep_type: if unarmed { WEP_TYPE_NONE } else { wep_type },
            weapon_category: 0,
            wepmotion_category: 0,
            is_two_handed: two_handed,
            arm_style_raw: if two_handed { 3 } else { 1 },
            active_slot_idx: 1,
            is_mounted: false,
            is_unarmed: unarmed,
            raw_job: classify_weapon_job(wep_type, unarmed),
        }
    }

    #[test]
    fn weapon_param_normalization_handles_upgrades_infusions_and_invalid_ids() {
        // Uchigatana +0 = 18000000, Heavy Uchigatana +25 = 18000125
        assert_eq!(
            normalize_weapon_param_candidates(18_000_125),
            Some([18_000_100, 18_000_000, 18_000_125])
        );
        // Moonveil +10 = 18110010
        assert_eq!(
            normalize_weapon_param_candidates(18_110_010),
            Some([18_110_000, 18_110_000, 18_110_010])
        );
        // Empty / negative / absurdly huge IDs rejected safely
        assert_eq!(normalize_weapon_param_candidates(-1), None);
        assert_eq!(normalize_weapon_param_candidates(0), None);
        assert_eq!(normalize_weapon_param_candidates(i32::MAX), None);
        assert!(is_unarmed_weapon_id(UNARMED_WEAPON_PARAM_ID));
        assert!(is_unarmed_weapon_id(-1));
        assert!(!is_unarmed_weapon_id(18_000_000));
    }

    #[test]
    fn weapon_classification_maps_katana_rapier_right_seal_and_greatsword() {
        assert_eq!(classify_weapon_job(WEP_TYPE_KATANA, false), PredictedJob::Samurai);
        assert_eq!(
            classify_weapon_job(WEP_TYPE_THRUSTING_SWORD, false),
            PredictedJob::RedMage
        );
        assert_eq!(
            classify_weapon_job(WEP_TYPE_STAFF, false),
            PredictedJob::VanillaFallback
        );
        for arm_style in [1, 3] {
            assert_eq!(
                classify_weapon_job(weapon_type_for_job(WEP_TYPE_SEAL, arm_style), false),
                PredictedJob::Scholar,
            );
            assert_eq!(
                classify_weapon_job(weapon_type_for_job(WEP_TYPE_GREATSWORD, arm_style), false),
                PredictedJob::DarkKnight,
            );
        }
        for arm_style in [0, 2, 4, u32::MAX] {
            assert_eq!(
                classify_weapon_job(weapon_type_for_job(WEP_TYPE_GREATSWORD, arm_style), false),
                PredictedJob::VanillaFallback,
            );
        }
        assert_eq!(
            classify_weapon_job(weapon_type_for_job(WEP_TYPE_SEAL, 2), false),
            PredictedJob::VanillaFallback,
        );

        // Unarmed, Glintstone Staff, Colossal Sword, Straight Sword, Great Katana and unknown IDs stay native.
        for wt in [
            WEP_TYPE_NONE,
            WEP_TYPE_STRAIGHT_SWORD,
            WEP_TYPE_COLOSSAL_SWORD,
            WEP_TYPE_FIST,
            WEP_TYPE_STAFF,
            WEP_TYPE_GREAT_KATANA,
            u16::MAX,
        ] {
            assert_eq!(
                classify_weapon_job(wt, false),
                PredictedJob::VanillaFallback,
                "wepType={wt} must fall back to VanillaFallback"
            );
        }
        // Unarmed flag overrides even if raw wep_type were non-zero
        assert_eq!(classify_weapon_job(WEP_TYPE_KATANA, true), PredictedJob::VanillaFallback);
        assert_eq!(classify_weapon_job(WEP_TYPE_THRUSTING_SWORD, true), PredictedJob::VanillaFallback);
    }

    #[test]
    fn debounce_state_machine_blocks_transient_flicker_and_freezes_during_loading() {
        let mut det = WeaponHotDetector::new(4);
        let katana = sample(18_000_000, 18_000_000, WEP_TYPE_KATANA, false);
        let rapier = sample(5_020_000, 5_020_000, WEP_TYPE_THRUSTING_SWORD, false);
        let staff = sample(33_000_000, 33_000_000, WEP_TYPE_STAFF, false);
        let greatsword = sample(3_000_000, 3_000_000, WEP_TYPE_GREATSWORD, true);
        let unarmed = sample(UNARMED_WEAPON_PARAM_ID, 110_000, WEP_TYPE_FIST, false);

        // Initial valid reading commits immediately (no initial transition increment)
        let s0 = det.update_with_sample(true, false, katana);
        assert!(s0.valid);
        assert_eq!(s0.predicted_job, PredictedJob::Samurai);
        assert_eq!(s0.transition_count, 0);

        // 2 frames of transient Rapier glitch must NOT commit
        for _ in 0..2 {
            let s = det.update_with_sample(true, false, rapier);
            assert_eq!(s.predicted_job, PredictedJob::Samurai);
            assert_eq!(s.transition_count, 0);
        }
        // Returning to Katana resets debounce cleanly
        let s_back = det.update_with_sample(true, false, katana);
        assert_eq!(s_back.predicted_job, PredictedJob::Samurai);
        assert_eq!(s_back.transition_count, 0);

        // Loading / Grace warp freezes committed state without spurious VanillaFallback flip
        let s_load = det.update_with_sample(false, true, unarmed);
        assert!(s_load.frozen_during_loading);
        assert_eq!(s_load.predicted_job, PredictedJob::Samurai);
        assert_eq!(s_load.transition_count, 0);

        // 4 consecutive frames of Rapier commits cleanly to RedMage
        for i in 1..=3 {
            let s = det.update_with_sample(true, false, rapier);
            assert_eq!(s.predicted_job, PredictedJob::Samurai, "frame {i} should still debounce");
        }
        let s_rapier = det.update_with_sample(true, false, rapier);
        assert_eq!(s_rapier.predicted_job, PredictedJob::RedMage);
        assert_eq!(s_rapier.wep_type, WEP_TYPE_THRUSTING_SWORD);
        assert_eq!(s_rapier.transition_count, 1);

        // 4 consecutive frames of Staff commits cleanly to VanillaFallback
        for _ in 0..4 {
            det.update_with_sample(true, false, staff);
        }
        let s_staff = det.snapshot();
        assert_eq!(s_staff.predicted_job, PredictedJob::VanillaFallback);
        assert_eq!(s_staff.wep_type, WEP_TYPE_STAFF);
        assert_eq!(s_staff.transition_count, 2);

        // 4 consecutive frames of right-hand 2H Greatsword activate Dark Knight.
        for _ in 0..4 {
            det.update_with_sample(true, false, greatsword);
        }
        let s_gs = det.snapshot();
        assert_eq!(s_gs.predicted_job, PredictedJob::DarkKnight);
        assert_eq!(s_gs.wep_type, WEP_TYPE_GREATSWORD);
        assert!(s_gs.is_two_handed);
        assert_eq!(s_gs.transition_count, 3);

        // Switching to unarmed also commits cleanly
        for _ in 0..4 {
            det.update_with_sample(true, false, unarmed);
        }
        let s_unarmed = det.snapshot();
        assert!(s_unarmed.is_unarmed);
        assert_eq!(s_unarmed.predicted_job, PredictedJob::VanillaFallback);
        assert_eq!(s_unarmed.transition_count, 4);
    }

    #[cfg(feature = "dev-weapon-grant")]
    #[test]
    fn item_give_buffer_layout_matches_elden_ring_116_map_item_man_abi() {
        use eldenring::cs::{ItemCategory, ItemId};
        assert_eq!(std::mem::size_of::<dev_grant::ItemGiveEntry>(), 16);
        assert_eq!(std::mem::size_of::<dev_grant::ItemGiveBuffer>(), 4 + 16 * 10);
        assert!(W04B_TEST_WEAPONS.len() <= 10);
        let staff = ItemId::new(ItemCategory::Weapon, 33_130_000).expect("valid staff id");
        assert_eq!(staff.into_inner(), 33_130_000);
    }
}
