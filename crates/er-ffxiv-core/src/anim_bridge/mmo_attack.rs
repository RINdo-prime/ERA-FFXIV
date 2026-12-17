use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use eldenring::cs::WorldChrMan;
use eldenring::rotation::Quaternion as ErQuaternion;
use fromsoftware_shared::FromStatic;
use glam::Vec3;
use parking_lot::Mutex;

use super::{
    cancel_auto_face, is_enabled, is_stagger_or_death_anim, orientation_facing_dir_xz,
    safe_opt_owned_mut, safe_owned_mut, safe_owned_ref, PENDING_EXPECTED_ANIM_ID,
    PENDING_SKILL_ACTION_ID, REQUEST_COUNT, START_TIMEOUT_FRAMES,
};
use crate::combat::geometry::StartupHitProbe;
use crate::combat::target::{resolve_mmo_cast_target, TargetHandleKey};
use crate::combat::world_scan::read_player_combat_baseline;
use crate::{game_state, logging, overlay};

const STARTUP_HIT_WINDOW_SEC: f32 = 0.125;
static MMO_ATTACK_ALLOWED: AtomicBool = AtomicBool::new(false);
pub(super) static GLIDE_READY: AtomicBool = AtomicBool::new(false);

#[derive(Debug, PartialEq, Eq)]
pub(super) enum MmoAttackFrame {
    Waiting,
    Started,
    Playing,
    Ended,
}

/// The post-behavior time-act sample sees the new clip before the legacy STARTED observer.
pub(super) struct MmoAttackPlayback {
    expected_anim: i32,
    previous_anim: i32,
    play_time: f32,
    waited: u32,
    started: bool,
}

impl MmoAttackPlayback {
    pub(super) fn new(expected_anim: i32, previous_anim: i32, play_time: f32) -> Self {
        Self {
            expected_anim,
            previous_anim,
            play_time,
            waited: 0,
            started: false,
        }
    }

    pub(super) fn observe(&mut self, anim_id: i32, time: f32, length: f32) -> MmoAttackFrame {
        let in_clip = anim_id == self.expected_anim
            && time.is_finite()
            && length.is_finite()
            && time >= 0.0
            && time < length;
        let reset = time + 0.001 < self.play_time;
        if self.started {
            if in_clip && !reset {
                self.play_time = self.play_time.max(time);
                return MmoAttackFrame::Playing;
            }
            return MmoAttackFrame::Ended;
        }
        if in_clip && (self.previous_anim != anim_id || reset) {
            self.started = true;
            self.play_time = time;
            return MmoAttackFrame::Started;
        }
        self.previous_anim = anim_id;
        self.play_time = time;
        self.waited += 1;
        if self.waited >= START_TIMEOUT_FRAMES {
            MmoAttackFrame::Ended
        } else {
            MmoAttackFrame::Waiting
        }
    }

    pub(super) fn startup_hit_in_window(&self) -> bool {
        self.started && self.play_time < STARTUP_HIT_WINDOW_SEC
    }
}

struct Attack {
    request: u64,
    action: u32,
    target: TargetHandleKey,
    player: usize,
    playback: MmoAttackPlayback,
    facing: bool,
    startup_hit: Option<StartupHitProbe>,
}

impl Attack {
    fn release(&mut self, reason: &str) {
        if self.facing {
            logging::log_info(&format!(
                "W08c R5 facing release request={} action={} target={:?} t={:.3} reason={reason}",
                self.request, self.action, self.target, self.playback.play_time
            ));
            self.facing = false;
        }
    }
}

#[derive(Default)]
pub(super) struct MmoAttackState {
    pub(super) queued: Option<MmoAttackRequest>,
    waiting: Option<Attack>,
    active: Option<Attack>,
}

pub(super) struct MmoAttackRequest {
    pub(super) target: TargetHandleKey,
    pub(super) startup_hit: Option<StartupHitProbe>,
}

pub(super) static MMO_ATTACK: Mutex<MmoAttackState> = Mutex::new(MmoAttackState {
    queued: None,
    waiting: None,
    active: None,
});

impl MmoAttackState {
    pub(super) fn fired(&mut self, player: usize, previous_anim: i32, play_time: f32) {
        let (previous_anim, play_time) = self
            .active
            .as_ref()
            .filter(|attack| attack.player == player)
            .map(|attack| (attack.playback.expected_anim, attack.playback.play_time))
            .unwrap_or((previous_anim, play_time));
        self.waiting = self.queued.take().map(|request| Attack {
            request: REQUEST_COUNT.load(Ordering::Relaxed),
            action: PENDING_SKILL_ACTION_ID.load(Ordering::Acquire),
            target: request.target,
            player,
            playback: MmoAttackPlayback::new(
                PENDING_EXPECTED_ANIM_ID.load(Ordering::Acquire),
                previous_anim,
                play_time,
            ),
            facing: false,
            startup_hit: request.startup_hit,
        });
    }

    fn end_active(&mut self, reason: &str) {
        if let Some(mut attack) = self.active.take() {
            attack.release(reason);
        }
    }

