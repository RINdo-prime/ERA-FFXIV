use std::ptr;
use std::time::{Duration, Instant};

use eldenring::cs::{
    ChrIns, ChrInsExt, EquipParamAccessory, SoloParamRepository, SpEffectParam, WorldChrMan,
};
use eldenring::param::{EQUIP_PARAM_ACCESSORY_ST, SP_EFFECT_PARAM_ST};
use fromsoftware_shared::FromStatic;
use parking_lot::Mutex;

use crate::combat::boss_telegraph_table::TelegraphDangerTier;
use crate::combat::target::{
    safe_opt_owned_mut, safe_owned_mut, safe_owned_ref, safe_resolve_chr_ins_mut, TargetHandleKey,
};
use crate::combat::telegraph_probe::{ActiveEnemyTelegraph, TelegraphPhase};
use crate::combat::world_scan::{
    is_explicit_friendly_or_neutral_team, is_friendly_or_ghost_chr_type,
};
use crate::desktop_data::{lookup_item_fmg_name, ItemNameCategory};
use crate::weapon_detect::safe_solo_param_file;

#[derive(Clone, Copy)]
struct Windup {
    target: TargetHandleKey,
    anim_id: i32,
    attack_ids: [i32; 4],
    attack_count: u8,
    valid_until: Instant,
    attack_until: Instant,
}

impl Windup {
    fn matches(self, anim_id: Option<i32>, atk_id: i32, now: Instant) -> bool {
        now < self.attack_until
            && atk_id > 0
            && anim_id == Some(self.anim_id)
            && self.attack_ids[..usize::from(self.attack_count.min(4))].contains(&atk_id)
    }
}

#[derive(Clone, Copy)]
struct Control {
    target: TargetHandleKey,
    slow_until: Option<Instant>,
    stun_until: Option<Instant>,
    stun_resist_until: Option<Instant>,
    interrupted: Option<Windup>,
    /// Native address, original and applied speed. Validate the identity again before restoring.
    speed: Option<(usize, f32, f32)>,
}

impl Control {
    fn new(target: TargetHandleKey) -> Self {
        Self {
            target,
            slow_until: None,
            stun_until: None,
            stun_resist_until: None,
            interrupted: None,
            speed: None,
        }
    }
}

#[derive(Default)]
struct NativeState {
    windups: Vec<Windup>,
    controls: Vec<Control>,
    enmity_effect_id: Option<i32>,
    enmity_probe_after: Option<Instant>,
    applied_enmity: Option<(usize, i32)>,
}

static NATIVE: Mutex<NativeState> = Mutex::new(NativeState {
    windups: Vec::new(),
    controls: Vec::new(),
    enmity_effect_id: None,
    enmity_probe_after: None,
    applied_enmity: None,
});

fn control_for(controls: &mut Vec<Control>, target: TargetHandleKey) -> Option<&mut Control> {
    let index = if let Some(index) = controls.iter().position(|control| control.target == target) {
        index
    } else if target.is_valid() && controls.len() < 24 {
        controls.push(Control::new(target));
        controls.len() - 1
    } else {
        return None;
    };
    controls.get_mut(index)
}

pub(super) fn clear_controls() {
    let mut state = NATIVE.lock();
    state.windups.clear();
    for control in &mut state.controls {
        control.slow_until = None;
        control.stun_until = None;
        control.stun_resist_until = None;
        control.interrupted = None;
    }
}

pub(crate) fn sync_interruptible_casts(active: &[ActiveEnemyTelegraph], now: Instant) {
    if !super::is_active() {
        return;
    }
    let mut state = NATIVE.lock();
    state.windups.clear();
    state.windups.extend(
        active
            .iter()
            .filter(|tele| {
                tele.phase == TelegraphPhase::Windup
                    && tele.danger == TelegraphDangerTier::Normal
                    && tele.associated_atk_id_count > 0
            })
            .map(|tele| Windup {
                target: tele.handle,
                anim_id: tele.anim_id,
                attack_ids: tele.associated_atk_ids,
                attack_count: tele.associated_atk_id_count,
                valid_until: now + Duration::from_millis(150),
                attack_until: now
                    + Duration::from_secs_f32(
                        (tele.anim_length - tele.anim_time).clamp(0.25, 5.0) + 0.25,
                    ),
            }),
    );
}

