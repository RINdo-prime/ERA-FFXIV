//! Stage d: Safe read-only Elden Ring quick-item reader & zero-MinHook native flask trigger bridge.
//!
//! - **Read path**: Null-guarded reads of `GameDataMan::main_player_game_data` (fallback `WorldChrMan::main_player`)
//!   for HP/FP, `EquipItemData::selected_quick_slot`, `ChrAsmEquipEntries::quick_tems[0..10]`, and real
//!   remaining quantities from `EquipInventoryData`.
//! - **Trigger path**: Registers a single native `CSTaskImp` recurring task at `CSTaskGroupIndex::ChrIns_Prepare`
//!   (ZERO MinHook detours; < 5ns idle cost via 1 atomic load; full `catch_unwind` protection).
//!   Executes a clean 2-frame state machine on the game's simulation thread:
//!   - Frame 0: Validate target slot -> update `EquipItemData::selected_quick_slot` + `CSPlayerMenuCtrl::selected_goods_item`.
//!   - Frame 1: Pulse `UserInputKey::UseItem` digital bit on `VirtualMultiDevice` right before `ChrIns_PreBehavior`
//!     so Elden Ring's own `CSPadManipulator` + `HavokBehavior` + TAE `UseGoods` execute genuine native drinking,
//!     animation, HP/FP healing, and `-1` flask deduction.

use std::mem::{self, align_of};
use std::panic;
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, AtomicU8, Ordering};

use eldenring::cs::{
    CSMenuManImp, CSTaskGroupIndex, CSTaskImp, EquipInventoryDataListEntry, GameDataMan,
    InventoryItemsData, ItemCategory, ItemId, OptionalItemId, PlayerGameData, UserInputKey,
    WorldChrMan,
};
use eldenring::fd4::{FD4PadManager, FD4TaskData, InputType};
use fromsoftware_shared::{FromStatic, MaybeEmpty, OwnedPtr, SharedTaskImpExt};
use parking_lot::Mutex;

use crate::logging;
use crate::overlay;

/// Classification of an Elden Ring quick-item slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum QuickItemKind {
    Empty,
    CrimsonFlask,
    CeruleanFlask,
    WondrousPhysick,
    OtherGoods,
}

impl QuickItemKind {
    pub const fn label_cn(self) -> &'static str {
        match self {
            Self::Empty => "空槽",
            Self::CrimsonFlask => "红露滴圣杯瓶",
            Self::CeruleanFlask => "蓝露滴圣杯瓶",
            Self::WondrousPhysick => "灵药圣杯瓶",
            Self::OtherGoods => "快捷道具",
        }
    }
}

/// Snapshot of one Elden Ring equipped quick-item slot (0..10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuickItemSlot {
    pub slot_index: usize,
    /// Full Elden Ring `ItemId` (`(category << 28) | param_id`), or `0` if empty.
    pub raw_item_id: u32,
    /// `EquipParamGoods` row ID (`0` if empty).
    pub param_id: u32,
    pub kind: QuickItemKind,
    /// Real remaining uses (`0` for empty flasks even when ER holds an empty-flask item entry).
    pub quantity: u32,
    pub usable: bool,
    pub is_selected: bool,
}

impl Default for QuickItemSlot {
    fn default() -> Self {
        Self {
            slot_index: 0,
            raw_item_id: 0,
            param_id: 0,
            kind: QuickItemKind::Empty,
            quantity: 0,
            usable: false,
            is_selected: false,
        }
    }
}

/// Snapshot of player vitals + all 10 Elden Ring quick-item slots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuickBarSnapshot {
    pub valid: bool,
    pub player_hp: u32,
    pub player_max_hp: u32,
    pub player_fp: u32,
    pub player_max_fp: u32,
    pub max_hp_flask: u8,
    pub max_fp_flask: u8,
    pub selected_slot: i32,
    pub slots: [QuickItemSlot; 10],
    pub crimson_slot: Option<usize>,
    pub cerulean_slot: Option<usize>,
    pub physick_slot: Option<usize>,
}

impl Default for QuickBarSnapshot {
    fn default() -> Self {
        let mut slots = [QuickItemSlot::default(); 10];
        for (i, s) in slots.iter_mut().enumerate() {
            s.slot_index = i;
        }
        Self {
            valid: false,
            player_hp: 0,
            player_max_hp: 0,
            player_fp: 0,
            player_max_fp: 0,
            max_hp_flask: 0,
            max_fp_flask: 0,
            selected_slot: -1,
            slots,
            crimson_slot: None,
            cerulean_slot: None,
            physick_slot: None,
        }
    }
}

