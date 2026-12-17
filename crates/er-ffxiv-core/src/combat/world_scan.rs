//! Gate c: 5-point friend/foe & 3D capsule world scanner (`WorldChrMan`).
//!
//! Enforces ALL 5 W02c safety filters before any character can enter geometric hit evaluation:
//! 1. Exclude main player & player's mount (`mount_handle` / `npc_id == 8000` Torrent).
//! 2. Strictly exclude friendly/neutral/summon/ghost characters via `team_type` + `ChrType`
//!    (never harms merchants, Melina, friendly NPCs, or Spirit Ashes).
//! 3. Exclude dead corpses (`hp <= 0 || death_flag()`).
//! 4. Respect invincibility (`is_invincible()`, `perfect_invincibility()`, throw invincibility,
//!    `disabled_hit()`, `character_disabled()`).
//! 5. Extract live 3D capsule `(pos, radius, height)` for vertical Y-axis overlap filtering.

use std::collections::HashSet;
use std::ptr;

use eldenring::cs::{
    ChrIns, ChrSet, ChrSetEntry, ChrType, FieldInsHandle, GameDataMan, ThrowNodeState, WorldChrMan,
};
use fromsoftware_shared::{FromStatic, OwnedPtr};
use glam::Vec3;

use crate::combat::profile::resolve_baseline_attack_rating;
use crate::combat::target::{
    is_valid_user_ptr, safe_opt_owned_ref, safe_owned_ref, TargetHandleKey,
};

pub(super) const MAX_SCANNED_TARGET_RADIUS_M: f32 = 8.0;
pub(super) const MAX_SCANNED_TARGET_HEIGHT_M: f32 = 15.0;

/// Pure snapshot of one verified, attackable hostile enemy capsule in the world.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScannedTarget {
    pub handle: TargetHandleKey,
    /// Ground root position (`CSChrPhysicsModule::position`).
    pub pos: Vec3,
    pub radius: f32,
    pub height: f32,
    pub hp: i32,
    pub is_locked: bool,
}

impl ScannedTarget {
    #[inline]
    pub fn center_pos(&self) -> Vec3 {
        self.pos + Vec3::Y * (self.height * 0.55).clamp(0.5, 3.0)
    }
}

/// Pure input struct for offline TDD verification of the 5-point safety filter.
#[derive(Debug, Clone, Copy)]
pub struct TargetSafetyInput {
    pub handle: TargetHandleKey,
    pub player_handle: TargetHandleKey,
    pub mount_handle: TargetHandleKey,
    pub npc_id: i32,
    pub team_type: u8,
    pub chr_type: ChrType,
    pub is_active: bool,
    pub hp: i32,
    pub death_flag: bool,
    pub is_invincible: bool,
    pub perfect_invincibility: bool,
    pub throw_invincible: bool,
    pub disabled_hit: bool,
    pub character_disabled: bool,
    pub is_locked_on_target: bool,
}

/// Authoritative Elden Ring 1.16 (SHA-256 `f9118fea...`) non-hostile / friendly / neutral / summon
/// `team_type` set extracted directly from the engine's static 78×78 `TeamRelation` matrix (`0x3b1cce0`):
/// - Allies / Player / Phantoms / Spirit Summons (`Player->t == Friend`): `1, 2, 4, 10, 23, 47`
/// - Non-targetable Neutrals / Ghosts (`Player->t == Neutral`): `0, 3, 5, 13, 14`
/// - Peaceful Friendly NPCs (`WhitePhantom->t == Neutral` & `t->Player == Friend`, e.g. Kale/Melina): `26, 28, 46`
pub const fn is_explicit_friendly_or_neutral_team(team_type: u8) -> bool {
    matches!(
        team_type,
        0 | 1 | 2 | 3 | 4 | 5 | 10 | 13 | 14 | 23 | 26 | 28 | 46 | 47
    )
}

/// Authoritative Elden Ring 1.16 hostile `team_type` check derived from `0x3b1cce0`:
/// Every valid team in `0..=77` where both `Player->t` and `t->Player` are `Enemy` or `Rival`
/// (covers all 64 enemy/boss/faction/beast/wildlife/undead/invader/hostile-NPC teams).
pub const fn is_hostile_team_type(team_type: u8) -> bool {
    team_type <= 77 && !is_explicit_friendly_or_neutral_team(team_type)
}

