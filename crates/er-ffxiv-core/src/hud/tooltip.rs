//! Authentic FFXIV-style dark translucent CN EXD Tooltip (`W01b` Stage d).
//!
//! Zero disk IO during hover — reads pre-cached CN `Action`/`ActionTransient` metadata
//! from `PackedHudAtlas` and clamps strictly inside viewport bounds at all resolutions.

use imgui::{Condition, StyleColor, StyleVar, TextureId, Ui, WindowFlags};

use crate::ffxiv_assets::{HudSprite, PackedHudAtlas};
use crate::hud::hotbar::HoverTarget;
use crate::hud::layout::HudLayout;
use crate::hud::HotbarSlotView;

fn tooltip_window_flags() -> WindowFlags {
    WindowFlags::NO_TITLE_BAR
        | WindowFlags::NO_RESIZE
        | WindowFlags::NO_MOVE
        | WindowFlags::NO_SCROLLBAR
        | WindowFlags::NO_COLLAPSE
        | WindowFlags::NO_SAVED_SETTINGS
        | WindowFlags::NO_INPUTS
        | WindowFlags::NO_FOCUS_ON_APPEARING
        | WindowFlags::ALWAYS_AUTO_RESIZE
}

/// Format live skill readiness line shown at the bottom of the tooltip.
pub fn format_skill_live_status(slot: &HotbarSlotView) -> (String, [f32; 4]) {
    if slot.locked {
        let req = slot
            .unlock_requirement_text
            .as_deref()
            .unwrap_or("[需提升角色等级解锁]");
        return (
            format!("状态：未解锁 — {req}（可在 F10 开启一键全解锁）"),
            [1.0, 0.72, 0.34, 1.0],
        );
    }
    if slot.resource_short {
        let msg = slot
            .resource_short_status
            .clone()
            .unwrap_or_else(|| format!("状态：资源不足（需要 {}）", slot.resource_cost));
        return (msg, [1.0, 0.42, 0.42, 1.0]);
    }
    if slot.max_charges > 1 && slot.charges == 0 && slot.cooldown_remaining > 0.05 {
        return (
            format!("状态：充能冷却中（剩余 {:.1}s）", slot.cooldown_remaining),
            [1.0, 0.78, 0.36, 1.0],
        );
    }
    if !slot.is_gcd && slot.cooldown_remaining > 0.05 {
        return (
            format!("状态：复唱冷却中（剩余 {:.1}s）", slot.cooldown_remaining),
            [1.0, 0.78, 0.36, 1.0],
        );
    }
    if !slot.usable {
        return (
            "状态：当前发动条件未满足".to_string(),
            [0.78, 0.78, 0.84, 1.0],
        );
    }
    if slot.combo_highlighted {
        return ("状态：连击高亮就绪".to_string(), [1.0, 0.88, 0.35, 1.0]);
    }
    if slot.proc_highlighted {
        return ("状态：触发高亮就绪".to_string(), [0.45, 0.94, 1.0, 1.0]);
    }
    ("状态：就绪".to_string(), [0.45, 1.0, 0.56, 1.0])
}

/// Format status remaining time shown inside the native FFXIV-style status tooltip.
pub fn format_status_remaining_label(remaining_secs: f32) -> String {
    if !remaining_secs.is_finite() {
        "常驻".to_string()
    } else {
        format!("剩余 {:.1}s", remaining_secs.max(0.0))
    }
}

/// Estimate tooltip height cleanly before rendering so `clamp_tooltip_pos` anchors it above
/// the hovered bottom-bar slot without clipping the bottom or top screen edge.
fn estimate_tooltip_height(desc_chars: usize, wrap_w: f32) -> f32 {
    let chars_per_line = (wrap_w / 16.5).max(12.0);
    let desc_lines = ((desc_chars as f32) / chars_per_line).ceil().max(2.0);
    (138.0 + desc_lines * 21.0).clamp(155.0, 420.0)
}

