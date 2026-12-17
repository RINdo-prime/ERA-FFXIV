//! Scholar player-side job mechanics and HUD data contracts.

mod actions;
mod anim;
mod cast_runtime;
mod combat;
mod fairy;
mod gauge;
mod hud;
pub mod slots;
mod state;
mod status;
mod support;

#[cfg(test)]
mod gauge_tests;
#[cfg(test)]
mod tests;

use er_ffxiv_core::anim_bridge;
use er_ffxiv_core::audio::cache::ScdAudioStore;
use er_ffxiv_core::audio::mixer::{AudioCommand, AudioCommandSink};
use er_ffxiv_core::avfx::loader::AvfxAssetStore;
use er_ffxiv_core::combat::damage_bridge::{clear_party_heals, enqueue_party_heal, DamageRequest};
use er_ffxiv_core::combat::geometry::CombatStepOutput;
use er_ffxiv_core::combat::party::{self, PartyFieldSnapshot, PartyTarget};
use er_ffxiv_core::combat::target::TargetHandleKey;
use er_ffxiv_core::companion::{CompanionRenderState, CompanionVfxEvent, CompanionVfxLink};
use er_ffxiv_core::ffxiv_assets::{self, PackedHudAtlas};
use er_ffxiv_core::hud::{party_list, HotbarClick};
use er_ffxiv_core::keybinds::{HotbarAction, SLOT_COUNT};
use er_ffxiv_core::native_items::{self, QuickBarSnapshot, QuickItemKind};
use er_ffxiv_core::plugin::{
    ActionSource, GroundTargetPreview, HotkeyInput, JobAssetContext, JobCacheStats,
    JobDebugContext, JobId, JobPlugin, JobRenderContext, JobServices, SeraphismAttire,
};
use er_ffxiv_core::weapon_detect::WEP_TYPE_SEAL;
use glam::Vec3;
use imgui::{TextureId, Ui};
use std::sync::Mutex;
use std::time::Instant;

use cast_runtime::{cast_media, Cast};
use combat::{Chain, Dots};
pub use fairy::FairyForm;
use fairy::{Fairy, FairyFrame, Lifecycle};
use state::{level_for_build, ScholarState, MAX_MP};
pub use state::{ScholarGaugeSnapshot, ScholarPreset, ScholarSettings, StatusSnapshot};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScholarAnimationAssets {
    #[default]
    W12a,
    W12b,
}

struct SilentAudio;

impl AudioCommandSink for SilentAudio {
    fn send_command(&self, _: AudioCommand) {}
}

#[derive(Default)]
pub struct ScholarPlugin {
    animation_assets: ScholarAnimationAssets,
    state: ScholarState,
    settings: Mutex<ScholarSettings>,
    cast: Option<Cast>,
    dots: Dots,
    chain: Chain,
    ground_aim: Option<ActionSource>,
    ground_point: Option<Vec3>,
    soil_dome_active: bool,
    quick_items: QuickBarSnapshot,
    hud: Option<(TextureId, PackedHudAtlas)>,
    cache: JobCacheStats,
    load_attempts: u8,
    retry_after: Option<std::time::Instant>,
    vfx_ready: bool,
    audio_ready: bool,
}

impl ScholarPlugin {
    pub fn with_animation_assets(animation_assets: ScholarAnimationAssets) -> Self {
        Self {
            animation_assets,
            ..Self::default()
        }
    }

