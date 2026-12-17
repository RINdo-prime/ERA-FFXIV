mod actions;
mod fray;
mod gauge;
mod hud;
mod runtime;
mod snapshot;
mod state;

#[cfg(test)]
mod balance_tests;
#[cfg(test)]
mod gauge_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod w13b_r1_tests;
#[cfg(test)]
mod w13b_r2_tests;

use er_ffxiv_core::anim_bridge;
use er_ffxiv_core::audio::cache::ScdAudioStore;
use er_ffxiv_core::avfx::loader::AvfxAssetStore;
use er_ffxiv_core::combat::geometry::CombatStepOutput;
use er_ffxiv_core::combat::target::TargetHandleKey;
use er_ffxiv_core::combat::{combat_pacing, party, tank, world_scan};
use er_ffxiv_core::companion::{CompanionRenderState, CompanionVfxEvent};
use er_ffxiv_core::ffxiv_assets::{load_hud_atlas_with_color_crops, PackedHudAtlas};
use er_ffxiv_core::hud::HotbarClick;
use er_ffxiv_core::keybinds::{HotbarAction, SLOT_COUNT};
use er_ffxiv_core::native_items::{self, QuickItemKind};
use er_ffxiv_core::plugin::{
    ActionSource, HotkeyInput, JobAssetContext, JobCacheStats, JobDebugContext, JobId, JobPlugin,
    JobRenderContext, JobServices,
};
use er_ffxiv_core::weapon_detect::WEP_TYPE_GREATSWORD;
use imgui::{TextureId, Ui};
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::{Duration, Instant};

use actions::{action, ACTIONS, ANIMATION};
pub use actions::{LB_LOOP_SLOT, LB_START_SLOT, POSE_BINDINGS, RESERVED_SLOTS, SLOT_BINDINGS};
pub use er_ffxiv_core::combat::tank::{
    DarkKnightHudSnapshot, DarkKnightPreset, DarkKnightStatusSnapshot,
};
pub use runtime::FieldPlacement as SaltedEarthPlacement;
use runtime::{
    FieldPlacement, SALTED_EARTH_FIELD_AVFX_PATH, SALTED_EARTH_FIELD_MEDIA_ID, SUSTAIN_ACTIONS,
};
use state::{State, MAX_MP};

pub struct DarkKnightPlugin {
    hud: Option<(TextureId, PackedHudAtlas)>,
    cache: JobCacheStats,
    vfx_ready: bool,
    audio_ready: bool,
    retry_after: Option<Instant>,
    state: State,
    fray: fray::FrayCompanion,
    field: Option<FieldPlacement>,
    lb_released_tier: Option<u8>,
    combat_settings: AtomicU8,
    live: bool,
    quick_items: er_ffxiv_core::native_items::QuickBarSnapshot,
}

impl Default for DarkKnightPlugin {
    fn default() -> Self {
        Self {
            hud: None,
            cache: JobCacheStats::default(),
            vfx_ready: false,
            audio_ready: false,
            retry_after: None,
            state: State::default(),
            fray: fray::FrayCompanion::default(),
            field: None,
            lb_released_tier: None,
            combat_settings: AtomicU8::new(0),
            live: false,
            quick_items: Default::default(),
        }
    }
}

impl DarkKnightPlugin {
    fn settings(&self) -> (DarkKnightPreset, bool) {
        let mask = self.combat_settings.load(Ordering::Relaxed);
        let preset = if mask & 1 == 0 {
            DarkKnightPreset::Solo
        } else {
            DarkKnightPreset::MainTank
        };
        (preset, mask & 2 != 0)
    }

    pub fn set_combat_settings(&self, preset: DarkKnightPreset, classic_plunge: bool) {
        let simple_bit = self.combat_settings.load(Ordering::Relaxed) & 4;
        self.combat_settings.store(
            u8::from(preset == DarkKnightPreset::MainTank)
                | (u8::from(classic_plunge) << 1)
                | simple_bit,
            Ordering::Relaxed,
        );
    }

    pub fn simple_gauge(&self) -> bool {
        self.combat_settings.load(Ordering::Relaxed) & 4 != 0
    }

