//! Cross-job zero-MinHook read-only Elden Ring build & combat attribute bridge (`W07c` Gate a).
//!
//! Reads the local player's live progression and combat scaling inputs strictly read-only from
//! Elden Ring 1.16 memory (`GameDataMan::main_player_game_data`, `SoloParamRepository`,
//! `WorldChrMan::main_player`) with per-hop pointer guards, `catch_unwind`, and loading/cutscene
//! freeze protection:
//! - Character Rune Level (`RL 1..=713`)
//! - Active main-hand weapon ID, `wepType`, exact active-slot Attack Rating (`PlayerGameData::attack_rating`)
//! - Weapon upgrade level (`+0..+25` normal Smithing vs `+0..+10` Somber) & normalized `upgrade_ratio`
//! - Weapon base stance/poise reference (`EquipParamWeapon.sa_weapon_damage * ReinforceParamWeapon.sa_weapon_atk_rate`)
//! - Shadow of the Erdtree Scadutree Blessing (`0..=20`) & active DLC realm detection (`1.00x` outside DLC)
//!
//! **Strict Platform Boundary**: ZERO MinHooks, ZERO memory writes, ZERO job-specific skill IDs
//! or `job-samurai` dependencies. Reusable identically by Samurai (`M7`) and future Caster (`M9`).

use std::mem::align_of;
use std::panic::{self, AssertUnwindSafe};
use std::ptr;

use eldenring::cs::{
    ChrAsmHand, ChrAsmSlot, EquipParamWeapon, GameDataMan, PlayerDataAttackRating,
    ReinforceParamWeapon, SoloParamRepository, WorldChrMan,
};
use eldenring::param::{EQUIP_PARAM_WEAPON_ST, REINFORCE_PARAM_WEAPON_ST, SP_EFFECT_PARAM_ST};
use fromsoftware_shared::{FromStatic, OwnedPtr};

use crate::combat::profile::resolve_baseline_attack_rating;
use crate::game_state::GameSnapshot;
use crate::weapon_detect::{
    is_unarmed_weapon_id, normalize_weapon_param_candidates, safe_solo_param_file, WEP_TYPE_NONE,
};

/// Official Elden Ring 1.12.2+ (including 1.16) Scadutree Blessing player damage multipliers (`0..=20`).
/// Only active inside the Land of Shadow DLC realm; base game always uses `1.00`.
pub const SCADUTREE_DAMAGE_TABLE: [f32; 21] = [
    1.000, // +0
    1.100, // +1
    1.150, // +2
    1.200, // +3
    1.250, // +4
    1.300, // +5
    1.350, // +6
    1.400, // +7
    1.450, // +8
    1.500, // +9
    1.550, // +10
    1.600, // +11
    1.850, // +12 (1.12.2+ soft-cap jump)
    1.875, // +13
    1.900, // +14
    1.925, // +15
    1.950, // +16
    1.975, // +17
    2.000, // +18
    2.025, // +19
    2.050, // +20
];

/// Default baseline Katana `sa_weapon_damage` reference when param lookup is unavailable.
pub const DEFAULT_WEAPON_BASE_POISE: f32 = 5.5;