impl QuickBarSnapshot {
    pub fn find_slot_by_kind(&self, kind: QuickItemKind) -> Option<usize> {
        match kind {
            QuickItemKind::CrimsonFlask => self.crimson_slot,
            QuickItemKind::CeruleanFlask => self.cerulean_slot,
            QuickItemKind::WondrousPhysick => self.physick_slot,
            QuickItemKind::OtherGoods => self
                .slots
                .iter()
                .find(|s| s.kind == QuickItemKind::OtherGoods && s.usable)
                .map(|s| s.slot_index),
            QuickItemKind::Empty => None,
        }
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
unsafe fn safe_owned_mut<'a, T>(field_ptr: *mut OwnedPtr<T>) -> Option<&'a mut T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_ptr::<T>(raw) {
        return None;
    }
    Some(&mut *(raw as *mut T))
}

#[inline]
unsafe fn safe_opt_owned_ref<'a, T>(field_ptr: *const Option<OwnedPtr<T>>) -> Option<&'a T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_ptr::<T>(raw) {
        return None;
    }
    Some(&*(raw as *const T))
}

#[inline]
unsafe fn safe_opt_owned_mut<'a, T>(field_ptr: *mut Option<OwnedPtr<T>>) -> Option<&'a mut T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_ptr::<T>(raw) {
        return None;
    }
    Some(&mut *(raw as *mut T))
}

#[inline]
unsafe fn safe_nonnull_ref<'a, T>(field_ptr: *const NonNull<T>) -> Option<&'a T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_ptr::<T>(raw) {
        return None;
    }
    Some(&*(raw as *const T))
}

#[inline]
unsafe fn safe_nonnull_mut<'a, T>(field_ptr: *mut NonNull<T>) -> Option<&'a mut T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_ptr::<T>(raw) {
        return None;
    }
    Some(&mut *(raw as *mut T))
}