    pub fn set_simple_gauge(&self, simple: bool) {
        if simple {
            self.combat_settings.fetch_or(4, Ordering::Relaxed);
        } else {
            self.combat_settings.fetch_and(!4, Ordering::Relaxed);
        }
    }

    fn has_dark_arts(&self) -> bool {
        self.live && tank::dark_arts_active()
    }

    fn sync_settings(&mut self) {
        (self.state.preset, self.state.plunge) = self.settings();
        if self.live {
            tank::set_preset(self.state.preset);
        }
    }

    fn sync_level(&mut self, build: &er_ffxiv_core::combat::build_stats::PlayerBuildSnapshot) {
        self.state.level = state::level_for_build(build);
    }

    fn clear_transient(&mut self) {
        if self.live {
            party::set_active(false);
            tank::clear();
            combat_pacing::clear_all_temp_combat_effects();
            self.live = false;
        }
        self.state.clear_transient();
        self.fray.clear();
        self.field = None;
        self.lb_released_tier = None;
    }

    fn resolve_fray_target(&self, ctx: &JobServices<'_>) -> Option<fray::FrayTarget> {
        if ctx.target.has_active_target() && ctx.target.is_alive && ctx.target.distance <= 25.0 {
            return Some(fray::FrayTarget {
                handle: ctx.target.handle,
                world_pos: ctx.target.world_pos,
                center_pos: ctx.target.center_pos,
                capsule_radius: ctx.target.capsule_radius,
            });
        }
        if !self.live {
            return None;
        }
        let (_, mount) = world_scan::read_player_combat_baseline();
        let enemies =
            world_scan::scan_hostile_targets(ctx.game.player_pos, 20.0, ctx.target.handle, mount);
        enemies
            .into_iter()
            .filter(|e| e.hp > 0)
            .min_by(|a, b| {
                a.pos
                    .distance_squared(ctx.game.player_pos)
                    .partial_cmp(&b.pos.distance_squared(ctx.game.player_pos))
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|e| fray::FrayTarget {
                handle: e.handle,
                world_pos: e.pos,
                center_pos: e.center_pos(),
                capsule_radius: e.radius,
            })
    }
}

impl JobPlugin for DarkKnightPlugin {
    fn id(&self) -> JobId {
        JobId::DarkKnight
    }
    fn name_cn(&self) -> &'static str {
        "暗黑骑士"
    }
    fn dps_target(&self) -> er_ffxiv_core::combat::dummy::DpsTarget {
        use er_ffxiv_core::combat::dummy::DpsTarget;
        match self.settings().0 {
            DarkKnightPreset::Solo => DpsTarget {
                label: "孤高暗骑",
                low: 1.05,
                high: 1.20,
            },
            DarkKnightPreset::MainTank => DpsTarget {
                label: "铁壁主坦",
                low: 0.85,
                high: 0.95,
            },
        }
    }
    fn matches_weapon(&self, weapon_type: u16) -> bool {
        weapon_type == WEP_TYPE_GREATSWORD
    }

