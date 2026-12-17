use std::time::{Duration, Instant};

use er_ffxiv_core::anim_bridge;
use er_ffxiv_core::combat::party::{self, PartyMemberSnapshot, TankDefense, PARTY_SIZE};
use er_ffxiv_core::combat::{combat_pacing, tank, world_scan};
use er_ffxiv_core::hud::party_list;
use er_ffxiv_core::input_mode::ControlMode;
use er_ffxiv_core::logging::log_warn;
use er_ffxiv_core::plugin::{ActionSource, JobServices};

use super::actions::{action, Action, Effect};
use super::fray::FrayTarget;
use super::state::Prepared;
use super::DarkKnightPlugin;

pub(super) const SALTED_EARTH_FIELD_MEDIA_ID: u32 = 799_3639;
pub(super) const SALTED_EARTH_FIELD_AVFX_PATH: &str = "vfx/common/eff/2sw_dd_field01s.avfx";
pub(super) const SALTED_EARTH_FIELD_SCALE: f32 = 5.0;

pub(super) const SUSTAIN_ACTIONS: &[u32] = &[
    3617, 3623, 3632, 3621, 16468, 3624, 7392, 7391, 36928, 36929, 36930, 36931, 36932,
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FieldPlacement {
    pub center: [f32; 3],
    pub cast_id: u64,
}

fn queue_animation(id: u32) -> Result<bool, &'static str> {
    if anim_bridge::is_enabled() {
        anim_bridge::request_play_for_skill(id).map(|_| true)
    } else {
        Ok(false)
    }
}

fn lb_defense(tier: u8) -> (f32, Duration) {
    match tier {
        1 => (0.8, Duration::from_secs(10)),
        2 => (0.6, Duration::from_secs(15)),
        3 => (0.2, Duration::from_secs(8)),
        _ => unreachable!("the gauge exposes tiers 1 through 3"),
    }
}

fn support_target(
    ctx: &JobServices<'_>,
    party: &[Option<PartyMemberSnapshot>; PARTY_SIZE],
) -> Option<PartyMemberSnapshot> {
    let mmo = ctx.control_mode == ControlMode::Mmo;
    let selected = if mmo {
        party_list::selected_heal_target()
    } else {
        None
    };
    party::choose_tank_support_target(party, selected, !mmo)
}

fn requires_live_target(effect: Effect) -> bool {
    matches!(
        effect,
        Effect::Unmend
            | Effect::Drain
            | Effect::Dash
            | Effect::Provoke
            | Effect::Interject
            | Effect::LowBlow
    )
}

impl DarkKnightPlugin {
    pub fn salted_earth_placement(&self) -> Option<FieldPlacement> {
        self.field.filter(|_| self.state.field_remaining() > 0)
    }

    pub(super) fn use_action(&mut self, id: u32, source: ActionSource, ctx: &mut JobServices<'_>) {
        if !ctx.game.in_world
            || ctx.game.loading_or_cutscene
            || ctx.game.is_sitting_at_grace
            || ctx.game.music.player_dead
            || ctx.game.cast_hard_controlled
            || ctx.game.is_dodging
        {
            return;
        }
        self.sync_settings();
        self.sync_level(ctx.build);
        let Some(skill) = self.state.resolve(id) else {
            return;
        };
        let Some(prepared) = self.state.prepare(skill, self.has_dark_arts()) else {
            return;
        };
        if let Effect::LimitBreak(tier) = skill.effect {
            self.release_limit_break(skill, prepared, tier, source, ctx);
            return;
        }
        if requires_live_target(skill.effect)
            && (!ctx.target.has_active_target()
                || !ctx.target.is_alive
                || ctx.target.distance > 20.0)
        {
            return;
        }
        if skill.effect == Effect::LowBlow && (ctx.target.distance > 3.0 || ctx.target.is_boss) {
            return;
        }
        if skill.effect == Effect::Interject && !tank::can_interrupt(ctx.target.handle) {
            return;
        }

        let now = Instant::now();
        let party = party::party_snapshot();
        let support = support_target(ctx, &party);
        let player = party[0].filter(|member| member.is_alive());
        if !Self::support_available(skill.effect, support, player) {
            return;
        }
        let carrier = if skill.effect == Effect::Detonate {
            if self.salted_earth_placement().is_none() {
                return;
            }
            action(25756).expect("audited detonation action")
        } else {
            skill
        };
        let bound = if carrier.anim_id != 0 {
            match queue_animation(carrier.hit.action_id) {
                Ok(bound) => bound,
                Err(err) => {
                    log_warn(&format!(
                        "Dark Knight animation {}: {err}",
                        carrier.hit.action_id
                    ));
                    return;
                }
            }
        } else {
            false
        };

        if !self.apply_tank_effect(skill.effect, support, player, now, ctx) {
            return;
        }
        let reward = self.state.hit_reward(prepared);
        let dark_arts_spent =
            skill.effect == Effect::Darkside && self.live && tank::consume_dark_arts();
        self.state.commit(prepared, dark_arts_spent);
        let cast_id = self.release_action(prepared, carrier, bound, source, support, ctx);
        if let Some(reward) = reward {
            tank::arm_hit_reward(cast_id, reward, now);
        }
    }