    pub(super) fn cancel(&mut self, reason: &str) {
        self.queued = None;
        self.waiting = None;
        self.end_active(reason);
    }
}

pub(super) fn set_allowed(allowed: bool) {
    MMO_ATTACK_ALLOWED.store(allowed, Ordering::Release);
}

pub(super) fn step_in_task(step: u64) {
    let mut state = MMO_ATTACK.lock();
    if state.waiting.is_none() && state.active.is_none() {
        return;
    }
    if !MMO_ATTACK_ALLOWED.load(Ordering::Acquire) || !is_enabled() || overlay::is_faulted() {
        state.cancel("tracking-disabled");
        return;
    }
    if unsafe { step_live_attack(&mut state, step) }.is_none() {
        state.cancel("player-unavailable");
    }
}

unsafe fn step_live_attack(state: &mut MmoAttackState, step: u64) -> Option<()> {
    let world = WorldChrMan::instance_mut().ok()?;
    let player = safe_opt_owned_mut(ptr::addr_of_mut!(world.main_player))?;
    let chr = &mut player.chr_ins;
    let owner = ptr::from_mut(chr);
    let player_handle = TargetHandleKey::from_handle(chr.field_ins_handle);
    let modules = safe_owned_mut(ptr::addr_of_mut!(chr.modules))?;
    let time_act = safe_owned_ref(ptr::addr_of!(modules.time_act))?;
    let anim = time_act.anim_queue.get(time_act.read_idx as usize)?;
    let physics = ptr::from_mut(safe_owned_mut(ptr::addr_of_mut!(modules.physics))?);
    if (*physics).owner.as_ptr() != owner || safe_owned_ref(ptr::addr_of!(modules.data))?.hp <= 0 {
        return None;
    }
    let p = (*physics).position;
    let player_pos = Vec3::new(p.0, p.1, p.2);
    if !player_pos.is_finite() {
        return None;
    }
    if safe_owned_ref(ptr::addr_of!(modules.action_flag))?
        .action_modifiers_flags
        .dodging()
        || game_state::is_roll_anim(anim.anim_id)
    {
        state.cancel("roll");
        return Some(());
    }
    if is_stagger_or_death_anim(anim.anim_id) {
        state.cancel("stagger-or-death");
        return Some(());
    }

    let mut started = false;
    if let Some(waiting) = state.waiting.as_mut() {
        let observation = if waiting.player == owner as usize {
            waiting
                .playback
                .observe(anim.anim_id, anim.play_time, anim.anim_length)
        } else {
            MmoAttackFrame::Ended
        };
        match observation {
            MmoAttackFrame::Started => {
                state.end_active("new-instance");
                state.active = state.waiting.take();
                started = true;
            }
            MmoAttackFrame::Ended => state.waiting = None,
            _ => {}
        }
    }

    let Some(attack) = state.active.as_mut() else {
        return Some(());
    };
    if !started
        && (attack.player != owner as usize
            || attack
                .playback
                .observe(anim.anim_id, anim.play_time, anim.anim_length)
                == MmoAttackFrame::Ended)
    {
        state.end_active("animation-ended");
        return Some(());
    }
    if !started && !attack.facing && attack.startup_hit.is_none() {
        return Some(());
    }
    if started
        && ((*physics).is_falling
            || (*physics).gravity_disabled
            || !((*physics).standing_on_solid_ground || (*physics).is_touching_ground))
    {
        if let Some(probe) = attack.startup_hit.as_mut() {
            probe.use_live_geometry();
        }
        state.end_active("not-grounded");
        return Some(());
    }

    let (_, mount_handle) = read_player_combat_baseline();
    let target = resolve_mmo_cast_target(
        world,
        player_handle,
        mount_handle,
        player_pos,
        attack.target,
    );
    if let Some(target) = target.filter(|_| started || attack.facing) {
        if started {
            cancel_auto_face();
        }
        let delta = target.pos - player_pos;
        if let Some((x, y, z, w)) = orientation_facing_dir_xz(delta.x, delta.z) {
            let q = ErQuaternion(x, y, z, w);
            (*physics).orientation = q;
            (*physics).interpolated_orientation = q;
        }
        attack.facing = true;
    } else if target.is_none() {
        attack.release("target-invalid");
    }
    if let Some(probe) = attack.startup_hit.as_mut() {
        if started {
            let q = (*physics).orientation;
            let fwd = game_state::forward_from_orientation_xyzw(q.0, q.1, q.2, q.3)
                .unwrap_or(Vec3::NEG_Z);
            probe.capture(
                attack.request,
                anim.anim_id,
                attack.playback.play_time,
                player_pos,
                fwd,
                target.filter(|_| attack.playback.startup_hit_in_window()),
            );
        } else {
            probe.update(attack.playback.play_time, target);
        }
    }
    if attack.facing && (started || step % 8 == 0) {
        let target_pos = target.map(|capsule| capsule.pos);
        logging::log_info(&format!(
            "W08c R5 facing request={} action={} step={step} t={:.3} target={:?} player_pos={player_pos:?} target_pos={target_pos:?}",
            attack.request, attack.action, anim.play_time, attack.target
        ));
    }
    Some(())
}
