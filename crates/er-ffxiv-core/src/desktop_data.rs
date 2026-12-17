//! Cross-job 100% read-only Elden Ring desktop immersion data layer (`W08a` Gate a).
//!
//! **Strict Red Line #7 & #9 Compliance**:
//! - ZERO memory writes to `PlayerGameData`, `EquipGameData`, `ChrAsm`, or save files.
//! - ZERO MinHooks; ZERO `job-samurai` dependency.
//! - Per-hop user-space pointer validation + `catch_unwind` + loading/cutscene freeze.
//! - Native localized CN item names resolved directly from Elden Ring 1.16 `MsgRepositoryImp`
//!   64-bit FMG tables (verified against `eldenring.exe` `0x00d12c00..0x00d14200`) with bounded cache.

use std::collections::{HashMap, HashSet};
use std::mem::align_of;
use std::panic::{self, AssertUnwindSafe};
use std::ptr;
use std::sync::{Mutex, OnceLock};

use eldenring::cs::{
    ChrAsmHand, ChrAsmSlot, ChrIns, ChrSetEntry, ChrType, EquipInventoryDataListEntry,
    EquipParamGoods, GameDataMan, InventoryItemsData, ItemCategory, ItemId, MsgRepositoryImp,
    PlayerGameData, PlayerIns, SoloParamRepository, WorldChrMan,
};
use eldenring::param::EQUIP_PARAM_GOODS_ST;
use fromsoftware_shared::{FromStatic, MaybeEmpty, OwnedPtr};
use glam::Vec3;

use crate::combat::target::{
    lookup_fmg_entry_raw, resolve_chr_display_name, TargetHandleKey,
};
use crate::game_state::GameSnapshot;
use crate::native_items::{classify_goods_param, QuickBarSnapshot, QuickItemKind, QuickItemSlot};
use crate::weapon_detect::{
    is_unarmed_weapon_id, normalize_weapon_param_candidates, safe_solo_param_file,
};

/// Verified Elden Ring 1.16 FMG category quadruples `[patch, base, dlc01, dlc02]`
/// extracted directly from `eldenring.exe` (`RVA 0x00d12c64..0x00d141b4`).
pub const GOODS_NAME_FMG_CATEGORIES: [usize; 4] = [0x6F, 0x0A, 0x13F, 0x1A3];
pub const WEAPON_NAME_FMG_CATEGORIES: [usize; 4] = [0x73, 0x0B, 0x136, 0x19A];
pub const PROTECTOR_NAME_FMG_CATEGORIES: [usize; 4] = [0x75, 0x0C, 0x139, 0x19D];
pub const ACCESSORY_NAME_FMG_CATEGORIES: [usize; 4] = [0x71, 0x0D, 0x13C, 0x1A0];

/// Upper bound on cached localized item names across all 4 FMG categories.
const MAX_ITEM_NAME_CACHE: usize = 1024;
/// Upper bound on displayed read-only inventory consumables.
pub const MAX_INVENTORY_CONSUMABLES: usize = 120;
/// Upper bound on displayed party allies (Spirit Ashes + friendly NPC summons).
pub const MAX_PARTY_ALLIES: usize = crate::combat::party::PARTY_SIZE - 1;

#[derive(Clone, Copy)]
enum AllySource {
    TestSpirit,
    SpiritAsh,
    Summon(*const PlayerIns),
}

#[derive(Clone, Copy)]
pub(crate) struct PartyAllySlot {
    pub chr: *mut ChrIns,
    handle: TargetHandleKey,
    source: AllySource,
}

impl PartyAllySlot {
    unsafe fn new(chr: *mut ChrIns, source: AllySource) -> Self {
        Self { chr, handle: TargetHandleKey::from_handle((*chr).field_ins_handle), source }
    }
}

fn unique_ally_slots(
    test: Option<PartyAllySlot>,
    candidates: impl Iterator<Item = PartyAllySlot>,
    player: TargetHandleKey,
) -> impl Iterator<Item = PartyAllySlot> {
    let mut seen = HashSet::new();
    test.into_iter()
        .chain(candidates)
        .filter(move |slot| slot.handle.is_valid() && slot.handle != player && seen.insert(slot.handle))
}

