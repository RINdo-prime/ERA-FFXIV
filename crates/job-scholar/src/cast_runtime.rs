use er_ffxiv_core::anim_bridge;
use er_ffxiv_core::avfx::loader::LoadedSkillVfx;
use er_ffxiv_core::combat::damage_bridge::enqueue_party_heal;
use er_ffxiv_core::plugin::{ActionSource, CastInterruption, JobServices};
use glam::Vec3;

use super::fairy::Fairy;
use super::state::{level_for_build, Prepared};
use super::{anim, combat, slots, support, ScholarPlugin, SilentAudio};

const SLIDE_WINDOW: f32 = 0.5;

pub(super) const SOIL_DOME_MEDIA_ID: u32 = 799_188;
pub(super) const SOIL_DOME_AVFX_PATH: &str = "vfx/common/eff/abi_swl053g.avfx";

pub(super) const fn cast_media(action_id: u32) -> u32 {
    700_000 + action_id
}

pub(super) struct Cast {
    pub elapsed: f32,
    pub prepared: Prepared,
    audio_id: Option<u64>,
    source: ActionSource,
    loop_entered: bool,
}

impl Cast {
    pub fn in_slidecast(&self) -> bool {
        support::lb_tier(self.prepared.skill.id).is_none()
            && self.elapsed >= self.prepared.cast_secs - SLIDE_WINDOW
    }

    fn phase_action(&self, phase_loop: bool) -> u32 {
        slots::limit_break_slots(self.prepared.skill.id)
            .map(|s| if phase_loop { s.loop_slot } else { s.start_slot } as u32)
            .filter(|&id| anim_bridge::skill_uses_anim_probe(id, anim_bridge::is_enabled()))
            .unwrap_or(if phase_loop { anim::ACTION_SCH_CAST_LOOP } else { anim::ACTION_SCH_CAST_START })
    }
}

fn trigger_anim(source: ActionSource, action_id: u32) {
    if anim_bridge::should_trigger_bridge_for_source(source)
        && anim_bridge::skill_uses_anim_probe(action_id, anim_bridge::is_enabled())
    {
        let _ = anim_bridge::request_play_for_skill(action_id);
    }
}

impl ScholarPlugin {
    pub(super) fn dispatch(&mut self, source: ActionSource, slot: u32, ctx: &mut JobServices<'_>) {
        self.state.level = level_for_build(ctx.build);
        let Some(skill) = self.state.action(slot) else {
            return;
        };
        if self.cast.is_some()
            || ctx.game.cast_hard_controlled
            || ctx.game.is_dodging
            || ctx.game.music.player_dead
        {
            return;
        }
        let Some(prepared) = self.state.prepare(skill) else {
            return;
        };
        if let Some(tier) = support::lb_tier(skill.id) {
            if ctx.limit_break.tier() != tier {
                return;
            }
        }
        if matches!(skill.id, 7436 | 37012 | 167)
            && (!ctx.target.has_active_target()
                || ctx.target.world_pos.distance(ctx.game.player_pos) > 25.0)
        {
            return;
        }
        if skill.id == 188 && self.settings().ground_aim {
            self.ground_aim = (self.ground_aim.is_none()).then_some(source);
            self.ground_point = None;
            return;
        }
        if prepared.cast_secs == 0.0 {
            self.state.start(prepared);
            self.release(prepared, source, None, ctx);
        } else if !ctx.player_moving {
            self.state.start(prepared);
            self.start_cast(prepared, source, ctx);
        }
    }

    fn start_cast(&mut self, prepared: Prepared, source: ActionSource, ctx: &mut JobServices<'_>) {
        anim_bridge::set_cast_slidecast_glide_allowed(false);
        let mut cast = Cast {
            elapsed: 0.0,
            prepared,
            audio_id: None,
            source,
            loop_entered: false,
        };
        let forward = if combat::profile(prepared.skill.id).is_some() {
            ctx.resolve_cast_forward(source, true)
        } else {
            ctx.player_forward
        };
        trigger_anim(source, cast.phase_action(false));
        let media = cast_media(prepared.skill.id);
        let vfx_id = ctx
            .avfx_store
            .filter(|_| ctx.enable_avfx)
            .and_then(|s| s.get_skill(media))
            .map(|skill| {
                ctx.avfx_player
                    .trigger_cast_skill(&skill, ctx.game.player_pos, forward)
            });
        cast.audio_id = ctx
            .audio_store
            .and_then(|store| store.get_skill(media))
            .map(|audio| {
                let id = vfx_id.unwrap_or_else(|| ctx.next_fallback_cast_id());
                ctx.audio_scheduler.schedule_cast(id, audio);
                id
            });
        if let Some(tier) = support::lb_tier(prepared.skill.id) {
            ctx.limit_break.notify_cast_started(tier);
        }
        self.cast = Some(cast);
    }