/// Classify an Elden Ring `EquipParamGoods` row ID into flask / consumable kind and real remaining count.
///
/// Verified on live Elden Ring 1.16 (`EquipParamGoods`):
/// - Crimson Flask: EVEN IDs (`1000, 1002, ..., 1024`) are **empty** bottles (inventory still holds `quantity == 1`),
///   while ODD IDs (`1001, 1003, ..., 1025`) are **full/usable** flasks holding the real charge count.
/// - Cerulean Flask: EVEN IDs (`1050, 1052, ..., 1074`) are **empty** bottles,
///   while ODD IDs (`1051, 1053, ..., 1075`) are **full/usable** flasks.
/// - Wondrous Physick: `250` is full/usable, `251` is empty.
pub const fn classify_goods_param(param_id: u32, raw_quantity: u32) -> (QuickItemKind, u32, bool) {
    if param_id >= 1000 && param_id <= 1025 {
        if param_id % 2 == 1 {
            (QuickItemKind::CrimsonFlask, raw_quantity, raw_quantity > 0)
        } else {
            (QuickItemKind::CrimsonFlask, 0, false)
        }
    } else if param_id >= 1050 && param_id <= 1075 {
        if param_id % 2 == 1 {
            (QuickItemKind::CeruleanFlask, raw_quantity, raw_quantity > 0)
        } else {
            (QuickItemKind::CeruleanFlask, 0, false)
        }
    } else if param_id == 250 {
        (QuickItemKind::WondrousPhysick, raw_quantity, raw_quantity > 0)
    } else if param_id == 251 {
        (QuickItemKind::WondrousPhysick, 0, false)
    } else if param_id == 0 {
        (QuickItemKind::Empty, 0, false)
    } else {
        (QuickItemKind::OtherGoods, raw_quantity, raw_quantity > 0)
    }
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

/// Safely resolve an inventory entry's quantity for `item_id` using the direct slot hint first,
/// falling back to a bounded linear scan over key/normal entries (zero unchecked pointer hops).
unsafe fn safe_lookup_item_quantity(
    items: &InventoryItemsData,
    item_id: ItemId,
    slot_hint: i32,
) -> u32 {
    let key_cap = items.key_items_capacity;

    if slot_hint >= 0 {
        let slot = slot_hint as u32;
        let maybe_entry = if slot < key_cap {
            safe_key_entries(items).and_then(|s| s.get(slot as usize))
        } else {
            let off = (slot - key_cap) as usize;
            safe_normal_entries(items).and_then(|s| s.get(off))
        };
        if let Some(entry) = maybe_entry.and_then(|m| m.as_option()) {
            if entry.item_id == item_id {
                return entry.quantity;
            }
        }
    }

    if let Some(normal) = safe_normal_entries(items) {
        for m in normal {
            if let Some(entry) = m.as_option() {
                if entry.item_id == item_id {
                    return entry.quantity;
                }
            }
        }
    }
    if let Some(keys) = safe_key_entries(items) {
        for m in keys {
            if let Some(entry) = m.as_option() {
                if entry.item_id == item_id {
                    return entry.quantity;
                }
            }
        }
    }
    0
}

unsafe fn get_main_player_game_data<'a>() -> Option<&'a PlayerGameData> {
    if let Ok(gdm) = GameDataMan::instance() {
        if let Some(pgd) = safe_owned_ref(ptr::addr_of!(gdm.main_player_game_data)) {
            return Some(pgd);
        }
    }
    if let Ok(world) = WorldChrMan::instance() {
        if let Some(player) = safe_opt_owned_ref(ptr::addr_of!(world.main_player)) {
            if let Some(pgd) = safe_nonnull_ref(ptr::addr_of!(player.player_game_data)) {
                return Some(pgd);
            }
        }
    }
    None
}

/// Safely read the main player's HP/FP and all 10 equipped quick-item slots.
pub fn read_quick_bar_snapshot() -> QuickBarSnapshot {
    let mut snap = QuickBarSnapshot::default();
    let Some(pgd) = (unsafe { get_main_player_game_data() }) else {
        return snap;
    };

    snap.valid = true;
    if let Some((hp, max_hp, fp, max_fp, _, _)) =
        unsafe { crate::demo_mode::read_main_player_live_vitals() }
    {
        snap.player_hp = hp;
        snap.player_max_hp = max_hp;
        snap.player_fp = fp;
        snap.player_max_fp = max_fp;
    } else {
        snap.player_hp = pgd.current_hp;
        snap.player_max_hp = pgd.current_max_hp;
        snap.player_fp = pgd.current_fp;
        snap.player_max_fp = pgd.current_max_fp;
    }
    snap.max_hp_flask = pgd.max_hp_flask;
    snap.max_fp_flask = pgd.max_fp_flask;

    let equip = &pgd.equipment;
    let selected = equip.equip_item_data.selected_quick_slot;
    snap.selected_slot = selected;

    let inv_items = &equip.equip_inventory_data.items_data;

    for i in 0..10 {
        let opt_id = equip.equipment_entries.quick_tems[i];
        let slot_hint = equip.equip_item_data.quick_slots[i].index;

        let mut slot = QuickItemSlot {
            slot_index: i,
            is_selected: selected == i as i32,
            ..Default::default()
        };

        if let Some(valid_id) = opt_id.as_valid() {
            if valid_id.category() == ItemCategory::Goods {
                let param_id = valid_id.param_id();
                let raw_qty = unsafe { safe_lookup_item_quantity(inv_items, valid_id, slot_hint) };
                let (kind, qty, usable) = classify_goods_param(param_id, raw_qty);
                slot.raw_item_id = valid_id.into_inner();
                slot.param_id = param_id;
                slot.kind = kind;
                slot.quantity = qty;
                slot.usable = usable;

                match kind {
                    QuickItemKind::CrimsonFlask if snap.crimson_slot.is_none() => {
                        snap.crimson_slot = Some(i);
                    }
                    QuickItemKind::CeruleanFlask if snap.cerulean_slot.is_none() => {
                        snap.cerulean_slot = Some(i);
                    }
                    QuickItemKind::WondrousPhysick if snap.physick_slot.is_none() => {
                        snap.physick_slot = Some(i);
                    }
                    _ => {}
                }
            }
        }

        snap.slots[i] = slot;
    }

    log_quick_bar_once(&snap);
    snap
}

static LOGGED_QUICK_BAR_ONCE: AtomicBool = AtomicBool::new(false);

fn log_quick_bar_once(snap: &QuickBarSnapshot) {
    if !snap.valid || LOGGED_QUICK_BAR_ONCE.swap(true, Ordering::AcqRel) {
        return;
    }
    let summary: Vec<String> = snap
        .slots
        .iter()
        .filter(|s| s.kind != QuickItemKind::Empty)
        .map(|s| {
            format!(
                "#{}({:?} id={} qty={} usable={})",
                s.slot_index, s.kind, s.param_id, s.quantity, s.usable
            )
        })
        .collect();
    logging::log_info(&format!(
        "QuickBar initial scan: selected={} hp={}/{} fp={}/{} max_flask=({},{}) slots=[{}]",
        snap.selected_slot,
        snap.player_hp,
        snap.player_max_hp,
        snap.player_fp,
        snap.player_max_fp,
        snap.max_hp_flask,
        snap.max_fp_flask,
        summary.join(", ")
    ));
}

// ============================================================================
// Native Quick-Item / Flask Trigger State Machine (CSTaskImp @ ChrIns_Prepare)
// ============================================================================

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerPhase {
    Idle = 0,
    SelectSlot = 1,
    PulseUseItem = 2,
    ObserveAndClear = 3,
}

impl TriggerPhase {
    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::SelectSlot,
            2 => Self::PulseUseItem,
            3 => Self::ObserveAndClear,
            _ => Self::Idle,
        }
    }
}