/// Shared candidate order for the four displayed and simulated ally slots. Consumers validate
/// modules and range before filling the slots. The simulation also restores buffs on evicted allies.
pub(crate) unsafe fn party_ally_chr_slots(world: &WorldChrMan) -> impl Iterator<Item = PartyAllySlot> + '_ {
    unsafe fn entries<T>(set: &eldenring::cs::ChrSet<T>, limit: usize) -> &[ChrSetEntry<T>]
    where
        T: fromsoftware_shared::Subclass<ChrIns> + 'static,
    {
        let count = (set.capacity as usize).min(limit);
        let raw = ptr::read_unaligned(ptr::addr_of!(set.entries) as *const usize);
        if count == 0 || !crate::combat::target::is_valid_user_ptr::<ChrSetEntry<T>>(raw) {
            return &[];
        }
        std::slice::from_raw_parts(raw as *const ChrSetEntry<T>, count)
    }

    let buddies = entries(&world.summon_buddy_chr_set, 64).iter().filter_map(|entry| {
        let raw = ptr::read_unaligned(ptr::addr_of!(entry.chr_ins) as *const usize);
        if !crate::combat::target::is_valid_user_ptr::<ChrIns>(raw) {
            return None;
        }
        let chr = &*(raw as *const ChrIns);
        (chr.npc_id != 8000 && chr.chr_flags1c8.is_active())
            .then(|| PartyAllySlot::new(raw as *mut ChrIns, AllySource::SpiritAsh))
    });
    let summons = entries(&world.player_chr_set, 16).iter().filter_map(|entry| {
        let raw = ptr::read_unaligned(ptr::addr_of!(entry.chr_ins) as *const usize);
        if !crate::combat::target::is_valid_user_ptr::<PlayerIns>(raw) {
            return None;
        }
        let chr = &(*(raw as *const PlayerIns)).chr_ins;
        (chr.chr_flags1c8.is_active()
            && matches!(chr.chr_type, ChrType::WhitePhantom | ChrType::WhiteSummonNpc | ChrType::BluePhantom))
            .then(|| PartyAllySlot::new(ptr::addr_of!(*chr).cast_mut(), AllySource::Summon(raw as *const PlayerIns)))
    });
    let test = crate::combat::test_spirit::live_slot(world)
        .map(|raw| PartyAllySlot::new(raw, AllySource::TestSpirit));
    let player = safe_opt_owned_ref(ptr::addr_of!(world.main_player))
        .map_or(TargetHandleKey::EMPTY, |p| TargetHandleKey::from_handle(p.chr_ins.field_ins_handle));
    unique_ally_slots(test, buddies.chain(summons), player)
}
/// Number of top custom reference slots on the right-side quick-item bar.
pub const QUICK_BAR_REF_SLOT_COUNT: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ItemNameCategory {
    Goods,
    Weapon,
    Protector,
    Accessory,
}

impl ItemNameCategory {
    #[inline]
    pub const fn fmg_categories(self) -> [usize; 4] {
        match self {
            Self::Goods => GOODS_NAME_FMG_CATEGORIES,
            Self::Weapon => WEAPON_NAME_FMG_CATEGORIES,
            Self::Protector => PROTECTOR_NAME_FMG_CATEGORIES,
            Self::Accessory => ACCESSORY_NAME_FMG_CATEGORIES,
        }
    }
}

static ITEM_NAME_CACHE: OnceLock<Mutex<HashMap<(ItemNameCategory, u32), Option<String>>>> =
    OnceLock::new();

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

/// Pure read-only lookup of a localized item name directly from Elden Ring's in-memory
/// `MsgRepositoryImp` (`[patch, base, dlc01, dlc02]`), cached in a bounded map (`<= 1024`).
pub fn lookup_item_fmg_name(cat: ItemNameCategory, msg_id: u32) -> Option<String> {
    if msg_id == 0 {
        return None;
    }
    let cache = ITEM_NAME_CACHE.get_or_init(|| Mutex::new(HashMap::with_capacity(128)));
    if let Ok(guard) = cache.lock() {
        if let Some(cached) = guard.get(&(cat, msg_id)) {
            return cached.clone();
        }
    }

    let resolved = panic::catch_unwind(AssertUnwindSafe(|| unsafe {
        lookup_item_fmg_name_live(cat, msg_id)
    }))
    .ok()
    .flatten();

    if let Ok(mut guard) = cache.lock() {
        if guard.len() >= MAX_ITEM_NAME_CACHE {
            guard.clear();
        }
        guard.insert((cat, msg_id), resolved.clone());
    }
    resolved
}

unsafe fn lookup_item_fmg_name_live(cat: ItemNameCategory, msg_id: u32) -> Option<String> {
    let Ok(repo) = MsgRepositoryImp::instance() else {
        return None;
    };
    let repo_addr = repo as *const MsgRepositoryImp as usize;
    if !is_valid_user_ptr::<usize>(repo_addr) {
        return None;
    }
    let categories_ptr = ptr::read_unaligned((repo_addr + 0x08) as *const usize);
    let version_count = ptr::read_unaligned((repo_addr + 0x10) as *const u32);
    let category_count = ptr::read_unaligned((repo_addr + 0x14) as *const u32);
    if version_count == 0
        || version_count > 64
        || category_count == 0
        || category_count > 4096
        || !is_valid_user_ptr::<usize>(categories_ptr)
    {
        return None;
    }
    let ver0_ptr = ptr::read_unaligned(categories_ptr as *const usize);
    if !is_valid_user_ptr::<usize>(ver0_ptr) {
        return None;
    }

    for fmg_cat in cat.fmg_categories() {
        if fmg_cat >= category_count as usize {
            continue;
        }
        let fmg_base = ptr::read_unaligned((ver0_ptr + fmg_cat * 8) as *const usize);
        if let Some(name) = lookup_fmg_entry_raw(fmg_base, msg_id) {
            return Some(name);
        }
    }
    None
}

/// Resolve a localized CN Goods name with clean fallback to `QuickItemKind::label_cn()`.
pub fn lookup_goods_display_name(param_id: u32, kind: QuickItemKind) -> String {
    if param_id == 0 {
        return kind.label_cn().to_string();
    }
    lookup_item_fmg_name(ItemNameCategory::Goods, param_id)
        .unwrap_or_else(|| match kind {
            QuickItemKind::OtherGoods => format!("道具 #{param_id}"),
            _ => kind.label_cn().to_string(),
        })
}

/// Resolve a localized CN Weapon name (strips upgrade/infusion suffix via candidate normalization).
pub fn lookup_weapon_display_name(raw_weapon_id: i32) -> (String, u8) {
    if raw_weapon_id <= 0 || is_unarmed_weapon_id(raw_weapon_id) {
        return ("徒手 / 空槽".to_string(), 0);
    }
    let upgrade = ((raw_weapon_id as u32) % 100).min(25) as u8;
    if let Some(cands) = normalize_weapon_param_candidates(raw_weapon_id) {
        for cid in cands {
            if let Some(name) = lookup_item_fmg_name(ItemNameCategory::Weapon, cid) {
                return (name, upgrade);
            }
        }
    }
    let base = (raw_weapon_id as u32 / 100) * 100;
    if let Some(name) = lookup_item_fmg_name(ItemNameCategory::Weapon, base) {
        return (name, upgrade);
    }
    (format!("武器 #{raw_weapon_id}"), upgrade)
}