/// Read-only snapshot of the player's live Elden Ring build, gear, and DLC scaling state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlayerBuildSnapshot {
    /// `true` when successfully read from live in-world `PlayerGameData`.
    pub valid: bool,
    /// Player character Rune Level (`1..=713`).
    pub rune_level: u32,
    /// Raw weapon param ID in active hand (encodes infusion + upgrade level `raw % 100`).
    pub raw_weapon_id: i32,
    /// Base `EquipParamWeapon` row ID with upgrade suffix stripped.
    pub normalized_weapon_id: u32,
    /// `EquipParamWeapon.wepType` (`13` = Katana, `57` = Staff, etc.).
    pub wep_type: u16,
    /// Current weapon reinforcement level (`0..=25` normal or `0..=10` somber).
    pub upgrade_level: u8,
    /// Max reinforcement level from `ReinforceParamWeapon.max_reinforce_level` (`25`, `10`, or `0`).
    pub max_upgrade_level: u8,
    /// `true` for Somber weapons (`max_upgrade_level <= 10` and `> 0`).
    pub is_somber: bool,
    /// Normalized weapon upgrade progression in `0.0..=1.0` (`+25/25 == +10/10 == 1.0`).
    pub upgrade_ratio: f32,
    /// Exact active-slot Attack Rating read from `PlayerGameData::attack_rating`.
    /// Note: ER's live `attack_rating` already incorporates weapon upgrade, stats, 2H bonus,
    /// passive AR talismans/buffs, and active DLC Scadutree Blessing (zero double-counting!).
    pub active_weapon_ar: i32,
    /// Effective cross-job baseline AR passed into skill damage scaling (falls back smoothly by RL if unarmed/unreadable).
    pub effective_ar: f32,
    /// Effective weapon base poise/stance reference (`sa_weapon_damage * sa_weapon_atk_rate`).
    pub weapon_base_poise: f32,
    /// Character Scadutree Blessing rank (`0..=20`) from `PlayerGameData::scadutree_blessing`.
    pub scadutree_blessing: u8,
    /// `true` when the player is currently inside the Shadow of the Erdtree DLC realm.
    pub in_dlc_realm: bool,
    /// Active Scadutree damage multiplier (`1.00` outside DLC; `1.00..=2.05` inside DLC).
    pub scadutree_damage_mult: f32,
    /// True when the snapshot was frozen during a loading screen or cutscene.
    pub frozen_during_loading: bool,
    /// Persistent `[F10]` toggle: bypass RL unlock progression for full max-level experience (never modifies saves).
    pub unlock_all_skills: bool,
    /// Non-persistent RAM-only `[F10]` RL override (`0` = follow live ER `rune_level`, `1..=120` = simulate RL in mod only).
    pub sim_rl_override: u32,
}

impl Default for PlayerBuildSnapshot {
    fn default() -> Self {
        Self {
            valid: false,
            rune_level: 1,
            raw_weapon_id: -1,
            normalized_weapon_id: 0,
            wep_type: WEP_TYPE_NONE,
            upgrade_level: 0,
            max_upgrade_level: 25,
            is_somber: false,
            upgrade_ratio: 0.0,
            active_weapon_ar: 0,
            effective_ar: 160.0,
            weapon_base_poise: DEFAULT_WEAPON_BASE_POISE,
            scadutree_blessing: 0,
            in_dlc_realm: false,
            scadutree_damage_mult: 1.0,
            frozen_during_loading: false,
            unlock_all_skills: false,
            sim_rl_override: 0,
        }
    }
}

impl PlayerBuildSnapshot {
    /// Resolve the effective Rune Level that job plugins should feed into their unlock curve:
    /// - `Some(u32::MAX)` when `[F10]` "一键全解锁" is enabled
    /// - `Some(1..=120)` when `[F10]` RAM-only "模拟 RL 覆盖滑块" is non-zero
    /// - `Some(self.rune_level)` when reading a live in-world character (`self.valid == true`)
    /// - `None` when not yet in-world (`valid == false` and no override active)
    #[inline]
    pub const fn resolved_unlock_rl(&self) -> Option<u32> {
        if self.unlock_all_skills {
            Some(u32::MAX)
        } else if self.sim_rl_override > 0 {
            let clamped = if self.sim_rl_override > 120 {
                120
            } else {
                self.sim_rl_override
            };
            Some(clamped)
        } else if self.valid {
            Some(self.rune_level)
        } else {
            None
        }
    }