static TASK_REGISTERED: AtomicBool = AtomicBool::new(false);
static TRIGGER_PHASE: AtomicU8 = AtomicU8::new(TriggerPhase::Idle as u8);
static TARGET_SLOT: AtomicU8 = AtomicU8::new(0);
static PULSED_VIDX: AtomicI32 = AtomicI32::new(-1);
static TRIGGER_ATTEMPTS: AtomicU64 = AtomicU64::new(0);
static TRIGGER_PULSES: AtomicU64 = AtomicU64::new(0);
static LAST_BRIDGE_MSG: Mutex<Option<String>> = Mutex::new(None);

#[derive(Debug, Clone)]
pub struct NativeBridgeDiagnostics {
    pub task_registered: bool,
    pub phase: TriggerPhase,
    pub attempts: u64,
    pub pulses: u64,
    pub last_message: String,
}

pub fn bridge_diagnostics() -> NativeBridgeDiagnostics {
    NativeBridgeDiagnostics {
        task_registered: TASK_REGISTERED.load(Ordering::Acquire),
        phase: TriggerPhase::from_u8(TRIGGER_PHASE.load(Ordering::Acquire)),
        attempts: TRIGGER_ATTEMPTS.load(Ordering::Relaxed),
        pulses: TRIGGER_PULSES.load(Ordering::Relaxed),
        last_message: LAST_BRIDGE_MSG
            .lock()
            .clone()
            .unwrap_or_else(|| "Idle".to_string()),
    }
}

fn set_bridge_msg(msg: String) {
    *LAST_BRIDGE_MSG.lock() = Some(msg);
}

/// Lazily register our single `CSTaskImp` recurring task at `CSTaskGroupIndex::ChrIns_Prepare`
/// once the game is in-world (ZERO MinHook detours).
pub fn ensure_task_registered() {
    if TASK_REGISTERED.load(Ordering::Acquire) {
        return;
    }
    let res = panic::catch_unwind(|| {
        if let Ok(cs_task) = unsafe { CSTaskImp::instance() } {
            if TASK_REGISTERED
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                let handle = cs_task.run_recurring(
                    |_task_data: &FD4TaskData| {
                        let _ = panic::catch_unwind(|| {
                            step_native_item_task();
                        });
                    },
                    CSTaskGroupIndex::ChrIns_Prepare,
                );
                // Keep recurring task alive for the process lifetime (dropping cancels it).
                mem::forget(handle);
                logging::log_info(
                    "NativeItemBridge registered CSTaskImp recurring task at CSTaskGroupIndex::ChrIns_Prepare (0 MinHooks)",
                );
                set_bridge_msg("CSTask registered (ChrIns_Prepare)".to_string());
            }
        }
    });
    if let Err(e) = res {
        overlay::trip_fault("native_items::ensure_task_registered", e);
    }
}