    pub fn settings(&self) -> ScholarSettings {
        *self.settings.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn gauge_snapshot(&self) -> ScholarGaugeSnapshot {
        let settings = self.settings();
        ScholarGaugeSnapshot {
            fairy_appearance: settings.fairy_appearance,
            ..self.state.gauge(settings.preset)
        }
    }

    fn fairy_frame(&self, ctx: &JobServices<'_>) -> FairyFrame {
        FairyFrame {
            clock: self.state.clock,
            now: Instant::now(),
            origin: ctx.game.player_pos,
            forward: ctx.player_forward,
            preset: self.settings().preset,
            members: party::party_snapshot(),
            selected: party_list::selected_heal_target(),
        }
    }

    pub fn field_snapshot(&self) -> Option<PartyFieldSnapshot> {
        party::field_snapshot()
    }

    pub fn party_member_buffs(&self, target: PartyTarget) -> Vec<StatusSnapshot> {
        let Some(member) = party::party_snapshot()
            .into_iter()
            .flatten()
            .find(|m| m.target == target && m.is_alive())
        else {
            return Vec::new();
        };
        let field_remaining = self
            .field_snapshot()
            .filter(|field| party::in_field(member.position, field.position, field.radius))
            .map_or(0.0, |field| field.remaining_secs);
        let mut buffs: Vec<_> = [
            status::EXCOGITATION.with_remaining(member.excogitation_remaining_secs),
            status::PROTRACTION.with_remaining(member.healing_received_remaining_secs),
            status::GALVANIZE.with_remaining(member.galvanize_remaining_secs),
            status::CATALYZE.with_remaining(member.catalyze_remaining_secs),
            status::SOIL.with_remaining(field_remaining),
            status::PARTY_DEFENSE.with_remaining(member.mitigation_remaining_secs),
            status::MOVEMENT.with_remaining(member.movement_remaining_secs),
            status::SERAPHIC_VEIL.with_remaining(member.seraphic_remaining_secs),
        ]
        .into_iter()
        .filter(|s| s.remaining_secs > 0.0)
        .collect();
        if let Some(ward) = member.healing_ward {
            let template = if ward.status_id == status::ILLUMINATION.status_id {
                status::ILLUMINATION
            } else {
                status::SERAPHIC_ILLUMINATION
            };
            buffs.push(template.with_remaining(ward.expires.saturating_duration_since(Instant::now()).as_secs_f32()));
        }
        buffs.extend(self.state.fairy.buffs(target, self.state.clock));
        buffs
    }

    pub fn self_buffs(&self) -> Vec<StatusSnapshot> {
        let timers = &self.state.timers;
        let named_timers = [
            (status::RECITATION, timers.recitation),
            (status::EMERGENCY, timers.emergency),
            (status::SERAPHISM, self.state.fairy.seraphism_until),
            (status::SWIFT, timers.swift),
            (status::SURE, timers.surecast),
            (status::LUCID, timers.lucid),
            (status::BANEFUL_READY, timers.impact_ready),
        ];
        let mut buffs: Vec<_> = named_timers
            .into_iter()
            .map(|(s, until)| s.with_remaining(self.state.remaining(until)))
            .filter(|s| s.remaining_secs > 0.0)
            .collect();
        if let Some(player) = party::party_snapshot()[0] {
            buffs.extend(self.party_member_buffs(player.target));
        }
        if let Lifecycle::Dissipated { until, .. } = self.state.fairy.lifecycle {
            let remaining = self.state.remaining(until);
            if remaining > 0.0 {
                buffs.push(status::DISSIPATION.with_remaining(remaining));
            }
        }
        buffs
    }

    pub fn target_debuffs(&self, target: TargetHandleKey) -> Vec<StatusSnapshot> {
        let mut statuses: Vec<_> = self.dots.statuses(target).collect();
        let chain = self.chain.remaining(target);
        if chain > 0.0 {
            statuses.push(status::CHAIN.with_remaining(chain));
        }
        statuses
    }

    fn clear_session(&mut self, keep_recasts: bool) {
        self.cast = None;
        let previous = std::mem::take(&mut self.state);
        if keep_recasts {
            self.state.restore_recasts(&previous);
        }
        self.state.mp = previous.mp;
        self.state.fairy = previous.fairy;
        self.state.fairy.clear();
        self.dots = Dots::default();
        self.chain = Chain::default();
        self.soil_dome_active = false;
        self.reset_ground();
        party::set_active(false);
        clear_party_heals();
        party_list::clear_heal_target();
        anim_bridge::set_cast_slidecast_glide_allowed(false);
        anim_bridge::cancel_auto_face();
    }

    fn reset_ground(&mut self) {
        self.ground_aim = None;
        self.ground_point = None;
    }

    fn handle_ground_or_skill(
        &mut self,
        source: ActionSource,
        slot: u32,
        ctx: &mut JobServices<'_>,
    ) {
        if slot == 188 && self.ground_aim.is_some() {
            let Some(point) = self
                .ground_point
                .filter(|p| p.distance(ctx.game.player_pos) <= support::SOIL_RANGE)
            else {
                return;
            };
            let Some(prepared) = self.state.action(slot).and_then(|s| self.state.prepare(s)) else {
                self.reset_ground();
                return;
            };
            if self.cast.is_none() && !ctx.game.cast_hard_controlled && !ctx.game.is_dodging {
                self.reset_ground();
                self.state.start(prepared);
                self.release(prepared, source, Some(point), ctx);
            }
        } else {
            self.reset_ground();
            self.dispatch(source, slot, ctx);
        }
    }
}

impl JobPlugin for ScholarPlugin {
    fn id(&self) -> JobId {
        JobId::Scholar
    }
    fn name_cn(&self) -> &'static str {
        "学者"
    }
    fn dps_target(&self) -> er_ffxiv_core::combat::dummy::DpsTarget {
        use er_ffxiv_core::combat::dummy::DpsTarget;
        match self.settings().preset {
            ScholarPreset::SoloTactician => DpsTarget { label: "单人战术学者", low: 1.00, high: 1.10 },
            ScholarPreset::AshCommander => DpsTarget { label: "骨灰统帅", low: 0.75, high: 0.85 },
        }
    }
    fn matches_weapon(&self, wep_type: u16) -> bool {
        wep_type == WEP_TYPE_SEAL
    }

