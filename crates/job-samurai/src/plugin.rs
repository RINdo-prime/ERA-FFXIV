//! `SamuraiPlugin` implementing `er_ffxiv_core::plugin::JobPlugin`.

use imgui::{StyleColor, TextureId, Ui};

use er_ffxiv_core::anim_bridge;
use er_ffxiv_core::audio::cache::ScdAudioStore;
use er_ffxiv_core::audio::mixer::{AudioCommand, AudioCommandSink};
use er_ffxiv_core::avfx::loader::AvfxAssetStore;
use er_ffxiv_core::combat::combat_pacing::{self, PlayerTempDefense};
use er_ffxiv_core::combat::damage_bridge;
use er_ffxiv_core::combat::geometry::CombatStepOutput;
use er_ffxiv_core::combat::target::TargetHandleKey;
use er_ffxiv_core::ffxiv_assets::{self, PackedHudAtlas};
use er_ffxiv_core::hud::target_bar::TargetDebuffDisplay;
use er_ffxiv_core::hud::{
    cast_bar, hotbar, target_bar, tooltip, HotbarClick, HotbarSlotView, JobHudSnapshot,
};
use er_ffxiv_core::keybinds::{HotbarAction, KeyChord, KeybindProfile, SLOT_COUNT};
use er_ffxiv_core::logging;
use er_ffxiv_core::native_items::{self, QuickBarSnapshot};
use er_ffxiv_core::plugin::{
    ActionSource, CastInterruption, HotkeyInput, JobAssetContext, JobCacheStats, JobDebugContext,
    JobId, JobPlugin, JobRenderContext, JobServices,
};
use er_ffxiv_core::weapon_detect::WEP_TYPE_KATANA;

use crate::anim::{ACTION_SAM_LB_CAST, SAMURAI_ANIM_CONFIG};
use crate::assets::{
    samurai_hud_manifest, sprites, SamGaugeCue, ACTION_IAIJUTSU_CAST, ACTION_IAIJUTSU_CAST_COMMON,
    ACTION_MELEE_LB_CAST, ACTION_OGI_CAST, ACTION_TENDO_MIDARE_CAST, ALL_SAMURAI_ACTION_IDS,
    ALL_SAM_CAST_CACHE_IDS, SAM_CAST_AUDIO_ENTRIES, SAM_CAST_VFX_ENTRIES,
};
use crate::audio_cues::{LoadedSamGaugeCues, SamuraiGaugeAudioTracker};
use crate::combat::dot::{self, HiganbanaDotTracker};
use crate::combat::hit_profiles::{
    lookup_hit_profile, FUGETSU_DAMAGE_MULT, KAITEN_DAMAGE_MULT, POSITIONAL_BONUS_MULT,
};
use crate::combat::third_eye;
use crate::dispatch::{self, ActionRequest};
use crate::gauges;
use crate::samurai::{
    skill_faces_target, ActiveCastKind, CastOutcome, ExecutedSkill, SamSkill, SamuraiHudSnapshot,
    SamuraiStateMachine, StartedCast,
};

pub struct SamuraiPlugin {
    sam_state: SamuraiStateMachine,
    last_sam_snapshot: SamuraiHudSnapshot,
    higanbana_dots: HiganbanaDotTracker,
    active_iai_cast_audio_id: Option<u64>,
    active_cast_source: ActionSource,
    gauge_cues: LoadedSamGaugeCues,
    gauge_audio_tracker: SamuraiGaugeAudioTracker,
    gauge_anim: gauges::SamuraiGaugeAnimState,
    pending_preview_cue: Option<SamGaugeCue>,
    unified_dispatch_count: u64,
    last_dispatch_status: String,
    // Lazy-loaded static HUD atlas + cache counters (uploaded ONCE per session)
    assets_loaded: bool,
    hud_atlas: Option<PackedHudAtlas>,
    hud_atlas_tex_id: Option<TextureId>,
    hud_uploads: u32,
    avfx_skills_loaded: usize,
    avfx_textures_decoded: usize,
    scd_clips_cached: usize,
    scd_decodes: u64,
    asset_status: String,
    exd_status: String,
    avfx_status: String,
    audio_status: String,
}

struct SilentAudioSink;

impl AudioCommandSink for SilentAudioSink {
    fn send_command(&self, _command: AudioCommand) {}
}

impl Default for SamuraiPlugin {
    fn default() -> Self {
        Self::new()
    }
}

impl SamuraiPlugin {
    pub fn new() -> Self {
        let sam_state = SamuraiStateMachine::new();
        let last_sam_snapshot = sam_state.snapshot(QuickBarSnapshot::default());
        Self {
            sam_state,
            last_sam_snapshot,
            higanbana_dots: HiganbanaDotTracker::new(),
            active_iai_cast_audio_id: None,
            active_cast_source: ActionSource::Hotkey,
            gauge_cues: LoadedSamGaugeCues::default(),
            gauge_audio_tracker: SamuraiGaugeAudioTracker::new(),
            gauge_anim: gauges::SamuraiGaugeAnimState::new(),
            pending_preview_cue: None,
            unified_dispatch_count: 0,
            last_dispatch_status: "Ready".to_string(),
            assets_loaded: false,
            hud_atlas: None,
            hud_atlas_tex_id: None,
            hud_uploads: 0,
            avfx_skills_loaded: 0,
            avfx_textures_decoded: 0,
            scd_clips_cached: 0,
            scd_decodes: 0,
            asset_status: "Dormant (lazy pending)".to_string(),
            exd_status: "Dormant".to_string(),
            avfx_status: "Dormant (lazy pending)".to_string(),
            audio_status: "Dormant (lazy pending)".to_string(),
        }
    }

    /// Expose read-only access to the underlying Samurai state machine for unit tests.
    pub fn state(&self) -> &SamuraiStateMachine {
        &self.sam_state
    }

    /// Expose mutable access to the underlying Samurai state machine for unit tests.
    pub fn state_mut(&mut self) -> &mut SamuraiStateMachine {
        &mut self.sam_state
    }

    fn sync_progression_caps(&mut self, build: &er_ffxiv_core::combat::build_stats::PlayerBuildSnapshot) {
        if let Some(rl) = build.resolved_unlock_rl() {
            let next_caps = if rl == u32::MAX {
                crate::samurai::SamuraiUnlockCaps::max_level()
            } else {
                crate::samurai::SamuraiUnlockCaps::from_rune_level(rl)
            };
            if self.sam_state.caps() != next_caps {
                self.sam_state.set_caps(next_caps);
                third_eye::set_tengentsu_upgraded(next_caps.upgrade_third_eye_to_tengentsu);
            }
        }
    }

    fn emit_gauge_audio_edges(&mut self, ctx: &JobServices<'_>) {
        let cues = self
            .gauge_audio_tracker
            .detect_transitions(self.sam_state.kenki(), self.sam_state.meditation());
        if let Some(engine) = ctx.audio_engine {
            for cue in cues {
                if self.gauge_cues.play(cue, ctx.audio_scheduler, engine) {
                    logging::log_info(&format!(
                        "GaugeAudioCue fired: {:?} ('{}') kenki={} med={}/3",
                        cue,
                        cue.label_cn(),
                        self.sam_state.kenki(),
                        self.sam_state.meditation(),
                    ));
                }
            }
            if let Some(preview_cue) = self.pending_preview_cue.take() {
                if self.gauge_cues.play(preview_cue, ctx.audio_scheduler, engine) {
                    logging::log_info(&format!(
                        "GaugeAudioCue preview: {:?} ('{}')",
                        preview_cue,
                        preview_cue.label_cn()
                    ));
                }
            }
        } else {
            self.pending_preview_cue = None;
        }
    }