/// Queue a native quick-item trigger for `slot_index` (`0..10`).
pub fn request_use_quick_slot(slot_index: usize) -> Result<(), &'static str> {
    if slot_index >= 10 {
        return Err("无效的快捷道具槽位");
    }
    if !TASK_REGISTERED.load(Ordering::Acquire) {
        ensure_task_registered();
        if !TASK_REGISTERED.load(Ordering::Acquire) {
            return Err("CSTask 尚未就绪");
        }
    }
    let cur = TriggerPhase::from_u8(TRIGGER_PHASE.load(Ordering::Acquire));
    if cur != TriggerPhase::Idle {
        return Err("正在触发原生道具，请稍候");
    }

    TARGET_SLOT.store(slot_index as u8, Ordering::Release);
    PULSED_VIDX.store(-1, Ordering::Release);
    TRIGGER_ATTEMPTS.fetch_add(1, Ordering::Relaxed);
    TRIGGER_PHASE.store(TriggerPhase::SelectSlot as u8, Ordering::Release);
    Ok(())
}

/// Resolve and set the digital bit for `UserInputKey::UseItem` inside Elden Ring's `VirtualMultiDevice`.
unsafe fn pulse_virtual_use_item(state: bool, cached_vidx: Option<usize>) -> Option<usize> {
    let pad_man = FD4PadManager::instance_mut().ok()?;
    let in_game_pad = pad_man.get_in_game_pad_mut()?;
    if !in_game_pad.allow_polling {
        return None;
    }

    let pad_dev_ptr = ptr::read_unaligned(ptr::addr_of!(in_game_pad.pad_device) as *const usize);
    if !is_valid_user_ptr::<eldenring::fd4::FD4PadDevice>(pad_dev_ptr) {
        return None;
    }
    let pad_dev = &mut *(pad_dev_ptr as *mut eldenring::fd4::FD4PadDevice);
    let vmd_ptr = ptr::read_unaligned(ptr::addr_of!(pad_dev.virtual_multi_device) as *const usize);
    if !is_valid_user_ptr::<eldenring::dluid::VirtualMultiDevice>(vmd_ptr) {
        return None;
    }
    let vmd = &mut *(vmd_ptr as *mut eldenring::dluid::VirtualMultiDevice);

    let bitset_ptr =
        ptr::read_unaligned(ptr::addr_of!(vmd.virtual_input_data.dynamic_bitset.bitset) as *const usize);
    let bitset_words = vmd.virtual_input_data.dynamic_bitset.integer_count;
    if !is_valid_user_ptr::<u32>(bitset_ptr) || bitset_words == 0 || bitset_words > 256 {
        return None;
    }
    let max_bits = bitset_words * 32;

    if let Some(vidx) = cached_vidx {
        if vidx < max_bits {
            vmd.set_virtual_digital_state(vidx, state);
            return Some(vidx);
        }
        return None;
    }

    let group_ptr =
        ptr::read_unaligned(ptr::addr_of!(in_game_pad.input_type_group) as *const usize);
    let check_ptr =
        ptr::read_unaligned(ptr::addr_of!(in_game_pad.input_code_check) as *const usize);
    let key_assign_ptr =
        ptr::read_unaligned(ptr::addr_of!(in_game_pad.key_assign) as *const usize);
    if group_ptr < 0x10000 || check_ptr < 0x10000 || key_assign_ptr < 0x10000 {
        return None;
    }

    let group_map = in_game_pad.input_type_group.as_ref();
    let check_map = in_game_pad.input_code_check.as_ref();
    let key_assign = in_game_pad.key_assign.as_ref();

    let group = group_map.find(&UserInputKey::UseItem)?;
    for (mapped_input, input_type) in group.iter() {
        if input_type != InputType::AreKeysDown {
            continue;
        }
        let allowed = check_map
            .find(&mapped_input)
            .map(|c| c.state_1 && !c.state_2)
            .unwrap_or(false);
        if !allowed {
            continue;
        }
        if let Some(vidx) = key_assign.get_virtual_input_index(mapped_input) {
            if vidx >= 0 && (vidx as usize) < max_bits {
                let idx = vidx as usize;
                vmd.set_virtual_digital_state(idx, state);
                return Some(idx);
            }
        }
    }
    None
}

