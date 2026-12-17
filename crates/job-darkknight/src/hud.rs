use er_ffxiv_core::ffxiv_assets::HudSprite;
use er_ffxiv_core::hud::cast_bar;
use er_ffxiv_core::hud::hotbar::HoverTarget;
use er_ffxiv_core::hud::self_buff_bar::{draw_self_buff_row, SelfBuffEntry};
use er_ffxiv_core::hud::target_bar::{self, TargetDebuffDisplay};
use er_ffxiv_core::hud::{hotbar, tooltip, HotbarClick, HotbarSlotView, JobHudSnapshot};
use er_ffxiv_core::plugin::{ActionSource, JobRenderContext};
use imgui::Ui;

use super::actions::Effect;
use super::gauge;
use crate::DarkKnightPlugin;

fn debuff_label(status_id: u32) -> &'static str {
    match status_id {
        1193 => "雪仇",
        9 => "减速",
        2 => "眩晕",
        _ => "减益",
    }
}

fn buff_accent(status_id: u32) -> [f32; 4] {
    match status_id {
        810 | 811 => [1.0, 0.45, 0.48, 1.0],
        3255 => [0.76, 0.98, 0.84, 1.0],
        1178 | 752 => [0.96, 0.68, 1.0, 1.0],
        _ => [0.92, 0.86, 1.0, 1.0],
    }
}

pub(super) fn render(
    job: &DarkKnightPlugin,
    ui: &Ui,
    ctx: &mut JobRenderContext<'_>,
) -> Vec<(ActionSource, HotbarClick)> {
    let Some((texture, atlas)) = &job.hud else {
        return Vec::new();
    };
    let texture = *texture;
    let snap = job.hud_snapshot(ctx.target.handle);
    let debuffs: Vec<_> = snap
        .target_debuffs
        .iter()
        .map(|s| TargetDebuffDisplay {
            sprite: HudSprite::Custom(s.status_id),
            label_cn: debuff_label(s.status_id),
            remaining_secs: s.remaining_secs.unwrap_or(0.0),
            status_id: Some(s.status_id),
            fallback_desc_cn: None,
        })
        .collect();
    target_bar::render_target_overhead_cursor(
        ui,
        texture,
        atlas,
        ctx.target,
        ctx.target_overhead_screen,
        ctx.layout,
        ctx.time_secs,
    );
    let hovered_debuff = target_bar::render_target_bar(
        ui,
        texture,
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
        cast_bar::render_target_cast_bar(
            ui,
            texture,
            atlas,
            target_cast,
            ctx.layout,
            ctx.time_secs,
        );
    }
    let buffs: Vec<_> = snap
        .player_buffs
        .iter()
        .map(|s| SelfBuffEntry {
            sprite: HudSprite::Custom(s.status_id),
            remaining_secs: s.remaining_secs.unwrap_or(f32::INFINITY),
            stacks: (s.stacks > 0).then_some(s.stacks),
            accent: buff_accent(s.status_id),
            status_id: Some(s.status_id),
            fallback_name_cn: None,
            fallback_desc_cn: None,
        })
        .collect();
    let hovered_buff = draw_self_buff_row(
        ui,
        "##darkknight_self_buffs",
        texture,
        atlas,
        ctx.layout,
        &buffs,
        ctx.mode,
    );
    if hovered_buff.is_some() {
        *ctx.any_hud_hovered = true;
    }

    let dl = ui.get_background_draw_list();
    gauge::draw(
        ui,
        &dl,
        atlas,
        texture,
        ctx.layout.job_gauge_safe_region(),
        ctx.layout.quick_item_bar,
        ctx.layout.scale * ctx.layout.desktop_scale,
        &snap,
        job.simple_gauge(),
        ctx.time_secs,
    );

    let mut view = JobHudSnapshot {
        quick_items: job.quick_items.clone(),
        gcd_remaining: job.state.gcd_remaining() as f32 / 1000.0,
        ..JobHudSnapshot::default()
    };
    for (index, slot) in ctx.hotbar_profile.actions.iter().copied().enumerate() {
        let Some((slot_key, skill)) =
            slot.and_then(|id| job.state.resolve(id).map(|skill| (id, skill)))
        else {
            continue;
        };
        let availability = job.state.availability(skill, job.has_dark_arts());
        let resource_short =
            job.state.mp < availability.mp_cost || job.state.blood < availability.blood_cost;
        let recast_ready = if availability.max_charges > 0 {
            availability.charges > 0
        } else {
            availability.remaining_ms == 0
        };
        let lb_ready = match skill.effect {
            Effect::LimitBreak(tier) => ctx.limit_break.tier == tier,
            _ => true,
        };
        let row = match index / 12 {
            0 => &mut view.row_extra,
            1 => &mut view.row_top,
            _ => &mut view.row_bottom,
        };
        row[index % 12] = Some(HotbarSlotView {
            slot_key,
            effective_action_id: skill.hit.action_id,
            effective_name_cn: skill.hit.label,
            hotkey: ctx.hotbar_profile.keys[index]
                .map(|key| key.label(true))
                .unwrap_or_default(),
            is_gcd: skill.gcd,
            usable: recast_ready
                && !resource_short
                && !availability.locked
                && !availability.gated
                && lb_ready,
            cooldown_remaining: availability.remaining_ms as f32 / 1000.0,
            cooldown_total: skill.recast_ms as f32 / 1000.0,
            resource_cost: if availability.mp_cost > 0 {
                availability.mp_cost
            } else {
                u32::from(availability.blood_cost)
            },
            resource_short,
            combo_highlighted: job.state.combo_for(skill),
            proc_highlighted: !availability.gated
                && (matches!(
                    skill.effect,
                    Effect::DeliriumHit | Effect::Detonate | Effect::Disesteem
                ) || (skill.effect == Effect::Darkside && job.has_dark_arts())),
            queued: false,
            charges: availability.charges,
            max_charges: availability.max_charges,
            resource_short_status: None,
            locked: availability.locked,
            unlock_requirement_text: availability.locked.then(|| format!("等级 {}", skill.level)),
            lock_badge_text: None,
        });
    }
    let out = hotbar::render_hotbars(
        ui,
        texture,
        atlas,
        &view,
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
    if let Some(hovered) = &active_hover {
        tooltip::render_hover_tooltip(ui, texture, atlas, ctx.layout, hovered);
    }
    out.clicks
}