    fn ensure_assets_loaded(&mut self, ctx: &mut JobAssetContext<'_>) -> Result<(), String> {
        let now = Instant::now();
        if self.cache.assets_loaded || self.retry_after.is_some_and(|until| now < until) {
            return Ok(());
        }
        self.retry_after = Some(now + Duration::from_secs(5));
        if self.hud.is_none() {
            let manifest = actions::manifest();
            let atlas = match load_hud_atlas_with_color_crops(
                ctx.ffxiv_root,
                &manifest,
                gauge::COLOR_CROPS,
            ) {
                Ok(atlas) => {
                    self.cache.asset_status = "HUD ready".into();
                    atlas
                }
                Err(error) => {
                    self.cache.asset_status = error;
                    PackedHudAtlas::synthetic_fallback(&manifest)
                }
            };
            let texture = ctx
                .render_context
                .load_texture(&atlas.rgba, atlas.width, atlas.height)
                .map_err(|err| format!("Dark Knight HUD upload: {err:?}"))?;
            self.cache.hud_uploads += 1;
            self.cache.exd_status = atlas.exd_status.clone();
            self.hud = Some((texture, atlas));
        }
        if !self.vfx_ready {
            if ctx.avfx_store.is_none() {
                match AvfxAssetStore::open(ctx.ffxiv_root) {
                    Ok(store) => *ctx.avfx_store = Some(store),
                    Err(err) => self.cache.avfx_status = err,
                }
            }
            if let Some(store) = ctx.avfx_store.as_mut() {
                let action_ids = ACTIONS
                    .iter()
                    .filter(|skill| skill.anim_id != 0)
                    .map(|skill| skill.hit.action_id)
                    .collect::<Vec<_>>();
                let summary = store.preload_caster_skills(&action_ids, &[], Some(32));
                let field = store.load_direct_avfx(
                    SALTED_EARTH_FIELD_MEDIA_ID,
                    SALTED_EARTH_FIELD_AVFX_PATH,
                    "腐秽大地领域",
                );
                // Best-effort prewarm for Fray ambient aura, pop/depop VFX, and exclusive 36933 Disesteem TMB.
                let _ = store.load_cached_direct_avfx(fray::FRAY_AMBIENT_AVFX);
                let _ = store.load_tmb_skill(fray::FRAY_POP_TMB_KEY, None, fray::FRAY_POP_AVFX);
                let _ = store.load_tmb_skill(fray::FRAY_DEPOP_TMB_KEY, None, fray::FRAY_DEPOP_AVFX);
                if let Some(finisher) = fray::FRAY_COMBO.last() {
                    let _ = store.load_tmb_skill(
                        finisher.release_tmb,
                        finisher.hit_tmb,
                        finisher.avfx_paths,
                    );
                }
                self.cache.avfx_skills_loaded = summary.skills_loaded;
                self.cache.avfx_textures_decoded = summary.decoded_textures;
                self.vfx_ready = summary.failed_skills.is_empty() && field.is_ok();
                self.cache.avfx_status = format!("failed={:?} field={:?}", summary.failed_skills, field.err());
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
                let action_ids = ACTIONS
                    .iter()
                    .filter(|skill| skill.anim_id != 0)
                    .map(|skill| skill.hit.action_id)
                    .collect::<Vec<_>>();
                let summary = store.prewarm_skills(&action_ids, &[]);
                let _ = store.load_tmb_audio(fray::FRAY_POP_TMB_KEY, None, fray::FRAY_POP_SCD);
                let _ = store.load_tmb_audio(fray::FRAY_DEPOP_TMB_KEY, None, fray::FRAY_DEPOP_SCD);
                if let Some(finisher) = fray::FRAY_COMBO.last() {
                    let _ = store.load_tmb_audio(
                        finisher.release_tmb,
                        finisher.hit_tmb,
                        finisher.scd_paths,
                    );
                }
                self.cache.scd_clips_cached = store.cached_clip_count();
                self.cache.scd_decodes = store.decode_count();
                self.cache.audio_status = format!("{:?}", summary.failed_skills);
                self.audio_ready = summary.failed_skills.is_empty();
                if let Some(engine) = ctx.audio_engine.as_ref() {
                    engine.update_cache_stats(store.cached_clip_count(), store.decode_count());
                }
            }
        }
        self.cache.assets_loaded = self.vfx_ready && self.audio_ready;
        Ok(())
    }

    fn release_dormant_assets(&mut self) {}

    fn on_activate(&mut self, ctx: &mut JobServices<'_>) {
        self.quick_items = ctx.quick_items.clone();
        self.sync_settings();
        self.sync_level(ctx.build);
        anim_bridge::set_active_job_config(Some(&ANIMATION));
    }

    fn on_deactivate(&mut self, ctx: &mut JobServices<'_>) {
        if let Some(audio) = ctx.audio_engine {
            ctx.audio_scheduler.clear(audio);
        }
        ctx.avfx_player.clear_all();
        ctx.combat_engine.clear();
        anim_bridge::cancel_auto_face();
        anim_bridge::clear_active_job_config();
        self.clear_transient();
    }

    fn on_world_exit(&mut self) {
        self.clear_transient();
        self.state.clear_all_recasts();
    }

