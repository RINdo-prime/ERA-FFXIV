//! Limit-break aim and confirmed cast state shared by the hotkey and hotbar.

use er_ffxiv_core::combat::profile::HitGeometry;
use er_ffxiv_core::input_mode::ControlMode;

use super::*;

#[derive(Debug, Default, Clone, Copy)]
pub(super) enum GroundLimitBreak {
    #[default]
    Idle,
    Selecting { mode: ControlMode, point: Option<Vec3> },
    Casting(ConfirmedGround),
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ConfirmedGround {
    mode: ControlMode,
    pub tier: u8,
    pub point: Vec3,
}

impl GroundLimitBreak {
    pub(super) fn cast(self) -> Option<ConfirmedGround> {
        match self {
            Self::Casting(ground) => Some(ground),
            _ => None,
        }
    }
}

impl RedMagePlugin {
    pub(super) fn ground_lb_preview(&self, player_pos: Vec3) -> Option<GroundTargetPreview> {
        let GroundLimitBreak::Selecting { point, .. } = self.ground_lb else { return None };
        let spell = self.rdm_state.resolve(RdmSkill::LimitBreak);
        let HitGeometry::GroundZone { max_range, radius, .. } = lookup_hit_profile(spell.action_id)?.shape else {
            return None;
        };
        let in_range = point.is_some_and(|point| {
            let delta = point - player_pos;
            point.is_finite() && delta.x.hypot(delta.z) <= max_range
        });
        Some(GroundTargetPreview {
            action_id: RdmSkill::LimitBreak.base_action_id(),
            range: max_range,
            radius,
            point,
            in_range,
        })
    }

    pub(super) fn dispatch_ground_lb(&mut self, source: ActionSource, ctx: &mut JobServices<'_>) {
        let tier = ctx.limit_break.tier().min(self.rdm_state.caps().max_lb_tier);
        if !ctx.game.in_world || ctx.game.menu_open || ctx.game.loading_or_cutscene
            || ctx.game.cast_hard_controlled || ctx.game.is_dodging
        {
            return;
        }
        if tier == 0 || self.rdm_state.is_casting() {
            return;
        }
        self.rdm_state.set_limit_break_tier(tier);
        if matches!(self.ground_lb, GroundLimitBreak::Idle) {
            self.ground_lb = GroundLimitBreak::Selecting { mode: ctx.control_mode, point: None };
            self.last_dispatch_status = "选择极限技落点".into();
            logging::log_info(&format!("RDM LB aim start tier={tier} mode={:?}", ctx.control_mode));
            return;
        }
        let GroundLimitBreak::Selecting { mode, .. } = self.ground_lb else { return };
        if mode != ctx.control_mode {
            self.cancel_ground_lb("mode changed", ctx);
            return;
        }
        let Some(preview) = self.ground_lb_preview(ctx.game.player_pos) else { return };
        let Some(point) = preview.point.filter(|_| preview.in_range) else {
            self.last_dispatch_status = if preview.point.is_some() {
                "极限技落点超出施放范围".into()
            } else {
                "极限技需要有效地面".into()
            };
            return;
        };
        if self.rdm_state.gcd_remaining() > 0.0 || ctx.player_moving {
            self.last_dispatch_status = "极限技暂时无法咏唱（移动或冷却中）".into();
            return;
        }
        if let CastOutcome::CastStarted(started) = self.rdm_state.try_cast(RdmSkill::LimitBreak) {
            self.ground_lb = GroundLimitBreak::Casting(ConfirmedGround { mode, tier, point });
            logging::log_info(&format!(
                "RDM LB confirm tier={tier} action={} ground={point:?} radius={}m mode={mode:?}",
                started.spell.action_id, preview.radius
            ));
            self.on_spell_cast_started(source, started, ctx);
        }
    }

    pub(super) fn update_ground_lb(&mut self, available: bool, point: Option<Vec3>, ctx: &mut JobServices<'_>) {
        let tier = ctx.limit_break.tier().min(self.rdm_state.caps().max_lb_tier);
        let required_tier = match self.ground_lb {
            GroundLimitBreak::Idle => return,
            GroundLimitBreak::Selecting { mode, .. } if mode == ctx.control_mode => 1,
            GroundLimitBreak::Casting(ground) if ground.mode == ctx.control_mode => ground.tier,
            _ => {
                self.cancel_ground_lb("mode changed", ctx);
                return;
            }
        };
        if !available || tier < required_tier || ctx.game.cast_hard_controlled || ctx.game.is_dodging {
            self.cancel_ground_lb("gameplay inactive, interrupted, or gauge reset", ctx);
            return;
        }
        if let GroundLimitBreak::Selecting { point: current, .. } = &mut self.ground_lb {
            // The preview tracks the live gauge. Confirmation freezes the chosen tier and point.
            self.rdm_state.set_limit_break_tier(tier);
            *current = point;
        }
    }

    pub(super) fn cancel_ground_lb(&mut self, reason: &str, ctx: &mut JobServices<'_>) {
        match std::mem::take(&mut self.ground_lb) {
            GroundLimitBreak::Idle => return,
            GroundLimitBreak::Selecting { .. } => {}
            GroundLimitBreak::Casting(_) => {
                if let Some(active) = self.rdm_state.active_cast() {
                    ctx.avfx_player.cancel_skill_casts(active.spell.cast_vfx_cache_id);
                }
                if self.rdm_state.cancel_cast_and_clear_queue() {
                    anim_bridge::request_cancel_cast_anim();
                }
                self.stop_cast_charge_audio(ctx);
                self.cast_loop_entered = false;
                anim_bridge::cancel_auto_face();
            }
        }
        self.last_dispatch_status = "极限技取消，极限槽未消耗".into();
        logging::log_info(&format!("RDM LB cancel reason={reason}"));
    }
}