/// Extract a clean UTF-8 player name from `PlayerGameData::character_name: [u16; 17]`.
pub fn decode_utf16_character_name(raw: &[u16]) -> String {
    let end = raw.iter().position(|&c| c == 0).unwrap_or(raw.len());
    let decoded = String::from_utf16_lossy(&raw[..end]).trim().to_string();
    if decoded.is_empty() {
        "褪色者".to_string()
    } else {
        decoded
    }
}

/// Pure classifier selecting usable quick-bar consumables & Spirit Ashes from `EquipParamGoods.goods_type`.
///
/// Verified Elden Ring `EquipParamGoods.goodsType`:
/// - `0`: Normal consumable / Flask / Grease / Bolus / Throwable / Rune
/// - `2`: Crafting material (excluded from quick-bar consumable tab)
/// - `3`: Remembrance / Great Rune / Spirit Ash / Reusable tool (`5` = Spirit Ash, `7` = Flask/Physick, `12`/`13` = Reusable/Multiplay)
/// - `1`: Key item (excluded)
/// - `8`/`9`/`10`/`11`/`14`/`15`: Info notes, gestures, cookbook, whetblade, tears (excluded)
#[inline]
pub const fn is_quickbar_eligible_goods_type(goods_type: u8) -> bool {
    matches!(goods_type, 0 | 5 | 7 | 12 | 13)
}

/// Read-only 8-attribute character stats snapshot.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PlayerAttributesSnapshot {
    pub vigor: u32,
    pub mind: u32,
    pub endurance: u32,
    pub strength: u32,
    pub dexterity: u32,
    pub intelligence: u32,
    pub faith: u32,
    pub arcane: u32,
    pub eff_vigor: u32,
    pub eff_mind: u32,
    pub eff_endurance: u32,
    pub eff_strength: u32,
    pub eff_dexterity: u32,
    pub eff_intelligence: u32,
    pub eff_faith: u32,
    pub eff_arcane: u32,
}

/// Read-only snapshot of a single equipped gear slot (weapon, armor, or talisman).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EquippedGearSlot {
    pub slot_label_cn: &'static str,
    pub param_id: u32,
    pub name_cn: String,
    pub upgrade_level: u8,
    pub attack_rating: i32,
    pub is_equipped: bool,
    pub is_active: bool,
}

/// Read-only snapshot of the player's currently equipped weapons, armor, and talismans.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EquippedGearSnapshot {
    pub right_weapons: [EquippedGearSlot; 3],
    pub left_weapons: [EquippedGearSlot; 3],
    pub armor: [EquippedGearSlot; 4],
    pub talismans: [EquippedGearSlot; 4],
}

/// Read-only snapshot of one consumable item owned in the player's inventory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InventoryConsumableItem {
    pub raw_item_id: u32,
    pub param_id: u32,
    pub name_cn: String,
    pub kind: QuickItemKind,
    pub quantity: u32,
    pub usable: bool,
    /// `Some(0..10)` if currently equipped in Elden Ring's native 10-slot quick bar.
    pub equipped_quick_slot: Option<usize>,
}

/// Read-only snapshot of one active friendly Spirit Ash or summoned NPC ally.
#[derive(Debug, Clone, PartialEq)]
pub struct PartyAllySnapshot {
    pub handle: TargetHandleKey,
    pub npc_id: i32,
    pub display_name: String,
    pub hp: i32,
    pub max_hp: i32,
    pub is_alive: bool,
    pub is_spirit_ash: bool,
    pub world_pos: Vec3,
    pub forward: Vec3,
    pub hit_radius: f32,
    pub hit_height: f32,
    pub distance_m: f32,
}

impl PartyAllySnapshot {
    #[inline]
    pub fn hp_fraction(&self) -> f32 {
        if self.max_hp <= 0 {
            0.0
        } else {
            (self.hp.max(0) as f32 / self.max_hp as f32).clamp(0.0, 1.0)
        }
    }
}

/// Lightweight radar blip consumed by the top-right `NaviMap` compass (`W08a` Gate c).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum CompassBlipKind {
    ActiveTarget,
    HostileEnemy,
    PartyAlly,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompassBlip {
    pub world_pos: Vec3,
    pub kind: CompassBlipKind,
    pub is_boss: bool,
}

/// Complete cross-job read-only player & party desktop snapshot (`W08a`).
#[derive(Debug, Clone, Default)]
pub struct PlayerDesktopSnapshot {
    pub valid: bool,
    pub character_name: String,
    pub rune_level: u32,
    pub rune_count: u32,
    pub hp: u32,
    pub max_hp: u32,
    pub fp: u32,
    pub max_fp: u32,
    pub stamina: u32,
    pub max_stamina: u32,
    pub scadutree_blessing: u8,
    pub revered_spirit_ash: u8,
    pub rune_arc_active: bool,
    pub poise: f32,
    pub max_equip_load: f32,
    pub damage_negation_physical: i32,
    pub attributes: PlayerAttributesSnapshot,
    pub gear: EquippedGearSnapshot,
    pub consumables: Vec<InventoryConsumableItem>,
    pub allies: Vec<PartyAllySnapshot>,
    pub frozen_during_loading: bool,
}