    fn ensure_assets_loaded(&mut self, ctx: &mut JobAssetContext<'_>) -> Result<(), String> {
        if self.cache.assets_loaded {
            return Ok(());
        }
        // A failed store may recover without replacing an already uploaded HUD.
        let now = std::time::Instant::now();
        if self.load_attempts >= 3 || self.retry_after.is_some_and(|when| now < when) {
            return Ok(());
        }
        self.load_attempts += 1;
        self.retry_after = Some(now + std::time::Duration::from_secs(5));
        if self.hud.is_none() {
            let manifest = hud::manifest();
            let atlas = match ffxiv_assets::load_hud_atlas_with_color_crops(
                ctx.ffxiv_root,
                &manifest,
                gauge::COLOR_CROPS,
            ) {
                Ok(atlas) => {
                    self.cache.asset_status = "HUD ready".into();
                    atlas
                },
                Err(error) => {
                    self.cache.asset_status = error;
                    PackedHudAtlas::synthetic_fallback(&manifest)
                }
            };
            let tex = ctx
                .render_context
                .load_texture(&atlas.rgba, atlas.width, atlas.height)
                .map_err(|error| format!("Scholar HUD upload: {error:?}"))?;
            self.cache.hud_uploads += 1;
            self.cache.exd_status = atlas.exd_status.clone();
            self.hud = Some((tex, atlas));
        }
        let action_ids: Vec<_> = actions::SKILLS
            .iter()
            .filter(|s| s.enabled && !Fairy::owns_player_media(s.id))
            .map(|s| s.id)
            .collect();
        let cast_entries: Vec<_> = actions::SKILLS
            .iter()
            .filter(|s| s.enabled && s.cast_ms > 0)
            .map(|s| (cast_media(s.id), s.id, s.label))
            .collect();
        if !self.vfx_ready {
            if ctx.avfx_store.is_none() {
                match AvfxAssetStore::open(ctx.ffxiv_root) {
                    Ok(store) => *ctx.avfx_store = Some(store),
                    Err(err) => self.cache.avfx_status = err,
                }
            }
            if let Some(store) = ctx.avfx_store.as_mut() {
                let summary = store.preload_caster_skills(&action_ids, &cast_entries, Some(28));
                let dome = store.load_direct_avfx(
                    cast_runtime::SOIL_DOME_MEDIA_ID,
                    cast_runtime::SOIL_DOME_AVFX_PATH,
                    "野战治疗阵穹顶",
                );
                self.cache.avfx_skills_loaded = summary.skills_loaded;
                self.cache.avfx_textures_decoded = summary.decoded_textures;
                self.vfx_ready = dome.is_ok();
                self.cache.avfx_status = format!("failed={:?} dome={:?}", summary.failed_skills, dome.err());
                ctx.avfx_player.prewarm_store_textures(store);
            }
        }
        if !self.audio_ready {
            if ctx.audio_store.is_none() {
                match ScdAudioStore::open(ctx.ffxiv_root) {
                    Ok(store) => *ctx.audio_store = Some(store),
                    Err(err) => self.cache.audio_status = err,
                }
            }
            if let Some(store) = ctx.audio_store.as_mut() {
                let summary = store.prewarm_caster_skills(&action_ids, &cast_entries);
                self.cache.audio_status = format!("failed={:?}", summary.failed_skills);
                self.cache.scd_clips_cached = store.cached_clip_count();
                self.cache.scd_decodes = store.decode_count();
                if let Some(engine) = ctx.audio_engine.as_ref() {
                    engine.update_cache_stats(store.cached_clip_count(), store.decode_count());
                }
                self.audio_ready = true;
            }
        }
        self.cache.assets_loaded = self.vfx_ready && self.audio_ready;
        Ok(())
    }

