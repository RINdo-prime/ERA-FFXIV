//! Independent 3D Living Shadow (`Pet[17] 英雄的掠影`, Fray `e9174 + w1599`) companion
//! state machine, smart target pursuit / Shadowstride dash, and 20s 8-combo sequencer.

mod media;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;

use er_ffxiv_core::combat::party::PARTY_SIZE;
use er_ffxiv_core::combat::target::TargetHandleKey;
use er_ffxiv_core::companion::{
    CompanionAnimationPhase as Phase, CompanionModel, CompanionRenderState, CompanionVfxAnchor,
    CompanionVfxCast, CompanionVfxEvent, Quat, Vec3,
};

pub(crate) use self::media::{
    FrayComboStep, FRAY_AMBIENT_AVFX, FRAY_COMBO, FRAY_DEPOP_AVFX, FRAY_DEPOP_SCD,
    FRAY_DEPOP_TMB_KEY, FRAY_DURATION_SEC, FRAY_POP_AVFX, FRAY_POP_SCD, FRAY_POP_TMB_KEY,
};
use self::media::{
    FRAY_DEPOP_FADE_END_SEC, FRAY_DEPOP_FADE_START_SEC, FRAY_DEPOP_HIDE_SEC,
    FRAY_POP_FADE_END_SEC, FRAY_POP_FADE_START_SEC, FRAY_RESIDENT_IDLE, FRAY_RESIDENT_RUN,
    FRAY_SPECIAL_DEPOP, FRAY_SPECIAL_POP, FRAY_SUMMON_DELAY_SEC,
};

const RUN_SPEED_MPS: f32 = 7.8;
const DASH_DURATION_SEC: f32 = 0.42;
const MAX_LEASH_DISTANCE: f32 = 24.0;
const VFX_EVENT_LIMIT: usize = 32;

#[derive(Clone, Copy, Debug)]
pub(super) struct FrayTarget {
    pub handle: TargetHandleKey,
    pub world_pos: Vec3,
    pub center_pos: Vec3,
    pub capsule_radius: f32,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct FrayActionDispatch {
    pub step: &'static FrayComboStep,
    pub origin: Vec3,
    pub forward: Vec3,
    pub target: Option<FrayTarget>,
}

#[derive(Clone, Copy, Debug)]
struct DashMotion {
    start_pos: Vec3,
    end_pos: Vec3,
    elapsed: f32,
    duration: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum FrayStage {
    #[default]
    Delay,
    Popping { elapsed: f32 },
    Combat,
    Depopping { elapsed: f32 },
}

pub(super) struct FrayCompanion {
    active: bool,
    summoner_level: u8,
    stage: FrayStage,
    elapsed_sec: f32,
    next_step: usize,
    action_busy_until: f32,
    dash: Option<DashMotion>,
    render: Option<CompanionRenderState>,
    events: VecDeque<CompanionVfxEvent>,
}

impl Default for FrayCompanion {
    fn default() -> Self {
        Self {
            active: false,
            summoner_level: 100,
            stage: FrayStage::Delay,
            elapsed_sec: 0.0,
            next_step: 0,
            action_busy_until: 0.0,
            dash: None,
            render: None,
            events: VecDeque::new(),
        }
    }
}

pub(crate) fn pop_alpha(t_pop: f32) -> f32 {
    if t_pop <= FRAY_POP_FADE_START_SEC {
        0.0
    } else if t_pop >= FRAY_POP_FADE_END_SEC {
        1.0
    } else {
        ((t_pop - FRAY_POP_FADE_START_SEC) / (FRAY_POP_FADE_END_SEC - FRAY_POP_FADE_START_SEC))
            .clamp(0.0, 1.0)
    }
}

pub(crate) fn depop_alpha(t_depop: f32) -> f32 {
    if t_depop <= FRAY_DEPOP_FADE_START_SEC {
        1.0
    } else if t_depop >= FRAY_DEPOP_FADE_END_SEC {
        0.0
    } else {
        ((FRAY_DEPOP_FADE_END_SEC - t_depop) / (FRAY_DEPOP_FADE_END_SEC - FRAY_DEPOP_FADE_START_SEC))
            .clamp(0.0, 1.0)
    }
}

#[inline]
pub(crate) fn depop_anim_time(t_depop: f32) -> f32 {
    t_depop.clamp(0.0, FRAY_SPECIAL_DEPOP.duration_sec)
}

fn horiz_dir(v: Vec3) -> Vec3 {
    let h = Vec3::new(v.x, 0.0, v.z);
    if h.length_squared() > 1e-6 {
        h.normalize()
    } else {
        Vec3::Z
    }
}

fn facing_quat(forward: Vec3) -> Quat {
    let f = horiz_dir(forward);
    Quat::from_rotation_y(f.x.atan2(f.z))
}

fn spawn_point(player_pos: Vec3, player_fwd: Vec3) -> Vec3 {
    let fwd = horiz_dir(player_fwd);
    let right = Vec3::Y.cross(fwd).normalize_or(Vec3::X);
    player_pos + right * 1.35 + fwd * 1.15
}

fn showcase_anchor(player_pos: Vec3, player_fwd: Vec3) -> Vec3 {
    let fwd = horiz_dir(player_fwd);
    let right = Vec3::Y.cross(fwd).normalize_or(Vec3::X);
    player_pos + right * 1.25 + fwd * 2.10
}

impl FrayCompanion {
    pub fn is_active(&self) -> bool {
        self.active && self.render.is_some()
    }