impl PlayerDesktopSnapshot {
    #[inline]
    pub fn hp_fraction(&self) -> f32 {
        if self.max_hp == 0 {
            0.0
        } else {
            (self.hp as f32 / self.max_hp as f32).clamp(0.0, 1.0)
        }
    }

    #[inline]
    pub fn fp_fraction(&self) -> f32 {
        if self.max_fp == 0 {
            0.0
        } else {
            (self.fp as f32 / self.max_fp as f32).clamp(0.0, 1.0)
        }
    }

    #[inline]
    pub fn stamina_fraction(&self) -> f32 {
        if self.max_stamina == 0 {
            0.0
        } else {
            (self.stamina as f32 / self.max_stamina as f32).clamp(0.0, 1.0)
        }
    }
}

/// Pure safe read-only reference-slot resolver for the 2x3 right-side Quick-Item Bar.
///
/// - Bottom row (indices 3, 4, 5): Crimson Flask, Cerulean Flask, Wondrous Physick (unchanged).
/// - Top row (indices 0, 1, 2): First honors user reference overrides (`ref_param_ids[0..3]`,
///   matched strictly against currently equipped native ER quick slots `qb.slots[0..10]`),
///   then auto-fills remaining empty top slots with any other equipped `OtherGoods`.
/// - **ZERO memory writes**: NEVER mutates Elden Ring's `EquipGameData`.
pub fn build_quick_bar_grid_with_refs(
    qb: &QuickBarSnapshot,
    ref_param_ids: &[u32; QUICK_BAR_REF_SLOT_COUNT],
) -> [Option<QuickItemSlot>; 6] {
    let mut grid = [None; 6];
    if !qb.valid {
        return grid;
    }

    if let Some(idx) = qb.crimson_slot {
        grid[3] = Some(qb.slots[idx]);
    }
    if let Some(idx) = qb.cerulean_slot {
        grid[4] = Some(qb.slots[idx]);
    }
    if let Some(idx) = qb.physick_slot {
        grid[5] = Some(qb.slots[idx]);
    }

    let mut used_er_slots = [false; 10];
    // 1. Place explicit user reference bindings first if currently present in ER's native 10 quick slots.
    for (g_idx, &ref_pid) in ref_param_ids.iter().enumerate() {
        if ref_pid == 0 {
            continue;
        }
        if let Some(found) = qb
            .slots
            .iter()
            .find(|s| s.kind != QuickItemKind::Empty && s.param_id == ref_pid)
        {
            grid[g_idx] = Some(*found);
            if found.slot_index < used_er_slots.len() {
                used_er_slots[found.slot_index] = true;
            }
        }
    }

    // 2. Fill remaining empty top-row slots with any equipped OtherGoods not already referenced.
    for slot in &qb.slots {
        if slot.kind != QuickItemKind::OtherGoods {
            continue;
        }
        if slot.slot_index < used_er_slots.len() && used_er_slots[slot.slot_index] {
            continue;
        }
        if let Some(free) = grid[0..3].iter_mut().find(|g| g.is_none()) {
            *free = Some(*slot);
            if slot.slot_index < used_er_slots.len() {
                used_er_slots[slot.slot_index] = true;
            }
        }
    }

    grid
}

/// Compute party join / defeat system log notices by comparing previous vs current ally snapshots
/// (pure function, unit-testable offline).
pub fn diff_party_ally_events(
    prev: &[PartyAllySnapshot],
    curr: &[PartyAllySnapshot],
) -> Vec<String> {
    let mut events = Vec::new();
    for c in curr {
        match prev.iter().find(|p| p.handle == c.handle) {
            None if c.is_alive => {
                let kind = if c.is_spirit_ash { "骨灰友灵" } else { "召唤友灵" };
                events.push(format!("{kind}「{}」加入了小队。", c.display_name));
            }
            Some(p) if p.is_alive && !c.is_alive => {
                events.push(format!("友灵「{}」已阵亡。", c.display_name));
            }
            _ => {}
        }
    }
    for p in prev {
        if p.is_alive && !curr.iter().any(|c| c.handle == p.handle) {
            events.push(format!("友灵「{}」已离开小队。", p.display_name));
        }
    }
    events
}

unsafe fn safe_normal_entries<'a>(
    items: &'a InventoryItemsData,
) -> Option<&'a [MaybeEmpty<EquipInventoryDataListEntry>]> {
    let head = ptr::read_unaligned(ptr::addr_of!(items.normal_items_head) as *const usize);
    let cap = items.normal_items_capacity as usize;
    if !is_valid_user_ptr::<EquipInventoryDataListEntry>(head) || cap == 0 || cap > 8192 {
        return None;
    }
    Some(std::slice::from_raw_parts(
        head as *const MaybeEmpty<EquipInventoryDataListEntry>,
        cap,
    ))
}

unsafe fn safe_key_entries<'a>(
    items: &'a InventoryItemsData,
) -> Option<&'a [MaybeEmpty<EquipInventoryDataListEntry>]> {
    let head = ptr::read_unaligned(ptr::addr_of!(items.key_items_accessor.head) as *const usize);
    let len_ptr =
        ptr::read_unaligned(ptr::addr_of!(items.key_items_accessor.length) as *const usize);
    let cap_hint = items.key_items_capacity as usize;
    let active_len = if is_valid_user_ptr::<u32>(len_ptr) {
        *(len_ptr as *const u32) as usize
    } else {
        0
    };
    let span = cap_hint.max(active_len);
    if !is_valid_user_ptr::<EquipInventoryDataListEntry>(head) || span == 0 || span > 8192 {
        return None;
    }
    Some(std::slice::from_raw_parts(
        head as *const MaybeEmpty<EquipInventoryDataListEntry>,
        span,
    ))
}

