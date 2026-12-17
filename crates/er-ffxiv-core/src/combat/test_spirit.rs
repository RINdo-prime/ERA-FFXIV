//! The Scholar test spirit uses an engine-owned debug slot and the existing damage task.

use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use eldenring::cs::{BlockId, ChrIns, ChrSetEntry, WorldChrMan};
use eldenring::position::HavokPosition;
use glam::Vec3;
use parking_lot::Mutex;

use super::dummy::{spawn_debug_dummy, FFXIV_ORIENTAL_DUMMY_NPC_ID};
use super::target::{
    is_valid_user_ptr, safe_opt_owned_ref, safe_owned_mut, safe_owned_ref, TargetHandleKey,
};

// Distinguish our debug spawn from F7's c4351 (entity 0), including late streaming completion.
const TEST_ENTITY_ID: i32 = 0x4552_4101;
const TEST_TEAM: u8 = 47;
const TEST_HP: i32 = 1600;
const SPAWN_TIMEOUT: Duration = Duration::from_secs(3);
pub(crate) const NAME: &str = "测试友灵";

#[derive(Clone, Copy, PartialEq, Eq)]
struct Site {
    world: usize,
    player: usize,
    block: BlockId,
}

#[derive(Clone, Copy)]
enum Phase {
    Idle,
    Streaming {
        site: Site,
        until: Instant,
    },
    Active {
        site: Site,
        key: TargetHandleKey,
        anchor: Vec3,
    },
}

struct State {
    phase: Phase,
    reusable: Option<(Site, TargetHandleKey)>,
    owns_spawn: bool,
    toggle: bool,
}

static STATE: Mutex<State> = Mutex::new(State {
    phase: Phase::Idle,
    reusable: None,
    owns_spawn: false,
    toggle: false,
});
static WORLD_READY: AtomicBool = AtomicBool::new(false);
static WORLD_EXIT: AtomicBool = AtomicBool::new(false);
static NOTICE: Mutex<Option<String>> = Mutex::new(None);

pub(crate) fn notify(message: impl Into<String>) {
    *NOTICE.lock() = Some(message.into());
}

pub(crate) fn take_notice() -> Option<String> {
    NOTICE.lock().take()
}

pub(crate) fn publish_world_ready(ready: bool) {
    if WORLD_READY.swap(ready, Ordering::AcqRel) && !ready {
        WORLD_EXIT.store(true, Ordering::Release);
        super::damage_bridge::clear_party_hit_probes();
    }
}

pub(crate) fn clear_on_detach() {
    WORLD_READY.store(false, Ordering::Release);
    WORLD_EXIT.store(true, Ordering::Release);
    if let Some(mut state) = STATE.try_lock() {
        state.phase = Phase::Idle;
        state.reusable = None;
        state.toggle = false;
    }
}

pub(crate) fn request_toggle() {
    if WORLD_READY.load(Ordering::Acquire) {
        let mut state = STATE.lock();
        state.toggle = !state.toggle;
    } else {
        notify("进入游戏后可召唤测试友灵。");
    }
}

pub(crate) fn active_handle() -> Option<TargetHandleKey> {
    if !WORLD_READY.load(Ordering::Acquire) || WORLD_EXIT.load(Ordering::Acquire) {
        return None;
    }
    match STATE.lock().phase {
        Phase::Active { key, .. } => Some(key),
        _ => None,
    }
}

pub(super) fn is_test_spirit(chr: &ChrIns) -> bool {
    chr.npc_id == FFXIV_ORIENTAL_DUMMY_NPC_ID && chr.event_entity_id == TEST_ENTITY_ID as u32
}

unsafe fn debug_spirits(world: &WorldChrMan) -> impl Iterator<Item = *mut ChrIns> + '_ {
    let set = &world.debug_chr_set;
    let count = set.capacity as usize;
    let raw = ptr::read_unaligned(ptr::addr_of!(set.entries).cast::<usize>());
    let entries = if (1..=4096).contains(&count) && is_valid_user_ptr::<ChrSetEntry<ChrIns>>(raw) {
        std::slice::from_raw_parts(raw as *const ChrSetEntry<ChrIns>, count)
    } else {
        &[]
    };
    entries.iter().filter_map(|entry| {
        let raw = ptr::read_unaligned(ptr::addr_of!(entry.chr_ins).cast::<usize>());
        if !is_valid_user_ptr::<ChrIns>(raw) {
            return None;
        }
        is_test_spirit(&*(raw as *const ChrIns)).then_some(raw as *mut ChrIns)
    })
}