    pub fn render_state(&self) -> Option<CompanionRenderState> {
        self.active.then_some(self.render).flatten()
    }

    pub fn drain_events(&mut self) -> Vec<CompanionVfxEvent> {
        self.events.drain(..).collect()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn summon(&mut self, player_pos: Vec3, player_fwd: Vec3, target: Option<FrayTarget>) {
        self.summon_at_level(player_pos, player_fwd, target, 100);
    }

    pub fn summon_at_level(
        &mut self,
        player_pos: Vec3,
        player_fwd: Vec3,
        target: Option<FrayTarget>,
        level: u8,
    ) {
        let pos = spawn_point(player_pos, player_fwd);
        let aim_fwd = target
            .map(|t| horiz_dir(t.world_pos - pos))
            .unwrap_or_else(|| horiz_dir(player_fwd));
        self.active = true;
        self.summoner_level = level;
        self.stage = FrayStage::Delay;
        self.elapsed_sec = 0.0;
        self.next_step = 0;
        self.action_busy_until = 0.0;
        self.dash = None;
        self.events.clear();
        self.render = Some(CompanionRenderState {
            model: CompanionModel::Fray,
            position: pos,
            orientation: facing_quat(aim_fwd),
            scale: 1.0,
            alpha: 0.0,
            animation: FRAY_SPECIAL_POP,
            anim_time: 0.0,
            ambient_avfx: None,
        });
    }

    pub fn clear(&mut self) {
        self.active = false;
        self.stage = FrayStage::Delay;
        self.elapsed_sec = 0.0;
        self.next_step = 0;
        self.action_busy_until = 0.0;
        self.dash = None;
        self.render = None;
        self.events.clear();
    }

    fn push_event(&mut self, event: CompanionVfxEvent) {
        if self.events.len() == VFX_EVENT_LIMIT {
            self.events.pop_front();
        }
        self.events.push_back(event);
    }

    pub fn tick(
        &mut self,
        dt: f32,
        player_pos: Vec3,
        player_fwd: Vec3,
        target: Option<FrayTarget>,
    ) -> Vec<FrayActionDispatch> {
        if !self.active || !dt.is_finite() || dt <= 0.0 {
            return Vec::new();
        }
        self.elapsed_sec += dt;
        let Some(mut render) = self.render else {
            self.clear();
            return Vec::new();
        };

        // 0. Handle pre-summon delay (`abl031.tmb C011` @ 18f = 0.60s), `specialpop` fade-in,
        //    and `specialdepop` fade-out before/after the 8-combo combat window.
        match self.stage {
            FrayStage::Delay => {
                render.position = spawn_point(player_pos, player_fwd);
                let aim_fwd = target
                    .map(|t| horiz_dir(t.world_pos - render.position))
                    .unwrap_or_else(|| horiz_dir(player_fwd));
                render.orientation = facing_quat(aim_fwd);
                render.alpha = 0.0;
                render.ambient_avfx = None;
                if self.elapsed_sec >= FRAY_SUMMON_DELAY_SEC {
                    let pop_t = (self.elapsed_sec - FRAY_SUMMON_DELAY_SEC).max(0.0);
                    self.stage = FrayStage::Popping { elapsed: pop_t };
                    render.animation = FRAY_SPECIAL_POP;
                    render.anim_time = pop_t.min(FRAY_SPECIAL_POP.duration_sec);
                    render.alpha = pop_alpha(pop_t);
                    render.ambient_avfx = (render.alpha > 0.001).then_some(FRAY_AMBIENT_AVFX);
                    self.push_event(CompanionVfxEvent::Cast(CompanionVfxCast {
                        action_id: 16472,
                        source: CompanionVfxAnchor::Companion(render),
                        targets: [None; PARTY_SIZE],
                        release_tmb: FRAY_POP_TMB_KEY,
                        hit_tmb: None,
                        avfx_paths: FRAY_POP_AVFX,
                        scd_paths: FRAY_POP_SCD,
                    }));
                }
                self.render = Some(render);
                return Vec::new();
            }
            FrayStage::Popping { elapsed } => {
                let pop_t = elapsed + dt;
                render.animation = FRAY_SPECIAL_POP;
                render.anim_time = pop_t.min(FRAY_SPECIAL_POP.duration_sec);
                render.alpha = pop_alpha(pop_t);
                render.ambient_avfx = (render.alpha > 0.001).then_some(FRAY_AMBIENT_AVFX);
                let aim_fwd = target
                    .map(|t| horiz_dir(t.world_pos - render.position))
                    .unwrap_or_else(|| horiz_dir(player_fwd));
                let turn_alpha = 1.0 - (-10.0 * dt).exp();
                render.orientation = render.orientation.slerp(facing_quat(aim_fwd), turn_alpha).normalize();
                if pop_t >= FRAY_SPECIAL_POP.duration_sec
                    || self.elapsed_sec >= FRAY_COMBO[0].start_sec
                {
                    self.stage = FrayStage::Combat;
                    render.alpha = 1.0;
                    render.ambient_avfx = Some(FRAY_AMBIENT_AVFX);
                    render.animation = FRAY_RESIDENT_IDLE;
                    render.anim_time = 0.0;
                } else {
                    self.stage = FrayStage::Popping { elapsed: pop_t };
                    self.render = Some(render);
                    return Vec::new();
                }
            }
            FrayStage::Depopping { elapsed } => {
                let depop_t = elapsed + dt;
                if depop_t >= FRAY_DEPOP_HIDE_SEC {
                    self.clear();
                    return Vec::new();
                }
                self.stage = FrayStage::Depopping { elapsed: depop_t };
                render.animation = FRAY_SPECIAL_DEPOP;
                render.anim_time = depop_anim_time(depop_t);
                render.alpha = depop_alpha(depop_t);
                render.ambient_avfx = (depop_t < FRAY_DEPOP_FADE_START_SEC).then_some(FRAY_AMBIENT_AVFX);
                self.render = Some(render);
                return Vec::new();
            }
            FrayStage::Combat => {}
        }

        // Transition gracefully into `specialdepop` once 20s expires and all 8 skills have fired.
        if self.elapsed_sec >= FRAY_DURATION_SEC && self.next_step >= FRAY_COMBO.len() {
            let depop_t = (self.elapsed_sec - FRAY_DURATION_SEC).max(0.0);
            if depop_t >= FRAY_DEPOP_HIDE_SEC {
                self.clear();
                return Vec::new();
            }
            self.dash = None;
            self.stage = FrayStage::Depopping { elapsed: depop_t };
            render.animation = FRAY_SPECIAL_DEPOP;
            render.anim_time = depop_anim_time(depop_t);
            render.alpha = depop_alpha(depop_t);
            render.ambient_avfx = (depop_t < FRAY_DEPOP_FADE_START_SEC).then_some(FRAY_AMBIENT_AVFX);
            self.push_event(CompanionVfxEvent::Cast(CompanionVfxCast {
                action_id: 16472,
                source: CompanionVfxAnchor::Companion(render),
                targets: [None; PARTY_SIZE],
                release_tmb: FRAY_DEPOP_TMB_KEY,
                hit_tmb: None,
                avfx_paths: FRAY_DEPOP_AVFX,
                scd_paths: FRAY_DEPOP_SCD,
            }));
            self.render = Some(render);
            return Vec::new();
        }

        // 1. Update position, facing, and idle/run resident animation.
        render.alpha = 1.0;
        render.ambient_avfx = Some(FRAY_AMBIENT_AVFX);
        self.step_locomotion(&mut render, dt, player_pos, player_fwd, target);

        // 2. Advance current animation clock & return to idle after a one-shot clip completes.
        let next_anim_t = render.anim_time + dt;
        render.anim_time = if render.animation.looping {
            next_anim_t.rem_euclid(render.animation.duration_sec.max(0.1))
        } else {
            next_anim_t.min(render.animation.duration_sec)
        };
        if render.animation.phase == Phase::Casting && self.elapsed_sec >= self.action_busy_until {
            render.animation = FRAY_RESIDENT_IDLE;
            render.anim_time = 0.0;
        }

        // 3. Fire scheduled Pet[17] dark shadow combo steps in FFXIV 7.0 order,
        //    gating Lv.90 Shadowbringer (25881) and Lv.100 Disesteem (36933) by summoner level.
        let mut dispatches = Vec::new();
        while self.next_step < FRAY_COMBO.len() {
            let step = &FRAY_COMBO[self.next_step];
            if step.level > self.summoner_level {
                self.next_step += 1;
                continue;
            }
            if self.elapsed_sec < step.start_sec {
                break;
            }
            self.next_step += 1;
            let dispatch = self.begin_step(&mut render, step, player_pos, player_fwd, target);
            dispatches.push(dispatch);
        }

        self.render = Some(render);
        dispatches
    }

    fn step_locomotion(
        &mut self,
        render: &mut CompanionRenderState,
        dt: f32,
        player_pos: Vec3,
        player_fwd: Vec3,
        target: Option<FrayTarget>,
    ) {
        if let Some(mut dash) = self.dash {
            dash.elapsed = (dash.elapsed + dt).min(dash.duration);
            let u = (dash.elapsed / dash.duration).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - u).powi(3);
            render.position = dash.start_pos.lerp(dash.end_pos, ease);
            let dash_dir = horiz_dir(dash.end_pos - dash.start_pos);
            render.orientation = facing_quat(dash_dir);
            if dash.elapsed >= dash.duration {
                self.dash = None;
            } else {
                self.dash = Some(dash);
            }
            return;
        }

        // Guard against extreme leash separation (e.g. player teleported or ran far away).
        if !render.position.is_finite() || render.position.distance(player_pos) > MAX_LEASH_DISTANCE
        {
            render.position = spawn_point(player_pos, player_fwd);
        }

        let upcoming_range = FRAY_COMBO
            .get(self.next_step)
            .map(|s| s.desired_range)
            .unwrap_or(2.6);
        let can_run_anim = matches!(render.animation.phase, Phase::Idle | Phase::Moving);

        let mut moved = false;
        let aim_dir = if let Some(tgt) = target {
            let to_tgt = Vec3::new(
                tgt.world_pos.x - render.position.x,
                0.0,
                tgt.world_pos.z - render.position.z,
            );
            let dist = to_tgt.length();
            let dir = if dist > 1e-4 {
                to_tgt / dist
            } else {
                horiz_dir(player_fwd)
            };
            let stop_dist = upcoming_range + tgt.capsule_radius;
            if dist > stop_dist + 0.35 && (can_run_anim || dist > stop_dist + 1.5) {
                let step = (RUN_SPEED_MPS * dt).min(dist - stop_dist);
                render.position.x += dir.x * step;
                render.position.z += dir.z * step;
                moved = step > 0.01;
            }
            render.position.y += (tgt.world_pos.y - render.position.y) * (1.0 - (-10.0 * dt).exp());
            dir
        } else {
            let desired = showcase_anchor(player_pos, player_fwd);
            let delta = Vec3::new(
                desired.x - render.position.x,
                0.0,
                desired.z - render.position.z,
            );
            let dist = delta.length();
            if dist > 2.2 && can_run_anim {
                let dir = delta / dist;
                let step = (RUN_SPEED_MPS * 0.75 * dt).min(dist - 1.2);
                render.position.x += dir.x * step;
                render.position.z += dir.z * step;
                moved = step > 0.01;
            }
            render.position.y += (player_pos.y - render.position.y) * (1.0 - (-10.0 * dt).exp());
            horiz_dir(player_fwd)
        };

        let target_rot = facing_quat(aim_dir);
        let turn_alpha = 1.0 - (-14.0 * dt).exp();
        render.orientation = render.orientation.slerp(target_rot, turn_alpha).normalize();

        if can_run_anim {
            let want_phase = if moved { Phase::Moving } else { Phase::Idle };
            if render.animation.phase != want_phase {
                render.animation = if moved {
                    FRAY_RESIDENT_RUN
                } else {
                    FRAY_RESIDENT_IDLE
                };
                render.anim_time = 0.0;
            }
        }
    }