pub fn can_interrupt(target: TargetHandleKey) -> bool {
    let now = Instant::now();
    NATIVE
        .lock()
        .windups
        .iter()
        .any(|w| w.target == target && w.valid_until > now)
}

pub fn interrupt(target: TargetHandleKey, now: Instant) -> bool {
    let mut native = NATIVE.lock();
    let Some(windup) = native
        .windups
        .iter()
        .position(|w| w.target == target && w.valid_until > now)
        .map(|index| native.windups.swap_remove(index))
    else {
        return false;
    };
    let Some(control) = control_for(&mut native.controls, target) else {
        return false;
    };
    control.interrupted = Some(windup);
    true
}

pub fn stun(target: TargetHandleKey, now: Instant) {
    let mut native = NATIVE.lock();
    if let Some(control) = control_for(&mut native.controls, target) {
        if control.stun_resist_until.is_none_or(|until| now >= until) {
            control.stun_until = Some(now + Duration::from_secs(5));
            control.stun_resist_until = Some(now + Duration::from_secs(20));
        }
    }
}

pub fn enemy_control_remaining(target: TargetHandleKey, now: Instant) -> (f32, f32) {
    let native = NATIVE.lock();
    let remaining = |until: Option<Instant>| {
        until.map_or(0.0, |end| end.saturating_duration_since(now).as_secs_f32())
    };
    native
        .controls
        .iter()
        .find(|c| c.target == target)
        .map_or((0.0, 0.0), |c| {
            (remaining(c.slow_until), remaining(c.stun_until))
        })
}

pub(crate) fn attacker_effects(
    target: TargetHandleKey,
    anim_id: Option<i32>,
    atk_id: i32,
    slow_on_contact: bool,
    now: Instant,
) -> bool {
    let mut native = NATIVE.lock();
    let cancelled = native
        .controls
        .iter()
        .find(|c| c.target == target)
        .is_some_and(|c| {
            c.stun_until.is_some_and(|until| now < until)
                || c.interrupted
                    .is_some_and(|cast| cast.matches(anim_id, atk_id, now))
        });
    if !cancelled && slow_on_contact {
        if let Some(control) = control_for(&mut native.controls, target) {
            control.slow_until = Some(now + Duration::from_secs(15));
        }
    }
    cancelled
}

pub(crate) unsafe fn step_native(world: Option<&mut WorldChrMan>, now: Instant) {
    let tank = *super::TANK.lock();
    let mut native = NATIVE.lock();
    let Some(world) = world else {
        native.applied_enmity = None;
        native.controls.clear();
        return;
    };
    if let Some(player) = safe_opt_owned_mut(ptr::addr_of_mut!(world.main_player)) {
        let weight = if !tank.active {
            0.0
        } else if tank.grit {
            tank.enmity
        } else if tank.guard_until.is_some_and(|until| until > now) {
            tank.enmity.max(1.0)
        } else {
            0.0
        };
        step_enmity(&mut native, &mut player.chr_ins, weight, now);
    }
    native.controls.retain_mut(|control| {
        let Some(enemy) = safe_resolve_chr_ins_mut(world, control.target.to_handle()) else {
            return false;
        };
        if is_friendly_or_ghost_chr_type(enemy.chr_type)
            || is_explicit_friendly_or_neutral_team(enemy.team_type)
        {
            return false;
        }
        let living = tank.active && !enemy.chr_flags1c5.death_flag();
        let stunned = living && control.stun_until.is_some_and(|until| until > now);
        let slowed = living && control.slow_until.is_some_and(|until| until > now);
        let speed = if stunned {
            0.0
        } else if slowed {
            0.8
        } else {
            1.0
        };
        update_speed(control, enemy, speed);
        if let Some(interrupt) = control.interrupted {
            if !living
                || now >= interrupt.attack_until
                || read_animation(enemy) != Some(interrupt.anim_id)
            {
                control.interrupted = None;
            }
        }
        stunned
            || slowed
            || control.interrupted.is_some()
            || control.speed.is_some()
            || (living && control.stun_resist_until.is_some_and(|until| until > now))
    });
}

