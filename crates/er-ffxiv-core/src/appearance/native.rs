//! Native 1.16 player render-slot adapter. Runs at ChrIns_PrePhysicsSafe.

use std::mem;
use std::ptr;
use std::sync::OnceLock;

use eldenring::cs::{ChrAsmSlot, ChrType, GameDataMan, WorldChrMan};
use fromsoftware_shared::FromStatic;
use windows::core::PCSTR;
use windows::Win32::System::LibraryLoader::GetModuleHandleA;

use crate::combat::target::{is_valid_user_ptr, safe_opt_owned_ref, safe_owned_ref};
use crate::plugin::JobId;
use crate::weapon_detect::{normalize_weapon_param_candidates, RawWeaponSample};

use super::outfit::{Part, ProjectionScope, PART_COUNT};
use super::{Owner, RenderSlot, SlotUpdates};

const MODEL_RES_VTABLE: usize = 0x2b376b8;
const MODEL_INS_VTABLE: usize = 0x2b37a70;
const PARTS_FILECAP_VTABLE: usize = 0x29e0948;
const PARTS_REQUEST_MANAGER: usize = 0x3d62178;
const RESOURCE_RELEASE_MANAGER: usize = 0x4590748;
const REMO_IMP_PTR: usize = 0x3d75ae8;
const REMO_IMP_VTABLE: usize = 0x2b550f8;
const REMO_MAN_VTABLE: usize = 0x2b57fc8;
const REMO_INS_VTABLE: usize = 0x2b57058;
const REMO_ENV_VTABLE: usize = 0x2b55ec0;
const REMO_RES_VTABLE: usize = 0x2b59650;
const REMO_ANIM_ACT_VTABLE: usize = 0x2b4e8c8;
const SLOTS_OFFSET: usize = 0x30;
const SLOT_STRIDE: usize = 0x48;
// Native current lanes from 0x9e8630. The four pending lanes are interleaved.
const CURRENT_MASK_OFFSETS: [usize; 4] = [0x18, 0x20, 0x28, 0x30];

type Request = unsafe extern "system" fn(usize, *const u16, usize) -> usize;
type Release = unsafe extern "system" fn(usize, usize, u32) -> bool;
type ReleaseUnattached = unsafe extern "system" fn(usize, usize);
type Attach = unsafe extern "system" fn(usize, u32, usize, usize, u32);
type Track = unsafe extern "system" fn(usize, usize);
type ApplyMasks = unsafe extern "system" fn(usize, usize, usize, usize);
type ComputeMask = unsafe extern "system" fn(usize, *mut [u32; 4]) -> *mut [u32; 4];
type SetInsMask = unsafe extern "system" fn(usize, *const [u32; 4]);
type ApplyInsMask = unsafe extern "system" fn(usize);