    fn release_dormant_assets(&mut self) {
        // The D3D12 atlas remains resident, as there is no per-job texture disposal API.
    }

    fn on_activate(&mut self, ctx: &mut JobServices<'_>) {
        self.quick_items = ctx.quick_items.clone();
        self.state.level = level_for_build(ctx.build);
        party::set_active(true);
        party::set_ally_damage_multiplier(self.settings().preset.ally_damage_multiplier());
        let config = match self.animation_assets {
            ScholarAnimationAssets::W12a => &anim::SCHOLAR_ANIM_CONFIG,
            ScholarAnimationAssets::W12b => anim::packed_anim_config(),
        };
        anim_bridge::set_active_job_config(Some(config));
        anim_bridge::set_cast_slidecast_glide_allowed(false);
    }

    fn seraphism_attire(&self) -> Option<SeraphismAttire> {
        Some(SeraphismAttire {
            timed: self.state.fairy.timed_attire_visible(self.state.clock),
            permanent: self.settings().permanent_seraphism_attire,
        })
    }

    fn on_deactivate(&mut self, ctx: &mut JobServices<'_>) {
        let had_cast = self.cast.is_some();
        self.stop_cast(false, ctx);
        ctx.avfx_player.clear_all();
        ctx.combat_engine.clear();
        if let Some(engine) = ctx.audio_engine {
            ctx.audio_scheduler.enter_dormancy(engine);
        } else {
            ctx.audio_scheduler.enter_dormancy(&SilentAudio);
        }
        if had_cast {
            anim_bridge::request_cancel_cast_anim();
        }
        anim_bridge::clear_active_job_config();
        self.clear_session(true);
    }

    fn tick_dormant(&mut self, dt: f32) {
        self.state.tick_dormant(dt);
    }

    fn on_world_exit(&mut self) {
        self.clear_session(false);
    }