    fn support_available(
        effect: Effect,
        support: Option<PartyMemberSnapshot>,
        player: Option<PartyMemberSnapshot>,
    ) -> bool {
        match effect {
            Effect::Tbn | Effect::Oblation => support.is_some(),
            Effect::LivingDead | Effect::Wall | Effect::Vigil | Effect::Mind | Effect::Rampart => {
                player.is_some()
            }
            _ => true,
        }
    }

    fn apply_tank_effect(
        &mut self,
        effect: Effect,
        support: Option<PartyMemberSnapshot>,
        player: Option<PartyMemberSnapshot>,
        now: Instant,
        ctx: &JobServices<'_>,
    ) -> bool {
        use Effect::*;
        let target = ctx.target.handle;
        let tank_multiplier = self.state.preset.enmity_multiplier();
        let player_target = player.map(|member| member.target);
        let self_defense = |kind, mult, secs| {
            if let Some(player) = player_target {
                party::tank_defense(Some(player), kind, mult, now + Duration::from_secs(secs));
            }
        };
        match effect {
            Tbn => {
                let fraction = self.state.preset.tbn_hp_fraction();
                return support.is_some_and(|member| {
                    party::grant_blackest_night_with_fraction(member.target, fraction, now)
                });
            }
            Oblation => {
                if let Some(member) = support {
                    party::tank_defense(
                        Some(member.target),
                        TankDefense::Oblation,
                        0.9,
                        now + Duration::from_secs(10),
                    );
                }
            }
            Missionary => party::tank_defense(
                None,
                TankDefense::DarkMissionary,
                0.9,
                now + Duration::from_secs(15),
            ),
            Wall => self_defense(TankDefense::ShadowWall, 0.7, 15),
            Vigil => self_defense(TankDefense::ShadowedVigil, 0.6, 15),
            Mind => self_defense(TankDefense::DarkMind, 0.8, 10),
            Rampart => self_defense(TankDefense::Rampart, 0.8, 20),
            LivingDead => {
                if let Some(player) = player_target {
                    tank::start_living_dead(player, now);
                }
            }
            Grit | ReleaseGrit => tank::set_grit_with_enmity(effect == Grit, tank_multiplier),
            Provoke => tank::provoke(target, tank_multiplier, now),
            Dash => tank::provoke(target, tank_multiplier, now),
            Reprisal => {
                let (_, mount) = world_scan::read_player_combat_baseline();
                let targets =
                    world_scan::scan_hostile_targets(ctx.game.player_pos, 5.0, target, mount);
                for enemy in targets {
                    combat_pacing::apply_enemy_damage_debuff(enemy.handle, 0.9, 15.0, "雪仇");
                }
            }
            ArmsLength => tank::apply_arms_length(now),
            Interject => return tank::interrupt(target, now),
            LowBlow => tank::stun(target, now),
            _ => {}
        }
        true
    }