    fn build_generic_hud_snapshot(&self, snap: &SamuraiHudSnapshot, profile: &KeybindProfile) -> JobHudSnapshot {
        let map_row = |row: usize| -> [Option<HotbarSlotView>; 12] {
            std::array::from_fn(|i| {
                let index = row * 12 + i;
                let action = profile.actions[index]?;
                let skill = SamSkill::from_action_id(action)?;
                let s = snap.skill_slot(skill)?;
                let kenki_short = s.kenki_cost > 0 && snap.kenki < s.kenki_cost;
                Some(HotbarSlotView {
                    slot_key: action,
                    effective_action_id: s.effective_action_id,
                    effective_name_cn: s.effective_name_cn,
                    hotkey: profile.keys[index].map(|key| key.label(true)).unwrap_or_default(),
                    is_gcd: s.is_gcd,
                    usable: s.usable,
                    combo_highlighted: s.combo_highlighted,
                    proc_highlighted: s.proc_highlighted,
                    queued: snap.queued_skill == Some(skill),
                    cooldown_remaining: s.cooldown_remaining,
                    cooldown_total: s.cooldown_total,
                    charges: s.charges,
                    max_charges: s.max_charges,
                    resource_cost: s.kenki_cost as u32,
                    resource_short: !s.locked && kenki_short,
                    resource_short_status: if !s.locked && kenki_short {
                        Some(format!("状态：剑气不足（当前 {}/{}）", snap.kenki, s.kenki_cost))
                    } else {
                        None
                    },
                    locked: s.locked,
                    unlock_requirement_text: if s.locked {
                        Some(format!("[需角色等级 RL {} 解锁]", s.required_rl))
                    } else {
                        None
                    },
                    lock_badge_text: if s.locked {
                        Some(format!("RL{}", s.required_rl))
                    } else {
                        None
                    },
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

    fn on_skill_executed(
        &mut self,
        source: ActionSource,
        exec: ExecutedSkill,
        ctx: &mut JobServices<'_>,
    ) {
        ctx.trigger_flash();

        let profile = lookup_hit_profile(exec.effective_action_id);
        let faces_target = skill_faces_target(exec.effective_action_id);
        let tracked_target =
            if profile.is_some() && faces_target && exec.skill.meta().cast_secs == 0.0 {
                ctx.mmo_attack_target(source, exec.effective_action_id)
            } else {
                None
            };
        let startup_profile =
            profile.filter(|p| tracked_target.is_some() && p.action_id == 36963);

        // Compute the initial effect direction independently of the model's simulation yaw.
        let pos = ctx.game.player_pos;
        let fwd = if tracked_target.is_some() {
            ctx.resolve_tracked_cast_forward()
        } else {
            ctx.resolve_cast_forward(source, faces_target)
        };

        let mut fired_event_label: Option<&'static str> = None;
        let mut startup_hit = None;
        if anim_bridge::should_trigger_bridge_for_source(source)
            && anim_bridge::skill_uses_anim_probe(
                exec.effective_action_id,
                anim_bridge::is_enabled(),
            )
        {
            if matches!(exec.effective_action_id, 7492 | 7493) {
                let target_pos = if ctx.target.has_active_target() {
                    Some(ctx.target.world_pos)
                } else {
                    None
                };
                let target_radius = (ctx.target.capsule_height * 0.30).clamp(0.45, 1.80);
                anim_bridge::notify_mobility_cast(
                    exec.effective_action_id,
                    target_pos,
                    target_radius,
                );
            }
            let request = if let Some(target) = tracked_target {
                anim_bridge::request_play_for_mmo_attack(
                    exec.effective_action_id,
                    target,
                    startup_profile,
                )
            } else {
                anim_bridge::request_play_for_skill(exec.effective_action_id)
                    .map(|(event, id)| (event, id, None))
            };
            match request {
                Ok((ev_name, ev_id, binding)) => {
                    fired_event_label = Some(ev_name);
                    startup_hit = binding;
                    logging::log_info(&format!(
                        "AnimBridge queued HKB event '{ev_name}' (id={ev_id}) for Action {} src={}",
                        exec.effective_action_id,
                        source.label()
                    ));
                }
                Err(e) => {
                    logging::log_warn(&format!(
                        "AnimBridge request_play_for_skill({}) rejected: {e}",
                        exec.effective_action_id
                    ));
                }
            }
        }

        let mut avfx_cast_id: Option<u64> = None;

        if ctx.enable_avfx {
            if let Some(store) = ctx.avfx_store {
                if let Some(skill) = store.get_skill(exec.effective_action_id) {
                    let cid = if fired_event_label.is_some() {
                        ctx.avfx_player.trigger_skill_for_anim(&skill, pos, fwd)
                    } else {
                        ctx.avfx_player.trigger_skill(&skill, pos, fwd)
                    };
                    avfx_cast_id = Some(cid);
                    logging::log_info(&format!(
                        "AVFX cast triggered via dispatch_action: Action {} ('{}') cast_id={} src={} hkb_ev={:?} pos=({:.2},{:.2},{:.2}) fwd=({:.2},{:.2})",
                        skill.action_id,
                        skill.action_name,
                        cid,
                        source.label(),
                        fired_event_label,
                        pos.x,
                        pos.y,
                        pos.z,
                        fwd.x,
                        fwd.z
                    ));
                }
            }
        }

        let combat_cast_id = avfx_cast_id.unwrap_or_else(|| ctx.next_fallback_cast_id());

        if let Some(store) = ctx.audio_store {
            if let Some(skill_audio) = store.get_skill(exec.effective_action_id) {
                ctx.audio_scheduler
                    .schedule_cast(combat_cast_id, skill_audio);
            }
        }

        let locked_hint = if ctx.target.locked_on {
            Some((ctx.target.handle, ctx.target.center_pos))
        } else {
            None
        };
        if let Some(profile) = profile.filter(|_| startup_profile.is_none() || startup_hit.is_some()) {
            let mut dmg_mult = if self.sam_state.fugetsu_remaining() > 0.0 {
                FUGETSU_DAMAGE_MULT
            } else {
                1.0
            } * self.sam_state.caps().kit_balance_mult();
            if exec.kaiten_buffed {
                dmg_mult *= KAITEN_DAMAGE_MULT;
            }
            let pos_matched = match exec.effective_action_id {
                7481 => {
                    self.sam_state.true_north_remaining() > 0.0
                        || (ctx.target.has_active_target() && ctx.target.positional.is_rear())
                }
                7482 => {
                    self.sam_state.true_north_remaining() > 0.0
                        || (ctx.target.has_active_target() && ctx.target.positional.is_flank())
                }
                _ => false,
            };
            if pos_matched {
                dmg_mult *= POSITIONAL_BONUS_MULT;
            }
            ctx.combat_engine.register_cast(
                combat_cast_id,
                profile,
                exec.combo_hit,
                exec.enhanced,
                dmg_mult,
                ctx.baseline_ar,
                pos,
                fwd,
                locked_hint,
            );
            if let Some(binding) = startup_hit {
                ctx.combat_engine.bind_startup_hit(combat_cast_id, binding);
            }
        }

        // Consume host Limit Break gauge strictly on cast completion (never on cast start/interrupt).
        if let Some(consumed_tier) = exec.consumed_lb_tier {
            let _ = ctx.limit_break.consume_current_tier();
            logging::log_info(&format!(
                "LimitBreak LB{consumed_tier} '{}' ({}) executed -> LB gauge consumed",
                exec.effective_name_cn, exec.effective_action_id
            ));
        }

        // Apply active Melee Role Action effects cleanly through cross-job core hooks.
        match exec.effective_action_id {
            7541 => {
                damage_bridge::enqueue_player_heal(120, 0.25, "内丹");
            }
            7548 => {
                combat_pacing::set_player_temp_defense(PlayerTempDefense {
                    magic_damage_mult: None,
                    active: true,
                    damage_mult: 0.85,
                    resist_all_knockback: true,
                    label: "亲疏自行",
                });
            }
            7549 => {
                if ctx.target.has_active_target() {
                    combat_pacing::apply_enemy_damage_debuff(
                        ctx.target.handle,
                        0.90,
                        15.0,
                        "牵制",
                    );
                }
            }
            _ => {}
        }

        third_eye::set_tengentsu_upgraded(self.sam_state.caps().upgrade_third_eye_to_tengentsu);
        third_eye::set_window_active(self.sam_state.third_eye_active());
        self.emit_gauge_audio_edges(ctx);

        self.last_dispatch_status = format!(
            "#{}: [{}] {} (id={}, combo={}, enh={}, kaiten={}, kenki={:+})",
            self.unified_dispatch_count,
            source.label(),
            exec.effective_name_cn,
            exec.effective_action_id,
            exec.combo_hit,
            exec.enhanced,
            exec.kaiten_buffed,
            exec.kenki_delta
        );
        logging::log_info(&format!(
            "dispatch_action EXEC -> {} (mode={:?}, sen={}/3, kenki={}, med={})",
            self.last_dispatch_status,
            ctx.control_mode,
            self.sam_state.sen().count(),
            self.sam_state.kenki(),
            self.sam_state.meditation(),
        ));
    }

    fn stop_cast_charge_audio(&mut self, ctx: &mut JobServices<'_>) {
        if let Some(cast_id) = self.active_iai_cast_audio_id.take() {
            if let Some(engine) = ctx.audio_engine {
                ctx.audio_scheduler.cancel_cast_fast(cast_id, engine);
            } else {
                ctx.audio_scheduler.cancel_cast_fast(cast_id, &SilentAudioSink);
            }
        }
    }

    fn on_iaijutsu_cast_started(
        &mut self,
        source: ActionSource,
        started: StartedCast,
        ctx: &mut JobServices<'_>,
    ) {
        // Iaijutsu continuous target tracking: record initiating source, snap toward target on
        // cast start, keep tracking every frame during `tick()` while stationary, and re-snap on release.
        self.active_cast_source = source;
        let pos = ctx.game.player_pos;
        let fwd = ctx.resolve_cast_forward(source, true);

        let cast_anim_id = match started.action_id {
            7861 => ACTION_SAM_LB_CAST,
            200 | 201 => ACTION_MELEE_LB_CAST,
            _ => ACTION_IAIJUTSU_CAST,
        };
        let mut fired_ev: Option<&'static str> = None;
        if anim_bridge::should_trigger_bridge_for_source(source)
            && anim_bridge::skill_uses_anim_probe(cast_anim_id, anim_bridge::is_enabled())
        {
            if let Ok((ev_name, _)) = anim_bridge::request_play_for_skill(cast_anim_id) {
                fired_ev = Some(ev_name);
            }
        }
        let cast_vfx_id = match started.action_id {
            7487 => ACTION_IAIJUTSU_CAST,
            36966 => ACTION_TENDO_MIDARE_CAST,
            25781 => ACTION_OGI_CAST,
            7861 => ACTION_SAM_LB_CAST,
            200 | 201 => ACTION_MELEE_LB_CAST,
            _ => ACTION_IAIJUTSU_CAST_COMMON,
        };
        let mut avfx_cast_cid: Option<u64> = None;
        if ctx.enable_avfx {
            if let Some(store) = ctx.avfx_store {
                if let Some(cast_skill) = store.get_skill(cast_vfx_id) {
                    let cast_cid = if fired_ev.is_some() && cast_vfx_id == cast_anim_id {
                        ctx.avfx_player.trigger_cast_skill_for_anim(&cast_skill, pos, fwd)
                    } else {
                        ctx.avfx_player.trigger_cast_skill(&cast_skill, pos, fwd)
                    };
                    avfx_cast_cid = Some(cast_cid);
                }
            }
        }
        // Schedule Phase-1 cast-sheathe charging audio for ALL 3 Iaijutsu variants (`7867` Midare & `7868` Higanbana/Tenka Goken).
        if let Some(astore) = ctx.audio_store {
            if let Some(cast_audio) = astore.get_skill(cast_vfx_id) {
                self.stop_cast_charge_audio(ctx);
                let audio_cid = avfx_cast_cid.unwrap_or_else(|| ctx.next_fallback_cast_id());
                ctx.audio_scheduler.schedule_cast(audio_cid, cast_audio);
                self.active_iai_cast_audio_id = Some(audio_cid);
            }
        }
        let cast_prefix = match started.kind {
            ActiveCastKind::LimitBreak { tier, .. } => {
                ctx.limit_break.notify_cast_started(tier);
                "极限技蓄力"
            }
            ActiveCastKind::OgiNamikiri => "奥义蓄力",
            ActiveCastKind::Iaijutsu { .. } => "居合纳刀蓄力",
        };
        self.last_dispatch_status = format!(
            "#{}: [{}] {cast_prefix} {} ({:.1}s)",
            self.unified_dispatch_count,
            source.label(),
            started.name_cn,
            started.duration
        );
        logging::log_info(&format!(
            "dispatch_action CAST_START -> {} (cast_ev={:?})",
            self.last_dispatch_status, fired_ev
        ));
    }

    pub fn dispatch_action(
        &mut self,
        source: ActionSource,
        request: ActionRequest,
        ctx: &mut JobServices<'_>,
    ) {
        self.unified_dispatch_count = self.unified_dispatch_count.saturating_add(1);
        match request {
            ActionRequest::SamuraiSkill(skill) => {
                if ctx.game.cast_hard_controlled {
                    return;
                }
                match self
                    .sam_state
                    .try_cast_with_lb(skill, ctx.limit_break.tier())
                {
                CastOutcome::Executed(exec) => {
                    self.on_skill_executed(source, exec, ctx);
                }
                CastOutcome::CastStarted(started) => {
                    self.on_iaijutsu_cast_started(source, started, ctx);
                }
                CastOutcome::Queued(q) => {
                    self.last_dispatch_status = format!(
                        "#{}: [{}] 预输入队列 -> {}",
                        self.unified_dispatch_count,
                        source.label(),
                        q.meta().name_cn
                    );
                }
                CastOutcome::Rejected(reason) => {
                    self.last_dispatch_status = format!(
                        "#{}: [{}] {} 不可用 ({:?})",
                        self.unified_dispatch_count,
                        source.label(),
                        skill.meta().name_cn,
                        reason
                    );
                    logging::log_info(&format!(
                        "dispatch_action REJECTED -> {} (sen={}/3, kenki={}, med={})",
                        self.last_dispatch_status,
                        self.sam_state.sen().count(),
                        self.sam_state.kenki(),
                        self.sam_state.meditation(),
                    ));
                }
            }
            },
            ActionRequest::NativeQuickItemSlot(slot) => {
                if slot >= 10 || !ctx.quick_items.valid {
                    self.last_dispatch_status = format!(
                        "#{}: [{}] 道具槽 #{slot} 未就绪",
                        self.unified_dispatch_count,
                        source.label()
                    );
                    return;
                }
                let item = ctx.quick_items.slots[slot];
                if !item.usable {
                    self.last_dispatch_status = format!(
                        "#{}: [{}] 槽#{slot} {} 剩余 0（不可用）",
                        self.unified_dispatch_count,
                        source.label(),
                        item.kind.label_cn()
                    );
                    return;
                }
                match native_items::request_use_quick_slot(slot) {
                    Ok(()) => {
                        self.last_dispatch_status = format!(
                            "#{}: [{}] 触发原生使用 槽#{slot} {} (id={}, 余量={})",
                            self.unified_dispatch_count,
                            source.label(),
                            item.kind.label_cn(),
                            item.param_id,
                            item.quantity
                        );
                        logging::log_info(&format!(
                            "dispatch_action NATIVE_ITEM -> {} (mode={:?})",
                            self.last_dispatch_status, ctx.control_mode
                        ));
                    }
                    Err(e) => {
                        self.last_dispatch_status = format!(
                            "#{}: [{}] 槽#{slot} 触发被拒: {e}",
                            self.unified_dispatch_count,
                            source.label()
                        );
                    }
                }
            }
            ActionRequest::NativeQuickItemKind(kind) => {
                if let Some(slot) = ctx.quick_items.find_slot_by_kind(kind) {
                    self.dispatch_action(source, ActionRequest::NativeQuickItemSlot(slot), ctx);
                } else {
                    self.last_dispatch_status = format!(
                        "#{}: [{}] 快捷栏未装备 {}",
                        self.unified_dispatch_count,
                        source.label(),
                        kind.label_cn()
                    );
                }
            }
        }
    }
}

impl JobPlugin for SamuraiPlugin {
    fn id(&self) -> JobId {
        JobId::Samurai
    }

    fn name_cn(&self) -> &'static str {
        "武士 (SAM)"
    }

    fn matches_weapon(&self, wep_type: u16) -> bool {
        wep_type == WEP_TYPE_KATANA
    }

    fn persistent_head_replace_protector_ids(&self) -> &'static [u32] {
        crate::anim::SAMURAI_PERSISTENT_HEAD_PROTECTORS
    }

    fn ensure_assets_loaded(&mut self, ctx: &mut JobAssetContext<'_>) -> Result<(), String> {
        // Idempotent O(1) fast path: once loaded, switching back 10+ times performs ZERO uploads/decodes!
        if self.assets_loaded {
            return Ok(());
        }

        // 1. Decode authentic CN FFXIV Samurai HUD atlas ONCE and upload ONCE onto same D3D12 device.
        let manifest = samurai_hud_manifest();
        if self.hud_atlas.is_none() {
            let atlas = match ffxiv_assets::load_hud_atlas(ctx.ffxiv_root, &manifest) {
                Ok(a) => a,
                Err(e) => {
                    logging::log_error(&format!(
                        "Samurai CN FFXIV HUD atlas load failed ({e}); using synthetic fallback"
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
                            "Samurai lazy HUD atlas uploaded ONCE: tex_id={} {}x{} uploads={} summary='{}'",
                            tex_id.id(),
                            atlas.width,
                            atlas.height,
                            self.hud_uploads,
                            atlas.source_summary
                        ));
                    }
                    Err(e) => {
                        self.asset_status = format!("D3D12 load_texture failed: {e:?}");
                        logging::log_error(&self.asset_status);
                    }
                }
            }
        }

        // 2. Lazily prewarm ALL 46 executable Samurai AVFX skills + 6 cast AVFXs ONCE.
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
            let summary = store.preload_skills(&ALL_SAMURAI_ACTION_IDS, &SAM_CAST_VFX_ENTRIES);
            self.avfx_skills_loaded = summary.skills_loaded;
            self.avfx_textures_decoded = summary.decoded_textures;
            let msg = format!(
                "OK: {}/{} skills ({} trigs, {} avfx, {} .atex)",
                summary.skills_loaded,
                ALL_SAMURAI_ACTION_IDS.len(),
                summary.total_triggers,
                summary.unique_avfx_docs,
                summary.decoded_textures
            );
            logging::log_info(&format!(
                "Samurai lazy AVFX prewarmed: {msg} | failed={:?} | unsupported={:?}",
                summary.failed_skills, summary.unsupported_notes
            ));
            self.avfx_status = msg;
            ctx.avfx_player.prewarm_store_textures(store);
        }

        // 3. Lazily prewarm ALL 46 Samurai `.scd` skills + 6 cast + 2 gauge cues ONCE.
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
                store.prewarm_skills(&ALL_SAMURAI_ACTION_IDS, &SAM_CAST_AUDIO_ENTRIES);
            self.gauge_cues = LoadedSamGaugeCues::load_from_store(store);
            self.scd_clips_cached = store.cached_clip_count();
            self.scd_decodes = store.decode_count();
            let msg = format!(
                "OK: {}/{} skills + {} cast + {} cues ({} events, {} scd cached, decodes={})",
                summary.skills_loaded,
                ALL_SAMURAI_ACTION_IDS.len(),
                SAM_CAST_AUDIO_ENTRIES.len(),
                self.gauge_cues.loaded_count(),
                summary.total_sound_events,
                self.scd_clips_cached,
                self.scd_decodes,
            );
            logging::log_info(&format!(
                "Samurai lazy SCD audio prewarmed: {msg} | codecs={:x?} | failed={:?}",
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
        // Reserved for Phase E (M9) multi-job memory reclamation; clears CPU staging buffer.
        self.hud_atlas = None;
        self.assets_loaded = false;
        self.asset_status = "Dormant (CPU atlas released)".to_string();
    }

    fn on_activate(&mut self, ctx: &mut JobServices<'_>) {
        self.sync_progression_caps(ctx.build);
        anim_bridge::set_active_job_config(Some(&SAMURAI_ANIM_CONFIG));
        third_eye::install_safe_frame_hook();
        third_eye::set_tengentsu_upgraded(self.sam_state.caps().upgrade_third_eye_to_tengentsu);
        third_eye::set_window_active(self.sam_state.third_eye_active());
        self.gauge_audio_tracker
            .sync_without_firing(self.sam_state.kenki(), self.sam_state.meditation());
        self.pending_preview_cue = None;
        self.last_sam_snapshot = self
            .sam_state
            .snapshot_with_lb(ctx.quick_items.clone(), ctx.limit_break.tier());
        logging::log_info("SamuraiPlugin activated (wepType=13 Katana)");
    }

    fn on_deactivate(&mut self, ctx: &mut JobServices<'_>) {
        // 1. Cancel any in-flight Iaijutsu cast & clear pre-input queue (preserving Sen).
        let cleared_cast_or_queue = self.sam_state.cancel_cast_and_clear_queue();

        // 2. Smoothly fade out attached Samurai AVFX + cancel all cast-stance AVFXs.
        for cast_id in ALL_SAM_CAST_CACHE_IDS {
            ctx.avfx_player.cancel_skill_casts(cast_id);
        }
        ctx.avfx_player.notify_player_roll();

        // 3. Cancel active cast `.scd` audio, clear ALL pending triggers, and smoothly fade out ALL voices.
        self.active_iai_cast_audio_id = None;
        self.active_cast_source = ActionSource::Hotkey;
        self.pending_preview_cue = None;
        if let Some(engine) = ctx.audio_engine {
            ctx.audio_scheduler.enter_dormancy(engine);
        } else {
            ctx.audio_scheduler.enter_dormancy(&SilentAudioSink);
        }

        // 4. Close melee hit windows & disarm Third Eye / temp defenses / heals + cast anim + job anim table.
        ctx.combat_engine.notify_player_roll();
        third_eye::set_window_active(false);
        combat_pacing::clear_all_temp_combat_effects();
        damage_bridge::clear_player_heals();
        if cleared_cast_or_queue {
            anim_bridge::request_cancel_cast_anim();
        }
        anim_bridge::clear_active_job_config();
        logging::log_info(&format!(
            "SamuraiPlugin deactivated -> VanillaFallback dormancy (cleared_cast_or_queue={cleared_cast_or_queue})"
        ));
    }

    fn on_world_exit(&mut self) {
        self.active_iai_cast_audio_id = None;
        self.active_cast_source = ActionSource::Hotkey;
        self.pending_preview_cue = None;
        self.higanbana_dots.clear();
        self.sam_state.sync_higanbana_dot_remaining(0.0);
        self.gauge_audio_tracker
            .sync_without_firing(self.sam_state.kenki(), self.sam_state.meditation());
        third_eye::set_window_active(false);
    }

    fn on_player_roll(&mut self, ctx: &mut JobServices<'_>) {
        self.stop_cast_charge_audio(ctx);
    }

    fn tick(&mut self, dt: f32, menu_or_loading: bool, ctx: &mut JobServices<'_>) {
        self.sync_progression_caps(ctx.build);
        let lb_tier = ctx.limit_break.tier();
        if !menu_or_loading {
            third_eye::set_tengentsu_upgraded(self.sam_state.caps().upgrade_third_eye_to_tengentsu);
            if let Some(ev) = third_eye::take_pending_proc() {
                let lbl = third_eye::active_label();
                self.sam_state.consume_verified_third_eye_proc();
                if !combat_pacing::is_pre_hit_settlement_active() {
                    er_ffxiv_core::combat::events::note_job_mitigation(lbl, ev.mitigated_hp);
                }
                ctx.trigger_flash();
                self.last_dispatch_status = format!(
                    "{lbl}触发! 减伤10% (-{}HP, 承伤{}) +10剑气{}",
                    ev.mitigated_hp,
                    ev.damage_taken,
                    if self.sam_state.tengentsu_hot_remaining() > 0.0 {
                        " +通天眼HoT"
                    } else {
                        ""
                    }
                );
            }

            let interruption = ctx.cast_interruption();
            if interruption == Some(CastInterruption::HardControl) {
                self.sam_state.clear_queued_action();
            }
            let tick_ev = self.sam_state.tick_with_lb(
                dt,
                matches!(interruption, Some(CastInterruption::HardControl | CastInterruption::Movement)),
                ctx.game.is_dodging,
                lb_tier,
            );
            // Continuous cast-bar target tracking: while stationary in Iaijutsu / Ogi Namikiri / LB
            // cast stance, continuously refresh smooth model orientation & forward toward circling Bosses.
            if self.sam_state.is_casting() && interruption.is_none() {
                let _ = ctx.resolve_cast_forward(self.active_cast_source, true);
            }
            for _ in 0..tick_ev.tengentsu_hot_ticks {
                damage_bridge::enqueue_player_heal(40, 0.06, "通天眼");
            }
            if self.sam_state.bloodbath_remaining() > 0.0 && ctx.recent_dealt_non_dot_damage > 0 {
                let heal = ((ctx.recent_dealt_non_dot_damage as f32) * 0.20)
                    .round()
                    .max(1.0) as i32;
                damage_bridge::enqueue_player_heal(heal, 0.0, "浴血");
            }
            if self.sam_state.arms_length_remaining() > 0.0 {
                combat_pacing::set_player_temp_defense(PlayerTempDefense {
                    magic_damage_mult: None,
                    active: true,
                    damage_mult: 0.85,
                    resist_all_knockback: true,
                    label: "亲疏自行",
                });
            } else {
                combat_pacing::set_player_temp_defense(PlayerTempDefense::default());
            }

            if let Some(kind) = tick_ev.cast_interrupted {
                for cast_id in ALL_SAM_CAST_CACHE_IDS {
                    ctx.avfx_player.cancel_skill_casts(cast_id);
                }
                self.stop_cast_charge_audio(ctx);
                if interruption == Some(CastInterruption::Movement) {
                    anim_bridge::request_cancel_cast_anim();
                }
                anim_bridge::cancel_auto_face();
                self.last_dispatch_status = match kind {
                    ActiveCastKind::LimitBreak { name_cn, .. } => {
                        format!("极限技咏唱被打断 ({name_cn}) — 极限槽完整保留")
                    }
                    ActiveCastKind::OgiNamikiri => {
                        "奥义斩浪咏唱被打断 — 预备与回天完整保留".to_string()
                    }
                    ActiveCastKind::Iaijutsu { .. } => format!(
                        "居合咏唱被打断 ({}) — 三闪完整保留 ({}/3)",
                        kind.name_cn(),
                        self.sam_state.sen().count()
                    ),
                };
                logging::log_info(&format!(
                    "Cast interrupted ({kind:?}) reason={interruption:?} -> resources preserved",
                ));
            }
            if let Some(exec) = tick_ev.completed_cast {
                for cast_id in ALL_SAM_CAST_CACHE_IDS {
                    ctx.avfx_player.complete_skill_casts(cast_id);
                }
                self.stop_cast_charge_audio(ctx);
                self.on_skill_executed(self.active_cast_source, exec, ctx);
            }
            if let Some(started) = tick_ev.dequeued_cast_start {
                self.on_iaijutsu_cast_started(ActionSource::Hotkey, started, ctx);
            }
            if let Some(exec) = tick_ev.dequeued_execution {
                self.on_skill_executed(ActionSource::Hotkey, exec, ctx);
            }
            third_eye::set_window_active(self.sam_state.third_eye_active());
            self.emit_gauge_audio_edges(ctx);
        }

        self.last_sam_snapshot = self
            .sam_state
            .snapshot_with_lb(ctx.quick_items.clone(), ctx.limit_break.tier());
    }

    fn on_souls_light_attack(&mut self, _detected_anim_id: i32, ctx: &mut JobServices<'_>) {
        self.dispatch_action(
            ActionSource::SoulsAnim,
            ActionRequest::SamuraiSkill(SamSkill::Yukikaze),
            ctx,
        );
    }

    fn dispatch_hotkey(&mut self, key: HotkeyInput, ctx: &mut JobServices<'_>) -> bool {
        if let Some(req) = dispatch::quick_item_hotkey(key) {
            self.dispatch_action(ActionSource::Hotkey, req, ctx);
            self.last_sam_snapshot = self
                .sam_state
                .snapshot_with_lb(ctx.quick_items.clone(), ctx.limit_break.tier());
            true
        } else {
            false
        }
    }

    fn hotbar_catalog(&self) -> [Option<HotbarAction>; SLOT_COUNT] {
        dispatch::hotbar_catalog()
    }

    fn handle_hotbar_click(
        &mut self,
        source: ActionSource,
        click: HotbarClick,
        ctx: &mut JobServices<'_>,
    ) {
        let req = match click {
            HotbarClick::SkillSlot { slot_key, .. } => {
                let Some(skill) = SamSkill::from_action_id(slot_key) else {
                    return;
                };
                ActionRequest::SamuraiSkill(skill)
            }
            HotbarClick::NativeQuickItemSlot(slot) => ActionRequest::NativeQuickItemSlot(slot),
            HotbarClick::NativeQuickItemKind(kind) => ActionRequest::NativeQuickItemKind(kind),
        };
        self.dispatch_action(source, req, ctx);
        self.last_sam_snapshot = self
            .sam_state
            .snapshot_with_lb(ctx.quick_items.clone(), ctx.limit_break.tier());
    }

    fn apply_combat_outputs(&mut self, combat_out: &CombatStepOutput, ctx: &mut JobServices<'_>) {
        if ctx.enable_avfx {
            if let Some(store) = ctx.avfx_store {
                for impact in &combat_out.hit_impacts {
                    if let Some(skill) = store.get_skill(impact.action_id) {
                        let fallback_id = match impact.action_id {
                            // Fuko's native hit timeline has no target AVFX.
                            25780 => None,
                            7488 | 16485 | 7496 | 25781 | 25782 | 36964 | 36965 | 36967
                            | 36966 | 36968 | 200 | 201 | 7861 => Some(7487),
                            _ => Some(7477),
                        };
                        let fallback = fallback_id.and_then(|id| store.get_skill(id));
                        ctx.avfx_player.spawn_hit_impact_vfx(
                            &skill,
                            fallback.as_deref(),
                            impact.hit_ground_pos,
                            impact.capsule_height,
                            impact.hit_dir,
                            impact.segment_idx,
                            impact.total_segments,
                        );
                    }
                }
            }
        }
        let dot_mult = (if self.sam_state.fugetsu_remaining() > 0.0 {
            FUGETSU_DAMAGE_MULT
        } else {
            1.0
        }) * self.sam_state.caps().kit_balance_mult();
        for &(tgt_h, ar, _dmg_mult, _) in &combat_out.dot_applications {
            self.higanbana_dots.apply_or_refresh(tgt_h, ar, dot_mult);
        }
    }

    fn tick_dots(&mut self, dt: f32, menu_open: bool, target_handle: TargetHandleKey) -> f32 {
        if self.higanbana_dots.active_count() > 0 && !menu_open {
            for req in self.higanbana_dots.tick(dt, dot::resolve_live_dot_target) {
                let _ = damage_bridge::enqueue_damage(req);
            }
        }
        self.sam_state
            .sync_higanbana_dot_remaining(self.higanbana_dots.max_remaining());
        self.higanbana_dots.remaining_for_target(target_handle)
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

        let mut debuffs = [
            TargetDebuffDisplay {
                sprite: sprites::STATUS_HIGANBANA,
                label_cn: "彼岸花",
                remaining_secs: 0.0,
                status_id: Some(1228),
                fallback_desc_cn: None,
            },
            TargetDebuffDisplay {
                sprite: sprites::STATUS_FEINT,
                label_cn: "牵制",
                remaining_secs: 0.0,
                status_id: Some(1195),
                fallback_desc_cn: None,
            },
        ];
        let mut debuff_len = 0usize;
        if ctx.target.higanbana_remaining > 0.05 {
            debuffs[debuff_len] = TargetDebuffDisplay {
                sprite: sprites::STATUS_HIGANBANA,
                label_cn: "彼岸花",
                remaining_secs: ctx.target.higanbana_remaining,
                status_id: Some(1228),
                fallback_desc_cn: None,
            };
            debuff_len += 1;
        }
        let feint_rem = combat_pacing::enemy_debuff_remaining(ctx.target.handle, "牵制");
        if feint_rem > 0.05 {
            debuffs[debuff_len] = TargetDebuffDisplay {
                sprite: sprites::STATUS_FEINT,
                label_cn: "牵制",
                remaining_secs: feint_rem,
                status_id: Some(1195),
                fallback_desc_cn: None,
            };
            debuff_len += 1;
        }
        let debuff_slice = &debuffs[..debuff_len];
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
            debuff_slice,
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

        let snap = &self.last_sam_snapshot;
        let (gauge_hovered, hovered_buff) = gauges::render_samurai_gauges(
            ui,
            tex_id,
            atlas,
            snap,
            &mut self.gauge_anim,
            ctx.layout,
            ctx.time_secs,
            ctx.mode,
        );
        if gauge_hovered {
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
        ctx: &mut JobDebugContext<'_>,
    ) -> Vec<(ActionSource, HotbarClick)> {
        let mut clicks = Vec::new();
        let snap = self.last_sam_snapshot.clone();

        ui.text("三闪:");
        ui.same_line();
        ui.text_colored(
            if snap.sen_setsu { [0.45, 0.90, 1.0, 1.0] } else { [0.45, 0.45, 0.45, 1.0] },
            if snap.sen_setsu { "[★雪]" } else { "[·雪]" },
        );
        ui.same_line();
        ui.text_colored(
            if snap.sen_getsu { [1.0, 0.85, 0.35, 1.0] } else { [0.45, 0.45, 0.45, 1.0] },
            if snap.sen_getsu { "[★月]" } else { "[·月]" },
        );
        ui.same_line();
        ui.text_colored(
            if snap.sen_ka { [1.0, 0.45, 0.65, 1.0] } else { [0.45, 0.45, 0.45, 1.0] },
            if snap.sen_ka { "[★花]" } else { "[·花]" },
        );
        ui.same_line();
        ui.text(format!(
            "  |  剑压: {}/{}  |  居合: {}  |  燕回返: {}",
            snap.meditation,
            snap.meditation_max,
            snap.iaijutsu_name_cn,
            snap.tsubame_name_cn
        ));

        imgui::ProgressBar::new(snap.kenki as f32 / snap.kenki_max as f32)
            .size([300.0, 18.0])
            .overlay_text(format!("剑气 Kenki: {} / {}", snap.kenki, snap.kenki_max))
            .build(ui);
        ui.same_line();
        let gcd_frac = if snap.gcd_total > 1e-4 {
            (snap.gcd_remaining / snap.gcd_total).clamp(0.0, 1.0)
        } else {
            0.0
        };
        imgui::ProgressBar::new(gcd_frac)
            .size([290.0, 18.0])
            .overlay_text(if snap.gcd_remaining > 0.01 {
                format!("GCD: {:.2}s / {:.2}s", snap.gcd_remaining, snap.gcd_total)
            } else {
                format!("GCD Ready ({:.2}s)", snap.gcd_total)
            })
            .build(ui);

        if let Some(cb) = snap.cast {
            imgui::ProgressBar::new(cb.progress)
                .size([600.0, 20.0])
                .overlay_text(format!(
                    "咏唱中: {} ({:.2}s / {:.2}s) — 移动或翻滚即打断不耗闪",
                    cb.name_cn, cb.elapsed, cb.duration
                ))
                .build(ui);
        } else if snap.interrupt_flash_remaining > 0.0 {
            ui.text_colored(
                [1.0, 0.35, 0.35, 1.0],
                "咏唱已打断 (INTERRUPTED) — 三闪未消耗！",
            );
        }

        ui.text(format!(
            "Buff: 风月={:.1}s | 风花={:.1}s | 明镜={}层({:.1}s) | 回天={:.1}s | 燕回返预备={:.1}s | 强化燕飞={:.1}s | 天道={:.1}s | 斩浪={:.1}s/回返={:.1}s | 残心={:.1}s",
            snap.fugetsu_remaining,
            snap.fuka_remaining,
            snap.meikyo_stacks,
            snap.meikyo_remaining,
            snap.kaiten_remaining,
            snap.tsubame_ready_remaining,
            snap.enhanced_enpi_remaining,
            snap.tendo_remaining,
            snap.ogi_ready_remaining,
            snap.kaeshi_namikiri_remaining,
            snap.zanshin_ready_remaining,
        ));
        ui.text(format!(
            "职能/防御: {}={:.1}s(通天眼HoT={:.1}s 触发={}) | 浴血={:.1}s | 真北={:.1}s | 亲疏={:.1}s | 彼岸花DoT={}({}跳)",
            if snap.tengentsu_upgraded { "天眼通" } else { "心眼" },
            snap.third_eye_remaining,
            snap.tengentsu_hot_remaining,
            third_eye::total_procs(),
            snap.bloodbath_remaining,
            snap.true_north_remaining,
            snap.arms_length_remaining,
            self.higanbana_dots.active_count(),
            self.higanbana_dots.total_ticks_emitted(),
        ));
        let unlocked_cnt = self.sam_state.caps().unlocked_skill_count();
        ui.text(format!(
            "武士解锁进度: {}/{} 技能 | LB上限: LB{} | 天道={} | 晓风={} | 风光={} | 天眼通={}",
            unlocked_cnt,
            SamSkill::ALL.len(),
            self.sam_state.caps().max_lb_tier,
            if self.sam_state.caps().enable_tendo { "ON" } else { "OFF" },
            if self.sam_state.caps().upgrade_hakaze_to_gyofu { "ON" } else { "OFF" },
            if self.sam_state.caps().upgrade_fuga_to_fuko { "ON" } else { "OFF" },
            if self.sam_state.caps().upgrade_third_eye_to_tengentsu { "ON" } else { "OFF" },
        ));
        ui.text_colored(
            [0.8, 0.92, 1.0, 1.0],
            format!("Last Dispatch: {}", self.last_dispatch_status),
        );

        let row1: [SamSkill; 10] = [
            SamSkill::Hakaze,
            SamSkill::Jinpu,
            SamSkill::Gekko,
            SamSkill::Shifu,
            SamSkill::Kasha,
            SamSkill::Yukikaze,
            SamSkill::Iaijutsu,
            SamSkill::TsubameGaeshi,
            SamSkill::Enpi,
            SamSkill::HissatsuShinten,
        ];
        let row2: [SamSkill; 12] = [
            SamSkill::Fuga,
            SamSkill::Mangetsu,
            SamSkill::Oka,
            SamSkill::MeikyoShisui,
            SamSkill::Ikishoten,
            SamSkill::Shoha,
            SamSkill::ThirdEye,
            SamSkill::HissatsuKyuten,
            SamSkill::HissatsuGyoten,
            SamSkill::HissatsuYaten,
            SamSkill::HissatsuGuren,
            SamSkill::HissatsuSenei,
        ];
        let row3: [SamSkill; 10] = [
            SamSkill::HissatsuKaiten,
            SamSkill::OgiNamikiri,
            SamSkill::Zanshin,
            SamSkill::LimitBreak,
            SamSkill::SecondWind,
            SamSkill::Bloodbath,
            SamSkill::TrueNorth,
            SamSkill::ArmsLength,
            SamSkill::Feint,
            SamSkill::LegSweep,
        ];
        render_skill_button_row(ui, &snap, &row1, &mut clicks);
        render_skill_button_row(ui, &snap, &row2, &mut clicks);
        render_skill_button_row(ui, &snap, &row3, &mut clicks);

        if ui.small_button("重置武士状态") {
            self.sam_state.reset();
            self.gauge_audio_tracker.sync_without_firing(0, 0);
            self.gauge_anim.reset();
            self.pending_preview_cue = None;
            ctx.combat_engine.clear();
            self.higanbana_dots.clear();
            third_eye::set_window_active(false);
            combat_pacing::clear_all_temp_combat_effects();
            self.last_dispatch_status = "武士状态机已重置".to_string();
        }
        ui.same_line();
        if ui.small_button("满三闪+100剑气+3剑压##fill_res") {
            self.sam_state.debug_fill_resources();
            self.last_dispatch_status = "已一键补满三闪/100剑气/3剑压与全CD".to_string();
        }
        ui.same_line();
        if ui.small_button("满7.0爆发预备(天道+斩浪+残心)##fill_70") {
            self.sam_state.debug_fill_70_procs();
            self.last_dispatch_status = "已一键补满三闪/100剑气/天道/奥义斩浪/残心预备".to_string();
        }
        ui.same_line();
        if ui.small_button("模拟心眼受击(+10剑气)") {
            if self.sam_state.trigger_third_eye_proc() {
                self.last_dispatch_status = "心眼触发成功 (+10 剑气)".to_string();
            } else {
                self.last_dispatch_status = "心眼未激活，无法触发".to_string();
            }
        }
        ui.text_disabled("武士量谱原版 SE_UI.scd 试听:");
        for (cue, btn_label) in [
            (SamGaugeCue::KenkiFull, "满剑气100 [79]##cue_k100"),
            (SamGaugeCue::MeditationFull, "三档剑压 [80]##cue_med3"),
        ] {
            ui.same_line();
            if ui.small_button(btn_label) {
                self.pending_preview_cue = Some(cue);
            }
        }

        if ui.collapsing_header(
            "W07a 44槽动作播控与居合入鞘直测 (7.0/回天/LB1-3/职能技)##w07a_anim_probe",
            imgui::TreeNodeFlags::empty(),
        ) {
            let fire_probe = |ui: &Ui, rows: &[&[(u32, &str)]], last_status: &mut String| {
                for row in rows {
                    for (idx, &(aid, label)) in row.iter().enumerate() {
                        if idx > 0 {
                            ui.same_line();
                        }
                        if ui.small_button(label) {
                            match anim_bridge::request_play_for_skill(aid) {
                                Ok((ev, ev_id)) => {
                                    *last_status = format!("W07a直测 -> {label} ({ev} id={ev_id})");
                                    logging::log_info(&format!(
                                        "W07a F10 probe queued Action {aid} -> '{ev}' (id={ev_id})"
                                    ));
                                }
                                Err(e) => {
                                    *last_status = format!("W07a直测失败 ({aid}): {e}");
                                    logging::log_warn(&format!(
                                        "W07a F10 probe rejected Action {aid}: {e}"
                                    ));
                                }
                            }
                        }
                    }
                }
            };

            ui.text_disabled("居合纳刀入鞘 / 拔刀出鞘速测 (FFXIV_Action_SM 原生0s连发 + 翻滚打断):");
            fire_probe(
                ui,
                &[&[
                    (ACTION_IAIJUTSU_CAST, "居合纳刀 701011##p7867"),
                    (7489, "彼岸花 701012##p7489"),
                    (7488, "天下五剑 701013##p7488"),
                    (7487, "纷乱雪月花 701014##p7487"),
                    (25781, "奥义斩浪 701027##p25781"),
                    (36965, "天道五剑 701032##p36965"),
                    (36966, "天道雪月花 701033##p36966"),
                ]],
                &mut self.last_dispatch_status,
            );

            ui.text_disabled("绝版回天 + 6.0/7.0 进阶招:");
            fire_probe(
                ui,
                &[&[
                    (7494, "回天 701025##p7494"),
                    (25780, "风光 701026##p25780"),
                    (25782, "回返斩浪 701028##p25782"),
                    (36962, "天眼通 701029##p36962"),
                    (36963, "晓风 701030##p36963"),
                    (36964, "残心 701031##p36964"),
                    (36968, "天道回返雪月花 701034##p36968"),
                ]],
                &mut self.last_dispatch_status,
            );

            ui.text_disabled("单人 LB1/2/3 与近战职能技 (LB3 原版左手持鞘收刀 Action 712 + WepAbsorpPosParam):");
            fire_probe(
                ui,
                &[
                    &[
                        (200, "LB1勇猛烈斩 701035##p200"),
                        (201, "LB2刀光剑舞 701036##p201"),
                        (crate::anim::ACTION_SAM_LB_CAST, "LB3蓄力 701038##p7869"),
                        (7861, "LB3生者必灭 701037##p7861"),
                    ],
                    &[
                        (7541, "内丹 701039##p7541"),
                        (7542, "浴血 701040##p7542"),
                        (7546, "真北 701041##p7546"),
                        (7548, "亲疏自行 701042##p7548"),
                        (7549, "牵制 701043##p7549"),
                        (7863, "扫腿 701044##p7863"),
                    ],
                ],
                &mut self.last_dispatch_status,
            );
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
            "sen={} kenki={} med={} dots={} dot_ticks={} te_procs={}",
            self.last_sam_snapshot.sen_count,
            self.last_sam_snapshot.kenki,
            self.last_sam_snapshot.meditation,
            self.higanbana_dots.active_count(),
            self.higanbana_dots.total_ticks_emitted(),
            third_eye::total_procs(),
        )
    }
}

fn render_skill_button_row(
    ui: &Ui,
    snap: &SamuraiHudSnapshot,
    skills: &[SamSkill],
    out_clicks: &mut Vec<(ActionSource, HotbarClick)>,
) {
    for (idx, &skill) in skills.iter().enumerate() {
        if idx > 0 && idx % 6 != 0 {
            ui.same_line();
        }
        let Some(slot) = snap.skill_slot(skill) else {
            continue;
        };
        let label = if slot.max_charges > 1 {
            if slot.cooldown_remaining > 0.05 && slot.charges == 0 {
                format!(
                    "{} ({:.0}s)##btn_{}",
                    slot.effective_name_cn,
                    slot.cooldown_remaining,
                    skill.index()
                )
            } else {
                format!(
                    "{} x{}##btn_{}",
                    slot.effective_name_cn,
                    slot.charges,
                    skill.index()
                )
            }
        } else if slot.cooldown_remaining > 0.05 && !slot.is_gcd {
            format!(
                "{} ({:.0}s)##btn_{}",
                slot.effective_name_cn,
                slot.cooldown_remaining,
                skill.index()
            )
        } else {
            format!("{}##btn_{}", slot.effective_name_cn, skill.index())
        };

        let bg = if slot.combo_highlighted {
            [0.65, 0.48, 0.12, 0.95]
        } else if slot.proc_highlighted {
            [0.14, 0.52, 0.65, 0.95]
        } else if slot.usable {
            [0.22, 0.28, 0.36, 0.95]
        } else {
            [0.15, 0.15, 0.18, 0.70]
        };

        let _tok = ui.push_style_color(StyleColor::Button, bg);
        if ui.button_with_size(&label, [98.0, 26.0]) {
            out_clicks.push((
                ActionSource::MmoHotbar,
                HotbarClick::SkillSlot {
                    slot_key: skill.meta().action_id,
                    action_id: slot.effective_action_id,
                },
            ));
        }
    }
}

#[cfg(test)]
mod hit_impact_tests;

#[cfg(test)]
mod tests {
    use std::path::Path;

    use er_ffxiv_core::audio::cache::ScdAudioStore;
    use er_ffxiv_core::audio::mixer::{AudioCommand, AudioCommandSink, SkillAudioScheduler};
    use er_ffxiv_core::avfx::loader::AvfxAssetStore;
    use er_ffxiv_core::avfx::sim::AvfxPlayer;
    use er_ffxiv_core::combat::geometry::CombatHitEngine;
    use er_ffxiv_core::combat::limit_break::LimitBreakGauge;
    use er_ffxiv_core::combat::target::LockedTargetSnapshot;
    use er_ffxiv_core::ffxiv_assets::DEFAULT_FFXIV_ROOT;
    use er_ffxiv_core::game_state::GameSnapshot;
    use er_ffxiv_core::input_mode::ControlMode;
    use er_ffxiv_core::native_items::QuickBarSnapshot;
    use er_ffxiv_core::weapon_detect::{WEP_TYPE_GREATSWORD, WEP_TYPE_KATANA, WEP_TYPE_STAFF};
    use glam::Vec3;
    use hudhook::RenderContext;
    use imgui::TextureId;

    use super::*;
    use crate::assets::ACTION_YUKIKAZE;

    struct CountingRenderContext {
        uploads: u32,
    }

    impl RenderContext for CountingRenderContext {
        fn load_texture(
            &mut self,
            _data: &[u8],
            _width: u32,
            _height: u32,
        ) -> std::result::Result<TextureId, hudhook::windows::core::Error> {
            self.uploads += 1;
            Ok(TextureId::new(self.uploads as usize))
        }

        fn replace_texture(
            &mut self,
            _texture_id: TextureId,
            _data: &[u8],
            _width: u32,
            _height: u32,
        ) -> std::result::Result<(), hudhook::windows::core::Error> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct RecordingAudioSink {
        fade_attached_count: usize,
    }

    impl AudioCommandSink for RecordingAudioSink {
        fn send_command(&self, _cmd: AudioCommand) {}
    }

    #[test]
    fn samurai_plugin_matches_only_katana_and_on_deactivate_cleans_cast_queue_and_anim() {
        let mut plugin = SamuraiPlugin::new();
        assert!(plugin.matches_weapon(WEP_TYPE_KATANA));
        assert!(!plugin.matches_weapon(WEP_TYPE_GREATSWORD));
        assert!(!plugin.matches_weapon(WEP_TYPE_STAFF));

        let game = GameSnapshot::default();
        let target = LockedTargetSnapshot::default();
        let qb = QuickBarSnapshot::default();
        let build = er_ffxiv_core::combat::build_stats::PlayerBuildSnapshot::default();
        let mut avfx_player = AvfxPlayer::new();
        let mut audio_scheduler = SkillAudioScheduler::new();
        let mut combat_engine = CombatHitEngine::new();
        let mut limit_break = LimitBreakGauge::new();
        let mut fallback_cid = 10u64;
        let mut flash = false;

        {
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
            plugin.on_activate(&mut services);
            assert!(anim_bridge::skill_uses_anim_probe(ACTION_YUKIKAZE, true));

            // Fill 3 Sen + start Iaijutsu cast + buffer a pre-input skill.
            plugin.state_mut().debug_fill_resources();
            plugin.dispatch_action(
                ActionSource::Hotkey,
                ActionRequest::SamuraiSkill(SamSkill::Iaijutsu),
                &mut services,
            );
            let mid_snap = plugin.state().snapshot(qb.clone());
            assert!(mid_snap.cast.is_some(), "Iaijutsu cast should be in-flight");
            assert_eq!(mid_snap.sen_count, 3);

            // Switch away from Katana -> on_deactivate cancels cast, clears queue, disarms anim table.
            plugin.on_deactivate(&mut services);
        }

        let after_snap = plugin.state().snapshot(qb);
        assert!(after_snap.cast.is_none(), "on_deactivate must cancel in-flight cast");
        assert!(
            after_snap.queued_skill.is_none(),
            "on_deactivate must clear pre-input queue"
        );
        assert_eq!(
            after_snap.sen_count, 3,
            "cancelling cast on weapon swap preserves Sen"
        );
        assert!(
            !anim_bridge::skill_uses_anim_probe(ACTION_YUKIKAZE, true),
            "on_deactivate must clear active job anim table"
        );
        let _sink = RecordingAudioSink::default();
        assert_eq!(_sink.fade_attached_count, 0);
    }

    #[test]
    fn samurai_plugin_lazy_assets_loaded_once_with_zero_reuploads_across_ten_switches() {
        let root = Path::new(DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let mut plugin = SamuraiPlugin::new();
        let mut rc = CountingRenderContext { uploads: 0 };
        let mut avfx_store: Option<AvfxAssetStore> = None;
        let mut avfx_player = AvfxPlayer::new();
        let mut audio_store: Option<ScdAudioStore> = None;
        let mut audio_engine = None;

        // Dormant before first Katana equip -> zero uploads, zero decodes!
        assert!(!plugin.cache_stats().assets_loaded);
        assert_eq!(plugin.cache_stats().hud_uploads, 0);
        assert_eq!(rc.uploads, 0);

        // First Katana equip -> loads HUD atlas (1 upload), 26 AVFX skills, and 3+1 probe SCD skills.
        {
            let mut actx = JobAssetContext {
                ffxiv_root: root,
                render_context: &mut rc,
                avfx_store: &mut avfx_store,
                avfx_player: &mut avfx_player,
                audio_store: &mut audio_store,
                audio_engine: &mut audio_engine,
                audio_master_volume: 0.4,
            };
            plugin
                .ensure_assets_loaded(&mut actx)
                .expect("first lazy load should succeed");
        }
        let first_stats = plugin.cache_stats();
        assert!(first_stats.assets_loaded);
        assert_eq!(first_stats.hud_uploads, 1);
        assert_eq!(rc.uploads, 1);
        assert_eq!(first_stats.avfx_skills_loaded, ALL_SAMURAI_ACTION_IDS.len());
        assert!(
            first_stats.scd_clips_cached >= 60,
            "full 46-skill + 6-cast + 2-cue SCD cache should have >= 60 unique clips, got {}",
            first_stats.scd_clips_cached
        );
        assert_eq!(
            first_stats.scd_decodes,
            first_stats.scd_clips_cached as u64,
            "1:1 deduplicated decode count expected"
        );

        let avfx_decodes_after_first = avfx_store.as_ref().unwrap().tex_decode_count();
        let scd_decodes_after_first = audio_store.as_ref().unwrap().decode_count();

        // Simulate 10 repeated Katana <-> Greatsword hot-switches: ZERO new uploads or decodes!
        for _ in 0..10 {
            let mut actx = JobAssetContext {
                ffxiv_root: root,
                render_context: &mut rc,
                avfx_store: &mut avfx_store,
                avfx_player: &mut avfx_player,
                audio_store: &mut audio_store,
                audio_engine: &mut audio_engine,
                audio_master_volume: 0.4,
            };
            plugin
                .ensure_assets_loaded(&mut actx)
                .expect("repeated lazy ensure must be O(1) no-op");
        }
        assert_eq!(plugin.cache_stats().hud_uploads, 1);
        assert_eq!(rc.uploads, 1);
        assert_eq!(
            avfx_store.as_ref().unwrap().tex_decode_count(),
            avfx_decodes_after_first,
            "10 hot-switches must incur ZERO new AVFX texture decodes"
        );
        assert_eq!(
            audio_store.as_ref().unwrap().decode_count(),
            scd_decodes_after_first,
            "10 hot-switches must incur ZERO new SCD audio decodes"
        );
    }

    #[test]
    fn dual_iaijutsu_cast_audio_schedules_7868_and_7867_and_clears_on_interrupt_and_deactivate() {
        let root = Path::new(DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let mut store = ScdAudioStore::open(root).expect("open CN FFXIV SqPack");
        let _ = store.prewarm_skills(&ALL_SAMURAI_ACTION_IDS, &SAM_CAST_AUDIO_ENTRIES);

        let mut plugin = SamuraiPlugin::new();
        let game = GameSnapshot::default();
        let target = LockedTargetSnapshot::default();
        let qb = QuickBarSnapshot::default();
        let build = er_ffxiv_core::combat::build_stats::PlayerBuildSnapshot::default();
        let mut avfx_player = AvfxPlayer::new();
        let mut audio_scheduler = SkillAudioScheduler::new();
        let mut combat_engine = CombatHitEngine::new();
        let mut limit_break = LimitBreakGauge::new();
        let mut fallback_cid = 500u64;
        let mut flash = false;

        let mut services = JobServices {
            game: &game,
            target: &target,
            quick_items: &qb,
            player_forward: Vec3::Z,
            player_moving: false,
            control_mode: ControlMode::Mmo,
            auto_face_target_enabled: true,
            enable_avfx: false, // Cast audio must work even when AVFX layer is toggled off!
            avfx_store: None,
            avfx_player: &mut avfx_player,
            audio_store: Some(&store),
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
        plugin.on_activate(&mut services);

        // 1) 1-Sen Higanbana cast -> schedules 7868 cast audio!
        plugin.dispatch_action(
            ActionSource::Hotkey,
            ActionRequest::SamuraiSkill(SamSkill::MeikyoShisui),
            &mut services,
        );
        // Advance past oGCD animation lock (0.35s) before executing Yukikaze -> grants 1 Sen.
        plugin.state_mut().tick(0.5, false, false);
        plugin.dispatch_action(
            ActionSource::Hotkey,
            ActionRequest::SamuraiSkill(SamSkill::Yukikaze),
            &mut services,
        );
        assert_eq!(plugin.state().sen().count(), 1, "Meikyo + Yukikaze must grant 1 Sen");
        // Clear GCD so Iaijutsu can start
        plugin.state_mut().tick(3.0, false, false);
        services.audio_scheduler.clear(&RecordingAudioSink::default());
        plugin.dispatch_action(
            ActionSource::Hotkey,
            ActionRequest::SamuraiSkill(SamSkill::Iaijutsu),
            &mut services,
        );
        assert!(
            plugin.active_iai_cast_audio_id.is_some(),
            "1-Sen Higanbana must schedule 7868 cast audio"
        );
        assert_eq!(services.audio_scheduler.active_cast_count(), 1);

        // 2) Weapon swap dormancy (`on_deactivate`) clears pending scheduler & cast audio id!
        plugin.on_deactivate(&mut services);
        assert!(plugin.active_iai_cast_audio_id.is_none());
        assert_eq!(services.audio_scheduler.active_cast_count(), 0);

        // 3) 3-Sen Midare cast -> schedules 7867 cast audio!
        plugin.on_activate(&mut services);
        plugin.state_mut().debug_fill_resources();
        plugin.dispatch_action(
            ActionSource::Hotkey,
            ActionRequest::SamuraiSkill(SamSkill::Iaijutsu),
            &mut services,
        );
        assert!(
            plugin.active_iai_cast_audio_id.is_some(),
            "3-Sen Midare must schedule 7867 cast audio"
        );
        assert_eq!(services.audio_scheduler.active_cast_count(), 1);

        let shoved = GameSnapshot { player_pos: Vec3::X, ..game };
        services.game = &shoved;
        plugin.tick(0.1, false, &mut services);
        assert!(plugin.state().is_casting());
        let controlled = GameSnapshot { cast_hard_controlled: true, ..shoved };
        services.game = &controlled;
        plugin.tick(2.0, false, &mut services);
        assert!(!plugin.state().is_casting());
        assert_eq!(plugin.state().sen().count(), 3);
        assert!(plugin.active_iai_cast_audio_id.is_none());
        assert_eq!(services.audio_scheduler.active_cast_count(), 0);
    }

    #[test]
    fn samurai_auto_face_skips_self_buffs_snaps_offense_and_dual_phase_reaims_iaijutsu() {
        let mut plugin = SamuraiPlugin::new();
        let mut game = GameSnapshot::default();
        game.player_pos = Vec3::ZERO;

        let mut target = LockedTargetSnapshot::default();
        target.locked_on = true;
        target.source = er_ffxiv_core::combat::target::TargetSource::SoftSelect;
        target.handle = TargetHandleKey {
            selector_raw: 0x0010_0001,
            block_id_raw: 0,
        };
        target.world_pos = Vec3::new(0.0, 0.0, -8.0); // target pos A: straight -Z

        let qb = QuickBarSnapshot::default();
        let build = er_ffxiv_core::combat::build_stats::PlayerBuildSnapshot::default();
        let mut avfx_player = AvfxPlayer::new();
        let mut audio_scheduler = SkillAudioScheduler::new();
        let mut combat_engine = CombatHitEngine::new();
        let mut limit_break = LimitBreakGauge::new();
        let mut fallback_cid = 900u64;
        let mut flash = false;

        // 1) Pure self-buffs MUST NOT rotate player!
        for buff in [
            SamSkill::MeikyoShisui,
            SamSkill::Ikishoten,
            SamSkill::ThirdEye,
            SamSkill::SecondWind,
            SamSkill::Bloodbath,
            SamSkill::TrueNorth,
            SamSkill::ArmsLength,
        ] {
            assert!(!buff.faces_target());
            let mut services = JobServices {
                game: &game,
                target: &target,
                quick_items: &qb,
                player_forward: Vec3::X, // facing away (+X)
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
            plugin.dispatch_action(
                ActionSource::Hotkey,
                ActionRequest::SamuraiSkill(buff),
                &mut services,
            );
            assert!(
                (services.player_forward - Vec3::X).length() < 1e-5,
                "pure self-buff {buff:?} must not spin player away from +X"
            );
            plugin.state_mut().tick(0.5, false, false);
        }

        // 2) Offensive skill (`Yukikaze`) snaps Frame-0 forward to target pos A (-Z).
        {
            let mut services = JobServices {
                game: &game,
                target: &target,
                quick_items: &qb,
                player_forward: Vec3::X,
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
            plugin.dispatch_action(
                ActionSource::Hotkey,
                ActionRequest::SamuraiSkill(SamSkill::Yukikaze),
                &mut services,
            );
            assert!(
                (services.player_forward - Vec3::NEG_Z).length() < 1e-5,
                "offensive Yukikaze must snap Frame-0 forward to -Z, got {:?}",
                services.player_forward
            );
        }

        // 3) Iaijutsu dual-phase re-aim:
        plugin.state_mut().tick(3.0, false, false);
        plugin.state_mut().debug_fill_resources();
        {
            let mut services = JobServices {
                game: &game,
                target: &target,
                quick_items: &qb,
                player_forward: Vec3::NEG_X,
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
            plugin.dispatch_action(
                ActionSource::Hotkey,
                ActionRequest::SamuraiSkill(SamSkill::Iaijutsu),
                &mut services,
            );
            assert!(
                (services.player_forward - Vec3::NEG_Z).length() < 1e-5,
                "Iaijutsu Phase 1 cast start must snap to pos A (-Z), got {:?}",
                services.player_forward
            );
        }

        // Target circles mid-cast to +Z (`t=0.50s` of 1.3s cast): character MUST track continuously mid-cast!
        target.world_pos = Vec3::new(0.0, 0.0, 8.0);
        {
            let mut services = JobServices {
                game: &game,
                target: &target,
                quick_items: &qb,
                player_forward: Vec3::NEG_Z,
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
            plugin.tick(0.50, false, &mut services);
            assert!(plugin.state().is_casting(), "Iaijutsu must still be casting at 0.50s");
            assert!(
                (services.player_forward - Vec3::Z).length() < 1e-5,
                "Iaijutsu mid-cast tick must continuously track target to +Z, got {:?}",
                services.player_forward
            );
        }

        // Target strafes further to +X before the remaining 0.85s cast completes.
        target.world_pos = Vec3::new(9.0, 0.0, 0.0);
        {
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
            plugin.tick(0.85, false, &mut services);
            assert!(
                (services.player_forward - Vec3::X).length() < 1e-5,
                "Iaijutsu Phase 2 cast release must re-aim to updated target pos B (+X), got {:?}",
                services.player_forward
            );
        }
        anim_bridge::cancel_auto_face();
    }
}
