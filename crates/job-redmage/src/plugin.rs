//! `JobPlugin` implementation for FFXIV Red Mage (`RDM`, `wepType == 15` Thrusting Sword).
//!
//! W09b casting, melee and finisher loop using W09a animation slots and the local CN SqPack.

use er_ffxiv_core::anim_bridge;
use er_ffxiv_core::audio::cache::ScdAudioStore;
use er_ffxiv_core::audio::mixer::{AudioCommand, AudioCommandSink};
use er_ffxiv_core::avfx::loader::AvfxAssetStore;
use er_ffxiv_core::combat::combat_pacing::{self, PlayerTempDefense};
use er_ffxiv_core::combat::geometry::CombatStepOutput;
use er_ffxiv_core::combat::target::TargetHandleKey;
use er_ffxiv_core::ffxiv_assets::{self, PackedHudAtlas};
use er_ffxiv_core::hud::cast_bar::{self, PlayerCastBarView};
use er_ffxiv_core::hud::hotbar;
use er_ffxiv_core::hud::self_buff_bar::{draw_self_buff_row, SelfBuffEntry};
use er_ffxiv_core::hud::target_bar::{self, TargetDebuffDisplay};
use er_ffxiv_core::hud::tooltip;
use er_ffxiv_core::hud::{HotbarClick, HotbarSlotView, JobHudSnapshot};
use er_ffxiv_core::keybinds::{HotbarAction, KeyChord, KeybindProfile, SLOT_COUNT};
use er_ffxiv_core::logging;
use er_ffxiv_core::native_items::{self, QuickItemKind};
use er_ffxiv_core::plugin::{
    ActionSource, CastInterruption, GroundTargetPreview, HotkeyInput, JobAssetContext, JobCacheStats,
    JobDebugContext, JobId, JobPlugin, JobRenderContext, JobServices,
};
use er_ffxiv_core::weapon_detect::WEP_TYPE_THRUSTING_SWORD;
use glam::Vec3;
use imgui::{TextureId, Ui};

use crate::anim::{
    should_enter_cast_loop, ACTION_RDM_CAST_LOOP, ACTION_RDM_CAST_START, ACTION_RDM_LB3_CAST_START,
    ACTION_RDM_LB_CAST_START, ANIM_ID_RDM_CAST_LOOP, ANIM_ID_RDM_CAST_START, REDMAGE_ANIM_CONFIG,
};
use crate::assets::{
    native_media_action_ids, redmage_hud_manifest, sprites, RDM_CAST_ENTRIES,
};
use crate::combat::lookup_hit_profile;
use crate::state::{
    CastOutcome, ExecutedSpell, RdmHudSnapshot, RdmSkill, RdmUnlockCaps, RedMageState,
    StartedSpellCast,
};

mod ground_lb;
use ground_lb::GroundLimitBreak;

struct SilentAudioSink;
impl AudioCommandSink for SilentAudioSink {
    fn send_command(&self, _cmd: AudioCommand) {}
}

const ADDLE_LABEL: &str = "昏乱";
const ADDLE_DURATION_SECS: f32 = 15.0;

fn addle_target_debuff(handle: TargetHandleKey) -> Option<TargetDebuffDisplay> {
    let remaining_secs = combat_pacing::enemy_debuff_remaining(handle, ADDLE_LABEL);
    (remaining_secs > 0.05).then_some(TargetDebuffDisplay {
        sprite: sprites::STATUS_ADDLE,
        label_cn: ADDLE_LABEL,
        remaining_secs,
        status_id: Some(1203),
        fallback_desc_cn: None,
    })
}

enum UtilityEffect {
    Vercure(i32),
    Addle(TargetHandleKey),
}

struct PendingUtility {
    cast_id: u64,
    hit_frame: f32,
    elapsed: f32,
    effect: UtilityEffect,
}

pub struct RedMagePlugin {
    rdm_state: RedMageState,
    last_snapshot: RdmHudSnapshot,
    gauge_art: crate::gauge::GaugeArt,
    gauge_motion: crate::gauge::GaugeMotion,
    simple_gauge: bool,
    hud_atlas: Option<PackedHudAtlas>,
    hud_atlas_tex_id: Option<TextureId>,
    assets_loaded: bool,
    hud_uploads: u32,
    avfx_skills_loaded: usize,
    avfx_textures_decoded: usize,
    scd_clips_cached: usize,
    scd_decodes: u64,
    asset_status: String,
    exd_status: String,
    avfx_status: String,
    audio_status: String,
    active_cast_audio_id: Option<u64>,
    active_cast_source: ActionSource,
    pending_combo_hit: Option<u64>,
    pending_utility: Vec<PendingUtility>,
    ground_lb: GroundLimitBreak,
    hard_controlled: bool,
    cast_loop_entered: bool,
    unified_dispatch_count: u64,
    last_dispatch_status: String,
}

impl Default for RedMagePlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl RedMagePlugin {
    pub fn new() -> Self {
        let rdm_state = RedMageState::new();
        let last_snapshot = rdm_state.snapshot(Default::default());
        Self {
            rdm_state,
            last_snapshot,
            gauge_art: Default::default(),
            gauge_motion: Default::default(),
            simple_gauge: false,
            hud_atlas: None,
            hud_atlas_tex_id: None,
            assets_loaded: false,
            hud_uploads: 0,
            avfx_skills_loaded: 0,
            avfx_textures_decoded: 0,
            scd_clips_cached: 0,
            scd_decodes: 0,
            asset_status: "Dormant (lazy load on first Rapier wepType=15)".to_string(),
            exd_status: "Dormant".to_string(),
            avfx_status: "Dormant".to_string(),
            audio_status: "Dormant".to_string(),
            active_cast_audio_id: None,
            pending_combo_hit: None,
            pending_utility: Vec::new(),
            ground_lb: GroundLimitBreak::Idle,
            hard_controlled: false,
            active_cast_source: ActionSource::Hotkey,
            cast_loop_entered: false,
            unified_dispatch_count: 0,
            last_dispatch_status: "赤魔关卡 1 就绪 (摇荡系 → 赤闪雷系)".to_string(),
        }
    }

    pub fn state(&self) -> &RedMageState {
        &self.rdm_state
    }

    pub fn state_mut(&mut self) -> &mut RedMageState {
        &mut self.rdm_state
    }

    fn stop_cast_charge_audio(&mut self, ctx: &mut JobServices<'_>) {
        if let Some(cast_id) = self.active_cast_audio_id.take() {
            if let Some(engine) = ctx.audio_engine {
                ctx.audio_scheduler.cancel_cast_fast(cast_id, engine);
            } else {
                ctx.audio_scheduler.cancel_cast_fast(cast_id, &SilentAudioSink);
            }
        }
    }

    fn sync_temp_defense(&self) {
        let surecast = self.rdm_state.surecast_remaining() > 0.0;
        let barrier = self.rdm_state.magick_barrier_remaining() > 0.0;
        combat_pacing::set_player_temp_defense(PlayerTempDefense {
            active: surecast || barrier,
            magic_damage_mult: barrier.then_some(0.90),
            resist_all_knockback: surecast,
            label: if surecast { "沉稳咏唱" } else { "抗死" },
            ..PlayerTempDefense::default()
        });
    }

    fn tick_pending_utility(&mut self, dt: f32, ctx: &JobServices<'_>) {
        self.pending_utility.retain_mut(|pending| {
            pending.elapsed += dt.clamp(0.0, 0.1);
            let frame = ctx.avfx_player.find_cast_timeline(pending.cast_id)
                .map_or(pending.elapsed * 30.0, |timeline| timeline.frame_30fps);
            if frame < pending.hit_frame {
                return true;
            }
            match pending.effect {
                UtilityEffect::Vercure(heal) => {
                    let heal = if self.rdm_state.magick_barrier_remaining() > 0.0 {
                        (heal as f32 * 1.05).round() as i32
                    } else {
                        heal
                    };
                    er_ffxiv_core::combat::damage_bridge::enqueue_player_heal(heal, 0.0, "赤治疗");
                }
                UtilityEffect::Addle(handle) => {
                    combat_pacing::apply_typed_enemy_damage_debuff(
                        handle, 0.95, 0.90, ADDLE_DURATION_SECS, ADDLE_LABEL,
                    );
                }
            }
            false
        });
    }