    pub(super) fn stop_cast(&mut self, completed: bool, ctx: &mut JobServices<'_>) {
        let Some(cast) = self.cast.take() else { return };
        anim_bridge::set_cast_slidecast_glide_allowed(false);
        let media = cast_media(cast.prepared.skill.id);
        if completed {
            ctx.avfx_player.complete_skill_casts(media);
        } else {
            self.state.cancel(cast.prepared);
            ctx.avfx_player.cancel_skill_casts(media);
        }
        if let Some(id) = cast.audio_id {
            if let Some(engine) = ctx.audio_engine {
                ctx.audio_scheduler.cancel_cast(id, engine);
            } else {
                ctx.audio_scheduler.cancel_cast(id, &SilentAudio);
            }
        }
    }

    pub(super) fn advance_cast(&mut self, dt: f32, ctx: &mut JobServices<'_>) {
        let Some(cast) = &mut self.cast else { return };
        let interrupt = ctx.cast_interruption();
        let stop = match interrupt {
            Some(CastInterruption::HardControl) => {
                ctx.game.in_throw_or_execution || !self.state.active(self.state.timers.surecast)
            }
            Some(CastInterruption::Roll) => true,
            Some(CastInterruption::Movement) => !cast.in_slidecast(),
            None => false,
        };
        if stop {
            self.stop_cast(false, ctx);
            if interrupt != Some(CastInterruption::Roll) {
                anim_bridge::request_cancel_cast_anim();
            }
            anim_bridge::cancel_auto_face();
            return;
        }
        anim_bridge::set_cast_slidecast_glide_allowed(cast.in_slidecast());
        if interrupt.is_none() && combat::profile(cast.prepared.skill.id).is_some() {
            ctx.resolve_cast_forward(cast.source, true);
        }
        let (start_anim, loop_anim, start_clip_sec) = match cast.phase_action(false) {
            slots::LB_HEALER_START => (
                slots::LB_HEALER_START as i32,
                slots::LB_HEALER_LOOP as i32,
                anim::LB_HEALER_START_CLIP_SEC,
            ),
            slots::LB_SCHOLAR_START => (
                slots::LB_SCHOLAR_START as i32,
                slots::LB_SCHOLAR_LOOP as i32,
                anim::LB_SCHOLAR_START_CLIP_SEC,
            ),
            _ => (
                anim::ANIM_ID_SCH_CAST_START,
                anim::ANIM_ID_SCH_CAST_LOOP,
                anim::CAST_START_CLIP_SEC,
            ),
        };
        if anim::should_enter_cast_loop_for(
            start_anim,
            loop_anim,
            start_clip_sec,
            cast.elapsed,
            cast.prepared.cast_secs,
            cast.loop_entered,
            ctx.game.anim_id,
            ctx.game.anim_time,
        ) {
            cast.loop_entered = true;
            trigger_anim(cast.source, cast.phase_action(true));
        }
        cast.elapsed += dt;
        if cast.elapsed + 1e-5 >= cast.prepared.cast_secs {
            let (prepared, source) = (cast.prepared, cast.source);
            self.stop_cast(true, ctx);
            if !anim_bridge::skill_uses_anim_probe(prepared.skill.id, anim_bridge::is_enabled()) {
                anim_bridge::request_cancel_cast_anim();
            }
            self.release(prepared, source, None, ctx);
        }
    }