    fn release_action(
        &mut self,
        prepared: Prepared,
        carrier: &'static Action,
        bound: bool,
        source: ActionSource,
        support: Option<PartyMemberSnapshot>,
        ctx: &mut JobServices<'_>,
    ) -> u64 {
        use Effect::*;
        let id = carrier.hit.action_id;
        let effect = carrier.effect;
        let offensive = carrier.hit.base_potency > 0;
        let target = ctx
            .target
            .has_active_target()
            .then_some((ctx.target.handle, ctx.target.center_pos));
        let origin = ctx.game.player_pos;
        let field_center = (effect == Detonate).then(|| {
            self.field
                .expect("an active field is required")
                .center
                .into()
        });
        let steer =
            !matches!(effect, Field | Detonate) && (offensive || requires_live_target(effect));
        let forward = ctx.resolve_cast_forward(source, steer);
        if effect == Dash && bound {
            anim_bridge::notify_targeted_mobility_cast(
                id,
                ctx.target.handle,
                ctx.target.world_pos,
                ctx.target.capsule_radius,
            );
        }
        let cast_id = ctx
            .avfx_store
            .filter(|_| ctx.enable_avfx)
            .and_then(|store| store.get_skill(id))
            .map(|vfx| match effect {
                Field => ctx.avfx_player.trigger_ground_field_skill(
                    &vfx,
                    origin,
                    forward,
                    15.0,
                    1.0,
                ),
                Detonate => ctx.avfx_player.trigger_skill_at_point(
                    &vfx,
                    origin,
                    forward,
                    (field_center.expect("an active field is required"), 1.8),
                    bound,
                ),
                Tbn | Oblation => match support {
                    Some(member) if !member.is_player => ctx.avfx_player.trigger_skill_at_point(
                        &vfx,
                        origin,
                        forward,
                        (member.position, 1.8),
                        bound,
                    ),
                    _ => ctx.avfx_player.trigger_skill_at_point(
                        &vfx,
                        origin,
                        forward,
                        (origin, 1.8),
                        bound,
                    ),
                },
                LimitBreak(_) | Missionary => ctx.avfx_player.trigger_skill_at_point(
                    &vfx,
                    origin,
                    forward,
                    (origin, 1.8),
                    bound,
                ),
                Provoke | Interject if ctx.target.has_active_target() => {
                    ctx.avfx_player.trigger_skill_at_point(
                        &vfx,
                        origin,
                        forward,
                        (ctx.target.world_pos, ctx.target.capsule_height.max(1.8)),
                        bound,
                    )
                }
                _ if bound => ctx
                    .avfx_player
                    .trigger_skill_for_anim(&vfx, origin, forward),
                _ => ctx.avfx_player.trigger_skill(&vfx, origin, forward),
            })
            .unwrap_or_else(|| ctx.next_fallback_cast_id());
        if effect == Field {
            if let Some(field_vfx) = ctx
                .avfx_store
                .filter(|_| ctx.enable_avfx)
                .and_then(|store| store.get_skill(SALTED_EARTH_FIELD_MEDIA_ID))
            {
                ctx.avfx_player.trigger_ground_field_skill(
                    &field_vfx,
                    origin,
                    forward,
                    15.0,
                    SALTED_EARTH_FIELD_SCALE,
                );
            }
            self.field = Some(FieldPlacement {
                center: origin.to_array(),
                cast_id,
            });
        }
        if effect == Summon {
            let fray_target = (ctx.target.has_active_target()
                && ctx.target.is_alive
                && ctx.target.distance <= 25.0)
                .then_some(FrayTarget {
                    handle: ctx.target.handle,
                    world_pos: ctx.target.world_pos,
                    center_pos: ctx.target.center_pos,
                    capsule_radius: ctx.target.capsule_radius,
                });
            self.fray
                .summon_at_level(origin, forward, fray_target, self.state.level);
        }
        if offensive {
            let target = if matches!(effect, Field | Detonate) {
                None
            } else {
                target
            };
            let hit_origin = field_center.unwrap_or(origin);
            ctx.combat_engine.register_cast(
                cast_id,
                &carrier.hit,
                prepared.combo,
                false,
                prepared.damage_mult,
                ctx.baseline_ar,
                hit_origin,
                forward,
                target,
            );
            if effect == Field {
                ctx.combat_engine.mark_periodic_ground_damage(cast_id);
            }
            if effect == Detonate {
                let start_frame = carrier
                    .hit
                    .default_segments
                    .first()
                    .map_or(0.0, |s| s.start_frame);
                ctx.combat_engine
                    .bind_ground_zone_landing(cast_id, hit_origin, start_frame);
            }
            if matches!(effect, Detonate | Shadowbringer | Disesteem) {
                ctx.combat_engine
                    .set_secondary_damage_multiplier(cast_id, 0.75);
            }
            if effect == Dash {
                ctx.combat_engine.bind_locked_melee(cast_id, None);
            }
        }
        if let Some(sound) = ctx.audio_store.and_then(|store| store.get_skill(id)) {
            if offensive {
                ctx.audio_scheduler.schedule_hit_bound_cast(cast_id, sound);
            } else {
                ctx.audio_scheduler.schedule_cast(cast_id, sound);
            }
        }
        ctx.trigger_flash();
        cast_id
    }

    fn release_limit_break(
        &mut self,
        action: &'static Action,
        prepared: Prepared,
        tier: u8,
        source: ActionSource,
        ctx: &mut JobServices<'_>,
    ) {
        if ctx.limit_break.tier() != tier {
            return;
        }
        let bound = match queue_animation(action.hit.action_id) {
            Ok(bound) => bound,
            Err(err) => {
                log_warn(&format!(
                    "Dark Knight LB animation {}: {err}",
                    action.hit.action_id
                ));
                return;
            }
        };
        ctx.limit_break.notify_cast_started(tier);
        ctx.limit_break.consume_current_tier();
        let (mult, duration) = lb_defense(tier);
        party::tank_defense(
            None,
            TankDefense::LimitBreak,
            mult,
            Instant::now() + duration,
        );
        self.lb_released_tier = Some(tier);
        self.release_action(prepared, action, bound, source, None, ctx);
    }
}