    /// Compact CN description of current progression unlock source for `[F10]`.
    pub fn progression_mode_label_cn(&self) -> String {
        if self.unlock_all_skills {
            "一键全解锁（满级完全体）".to_string()
        } else if self.sim_rl_override > 0 {
            format!("模拟 RL {}（纯内存预览，未改存档）", self.sim_rl_override.min(120))
        } else if self.valid {
            format!("跟随真实角色等级 RL {}", self.rune_level)
        } else {
            "等待角色进世界".to_string()
        }
    }
    /// Human-readable weapon upgrade tag (`+0/+25`, `+10/+10 失色`, or `+0`).
    pub fn upgrade_label(&self) -> String {
        if self.max_upgrade_level == 0 {
            format!("+{}", self.upgrade_level)
        } else if self.is_somber {
            format!("+{}/+{} 失色", self.upgrade_level, self.max_upgrade_level)
        } else {
            format!("+{}/+{}", self.upgrade_level, self.max_upgrade_level)
        }
    }

    /// Compact single-line CN telemetry summary for `[F10]`.
    pub fn compact_summary_cn(&self) -> String {
        if !self.valid {
            return format!(
                "构筑快照(只读): 未就绪 (默认 AR={:.0})",
                self.effective_ar
            );
        }
        let dlc_tag = if self.in_dlc_realm {
            format!(
                "DLC幽影树+{}(x{:.2})",
                self.scadutree_blessing, self.scadutree_damage_mult
            )
        } else if self.scadutree_blessing > 0 {
            format!("幽影树+{}(本体1.00x)", self.scadutree_blessing)
        } else {
            "本体(1.00x)".to_string()
        };
        format!(
            "构筑快照(只读): RL {} | 武器 {} ({}, {:.0}%) | AR {} (有效 {:.0}) | 韧性基准 {:.1} | {}",
            self.rune_level,
            self.raw_weapon_id,
            self.upgrade_label(),
            self.upgrade_ratio * 100.0,
            self.active_weapon_ar,
            self.effective_ar,
            self.weapon_base_poise,
            dlc_tag,
        )
    }
}

/// Pure helper: parse `(upgrade_level, is_somber, upgrade_ratio)` from raw weapon ID & `max_reinforce_level`.
pub fn parse_weapon_upgrade_info(raw_weapon_id: i32, max_reinforce_level: u8) -> (u8, bool, f32) {
    if raw_weapon_id <= 0 || is_unarmed_weapon_id(raw_weapon_id) {
        return (0, false, 0.0);
    }
    let raw_plus = ((raw_weapon_id as u32) % 100) as u8;
    if max_reinforce_level == 0 {
        return (raw_plus.min(25), false, 0.0);
    }
    let level = raw_plus.min(max_reinforce_level);
    let is_somber = max_reinforce_level <= 10;
    let ratio = (level as f32 / max_reinforce_level as f32).clamp(0.0, 1.0);
    (level, is_somber, ratio)
}

/// Pure helper: map active `ChrAsmSlot` to the exact corresponding `PlayerDataAttackRating` entry.
#[inline]
pub fn select_active_slot_ar(ar: &PlayerDataAttackRating, slot: ChrAsmSlot) -> i32 {
    match slot {
        ChrAsmSlot::WeaponLeft1 => ar.left_armament_primary,
        ChrAsmSlot::WeaponRight1 => ar.right_armament_primary,
        ChrAsmSlot::WeaponLeft2 => ar.left_armament_secondary,
        ChrAsmSlot::WeaponRight2 => ar.right_armament_secondary,
        ChrAsmSlot::WeaponLeft3 => ar.left_armament_tertiary,
        ChrAsmSlot::WeaponRight3 => ar.right_armament_tertiary,
        _ => ar.right_armament_primary,
    }
}

/// Pure helper: identify Shadow of the Erdtree DLC map areas from `BlockId::area()`.
///
/// Verified ER 1.16 map area ranges:
/// - `61`: Land of Shadow open world (`m61_*`, base game overworld is `60`)
/// - `20..=29`: DLC legacy dungeons (Belurat/Enir-Ilim `20`, Shadow Keep `21`, Castle Ensis `22`,
///   Stone Coffin Fissure `25`, Midra's Manse `28`, etc.)
/// - `40..=43`: DLC catacombs / caves / forges (`m40..m43`, base game mini-dungeons are `30..=39`)
#[inline]
pub const fn is_dlc_map_area(map_area: u8) -> bool {
    map_area == 61 || (map_area >= 20 && map_area <= 29) || (map_area >= 40 && map_area <= 43)
}

