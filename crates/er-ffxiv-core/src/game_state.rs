use std::ffi::c_void;
use std::mem::align_of;
use std::ptr::{self, NonNull};

use eldenring::cs::{
    BlockId, CSCamera, CSFade, CSFeManHudState, CSFeManImp, CSMenuManImp, CSMouseMan, ChrCamType,
    FieldArea, FieldInsHandle, FieldInsSelector, GameDataMan, GameMan, MenuString, ThrowNodeState,
    WorldChrMan,
};
use fromsoftware_shared::{FromStatic, OwnedPtr};
use glam::{Mat4, Quat, Vec3, Vec4};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn ReadProcessMemory(
        process: *mut c_void, address: *const c_void, buffer: *mut c_void,
        size: usize, bytes_read: *mut usize,
    ) -> i32;
}

fn boss_name_key(name: &MenuString) -> u64 {
    let (address, len) = if name.allocated_string.is_empty() {
        (name.static_string, 64)
    } else {
        (name.allocated_string.as_ptr(), name.allocated_string.len().min(64))
    };
    if !is_valid_user_ptr::<u16>(address as usize) {
        return 0;
    }
    let mut name_units = [0u16; 64];
    let mut copied = 0;
    let success = unsafe {
        ReadProcessMemory(
            windows::Win32::System::Threading::GetCurrentProcess().0, address.cast(),
            name_units.as_mut_ptr().cast(), len * 2, &mut copied,
        )
    };
    if success == 0 || copied != len * 2 {
        return 0;
    }
    name_units[..len].iter().take_while(|&&ch| ch != 0).fold(0u64, |hash, &ch| {
        hash.wrapping_mul(1_099_511_628_211).wrapping_add(u64::from(ch))
    })
}