/// Pure `ChrType` filter: rejects local player, co-op phantoms, bloodstain/bonfire/message ghosts,
/// and friendly summoned NPCs.
pub const fn is_friendly_or_ghost_chr_type(chr_type: ChrType) -> bool {
    matches!(
        chr_type,
        ChrType::None
            | ChrType::Local
            | ChrType::WhitePhantom
            | ChrType::Ghost
            | ChrType::Ghost1
            | ChrType::GrayPhantom
            | ChrType::BloodstainGhost
            | ChrType::BonfireGhost
            | ChrType::MessageGhost
            | ChrType::BluePhantom
            | ChrType::WhiteSummonNpc
    )
}

/// Pure 5-point enemy safety filter (fully unit-testable offline).
pub fn passes_target_safety_filter(inp: &TargetSafetyInput) -> bool {
    // 1. Exclude invalid handles, player self, and player's mount (Torrent = npc_id 8000 / mount_handle)
    if !inp.handle.is_valid()
        || inp.handle == inp.player_handle
        || (inp.mount_handle.is_valid() && inp.handle == inp.mount_handle)
        || inp.npc_id == 8000
    {
        return false;
    }

    // 2. Exclude non-active, friendly/neutral/summon NPCs and ghosts
    if !inp.is_active || is_friendly_or_ghost_chr_type(inp.chr_type) {
        return false;
    }
    if is_explicit_friendly_or_neutral_team(inp.team_type) {
        return false;
    }
    // Require either an explicit hostile team_type OR (locked on by Elden Ring's own lock-on
    // system AND not in any friendly/neutral team).
    if !is_hostile_team_type(inp.team_type) && !inp.is_locked_on_target {
        return false;
    }

    // 3. Exclude dead corpses
    if inp.hp <= 0 || inp.death_flag {
        return false;
    }

    // 4. Respect invincibility / throw iframes / debug hit disable
    if inp.is_invincible
        || inp.perfect_invincibility
        || inp.throw_invincible
        || inp.disabled_hit
        || inp.character_disabled
    {
        return false;
    }

    true
}

/// Read player's live baseline attack rating (`PlayerGameData::attack_rating`) and mount handle.
pub fn read_player_combat_baseline() -> (f32, TargetHandleKey) {
    unsafe {
        if let Ok(gdm) = GameDataMan::instance() {
            if let Some(pgd) = safe_owned_ref(ptr::addr_of!(gdm.main_player_game_data)) {
                let ar = pgd
                    .attack_rating
                    .right_armament_primary
                    .max(pgd.attack_rating.right_armament_secondary)
                    .max(pgd.attack_rating.left_armament_primary);
                let baseline = resolve_baseline_attack_rating(ar, pgd.level);
                let mount = TargetHandleKey::from_handle(pgd.mount_handle);
                return (baseline, mount);
            }
        }
    }
    (160.0, TargetHandleKey::EMPTY)
}

