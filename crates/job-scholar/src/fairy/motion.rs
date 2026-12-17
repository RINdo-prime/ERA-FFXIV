use er_ffxiv_core::companion::{
    CompanionAnimation, CompanionAnimationPhase as Phase, CompanionModel, CompanionRenderState,
};
use glam::{Quat, Vec3};

use super::media;

const SNAP_DISTANCE: f32 = 22.0;
const FOLLOW_RATE: f32 = 5.0;

#[derive(Default)]
pub(super) struct Motion {
    pub render: Option<CompanionRenderState>,
    velocity: Vec3,
    base: Vec3,
    moving: bool,
}

fn follow_point(origin: Vec3, ahead: Vec3) -> Vec3 {
    let right = Vec3::Y.cross(ahead);
    origin + right * 1.44 - ahead * 1.02 + Vec3::Y * 1.45
}

fn horizontal_direction(v: Vec3) -> Vec3 {
    Vec3::new(v.x, 0.0, v.z).normalize_or_zero()
}

fn forward(direction: Vec3) -> Vec3 {
    let horizontal = horizontal_direction(direction);
    if horizontal == Vec3::ZERO {
        Vec3::Z
    } else {
        horizontal
    }
}

fn facing(ahead: Vec3) -> Quat {
    Quat::from_rotation_y(ahead.x.atan2(ahead.z))
}

impl Motion {
    pub fn spawn(&mut self, model: CompanionModel, origin: Vec3, ahead: Vec3) {
        let ahead = forward(ahead);
        self.render = Some(CompanionRenderState {
            model,
            position: follow_point(origin, ahead),
            orientation: facing(ahead),
            scale: if model == CompanionModel::Seraph {
                1.25
            } else {
                1.0
            },
            alpha: 1.0,
            animation: media::resident_clip(model, Phase::Summoning),
            anim_time: 0.0,
            ambient_avfx: Some(media::ambient(model)),
        });
        self.base = follow_point(origin, ahead);
        self.velocity = Vec3::ZERO;
        self.moving = false;
    }

    pub fn change_appearance(&mut self, model: CompanionModel) {
        if let Some(render) = &mut self.render {
            render.model = model;
            if render.animation.phase != Phase::Dismissing {
                render.ambient_avfx = Some(media::ambient(model));
            }
        }
    }

    pub fn replace_form(&mut self, model: CompanionModel, origin: Vec3, ahead: Vec3) {
        if let Some(render) = &mut self.render {
            render.model = model;
            render.scale = if model == CompanionModel::Seraph {
                1.25
            } else {
                1.0
            };
            render.ambient_avfx = Some(media::ambient(model));
            render.animation = media::resident_clip(model, Phase::Summoning);
            render.anim_time = 0.0;
        } else {
            self.spawn(model, origin, ahead);
        }
    }

    pub fn animate(&mut self, clip: CompanionAnimation) {
        if let Some(render) = &mut self.render {
            render.animation = clip;
            render.anim_time = 0.0;
        }
    }

    pub fn dismiss(&mut self) {
        if let Some(render) = &mut self.render {
            render.ambient_avfx = None;
            render.animation = media::resident_clip(render.model, Phase::Dismissing);
            render.anim_time = 0.0;
        }
    }

    pub fn update(&mut self, dt: f32, time: f32, origin: Vec3, ahead: Vec3, aim: Option<Vec3>) {
        let Some(render) = &mut self.render else {
            return;
        };
        let ahead = forward(ahead);
        let phase = render.animation.phase;
        if phase != Phase::Dismissing {
            let desired = follow_point(origin, ahead);
            let snapped = !self.base.is_finite() || self.base.distance(origin) > SNAP_DISTANCE;
            if snapped {
                self.base = desired;
                self.velocity = Vec3::ZERO;
                self.moving = false;
            } else {
                // Exact critically damped spring for a fixed target over this frame.
                let offset = self.base - desired;
                let delta = self.velocity + FOLLOW_RATE * offset;
                let decay = (-FOLLOW_RATE * dt).exp();
                self.base = desired + (offset + delta * dt) * decay;
                self.velocity = (self.velocity - delta * FOLLOW_RATE * dt) * decay;
            }
            render.position = self.base + Vec3::Y * (0.10 * (time * 2.5).sin());
            let speed = Vec3::new(self.velocity.x, 0.0, self.velocity.z).length();
            self.moving = speed > if self.moving { 0.22 } else { 0.42 };
            let aim = aim
                .map(|p| horizontal_direction(p - render.position))
                .filter(|v| *v != Vec3::ZERO);
            let yaw = facing(aim.unwrap_or(ahead));
            let tilt = if aim.is_none() {
                let local = yaw.inverse() * self.velocity;
                Quat::from_rotation_x((local.z * 0.035).clamp(-0.18, 0.18))
                    * Quat::from_rotation_z((-local.x * 0.035).clamp(-0.18, 0.18))
            } else {
                Quat::IDENTITY
            };
            render.orientation = if snapped {
                yaw
            } else {
                render
                    .orientation
                    .slerp(yaw * tilt, 1.0 - (-12.0 * dt).exp())
                    .normalize()
            };
            if matches!(phase, Phase::Idle | Phase::Moving) {
                let next = if self.moving {
                    Phase::Moving
                } else {
                    Phase::Idle
                };
                if next != phase {
                    render.animation = media::resident_clip(render.model, next);
                    render.anim_time = 0.0;
                }
            }
        }
        let time = render.anim_time + dt;
        render.anim_time = if render.animation.looping {
            time.rem_euclid(render.animation.duration_sec)
        } else {
            time.min(render.animation.duration_sec)
        };
    }
}