    fn tick_dormant(&mut self, dt: f32) {
        self.state.advance(dt);
    }

    fn tick(&mut self, dt: f32, menu_or_loading: bool, ctx: &mut JobServices<'_>) {
        self.quick_items = ctx.quick_items.clone();
        if !ctx.game.in_world
            || ctx.game.loading_or_cutscene
            || ctx.game.music.player_dead
            || ctx.game.is_sitting_at_grace
        {
            self.clear_transient();
            ctx.combat_engine.clear();
            ctx.avfx_player.clear_companion_effects();
            ctx.avfx_player.cancel_skill_casts(3639);
            ctx.avfx_player
                .cancel_skill_casts(SALTED_EARTH_FIELD_MEDIA_ID);
            return;
        }
        if menu_or_loading {
            return;
        }
        self.sync_settings();
        self.sync_level(ctx.build);
        self.state.advance(dt);
        if combat_pacing::allows_party_effects() {
            if !self.live || !tank::is_active() {
                if self.live {
                    self.clear_transient();
                }
                tank::activate(SUSTAIN_ACTIONS);
                tank::set_preset(self.state.preset);
                party::set_active(true);
                self.live = true;
            }
            for reward in tank::drain_hit_rewards() {
                self.state.confirm_hit(reward);
            }
        } else if self.live {
            self.clear_transient();
        }
        if self.state.field_remaining() == 0 && self.field.take().is_some() {
            ctx.avfx_player
                .complete_skill_casts(SALTED_EARTH_FIELD_MEDIA_ID);
        }
        if self.fray.is_active() {
            let fray_target = self.resolve_fray_target(ctx);
            let dispatches =
                self.fray
                    .tick(dt, ctx.game.player_pos, ctx.player_forward, fray_target);
            let dmg_mult = self.state.fray_damage_mult();
            for dispatch in dispatches {
                if dispatch.step.hit_profile.base_potency > 0 {
                    let cast_id = ctx.next_fallback_cast_id();
                    let locked = dispatch.target.map(|t| (t.handle, t.center_pos));
                    ctx.combat_engine.register_cast(
                        cast_id,
                        dispatch.step.hit_profile,
                        false,
                        false,
                        dmg_mult,
                        ctx.baseline_ar,
                        dispatch.origin,
                        dispatch.forward,
                        locked,
                    );
                    ctx.combat_engine
                        .bind_companion_origin(cast_id, dispatch.origin, dispatch.forward);
                }
            }
        }
    }

    fn companion_render_state(&self) -> Option<CompanionRenderState> {
        self.fray.render_state()
    }

    fn drain_companion_vfx_events(&mut self) -> Vec<CompanionVfxEvent> {
        self.fray.drain_events()
    }

    fn dispatch_hotkey(&mut self, key: HotkeyInput, ctx: &mut JobServices<'_>) -> bool {
        if key.shift || key.ctrl || key.alt {
            return false;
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
        const BAR: [u32; SLOT_COUNT] = [
            3629, 7531, 3634, 36927, 7393, 25754, 16471, 3638, 7548, 197, 198, 4241, 3621, 16468,
            7391, 16469, 3641, 3639, 25757, 16472, 36932, 7535, 7538, 7540, 3617, 16470, 3623,
            3632, 3624, 7392, 7390, 3643, 36926, 7533, 0, 0,
        ];
        BAR.map(|id| {
            action(id).map(|skill| HotbarAction {
                id: skill.hit.action_id,
                name: skill.hit.label,
            })
        })
    }

    fn hotbar_action_replacements(&self) -> &'static [(u32, u32)] {
        &[
            (16466, 16469),
            (16467, 16470),
            (3625, 7390),
            (3636, 36927),
            (32067, 3629),
            (3640, 36926),
            (36928, 7392),
            (36929, 7392),
            (36930, 7392),
            (36931, 7391),
            (25755, 3639),
            (25756, 3639),
        ]
    }

