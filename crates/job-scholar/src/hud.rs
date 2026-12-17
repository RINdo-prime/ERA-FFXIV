use er_ffxiv_core::ffxiv_assets::{ActionCatalogEntry, HudAtlasManifest, HudSprite};
use er_ffxiv_core::hud::cast_bar::{self, PlayerCastBarView};
use er_ffxiv_core::hud::hotbar::HoverTarget;
use er_ffxiv_core::hud::self_buff_bar::{draw_self_buff_row, SelfBuffEntry};
use er_ffxiv_core::hud::target_bar::{self, TargetDebuffDisplay};
use er_ffxiv_core::hud::{hotbar, tooltip, HotbarClick, HotbarSlotView, JobHudSnapshot};
use er_ffxiv_core::keybinds::SLOT_COUNT;
use er_ffxiv_core::plugin::{ActionSource, JobRenderContext};
use imgui::Ui;

use super::{actions, gauge, status, support, ScholarPlugin};

fn status_sprite(id: u32) -> HudSprite {
    HudSprite::Custom(id)
}

pub(super) fn manifest() -> HudAtlasManifest {
    HudAtlasManifest {
        actions: actions::SKILLS
            .iter()
            .map(|s| ActionCatalogEntry {
                action_id: s.id,
                fallback_icon_id: s.icon_id,
                fallback_name_cn: s.label,
                fallback_category_cn: if s.gcd { "魔法" } else { "能力" },
                cast_secs: s.cast_ms as f32 / 1000.0,
                recast_secs: s.recast_ms as f32 / 1000.0,
                cost_text: match (s.mp, s.aetherflow) {
                    (_, true) => "1 以太超流",
                    (200, _) => "200 MP",
                    (300, _) => "300 MP",
                    (400, _) => "400 MP",
                    (900, _) => "900 MP",
                    _ => "",
                },
                prefer_fallback_on_placeholder: false,
            })
            .collect(),
        status_icons: status::ALL
            .iter()
            .map(|s| (status_sprite(s.status_id), s.icon_id))
            .collect(),
        job_sheets: gauge::SHEETS.to_vec(),
    }
}