unsafe fn get_main_player_game_data<'a>() -> Option<&'a PlayerGameData> {
    if let Ok(gdm) = GameDataMan::instance() {
        if let Some(pgd) = safe_owned_ref(ptr::addr_of!(gdm.main_player_game_data)) {
            return Some(pgd);
        }
    }
    None
}

/// Poll fast per-frame player vitals (`HP / FP / Stamina`) + optional heavier gear/inventory/ally scan.
///
/// - Set `refresh_details = true` periodically (~6Hz) or when the Character/Inventory window is open.
/// - Strictly read-only, `catch_unwind`-wrapped, and frozen during loading/cutscenes.
pub fn poll_player_desktop_snapshot(
    game: &GameSnapshot,
    quick_bar: &QuickBarSnapshot,
    mount_handle: TargetHandleKey,
    previous: &PlayerDesktopSnapshot,
    refresh_details: bool,
) -> PlayerDesktopSnapshot {
    if !game.in_world || game.loading_or_cutscene {
        let mut frozen = previous.clone();
        frozen.frozen_during_loading = true;
        return frozen;
    }

    let res = panic::catch_unwind(AssertUnwindSafe(|| unsafe {
        read_live_desktop_inner(game, quick_bar, mount_handle, previous, refresh_details)
    }));

    match res {
        Ok(Some(snap)) => snap,
        Ok(None) | Err(_) => {
            let mut keep = previous.clone();
            keep.frozen_during_loading = false;
            keep
        }
    }
}

unsafe fn read_live_desktop_inner(
    game: &GameSnapshot,
    quick_bar: &QuickBarSnapshot,
    mount_handle: TargetHandleKey,
    previous: &PlayerDesktopSnapshot,
    refresh_details: bool,
) -> Option<PlayerDesktopSnapshot> {
    let pgd = get_main_player_game_data()?;

    let mut snap = if refresh_details || !previous.valid {
        PlayerDesktopSnapshot::default()
    } else {
        previous.clone()
    };

    snap.valid = true;
    snap.frozen_during_loading = false;
    if let Some((hp, max_hp, fp, max_fp, stamina, max_stamina)) =
        crate::demo_mode::read_main_player_live_vitals()
    {
        snap.hp = hp;
        snap.max_hp = max_hp.max(1);
        snap.fp = fp;
        snap.max_fp = max_fp;
        snap.stamina = stamina;
        snap.max_stamina = max_stamina;
    } else {
        snap.hp = pgd.current_hp;
        snap.max_hp = pgd.current_max_hp.max(1);
        snap.fp = pgd.current_fp;
        snap.max_fp = pgd.current_max_fp;
        snap.stamina = pgd.current_stamina;
        snap.max_stamina = pgd.current_max_stamina;
    }
    snap.rune_level = pgd.level.clamp(1, 713);
    snap.rune_count = pgd.rune_count;
    snap.scadutree_blessing = pgd.scadutree_blessing.min(20);
    snap.revered_spirit_ash = pgd.reversed_spirit_ash.min(10);
    snap.rune_arc_active = pgd.rune_arc_active || pgd.frontend_flags.rune_arc_active();
    snap.poise = if pgd.poise.is_finite() { pgd.poise } else { 0.0 };
    snap.max_equip_load = if pgd.max_equip_load.is_finite() {
        pgd.max_equip_load
    } else {
        0.0
    };
    snap.damage_negation_physical = pgd.damage_negation_physical;

    if refresh_details || !previous.valid {
        snap.character_name = decode_utf16_character_name(&pgd.character_name);
        snap.attributes = PlayerAttributesSnapshot {
            vigor: pgd.vigor,
            mind: pgd.mind,
            endurance: pgd.endurance,
            strength: pgd.strength,
            dexterity: pgd.dexterity,
            intelligence: pgd.intelligence,
            faith: pgd.faith,
            arcane: pgd.arcane,
            eff_vigor: pgd.effective_vigor,
            eff_mind: pgd.effective_mind,
            eff_endurance: pgd.effective_endurance,
            eff_strength: pgd.effective_strength,
            eff_dexterity: pgd.effective_dexterity,
            eff_intelligence: pgd.effective_intelligence,
            eff_faith: pgd.effective_faith,
            eff_arcane: pgd.effective_arcane,
        };
        snap.gear = read_equipped_gear_readonly(pgd);
        snap.consumables = read_inventory_consumables_readonly(pgd, quick_bar);
        snap.allies = scan_party_allies_readonly(game.player_pos, mount_handle);
    } else {
        // Keep ally HP bars responsive on every frame if allies are currently present
        if !snap.allies.is_empty() {
            snap.allies = scan_party_allies_readonly(game.player_pos, mount_handle);
        }
    }

    Some(snap)
}