    pub(super) fn release(
        &mut self,
        prepared: Prepared,
        source: ActionSource,
        ground: Option<Vec3>,
        ctx: &mut JobServices<'_>,
    ) {
        let id = prepared.skill.id;
        if !self.state.fairy.permits(id, self.state.gauge, self.state.clock) {
            return;
        }
        let settings = self.settings();
        let frame = Fairy::handles_action(id).then(|| self.fairy_frame(ctx));
        let union_target = frame
            .as_ref()
            .filter(|_| id == 7437)
            .and_then(|frame| self.state.fairy.union_target(frame));
        if id == 7437 && union_target.is_none() {
            return;
        }
        if let Some(tier) = support::lb_tier(id) {
            if ctx.limit_break.tier() < tier || ctx.limit_break.consume_current_tier().is_none() {
                return;
            }
        }
        let use_state = self.state.release(prepared);
        if let Some(frame) = frame {
            self.state.fairy.release(
                id, settings.fairy_appearance, &frame, union_target,
                &mut |req| { enqueue_party_heal(req); },
            );
        }
        let origin = ctx.game.player_pos;
        let preset = settings.preset;
        let profile = combat::profile(id);
        let forward = if profile.is_some() || id == 7436 {
            ctx.resolve_cast_forward(source, true)
        } else {
            ctx.player_forward
        };
        ctx.trigger_flash();
        trigger_anim(source, id);
        if Fairy::owns_player_media(id) {
            return;
        }
        let support = support::SupportCast::new(ctx.control_mode, origin, preset);
        let mut target_pos = None;
        let mut ground = ground;
        if id == 188 {
            let point = ground.unwrap_or_else(|| support.soil_center());
            support.place_soil(point);
            ground = Some(point);
            ctx.avfx_player.cancel_skill_casts(SOIL_DOME_MEDIA_ID);
            if let Some(dome) = ctx
                .avfx_store
                .filter(|_| ctx.enable_avfx)
                .and_then(|s| s.get_skill(SOIL_DOME_MEDIA_ID))
            {
                ctx.avfx_player
                    .trigger_ground_field_skill(&dome, point, forward, 15.0, 1.0);
                self.soil_dome_active = true;
            }
        } else if id == 7436 {
            self.chain.apply(ctx.target.handle);
            target_pos = Some(ctx.target.world_pos);
        } else if profile.is_none() {
            let crit = use_state.guaranteed_crit || self.state.roll_crit(5);
            target_pos = support
                .execute(prepared.skill, use_state, crit)
                .or(Some(origin));
        }

        let skill = ctx
            .avfx_store
            .filter(|_| ctx.enable_avfx)
            .and_then(|s| s.get_skill(id));
        let cast_id = match skill {
            Some(skill) => play_release_vfx(&skill, origin, forward, target_pos, ground, ctx),
            None => ctx.next_fallback_cast_id(),
        };
        if let Some(profile) = profile {
            let target = ctx
                .target
                .has_active_target()
                .then_some((ctx.target.handle, ctx.target.world_pos));
            let ar =
                er_ffxiv_core::combat::build_stats::poll_player_build_snapshot(ctx.game, ctx.build);
            let baseline = if ar.valid && ar.wep_type == super::WEP_TYPE_SEAL {
                ar.effective_ar
            } else {
                ctx.baseline_ar
            };
            ctx.combat_engine.register_cast(
                cast_id,
                profile,
                false,
                false,
                preset.output_multiplier(),
                baseline,
                origin,
                forward,
                target,
            );
        }
        if let Some(audio) = ctx.audio_store.and_then(|s| s.get_skill(id)) {
            if profile.is_some() {
                ctx.audio_scheduler.schedule_hit_bound_cast(cast_id, audio);
            } else {
                ctx.audio_scheduler.schedule_cast(cast_id, audio);
            }
        }
    }
}

fn play_release_vfx(
    skill: &LoadedSkillVfx,
    origin: Vec3,
    forward: Vec3,
    target: Option<Vec3>,
    ground: Option<Vec3>,
    ctx: &mut JobServices<'_>,
) -> u64 {
    if let Some(ground) = ground {
        ctx.avfx_player
            .trigger_skill_at_ground_point(skill, origin, forward, ground, false)
    } else if let Some(target) = target {
        ctx.avfx_player
            .trigger_skill_at_point(skill, origin, forward, (target, 1.8), false)
    } else {
        ctx.avfx_player.trigger_skill(skill, origin, forward)
    }
}