    fn tick(&mut self, dt: f32, menu_or_loading: bool, ctx: &mut JobServices<'_>) {
        self.quick_items = ctx.quick_items.clone();
        if ctx.game.music.player_dead {
            self.stop_cast(false, ctx);
            self.state.fairy.clear();
            self.reset_ground();
            clear_party_heals();
            return;
        }
        if menu_or_loading || !dt.is_finite() || !ctx.game.player_pos.is_finite() {
            self.reset_ground();
            anim_bridge::set_cast_slidecast_glide_allowed(false);
            return;
        }
        if party::set_active(true) {
            party::set_ally_damage_multiplier(self.settings().preset.ally_damage_multiplier());
        }
        self.state.level = level_for_build(ctx.build);
        self.state.advance(dt, ctx.target.in_combat);
        self.chain.tick(dt);
        let frame = self.fairy_frame(ctx);
        let appearance = self.settings().fairy_appearance;
        self.state.fairy.set_appearance(appearance);
        self.state.fairy.tick(&frame, dt.max(0.0), &mut self.state.gauge, &mut |req| {
            enqueue_party_heal(req);
        });
        self.advance_cast(dt, ctx);
        if self.state.active(self.state.fairy.seraphism_until) {
            self.state.fairy.sync_reveal(self.state.clock, ctx.avfx_player.transition_reached_peak(37014));
        }
        if self.soil_dome_active && self.field_snapshot().is_none() {
            self.soil_dome_active = false;
            ctx.avfx_player
                .complete_skill_casts(cast_runtime::SOIL_DOME_MEDIA_ID);
        }
    }

    fn companion_render_state(&self) -> Option<CompanionRenderState> {
        self.state.fairy.render()
    }

    fn companion_vfx_link(&self) -> Option<CompanionVfxLink> {
        self.state.fairy.link()
    }

    fn drain_companion_vfx_events(&mut self) -> Vec<CompanionVfxEvent> {
        self.state.fairy.take_events()
    }

    fn ground_target_preview(&self, player_pos: Vec3) -> Option<GroundTargetPreview> {
        self.ground_aim.map(|_| GroundTargetPreview {
            action_id: 188,
            range: support::SOIL_RANGE,
            radius: support::SOIL_RADIUS,
            point: self.ground_point,
            in_range: self
                .ground_point
                .is_some_and(|p| p.distance(player_pos) <= support::SOIL_RANGE),
        })
    }

    fn update_ground_target(
        &mut self,
        available: bool,
        point: Option<Vec3>,
        _: &mut JobServices<'_>,
    ) {
        if available {
            self.ground_point = point;
        } else {
            self.reset_ground();
        }
    }

    fn on_player_roll(&mut self, ctx: &mut JobServices<'_>) {
        self.reset_ground();
        self.stop_cast(false, ctx);
    }

    fn dispatch_hotkey(&mut self, key: HotkeyInput, ctx: &mut JobServices<'_>) -> bool {
        if key.shift || key.ctrl || key.alt {
            return false;
        }
        if key.vk == 0x1b && self.ground_aim.is_some() {
            self.reset_ground();
            return true;
        }
        let kind = match key.vk {
            0xBD => QuickItemKind::CrimsonFlask,
            0xBB => QuickItemKind::CeruleanFlask,
            _ => return false,
        };
        ctx.quick_items
            .find_slot_by_kind(kind)
            .is_some_and(|slot| native_items::request_use_quick_slot(slot).is_ok())
    }

    fn hotbar_catalog(&self) -> [Option<HotbarAction>; SLOT_COUNT] {
        actions::hotbar()
    }