/// Revalidate against the current debug set every time. The shared state carries only a handle.
pub(crate) unsafe fn live_slot(world: &WorldChrMan) -> Option<*mut ChrIns> {
    let key = active_handle()?;
    debug_spirits(world).find(|&raw| {
        let chr = &*raw;
        TargetHandleKey::from_handle(chr.field_ins_handle) == key
            && !chr.debug_flags.character_disabled()
            && !chr.chr_flags1c5.death_flag()
            && safe_owned_ref(ptr::addr_of!(chr.modules))
                .and_then(|mods| safe_owned_ref(ptr::addr_of!(mods.data)))
                .is_some_and(|data| data.hp > 0)
    })
}

unsafe fn player_site(world: &WorldChrMan) -> Option<(Site, Vec3, Vec3)> {
    let player = safe_opt_owned_ref(ptr::addr_of!(world.main_player))?;
    let modules = safe_owned_ref(ptr::addr_of!(player.chr_ins.modules))?;
    let physics = safe_owned_ref(ptr::addr_of!(modules.physics))?;
    let p = physics.position;
    let pos = Vec3::new(p.0, p.1, p.2);
    let q = physics.orientation;
    let forward =
        crate::game_state::forward_from_orientation_xyzw(q.0, q.1, q.2, q.3).unwrap_or(Vec3::NEG_Z);
    let site = Site {
        world: ptr::addr_of!(*world) as usize,
        player: ptr::addr_of!(*player) as usize,
        block: player.current_block_id,
    };
    pos.is_finite().then_some((site, pos, forward))
}

fn spawn_position(pos: Vec3, forward: Vec3) -> Vec3 {
    let forward = Vec3::new(forward.x, 0.0, forward.z)
        .try_normalize()
        .unwrap_or(Vec3::NEG_Z);
    let right = forward.cross(Vec3::Y);
    pos + (forward + right) * (2.5 * std::f32::consts::FRAC_1_SQRT_2) + Vec3::Y * 0.04
}

fn freeze(chr: &mut ChrIns) {
    chr.team_type = TEST_TEAM;
    chr.debug_flags.set_disabled_movement(true);
    chr.debug_flags.set_disabled_secondary_actions(true);
}

fn hide(chr: &mut ChrIns) {
    if !chr.debug_flags.character_disabled() {
        freeze(chr);
        chr.debug_flags.set_disabled_hit(true);
        chr.debug_flags.set_character_disabled(true);
    }
}

unsafe fn retire(world: &mut WorldChrMan) {
    if let Some(creator) = safe_owned_mut(ptr::addr_of_mut!(world.debug_chr_creator)) {
        if creator.spawn && creator.init_data.event_entity_id == TEST_ENTITY_ID {
            creator.spawn = false;
        }
    }
    // Match the engine-owned F7 slot lifecycle: disable/hide the ChrIns and let streaming own it.
    for raw in debug_spirits(world) {
        hide(&mut *raw);
    }
}

unsafe fn activate(
    world: &mut WorldChrMan,
    site: Site,
    reuse: Option<(TargetHandleKey, Vec3)>,
) -> Option<Phase> {
    for raw in debug_spirits(world) {
        let chr = &mut *raw;
        let key = TargetHandleKey::from_handle(chr.field_ins_handle);
        let disabled = chr.debug_flags.character_disabled();
        if !key.is_valid()
            || chr.chr_flags1c5.death_flag()
            || match reuse {
                Some((previous, _)) => key != previous || !disabled,
                None => disabled,
            }
        {
            continue;
        }
        freeze(chr);
        let Some(modules) = safe_owned_mut(ptr::addr_of_mut!(chr.modules)) else {
            continue;
        };
        let Some(data) = safe_owned_mut(ptr::addr_of_mut!(modules.data)) else {
            continue;
        };
        let Some(physics) = safe_owned_mut(ptr::addr_of_mut!(modules.physics)) else {
            continue;
        };
        let p = physics.position;
        let anchor = reuse.map_or(Vec3::new(p.0, p.1, p.2), |(_, pos)| pos);
        if (data.hp <= 0 && reuse.is_none()) || data.max_hp <= 0 || !anchor.is_finite() {
            continue;
        }
        data.base_hp = TEST_HP;
        data.max_hp = TEST_HP;
        data.max_uncapped_hp = TEST_HP;
        data.hp = TEST_HP;
        physics.position = HavokPosition(anchor.x, anchor.y, anchor.z, 0.0);
        physics.chr_proxy_pos_update_requested = true;
        chr.debug_flags.set_disabled_hit(false);
        chr.debug_flags.set_character_disabled(false);
        notify("已召唤测试友灵（1600 HP）。");
        return Some(Phase::Active { site, key, anchor });
    }
    None
}