pub(crate) unsafe fn read_animation(chr: &ChrIns) -> Option<i32> {
    let modules = safe_owned_ref(ptr::addr_of!(chr.modules))?;
    let time = safe_owned_ref(ptr::addr_of!(modules.time_act))?;
    time.anim_queue
        .get(time.read_idx as usize)
        .map(|anim| anim.anim_id)
}

unsafe fn update_speed(control: &mut Control, enemy: &mut ChrIns, multiplier: f32) {
    let old = control.speed.take();
    let Some(modules) = safe_owned_mut(ptr::addr_of_mut!(enemy.modules)) else {
        return;
    };
    let Some(behavior) = safe_owned_mut(ptr::addr_of_mut!(modules.behavior)) else {
        return;
    };
    if behavior.owner.as_ptr() != enemy as *mut ChrIns {
        return;
    }
    let address = ptr::from_mut(behavior) as usize;
    let original = old
        .filter(|&(saved, _, applied)| saved == address && behavior.animation_speed == applied)
        .map_or(behavior.animation_speed, |(_, baseline, _)| baseline);
    if !original.is_finite() || original <= 0.0 {
        return;
    }
    let applied = original * multiplier;
    behavior.animation_speed = applied;
    if multiplier != 1.0 {
        control.speed = Some((address, original, applied));
    }
}

unsafe fn find_enmity_effect() -> Option<i32> {
    let repo = SoloParamRepository::instance().ok()?;
    let effects = safe_solo_param_file::<SpEffectParam>(repo)?;
    let accessories = safe_solo_param_file::<EquipParamAccessory>(repo)?;
    accessories
        .rows::<EQUIP_PARAM_ACCESSORY_ST>()
        .filter_map(|(id, row)| {
            [
                row.ref_id(),
                row.resident_sp_effect_id1(),
                row.resident_sp_effect_id2(),
            ]
            .into_iter()
            .find(|&id| {
                id > 0
                    && effects
                        .get_row_by_id::<SP_EFFECT_PARAM_ST>(id as u32)
                        .is_some_and(|e| {
                            e.target_priority().is_finite() && e.target_priority() != 0.0
                        })
            })
            .map(|effect| (id, effect))
        })
        .find_map(|(id, effect)| {
            let name = lookup_item_fmg_name(ItemNameCategory::Accessory, id)?;
            matches!(
                name.as_str(),
                "Shabriri's Woe" | "夏玻利利之祸" | "夏玻利利之禍" | "シャブリリの禍"
            )
            .then_some(effect)
        })
}

unsafe fn step_enmity(state: &mut NativeState, player: &mut ChrIns, weight: f32, now: Instant) {
    let identity = ptr::from_mut(player) as usize;
    if state
        .applied_enmity
        .is_some_and(|(owner, _)| owner != identity)
    {
        state.applied_enmity = None;
    }
    if weight > 0.0
        && state.enmity_effect_id.is_none()
        && state.enmity_probe_after.is_none_or(|after| now >= after)
    {
        state.enmity_probe_after = Some(now + Duration::from_secs(5));
        state.enmity_effect_id = find_enmity_effect();
    }
    let Some(id) = state.enmity_effect_id else {
        return;
    };
    let entry = |player: &ChrIns| {
        safe_owned_ref(ptr::addr_of!(player.special_effect))?
            .entries()
            .take(512)
            .find(|entry| entry.param_id == id)
            .map(|entry| entry as *const _ as *mut eldenring::cs::SpecialEffectEntry)
    };
    if weight <= 0.0 {
        if state.applied_enmity.take().is_some() {
            if let Some(active) = entry(player) {
                ptr::addr_of_mut!((*active).removal_timer).write(0.001);
            }
        }
        return;
    }
    if entry(player).is_none() {
        player.apply_speffect(id, true);
        if entry(player).is_some() {
            state.applied_enmity = Some((identity, id));
        }
    }
    if state.applied_enmity.is_some() {
        if let Some(active) = entry(player) {
            ptr::addr_of_mut!((*active).removal_timer).write(0.25);
        }
    }
}