    fn hotbar_action_replacements(&self) -> &'static [(u32, u32)] {
        &[(16546, 16537), (37015, 16538), (37016, 16543)]
    }

    fn handle_hotbar_click(
        &mut self,
        source: ActionSource,
        click: HotbarClick,
        ctx: &mut JobServices<'_>,
    ) {
        match click {
            HotbarClick::SkillSlot { slot_key, .. } => {
                self.handle_ground_or_skill(source, slot_key, ctx)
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

    fn modify_damage_requests(&mut self, requests: &mut [DamageRequest]) {
        for request in requests {
            self.chain.apply_to_damage(request, &mut self.state);
        }
    }

    fn apply_combat_outputs(&mut self, output: &CombatStepOutput, ctx: &mut JobServices<'_>) {
        for &(target, ar, mult, action_id) in &output.dot_applications {
            self.dots.apply(target, ar, mult, action_id);
        }
        for ev in &output.hit_impacts {
            if ev.action_id == 167 {
                support::SupportCast::new(
                    ctx.control_mode,
                    ctx.game.player_pos,
                    self.settings().preset,
                )
                .energy_drain_heal();
            }
            ctx.audio_scheduler.confirm_cast_target_hit(ev.cast_id);
            if let Some(skill) = ctx
                .avfx_store
                .filter(|_| ctx.enable_avfx)
                .and_then(|s| s.get_skill(ev.action_id))
            {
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

    fn tick_dots(&mut self, dt: f32, menu_open: bool, target: TargetHandleKey) -> f32 {
        if !menu_open {
            self.dots.tick(dt, &self.chain, &mut self.state);
        }
        self.dots.remaining(target)
    }

    fn render_hud(
        &mut self,
        ui: &Ui,
        ctx: &mut JobRenderContext<'_>,
    ) -> Vec<(ActionSource, HotbarClick)> {
        hud::render(self, ui, ctx)
    }

    fn has_combat_settings(&self) -> bool {
        true
    }

    fn render_combat_settings(&self, ui: &Ui) {
        let mut settings = self.settings.lock().unwrap_or_else(|e| e.into_inner());
        ui.radio_button(
            "单人战术学者",
            &mut settings.preset,
            ScholarPreset::SoloTactician,
        );
        ui.same_line();
        ui.radio_button(
            "骨灰统帅",
            &mut settings.preset,
            ScholarPreset::AshCommander,
        );
        ui.same_line();
        ui.checkbox("野战治疗阵地面瞄准", &mut settings.ground_aim);
        ui.same_line();
        ui.checkbox("简易学者量谱", &mut settings.simple_gauge);
        ui.text("小仙女外观");
        ui.same_line();
        ui.radio_button("朝日 (Eos)", &mut settings.fairy_appearance, FairyForm::Eos);
        ui.same_line();
        ui.radio_button("夕月 (Selene)", &mut settings.fairy_appearance, FairyForm::Selene);
        ui.checkbox(
            "常驻穿戴炽天白金天使长袍 (e8101)",
            &mut settings.permanent_seraphism_attire,
        );
        party::set_ally_damage_multiplier(settings.preset.ally_damage_multiplier());
    }

    fn render_debug_panel(
        &mut self,
        ui: &Ui,
        _: &mut JobDebugContext<'_>,
    ) -> Vec<(ActionSource, HotbarClick)> {
        ui.text(self.telemetry_summary());
        ui.text_wrapped(format!("HUD {} | AVFX {} | SCD {} | attempts {}/3",
            self.cache.asset_status, self.cache.avfx_status, self.cache.audio_status, self.load_attempts));
        Vec::new()
    }

    fn job_mp_override(&self) -> Option<(u32, u32)> {
        Some((self.state.mp, MAX_MP))
    }

    fn shared_hud_atlas(&self) -> Option<(TextureId, &PackedHudAtlas)> {
        self.hud.as_ref().map(|(tex, atlas)| (*tex, atlas))
    }

    fn assets_loaded(&self) -> bool {
        self.cache.assets_loaded
    }

    fn cache_stats(&self) -> JobCacheStats {
        self.cache.clone()
    }

    fn telemetry_summary(&self) -> String {
        let gauge = self.gauge_snapshot();
        format!(
            "SCH MP={}/{} AF={} FG={} casting={}",
            gauge.mp,
            MAX_MP,
            gauge.aetherflow_stacks,
            gauge.faerie_gauge,
            self.cast.is_some()
        )
    }
}