unsafe fn maintain_anchor(world: &mut WorldChrMan, key: TargetHandleKey, anchor: Vec3) -> bool {
    let mut active = None;
    for raw in debug_spirits(world) {
        let chr = &mut *raw;
        if TargetHandleKey::from_handle(chr.field_ins_handle) == key {
            active = Some(raw);
        } else {
            // A canceled stream can finish after a subsequent summon.
            hide(chr);
        }
    }
    let Some(raw) = active else {
        return false;
    };
    let chr = &mut *raw;
    if chr.debug_flags.character_disabled() {
        return false;
    }
    freeze(chr);
    let Some(modules) = safe_owned_mut(ptr::addr_of_mut!(chr.modules)) else {
        return false;
    };
    let Some(data) = safe_owned_ref(ptr::addr_of!(modules.data)) else {
        return false;
    };
    let Some(physics) = safe_owned_mut(ptr::addr_of_mut!(modules.physics)) else {
        return false;
    };
    if data.hp <= 0 || chr.chr_flags1c5.death_flag() {
        // A zero-HP synthetic probe can leave a reusable shell. Native death owns its own flags.
        return false;
    }
    let p = physics.position;
    let current = Vec3::new(p.0, p.1, p.2);
    if super::dummy::should_snap_dummy_to_anchor(current, anchor) {
        physics.position = HavokPosition(anchor.x, anchor.y, anchor.z, 0.0);
        physics.chr_proxy_pos_update_requested = true;
    }
    true
}

/// Called before refreshing the party roster at ChrIns_PreBehaviorSafe.
pub(super) unsafe fn step(world: Option<&mut WorldChrMan>, now: Instant) {
    let mut state = STATE.lock();
    let toggled = std::mem::take(&mut state.toggle);
    let exited = WORLD_EXIT.swap(false, Ordering::AcqRel);
    if !state.owns_spawn && !toggled {
        return;
    }
    let Some(world) = world else {
        state.phase = Phase::Idle;
        state.reusable = None;
        return;
    };
    let site = if !exited && WORLD_READY.load(Ordering::Acquire) {
        player_site(world)
    } else {
        None
    };
    let Some((site, pos, forward)) = site else {
        if state.owns_spawn {
            retire(world);
            state.phase = Phase::Idle;
        }
        state.reusable = None;
        return;
    };
    match state.phase {
        Phase::Active {
            site: previous,
            key,
            anchor,
        } if !toggled
            && site == previous
            && pos.distance_squared(anchor) <= 140.0f32.powi(2)
            && maintain_anchor(world, key, anchor) => {}
        Phase::Streaming {
            site: previous,
            until,
        } if !toggled && site == previous => {
            if let Some(phase) = activate(world, site, None) {
                state.phase = phase;
            } else if now >= until {
                retire(world);
                state.phase = Phase::Idle;
                notify("测试友灵流式加载超时，请重试。");
            }
        }
        Phase::Idle if toggled => {
            let dst = spawn_position(pos, forward);
            let reused = state
                .reusable
                .take()
                .filter(|(previous, _)| *previous == site)
                .and_then(|(_, key)| activate(world, site, Some((key, dst))));
            if let Some(phase) = reused {
                state.owns_spawn = true;
                state.phase = phase;
            } else if spawn_debug_dummy(world, dst, TEST_ENTITY_ID) {
                state.owns_spawn = true;
                state.phase = Phase::Streaming {
                    site,
                    until: now + SPAWN_TIMEOUT,
                };
                notify("正在召唤测试友灵…");
            } else {
                notify("暂时无法召唤测试友灵，请重试。");
            }
        }
        Phase::Idle => retire(world),
        _ => {
            state.reusable = match state.phase {
                Phase::Active {
                    site: previous,
                    key,
                    ..
                } if previous == site => Some((site, key)),
                _ => None,
            };
            retire(world);
            state.phase = Phase::Idle;
            notify("测试友灵已移除。");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_is_two_and_a_half_meters_forward_right_in_the_players_frame() {
        let pos = Vec3::new(10.0, 2.0, 20.0);
        for fwd in [Vec3::NEG_Z, Vec3::X, Vec3::Z, Vec3::NEG_X] {
            let delta = spawn_position(pos, fwd) - pos;
            assert!((delta.x.hypot(delta.z) - 2.5).abs() < 1e-5);
            assert!(delta.dot(fwd) > 0.0);
            assert!(delta.dot(fwd.cross(Vec3::Y)) > 0.0);
            assert!((delta.y - 0.04).abs() < 1e-5);
        }
    }
}