    fn on_spell_cast_started(
        &mut self,
        source: ActionSource,
        started: StartedSpellCast,
        ctx: &mut JobServices<'_>,
    ) {
        self.active_cast_source = source;
        self.cast_loop_entered = false;
        anim_bridge::set_cast_slidecast_glide_allowed(false);

        let pos = ctx.game.player_pos;
        let fwd = if let Some(ground) = self.ground_lb.cast() {
            ctx.resolve_ground_cast_forward(ground.point)
        } else {
            ctx.resolve_cast_forward(source, true)
        };
        let cast_animation = match started.spell.action_id {
            203 | 204 | 7862 => {
                if let Some(ground) = self.ground_lb.cast() {
                    ctx.limit_break.notify_cast_started(ground.tier);
                }
                if started.spell.action_id == 7862 {
                    ACTION_RDM_LB3_CAST_START
                } else {
                    ACTION_RDM_LB_CAST_START
                }
            }
            _ => ACTION_RDM_CAST_START,
        };

        let mut fired_ev: Option<&'static str> = None;
        if anim_bridge::should_trigger_bridge_for_source(source)
            && anim_bridge::skill_uses_anim_probe(cast_animation, anim_bridge::is_enabled())
        {
            if let Ok((ev_name, _)) = anim_bridge::request_play_for_skill(cast_animation) {
                fired_ev = Some(ev_name);
            }
        }

        let cast_vfx_id = started.spell.cast_vfx_cache_id;
        let mut avfx_cast_cid: Option<u64> = None;
        if ctx.enable_avfx {
            if let Some(store) = ctx.avfx_store {
                if let Some(cast_skill) = store.get_skill(cast_vfx_id) {
                    let cid = ctx.avfx_player.trigger_cast_skill(&cast_skill, pos, fwd);
                    avfx_cast_cid = Some(cid);
                }
            }
        }

        if let Some(astore) = ctx.audio_store {
            if let Some(cast_audio) = astore.get_skill(cast_vfx_id) {
                self.stop_cast_charge_audio(ctx);
                let audio_cid = avfx_cast_cid.unwrap_or_else(|| ctx.next_fallback_cast_id());
                ctx.audio_scheduler.schedule_cast(audio_cid, cast_audio);
                self.active_cast_audio_id = Some(audio_cid);
            }
        }

        self.last_dispatch_status = format!(
            "#{}: [{}] 咏唱开始 {} ({:.1}s, MP-{})",
            self.unified_dispatch_count,
            source.label(),
            started.spell.name_cn,
            started.duration,
            started.spell.mp_cost
        );
        logging::log_info(&format!(
            "RDM CAST_START -> {} (id={}, start_ev={:?})",
            self.last_dispatch_status, started.spell.action_id, fired_ev
        ));
    }

    fn on_spell_executed(
        &mut self,
        source: ActionSource,
        exec: ExecutedSpell,
        ctx: &mut JobServices<'_>,
    ) {
        self.cast_loop_entered = false;
        anim_bridge::set_cast_slidecast_glide_allowed(false);
        let action_id = exec.spell.action_id;
        let pos = ctx.game.player_pos;
        let ground_landing_frame = match action_id {
            203 => Some(29.0),
            204 => Some(75.0),
            7862 => Some(130.0),
            _ => None,
        };
        let ground_point = if let Some(frame) = ground_landing_frame {
            let Some(ground) = std::mem::take(&mut self.ground_lb).cast() else { return };
            if ctx.limit_break.tier() < ground.tier || ctx.limit_break.consume_current_tier().is_none() {
                return;
            }
            logging::log_info(&format!(
                "RDM LB release tier={} action={action_id} ground={:?} landing_f={frame}",
                ground.tier, ground.point
            ));
            Some(ground.point)
        } else {
            None
        };
        let fwd = if let Some(point) = ground_point {
            ctx.resolve_ground_cast_forward(point)
        } else {
            ctx.resolve_cast_forward(source, true)
        };
        ctx.trigger_flash();

        let mut fired_ev: Option<&'static str> = None;
        if anim_bridge::should_trigger_bridge_for_source(source)
            && anim_bridge::skill_uses_anim_probe(action_id, anim_bridge::is_enabled())
        {
            match anim_bridge::request_play_for_skill(action_id) {
                Ok((ev_name, ev_id)) => {
                    fired_ev = Some(ev_name);
                    logging::log_info(&format!(
                        "RDM AnimBridge queued '{ev_name}' (id={ev_id}) for Action {action_id} instant={} slidecast={}",
                        exec.was_instant_dualcast, exec.completed_via_slidecast
                    ));
                }
                Err(e) => {
                    logging::log_warn(&format!(
                        "RDM AnimBridge request_play_for_skill({action_id}) rejected: {e}"
                    ));
                }
            }
        }
        let hit_profile = lookup_hit_profile(action_id);
        let mut avfx_cast_id: Option<u64> = None;
        let takeoff_target = ctx
            .target
            .has_active_target()
            .then_some((ctx.target.world_pos, ctx.target.capsule_height));
        // Generic self-buff rule: non-damaging, non-ground, non-enemy-debuff abilities (e.g.
        // Embolden 7520, Acceleration 7518, Manafication 7521, Magick Barrier 25857) bind their
        // `t0h` target-only VFX (`BPT=1`) onto the caster at `pos` with `timed_target = true`.
        let is_self_buff = hit_profile.is_none() && ground_point.is_none() && action_id != 7560;
        if ctx.enable_avfx {
            if let Some(store) = ctx.avfx_store {
                if let Some(skill) = store.get_skill(action_id) {
                    let cast_point = match action_id {
                        7514 => Some((pos, 1.8)),
                        7560 => Some((ctx.target.world_pos, ctx.target.capsule_height)),
                        7506 => takeoff_target,
                        _ if is_self_buff => Some((pos, 1.8)),
                        _ => None,
                    };
                    let cid = if let Some(point) = ground_point {
                        ctx.avfx_player.trigger_skill_at_ground_point(&skill, pos, fwd, point, fired_ev.is_some())
                    } else if let Some(target) = cast_point {
                        ctx.avfx_player.trigger_skill_at_point(&skill, pos, fwd, target, fired_ev.is_some())
                    } else if fired_ev.is_some() {
                        ctx.avfx_player.trigger_skill_for_anim(&skill, pos, fwd)
                    } else {
                        ctx.avfx_player.trigger_skill(&skill, pos, fwd)
                    };
                    avfx_cast_id = Some(cid);
                }
            }
        }
        if fired_ev.is_some() && matches!(action_id, 7506 | 7515) {
            anim_bridge::notify_targeted_mobility_cast(
                action_id,
                ctx.target.handle,
                ctx.target.world_pos,
                ctx.target.capsule_radius,
            );
        }

        let combat_cast_id = avfx_cast_id.unwrap_or_else(|| ctx.next_fallback_cast_id());

        if let Some(astore) = ctx.audio_store {
            if let Some(skill_audio) = astore.get_skill(action_id) {
                if hit_profile.is_some() && ground_point.is_none() {
                    ctx.audio_scheduler.schedule_hit_bound_cast(combat_cast_id, skill_audio);
                } else {
                    ctx.audio_scheduler.schedule_cast(combat_cast_id, skill_audio);
                }
            }
        }

        if let Some(profile) = hit_profile {
            let locked_hint = if ground_point.is_none() && ctx.target.has_active_target() {
                Some((ctx.target.handle, ctx.target.center_pos))
            } else {
                None
            };
            let potency = profile.effective_potency(exec.combo, exec.spell.trait_enhanced_potency);
            let damage_multiplier = exec.damage_multiplier
                * self.rdm_state.caps().kit_balance_mult()
                * (exec.spell.potency as f32 / potency.max(1) as f32);
            let registered = ctx.combat_engine.register_cast(
                combat_cast_id,
                profile,
                exec.combo,
                exec.spell.trait_enhanced_potency,
                damage_multiplier,
                ctx.baseline_ar,
                pos,
                fwd,
                locked_hint,
            );
            if registered && (crate::cycle::grants_stack(action_id) || matches!(action_id, 7525 | 7526 | 16530)) {
                self.pending_combo_hit = Some(combat_cast_id);
            }
            if registered && matches!(action_id, 7506 | 7515 | 16527) {
                let origin = (action_id == 7515).then(|| {
                    let delta = ctx.target.center_pos - pos;
                    let toward_target = glam::Vec3::new(delta.x, 0.0, delta.z);
                    (pos, toward_target.try_normalize().unwrap_or(fwd))
                });
                ctx.combat_engine.bind_locked_melee(combat_cast_id, origin);
            }
            if registered && matches!(action_id, 7525 | 7526 | 16530 | 25858 | 37005..=37007) {
                ctx.combat_engine.set_secondary_damage_multiplier(combat_cast_id, 0.45);
            }
            if let (Some(point), Some(frame)) = (ground_point, ground_landing_frame) {
                ctx.combat_engine.bind_ground_zone_landing(combat_cast_id, point, frame);
            }
        }
        let utility = match action_id {
            7514 => Some((8.0, UtilityEffect::Vercure(
                (ctx.baseline_ar * exec.spell.potency as f32 / 100.0).round() as i32,
            ))),
            7560 => Some((3.0, UtilityEffect::Addle(ctx.target.handle))),
            _ => None,
        };
        if let Some((hit_frame, effect)) = utility {
            self.pending_utility.push(PendingUtility {
                cast_id: combat_cast_id, hit_frame, elapsed: 0.0, effect,
            });
        }
        if matches!(action_id, 7559 | 25857) {
            self.sync_temp_defense();
        }

        let tag = if ground_point.is_some() {
            "极限技落点"
        } else if exec.was_instant_dualcast {
            "连咏瞬发"
        } else if exec.completed_via_slidecast {
            "滑步完读"
        } else {
            "咏唱释放"
        };
        self.last_dispatch_status = format!(
            "#{}: [{}] {tag} {} (id={}, MP={}, B:{}/W:{}, 连咏={})",
            self.unified_dispatch_count,
            source.label(),
            exec.spell.name_cn,
            action_id,
            self.rdm_state.mp(),
            self.rdm_state.black_mana(),
            self.rdm_state.white_mana(),
            if self.rdm_state.has_dualcast() { "有" } else { "无" }
        );
        logging::log_info(&format!(
            "RDM EXEC -> {} (release_ev={:?}, verfire_proc={})",
            self.last_dispatch_status, fired_ev, exec.procced_verfire_ready
        ));
    }