unsafe fn read_equipped_gear_readonly(pgd: &PlayerGameData) -> EquippedGearSnapshot {
    let asm = &pgd.equipment.chr_asm;
    let entries = &pgd.equipment.equipment_entries;
    let ar = &pgd.attack_rating;
    let active_r = asm.equipment.active_weapon_slot(ChrAsmHand::Right);
    let active_l = asm.equipment.active_weapon_slot(ChrAsmHand::Left);

    let make_wep = |label: &'static str, slot: ChrAsmSlot, item_id: ItemId, slot_ar: i32, active: bool| {
        let raw_id = asm
            .equipment_param_ids
            .get(slot as usize)
            .copied()
            .unwrap_or(item_id.param_id() as i32);
        let equipped = raw_id > 0 && !is_unarmed_weapon_id(raw_id);
        let (name_cn, upgrade_level) = if equipped {
            lookup_weapon_display_name(raw_id)
        } else {
            ("空".to_string(), 0)
        };
        EquippedGearSlot {
            slot_label_cn: label,
            param_id: raw_id.max(0) as u32,
            name_cn,
            upgrade_level,
            attack_rating: if equipped { slot_ar.max(0) } else { 0 },
            is_equipped: equipped,
            is_active: active,
        }
    };

    let make_armor = |label: &'static str, item_id: ItemId| {
        let pid = item_id.param_id();
        // ER bare-skin default protector IDs are 10000/10100/10200/10300 (or 0 / >= 0x0FFF_0000)
        let is_bare = pid == 0 || matches!(pid, 10000 | 10100 | 10200 | 10300) || pid > 100_000_000;
        let name_cn = if is_bare {
            "未穿戴".to_string()
        } else {
            lookup_item_fmg_name(ItemNameCategory::Protector, pid)
                .unwrap_or_else(|| format!("防具 #{pid}"))
        };
        EquippedGearSlot {
            slot_label_cn: label,
            param_id: if is_bare { 0 } else { pid },
            name_cn,
            upgrade_level: 0,
            attack_rating: 0,
            is_equipped: !is_bare,
            is_active: false,
        }
    };

    let make_talisman = |label: &'static str, opt_id: eldenring::cs::OptionalItemId| {
        if let Some(valid) = opt_id.as_valid() {
            let pid = valid.param_id();
            if valid.category() == ItemCategory::Accessory && pid > 0 {
                let name_cn = lookup_item_fmg_name(ItemNameCategory::Accessory, pid)
                    .unwrap_or_else(|| format!("护符 #{pid}"));
                return EquippedGearSlot {
                    slot_label_cn: label,
                    param_id: pid,
                    name_cn,
                    upgrade_level: 0,
                    attack_rating: 0,
                    is_equipped: true,
                    is_active: false,
                };
            }
        }
        EquippedGearSlot {
            slot_label_cn: label,
            param_id: 0,
            name_cn: "空".to_string(),
            upgrade_level: 0,
            attack_rating: 0,
            is_equipped: false,
            is_active: false,
        }
    };

    EquippedGearSnapshot {
        right_weapons: [
            make_wep(
                "右手 1",
                ChrAsmSlot::WeaponRight1,
                entries.weapon_primary_right,
                ar.right_armament_primary,
                active_r == ChrAsmSlot::WeaponRight1,
            ),
            make_wep(
                "右手 2",
                ChrAsmSlot::WeaponRight2,
                entries.weapon_secondary_right,
                ar.right_armament_secondary,
                active_r == ChrAsmSlot::WeaponRight2,
            ),
            make_wep(
                "右手 3",
                ChrAsmSlot::WeaponRight3,
                entries.weapon_tertiary_right,
                ar.right_armament_tertiary,
                active_r == ChrAsmSlot::WeaponRight3,
            ),
        ],
        left_weapons: [
            make_wep(
                "左手 1",
                ChrAsmSlot::WeaponLeft1,
                entries.weapon_primary_left,
                ar.left_armament_primary,
                active_l == ChrAsmSlot::WeaponLeft1,
            ),
            make_wep(
                "左手 2",
                ChrAsmSlot::WeaponLeft2,
                entries.weapon_secondary_left,
                ar.left_armament_secondary,
                active_l == ChrAsmSlot::WeaponLeft2,
            ),
            make_wep(
                "左手 3",
                ChrAsmSlot::WeaponLeft3,
                entries.weapon_tertiary_left,
                ar.left_armament_tertiary,
                active_l == ChrAsmSlot::WeaponLeft3,
            ),
        ],
        armor: [
            make_armor("头部", entries.protector_head),
            make_armor("躯干", entries.protector_chest),
            make_armor("臂部", entries.protector_hands),
            make_armor("腿部", entries.protector_legs),
        ],
        talismans: [
            make_talisman("护符 1", entries.accessories[0]),
            make_talisman("护符 2", entries.accessories[1]),
            make_talisman("护符 3", entries.accessories[2]),
            make_talisman("护符 4", entries.accessories[3]),
        ],
    }
}