/// Pure helper: resolve active Scadutree Blessing damage multiplier (`1.00` outside DLC).
pub fn resolve_scadutree_damage_mult(
    scadutree_blessing: u8,
    in_dlc_realm: bool,
    live_speffect_rate: Option<f32>,
) -> f32 {
    if !in_dlc_realm {
        return 1.0;
    }
    if let Some(rate) = live_speffect_rate {
        if rate.is_finite() && rate >= 1.0 && rate <= 3.0 {
            return rate;
        }
    }
    let idx = (scadutree_blessing as usize).min(SCADUTREE_DAMAGE_TABLE.len() - 1);
    SCADUTREE_DAMAGE_TABLE[idx]
}

/// Pure helper: compute effective cross-job baseline AR without double-counting Scadutree Blessing.
///
/// When `active_weapon_ar` is a valid live reading from `PlayerGameData::attack_rating`, ER has
/// ALREADY baked weapon upgrade, stat scaling, active AR talismans/buffs, and DLC Scadutree Blessing
/// into `active_weapon_ar`. Only the fallback path (unarmed/unreadable AR) scales by `scadutree_mult`.
pub fn compute_effective_build_ar(
    active_weapon_ar: i32,
    rune_level: u32,
    scadutree_damage_mult: f32,
) -> f32 {
    if active_weapon_ar > 40 && active_weapon_ar < 8000 {
        active_weapon_ar as f32
    } else {
        let base = resolve_baseline_attack_rating(0, rune_level);
        let mult = if scadutree_damage_mult.is_finite() && scadutree_damage_mult >= 1.0 {
            scadutree_damage_mult.clamp(1.0, 3.0)
        } else {
            1.0
        };
        (base * mult).clamp(135.0, 2500.0)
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

/// Read-only poll of `PlayerBuildSnapshot` with loading/cutscene freeze protection.
///
/// If `!game.in_world || game.loading_or_cutscene`, returns the previous snapshot marked
/// `frozen_during_loading = true` without dereferencing transient game pointers.
pub fn poll_player_build_snapshot(
    game: &GameSnapshot,
    previous: &PlayerBuildSnapshot,
) -> PlayerBuildSnapshot {
    if !game.in_world || game.loading_or_cutscene {
        let mut frozen = *previous;
        frozen.frozen_during_loading = true;
        return frozen;
    }
    let res = panic::catch_unwind(AssertUnwindSafe(|| unsafe {
        read_live_player_build_inner()
    }));
    match res {
        Ok(Some(mut snap)) => {
            snap.unlock_all_skills = previous.unlock_all_skills;
            snap.sim_rl_override = previous.sim_rl_override;
            snap
        }
        Ok(None) | Err(_) => {
            let mut keep = *previous;
            keep.frozen_during_loading = false;
            keep
        }
    }
}

unsafe fn read_live_player_build_inner() -> Option<PlayerBuildSnapshot> {
    let gdm = GameDataMan::instance().ok()?;
    let pgd = safe_owned_ref(ptr::addr_of!(gdm.main_player_game_data))?;

    let rune_level = pgd.level.clamp(1, 713);
    let scadutree_blessing = pgd.scadutree_blessing.min(20);

    // 1. Resolve active weapon slot identically to `weapon_detect.rs`
    let chr_asm = &pgd.equipment.chr_asm;
    let arm_style_raw =
        ptr::read_unaligned(ptr::addr_of!(chr_asm.equipment.arm_style) as *const u32);
    let active_slot = match arm_style_raw {
        2 => match chr_asm.equipment.selected_slots.left_weapon_slot {
            0 => ChrAsmSlot::WeaponLeft1,
            1 => ChrAsmSlot::WeaponLeft2,
            2 => ChrAsmSlot::WeaponLeft3,
            _ => ChrAsmSlot::WeaponLeft1,
        },
        0 | 1 | 3 => chr_asm.equipment.active_weapon_slot(ChrAsmHand::Right),
        _ => ChrAsmSlot::WeaponRight1,
    };
    let active_slot_idx = active_slot as usize;
    let raw_weapon_id = chr_asm
        .equipment_param_ids
        .get(active_slot_idx)
        .copied()
        .unwrap_or(-1);
    let candidates = normalize_weapon_param_candidates(raw_weapon_id);
    let mut normalized_weapon_id = candidates.map(|c| c[0]).unwrap_or(0);

    // Exact active-slot Attack Rating (fallback to right primary if secondary slot reads 0)
    let mut active_weapon_ar = select_active_slot_ar(&pgd.attack_rating, active_slot);
    if active_weapon_ar <= 0 {
        active_weapon_ar = pgd.attack_rating.right_armament_primary;
    }

    // 2. Read `EquipParamWeapon` + `ReinforceParamWeapon` for Normal (+25) vs Somber (+10) & base poise
    let mut wep_type = WEP_TYPE_NONE;
    let mut max_upgrade_level: u8 = 25;
    let mut weapon_base_poise: f32 = DEFAULT_WEAPON_BASE_POISE;

    if let Some(cands) = candidates {
        if !is_unarmed_weapon_id(raw_weapon_id) {
            if let Ok(repo) = SoloParamRepository::instance() {
                if let Some(wep_file) = safe_solo_param_file::<EquipParamWeapon>(repo) {
                    let mut matched_row = None;
                    for cid in cands {
                        if let Some(row) = wep_file.get_row_by_id::<EQUIP_PARAM_WEAPON_ST>(cid) {
                            normalized_weapon_id = cid;
                            matched_row = Some(row);
                            break;
                        }
                    }
                    if let Some(wrow) = matched_row {
                        wep_type = wrow.wep_type();
                        let base_sa = wrow.sa_weapon_damage();
                        if base_sa.is_finite() && base_sa > 0.5 && base_sa < 200.0 {
                            weapon_base_poise = base_sa;
                        }
                        let reinforce_type = wrow.reinforce_type_id();
                        if reinforce_type >= 0 {
                            if let Some(rf_file) = safe_solo_param_file::<ReinforceParamWeapon>(repo)
                            {
                                let base_rf_id = reinforce_type as u32;
                                if let Some(rf0) =
                                    rf_file.get_row_by_id::<REINFORCE_PARAM_WEAPON_ST>(base_rf_id)
                                {
                                    max_upgrade_level = rf0.max_reinforce_level();
                                }
                                let plus =
                                    ((raw_weapon_id as u32) % 100).min(max_upgrade_level as u32);
                                if let Some(rf_cur) = rf_file
                                    .get_row_by_id::<REINFORCE_PARAM_WEAPON_ST>(base_rf_id + plus)
                                {
                                    let sa_rate = rf_cur.sa_weapon_atk_rate();
                                    if sa_rate.is_finite() && sa_rate > 0.1 && sa_rate < 5.0 {
                                        weapon_base_poise *= sa_rate;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let (upgrade_level, is_somber, upgrade_ratio) =
        parse_weapon_upgrade_info(raw_weapon_id, max_upgrade_level);

    // 3. Detect Shadow of the Erdtree DLC realm & active Scadutree SpEffect (read-only)
    let mut in_dlc_realm = false;
    let mut live_speffect_rate: Option<f32> = None;

    if let Ok(world) = WorldChrMan::instance() {
        if let Some(player) = safe_opt_owned_ref(ptr::addr_of!(world.main_player)) {
            let map_area = player.chr_ins.block_id.area();
            in_dlc_realm = is_dlc_map_area(map_area);

            if let Some(sp_mgr) = safe_owned_ref(ptr::addr_of!(player.chr_ins.special_effect)) {
                // Safe bounded walk of active player SpEffects to detect live Scadutree SpEffect
                // (ER 1.16 Scadutree player buff IDs live in 200001..=200020 or 164001..=164020).
                for (steps, entry) in sp_mgr.entries().enumerate() {
                    if steps >= 128 {
                        break;
                    }
                    let pid = entry.param_id;
                    let is_scadu_id =
                        (200_001..=200_020).contains(&pid) || (164_001..=164_020).contains(&pid);
                    if is_scadu_id {
                        in_dlc_realm = true;
                        if let Some(pdata_ptr) = entry.param_data {
                            let raw_ptr = pdata_ptr.as_ptr() as usize;
                            if is_valid_user_ptr::<SP_EFFECT_PARAM_ST>(raw_ptr) {
                                let sp = &*(raw_ptr as *const SP_EFFECT_PARAM_ST);
                                let rate = sp.physics_attack_power_rate();
                                if rate.is_finite() && rate > 1.0 && rate <= 3.0 {
                                    live_speffect_rate = Some(rate);
                                    break;
                                }
                                let rate2 = sp.atk_enemy_dmg_correct_rate_physics();
                                if rate2.is_finite() && rate2 > 1.0 && rate2 <= 3.0 {
                                    live_speffect_rate = Some(rate2);
                                    break;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    let scadutree_damage_mult =
        resolve_scadutree_damage_mult(scadutree_blessing, in_dlc_realm, live_speffect_rate);
    let effective_ar = compute_equipped_build_ar(
        wep_type,
        active_weapon_ar,
        upgrade_ratio,
        rune_level,
        scadutree_damage_mult,
    );

    Some(PlayerBuildSnapshot {
        valid: true,
        rune_level,
        raw_weapon_id,
        normalized_weapon_id,
        wep_type,
        upgrade_level,
        max_upgrade_level,
        is_somber,
        upgrade_ratio,
        active_weapon_ar,
        effective_ar,
        weapon_base_poise,
        scadutree_blessing,
        in_dlc_realm,
        scadutree_damage_mult,
        frozen_during_loading: false,
        unlock_all_skills: false,
        sim_rl_override: 0,
    })
}

/// Catalysts report physical strike AR. Use the project's standard weapon AR endpoints
/// with reinforcement contributing 80% of the progression and RL 1–150 the other 20%.
fn compute_equipped_build_ar(
    wep_type: u16,
    physical_ar: i32,
    upgrade_ratio: f32,
    rune_level: u32,
    scadutree_damage_mult: f32,
) -> f32 {
    use crate::weapon_detect::{WEP_TYPE_SEAL, WEP_TYPE_STAFF};

    if !matches!(wep_type, WEP_TYPE_STAFF | WEP_TYPE_SEAL) {
        return compute_effective_build_ar(physical_ar, rune_level, scadutree_damage_mult);
    }

    let level_progress = (rune_level.clamp(1, 150) - 1) as f32 / 149.0;
    let progress = 0.8 * upgrade_ratio + 0.2 * level_progress;
    (133.0 + (580.0 - 133.0) * progress) * scadutree_damage_mult
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalyst_ar_tracks_every_reinforcement_for_both_upgrade_paths() {
        use crate::weapon_detect::{WEP_TYPE_SEAL, WEP_TYPE_STAFF};

        for (kind, weapon_id) in [(WEP_TYPE_SEAL, 34_000_000), (WEP_TYPE_STAFF, 33_000_000)] {
            for cap in [10, 25] {
                let mut previous = 0.0;
                for plus in 0..=cap {
                    let (_, _, ratio) =
                        parse_weapon_upgrade_info(weapon_id + i32::from(plus), cap);
                    let ar = compute_equipped_build_ar(kind, 25, ratio, 1, 1.0);
                    assert!(ar > previous);
                    assert!((ar - (133.0 + 357.6 * f32::from(plus) / f32::from(cap))).abs() < 0.001);
                    assert_eq!(ar, compute_equipped_build_ar(kind, 60, ratio, 1, 1.0));
                    previous = ar;
                }
                assert_eq!(compute_equipped_build_ar(kind, 60, 1.0, 150, 1.0), 580.0);
                assert!((compute_equipped_build_ar(kind, 60, 1.0, 713, 2.05) - 1189.0).abs() < 0.001);
            }
        }
        assert_eq!(compute_equipped_build_ar(WEP_TYPE_NONE, 300, 1.0, 150, 2.05), 300.0);
    }

    #[test]
    fn weapon_upgrade_normal_25_and_somber_10_normalize_cleanly() {
        // Standard Uchigatana +0, +12, +25
        assert_eq!(parse_weapon_upgrade_info(9_000_000, 25), (0, false, 0.0));
        let (lv12, somber12, r12) = parse_weapon_upgrade_info(9_000_012, 25);
        assert_eq!((lv12, somber12), (12, false));
        assert!((r12 - 0.48).abs() < 1e-4);
        assert_eq!(parse_weapon_upgrade_info(9_000_025, 25), (25, false, 1.0));

        // Somber Moonveil +0, +5, +10
        assert_eq!(parse_weapon_upgrade_info(9_020_000, 10), (0, true, 0.0));
        let (lv5, somber5, r5) = parse_weapon_upgrade_info(9_020_005, 10);
        assert_eq!((lv5, somber5), (5, true));
        assert!((r5 - 0.50).abs() < 1e-4);
        assert_eq!(parse_weapon_upgrade_info(9_020_010, 10), (10, true, 1.0));

        // Unarmed / invalid ID stays safely at 0
        assert_eq!(parse_weapon_upgrade_info(110_000, 25), (0, false, 0.0));
        assert_eq!(parse_weapon_upgrade_info(-1, 25), (0, false, 0.0));
    }

    #[test]
    fn scadutree_blessing_stays_neutral_outside_dlc_and_scales_inside_dlc() {
        // Base game Limgrave (area 60): Scadutree +20 MUST stay 1.00x!
        assert!(!is_dlc_map_area(60));
        assert!(!is_dlc_map_area(10));
        assert_eq!(resolve_scadutree_damage_mult(20, false, Some(2.05)), 1.0);

        // Land of Shadow DLC (area 61 / Shadow Keep 21): scales cleanly + prefers live SpEffect rate
        assert!(is_dlc_map_area(61));
        assert!(is_dlc_map_area(21));
        assert_eq!(resolve_scadutree_damage_mult(0, true, None), 1.0);
        assert!((resolve_scadutree_damage_mult(12, true, None) - 1.85).abs() < 1e-4);
        assert!((resolve_scadutree_damage_mult(20, true, None) - 2.05).abs() < 1e-4);
        assert!((resolve_scadutree_damage_mult(5, true, Some(1.30)) - 1.30).abs() < 1e-4);
    }

    #[test]
    fn effective_build_ar_avoids_double_counting_scadutree_and_freezes_on_loading() {
        // Live AR from PlayerGameData already includes Scadutree + talismans -> must NOT multiply again!
        assert!((compute_effective_build_ar(620, 120, 2.05) - 620.0).abs() < 1e-4);
        // Unarmed/fallback AR scales cleanly with RL & active DLC multiplier
        let base_fb = compute_effective_build_ar(0, 100, 1.0);
        let dlc_fb = compute_effective_build_ar(0, 100, 1.85);
        assert!(((dlc_fb / base_fb) - 1.85).abs() < 0.01);

        // Loading / cutscene freezes previous valid snapshot without dereferencing memory
        let prev = PlayerBuildSnapshot {
            valid: true,
            rune_level: 85,
            active_weapon_ar: 480,
            effective_ar: 480.0,
            ..Default::default()
        };
        let mut game = GameSnapshot::default();
        game.in_world = true;
        game.loading_or_cutscene = true;
        let frozen = poll_player_build_snapshot(&game, &prev);
        assert!(frozen.frozen_during_loading);
        assert_eq!(frozen.rune_level, 85);
        assert_eq!(frozen.active_weapon_ar, 480);
    }
}