    fn dispatch_skill(&mut self, source: ActionSource, skill: RdmSkill, ctx: &mut JobServices<'_>) {
        self.unified_dispatch_count = self.unified_dispatch_count.saturating_add(1);
        if skill == RdmSkill::LimitBreak {
            self.dispatch_ground_lb(source, ctx);
            return;
        }
        if ctx.game.cast_hard_controlled {
            return;
        }
        let travel_range = match skill {
            RdmSkill::CorpsACorps | RdmSkill::Addle => 25.0,
            RdmSkill::Displacement => 5.0,
            RdmSkill::Engagement => 3.0,
            _ => 0.0,
        };
        if travel_range > 0.0 {
            if self.rdm_state.is_casting() {
                self.last_dispatch_status = format!("{}：正在咏唱", skill.slot_name_cn());
                return;
            }
            let delta = ctx.target.center_pos - ctx.game.player_pos;
            let range = travel_range + ctx.target.capsule_radius;
            if !ctx.target.has_active_target() || delta.x.hypot(delta.z) > range {
                self.last_dispatch_status = format!("{}：目标超出射程", skill.slot_name_cn());
                return;
            }
            if matches!(skill, RdmSkill::CorpsACorps | RdmSkill::Displacement)
                && !anim_bridge::is_enabled()
            {
                self.last_dispatch_status = format!("{}：动作接线未启用", skill.slot_name_cn());
                return;
            }
        }
        match self.rdm_state.try_cast(skill) {
            CastOutcome::CastStarted(started) => {
                self.on_spell_cast_started(source, started, ctx);
            }
            CastOutcome::Executed(exec) => {
                self.on_spell_executed(source, exec, ctx);
            }
            CastOutcome::Queued(q) => {
                self.last_dispatch_status = format!(
                    "#{}: [{}] 预输入队列 -> {}",
                    self.unified_dispatch_count,
                    source.label(),
                    self.rdm_state.resolve(q).name_cn
                );
            }
            CastOutcome::Rejected(reason) => {
                self.last_dispatch_status = format!(
                    "#{}: [{}] {} 不可用 ({reason:?}, MP={})",
                    self.unified_dispatch_count,
                    source.label(),
                    self.rdm_state.resolve(skill).name_cn,
                    self.rdm_state.mp()
                );
            }
        }
    }

    fn build_generic_hud_snapshot(
        &self,
        snap: &RdmHudSnapshot,
        profile: &KeybindProfile,
    ) -> JobHudSnapshot {
        let map_row = |row: usize| -> [Option<HotbarSlotView>; 12] {
            std::array::from_fn(|i| {
                let index = row * 12 + i;
                let action = profile.actions[index]?;
                let skill = RdmSkill::from_base_action_id(action)?;
                let slot = snap.slots.iter().find(|s| s.skill == skill)?;
                let mp_short = snap.mp < slot.mp_cost;
                Some(HotbarSlotView {
                    slot_key: skill.base_action_id(),
                    effective_action_id: slot.effective_action_id,
                    effective_name_cn: slot.effective_name_cn,
                    hotkey: profile.keys[index].map(|k| k.label(true)).unwrap_or_default(),
                    is_gcd: slot.is_gcd,
                    usable: slot.usable,
                    combo_highlighted: slot.combo,
                    proc_highlighted: slot.proc_highlighted,
                    queued: slot.queued,
                    cooldown_remaining: slot.cooldown_remaining,
                    cooldown_total: slot.cooldown_total,
                    charges: 0,
                    max_charges: 0,
                    resource_cost: slot.mp_cost,
                    resource_short: !slot.locked && mp_short,
                    resource_short_status: if !slot.locked && mp_short {
                        Some(format!("状态：MP不足（当前 {}/{}）", snap.mp, slot.mp_cost))
                    } else {
                        None
                    },
                    locked: slot.locked,
                    unlock_requirement_text: slot
                        .locked
                        .then(|| format!("[需角色等级 RL {} 解锁]", slot.required_rl)),
                    lock_badge_text: slot.locked.then(|| format!("RL{}", slot.required_rl)),
                })
            })
        };

        JobHudSnapshot {
            row_extra: map_row(0),
            row_top: map_row(1),
            row_bottom: map_row(2),
            quick_items: snap.quick_items.clone(),
            gcd_remaining: snap.gcd_remaining,
            gcd_total: snap.gcd_total,
            item_hotkey_crimson: KeyChord::new(0xbd, 0)
                .filter(|key| profile.action_for_key(*key).is_none())
                .map(|_| "-"),
            item_hotkey_cerulean: KeyChord::new(0xbb, 0)
                .filter(|key| profile.action_for_key(*key).is_none())
                .map(|_| "="),
            item_hotkey_physick: None,
        }
    }

    fn render_job_gauge(
        &self,
        ui: &Ui,
        tex_id: TextureId,
        atlas: &PackedHudAtlas,
        ctx: &JobRenderContext<'_>,
    ) -> Option<er_ffxiv_core::hud::hotbar::StatusHoverInfo> {
        let snap = &self.last_snapshot;
        let dl = ui.get_background_draw_list();
        crate::gauge::draw(
            ui,
            &dl,
            atlas,
            tex_id,
            ctx.layout.job_gauge_safe_region(),
            ctx.layout.quick_item_bar,
            ctx.layout.scale * ctx.layout.desktop_scale,
            snap,
            &self.gauge_art,
            &self.gauge_motion,
            self.simple_gauge,
        );

        let status = [
            (sprites::STATUS_DUALCAST, Some(1249u32), Some("连续咏唱"), snap.dualcast_remaining, [1.0, 0.88, 0.94, 1.0]),
            (sprites::STATUS_VERFIRE_READY, Some(1234u32), Some("赤火炎预备"), snap.verfire_ready_remaining, [1.0, 0.68, 0.45, 1.0]),
            (sprites::STATUS_VERSTONE_READY, Some(1235u32), Some("赤飞石预备"), snap.verstone_ready_remaining, [0.95, 0.92, 0.60, 1.0]),
        ];
        let mut entries: Vec<SelfBuffEntry> = Vec::with_capacity(10);
        for (sprite, status_id, fallback_name_cn, remaining, accent) in status {
            if remaining > 0.05 {
                entries.push(SelfBuffEntry {
                    sprite,
                    remaining_secs: remaining,
                    stacks: None,
                    accent,
                    status_id,
                    fallback_name_cn,
                    fallback_desc_cn: None,
                });
            }
        }
        for (sprite, remaining) in self.rdm_state.additional_statuses() {
            if remaining > 0.05 {
                entries.push(SelfBuffEntry {
                    sprite,
                    remaining_secs: remaining,
                    stacks: None,
                    accent: [0.92, 0.96, 1.0, 1.0],
                    status_id: None,
                    fallback_name_cn: None,
                    fallback_desc_cn: None,
                });
            }
        }
        draw_self_buff_row(ui, "##rdm_buff_strip", tex_id, atlas, ctx.layout, &entries, ctx.mode)
    }
}

impl JobPlugin for RedMagePlugin {
    fn id(&self) -> JobId {
        JobId::RedMage
    }