/// Runs inside `CSTaskGroupIndex::ChrIns_Prepare` on Elden Ring's simulation thread.
/// Idle fast-path is a single relaxed atomic load (~2ns).
fn step_native_item_task() {
    if overlay::is_faulted() {
        TRIGGER_PHASE.store(TriggerPhase::Idle as u8, Ordering::Release);
        return;
    }
    let phase_raw = TRIGGER_PHASE.load(Ordering::Acquire);
    if phase_raw == TriggerPhase::Idle as u8 {
        return;
    }

    let phase = TriggerPhase::from_u8(phase_raw);
    let slot = TARGET_SLOT.load(Ordering::Acquire) as usize;
    if slot >= 10 {
        TRIGGER_PHASE.store(TriggerPhase::Idle as u8, Ordering::Release);
        return;
    }

    unsafe {
        match phase {
            TriggerPhase::Idle => {}
            TriggerPhase::SelectSlot => {
                // Verify target slot is still valid & usable right on the simulation thread.
                let snap = read_quick_bar_snapshot();
                if !snap.valid || !snap.slots[slot].usable {
                    let msg = format!(
                        "槽位 #{slot} 不可用 ({:?}, qty={})",
                        snap.slots[slot].kind, snap.slots[slot].quantity
                    );
                    logging::log_info(&format!("NativeItemBridge aborted: {msg}"));
                    set_bridge_msg(msg);
                    TRIGGER_PHASE.store(TriggerPhase::Idle as u8, Ordering::Release);
                    return;
                }

                let target_raw_id = snap.slots[slot].raw_item_id;
                let mut selected_ok = false;

                if let Ok(gdm) = GameDataMan::instance_mut() {
                    if let Some(pgd) =
                        safe_owned_mut(ptr::addr_of_mut!(gdm.main_player_game_data))
                    {
                        pgd.equipment.equip_item_data.selected_quick_slot = slot as i32;
                        selected_ok = true;
                    }
                }
                if let Ok(world) = WorldChrMan::instance_mut() {
                    if let Some(player) =
                        safe_opt_owned_mut(ptr::addr_of_mut!(world.main_player))
                    {
                        if let Some(pmc) =
                            safe_nonnull_mut(ptr::addr_of_mut!(player.player_menu_ctrl))
                        {
                            pmc.selected_goods_item = OptionalItemId::from(target_raw_id);
                        }
                    }
                }
                if let Ok(menu_man) = CSMenuManImp::instance_mut() {
                    menu_man.player_menu_ctrl.selected_goods_item =
                        OptionalItemId::from(target_raw_id);
                }

                if selected_ok {
                    logging::log_info(&format!(
                        "NativeItemBridge Frame 0 SelectSlot: slot={slot} kind={:?} param_id={} qty={}",
                        snap.slots[slot].kind, snap.slots[slot].param_id, snap.slots[slot].quantity
                    ));
                    TRIGGER_PHASE.store(TriggerPhase::PulseUseItem as u8, Ordering::Release);
                } else {
                    set_bridge_msg("未能获取 GameDataMan.main_player_game_data".to_string());
                    TRIGGER_PHASE.store(TriggerPhase::Idle as u8, Ordering::Release);
                }
            }
            TriggerPhase::PulseUseItem => {
                // Re-assert selected_quick_slot and pulse native UserInputKey::UseItem right before ChrIns_PreBehavior.
                if let Ok(gdm) = GameDataMan::instance_mut() {
                    if let Some(pgd) =
                        safe_owned_mut(ptr::addr_of_mut!(gdm.main_player_game_data))
                    {
                        pgd.equipment.equip_item_data.selected_quick_slot = slot as i32;
                    }
                }

                if let Some(vidx) = pulse_virtual_use_item(true, None) {
                    PULSED_VIDX.store(vidx as i32, Ordering::Release);
                    TRIGGER_PULSES.fetch_add(1, Ordering::Relaxed);
                    let msg = format!("已脉冲原生 UseItem (slot={slot}, vidx={vidx})");
                    logging::log_info(&format!("NativeItemBridge Frame 1 PulseUseItem: {msg}"));
                    set_bridge_msg(msg);
                    TRIGGER_PHASE.store(TriggerPhase::ObserveAndClear as u8, Ordering::Release);
                } else {
                    let msg = "无法解析 UserInputKey::UseItem 虚拟输入位".to_string();
                    logging::log_warn(&format!("NativeItemBridge Frame 1 FAILED: {msg}"));
                    set_bridge_msg(msg);
                    TRIGGER_PHASE.store(TriggerPhase::Idle as u8, Ordering::Release);
                }
            }
            TriggerPhase::ObserveAndClear => {
                // Clear virtual digital bit & log action_request telemetry from the previous frame.
                let vidx = PULSED_VIDX.swap(-1, Ordering::AcqRel);
                if vidx >= 0 {
                    let _ = pulse_virtual_use_item(false, Some(vidx as usize));
                }

                if let Ok(world) = WorldChrMan::instance() {
                    if let Some(player) = safe_opt_owned_ref(ptr::addr_of!(world.main_player)) {
                        if let Some(modules) =
                            safe_owned_ref(ptr::addr_of!(player.chr_ins.modules))
                        {
                            let req_use = safe_owned_ref(ptr::addr_of!(modules.action_request))
                                .map(|ar| {
                                    (
                                        ar.action_requests.use_item(),
                                        ar.previous_action_requests.use_item(),
                                        ar.queued_action_inputs.use_item(),
                                    )
                                });
                            let anim_id = safe_owned_ref(ptr::addr_of!(modules.time_act))
                                .map(|ta| {
                                    let idx = (ta.read_idx as usize).min(ta.anim_queue.len() - 1);
                                    ta.anim_queue[idx].anim_id
                                })
                                .unwrap_or(-1);
                            logging::log_info(&format!(
                                "NativeItemBridge Frame 2 Observe: slot={slot} use_item(req/prev/queued)={req_use:?} anim_id={anim_id}"
                            ));
                        }
                    }
                }
                TRIGGER_PHASE.store(TriggerPhase::Idle as u8, Ordering::Release);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flask_and_goods_param_classification_handles_full_and_empty_bottles() {
        // Live Elden Ring 1.16: Crimson +0..+12 empty (even 1000..1024) vs full (odd 1001..1025)
        for upgrade in 0..=12u32 {
            let empty_id = 1000 + upgrade * 2;
            let full_id = empty_id + 1;
            assert_eq!(
                classify_goods_param(full_id, 7),
                (QuickItemKind::CrimsonFlask, 7, true)
            );
            assert_eq!(
                classify_goods_param(empty_id, 1),
                (QuickItemKind::CrimsonFlask, 0, false),
                "empty crimson flask must report qty=0 and usable=false"
            );
        }

        // Live Elden Ring 1.16: Cerulean +0..+12 empty (even 1050..1074) vs full (odd 1051..1075)
        for upgrade in 0..=12u32 {
            let empty_id = 1050 + upgrade * 2;
            let full_id = empty_id + 1;
            assert_eq!(
                classify_goods_param(full_id, 4),
                (QuickItemKind::CeruleanFlask, 4, true)
            );
            assert_eq!(
                classify_goods_param(empty_id, 1),
                (QuickItemKind::CeruleanFlask, 0, false),
                "empty cerulean flask must report qty=0 and usable=false"
            );
        }

        // Wondrous Physick full (250) vs empty (251)
        assert_eq!(
            classify_goods_param(250, 1),
            (QuickItemKind::WondrousPhysick, 1, true)
        );
        assert_eq!(
            classify_goods_param(251, 1),
            (QuickItemKind::WondrousPhysick, 0, false)
        );

        // Regular consumable (e.g. Boiled Crab = 1770)
        assert_eq!(
            classify_goods_param(1770, 5),
            (QuickItemKind::OtherGoods, 5, true)
        );
        assert_eq!(
            classify_goods_param(1770, 0),
            (QuickItemKind::OtherGoods, 0, false)
        );
        assert_eq!(classify_goods_param(0, 0), (QuickItemKind::Empty, 0, false));
    }

    #[test]
    fn trigger_phase_roundtrip_and_invalid_slot_rejected() {
        assert_eq!(TriggerPhase::from_u8(0), TriggerPhase::Idle);
        assert_eq!(TriggerPhase::from_u8(1), TriggerPhase::SelectSlot);
        assert_eq!(TriggerPhase::from_u8(2), TriggerPhase::PulseUseItem);
        assert_eq!(TriggerPhase::from_u8(3), TriggerPhase::ObserveAndClear);
        assert_eq!(TriggerPhase::from_u8(99), TriggerPhase::Idle);
        assert!(request_use_quick_slot(10).is_err());
    }
}