    fn handle_hotbar_click(
        &mut self,
        source: ActionSource,
        click: HotbarClick,
        ctx: &mut JobServices<'_>,
    ) {
        let item_slot = match click {
            HotbarClick::SkillSlot { slot_key, .. } => {
                self.use_action(slot_key, source, ctx);
                return;
            }
            HotbarClick::NativeQuickItemSlot(slot) => Some(slot),
            HotbarClick::NativeQuickItemKind(kind) => ctx.quick_items.find_slot_by_kind(kind),
        };
        if let Some(slot) = item_slot {
            let _ = native_items::request_use_quick_slot(slot);
        }
    }

    fn apply_combat_outputs(&mut self, output: &CombatStepOutput, ctx: &mut JobServices<'_>) {
        for impact in &output.hit_impacts {
            ctx.audio_scheduler.confirm_cast_target_hit(impact.cast_id);
            if let Some(vfx) = ctx
                .avfx_store
                .filter(|_| ctx.enable_avfx)
                .and_then(|s| s.get_skill(impact.action_id))
            {
                ctx.avfx_player.spawn_hit_impact_vfx(
                    &vfx,
                    None,
                    impact.hit_ground_pos,
                    impact.capsule_height,
                    impact.hit_dir,
                    impact.segment_idx,
                    impact.total_segments,
                );
            }
        }
    }

    fn render_hud(
        &mut self,
        ui: &Ui,
        ctx: &mut JobRenderContext<'_>,
    ) -> Vec<(ActionSource, HotbarClick)> {
        hud::render(self, ui, ctx)
    }

    fn render_debug_panel(
        &mut self,
        ui: &Ui,
        _: &mut JobDebugContext<'_>,
    ) -> Vec<(ActionSource, HotbarClick)> {
        ui.text(self.telemetry_summary());
        Vec::new()
    }

    fn has_combat_settings(&self) -> bool {
        true
    }

    fn render_combat_settings(&self, ui: &Ui) {
        let (preset, mut classic_plunge) = self.settings();
        let mut simple_gauge = self.simple_gauge();
        let mut selected = usize::from(preset == DarkKnightPreset::MainTank);
        ui.combo_simple_string("定位##drk_preset", &mut selected, &["孤高暗骑", "铁壁主坦"]);
        ui.checkbox("使用经典跳斩##drk_plunge", &mut classic_plunge);
        ui.same_line();
        ui.checkbox("简易暗黑骑士量谱##drk_simple_gauge", &mut simple_gauge);
        let preset = if selected == 1 {
            DarkKnightPreset::MainTank
        } else {
            DarkKnightPreset::Solo
        };
        self.set_combat_settings(preset, classic_plunge);
        self.set_simple_gauge(simple_gauge);
        let hint = match preset {
            DarkKnightPreset::Solo => {
                "孤高暗骑: 1.05–1.20× 原版大剑输出 · 至黑之夜 25% MaxHP"
            }
            DarkKnightPreset::MainTank => {
                "铁壁主坦: 0.85–0.95× 输出 · 15% 减伤 · 至黑之夜 35% MaxHP · 1.5× 仇恨/高韧性"
            }
        };
        ui.text_disabled(hint);
    }

    fn job_mp_override(&self) -> Option<(u32, u32)> {
        Some((self.state.mp, MAX_MP))
    }
    fn darkknight_hud_snapshot(&self, target: TargetHandleKey) -> Option<DarkKnightHudSnapshot> {
        Some(self.hud_snapshot(target))
    }
    fn shared_hud_atlas(&self) -> Option<(TextureId, &PackedHudAtlas)> {
        self.hud.as_ref().map(|(texture, atlas)| (*texture, atlas))
    }
    fn assets_loaded(&self) -> bool {
        self.cache.assets_loaded
    }
    fn cache_stats(&self) -> JobCacheStats {
        self.cache.clone()
    }
    fn telemetry_summary(&self) -> String {
        let hud = self.hud_snapshot(TargetHandleKey::EMPTY);
        format!(
            "暗黑骑士 · MP {}/{} · 暗黑 {:.1}s · 暗血 {}",
            self.state.mp,
            MAX_MP,
            hud.darkside_remaining_ms as f32 / 1000.0,
            hud.blood
        )
    }
}