    fn name_cn(&self) -> &'static str {
        "赤魔法师"
    }

    fn matches_weapon(&self, wep_type: u16) -> bool {
        // Strictly Thrusting Sword (15) ONLY. Glintstone Staff (57) and all others stay VanillaFallback.
        wep_type == WEP_TYPE_THRUSTING_SWORD
    }

    fn job_mp_override(&self) -> Option<(u32, u32)> {
        Some((self.rdm_state.mp(), self.rdm_state.max_mp()))
    }

    fn ensure_assets_loaded(&mut self, ctx: &mut JobAssetContext<'_>) -> Result<(), String> {
        if self.assets_loaded {
            return Ok(());
        }

        // 1. Static CN FFXIV Red Mage HUD atlas uploaded ONCE (`hud_uploads == 1`).
        let manifest = redmage_hud_manifest();
        if self.hud_atlas.is_none() {
            self.gauge_art = crate::gauge::GaugeArt::load(ctx.ffxiv_root).unwrap_or_else(|error| {
                logging::log_warn(&format!("RedMage JobHudRDM0 timeline unavailable: {error}"));
                Default::default()
            });
            let atlas = match ffxiv_assets::load_hud_atlas_with_color_crops(
                ctx.ffxiv_root, &manifest, &self.gauge_art.color_crops(),
            ) {
                Ok(a) => a,
                Err(e) => {
                    logging::log_error(&format!(
                        "RedMage CN FFXIV HUD atlas load failed ({e}); using synthetic fallback"
                    ));
                    PackedHudAtlas::synthetic_fallback(&manifest)
                }
            };
            self.exd_status = atlas.exd_status.clone();
            self.hud_atlas = Some(atlas);
        }

        if self.hud_atlas_tex_id.is_none() {
            if let Some(ref atlas) = self.hud_atlas {
                match ctx
                    .render_context
                    .load_texture(&atlas.rgba, atlas.width, atlas.height)
                {
                    Ok(tex_id) => {
                        self.hud_atlas_tex_id = Some(tex_id);
                        self.hud_uploads = self.hud_uploads.saturating_add(1);
                        self.asset_status = format!(
                            "OK: {} (static uploads={})",
                            atlas.source_summary, self.hud_uploads
                        );
                        logging::log_info(&format!(
                            "RedMage lazy HUD atlas uploaded ONCE: tex_id={} {}x{} uploads={}",
                            tex_id.id(),
                            atlas.width,
                            atlas.height,
                            self.hud_uploads
                        ));
                    }
                    Err(e) => {
                        self.asset_status = format!("D3D12 load_texture failed: {e:?}");
                        logging::log_error(&self.asset_status);
                    }
                }
            }
        }

        let action_ids = native_media_action_ids();
        // Prewarm the same local release catalog audited by the offline reader.
        if ctx.avfx_store.is_none() {
            match AvfxAssetStore::open(ctx.ffxiv_root) {
                Ok(store) => *ctx.avfx_store = Some(store),
                Err(e) => {
                    self.avfx_status = format!("AVFX store open failed: {e}");
                    logging::log_error(&self.avfx_status);
                }
            }
        }
        if let Some(ref mut store) = ctx.avfx_store {
            let summary =
                store.preload_caster_skills(&action_ids, RDM_CAST_ENTRIES, Some(35));
            self.avfx_skills_loaded = summary.skills_loaded;
            self.avfx_textures_decoded = summary.decoded_textures;
            let msg = format!(
                "OK: {}/{} skills + {} cast ({} trigs, {} avfx, {} .atex)",
                summary.skills_loaded,
                action_ids.len(),
                RDM_CAST_ENTRIES.len(),
                summary.total_triggers,
                summary.unique_avfx_docs,
                summary.decoded_textures
            );
            logging::log_info(&format!(
                "RedMage lazy AVFX prewarmed: {msg} | failed={:?} | unsupported={:?}",
                summary.failed_skills, summary.unsupported_notes
            ));
            self.avfx_status = msg;
            ctx.avfx_player.prewarm_store_textures(store);
        }

        // 3. Prewarm the local Red Mage release and charging SCD clips.
        if ctx.audio_store.is_none() {
            match ScdAudioStore::open(ctx.ffxiv_root) {
                Ok(store) => *ctx.audio_store = Some(store),
                Err(e) => {
                    self.audio_status = format!("SCD audio store open failed: {e}");
                    logging::log_warn(&self.audio_status);
                }
            }
        }
        if let Some(ref mut store) = ctx.audio_store {
            let summary =
                store.prewarm_caster_skills(&action_ids, RDM_CAST_ENTRIES);
            self.scd_clips_cached = store.cached_clip_count();
            self.scd_decodes = store.decode_count();
            let msg = format!(
                "OK: {}/{} skills + {} cast ({} events, {} scd cached, decodes={})",
                summary.skills_loaded,
                action_ids.len(),
                RDM_CAST_ENTRIES.len(),
                summary.total_sound_events,
                self.scd_clips_cached,
                self.scd_decodes
            );
            logging::log_info(&format!(
                "RedMage lazy SCD audio prewarmed: {msg} | codecs={:x?} | failed={:?}",
                summary.codec_counts, summary.failed_skills
            ));
            if let Some(ref engine) = ctx.audio_engine {
                engine.update_cache_stats(store.cached_clip_count(), store.decode_count());
                engine.set_master_volume(ctx.audio_master_volume);
            }
            self.audio_status = msg;
        }

        self.assets_loaded = true;
        Ok(())
    }

    fn release_dormant_assets(&mut self) {
        self.hud_atlas = None;
        self.gauge_art = Default::default();
        self.assets_loaded = false;
        self.asset_status = "Dormant (CPU atlas released)".to_string();
    }

    fn on_activate(&mut self, ctx: &mut JobServices<'_>) {
        self.rdm_state.set_caps(RdmUnlockCaps::from_build(ctx.build));
        anim_bridge::set_active_job_config(Some(&REDMAGE_ANIM_CONFIG));
        anim_bridge::set_cast_slidecast_glide_allowed(false);
        self.cast_loop_entered = false;
        self.hard_controlled = false;
        self.last_snapshot = self.rdm_state.snapshot(ctx.quick_items.clone());
        self.gauge_motion.reset(&self.last_snapshot);
        logging::log_info(&format!(
            "RedMagePlugin activated (wepType=15 Thrusting Sword, eff_lv={})",
            self.rdm_state.caps().effective_level
        ));
    }

    fn on_deactivate(&mut self, ctx: &mut JobServices<'_>) {
        let had_cast = self.rdm_state.cancel_cast_and_clear_queue();
        anim_bridge::set_cast_slidecast_glide_allowed(false);
        self.cast_loop_entered = false;

        ctx.avfx_player.clear_all();

        self.active_cast_audio_id = None;
        self.pending_combo_hit = None;
        self.pending_utility.clear();
        self.ground_lb = GroundLimitBreak::Idle;
        self.rdm_state.clear_temp_defense();
        combat_pacing::clear_all_temp_combat_effects();
        self.active_cast_source = ActionSource::Hotkey;
        if let Some(engine) = ctx.audio_engine {
            ctx.audio_scheduler.enter_dormancy(engine);
        } else {
            ctx.audio_scheduler.enter_dormancy(&SilentAudioSink);
        }

        ctx.combat_engine.clear();
        anim_bridge::cancel_auto_face();
        if had_cast {
            anim_bridge::request_cancel_cast_anim();
        }
        anim_bridge::clear_active_job_config();
        logging::log_info(&format!(
            "RedMagePlugin deactivated -> dormancy (cleared_cast_or_queue={had_cast})"
        ));
    }

    fn on_world_exit(&mut self) {
        self.rdm_state.cancel_cast_and_clear_queue();
        self.active_cast_audio_id = None;
        self.pending_combo_hit = None;
        self.pending_utility.clear();
        self.ground_lb = GroundLimitBreak::Idle;
        self.rdm_state.clear_temp_defense();
        combat_pacing::clear_all_temp_combat_effects();
        self.cast_loop_entered = false;
        self.hard_controlled = false;
        self.gauge_motion.reset(&self.last_snapshot);
        anim_bridge::set_cast_slidecast_glide_allowed(false);
        anim_bridge::cancel_mobility();
        anim_bridge::cancel_auto_face();
    }

    fn on_player_roll(&mut self, ctx: &mut JobServices<'_>) {
        self.cancel_ground_lb("roll", ctx);
        self.stop_cast_charge_audio(ctx);
        self.pending_utility.clear();
        anim_bridge::set_cast_slidecast_glide_allowed(false);
        self.cast_loop_entered = false;
    }

    fn tick(&mut self, dt: f32, menu_or_loading: bool, ctx: &mut JobServices<'_>) {
        self.rdm_state.set_caps(RdmUnlockCaps::from_build(ctx.build));
        self.rdm_state.set_limit_break_tier(ctx.limit_break.tier());
        if !menu_or_loading {
            let interruption = ctx.cast_interruption();
            let had_temp_defense = self.rdm_state.surecast_remaining() > 0.0
                || self.rdm_state.magick_barrier_remaining() > 0.0;
            let tick_ev = self.rdm_state.tick(dt, interruption, ctx.target.in_combat);
            let hard_controlled = interruption == Some(CastInterruption::HardControl);
            if !hard_controlled && interruption != Some(CastInterruption::Roll) {
                self.tick_pending_utility(dt, ctx);
            }
            if had_temp_defense {
                self.sync_temp_defense();
            }
            if hard_controlled && !self.hard_controlled {
                ctx.avfx_player.clear_all();
                ctx.combat_engine.clear();
                self.pending_combo_hit = None;
                self.pending_utility.clear();
                if let Some(engine) = ctx.audio_engine {
                    ctx.audio_scheduler.enter_dormancy(engine);
                } else {
                    ctx.audio_scheduler.enter_dormancy(&SilentAudioSink);
                }
                anim_bridge::cancel_auto_face();
                anim_bridge::cancel_mobility();
            }
            self.hard_controlled = hard_controlled;

            // Sync slidecast tail-window glide flag to `anim_bridge` (W08c + W09b).
            anim_bridge::set_cast_slidecast_glide_allowed(self.rdm_state.in_slidecast_window());

            // While casting, drive `702002 (start 1.000s) -> 702003 (loop 0.667s)` seamlessly
            // before `702002` reaches `FireIdleEvent`, and keep smooth auto-facing toward target.
            if let Some(active) = self.rdm_state.active_cast() {
                if interruption.is_none() {
                    if let Some(ground) = self.ground_lb.cast() {
                        ctx.resolve_ground_cast_forward(ground.point);
                    } else {
                        ctx.resolve_cast_forward(self.active_cast_source, true);
                    }
                }
                // LB slots already contain their native start and loop tail for the
                // whole cast. Only the shared spell start needs a state handoff.
                if active.spell.skill != RdmSkill::LimitBreak && should_enter_cast_loop(
                    active.elapsed,
                    active.duration,
                    self.cast_loop_entered,
                    ctx.game.anim_id,
                    ctx.game.anim_time,
                ) {
                    self.cast_loop_entered = true;
                    if anim_bridge::skill_uses_anim_probe(
                        ACTION_RDM_CAST_LOOP,
                        anim_bridge::is_enabled(),
                    ) {
                        match anim_bridge::request_play_for_skill(ACTION_RDM_CAST_LOOP) {
                            Ok((ev_name, ev_id)) => {
                                logging::log_info(&format!(
                                    "RDM CAST_LOOP handoff '{ev_name}' (id={ev_id}) at cast_t={:.3}s live_anim={} live_t={:.3}s",
                                    active.elapsed, ctx.game.anim_id, ctx.game.anim_time
                                ));
                            }
                            Err(e) => {
                                logging::log_warn(&format!("RDM CAST_LOOP handoff failed: {e}"));
                            }
                        }
                    }
                }
            }

            if let Some((spell, reason)) = tick_ev.cast_interrupted {
                if spell.skill == RdmSkill::LimitBreak {
                    self.ground_lb = GroundLimitBreak::Idle;
                }
                ctx.avfx_player.cancel_skill_casts(spell.cast_vfx_cache_id);
                self.stop_cast_charge_audio(ctx);
                self.cast_loop_entered = false;
                anim_bridge::set_cast_slidecast_glide_allowed(false);
                if reason == CastInterruption::Movement || reason == CastInterruption::HardControl {
                    anim_bridge::request_cancel_cast_anim();
                }
                anim_bridge::cancel_auto_face();
                self.last_dispatch_status = format!(
                    "咏唱被打断 ({}, {reason:?}) — MP与连咏保留",
                    spell.name_cn
                );
                logging::log_info(&format!(
                    "RDM CAST_INTERRUPTED {} reason={reason:?} live_anim={} live_t={:.3}s",
                    spell.name_cn, ctx.game.anim_id, ctx.game.anim_time
                ));
            }

            if let Some(exec) = tick_ev.completed_cast {
                ctx.avfx_player.complete_skill_casts(exec.spell.cast_vfx_cache_id);
                self.stop_cast_charge_audio(ctx);
                self.on_spell_executed(self.active_cast_source, exec, ctx);
            }
            if let Some(started) = tick_ev.dequeued_cast_start {
                self.on_spell_cast_started(ActionSource::Hotkey, started, ctx);
            }
            if let Some(exec) = tick_ev.dequeued_execution {
                self.on_spell_executed(ActionSource::Hotkey, exec, ctx);
            }
        } else {
            anim_bridge::set_cast_slidecast_glide_allowed(false);
        }

        self.last_snapshot = self.rdm_state.snapshot(ctx.quick_items.clone());
        if !menu_or_loading {
            self.gauge_motion.update(dt, &self.last_snapshot);
        }
    }

    fn dispatch_hotkey(&mut self, key: HotkeyInput, ctx: &mut JobServices<'_>) -> bool {
        if key.shift || key.ctrl || key.alt {
            return false;
        }
        let kind = match key.vk {
            0xBD => Some(QuickItemKind::CrimsonFlask),
            0xBB => Some(QuickItemKind::CeruleanFlask),
            _ => None,
        };
        if let Some(kind) = kind {
            if let Some(slot) = ctx.quick_items.find_slot_by_kind(kind) {
                let _ = native_items::request_use_quick_slot(slot);
                return true;
            }
        }
        false
    }

    fn ground_target_preview(&self, player_pos: Vec3) -> Option<GroundTargetPreview> {
        self.ground_lb_preview(player_pos)
    }

    fn update_ground_target(&mut self, available: bool, point: Option<Vec3>, ctx: &mut JobServices<'_>) {
        self.update_ground_lb(available, point, ctx);
    }

    fn hotbar_catalog(&self) -> [Option<HotbarAction>; SLOT_COUNT] {
        let mut slots = [None; SLOT_COUNT];
        for (slot, skill) in RdmSkill::HOTBAR {
            slots[slot] = Some(HotbarAction { id: skill.base_action_id(), name: skill.slot_name_cn() });
        }
        slots
    }

    fn handle_hotbar_click(
        &mut self,
        source: ActionSource,
        click: HotbarClick,
        ctx: &mut JobServices<'_>,
    ) {
        match click {
            HotbarClick::SkillSlot { slot_key, .. } => {
                if let Some(skill) = RdmSkill::from_base_action_id(slot_key) {
                    self.dispatch_skill(source, skill, ctx);
                }
            }
            HotbarClick::NativeQuickItemSlot(slot) => {
                let _ = native_items::request_use_quick_slot(slot);
            }
            HotbarClick::NativeQuickItemKind(kind) => {
                if let Some(slot) = ctx.quick_items.find_slot_by_kind(kind) {
                    let _ = native_items::request_use_quick_slot(slot);
                }
            }
        }
    }

    fn apply_combat_outputs(&mut self, combat_out: &CombatStepOutput, ctx: &mut JobServices<'_>) {
        for hit in &combat_out.hit_impacts {
            ctx.audio_scheduler.confirm_cast_target_hit(hit.cast_id);
            if self.pending_combo_hit == Some(hit.cast_id) {
                self.pending_combo_hit = None;
                self.rdm_state.confirm_hit(hit.action_id);
            }
        }
        if ctx.enable_avfx {
            if let Some(store) = ctx.avfx_store {
                for ev in &combat_out.hit_impacts {
                    if matches!(ev.action_id, 203 | 204 | 7862) {
                        continue;
                    }
                    if let Some(skill) = store.get_skill(ev.action_id) {
                        ctx.avfx_player.spawn_hit_impact_vfx(
                            &skill,
                            None,
                            ev.hit_ground_pos,
                            ev.capsule_height,
                            ev.hit_dir,
                            ev.segment_idx,
                            ev.total_segments,
                        );
                    }
                }
            }
        }
    }

    fn render_hud(
        &mut self,
        ui: &Ui,
        ctx: &mut JobRenderContext<'_>,
    ) -> Vec<(ActionSource, HotbarClick)> {
        let Some(tex_id) = self.hud_atlas_tex_id else {
            return Vec::new();
        };
        let Some(ref atlas) = self.hud_atlas else {
            return Vec::new();
        };

        target_bar::render_target_overhead_cursor(
            ui,
            tex_id,
            atlas,
            ctx.target,
            ctx.target_overhead_screen,
            ctx.layout,
            ctx.time_secs,
        );
        let hovered_debuff = target_bar::render_target_bar(
            ui,
            tex_id,
            atlas,
            ctx.target,
            addle_target_debuff(ctx.target.handle).as_slice(),
            ctx.show_target_positional_badge,
            ctx.target_hp_trail_fraction,
            ctx.layout,
            ctx.time_secs,
            ctx.mode,
        );
        if hovered_debuff.is_some() {
            *ctx.any_hud_hovered = true;
        }
        if let Some(ref tcast) = ctx.active_target_cast {
            cast_bar::render_target_cast_bar(ui, tex_id, atlas, tcast, ctx.layout, ctx.time_secs);
        }

        // Authentic `CastBar.uld` player cast bar (cyan magic fill; highlights slidecast tail)
        let snap = &self.last_snapshot;
        let (cast_action_id, cast_title, elapsed, duration, progress, is_casting) =
            if let Some(active) = snap.active_cast {
                let title = if active.in_slidecast_window() {
                    if active.spell.action_id == 7503 {
                        "摇荡 [滑步窗]"
                    } else if active.spell.action_id == 7524 {
                        "震荡 [滑步窗]"
                    } else if active.spell.action_id == 37004 {
                        "激荡 [滑步窗]"
                    } else if active.spell.action_id == 7505 {
                        "赤闪雷 [滑步窗]"
                    } else {
                        "赤暴雷 [滑步窗]"
                    }
                } else {
                    active.spell.name_cn
                };
                (
                    active.spell.action_id,
                    title,
                    active.elapsed,
                    active.duration,
                    active.progress(),
                    true,
                )
            } else {
                (7503, "", 0.0, 1.0, 0.0, false)
            };
        let cast_view = PlayerCastBarView {
            action_id: cast_action_id,
            title: cast_title,
            elapsed,
            duration,
            progress,
            interrupt_flash_remaining: snap.interrupt_flash_remaining,
            interrupt_label: snap.last_interrupt_label,
            is_casting,
            cyan_style: true,
        };
        if cast_bar::render_player_cast_bar(ui, tex_id, atlas, &cast_view, ctx.layout, ctx.time_secs)
        {
            *ctx.any_hud_hovered = true;
        }

        let hovered_buff = self.render_job_gauge(ui, tex_id, atlas, ctx);
        if hovered_buff.is_some() {
            *ctx.any_hud_hovered = true;
        }

        let job_snap = self.build_generic_hud_snapshot(snap, ctx.hotbar_profile);
        let hb_out = hotbar::render_hotbars(
            ui,
            tex_id,
            atlas,
            &job_snap,
            ctx.layout,
            ctx.mode,
            ctx.show_debug,
            ctx.time_secs,
            ctx.hotbar_editor_open,
        );
        *ctx.hotbar_move = hb_out.move_skill;
        if hb_out.any_hud_hovered {
            *ctx.any_hud_hovered = true;
        }
        if hb_out.toggle_mode_clicked {
            *ctx.toggle_mode = true;
        }
        if hb_out.toggle_debug_clicked {
            *ctx.toggle_debug = true;
        }
        let active_hover = hb_out
            .hovered_target
            .or_else(|| hovered_buff.map(hotbar::HoverTarget::Status))
            .or_else(|| hovered_debuff.map(hotbar::HoverTarget::Status));
        if let Some(ref hover_target) = active_hover {
            tooltip::render_hover_tooltip(ui, tex_id, atlas, ctx.layout, hover_target);
        }

        hb_out.clicks
    }

    fn render_debug_panel(
        &mut self,
        ui: &Ui,
        _ctx: &mut JobDebugContext<'_>,
    ) -> Vec<(ActionSource, HotbarClick)> {
        let mut clicks = Vec::new();
        ui.checkbox("简易平衡量谱", &mut self.simple_gauge);
        let snap = &self.last_snapshot;
        let jolt = self.rdm_state.caps().resolve(RdmSkill::Jolt);
        let thnd = self.rdm_state.caps().resolve(RdmSkill::Verthunder);
        let phase_tag = if let Some(c) = snap.active_cast {
            if c.in_slidecast_window() {
                "SlidecastWindow (702003)"
            } else if self.cast_loop_entered {
                "CastLoop (702003)"
            } else {
                "CastStart (702002)"
            }
        } else {
            "Idle"
        };

        let caps = self.rdm_state.caps();
        ui.text_colored(
            [0.98, 0.42, 0.56, 1.0],
            format!(
                "赤魔法师 W09c | Lv.{} ({}/{} 技能, LB{}, 平衡系数 x{:.2}) | MP {}/{} | 白:{:02} 黑:{:02} | 连咏:{:.1}s | 相位:{phase_tag}",
                snap.effective_level,
                caps.unlocked_skill_count(),
                RdmSkill::HOTBAR.len(),
                caps.max_lb_tier,
                caps.kit_balance_mult(),
                snap.mp,
                snap.max_mp,
                snap.white_mana,
                snap.black_mana,
                snap.dualcast_remaining
            ),
        );
        ui.text_disabled(format!(
            "当前解析技能: [1] {} ({}, {:.1}s) | [2] {} ({}, {:.1}s) | 硬读={} 连咏={} 滑步={} 打断={}",
            jolt.name_cn,
            jolt.action_id,
            jolt.cast_secs,
            thnd.name_cn,
            thnd.action_id,
            thnd.cast_secs,
            self.rdm_state.completed_hardcasts,
            self.rdm_state.completed_dualcasts,
            self.rdm_state.completed_slidecasts,
            self.rdm_state.interrupted_casts,
        ));
        ui.text_disabled(format!("最近派发: {}", self.last_dispatch_status));
        match self.ground_lb {
            GroundLimitBreak::Idle => {}
            GroundLimitBreak::Selecting { point, .. } => {
                ui.text(format!("极限技选点: {point:?}"));
            }
            GroundLimitBreak::Casting(ground) => {
                ui.text(format!("极限技 LB{} 已锁定落点: {:?}", ground.tier, ground.point));
            }
        }

        if ui.button(format!("[1] {}", jolt.name_cn)) {
            clicks.push((
                ActionSource::DebugUi,
                HotbarClick::SkillSlot {
                    slot_key: RdmSkill::Jolt.base_action_id(),
                    action_id: jolt.action_id,
                },
            ));
        }
        ui.same_line();
        if ui.button(format!("[2] {}", thnd.name_cn)) {
            clicks.push((
                ActionSource::DebugUi,
                HotbarClick::SkillSlot {
                    slot_key: RdmSkill::Verthunder.base_action_id(),
                    action_id: thnd.action_id,
                },
            ));
        }
        ui.same_line();
        if ui.button("授予连续咏唱") {
            self.rdm_state.grant_dualcast_for_debug();
        }
        ui.same_line();
        if ui.button("重置MP/魔元") {
            self.rdm_state.reset_resources_for_debug();
        }

        clicks
    }

    fn shared_hud_atlas(&self) -> Option<(TextureId, &PackedHudAtlas)> {
        Some((self.hud_atlas_tex_id?, self.hud_atlas.as_ref()?))
    }

    fn assets_loaded(&self) -> bool {
        self.assets_loaded
    }

    fn cache_stats(&self) -> JobCacheStats {
        JobCacheStats {
            assets_loaded: self.assets_loaded,
            hud_uploads: self.hud_uploads,
            avfx_skills_loaded: self.avfx_skills_loaded,
            avfx_textures_decoded: self.avfx_textures_decoded,
            scd_clips_cached: self.scd_clips_cached,
            scd_decodes: self.scd_decodes,
            asset_status: self.asset_status.clone(),
            exd_status: self.exd_status.clone(),
            avfx_status: self.avfx_status.clone(),
            audio_status: self.audio_status.clone(),
        }
    }

    fn telemetry_summary(&self) -> String {
        format!(
            "RDM(lv={} mp={} B={} W={} dc={:.1}s hc={} ic={} sc={} int={} phase={})",
            self.rdm_state.caps().effective_level,
            self.rdm_state.mp(),
            self.rdm_state.black_mana(),
            self.rdm_state.white_mana(),
            self.rdm_state.dualcast_remaining(),
            self.rdm_state.completed_hardcasts,
            self.rdm_state.completed_dualcasts,
            self.rdm_state.completed_slidecasts,
            self.rdm_state.interrupted_casts,
            if self.rdm_state.is_casting() {
                if self.cast_loop_entered {
                    ANIM_ID_RDM_CAST_LOOP
                } else {
                    ANIM_ID_RDM_CAST_START
                }
            } else {
                0
            }
        )
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use er_ffxiv_core::audio::mixer::SkillAudioScheduler;
    use er_ffxiv_core::avfx::sim::AvfxPlayer;
    use er_ffxiv_core::combat::build_stats::PlayerBuildSnapshot;
    use er_ffxiv_core::combat::geometry::CombatHitEngine;
    use er_ffxiv_core::combat::limit_break::LimitBreakGauge;
    use er_ffxiv_core::combat::target::LockedTargetSnapshot;
    use er_ffxiv_core::ffxiv_assets::DEFAULT_FFXIV_ROOT;
    use er_ffxiv_core::game_state::GameSnapshot;
    use er_ffxiv_core::input_mode::ControlMode;
    use er_ffxiv_core::native_items::QuickBarSnapshot;
    use er_ffxiv_core::weapon_detect::{
        WEP_TYPE_GREATSWORD, WEP_TYPE_KATANA, WEP_TYPE_STAFF, WEP_TYPE_THRUSTING_SWORD,
    };
    use glam::Vec3;
    use hudhook::RenderContext;

    use super::*;

    #[test]
    fn corps_dash_launches_immediately_with_anim_and_hits_on_the_approach() {
        use er_ffxiv_core::combat::world_scan::ScannedTarget;
        use er_ffxiv_core::timeline::{ActionTimeline, TIMELINE_FPS};

        // Reference-frame samples read from the packaged a000_702065.hkx, in meters.
        let root = [0.0, 0.425_927, 1.674_682, 3.661_165, 6.25, 9.264_762, 12.5,
            15.735_238, 18.75, 21.338_835, 23.325_317, 24.574_072, 25.0];
        let dt = 1.0 / TIMELINE_FPS;
        let handle = TargetHandleKey { selector_raw: 17, block_id_raw: 0 };
        let action = RdmSkill::CorpsACorps as u32;
        for distance in [10.0, 24.0] {
            let enemy = ScannedTarget {
                handle, pos: Vec3::Z * distance, radius: 0.6, height: 1.8, hp: 100, is_locked: true,
            };
            let mut engine = CombatHitEngine::new();
            let profile = lookup_hit_profile(action).unwrap();
            assert!(engine.register_cast(1, profile, false, false, 1.0, 100.0,
                Vec3::ZERO, Vec3::Z, Some((handle, enemy.center_pos()))));
            engine.bind_locked_melee(1, None);
            let mut timeline = ActionTimeline::new(1, action, 1.4, false);
            let stop = enemy.radius + 1.25;
            let scale = anim_bridge::compute_gyoten_motion_multiplier(distance, stop, 25.0);
            let mut hit_frames = Vec::new();
            for frame in 0..=15 {
                let pos = root[frame.min(12)] * scale;
                if frame == 12 {
                    assert!((distance - pos - stop).abs() < 1e-5);
                }
                let out = engine.evaluate(dt, Vec3::Z * pos, Vec3::Z, &[enemy], |_| Some(&timeline));
                hit_frames.extend(out.damage_requests.iter().map(|request| {
                    assert_eq!(request.target_handle, handle);
                    frame
                }));
                timeline.step(dt);
            }
            assert_eq!(hit_frames.len(), 1, "{distance}m: {hit_frames:?}");
            assert!((1..=12).contains(&hit_frames[0]), "{distance}m: {hit_frames:?}");
        }
    }

    struct CountingRenderContext {
        uploads: u32,
    }

    impl RenderContext for CountingRenderContext {
        fn load_texture(
            &mut self,
            _data: &[u8],
            _width: u32,
            _height: u32,
        ) -> Result<TextureId, hudhook::windows::core::Error> {
            self.uploads += 1;
            Ok(TextureId::new(self.uploads as usize))
        }

        fn replace_texture(
            &mut self,
            _texture_id: TextureId,
            _data: &[u8],
            _width: u32,
            _height: u32,
        ) -> Result<(), hudhook::windows::core::Error> {
            Ok(())
        }
    }

    #[test]
    fn red_mage_matches_only_thrusting_sword_15_and_rejects_staff_57() {
        let rdm = RedMagePlugin::new();
        assert_eq!(rdm.id(), JobId::RedMage);
        assert!(rdm.matches_weapon(WEP_TYPE_THRUSTING_SWORD));
        assert!(!rdm.matches_weapon(WEP_TYPE_STAFF), "Glintstone Staff (57) must stay VanillaFallback");
        assert!(!rdm.matches_weapon(WEP_TYPE_KATANA));
        assert!(!rdm.matches_weapon(WEP_TYPE_GREATSWORD));
        assert_eq!(rdm.job_mp_override(), Some((10_000, 10_000)));
    }

    #[test]
    fn red_mage_lazy_loads_active_cn_sqpack_assets_once() {
        let root = Path::new(DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let mut rdm = RedMagePlugin::new();
        let mut rc = CountingRenderContext { uploads: 0 };
        let mut avfx_store = None;
        let mut avfx_player = AvfxPlayer::new();
        let mut audio_store = None;
        let mut audio_engine = None;

        for _ in 0..5 {
            let mut actx = JobAssetContext {
                ffxiv_root: root,
                render_context: &mut rc,
                avfx_store: &mut avfx_store,
                avfx_player: &mut avfx_player,
                audio_store: &mut audio_store,
                audio_engine: &mut audio_engine,
                audio_master_volume: 0.4,
            };
            rdm.ensure_assets_loaded(&mut actx).expect("load RDM assets");
        }

        let stats = rdm.cache_stats();
        assert!(stats.assets_loaded);
        assert_eq!(stats.hud_uploads, 1, "HUD atlas must upload exactly ONCE");
        assert_eq!(rc.uploads, 1);
        let atlas = rdm.hud_atlas.as_ref().unwrap();
        let addle = atlas.sprite_uv(sprites::STATUS_ADDLE).expect("native Addle icon");
        assert_eq!((addle.width, addle.height), (48, 64));
        for crop in crate::gauge::SHEETS.iter().flat_map(|sheet| sheet.crops) {
            let uv = atlas.sprite_uv(crop.sprite).expect("native Balance Gauge crop");
            assert_eq!((uv.width, uv.height), (crop.w, crop.h));
        }
        let variants = rdm.gauge_art.color_crops();
        assert!(!variants.is_empty(), "native ULD must contribute color keys");
        for crop in &variants {
            let base = atlas.sprite_uv(crop.source).unwrap();
            let uv = atlas.sprite_uv(crop.sprite).expect("keyframed atlas crop");
            assert_eq!((base.width, base.height), (uv.width, uv.height));
        }
        let mut imgui = imgui::Context::create();
        imgui.set_ini_filename(None);
        imgui.io_mut().display_size = [1280.0, 720.0];
        imgui.fonts().build_rgba32_texture();
        let mut snap = rdm.last_snapshot.clone();
        snap.white_mana = 68;
        snap.black_mana = 60;
        snap.mana_stacks = 3;
        let mut motion = crate::gauge::GaugeMotion::default();
        motion.reset(&snap);
        for simple in [false, true] {
            let ui = imgui.frame();
            let gauge = er_ffxiv_core::hud::layout::Rect::new(100.0, 100.0, 200.0, 180.0);
            let quick_bar = er_ffxiv_core::hud::layout::Rect::new(100.0, 320.0, 200.0, 110.0);
            let tex_id = rdm.hud_atlas_tex_id.unwrap();
            crate::gauge::draw(
                ui,
                &ui.get_background_draw_list(),
                atlas,
                tex_id,
                gauge,
                quick_bar,
                1.0,
                &snap,
                &rdm.gauge_art,
                &motion,
                simple,
            );
            assert!(imgui.render().total_idx_count >= 60, "empty rendered gauge (simple={simple})");
        }
        assert_eq!(stats.avfx_skills_loaded, 54);
        assert!(stats.scd_clips_cached >= 6, "Stage-1 RDM cast + release SCD clips must cache");

        // Verify full cast VFX & cast audio for 7503 (cmrd_castx0h + cmrd_sbwep0h + cmat_ligct0c, SetOrb + Rdm_Cast)
        let astore = avfx_store.as_ref().unwrap();
        let swiftcast = astore.get_skill(7561).unwrap();
        assert_eq!(swiftcast.avfx_triggers.len(), 4);
        assert_eq!(
            swiftcast.avfx_triggers.iter().filter(|v| v.trigger.path.ends_with("pc_rol031c2c.avfx")).count(),
            1,
        );
        assert!(!swiftcast.avfx_triggers.iter().any(|v| v.trigger.path.ends_with("pc_rol031c3t.avfx")));
        let jolt_cast_vfx = astore.get_skill(crate::assets::ACTION_RDM_CAST_VFX_JOLT).unwrap();
        assert!(jolt_cast_vfx.avfx_triggers.len() >= 3);
        let scd_store = audio_store.as_ref().unwrap();
        for id in native_media_action_ids() {
            assert!(astore.get_skill(id).is_some(), "missing native AVFX for Action {id}");
            assert!(scd_store.get_skill(id).is_some(), "missing native SCD for Action {id}");
        }
        let jolt_cast_audio = scd_store.get_skill(crate::assets::ACTION_RDM_CAST_VFX_JOLT).unwrap();
        assert!(
            jolt_cast_audio.sound_events.iter().any(|e| e.scd_path.contains("SE_VFX_Wep_Rdm_Cast_c")),
            "Jolt cast audio must include SE_VFX_Wep_Rdm_Cast_c.scd"
        );
        assert!(
            jolt_cast_audio.sound_events.iter().any(|e| e.scd_path.contains("SE_VFX_Abi_Rdm_SetOrb_c")),
            "Jolt cast audio must include SE_VFX_Abi_Rdm_SetOrb_c.scd @ f8"
        );
    }

    #[test]
    fn both_control_presets_resolve_the_same_spell_and_melee_slots() {
        use er_ffxiv_core::keybinds::Preset;

        let rdm = RedMagePlugin::new();
        let catalog = rdm.hotbar_catalog();
        for preset in [Preset::EldenRing, Preset::Ffxiv] {
            let mut profile = KeybindProfile::defaults(&catalog);
            profile.apply_preset(preset);
            for (index, expected) in RdmSkill::HOTBAR {
                let key = profile.keys[index].expect("configured RDM slot has a key");
                let id = profile.action_for_key(key).expect("configured RDM key has an action");
                assert_eq!(RdmSkill::from_base_action_id(id), Some(expected));
            }
        }
    }

    #[test]
    fn red_mage_deactivate_cleans_cast_queue_slidecast_and_addle() {
        let mut rdm = RedMagePlugin::new();
        let game = GameSnapshot::default();
        let attacker = TargetHandleKey { selector_raw: 20, block_id_raw: 1 };
        let other = TargetHandleKey { selector_raw: 21, ..attacker };
        let target = LockedTargetSnapshot { handle: attacker, ..Default::default() };
        let qb = QuickBarSnapshot::default();
        let build = PlayerBuildSnapshot { unlock_all_skills: true, ..Default::default() };
        let mut avfx_player = AvfxPlayer::new();
        let mut audio_scheduler = SkillAudioScheduler::new();
        let mut combat_engine = CombatHitEngine::new();
        let mut limit_break = LimitBreakGauge::new();
        let mut fallback_cid = 10u64;
        let mut flash = false;

        let mut services = JobServices {
            game: &game,
            target: &target,
            quick_items: &qb,
            player_forward: Vec3::Z,
            player_moving: false,
            control_mode: ControlMode::Mmo,
            auto_face_target_enabled: true,
            enable_avfx: false,
            avfx_store: None,
            avfx_player: &mut avfx_player,
            audio_store: None,
            audio_engine: None,
            audio_scheduler: &mut audio_scheduler,
            combat_engine: &mut combat_engine,
            limit_break: &mut limit_break,
            recent_dealt_non_dot_damage: 0,
            build: &build,
            baseline_ar: 160.0,
            fallback_cast_id: &mut fallback_cid,
            flash_requested: &mut flash,
        };

        rdm.on_activate(&mut services);
        let apply_addle = |rdm: &mut RedMagePlugin| {
            rdm.pending_utility.push(PendingUtility {
                cast_id: 1, hit_frame: 3.0, elapsed: 0.0, effect: UtilityEffect::Addle(attacker),
            });
            rdm.tick_pending_utility(0.1, &services);
        };
        apply_addle(&mut rdm);
        let active = addle_target_debuff(attacker);
        assert_eq!(active.as_slice().len(), 1);
        assert_eq!(active.as_slice()[0].sprite, sprites::STATUS_ADDLE);
        assert_eq!(active.as_slice()[0].remaining_secs, 15.0);
        assert!(addle_target_debuff(other).as_slice().is_empty());
        combat_pacing::tick_enemy_debuffs(14.0);
        assert_eq!(addle_target_debuff(attacker).unwrap().remaining_secs, 1.0);
        combat_pacing::tick_enemy_debuffs(1.0);
        assert!(addle_target_debuff(attacker).as_slice().is_empty());
        apply_addle(&mut rdm);
        rdm.handle_hotbar_click(
            ActionSource::Hotkey,
            HotbarClick::SkillSlot {
                slot_key: 7503,
                action_id: 7503,
            },
            &mut services,
        );
        assert!(rdm.state().is_casting());
        rdm.on_deactivate(&mut services);
        assert!(!rdm.state().is_casting());
        assert!(addle_target_debuff(attacker).as_slice().is_empty());
    }

    #[test]
    fn red_mage_lb_first_hotbar_input_waits_for_ground_confirmation() {
        let mut rdm = RedMagePlugin::new();
        let game = GameSnapshot { in_world: true, loading_or_cutscene: false, ..Default::default() };
        let target = LockedTargetSnapshot {
            locked_on: true,
            handle: TargetHandleKey { selector_raw: 7, block_id_raw: 1 },
            center_pos: Vec3::Z * 8.0,
            world_pos: Vec3::Z * 8.0,
            is_alive: true,
            ..Default::default()
        };
        let mut limit_break = LimitBreakGauge::new();
        limit_break.debug_set_tier(3);
        let mut services = JobServices {
            game: &game,
            target: &target,
            quick_items: &QuickBarSnapshot::default(),
            player_forward: Vec3::Z,
            player_moving: false,
            control_mode: ControlMode::Mmo,
            auto_face_target_enabled: true,
            enable_avfx: false,
            avfx_store: None,
            avfx_player: &mut AvfxPlayer::new(),
            audio_store: None,
            audio_engine: None,
            audio_scheduler: &mut SkillAudioScheduler::new(),
            combat_engine: &mut CombatHitEngine::new(),
            limit_break: &mut limit_break,
            recent_dealt_non_dot_damage: 0,
            build: &PlayerBuildSnapshot { unlock_all_skills: true, ..Default::default() },
            baseline_ar: 160.0,
            fallback_cast_id: &mut 0,
            flash_requested: &mut false,
        };
        rdm.handle_hotbar_click(
            ActionSource::Hotkey,
            HotbarClick::SkillSlot { slot_key: 203, action_id: 203 },
            &mut services,
        );
        assert!(!rdm.state().is_casting(), "LB began before confirming a ground point");
        assert_eq!(services.limit_break.tier(), 3);
        assert_eq!(services.limit_break.take_cast_activate_event(), None);
        assert_eq!(rdm.ground_target_preview(game.player_pos).unwrap().radius, 15.0);

        let press_lb = |rdm: &mut RedMagePlugin, services: &mut JobServices<'_>| {
            rdm.handle_hotbar_click(
                ActionSource::MmoHotbar,
                HotbarClick::SkillSlot { slot_key: 203, action_id: 203 },
                services,
            );
        };
        for missed in [Some(Vec3::new(25.01, 0.0, 0.0)), None] {
            rdm.update_ground_target(true, missed, &mut services);
            press_lb(&mut rdm, &mut services);
            assert!(!rdm.state().is_casting());
            assert_eq!(services.limit_break.tier(), 3);
        }
        rdm.update_ground_target(false, Some(Vec3::X * 20.0), &mut services);
        assert!(rdm.ground_target_preview(game.player_pos).is_none(), "menu hides and cancels the aim");
        assert_eq!(services.limit_break.total_consumed_casts(), 0);

        // No enemy is required to enter aim or to confirm. The height of the
        // slope does not shorten the horizontal cast range.
        let no_target = LockedTargetSnapshot::default();
        services.target = &no_target;
        services.limit_break.debug_set_tier(1);
        press_lb(&mut rdm, &mut services);
        assert_eq!(rdm.ground_target_preview(game.player_pos).unwrap().radius, 8.0);
        services.limit_break.debug_set_tier(2);
        let anchor = Vec3::new(25.0, 4.0, 0.0);
        rdm.update_ground_target(true, Some(anchor), &mut services);
        assert_eq!(rdm.ground_target_preview(game.player_pos).unwrap().radius, 10.0);
        assert!(rdm.ground_target_preview(game.player_pos).unwrap().in_range);
        press_lb(&mut rdm, &mut services);
        assert_eq!(rdm.state().active_cast().unwrap().spell.action_id, 204);
        assert_eq!(services.limit_break.take_cast_activate_event(), Some(2));
        assert_eq!(services.limit_break.tier(), 2);
        assert_eq!(services.player_forward, Vec3::X);
        assert!(rdm.ground_target_preview(game.player_pos).is_none());

        // Changing the lock, camera aim, and gauge after confirmation cannot
        // change the selected skill, its facing, or its damage center.
        services.target = &target;
        services.limit_break.debug_set_tier(3);
        rdm.update_ground_target(true, Some(Vec3::Z), &mut services);
        for _ in 0..29 {
            rdm.tick(0.1, false, &mut services);
        }
        assert_eq!(rdm.ground_lb.cast().unwrap().point, anchor);
        assert_eq!(services.limit_break.tier(), 3);
        for _ in 0..3 {
            rdm.tick(0.1, false, &mut services);
        }
        assert_eq!(services.limit_break.total_consumed_casts(), 1);
        assert_eq!(services.limit_break.points(), 0);
        assert_eq!(services.player_forward, Vec3::X);

        let hostile = |id, pos| er_ffxiv_core::combat::world_scan::ScannedTarget {
            handle: TargetHandleKey { selector_raw: id, block_id_raw: 1 },
            pos,
            radius: 0.4,
            height: 1.8,
            hp: 100,
            is_locked: id == target.handle.selector_raw,
        };
        let enemies = [
            hostile(8, anchor),
            hostile(9, anchor + Vec3::X * 9.0),
            hostile(7, target.world_pos),
            hostile(10, anchor + Vec3::Z * 12.0),
        ];
        let mut timeline = er_ffxiv_core::timeline::ActionTimeline::new(*services.fallback_cast_id, 204, 5.0, false)
            .with_bound_anim(702006);
        timeline.sync_external_anim(702006, 74.99 / 30.0);
        let early = services.combat_engine.evaluate(1.0 / 30.0, Vec3::ZERO, Vec3::X, &enemies, |_| Some(&timeline));
        assert!(early.damage_requests.is_empty(), "LB2 damage waits for release frame 75");
        timeline.sync_external_anim(702006, 75.0 / 30.0);
        let out = services.combat_engine.evaluate(1.0 / 30.0, Vec3::ZERO, Vec3::X, &enemies, |_| Some(&timeline));
        assert_eq!(
            out.damage_requests.iter().map(|hit| hit.target_handle).collect::<Vec<_>>(),
            [enemies[0].handle, enemies[1].handle]
        );
        assert!(out.hit_impacts.iter().all(|hit| hit.action_id == 204));
        assert!(services.combat_engine.evaluate(1.0 / 30.0, Vec3::ZERO, Vec3::X, &enemies, |_| Some(&timeline))
            .damage_requests.is_empty());

        services.limit_break.debug_set_tier(3);
        press_lb(&mut rdm, &mut services);
        rdm.update_ground_target(true, Some(anchor), &mut services);
        press_lb(&mut rdm, &mut services);
        assert_eq!(rdm.state().active_cast().unwrap().spell.action_id, 7862);
        rdm.on_player_roll(&mut services);
        assert!(!rdm.state().is_casting());
        assert!(rdm.ground_lb.cast().is_none());
        assert_eq!(services.limit_break.tier(), 3);
        assert_eq!(services.limit_break.total_consumed_casts(), 1);
    }

    #[test]
    fn red_mage_mp_spending_magic_never_triggers_player_self_damage_or_bleed() {
        let mut rdm = RedMagePlugin::new();
        let mut avfx = AvfxPlayer::new();
        let mut audio = SkillAudioScheduler::new();
        let mut combat_engine = CombatHitEngine::new();
        let mut limit_break = LimitBreakGauge::new();
        let build = PlayerBuildSnapshot { unlock_all_skills: true, ..Default::default() };
        let mut fallback_cid = 500u64;
        let mut flash = false;
        let mut game = GameSnapshot::default();
        game.in_world = true;
        game.player_pos = Vec3::ZERO;
        let target = LockedTargetSnapshot {
            locked_on: true,
            handle: TargetHandleKey { selector_raw: 7, block_id_raw: 1 },
            world_pos: Vec3::new(0.0, 0.0, 8.0),
            capsule_height: 1.8,
            is_alive: true,
            ..Default::default()
        };
        let qb = QuickBarSnapshot::default();

        let mut services = JobServices {
            game: &game,
            target: &target,
            quick_items: &qb,
            player_forward: Vec3::Z,
            player_moving: false,
            control_mode: ControlMode::Mmo,
            auto_face_target_enabled: true,
            enable_avfx: false,
            avfx_store: None,
            avfx_player: &mut avfx,
            audio_store: None,
            audio_scheduler: &mut audio,
            audio_engine: None,
            combat_engine: &mut combat_engine,
            limit_break: &mut limit_break,
            recent_dealt_non_dot_damage: 0,
            build: &build,
            baseline_ar: 160.0,
            fallback_cast_id: &mut fallback_cid,
            flash_requested: &mut flash,
        };

        let mp_before = rdm.state().mp();
        // Cast Jolt (MP 200), complete cast -> grants Dualcast, then instant Verthunder (MP 300)
        rdm.handle_hotbar_click(
            ActionSource::Hotkey,
            HotbarClick::SkillSlot { slot_key: 7503, action_id: 7503 },
            &mut services,
        );
        for _ in 0..45 {
            rdm.tick(0.05, false, &mut services);
        }
        rdm.handle_hotbar_click(
            ActionSource::Hotkey,
            HotbarClick::SkillSlot { slot_key: 7505, action_id: 7505 },
            &mut services,
        );
        rdm.tick(0.05, false, &mut services);

        assert!(
            rdm.state().mp() < mp_before,
            "MP-spending RDM magic must deduct pure Rust RedMageState::mp ({} -> {})",
            mp_before,
            rdm.state().mp()
        );
        assert!(
            rdm.pending_utility.is_empty(),
            "MP-spending offensive magic must enqueue zero self-harm/bleed utility effects"
        );
        assert_eq!(
            rdm.job_mp_override(),
            Some((rdm.state().mp(), rdm.state().max_mp())),
            "job_mp_override must remain strictly read-only HUD reporting"
        );
    }
}