    fn begin_step(
        &mut self,
        render: &mut CompanionRenderState,
        step: &'static FrayComboStep,
        player_pos: Vec3,
        player_fwd: Vec3,
        target: Option<FrayTarget>,
    ) -> FrayActionDispatch {
        let forward = target
            .map(|t| horiz_dir(t.world_pos - render.position))
            .unwrap_or_else(|| horiz_dir(player_fwd));
        render.orientation = facing_quat(forward);
        render.animation = step.animation;
        render.anim_time = 0.0;
        self.action_busy_until = self.elapsed_sec + step.animation.duration_sec.min(2.25);

        if step.is_dash {
            let end_pos = if let Some(tgt) = target {
                let stop_dist = (tgt.capsule_radius + 1.85).max(1.8);
                let to_tgt = Vec3::new(
                    tgt.world_pos.x - render.position.x,
                    0.0,
                    tgt.world_pos.z - render.position.z,
                );
                let dist = to_tgt.length();
                if dist > stop_dist + 0.15 {
                    let dir = to_tgt / dist;
                    Vec3::new(
                        tgt.world_pos.x - dir.x * stop_dist,
                        tgt.world_pos.y,
                        tgt.world_pos.z - dir.z * stop_dist,
                    )
                } else {
                    Vec3::new(render.position.x, tgt.world_pos.y, render.position.z)
                }
            } else {
                // Open-ground showcase: crisp 2.8m Shadowstride forward lunge near player
                let candidate = render.position + forward * 2.8;
                let from_player = candidate - player_pos;
                if from_player.length() > 14.0 {
                    player_pos + from_player.normalize() * 14.0
                } else {
                    Vec3::new(candidate.x, player_pos.y, candidate.z)
                }
            };
            self.dash = Some(DashMotion {
                start_pos: render.position,
                end_pos,
                elapsed: 0.0,
                duration: DASH_DURATION_SEC,
            });
        }

        let target_point = target
            .map(|t| t.world_pos)
            .unwrap_or_else(|| render.position + forward * 4.0);
        let mut targets = [None; PARTY_SIZE];
        targets[0] = Some(CompanionVfxAnchor::WorldPoint(target_point));
        self.push_event(CompanionVfxEvent::Cast(CompanionVfxCast {
            action_id: step.action_id,
            source: CompanionVfxAnchor::Companion(*render),
            targets,
            release_tmb: step.release_tmb,
            hit_tmb: step.hit_tmb,
            avfx_paths: step.avfx_paths,
            scd_paths: step.scd_paths,
        }));

        FrayActionDispatch {
            step,
            origin: render.position,
            forward,
            target,
        }
    }
}