unsafe fn read_inventory_consumables_readonly(
    pgd: &PlayerGameData,
    quick_bar: &QuickBarSnapshot,
) -> Vec<InventoryConsumableItem> {
    let mut out = Vec::with_capacity(64);
    let mut seen_params: HashSet<u32> = HashSet::with_capacity(64);

    // Map equipped native quick slots (`param_id -> slot_index`) first.
    let mut quick_slot_by_param: HashMap<u32, usize> = HashMap::with_capacity(10);
    for slot in &quick_bar.slots {
        if slot.kind != QuickItemKind::Empty && slot.param_id > 0 {
            quick_slot_by_param.entry(slot.param_id).or_insert(slot.slot_index);
            if seen_params.insert(slot.param_id) {
                out.push(InventoryConsumableItem {
                    raw_item_id: slot.raw_item_id,
                    param_id: slot.param_id,
                    name_cn: lookup_goods_display_name(slot.param_id, slot.kind),
                    kind: slot.kind,
                    quantity: slot.quantity,
                    usable: slot.usable,
                    equipped_quick_slot: Some(slot.slot_index),
                });
            }
        }
    }

    let goods_param_file = SoloParamRepository::instance()
        .ok()
        .and_then(|repo| safe_solo_param_file::<EquipParamGoods>(repo));

    let inv_items = &pgd.equipment.equip_inventory_data.items_data;
    let mut scan_slice = |entries: &[MaybeEmpty<EquipInventoryDataListEntry>]| {
        for m in entries {
            if out.len() >= MAX_INVENTORY_CONSUMABLES {
                break;
            }
            let Some(entry) = m.as_option() else {
                continue;
            };
            if entry.quantity == 0 || entry.item_id.category() != ItemCategory::Goods {
                continue;
            }
            let pid = entry.item_id.param_id();
            if pid == 0 || !seen_params.insert(pid) {
                continue;
            }
            if let Some(pf) = goods_param_file {
                if let Some(row) = pf.get_row_by_id::<EQUIP_PARAM_GOODS_ST>(pid) {
                    if !is_quickbar_eligible_goods_type(row.goods_type()) {
                        continue;
                    }
                }
            }
            let (kind, qty, usable) = classify_goods_param(pid, entry.quantity);
            let name_cn = lookup_goods_display_name(pid, kind);
            out.push(InventoryConsumableItem {
                raw_item_id: entry.item_id.into_inner(),
                param_id: pid,
                name_cn,
                kind,
                quantity: qty,
                usable,
                equipped_quick_slot: quick_slot_by_param.get(&pid).copied(),
            });
        }
    };

    if let Some(normal) = safe_normal_entries(inv_items) {
        scan_slice(normal);
    }
    if let Some(keys) = safe_key_entries(inv_items) {
        scan_slice(keys);
    }

    // Sort: equipped native quick slots first (0..10), then flasks, then by param_id.
    out.sort_by_key(|it| {
        let eq_rank = match it.equipped_quick_slot {
            Some(s) => s,
            None => 100,
        };
        let kind_rank = match it.kind {
            QuickItemKind::CrimsonFlask => 0,
            QuickItemKind::CeruleanFlask => 1,
            QuickItemKind::WondrousPhysick => 2,
            QuickItemKind::OtherGoods => 3,
            QuickItemKind::Empty => 4,
        };
        (eq_rank, kind_rank, it.param_id)
    });

    out
}

/// Strictly bounded read-only scan of active Spirit Ashes (`summon_buddy_chr_set`) and friendly
/// summoned NPCs (`player_chr_set`, excluding local player and Torrent).
unsafe fn scan_party_allies_readonly(
    player_pos: Vec3,
    mount_handle: TargetHandleKey,
) -> Vec<PartyAllySnapshot> {
    let mut allies = Vec::with_capacity(MAX_PARTY_ALLIES);
    let Ok(world) = WorldChrMan::instance() else {
        return allies;
    };
    let active_ash_goods_id = safe_owned_ref(ptr::addr_of!(world.summon_buddy_manager))
        .map_or(0, |manager| manager.active_summon_goods_id);
    let ash_goods_name = (active_ash_goods_id > 0)
        .then(|| lookup_item_fmg_name(ItemNameCategory::Goods, active_ash_goods_id as u32))
        .flatten();

    for slot in party_ally_chr_slots(world) {
        if slot.handle == mount_handle {
            continue;
        }
        if let Some(ally) = read_party_ally(slot, player_pos, ash_goods_name.as_deref()) {
            allies.push(ally);
            if allies.len() == MAX_PARTY_ALLIES {
                break;
            }
        }
    }
    allies
}

unsafe fn read_party_ally(
    slot: PartyAllySlot,
    player_pos: Vec3,
    ash_goods_name: Option<&str>,
) -> Option<PartyAllySnapshot> {
    let chr = &*slot.chr;
    let modules = safe_owned_ref(ptr::addr_of!(chr.modules))?;
    let data = safe_owned_ref(ptr::addr_of!(modules.data))?;
    let physics = safe_owned_ref(ptr::addr_of!(modules.physics))?;
    let p = physics.position;
    let world_pos = Vec3::new(p.0, p.1, p.2);
    let world_pos = if world_pos.is_finite() { world_pos } else { player_pos };
    let q = physics.orientation;
    let forward = crate::game_state::forward_from_orientation_xyzw(q.0, q.1, q.2, q.3)
        .unwrap_or(Vec3::NEG_Z);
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
    let hit_radius = raw_r.clamp(0.2, 8.0);
    let hit_height = raw_h.clamp(0.4, 15.0);
    let distance_m = world_pos.distance(player_pos);
    let max_range = if matches!(slot.source, AllySource::Summon(_)) { 160.0 } else { 140.0 };
    if data.max_hp <= 0 || !distance_m.is_finite() || distance_m > max_range {
        return None;
    }
    Some(PartyAllySnapshot {
        handle: slot.handle,
        npc_id: chr.npc_id,
        display_name: party_ally_name(chr, slot.source, ash_goods_name),
        hp: data.hp.max(0),
        max_hp: data.max_hp,
        is_alive: data.hp > 0 && !chr.chr_flags1c5.death_flag(),
        is_spirit_ash: !matches!(slot.source, AllySource::Summon(_)),
        world_pos,
        forward,
        hit_radius,
        hit_height,
        distance_m,
    })
}