#[derive(Debug, Clone, Copy, Default)]
pub struct BossMusicTag {
    pub fmg_id: i32,
    pub name_key: u64,
    pub hp: u32,
    pub hp_max: u32,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MusicSnapshot {
    pub block: Option<BlockId>,
    pub map_place_name_id: i32,
    pub save_map_name_id: i32,
    pub current_play_region_id: u32,
    pub save_requested: bool,
    pub boss_active: bool,
    pub bosses: [BossMusicTag; 3],
    pub banner: i32,
    pub player_dead: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RawBossDisplaySlot {
    pub fmg_id: i32,
    pub handle_key: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct RawBossTagSlot {
    pub is_visible: bool,
    pub handle_key: Option<u64>,
    pub name_key: u64,
    pub hp: u32,
    pub hp_max: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LiveBossHp {
    Alive { hp: u32, hp_max: u32 },
    Dead,
    Unloaded,
    Unavailable,
}

fn field_ins_handle_key(handle: FieldInsHandle) -> Option<u64> {
    if handle.is_empty() {
        None
    } else {
        Some(u64::from(handle.selector.0) | (u64::from(handle.block_id.0 as u32) << 32))
    }
}

fn field_ins_handle_from_key(key: u64) -> FieldInsHandle {
    FieldInsHandle {
        selector: FieldInsSelector(key as u32),
        block_id: BlockId((key >> 32) as u32 as i32),
    }
}

fn probe_live_boss_hp(world: Option<&WorldChrMan>, handle_key: u64) -> LiveBossHp {
    let Some(world) = world else {
        return LiveBossHp::Unavailable;
    };
    let handle = field_ins_handle_from_key(handle_key);
    let Some(chr) = (unsafe { crate::combat::target::safe_resolve_chr_ins(world, handle) }) else {
        return LiveBossHp::Unloaded;
    };
    let Some(data) = (unsafe {
        safe_owned_ref(ptr::addr_of!(chr.modules))
            .and_then(|modules| safe_owned_ref(ptr::addr_of!(modules.data)))
    }) else {
        return LiveBossHp::Unloaded;
    };
    if data.max_hp <= 0 || data.hp <= 0 {
        LiveBossHp::Dead
    } else {
        LiveBossHp::Alive {
            hp: data.hp as u32,
            hp_max: data.max_hp as u32,
        }
    }
}

/// Resolve active boss BGM metadata independent of `GameSettings.hud_type`.
/// When original HUD is off (`hud_type == 0`), Elden Ring clears `boss_list_tag_data.is_visible`
/// every frame, so `boss_health_displays` + live `WorldChrMan` HP serve as the primary truth.
pub(crate) fn resolve_boss_music_tags(
    displays: [RawBossDisplaySlot; 3],
    tags: [RawBossTagSlot; 3],
    probe_hp: impl Fn(u64) -> LiveBossHp,
) -> [BossMusicTag; 3] {
    let mut out = [BossMusicTag::default(); 3];
    let mut has_display_entry = false;

    for i in 0..3 {
        let display = displays[i];
        let Some(key) = display.handle_key.filter(|_| display.fmg_id > 0) else {
            continue;
        };
        has_display_entry = true;
        let matched_tag = tags
            .iter()
            .copied()
            .find(|tag| tag.handle_key == Some(key))
            .or_else(|| {
                let slot = tags[i];
                (slot.handle_key.is_none() || slot.handle_key == Some(key)).then_some(slot)
            });
        let name_key = matched_tag.map_or(0, |tag| tag.name_key);
        let (hp, hp_max) = match probe_hp(key) {
            LiveBossHp::Alive { hp, hp_max } if hp > 0 && hp_max > 0 => (hp, hp_max),
            LiveBossHp::Alive { .. } | LiveBossHp::Dead | LiveBossHp::Unloaded => continue,
            LiveBossHp::Unavailable => match matched_tag {
                Some(tag) if tag.hp > 0 && tag.hp_max > 0 => (tag.hp, tag.hp_max),
                _ => continue,
            },
        };
        out[i] = BossMusicTag {
            fmg_id: display.fmg_id,
            name_key,
            hp,
            hp_max,
        };
    }

    if !has_display_entry {
        for i in 0..3 {
            let tag = tags[i];
            if !tag.is_visible || tag.hp == 0 || tag.hp_max == 0 {
                continue;
            }
            let Some(key) = tag.handle_key else {
                continue;
            };
            let (hp, hp_max) = match probe_hp(key) {
                LiveBossHp::Alive { hp, hp_max } if hp > 0 && hp_max > 0 => (hp, hp_max),
                LiveBossHp::Alive { .. } | LiveBossHp::Dead | LiveBossHp::Unloaded => continue,
                LiveBossHp::Unavailable => (tag.hp, tag.hp_max),
            };
            let fmg_id = displays
                .iter()
                .find(|d| d.handle_key == Some(key))
                .map_or(0, |d| d.fmg_id);
            out[i] = BossMusicTag {
                fmg_id,
                name_key: tag.name_key,
                hp,
                hp_max,
            };
        }
    }

    out
}

fn read_boss_music_tags(fe: &CSFeManImp, world: Option<&WorldChrMan>) -> [BossMusicTag; 3] {
    let displays = std::array::from_fn(|i| {
        let display = &fe.boss_health_displays[i];
        RawBossDisplaySlot {
            fmg_id: display.fmg_id,
            handle_key: field_ins_handle_key(display.field_ins_handle),
        }
    });
    let tags = std::array::from_fn(|i| {
        let tag = &fe.frontend_values.boss_list_tag_data[i];
        RawBossTagSlot {
            is_visible: tag.is_visible,
            handle_key: field_ins_handle_key(tag.field_ins_handle),
            name_key: boss_name_key(&tag.chr_name),
            hp: tag.hp,
            hp_max: tag.hp_max_uncapped,
        }
    });
    resolve_boss_music_tags(displays, tags, |key| probe_live_boss_hp(world, key))
}

#[inline]
fn is_valid_user_ptr<T>(addr: usize) -> bool {
    let align = align_of::<T>().clamp(1, 8);
    addr >= 0x10000 && addr < 0x0000_7FFF_FFFF_0000 && (addr % align) == 0
}

/// Safely read a `fromsoftware-rs` `OwnedPtr<T>` field that may still be NULL in C++ memory
/// during game startup, title screen, or loading transitions.
#[inline]
unsafe fn safe_owned_ref<'a, T>(field_ptr: *const OwnedPtr<T>) -> Option<&'a T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_ptr::<T>(raw) {
        return None;
    }
    Some(&*(raw as *const T))
}

/// Safely read an `Option<OwnedPtr<T>>` field without triggering null dereference.
#[inline]
unsafe fn safe_opt_owned_ref<'a, T>(field_ptr: *const Option<OwnedPtr<T>>) -> Option<&'a T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_ptr::<T>(raw) {
        return None;
    }
    Some(&*(raw as *const T))
}

/// Safely read a `NonNull<T>` field that may be NULL in foreign C++ memory during boot.
#[inline]
unsafe fn safe_nonnull_ref<'a, T>(field_ptr: *const NonNull<T>) -> Option<&'a T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_ptr::<T>(raw) {
        return None;
    }
    Some(&*(raw as *const T))
}

/// Safely read an `Option<NonNull<T>>` field.
#[inline]
unsafe fn safe_opt_nonnull_ref<'a, T>(field_ptr: *const Option<NonNull<T>>) -> Option<&'a T> {
    let raw = ptr::read_unaligned(field_ptr as *const usize);
    if !is_valid_user_ptr::<T>(raw) {
        return None;
    }
    Some(&*(raw as *const T))
}

#[derive(Debug, Clone, Copy)]
pub struct CameraSnapshot {
    pub right: Vec3,
    pub up: Vec3,
    pub forward: Vec3,
    pub pos: Vec3,
    pub fov: f32,
    pub aspect: f32,
    pub near: f32,
    pub far: f32,
    pub camera_mask: u32,
    pub det: f32,
    pub player_fwd_dot: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct GameSnapshot {
    pub music: MusicSnapshot,
    pub in_world: bool,
    pub menu_open: bool,
    pub loading_or_cutscene: bool,
    pub disable_mouse_cursor: bool,
    pub mouse_show_cursor: bool,
    pub has_popup_menu: bool,
    pub announce_view_valid: bool,
    pub announce_active: bool,
    pub fe_hud_state: u8,
    pub max_fade_alpha: f32,
    pub chr_cam_type: u32,
    pub player_pos: Vec3,
    pub player_forward: Vec3,
    pub player_yaw: f32,
    pub movement_raw_input: bool,
    pub movement_input_duration: f32,
    pub is_dodging: bool,
    pub cast_hard_controlled: bool,
    pub in_throw_or_execution: bool,
    pub is_sitting_at_grace: bool,
    pub in_npc_talk_cam: bool,
    pub anim_id: i32,
    pub anim_time: f32,
    pub anim_length: f32,
    pub camera: Option<CameraSnapshot>,
}

impl Default for GameSnapshot {
    fn default() -> Self {
        Self {
            music: MusicSnapshot { save_requested: true, ..MusicSnapshot::default() },
            in_world: false,
            menu_open: false,
            loading_or_cutscene: true,
            disable_mouse_cursor: true,
            mouse_show_cursor: false,
            has_popup_menu: false,
            announce_view_valid: false,
            announce_active: true,
            fe_hud_state: 3,
            max_fade_alpha: 0.0,
            chr_cam_type: 0,
            player_pos: Vec3::ZERO,
            player_forward: Vec3::Z,
            player_yaw: 0.0,
            movement_raw_input: false,
            movement_input_duration: 0.0,
            is_dodging: false,
            cast_hard_controlled: false,
            in_throw_or_execution: false,
            is_sitting_at_grace: false,
            in_npc_talk_cam: false,
            anim_id: -1,
            anim_time: 0.0,
            anim_length: 0.0,
            camera: None,
        }
    }
}

impl GameSnapshot {
    /// Use the game's already dead-zoned intent and native hold timer, independent of displacement.
    pub fn has_cast_move_input(&self) -> bool {
        self.movement_raw_input
            && self.movement_input_duration.is_finite()
            && self.movement_input_duration >= 0.025
    }
}

/// Elden Ring 1.16 SpEffectParam proc markers: Death Blight, Madness behavior, Sleep behavior.
/// These rows are applied on proc, independently of weapon buffs and buildup.
const fn is_cast_interrupting_effect(param_id: i32) -> bool {
    matches!(param_id, 70 | 502 | 507)
}

/// Vanilla c0000 graph clips for DamageSleepResist, DamageMad and RideDamageMad.
/// The provoking SpEffect may already be consumed by the time Present samples the clip.
const fn is_cast_interrupting_status_anim(anim_id: i32) -> bool {
    matches!(anim_id, 5_840 | 5_850 | 105_850)
}

/// Pure function deciding whether an Elden Ring blocking/system menu (Esc, Map, Equipment, Grace)
/// is currently open based on `CSMenuManImp`, `CSMouseMan`, and `FeSystemAnnounceView`.
pub const fn compute_menu_open(
    disable_mouse_cursor: bool,
    mouse_show_cursor: bool,
    announce_view_valid: bool,
    announce_active: bool,
) -> bool {
    !disable_mouse_cursor || mouse_show_cursor || (announce_view_valid && !announce_active)
}

/// Pure function deciding whether the 3D/AVFX/HUD overlay should render on the current frame,
/// preserving orthogonality with `F8` (`user_visible`) and `F9` (handled separately in `input_ctrl`).
pub const fn compute_overlay_visible(
    user_visible: bool,
    hide_in_menu: bool,
    menu_open: bool,
    loading_or_cutscene: bool,
) -> bool {
    if !user_visible {
        return false;
    }
    if hide_in_menu && (menu_open || loading_or_cutscene) {
        return false;
    }
    true
}

/// Returns true if `anim_id` belongs to our clean-room multi-job `FFXIV_Action_SM` custom namespace
/// (`a000_700000..=a000_899999`, verified 0 collisions in vanilla ER 1.16 `a00_hi/lo`, `a00.tae`, and `c0000.hkx`).
pub const fn is_ffxiv_custom_anim(anim_id: i32) -> bool {
    anim_id >= 700_000 && anim_id < 900_000
}

/// Returns true if `anim_id` corresponds to an Elden Ring `c0000` roll, backstep, or quickstep.
pub fn is_roll_anim(anim_id: i32) -> bool {
    if anim_id <= 0 || is_ffxiv_custom_anim(anim_id) {
        return false;
    }
    let local = anim_id % 100_000;
    // Vanilla c0000 rolls/backsteps/stealth-rolls live in 60000..=60129; AoW Quickstep/BHS in 27100..=27199.
    // Event slots 60130..=60499 are NOT rolls (and include W07a clean EventCommonFunction(TRUE) slots).
    (60_000..=60_129).contains(&local) || (27_100..=27_199).contains(&local)
}

/// Returns true if `anim_id` corresponds to an Elden Ring `c0000` hit-reaction / stagger / knockdown anim.
pub fn is_hit_stagger_anim(anim_id: i32) -> bool {
    if anim_id <= 0 || is_ffxiv_custom_anim(anim_id) {
        return false;
    }
    let local = anim_id % 100_000;
    (4_000..=5_999).contains(&local)
}

pub(crate) fn is_grace_animation(anim_id: i32) -> bool {
    let local_anim = anim_id.max(0) % 100_000;
    !is_ffxiv_custom_anim(anim_id) && (63_000..=63_099).contains(&local_anim) && local_anim != 63_080
}

/// Extract normalized horizontal forward vector from a Havok `Quaternion(x, y, z, w)`.
///
/// Verified against real Elden Ring world movement telemetry (`logs/sam_runtime.log`):
/// Elden Ring `CSChrPhysicsModule::orientation` maps local `-Z` (`Vec3::NEG_Z`) to the
/// character's facing/walking forward direction.
pub fn forward_from_orientation_xyzw(x: f32, y: f32, z: f32, w: f32) -> Option<Vec3> {
    if !(x.is_finite() && y.is_finite() && z.is_finite() && w.is_finite()) {
        return None;
    }
    let len_sq = x * x + y * y + z * z + w * w;
    if len_sq < 1e-6 {
        return None;
    }
    let q = Quat::from_xyzw(x, y, z, w).normalize();
    let fwd = q * Vec3::NEG_Z;
    let horiz = Vec3::new(fwd.x, 0.0, fwd.z);
    if horiz.length_squared() < 1e-6 {
        None
    } else {
        Some(horiz.normalize())
    }
}
fn read_popup_top_job(popup_manager: usize) -> usize {
    if !is_valid_user_ptr::<usize>(popup_manager) {
        return 0;
    }
    // Elden Ring 1.16 keeps CSPopupMenu alive and tests current_top_menu_job at +0xb0.
    let address = (popup_manager + 0xb0) as *const c_void;
    let mut top_job = 0usize;
    let mut copied = 0;
    let size = std::mem::size_of::<usize>();
    let success = unsafe {
        ReadProcessMemory(
            windows::Win32::System::Threading::GetCurrentProcess().0,
            address,
            ptr::addr_of_mut!(top_job).cast(),
            size,
            &mut copied,
        )
    };
    if success != 0 && copied == size {
        top_job
    } else {
        0
    }
}

fn is_popup_menu_active(popup_top_job: usize, fe_hud_state: u8) -> bool {
    popup_top_job != 0 || fe_hud_state == CSFeManHudState::PopupMenu as u8
}

/// Safely read current Elden Ring gameplay, player, animation, menu, and camera state
/// via `fromsoftware-rs` singletons (zero hooks, read-only, null-guarded at every pointer hop).
pub fn read_game_snapshot(viewport_w: f32, viewport_h: f32) -> GameSnapshot {
    let mut snap = GameSnapshot::default();

    // 1. Fade / loading screen check (guard every OwnedPtr plate)
    if let Ok(fade) = unsafe { CSFade::instance() } {
        let mut max_alpha = 0.0f32;
        for i in 0..fade.fade_plates.len() {
            if let Some(plate) = unsafe { safe_owned_ref(ptr::addr_of!(fade.fade_plates[i])) } {
                let a = plate.current_color.a;
                if a.is_finite() && a > max_alpha {
                    max_alpha = a;
                }
            }
        }
        snap.max_fade_alpha = max_alpha;
    }

    // 2. Menu state check (CSMenuManImp + CSMouseMan + FeSystemAnnounceView + CSFeManImp).
    // All pointer hops are guarded against NULL/unaligned values during boot & loading.
    if let Ok(mouse_man) = unsafe { CSMouseMan::instance() } {
        snap.mouse_show_cursor = mouse_man.show_cursor;
    }
    let world = unsafe { WorldChrMan::instance().ok() };
    if let Ok(fe_man) = unsafe { CSFeManImp::instance() } {
        snap.fe_hud_state = fe_man.hud_state as u8;
        snap.music.banner = fe_man.frontend_values.full_screen_message_request_id;
        snap.music.player_dead = fe_man.frontend_values.hp_max_uncapped > 0
            && fe_man.frontend_values.player_hp == 0;
        if let Ok(data_man) = unsafe { GameDataMan::instance() } {
            snap.music.boss_active = data_man.boss_fight_active;
            if snap.music.boss_active {
                snap.music.bosses = read_boss_music_tags(fe_man, world);
            }
        }
    }
    let mut popup_top_job = 0;
    if let Ok(menu_man) = unsafe { CSMenuManImp::instance() } {
        snap.disable_mouse_cursor = menu_man.disable_mouse_cursor;
        popup_top_job = menu_man
            .popup_menu
            .map_or(0, |popup| read_popup_top_job(popup.as_ptr() as usize));

        if let Some(is_active) = unsafe {
            safe_owned_ref(ptr::addr_of!(menu_man.system_announce_view_model))
                .and_then(|vm| safe_nonnull_ref(ptr::addr_of!(vm.view)))
                .map(|v| v.is_active)
        } {
            snap.announce_view_valid = true;
            snap.announce_active = is_active;
        }
    }
    snap.has_popup_menu = is_popup_menu_active(popup_top_job, snap.fe_hud_state);
    snap.menu_open = compute_menu_open(
        snap.disable_mouse_cursor,
        snap.mouse_show_cursor,
        snap.announce_view_valid,
        snap.announce_active,
    );

    // 3. Player & animation check (WorldChrMan — guard main_player, modules, physics, time_act!)
    if let Some(world) = world {
        if let Some(chr_cam) = unsafe { safe_opt_nonnull_ref(ptr::addr_of!(world.chr_cam)) } {
            snap.chr_cam_type = chr_cam.camera_type as u32;
        }
        if let Some(player) = unsafe { safe_opt_owned_ref(ptr::addr_of!(world.main_player)) } {
            let block = player.current_block_id;
            snap.music.block = (block != BlockId::none()).then_some(block);
            if let Some(modules) = unsafe { safe_owned_ref(ptr::addr_of!(player.chr_ins.modules)) }
            {
                if let Some(physics) = unsafe { safe_owned_ref(ptr::addr_of!(modules.physics)) } {
                    let p = physics.position;
                    if p.0.is_finite() && p.1.is_finite() && p.2.is_finite() {
                        snap.player_pos = Vec3::new(p.0, p.1, p.2);
                        snap.in_world = true;
                    }
                    let q = physics.orientation;
                    if let Some(fwd) = forward_from_orientation_xyzw(q.0, q.1, q.2, q.3) {
                        snap.player_forward = fwd;
                        snap.player_yaw = fwd.x.atan2(fwd.z);
                    }
                }
                let mut flag_dodging = false;
                if let Some(action_flag) =
                    unsafe { safe_owned_ref(ptr::addr_of!(modules.action_flag)) }
                {
                    flag_dodging = action_flag.action_modifiers_flags.dodging();
                }
                if let Some(action_req) =
                    unsafe { safe_owned_ref(ptr::addr_of!(modules.action_request)) }
                {
                    snap.movement_raw_input = action_req.movement_request_flags.raw_input();
                    snap.movement_input_duration = action_req.movement_request_duration;
                }
                if let Some(data) = unsafe { safe_owned_ref(ptr::addr_of!(modules.data)) } {
                    snap.cast_hard_controlled = data.hp <= 0;
                    if data.max_hp > 0 && data.hp <= 0 {
                        snap.music.player_dead = true;
                    }
                }
                if let Some(time_act) = unsafe { safe_owned_ref(ptr::addr_of!(modules.time_act)) } {
                    let idx = (time_act.read_idx as usize).min(time_act.anim_queue.len() - 1);
                    let cur_anim = &time_act.anim_queue[idx];
                    snap.anim_id = cur_anim.anim_id;
                    snap.anim_time = cur_anim.play_time;
                    snap.anim_length = cur_anim.anim_length;
                    snap.cast_hard_controlled |= is_cast_interrupting_status_anim(snap.anim_id);
                }
                if let Some(throw_mod) = unsafe { safe_owned_ref(ptr::addr_of!(modules.throw)) } {
                    if let Some(tn) = unsafe { safe_owned_ref(ptr::addr_of!(throw_mod.throw_node)) } {
                        snap.in_throw_or_execution = matches!(
                            tn.throw_state,
                            ThrowNodeState::InThrowAttacker
                                | ThrowNodeState::InThrowTarget
                                | ThrowNodeState::DeathAttacker
                                | ThrowNodeState::DeathTarget
                        );
                        snap.cast_hard_controlled |= matches!(
                            tn.throw_state,
                            ThrowNodeState::InThrowTarget | ThrowNodeState::DeathTarget
                        );
                    }
                }
                if !snap.cast_hard_controlled && is_ffxiv_custom_anim(snap.anim_id) {
                    if let Some(effects) =
                        unsafe { safe_owned_ref(ptr::addr_of!(player.chr_ins.special_effect)) }
                    {
                        snap.cast_hard_controlled = effects.entries().take(512)
                            .any(|effect| is_cast_interrupting_effect(effect.param_id));
                    }
                }
                // Vanilla grace sit/rest/stand clips are 63000..=63079 & 63090; 63080 is W07a clean W_Event63080 (Kaiten).
                snap.is_sitting_at_grace = is_grace_animation(snap.anim_id);
                // Only treat `action_flag.dodging()` as a genuine roll when NOT in a hit-stagger
                // animation (4000..5999) or grace/spawn stand-up (63000), preventing false roll cancels.
                snap.is_dodging = is_roll_anim(snap.anim_id)
                    || (flag_dodging
                        && !is_hit_stagger_anim(snap.anim_id)
                        && (snap.anim_id % 100_000) != 63_000);
            }
        }
    }
    if let Ok(game_man) = unsafe { GameMan::instance() } {
        snap.in_npc_talk_cam = game_man.talk_esd_camera_param_id > 0;
        snap.music.save_requested = game_man.save_requested;
    }
    if snap.in_world {
        if let Ok(field) = unsafe { FieldArea::instance() } {
            snap.music.map_place_name_id = field.map_place_name_id;
            snap.music.save_map_name_id = field.save_map_name_id;
            snap.music.current_play_region_id = field.current_play_region_id;
        }
    }

    // 4. Camera check (CSCamera -> pers_cam_1 — guard OwnedPtr!)
    if let Ok(cs_cam) = unsafe { CSCamera::instance() } {
        if let Some(cam) = unsafe { safe_owned_ref(ptr::addr_of!(cs_cam.pers_cam_1)) } {
            let m = cam.matrix;
            let right = Vec3::new(m.0.0, m.0.1, m.0.2);
            let up = Vec3::new(m.1.0, m.1.1, m.1.2);
            let forward = Vec3::new(m.2.0, m.2.1, m.2.2);
            let pos = Vec3::new(m.3.0, m.3.1, m.3.2);

            let fov = cam.fov;
            let aspect = if cam.aspect_ratio.is_finite() && cam.aspect_ratio > 0.1 {
                cam.aspect_ratio
            } else if viewport_h > 0.0 {
                viewport_w / viewport_h
            } else {
                16.0 / 9.0
            };
            let near = if cam.near_plane.is_finite() && cam.near_plane > 1e-4 {
                cam.near_plane
            } else {
                0.05
            };
            let far = if cam.far_plane.is_finite() && cam.far_plane > near + 1.0 {
                cam.far_plane
            } else {
                25000.0
            };

            if fov.is_finite()
                && fov > 0.05
                && fov < 3.0
                && pos.is_finite()
                && right.length_squared() > 0.25
                && up.length_squared() > 0.25
                && forward.length_squared() > 0.25
            {
                let det = right.cross(up).dot(forward);
                let player_fwd_dot = if snap.in_world {
                    (snap.player_pos - pos).dot(forward)
                } else {
                    0.0
                };
                snap.camera = Some(CameraSnapshot {
                    right: right.normalize(),
                    up: up.normalize(),
                    forward: forward.normalize(),
                    pos,
                    fov,
                    aspect,
                    near,
                    far,
                    camera_mask: cs_cam.camera_mask,
                    det,
                    player_fwd_dot,
                });
            }
        }
    }

    // 5. Cutscene / loading / title suppression
    let is_death_cam = snap.chr_cam_type == ChrCamType::DeathCam as u32;
    let is_cutscene_cam = snap
        .camera
        .map(|c| (c.camera_mask & 0b0011_0000) != 0)
        .unwrap_or(true);
    snap.loading_or_cutscene = !snap.in_world
        || snap.camera.is_none()
        || snap.max_fade_alpha > 0.35
        || is_cutscene_cam
        || is_death_cam;

    snap
}

/// Exact camera-relative ray & Reverse-Z linear-depth basis matching `build_view_proj_reverse_z`.
/// Used by Pass A deferred decals (`PS_DECAL`) so GPU reconstructs `posRel = ray * viewZ` with
/// 1 single depth tap and zero `gInvViewProj` matrix precision loss.
#[derive(Debug, Clone, Copy)]
pub struct CameraRayBasis {
    pub cam_pos: Vec3,
    pub view_fwd: Vec3,
    pub right_tan_x: Vec3,
    pub up_tan_y: Vec3,
    /// `[p23, 0.0, -p22, 0.0]` such that `view_z = depth_params[0] / (raw_depth + depth_params[2])`.
    pub depth_params: [f32; 4],
    pub near: f32,
    pub far: f32,
}

impl Default for CameraRayBasis {
    fn default() -> Self {
        Self {
            cam_pos: Vec3::ZERO,
            view_fwd: Vec3::Z,
            right_tan_x: Vec3::X,
            up_tan_y: Vec3::Y,
            depth_params: [0.05, 0.0, 0.0, 0.0],
            near: 0.05,
            far: 25000.0,
        }
    }
}

/// Build both the Reverse-Z `view_proj` matrix and its exact paired `CameraRayBasis` from `cam`.
pub fn build_view_proj_and_ray_basis(
    cam: &CameraSnapshot,
    flip_x: bool,
    infinite_far: bool,
) -> (Mat4, CameraRayBasis) {
    let fwd_sign = if cam.player_fwd_dot < -0.05 { -1.0 } else { 1.0 };
    let view_fwd = cam.forward * fwd_sign;
    let view_up = cam.up;

    // Elden Ring CSCam matrix rows are already (right, up, forward) with det = +1.0 and
    // dot(player - cam, forward) > 0, so screen-right is +cam.right (== up.cross(forward)).
    // Re-orthogonalize cam.right against view_up/view_fwd while preserving its exact polarity.
    let mut view_right = cam.right - view_fwd * cam.right.dot(view_fwd) - view_up * cam.right.dot(view_up);
    if view_right.length_squared() < 1e-6 {
        view_right = view_up.cross(view_fwd);
    }
    view_right = view_right.normalize();
    if flip_x {
        view_right = -view_right;
    }

    let tx = -view_right.dot(cam.pos);
    let ty = -view_up.dot(cam.pos);
    let tz = -view_fwd.dot(cam.pos);

    let view = Mat4::from_cols(
        Vec4::new(view_right.x, view_up.x, view_fwd.x, 0.0),
        Vec4::new(view_right.y, view_up.y, view_fwd.y, 0.0),
        Vec4::new(view_right.z, view_up.z, view_fwd.z, 0.0),
        Vec4::new(tx, ty, tz, 1.0),
    );

    let tan_y = (0.5 * cam.fov).tan().max(1e-4);
    let tan_x = tan_y * cam.aspect.max(0.1);
    let f_y = 1.0 / tan_y;
    let f_x = 1.0 / tan_x;
    let n = cam.near.max(1e-4);
    let f = cam.far.max(n + 1.0);

    let (p22, p23) = if infinite_far {
        (0.0, n)
    } else {
        (-n / (f - n), (n * f) / (f - n))
    };

    let proj = Mat4::from_cols(
        Vec4::new(f_x, 0.0, 0.0, 0.0),
        Vec4::new(0.0, f_y, 0.0, 0.0),
        Vec4::new(0.0, 0.0, p22, 1.0),
        Vec4::new(0.0, 0.0, p23, 0.0),
    );

    let ray_basis = CameraRayBasis {
        cam_pos: cam.pos,
        view_fwd,
        right_tan_x: view_right * tan_x,
        up_tan_y: view_up * tan_y,
        depth_params: [p23, 0.0, -p22, if infinite_far { 1.0 } else { 0.0 }],
        near: n,
        far: f,
    };

    (proj * view, ray_basis)
}

/// Build a D3D12 Reverse-Z View-Projection matrix (`near -> 1.0`, `far -> 0.0`) from `CameraSnapshot`.
///
/// Auto-detects camera forward polarity from `player_fwd_dot` (with `flip_x` override for diagnostics).
/// Returns a column-major `glam::Mat4` (`clip = vp * Vec4(world, 1.0)`).
pub fn build_view_proj_reverse_z(cam: &CameraSnapshot, flip_x: bool, infinite_far: bool) -> Mat4 {
    build_view_proj_and_ray_basis(cam, flip_x, infinite_far).0
}

/// Project a world position to screen pixel coordinates `(x, y, ndc_z)` for diagnostics.
pub fn project_world_to_screen(vp: &Mat4, world: Vec3, width: f32, height: f32) -> Option<[f32; 3]> {
    let clip = *vp * Vec4::new(world.x, world.y, world.z, 1.0);
    if clip.w <= 1e-4 {
        return None;
    }
    let ndc_x = clip.x / clip.w;
    let ndc_y = clip.y / clip.w;
    let ndc_z = clip.z / clip.w;
    let sx = (ndc_x * 0.5 + 0.5) * width;
    let sy = (0.5 - ndc_y * 0.5) * height;
    Some([sx, sy, ndc_z])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_menu_requires_a_top_job_or_the_popup_hud_state() {
        const TOP_JOB_INDEX: usize = 0xb0 / std::mem::size_of::<usize>();
        let mut manager = [0usize; TOP_JOB_INDEX + 1];
        let top_job = read_popup_top_job(manager.as_ptr() as usize);
        assert!(!is_popup_menu_active(top_job, 3));
        assert!(is_popup_menu_active(top_job, 2));

        manager[TOP_JOB_INDEX] = 1;
        let top_job = read_popup_top_job(manager.as_ptr() as usize);
        assert!(is_popup_menu_active(top_job, 3));
        assert!(is_popup_menu_active(read_popup_top_job(0), 2));
    }

    #[test]
    fn cast_movement_uses_only_debounced_native_input() {
        let mut snap = GameSnapshot {
            player_pos: Vec3::splat(10.0),
            movement_input_duration: 1.0,
            ..GameSnapshot::default()
        };
        assert!(!snap.has_cast_move_input());
        snap.movement_raw_input = true;
        snap.movement_input_duration = 1.0 / 60.0;
        assert!(!snap.has_cast_move_input());
        snap.movement_input_duration = 2.0 / 60.0;
        assert!(snap.has_cast_move_input());
        snap.movement_input_duration = f32::NAN;
        assert!(!snap.has_cast_move_input());
        assert!(is_cast_interrupting_status_anim(5_840));
        assert!(is_cast_interrupting_status_anim(5_850));
        assert!(!is_cast_interrupting_status_anim(5_800));
        assert!(!is_cast_interrupting_effect(1884)); // Sleep buildup
    }

    #[test]
    fn valid_user_ptr_rejects_null_low_and_unaligned() {
        assert!(!is_valid_user_ptr::<u64>(0));
        assert!(!is_valid_user_ptr::<u64>(0x100));
        assert!(!is_valid_user_ptr::<u64>(0x10001));
        assert!(!is_valid_user_ptr::<u64>(usize::MAX));
        let local: u64 = 42;
        assert!(is_valid_user_ptr::<u64>(&local as *const u64 as usize));
    }

    #[test]
    fn reverse_z_maps_near_to_one_and_far_to_zero() {
        let cam = CameraSnapshot {
            right: Vec3::X,
            up: Vec3::Y,
            forward: Vec3::NEG_Z,
            pos: Vec3::ZERO,
            fov: std::f32::consts::FRAC_PI_2,
            aspect: 16.0 / 9.0,
            near: 0.1,
            far: 1000.0,
            camera_mask: 0,
            det: -1.0,
            player_fwd_dot: 5.0,
        };
        let vp = build_view_proj_reverse_z(&cam, false, false);

        let p_near =
            project_world_to_screen(&vp, Vec3::new(0.0, 0.0, -0.1), 1920.0, 1080.0).unwrap();
        assert!((p_near[0] - 960.0).abs() < 1e-3);
        assert!((p_near[1] - 540.0).abs() < 1e-3);
        assert!((p_near[2] - 1.0).abs() < 1e-4);

        let p_far =
            project_world_to_screen(&vp, Vec3::new(0.0, 0.0, -1000.0), 1920.0, 1080.0).unwrap();
        assert!(p_far[2].abs() < 1e-4);

        let p_right =
            project_world_to_screen(&vp, Vec3::new(1.0, 0.0, -5.0), 1920.0, 1080.0).unwrap();
        assert!(p_right[0] > 960.0);
        let p_up =
            project_world_to_screen(&vp, Vec3::new(0.0, 1.0, -5.0), 1920.0, 1080.0).unwrap();
        assert!(p_up[1] < 540.0);
    }

    #[test]
    fn elden_ring_det_pos_one_camera_preserves_right_polarity() {
        // Real Elden Ring CSCam: right = +X, up = +Y, forward = +Z -> det = +1.0, dot(P-C, fwd) > 0.
        let cam = CameraSnapshot {
            right: Vec3::X,
            up: Vec3::Y,
            forward: Vec3::Z,
            pos: Vec3::ZERO,
            fov: 0.838,
            aspect: 16.0 / 9.0,
            near: 0.05,
            far: 10000.0,
            camera_mask: 0,
            det: 1.0,
            player_fwd_dot: 4.73,
        };
        let vp = build_view_proj_reverse_z(&cam, false, false);
        // Point along +cam.right (+1, 0, +5) MUST project to right half of screen (> 1280)
        let p_right =
            project_world_to_screen(&vp, Vec3::new(1.0, 0.0, 5.0), 2560.0, 1440.0).unwrap();
        assert!(p_right[0] > 1280.0, "expected right of center, got {}", p_right[0]);
        let p_left =
            project_world_to_screen(&vp, Vec3::new(-1.0, 0.0, 5.0), 2560.0, 1440.0).unwrap();
        assert!(p_left[0] < 1280.0, "expected left of center, got {}", p_left[0]);
    }

    #[test]
    fn reverse_z_infinite_far_matches_near_over_z() {
        let cam = CameraSnapshot {
            right: Vec3::X,
            up: Vec3::Y,
            forward: Vec3::NEG_Z,
            pos: Vec3::ZERO,
            fov: 0.785398,
            aspect: 16.0 / 9.0,
            near: 0.05,
            far: 25000.0,
            camera_mask: 0,
            det: -1.0,
            player_fwd_dot: 5.0,
        };
        let vp = build_view_proj_reverse_z(&cam, false, true);
        let p = project_world_to_screen(&vp, Vec3::new(0.0, 0.0, -5.0), 2560.0, 1440.0).unwrap();
        assert!((p[2] - 0.01).abs() < 1e-5);
    }

    #[test]
    fn roll_anim_and_player_orientation_forward_work() {
        assert!(is_roll_anim(60000));
        assert!(is_roll_anim(29060001));
        assert!(is_roll_anim(60120));
        assert!(is_roll_anim(27110));
        assert!(!is_roll_anim(29030000));
        assert!(!is_roll_anim(0));
        // W07a clean a000 Event slots (60130..=60490) must NEVER be misclassified as rolls
        for non_roll in [60130, 60131, 60220, 60241, 60265, 60455, 60460, 60470, 60471, 60481, 60490] {
            assert!(!is_roll_anim(non_roll), "W07a Event slot {non_roll} must not be a roll");
        }

        // Identity quaternion faces -Z (verified from real Elden Ring player movement)
        let fwd_id = forward_from_orientation_xyzw(0.0, 0.0, 0.0, 1.0).unwrap();
        assert!((fwd_id - Vec3::NEG_Z).length() < 1e-5);
        // 90 deg around Y maps -Z to -X
        let q90 = Quat::from_rotation_y(std::f32::consts::FRAC_PI_2);
        let fwd_90 = forward_from_orientation_xyzw(q90.x, q90.y, q90.z, q90.w).unwrap();
        assert!((fwd_90 - Vec3::NEG_X).length() < 1e-5);
    }

    #[test]
    fn menu_auto_hide_detects_all_menu_signals_and_stays_orthogonal_to_f8() {
        // Active 3D gameplay
        assert!(!compute_menu_open(true, false, true, true));
        // Esc / System menu via FeSystemAnnounceView::is_active == false
        assert!(compute_menu_open(true, false, true, false));
        // Cursor shown via CSMouseMan::show_cursor == true
        assert!(compute_menu_open(true, true, true, true));
        // MenuMan cursor enabled (disable_mouse_cursor == false)
        assert!(compute_menu_open(false, false, true, true));
        // Uninitialized announce view must not falsely trigger menu_open
        assert!(!compute_menu_open(true, false, false, false));

        // F8 orthogonality & menu auto-hide
        assert!(compute_overlay_visible(true, true, false, false));
        assert!(!compute_overlay_visible(true, true, true, false));
        assert!(!compute_overlay_visible(true, true, false, true));
        assert!(!compute_overlay_visible(false, true, false, false));
        assert!(!compute_overlay_visible(false, false, false, false));
        assert!(compute_overlay_visible(true, false, true, false));
    }
}