/// Render the FFXIV-style dark translucent Tooltip when hovering a skill or quick-item slot.
pub fn render_hover_tooltip(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    layout: &HudLayout,
    target: &HoverTarget,
) {
    let tip_w = (368.0 * layout.scale.clamp(0.85, 1.15)).round().min(layout.viewport_w - 20.0);
    let wrap_w = tip_w - 24.0;

    let (anchor, est_h) = match target {
        HoverTarget::Skill { slot, anchor } => {
            let desc_len = atlas
                .action_meta(slot.effective_action_id)
                .map(|m| m.description_cn.chars().count())
                .unwrap_or(24);
            (*anchor, estimate_tooltip_height(desc_len, wrap_w))
        }
        HoverTarget::QuickItem { anchor, .. } => (*anchor, 152.0),
        HoverTarget::Status(info) => {
            let desc_len = atlas
                .lookup_status_meta(info.status_id, info.sprite)
                .map(|m| m.description_cn.chars().count())
                .or_else(|| info.fallback_desc_cn.map(|d| d.chars().count()))
                .unwrap_or(20);
            (info.anchor, estimate_tooltip_height(desc_len, wrap_w).min(280.0))
        }
    };

    let pos = layout.clamp_tooltip_pos(anchor[0], anchor[1], tip_w, est_h);

    let _bg = ui.push_style_color(StyleColor::WindowBg, [0.06, 0.07, 0.10, 0.94]);
    let _bdr = ui.push_style_color(StyleColor::Border, [0.68, 0.56, 0.34, 0.90]);
    let _sep = ui.push_style_color(StyleColor::Separator, [0.55, 0.46, 0.28, 0.55]);
    let _rnd = ui.push_style_var(StyleVar::WindowRounding(6.0));
    let _bdr_sz = ui.push_style_var(StyleVar::WindowBorderSize(1.2));
    let _pad = ui.push_style_var(StyleVar::WindowPadding([12.0, 10.0]));

    ui.window("##ffxiv_tooltip")
        .position(pos, Condition::Always)
        .size([tip_w, 0.0], Condition::Always)
        .flags(tooltip_window_flags())
        .build(|| match target {
            HoverTarget::Skill { slot, .. } => {
                let hotkey = &slot.hotkey;
                let meta = atlas.action_meta(slot.effective_action_id);
                let name_cn = meta
                    .map(|m| m.name_cn.as_str())
                    .unwrap_or(slot.effective_name_cn);
                let category_cn = meta
                    .map(|m| m.category_cn.as_str())
                    .unwrap_or(if slot.is_gcd { "战技" } else { "能力" });
                let cast_secs = meta.map(|m| m.cast_secs).unwrap_or(0.0);
                let recast_secs = meta.map(|m| m.recast_secs).unwrap_or(2.5);
                let cost_text = meta.map(|m| m.cost_text.as_str()).unwrap_or("");
                let desc_cn = meta
                    .map(|m| m.description_cn.as_str())
                    .unwrap_or("（国服 EXD 说明未加载）");
                let from_exd = meta.map(|m| m.from_exd).unwrap_or(false);

                // W07c Gate b: Prominent top-of-tooltip RL unlock requirement banner for locked skills.
                if slot.locked {
                    if let Some(ref req) = slot.unlock_requirement_text {
                        ui.text_colored([1.0, 0.76, 0.34, 1.0], req);
                        ui.separator();
                    }
                }

                // Header: 40x40 icon + CN Name + Category + Hotkey
                let icon_uv = atlas.action_uv(slot.effective_action_id);
                imgui::Image::new(tex_id, [40.0, 40.0])
                    .uv0(icon_uv.uv0)
                    .uv1(icon_uv.uv1)
                    .build(ui);
                ui.same_line_with_spacing(0.0, 10.0);

                ui.group(|| {
                    ui.text_colored([1.0, 0.90, 0.52, 1.0], name_cn);
                    let cat_col = if slot.is_gcd {
                        [0.62, 0.85, 1.0, 1.0]
                    } else {
                        [0.95, 0.78, 0.48, 1.0]
                    };
                    ui.text_colored(cat_col, category_cn);
                    if !hotkey.is_empty() {
                        ui.same_line_with_spacing(0.0, 12.0);
                        ui.text_colored([0.82, 0.84, 0.90, 0.92], format!("快捷键: [{hotkey}]"));
                    }
                });

                ui.spacing();
                let cast_str = if cast_secs > 0.05 {
                    format!("{cast_secs:.1}秒")
                } else {
                    "即时".to_string()
                };
                let recast_str = if recast_secs >= 10.0 {
                    format!("{recast_secs:.0}秒")
                } else {
                    format!("{recast_secs:.2}秒")
                };
                let cost_disp = if cost_text.is_empty() { "无" } else { cost_text };

                ui.text_colored(
                    [0.86, 0.88, 0.94, 0.96],
                    format!("咏唱: {cast_str}   |   复唱: {recast_str}   |   消耗: {cost_disp}"),
                );
                if slot.max_charges > 1 {
                    ui.text_colored(
                        [0.95, 0.88, 0.58, 0.95],
                        format!("积蓄次数: {} / {}", slot.charges, slot.max_charges),
                    );
                }

                ui.separator();
                {
                    let _wrap = ui.push_text_wrap_pos_with_pos(wrap_w);
                    ui.text_colored([0.94, 0.94, 0.96, 1.0], desc_cn);
                }
                ui.separator();

                let (status_txt, status_col) = format_skill_live_status(slot);
                ui.text_colored(status_col, &status_txt);
                ui.text_disabled(format!(
                    "Action #{} | {}",
                    slot.effective_action_id,
                    if from_exd { "国服 EXD 实时读取" } else { "离线回退" }
                ));
            }
            HoverTarget::QuickItem { slot, hotkey, .. } => {
                let hotkey = *hotkey;
                if let Some(sp) = HudSprite::for_quick_item(slot.kind) {
                    if let Some(uv) = atlas.sprite_uv(sp) {
                        imgui::Image::new(tex_id, [40.0, 40.0])
                            .uv0(uv.uv0)
                            .uv1(uv.uv1)
                            .build(ui);
                        ui.same_line_with_spacing(0.0, 10.0);
                    }
                }
                ui.group(|| {
                    let display_name = crate::desktop_data::lookup_goods_display_name(
                        slot.param_id,
                        slot.kind,
                    );
                    ui.text_colored([1.0, 0.90, 0.52, 1.0], &display_name);
                    ui.text_colored([0.65, 0.88, 0.72, 1.0], "法环原生快捷道具");
                    if let Some(hk) = hotkey {
                        ui.same_line_with_spacing(0.0, 10.0);
                        ui.text_colored([0.82, 0.84, 0.90, 0.92], format!("快捷键: [{hk}]"));
                    }
                });

                ui.separator();
                let qty_col = if slot.quantity > 0 {
                    [0.95, 0.96, 0.90, 1.0]
                } else {
                    [1.0, 0.38, 0.38, 1.0]
                };
                ui.text_colored(
                    qty_col,
                    format!(
                        "当前余量: {}  （装备槽 #{}）",
                        slot.quantity, slot.slot_index
                    ),
                );
                let _wrap = ui.push_text_wrap_pos_with_pos(wrap_w);
                let hint = match hotkey {
                    Some(hk) => format!("MMO 模式左键点击或直接按 [{hk}]，通过统一派发触发艾尔登法环原生喝药/使用。"),
                    None => "MMO 模式左键点击此槽位，通过统一派发触发艾尔登法环原生使用。".to_string(),
                };
                ui.text_colored([0.84, 0.86, 0.92, 0.95], &hint);
            }
            HoverTarget::Status(info) => {
                let meta = atlas.lookup_status_meta(info.status_id, info.sprite);
                let name_cn = meta
                    .map(|m| m.name_cn.as_str())
                    .or(info.fallback_name_cn)
                    .unwrap_or("状态效果");
                let (cat_label, is_debuff) = meta
                    .map(|m| m.category_label_cn(info.is_debuff))
                    .unwrap_or(if info.is_debuff {
                        ("弱化效果", true)
                    } else {
                        ("增益效果", false)
                    });
                let desc_cn = meta
                    .map(|m| m.description_cn.as_str())
                    .filter(|d| !d.is_empty())
                    .or(info.fallback_desc_cn)
                    .unwrap_or("（国服 EXD 状态说明未加载）");
                let resolved_id = meta.map(|m| m.status_id).or(info.status_id);
                let from_exd = meta.map(|m| m.from_exd).unwrap_or(false);

                if let Some(uv) = atlas.sprite_uv(info.sprite) {
                    imgui::Image::new(tex_id, [32.0, 40.0])
                        .uv0(uv.uv0)
                        .uv1(uv.uv1)
                        .build(ui);
                    ui.same_line_with_spacing(0.0, 10.0);
                }

                ui.group(|| {
                    let title_col = if is_debuff {
                        [1.0, 0.62, 0.56, 1.0]
                    } else {
                        [1.0, 0.90, 0.52, 1.0]
                    };
                    let cat_col = if is_debuff {
                        [1.0, 0.48, 0.48, 1.0]
                    } else {
                        [0.54, 0.94, 0.74, 1.0]
                    };
                    ui.text_colored(title_col, name_cn);
                    ui.text_colored(cat_col, cat_label);
                    if let Some(stacks) = info.stacks.filter(|&n| n > 0) {
                        ui.same_line_with_spacing(0.0, 10.0);
                        ui.text_colored([1.0, 0.92, 0.48, 1.0], format!("层数: {stacks}"));
                    }
                    ui.same_line_with_spacing(0.0, 10.0);
                    ui.text_colored(
                        [0.84, 0.88, 0.96, 0.96],
                        format_status_remaining_label(info.remaining_secs),
                    );
                });

                ui.separator();
                {
                    let _wrap = ui.push_text_wrap_pos_with_pos(wrap_w);
                    ui.text_colored([0.94, 0.94, 0.96, 1.0], desc_cn);
                }
                ui.separator();
                let id_str = resolved_id
                    .map(|id| format!("Status #{id}"))
                    .unwrap_or_else(|| "Status".to_string());
                ui.text_disabled(format!(
                    "{id_str} | {}",
                    if from_exd { "国服 EXD 实时读取" } else { "离线回退" }
                ));
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_status_reports_resource_shortage_and_ready_states() {
        let short_slot = HotbarSlotView {
            slot_key: 1,
            effective_action_id: 7490,
            effective_name_cn: "必杀剑·震天",
            hotkey: "0".into(),
            is_gcd: false,
            usable: false,
            combo_highlighted: false,
            proc_highlighted: false,
            queued: false,
            cooldown_remaining: 0.0,
            cooldown_total: 1.0,
            charges: 1,
            max_charges: 1,
            resource_cost: 25,
            resource_short: true,
            resource_short_status: Some("状态：剑气不足（当前 0/25）".to_string()),
            locked: false,
            unlock_requirement_text: None,
            lock_badge_text: None,
        };
        let (msg, _) = format_skill_live_status(&short_slot);
        assert!(msg.contains("剑气不足"), "unexpected msg: {msg}");

        let ready_slot = HotbarSlotView {
            slot_key: 0,
            effective_action_id: 7477,
            effective_name_cn: "刃风",
            hotkey: "1".into(),
            is_gcd: true,
            usable: true,
            combo_highlighted: false,
            proc_highlighted: false,
            queued: false,
            cooldown_remaining: 0.0,
            cooldown_total: 2.5,
            charges: 1,
            max_charges: 1,
            resource_cost: 0,
            resource_short: false,
            resource_short_status: None,
            locked: false,
            unlock_requirement_text: None,
            lock_badge_text: None,
        };
        let (msg2, _) = format_skill_live_status(&ready_slot);
        assert!(msg2.contains("就绪"), "unexpected msg: {msg2}");

        let locked_slot = HotbarSlotView {
            locked: true,
            usable: false,
            unlock_requirement_text: Some("[需角色等级 RL 76 解锁]".to_string()),
            lock_badge_text: Some("RL76".to_string()),
            ..ready_slot
        };
        let (msg3, _) = format_skill_live_status(&locked_slot);
        assert!(msg3.contains("RL 76"), "unexpected locked msg: {msg3}");
    }
}