pub(super) fn render(
    job: &ScholarPlugin,
    ui: &Ui,
    ctx: &mut JobRenderContext<'_>,
) -> Vec<(ActionSource, HotbarClick)> {
    let Some((tex, atlas)) = &job.hud else {
        return Vec::new();
    };
    let tex = *tex;
    let debuffs: Vec<_> = job
        .target_debuffs(ctx.target.handle)
        .into_iter()
        .map(|s| TargetDebuffDisplay {
            sprite: status_sprite(s.status_id),
            label_cn: s.label_cn,
            remaining_secs: s.remaining_secs,
            status_id: Some(s.status_id),
            fallback_desc_cn: None,
        })
        .collect();
    target_bar::render_target_overhead_cursor(
        ui,
        tex,
        atlas,
        ctx.target,
        ctx.target_overhead_screen,
        ctx.layout,
        ctx.time_secs,
    );
    let hovered_debuff = target_bar::render_target_bar(
        ui,
        tex,
        atlas,
        ctx.target,
        &debuffs,
        ctx.show_target_positional_badge,
        ctx.target_hp_trail_fraction,
        ctx.layout,
        ctx.time_secs,
        ctx.mode,
    );
    if hovered_debuff.is_some() {
        *ctx.any_hud_hovered = true;
    }
    if let Some(target_cast) = ctx.active_target_cast.as_ref() {
        cast_bar::render_target_cast_bar(ui, tex, atlas, target_cast, ctx.layout, ctx.time_secs);
    }
    let buffs: Vec<_> = job
        .self_buffs()
        .into_iter()
        .map(|s| SelfBuffEntry {
            sprite: status_sprite(s.status_id),
            remaining_secs: s.remaining_secs,
            stacks: None,
            accent: [0.84, 0.97, 1.0, 1.0],
            status_id: Some(s.status_id),
            fallback_name_cn: Some(s.label_cn),
            fallback_desc_cn: None,
        })
        .collect();
    let hovered_buff =
        draw_self_buff_row(ui, "##scholar_self_buffs", tex, atlas, ctx.layout, &buffs, ctx.mode);
    if hovered_buff.is_some() {
        *ctx.any_hud_hovered = true;
    }

    let gauge_snap = job.gauge_snapshot();
    let dl = ui.get_background_draw_list();
    gauge::draw(
        ui,
        &dl,
        atlas,
        tex,
        ctx.layout.job_gauge_safe_region(),
        ctx.layout.quick_item_bar,
        ctx.layout.scale * ctx.layout.desktop_scale,
        &gauge_snap,
        job.settings().simple_gauge,
        ctx.time_secs,
    );

    if let Some(cast) = &job.cast {
        let duration = cast.prepared.cast_secs;
        let skill = cast.prepared.skill;
        let title = if cast.in_slidecast() {
            format!("{} [滑步]", skill.label)
        } else {
            skill.label.to_owned()
        };
        let view = PlayerCastBarView {
            action_id: skill.id,
            title: &title,
            elapsed: cast.elapsed,
            duration,
            progress: (cast.elapsed / duration).clamp(0.0, 1.0),
            interrupt_flash_remaining: 0.0,
            interrupt_label: "",
            is_casting: true,
            cyan_style: true,
        };
        *ctx.any_hud_hovered |=
            cast_bar::render_player_cast_bar(ui, tex, atlas, &view, ctx.layout, ctx.time_secs);
    }
    let mut snapshot = JobHudSnapshot {
        quick_items: job.quick_items.clone(),
        gcd_remaining: job.state.gcd(),
        gcd_total: 2.5,
        ..JobHudSnapshot::default()
    };
    for index in 0..SLOT_COUNT {
        let Some(slot) = ctx.hotbar_profile.actions[index] else {
            continue;
        };
        let Some(skill) = job.state.action(slot) else {
            continue;
        };
        let (mp, stack) = job.state.cost(skill);
        let lb_short = support::lb_tier(skill.id).is_some_and(|tier| ctx.limit_break.tier != tier);
        let stack_short = stack && job.state.stacks == 0;
        let gauge_short = skill.id == 7437 && gauge_snap.faerie_gauge < 10;
        let resource_short = job.state.mp < mp || stack_short || lb_short || gauge_short;
        let locked = !skill.enabled || job.state.level < skill.level;
        let lock_text = if !skill.enabled {
            Some("W12c".to_owned())
        } else if locked {
            Some(format!("Lv.{}", skill.level))
        } else {
            None
        };
        let row = match index / 12 {
            0 => &mut snapshot.row_extra,
            1 => &mut snapshot.row_top,
            _ => &mut snapshot.row_bottom,
        };
        row[index % 12] = Some(HotbarSlotView {
            slot_key: slot,
            effective_action_id: skill.id,
            effective_name_cn: skill.label,
            hotkey: ctx.hotbar_profile.keys[index]
                .map(|key| key.label(true))
                .unwrap_or_default(),
            is_gcd: skill.gcd,
            usable: job.cast.is_none() && !resource_short && job.state.prepare(skill).is_some(),
            combo_highlighted: false,
            proc_highlighted: (skill.id == 37012
                && job.state.active(job.state.timers.impact_ready))
                || (skill.mp > 0 && mp == 0)
                || (skill.aetherflow && !stack),
            queued: skill.id == 188 && job.ground_aim.is_some(),
            cooldown_remaining: job.state.cooldown(skill),
            cooldown_total: skill.recast_ms as f32 / 1000.0,
            charges: if skill.id == 16546 { job.state.fairy.charges() } else { 0 },
            max_charges: if skill.id == 16546 { 2 } else { 0 },
            resource_cost: mp,
            resource_short,
            resource_short_status: if stack_short {
                Some("需要以太超流".into())
            } else if lb_short {
                Some("极限技量谱未达此级".into())
            } else if gauge_short {
                Some("需要 10 点异想以太".into())
            } else {
                None
            },
            locked,
            unlock_requirement_text: lock_text.clone(),
            lock_badge_text: lock_text,
        });
    }
    let out = hotbar::render_hotbars(
        ui,
        tex,
        atlas,
        &snapshot,
        ctx.layout,
        ctx.mode,
        ctx.show_debug,
        ctx.time_secs,
        ctx.hotbar_editor_open,
    );
    *ctx.hotbar_move = out.move_skill;
    *ctx.any_hud_hovered |= out.any_hud_hovered;
    *ctx.toggle_mode |= out.toggle_mode_clicked;
    *ctx.toggle_debug |= out.toggle_debug_clicked;
    let active_hover = out
        .hovered_target
        .or_else(|| hovered_buff.map(HoverTarget::Status))
        .or_else(|| hovered_debuff.map(HoverTarget::Status));
    if let Some(ref hovered) = active_hover {
        tooltip::render_hover_tooltip(ui, tex, atlas, ctx.layout, hovered);
    }
    out.clicks
}