/// Helper to scan a single `ChrSet<ChrIns>` safely with bounds and pointer checks.
unsafe fn scan_chr_set(
    chr_set: &ChrSet<ChrIns>,
    player_pos: Vec3,
    max_scan_dist_sq: f32,
    player_handle: TargetHandleKey,
    mount_handle: TargetHandleKey,
    locked_handle: TargetHandleKey,
    seen: &mut HashSet<TargetHandleKey>,
    out: &mut Vec<ScannedTarget>,
) {
    let cap = chr_set.capacity as usize;
    if cap == 0 || cap > 4096 {
        return;
    }
    let entries_raw = ptr::read_unaligned(ptr::addr_of!(chr_set.entries) as *const usize);
    if !is_valid_user_ptr::<ChrSetEntry<ChrIns>>(entries_raw) {
        return;
    }
    let entries = std::slice::from_raw_parts(entries_raw as *const ChrSetEntry<ChrIns>, cap);

    for entry in entries {
        let chr_raw = ptr::read_unaligned(ptr::addr_of!(entry.chr_ins) as *const usize);
        if !is_valid_user_ptr::<ChrIns>(chr_raw) {
            continue;
        }
        let chr = &*(chr_raw as *const ChrIns);
        let key = TargetHandleKey::from_handle(chr.field_ins_handle);
        if !key.is_valid() || !seen.insert(key) {
            continue;
        }

        let Some(modules) = safe_owned_ref(ptr::addr_of!(chr.modules)) else {
            continue;
        };
        let Some(data) = safe_owned_ref(ptr::addr_of!(modules.data)) else {
            continue;
        };
        let Some(physics) = safe_owned_ref(ptr::addr_of!(modules.physics)) else {
            continue;
        };

        let p = physics.position;
        if !(p.0.is_finite() && p.1.is_finite() && p.2.is_finite()) {
            continue;
        }
        let pos = Vec3::new(p.0, p.1, p.2);
        if pos.distance_squared(player_pos) > max_scan_dist_sq {
            continue;
        }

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

        let is_locked = locked_handle.is_valid() && key == locked_handle;
        let safety = TargetSafetyInput {
            handle: key,
            player_handle,
            mount_handle,
            npc_id: chr.npc_id,
            team_type: chr.team_type,
            chr_type: chr.chr_type,
            is_active: chr.chr_flags1c8.is_active(),
            hp: data.hp,
            death_flag: chr.chr_flags1c5.death_flag(),
            is_invincible: chr.chr_flags1c5.is_invincible(),
            perfect_invincibility,
            throw_invincible,
            disabled_hit: chr.debug_flags.disabled_hit(),
            character_disabled: chr.debug_flags.character_disabled(),
            is_locked_on_target: is_locked,
        };

        if !passes_target_safety_filter(&safety) {
            continue;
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

        out.push(ScannedTarget {
            handle: key,
            pos,
            radius: raw_r.clamp(0.2, MAX_SCANNED_TARGET_RADIUS_M),
            height: raw_h.clamp(0.4, MAX_SCANNED_TARGET_HEIGHT_M),
            hp: data.hp,
            is_locked,
        });
    }
}

/// Scan `WorldChrMan` (`chr_sets` + `open_field_chr_set`) for nearby hostile target capsules
/// within `max_radius_meters` of `player_pos`, excluding spirit summons/Torrent/friendly NPCs/dead/invincible.
pub fn scan_hostile_targets(
    player_pos: Vec3,
    max_radius_meters: f32,
    locked_handle: TargetHandleKey,
    mount_handle: TargetHandleKey,
) -> Vec<ScannedTarget> {
    let mut out = Vec::with_capacity(32);
    let max_dist_sq = max_radius_meters * max_radius_meters;

    unsafe {
        let Ok(world) = WorldChrMan::instance() else {
            return out;
        };
        let Some(player) = safe_opt_owned_ref(ptr::addr_of!(world.main_player)) else {
            return out;
        };
        let player_handle = TargetHandleKey::from_handle(player.chr_ins.field_ins_handle);

        // Pre-seed `seen` with player, mount, and summon_buddy_chr_set handles so Spirit Ashes
        // and Torrent are unconditionally excluded even if also referenced elsewhere.
        let mut seen: HashSet<TargetHandleKey> = HashSet::with_capacity(64);
        seen.insert(player_handle);
        if mount_handle.is_valid() {
            seen.insert(mount_handle);
        }
        // Exclude all characters in `summon_buddy_chr_set` (Spirit Ashes + Torrent) and `ghost_chr_set`.
        for excluded_set in [&world.summon_buddy_chr_set, &world.ghost_chr_set] {
            let cap = excluded_set.capacity as usize;
            if cap > 0 && cap <= 512 {
                let entries_raw =
                    ptr::read_unaligned(ptr::addr_of!(excluded_set.entries) as *const usize);
                if is_valid_user_ptr::<ChrSetEntry<ChrIns>>(entries_raw) {
                    let entries = std::slice::from_raw_parts(
                        entries_raw as *const ChrSetEntry<ChrIns>,
                        cap,
                    );
                    for e in entries {
                        let chr_raw = ptr::read_unaligned(ptr::addr_of!(e.chr_ins) as *const usize);
                        if is_valid_user_ptr::<ChrIns>(chr_raw) {
                            let c = &*(chr_raw as *const ChrIns);
                            seen.insert(TargetHandleKey::from_handle(c.field_ins_handle));
                        }
                    }
                }
            }
        }

        // 1. Scan `open_field_chr_set.base`
        scan_chr_set(
            &world.open_field_chr_set.base,
            player_pos,
            max_dist_sq,
            player_handle,
            mount_handle,
            locked_handle,
            &mut seen,
            &mut out,
        );

        // 1b. Scan `debug_chr_set` (standalone `[F7]` FFXIV Oriental Striking Dummy `c4351`)
        scan_chr_set(
            &world.debug_chr_set,
            player_pos,
            max_dist_sq,
            player_handle,
            mount_handle,
            locked_handle,
            &mut seen,
            &mut out,
        );

        // 2. Scan all valid `chr_sets[0..196]`
        for set_opt in &world.chr_sets {
            if let Some(chr_set) =
                safe_opt_owned_ref(set_opt as *const Option<OwnedPtr<ChrSet<ChrIns>>>)
            {
                scan_chr_set(
                    chr_set,
                    player_pos,
                    max_dist_sq,
                    player_handle,
                    mount_handle,
                    locked_handle,
                    &mut seen,
                    &mut out,
                );
            }
        }
    }

    out
}

/// Helper to check whether a `FieldInsHandle` currently resolves to a live, hostile enemy
/// (used by Gate d Third Eye to verify `PlayerIns::last_hit_by` came from a hostile enemy,
/// rejecting falls/poison/self-damage).
pub fn is_handle_hostile_enemy(handle: FieldInsHandle) -> bool {
    if handle.is_empty() {
        return false;
    }
    unsafe {
        let Ok(world) = WorldChrMan::instance() else {
            return false;
        };
        let Some(player) = safe_opt_owned_ref(ptr::addr_of!(world.main_player)) else {
            return false;
        };
        if handle == player.chr_ins.field_ins_handle {
            return false;
        }
        let Some(chr) = crate::combat::target::safe_resolve_chr_ins(world, handle) else {
            return false;
        };
        if chr.npc_id == 8000 || is_friendly_or_ghost_chr_type(chr.chr_type) {
            return false;
        }
        !is_explicit_friendly_or_neutral_team(chr.team_type)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_enemy_input() -> TargetSafetyInput {
        TargetSafetyInput {
            handle: TargetHandleKey {
                selector_raw: 0x1010_0005,
                block_id_raw: 100,
            },
            player_handle: TargetHandleKey {
                selector_raw: 0x1000_0001,
                block_id_raw: 100,
            },
            mount_handle: TargetHandleKey {
                selector_raw: 0x1001_0002,
                block_id_raw: 100,
            },
            npc_id: 4310,
            team_type: 6, // Enemy
            chr_type: ChrType::Npc,
            is_active: true,
            hp: 300,
            death_flag: false,
            is_invincible: false,
            perfect_invincibility: false,
            throw_invincible: false,
            disabled_hit: false,
            character_disabled: false,
            is_locked_on_target: false,
        }
    }

    #[test]
    fn five_point_safety_filter_passes_valid_hostile_and_blocks_all_unsafe_categories() {
        let valid = base_enemy_input();
        assert!(passes_target_safety_filter(&valid));

        // 1. Player self & Torrent mount excluded
        let mut self_hit = valid;
        self_hit.handle = valid.player_handle;
        assert!(!passes_target_safety_filter(&self_hit));

        let mut mount_hit = valid;
        mount_hit.handle = valid.mount_handle;
        assert!(!passes_target_safety_filter(&mount_hit));

        let mut torrent_id = valid;
        torrent_id.npc_id = 8000;
        assert!(!passes_target_safety_filter(&torrent_id));

        // 2. Friendly / Neutral NPCs, Merchants, Spirit Summons, Ghosts strictly excluded
        //    (verified against Elden Ring 1.16 static 78x78 TeamRelation matrix at 0x3b1cce0)
        for safe_team in [0u8, 1, 2, 3, 4, 5, 10, 13, 14, 23, 26, 28, 46, 47] {
            let mut friendly = valid;
            friendly.team_type = safe_team;
            friendly.is_locked_on_target = true; // Even if somehow locked, never harm friendly teams!
            assert!(
                !passes_target_safety_filter(&friendly),
                "friendly/neutral team_type={safe_team} must be blocked"
            );
        }
        for safe_chr_type in [
            ChrType::Local,
            ChrType::WhitePhantom,
            ChrType::Ghost,
            ChrType::WhiteSummonNpc,
            ChrType::MessageGhost,
        ] {
            let mut ghost = valid;
            ghost.chr_type = safe_chr_type;
            assert!(!passes_target_safety_filter(&ghost));
        }

        // 3. Dead corpses excluded
        let mut zero_hp = valid;
        zero_hp.hp = 0;
        assert!(!passes_target_safety_filter(&zero_hp));

        let mut death_flagged = valid;
        death_flagged.death_flag = true;
        assert!(!passes_target_safety_filter(&death_flagged));

        // 4. Invincibility & throw iframes respected
        let mut inv = valid;
        inv.is_invincible = true;
        assert!(!passes_target_safety_filter(&inv));

        let mut perf_inv = valid;
        perf_inv.perfect_invincibility = true;
        assert!(!passes_target_safety_filter(&perf_inv));

        let mut throw_inv = valid;
        throw_inv.throw_invincible = true;
        assert!(!passes_target_safety_filter(&throw_inv));

        let mut no_hit = valid;
        no_hit.disabled_hit = true;
        assert!(!passes_target_safety_filter(&no_hit));

        // Boss (7), Enemy factions (6, 8, 18, 24, 33, 48, 50), and HostileAlly (9) pass cleanly
        for hostile_team in [6u8, 7, 8, 9, 18, 24, 33, 48, 50] {
            let mut foe = valid;
            foe.team_type = hostile_team;
            assert!(
                passes_target_safety_filter(&foe),
                "hostile team_type={hostile_team} must pass"
            );
        }
    }
}