#[derive(Clone, Copy)]
pub(super) struct Native {
    base: usize,
    request: Request,
    release: Release,
    attach: Attach,
    track: Track,
    apply_masks: ApplyMasks,
    compute_mask: ComputeMask,
    set_ins_mask: SetInsMask,
    apply_ins_mask: ApplyInsMask,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LiveAppearance {
    pub owner: Owner,
    pub scope: ProjectionScope,
    pub male: bool,
    #[allow(dead_code)]
    pub alive: bool,
    pub actual_ids: [i32; PART_COUNT],
    pub slots: [RenderSlot; PART_COUNT],
    pub ready: [bool; PART_COUNT],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct RemoModelRef {
    pub actor: usize,
    pub model: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LiveRemoAppearance {
    pub resources: usize,
    pub chr_asm: usize,
    pub male: bool,
    pub slots: [RenderSlot; PART_COUNT],
    pub ready: [bool; PART_COUNT],
    pub weapon_ready: bool,
    pub models: [Option<RemoModelRef>; 4],
    pub model_count: usize,
}

impl Native {
    pub(super) fn resolve() -> Option<Self> {
        // The executable hash is validated before task registration. Verify all called entries.
        let base = unsafe { GetModuleHandleA(PCSTR(ptr::null())).ok()?.0 as usize };
        const REQUEST: usize = 0x1f40e0;
        const RELEASE: usize = 0xe7a6c0;
        const ATTACH: usize = 0x9eef30;
        const TRACK: usize = 0x9f0470;
        const APPLY_MASKS: usize = 0x9ee270;
        const COMPUTE_MASK: usize = 0x9e8360;
        const SET_INS_MASK: usize = 0x9ed5c0;
        const APPLY_INS_MASK: usize = 0x9eca80;
        let valid = [
            (REQUEST, [0x40, 0x53, 0x55, 0x56, 0x57, 0x41, 0x56, 0x48]),
            (RELEASE, [0x48, 0x89, 0x5c, 0x24, 0x08, 0x48, 0x89, 0x74]),
            (ATTACH, [0x40, 0x55, 0x53, 0x56, 0x57, 0x41, 0x54, 0x41]),
            (TRACK, [0x48, 0x89, 0x5c, 0x24, 0x08, 0x48, 0x89, 0x6c]),
            (
                APPLY_MASKS,
                [0x48, 0x89, 0x5c, 0x24, 0x10, 0x48, 0x89, 0x74],
            ),
            (
                COMPUTE_MASK,
                [0x48, 0x83, 0xec, 0x28, 0x45, 0x33, 0xc0, 0x48],
            ),
            (
                SET_INS_MASK,
                [0x40, 0x56, 0x48, 0x83, 0xec, 0x50, 0x48, 0x8b],
            ),
            (
                APPLY_INS_MASK,
                [0x48, 0x8d, 0x41, 0x28, 0x48, 0x8d, 0x90, 0xd8],
            ),
        ]
        .into_iter()
        .all(|(rva, signature)| unsafe {
            ptr::read_unaligned((base + rva) as *const [u8; 8]) == signature
        });
        valid.then(|| unsafe {
            Self {
                base,
                request: mem::transmute::<usize, Request>(base + REQUEST),
                release: mem::transmute::<usize, Release>(base + RELEASE),
                attach: mem::transmute::<usize, Attach>(base + ATTACH),
                track: mem::transmute::<usize, Track>(base + TRACK),
                apply_masks: mem::transmute::<usize, ApplyMasks>(base + APPLY_MASKS),
                compute_mask: mem::transmute::<usize, ComputeMask>(base + COMPUTE_MASK),
                set_ins_mask: mem::transmute::<usize, SetInsMask>(base + SET_INS_MASK),
                apply_ins_mask: mem::transmute::<usize, ApplyInsMask>(base + APPLY_INS_MASK),
            }
        })
    }

    pub(super) fn live_appearance(
        &self,
        desired: JobId,
        weapon: RawWeaponSample,
    ) -> Option<LiveAppearance> {
        unsafe {
            let world = WorldChrMan::instance().ok()?;
            let player = safe_opt_owned_ref(ptr::addr_of!(world.main_player))?;
            let game_data = GameDataMan::instance().ok()?;
            let main_data = safe_owned_ref(ptr::addr_of!(game_data.main_player_game_data))?;
            if player.chr_ins.chr_type != ChrType::Local
                || !ptr::eq(player.player_game_data.as_ptr(), main_data)
            {
                return None;
            }
            let chr_asm = safe_owned_ref(ptr::addr_of!(player.chr_asm))?;
            let alive = !player.chr_ins.chr_flags1c5.death_flag()
                && safe_owned_ref(ptr::addr_of!(player.chr_ins.modules))
                    .and_then(|modules| safe_owned_ref(ptr::addr_of!(modules.data)))
                    .is_some_and(|data| data.hp > 0);
            let player = ptr::from_ref(player) as usize;
            let resources = address(player + 0x640)?;
            let model = address(player + 0x648)?;
            if word(resources) != self.base + MODEL_RES_VTABLE
                || word(model) != self.base + MODEL_INS_VTABLE
            {
                return None;
            }
            let scope = ProjectionScope::for_job_and_body_type(desired, main_data.gender);
            let owner = Owner {
                player,
                game_data: ptr::from_ref(main_data) as usize,
                character_id: main_data.character_id,
                resources,
                model,
                chr_asm: ptr::from_ref(chr_asm) as usize,
            };
            let equipment = &chr_asm.equipment_param_ids;
            let actual_ids = [
                weapon.raw_weapon_id,
                equipment[ChrAsmSlot::ProtectorHead as usize],
                equipment[ChrAsmSlot::ProtectorChest as usize],
                equipment[ChrAsmSlot::ProtectorHands as usize],
                equipment[ChrAsmSlot::ProtectorLegs as usize],
            ];
            let settled = int(resources + 8) == 0 && word(resources + 0x10) == 0;
            // Capture even the armor lanes of a weapon-only body type. A body type change
            // can keep the same native resource owner while an old full outfit is installed.
            let slots = Part::ALL.map(|part| read_slot(resources, part));
            let ready = Part::ALL.map(|part| {
                let slot = slots[part as usize];
                let entry = slot_address(resources, part);
                if !slot_is_committed(
                    settled,
                    slot.native_source,
                    int(entry + 4),
                    word(entry + 0x10),
                ) {
                    return false;
                }
                if part == Part::Weapon {
                    let current_item_matches = slot.native_source == weapon.raw_weapon_id
                        || normalize_weapon_param_candidates(weapon.raw_weapon_id).is_some_and(
                            |ids| {
                                slot.native_source > 0 && ids.contains(&(slot.native_source as u32))
                            },
                        );
                    weapon.valid
                        && !weapon.is_unarmed
                        && current_item_matches
                        && self.loaded_resource(slot.filecap).is_some()
                } else {
                    // The native request at 0x9e8c94 can select a coverage override
                    // instead of the equipped item. Restore that committed visual.
                    slot.filecap == 0 || self.loaded_resource(slot.filecap).is_some()
                }
            });
            Some(LiveAppearance {
                owner,
                scope,
                male: main_data.gender != 0,
                alive,
                actual_ids,
                slots,
                ready,
            })
        }
    }

    pub(super) fn request(&self, resource_path: &[u16]) -> Option<usize> {
        unsafe {
            let manager = address(self.base + PARTS_REQUEST_MANAGER)?;
            // The native standalone parts loader passes a null load group at 0x27877f.
            let cap = (self.request)(manager, resource_path.as_ptr(), 0);
            self.valid_filecap(cap).then_some(cap)
        }
    }

    fn loaded_resource(&self, cap: usize) -> Option<usize> {
        unsafe {
            self.valid_filecap(cap)
                .then(|| address(cap + 0x90))
                .flatten()
        }
    }

    pub(super) fn ready(&self, job: JobId, part: Part, cap: usize) -> bool {
        let Some(resource) = self.loaded_resource(cap) else {
            return false;
        };
        unsafe {
            // The Dark Knight greatsword contains only the primary model (200).
            address(resource + 0x98).is_some()
                && (part != Part::Weapon || job == JobId::DarkKnight || address(resource + 0xa0).is_some())
        }
    }

    pub(super) fn release_attached(&self, cap: usize) -> bool {
        unsafe {
            address(self.base + RESOURCE_RELEASE_MANAGER)
                .is_some_and(|manager| (self.release)(manager, cap, 1))
        }
    }

    pub(super) fn release_unattached(&self, cap: usize) -> bool {
        unsafe {
            // Exact counterpart of the standalone loader at 0x278fb5..0x278fc2.
            let Some(manager) = address(self.base + PARTS_REQUEST_MANAGER) else {
                return false;
            };
            let Some(table) = address(manager) else {
                return false;
            };
            let entry = word(table + 0x30);
            if !(self.base + 0x1000..self.base + 0x29d8000).contains(&entry) {
                return false;
            }
            let release = mem::transmute::<usize, ReleaseUnattached>(entry);
            release(manager, cap);
            true
        }
    }

    pub(super) fn attached_models(&self, owner: Owner, job: JobId, part: Part, cap: usize) -> bool {
        self.model_has_part_cap(owner.model, job, part, cap)
    }

    fn model_has_part_cap(&self, model: usize, job: JobId, part: Part, cap: usize) -> bool {
        let Some(resource) = self.loaded_resource(cap) else {
            return false;
        };
        unsafe {
            let has_submodel = |submodel: i32| {
                part.destinations().iter().any(|slot| {
                    address(model + 0x28 + slot * 8).is_some_and(|instance| {
                        word(instance + 0x180) == resource && int(instance + 0x188) == submodel
                    })
                })
            };
            if part == Part::Weapon && job != JobId::DarkKnight {
                if job == JobId::Scholar {
                    // Scholar codex toggles mutually exclusive submodels (Model 0 open XOR Model 1 closed).
                    [0, 1].into_iter().any(has_submodel)
                } else {
                    [0, 1].into_iter().all(has_submodel)
                }
            } else {
                has_submodel(0)
            }
        }
    }

    pub(super) fn live_remo_appearance(
        &self,
        weapon: RawWeaponSample,
    ) -> (bool, Option<LiveRemoAppearance>) {
        unsafe {
            let Some(remo_imp) = address(self.base + REMO_IMP_PTR) else {
                return (false, None);
            };
            if word(remo_imp) != self.base + REMO_IMP_VTABLE {
                return (false, None);
            }
            let Some(remo_man) = address(remo_imp + 0x08) else {
                return (false, None);
            };
            if word(remo_man) != self.base + REMO_MAN_VTABLE {
                return (false, None);
            }
            let male = GameDataMan::instance()
                .ok()
                .and_then(|gd| safe_owned_ref(ptr::addr_of!(gd.main_player_game_data)))
                .is_some_and(|pd| pd.gender != 0);

            let mut has_active_remo = false;
            // Walk both active (+0xa8: head=+0xb0, size=+0xb8) and queued (+0xc0: head=+0xc8, size=+0xd0) DLLists.
            for (head_off, size_off) in [(0xb0usize, 0xb8usize), (0xc8usize, 0xd0usize)] {
                let size = word(remo_man + size_off);
                if size == 0 || size > 32 {
                    continue;
                }
                let Some(head) = address(remo_man + head_off) else {
                    continue;
                };
                let Some(mut node) = address(head) else {
                    continue;
                };
                for _ in 0..size {
                    if node == head {
                        break;
                    }
                    if let Some(remo_ins) = address(node + 0x10) {
                        if word(remo_ins) == self.base + REMO_INS_VTABLE {
                            has_active_remo = true;
                            if let Some(found) =
                                self.inspect_remo_instance(remo_ins, male, weapon)
                            {
                                return (true, Some(found));
                            }
                        }
                    }
                    match address(node) {
                        Some(next) if next != node => node = next,
                        _ => break,
                    }
                }
            }
            (has_active_remo, None)
        }
    }

    unsafe fn inspect_remo_instance(
        &self,
        remo_ins: usize,
        male: bool,
        weapon: RawWeaponSample,
    ) -> Option<LiveRemoAppearance> {
        let remo_env = address(remo_ins + 0xb0)?;
        if word(remo_env) != self.base + REMO_ENV_VTABLE {
            return None;
        }
        let remo_res = remo_env + 0x488;
        if word(remo_res) != self.base + REMO_RES_VTABLE {
            return None;
        }
        // Slot 0 at CSRemoRes+0x1a8 is the local player's cutscene ChrAsmModelRes.
        let resources = address(remo_res + 0x1a8)?;
        if word(resources) != self.base + MODEL_RES_VTABLE {
            return None;
        }
        // Local player ChrAsm inside CSRemoRes+0xb0 (verified via 0xab6560: base + 0x1c + idx * 0xe8).
        let chr_asm = address(remo_res + 0xb0).map_or(0, |info| info + 0x1c);
        let settled = int(resources + 8) == 0 && word(resources + 0x10) == 0;
        let slots = Part::ALL.map(|part| read_slot(resources, part));
        let ready = Part::ALL.map(|part| {
            let slot = slots[part as usize];
            let entry = slot_address(resources, part);
            if !slot_is_committed(
                settled,
                slot.native_source,
                int(entry + 4),
                word(entry + 0x10),
            ) {
                return false;
            }
            if part == Part::Weapon {
                let current_item_matches = slot.native_source == weapon.raw_weapon_id
                    || normalize_weapon_param_candidates(weapon.raw_weapon_id).is_some_and(|ids| {
                        slot.native_source > 0 && ids.contains(&(slot.native_source as u32))
                    });
                weapon.valid
                    && !weapon.is_unarmed
                    && current_item_matches
                    && self.loaded_resource(slot.filecap).is_some()
            } else {
                slot.filecap == 0 || self.loaded_resource(slot.filecap).is_some()
            }
        });
        let (models, model_count) = self.scan_remo_player_models(remo_env);
        Some(LiveRemoAppearance {
            resources,
            chr_asm,
            male,
            slots,
            ready,
            weapon_ready: ready[Part::Weapon as usize],
            models,
            model_count,
        })
    }

    unsafe fn scan_remo_player_models(&self, remo_env: usize) -> ([Option<RemoModelRef>; 4], usize) {
        let mut models = [None; 4];
        let mut count = 0usize;
        let (Some(begin), Some(end)) = (address(remo_env + 0xed0), address(remo_env + 0xed8))
        else {
            return (models, 0);
        };
        if end <= begin || (end - begin) % 8 != 0 {
            return (models, 0);
        }
        let total = ((end - begin) / 8).min(256);
        for i in 0..total {
            if count >= models.len() {
                break;
            }
            let Some(actor) = address(begin + i * 8) else {
                continue;
            };
            if word(actor) != self.base + REMO_ANIM_ACT_VTABLE {
                continue;
            }
            // Player index 0 at CSRemoAnimAct+0x34c selects slot 0 (local player).
            if int(actor + 0x34c) != 0 {
                continue;
            }
            let Some(model) = address(actor + 0x5e8) else {
                continue;
            };
            if word(model) != self.base + MODEL_INS_VTABLE {
                continue;
            }
            models[count] = Some(RemoModelRef { actor, model });
            count += 1;
        }
        (models, count)
    }

    pub(super) fn write_remo_slots(&self, resources: usize, updates: &SlotUpdates) {
        if updates.iter().all(Option::is_none) {
            return;
        }
        unsafe {
            if !is_valid_user_ptr::<usize>(resources) || word(resources) != self.base + MODEL_RES_VTABLE {
                return;
            }
            for part in Part::ALL {
                let Some(payload) = updates[part as usize] else {
                    continue;
                };
                let entry = slot_address(resources, part);
                // Keep +0x00 native_source untouched so 0x9e86f0 never overwrites our slot.
                ptr::write((entry + 8) as *mut usize, payload.filecap);
                if part != Part::Weapon {
                    for (offset, mask) in CURRENT_MASK_OFFSETS.into_iter().zip(payload.masks) {
                        ptr::write((entry + offset) as *mut u32, mask);
                    }
                }
            }
        }
    }

    pub(super) fn remo_model_has_caps(
        &self,
        model: usize,
        job: JobId,
        caps: &[usize; PART_COUNT],
    ) -> bool {
        unsafe {
            if !is_valid_user_ptr::<usize>(model) || word(model) != self.base + MODEL_INS_VTABLE {
                return true;
            }
        }
        Part::ALL.iter().all(|&part| {
            let cap = caps[part as usize];
            cap == 0 || self.model_has_part_cap(model, job, part, cap)
        })
    }

    pub(super) fn refresh_remo_model(
        &self,
        actor: usize,
        model: usize,
        chr_asm: usize,
        resources: usize,
        updates: &SlotUpdates,
    ) {
        if updates.iter().all(Option::is_none) {
            return;
        }
        unsafe {
            if !is_valid_user_ptr::<usize>(model)
                || word(model) != self.base + MODEL_INS_VTABLE
                || !is_valid_user_ptr::<usize>(resources)
                || word(resources) != self.base + MODEL_RES_VTABLE
            {
                return;
            }
            if is_valid_user_ptr::<usize>(chr_asm) {
                for part in Part::ALL {
                    if updates[part as usize].is_none() {
                        continue;
                    }
                    for &destination in part.destinations() {
                        (self.attach)(
                            model,
                            destination as u32,
                            chr_asm,
                            resources,
                            part.resource_slot() as u32,
                        );
                    }
                }
                (self.track)(model, resources);
            }
            if updates[1..].iter().any(Option::is_some) {
                // Exact 3-call sequence from CSRemoAnimAct (0xa8b35d -> 0xa8b370 -> 0xa8b38a).
                let mut combined_mask = [0u32; 4];
                (self.compute_mask)(resources, &mut combined_mask);
                (self.set_ins_mask)(model, &combined_mask);
                if is_valid_user_ptr::<usize>(actor) && word(actor) == self.base + REMO_ANIM_ACT_VTABLE {
                    ptr::write_unaligned((actor + 0x680) as *mut [u32; 4], combined_mask);
                }
                (self.apply_ins_mask)(model);
            }
        }
    }

    pub(super) fn refresh_live_weapon_attach(&self) -> bool {
        unsafe {
            let Ok(world) = WorldChrMan::instance() else {
                return false;
            };
            let Some(player) = safe_opt_owned_ref(ptr::addr_of!(world.main_player)) else {
                return false;
            };
            let Ok(game_data) = GameDataMan::instance() else {
                return false;
            };
            let Some(main_data) = safe_owned_ref(ptr::addr_of!(game_data.main_player_game_data)) else {
                return false;
            };
            if player.chr_ins.chr_type != ChrType::Local
                || !ptr::eq(player.player_game_data.as_ptr(), main_data)
            {
                return false;
            }
            let Some(chr_asm) = safe_owned_ref(ptr::addr_of!(player.chr_asm)) else {
                return false;
            };
            let player_addr = ptr::from_ref(player) as usize;
            let Some(resources) = address(player_addr + 0x640) else {
                return false;
            };
            let Some(model) = address(player_addr + 0x648) else {
                return false;
            };
            if word(resources) != self.base + MODEL_RES_VTABLE
                || word(model) != self.base + MODEL_INS_VTABLE
            {
                return false;
            }
            let chr_asm_addr = ptr::from_ref(chr_asm) as usize;
            for &destination in Part::Weapon.destinations() {
                (self.attach)(
                    model,
                    destination as u32,
                    chr_asm_addr,
                    resources,
                    Part::Weapon.resource_slot() as u32,
                );
            }
            (self.track)(model, resources);
            true
        }
    }

    pub(super) fn replace(&self, owner: Owner, updates: &SlotUpdates) {
        if updates.iter().all(Option::is_none) {
            return;
        }
        unsafe {
            // Write the whole set's current payloads before attaching any instance.
            // Each current slot transfers its former cap to the transaction. No
            // native source ids, pending lanes or actual equipment are written.
            for part in Part::ALL {
                let Some(payload) = updates[part as usize] else {
                    continue;
                };
                let entry = slot_address(owner.resources, part);
                ptr::write((entry + 8) as *mut usize, payload.filecap);
                if part != Part::Weapon {
                    for (offset, mask) in CURRENT_MASK_OFFSETS.into_iter().zip(payload.masks) {
                        ptr::write((entry + offset) as *mut u32, mask);
                    }
                }
            }
            for part in Part::ALL {
                if updates[part as usize].is_none() {
                    continue;
                }
                for &destination in part.destinations() {
                    (self.attach)(
                        owner.model,
                        destination as u32,
                        owner.chr_asm,
                        owner.resources,
                        part.resource_slot() as u32,
                    );
                }
            }
            (self.track)(owner.model, owner.resources);
            if updates[1..].iter().any(Option::is_some) {
                // Native 0x661e30 gives this function its four arguments in this order.
                // For local PlayerIns the vtable+0x168 getter returns its PlayerGameData.
                (self.apply_masks)(owner.model, owner.chr_asm, owner.resources, owner.game_data);
            }
        }
    }

    unsafe fn valid_filecap(&self, cap: usize) -> bool {
        is_valid_user_ptr::<usize>(cap) && word(cap) == self.base + PARTS_FILECAP_VTABLE
    }
}

static SHARED_NATIVE: OnceLock<Option<Native>> = OnceLock::new();

pub(super) fn refresh_weapon_attach_cached() -> bool {
    SHARED_NATIVE
        .get_or_init(Native::resolve)
        .as_ref()
        .is_some_and(Native::refresh_live_weapon_attach)
}

const fn slot_address(resources: usize, part: Part) -> usize {
    resources + SLOTS_OFFSET + part.resource_slot() * SLOT_STRIDE
}

unsafe fn read_slot(resources: usize, part: Part) -> RenderSlot {
    let entry = slot_address(resources, part);
    RenderSlot {
        native_source: int(entry),
        filecap: word(entry + 8),
        masks: CURRENT_MASK_OFFSETS.map(|offset| ptr::read((entry + offset) as *const u32)),
    }
}

pub(super) fn slot_is_committed(
    settled: bool,
    current: i32,
    pending: i32,
    pending_cap: usize,
) -> bool {
    settled && current == pending && pending_cap == 0
}

unsafe fn word(at: usize) -> usize {
    ptr::read(at as *const usize)
}

unsafe fn int(at: usize) -> i32 {
    ptr::read(at as *const i32)
}

unsafe fn address(at: usize) -> Option<usize> {
    let addr = word(at);
    is_valid_user_ptr::<usize>(addr).then_some(addr)
}