unsafe fn party_ally_name(chr: &ChrIns, source: AllySource, ash_goods_name: Option<&str>) -> String {
    if matches!(source, AllySource::TestSpirit) {
        return crate::combat::test_spirit::NAME.to_string();
    }
    if let AllySource::Summon(player) = source {
        let raw = ptr::read_unaligned(ptr::addr_of!((*player).player_game_data).cast::<usize>());
        if is_valid_user_ptr::<PlayerGameData>(raw) {
            let data = &*(raw as *const PlayerGameData);
            let name = decode_utf16_character_name(&data.character_name);
            if name != "褪色者" {
                return name;
            }
        }
    }
    let name = resolve_chr_display_name(chr.field_ins_handle, chr.npc_id, chr.npc_param_id);
    if name.starts_with("敌对目标") || name.starts_with("锁定目标") {
        return match source {
            AllySource::SpiritAsh => ash_goods_name
                .map(str::to_owned)
                .unwrap_or_else(|| format!("骨灰友灵 c{:04}", chr.npc_id.max(0))),
            _ => "召唤友灵".to_string(),
        };
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_spirit_has_one_shared_roster_slot_and_respects_the_four_ally_limit() {
        let slot = |id, source| PartyAllySlot {
            chr: ptr::null_mut(),
            handle: TargetHandleKey { selector_raw: id, block_id_raw: 100 },
            source,
        };
        let player = slot(1, AllySource::SpiritAsh).handle;
        let test_spirit = slot(2, AllySource::TestSpirit);
        let candidates = [
            slot(1, AllySource::SpiritAsh),
            slot(3, AllySource::SpiritAsh),
            slot(2, AllySource::SpiritAsh),
            slot(4, AllySource::Summon(ptr::null())),
            slot(5, AllySource::SpiritAsh),
            slot(6, AllySource::SpiritAsh),
        ];
        let roster: Vec<_> = unique_ally_slots(Some(test_spirit), candidates.into_iter(), player)
            .take(MAX_PARTY_ALLIES)
            .collect();
        assert!(matches!(roster[0].source, AllySource::TestSpirit));
        assert_eq!(roster.iter().map(|ally| ally.handle.selector_raw).collect::<Vec<_>>(), [2, 3, 4, 5]);
    }

    #[test]
    fn utf16_character_name_decodes_cleanly_and_falls_back_on_empty() {
        let mut buf = [0u16; 17];
        for (i, u) in "武士褪色者".encode_utf16().enumerate() {
            buf[i] = u;
        }
        assert_eq!(decode_utf16_character_name(&buf), "武士褪色者");
        assert_eq!(decode_utf16_character_name(&[0u16; 17]), "褪色者");
    }

    #[test]
    fn quickbar_goods_type_filter_keeps_consumables_and_excludes_key_items() {
        assert!(is_quickbar_eligible_goods_type(0)); // Normal consumable
        assert!(is_quickbar_eligible_goods_type(5)); // Spirit Ash
        assert!(is_quickbar_eligible_goods_type(7)); // Flask / Physick
        assert!(!is_quickbar_eligible_goods_type(1)); // Key item
        assert!(!is_quickbar_eligible_goods_type(2)); // Crafting material
        assert!(!is_quickbar_eligible_goods_type(8)); // Note / info
    }

    #[test]
    fn quick_bar_reference_overrides_bind_equipped_items_without_mutating_er_slots() {
        let mut qb = QuickBarSnapshot::default();
        qb.valid = true;
        qb.slots[0] = QuickItemSlot {
            slot_index: 0,
            param_id: 1001,
            kind: QuickItemKind::CrimsonFlask,
            quantity: 7,
            usable: true,
            ..Default::default()
        };
        qb.slots[3] = QuickItemSlot {
            slot_index: 3,
            param_id: 1700,
            kind: QuickItemKind::OtherGoods,
            quantity: 4,
            usable: true,
            ..Default::default()
        };
        qb.slots[6] = QuickItemSlot {
            slot_index: 6,
            param_id: 1800,
            kind: QuickItemKind::OtherGoods,
            quantity: 9,
            usable: true,
            ..Default::default()
        };
        qb.crimson_slot = Some(0);

        // Bind param 1800 to top slot 0, unequipped param 9999 to top slot 1 (ignored safely!)
        let refs = [1800, 9999, 0];
        let grid = build_quick_bar_grid_with_refs(&qb, &refs);
        assert_eq!(grid[0].map(|s| s.param_id), Some(1800));
        assert_eq!(grid[1].map(|s| s.param_id), Some(1700)); // auto-filled remaining OtherGoods
        assert!(grid[2].is_none());
        assert_eq!(grid[3].map(|s| s.param_id), Some(1001));
    }

    #[test]
    fn party_ally_diff_emits_join_death_and_leave_notices() {
        let h1 = TargetHandleKey { selector_raw: 0x1001, block_id_raw: 1 };
        let alive = PartyAllySnapshot {
            handle: h1,
            npc_id: 2100,
            display_name: "离群野狼".to_string(),
            hp: 400,
            max_hp: 400,
            is_alive: true,
            is_spirit_ash: true,
            world_pos: Vec3::ZERO,
            forward: Vec3::NEG_Z,
            hit_radius: 0.45,
            hit_height: 1.8,
            distance_m: 3.0,
        };
        let joined = diff_party_ally_events(&[], &[alive.clone()]);
        assert_eq!(joined.len(), 1);
        assert!(joined[0].contains("离群野狼") && joined[0].contains("加入"));

        let mut dead = alive.clone();
        dead.hp = 0;
        dead.is_alive = false;
        let died = diff_party_ally_events(&[alive.clone()], &[dead]);
        assert_eq!(died.len(), 1);
        assert!(died[0].contains("阵亡"));

        let left = diff_party_ally_events(&[alive], &[]);
        assert_eq!(left.len(), 1);
        assert!(left[0].contains("离开"));
    }
}
