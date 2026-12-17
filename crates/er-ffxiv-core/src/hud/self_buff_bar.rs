//! Shared cross-job FFXIV self-buff row component (`er-ffxiv-core::hud::self_buff_bar`).
//!
//! Anchors all active player self-buffs tightly above the player's `HP + MP` parameter bar
//! (`layout.player_param_bar`), dynamically horizontally centered around `player_param_bar.center_x()`
//! for `N` active buffs, with uniformly enlarged icons (~1.50x vs legacy `26x32*s`) and crisp
//! dark-outlined duration / stack readouts using the job's single static HUD atlas (`hud_uploads == 1`).

use imgui::{Condition, TextureId, Ui, WindowFlags};

use crate::ffxiv_assets::{HudSprite, PackedHudAtlas};
use crate::hud::draw_glow_text;
use crate::hud::hotbar::StatusHoverInfo;
use crate::hud::layout::{HudLayout, Rect};
use crate::input_mode::ControlMode;

/// Baseline legacy self-buff icon width at `scale = 1.0` (`26px`), scaled ~1.50x to `39px`.
pub const SELF_BUFF_ICON_W_BASE: f32 = 39.0;
/// Baseline legacy self-buff icon height at `scale = 1.0` (`32px`), scaled ~1.50x to `48px`.
pub const SELF_BUFF_ICON_H_BASE: f32 = 48.0;
/// Slot pitch at `scale = 1.0` (`54px`) giving crisp horizontal breathing room for centered timers.
const SELF_BUFF_ITEM_W_BASE: f32 = 54.0;
/// Inter-slot horizontal gap at `scale = 1.0`.
const SELF_BUFF_GAP_BASE: f32 = 10.0;

/// Single active player self-buff entry passed by any job plugin (`Samurai`, `RedMage`, `Scholar`, `DarkKnight`).
#[derive(Debug, Clone, Copy)]
pub struct SelfBuffEntry {
    pub sprite: HudSprite,
    pub remaining_secs: f32,
    pub stacks: Option<u8>,
    pub accent: [f32; 4],
    pub status_id: Option<u32>,
    pub fallback_name_cn: Option<&'static str>,
    pub fallback_desc_cn: Option<&'static str>,
}

/// Pure hit-test for hovering a rendered self-buff icon in `[F9]` MMO mode.
/// Returns `None` outside `ControlMode::Mmo` so Souls gameplay stays 100% passive.
pub fn hit_test_self_buff_hover(
    layout: &HudLayout,
    entries: &[SelfBuffEntry],
    mouse_pos: [f32; 2],
    mode: ControlMode,
) -> Option<StatusHoverInfo> {
    if mode != ControlMode::Mmo || entries.is_empty() {
        return None;
    }
    let computed = compute_self_buff_row_layout(layout, entries.len());
    for (entry, slot) in entries.iter().zip(computed.slots.iter()) {
        if slot.icon_rect.contains_point(mouse_pos[0], mouse_pos[1]) {
            return Some(StatusHoverInfo {
                sprite: entry.sprite,
                status_id: entry.status_id,
                fallback_name_cn: entry.fallback_name_cn,
                fallback_desc_cn: entry.fallback_desc_cn,
                is_debuff: false,
                remaining_secs: entry.remaining_secs,
                stacks: entry.stacks,
                anchor: [slot.icon_rect.center_x(), slot.icon_rect.y],
            });
        }
    }
    None
}

/// Pure screen-space geometry for one rendered self-buff slot.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SelfBuffSlotGeometry {
    pub icon_rect: Rect,
    pub text_center_x: f32,
    pub text_y: f32,
}

/// Pure computed layout for an `N`-buff row centered tightly above `layout.player_param_bar`.
#[derive(Debug, Clone, PartialEq)]
pub struct SelfBuffRowLayout {
    pub row_rect: Rect,
    pub icon_w: f32,
    pub icon_h: f32,
    pub slots: Vec<SelfBuffSlotGeometry>,
}

/// Compute exact screen-space geometry for `count` active self-buffs centered around
/// `layout.player_param_bar.center_x()` directly above `layout.player_param_bar.y`.
pub fn compute_self_buff_row_layout(layout: &HudLayout, count: usize) -> SelfBuffRowLayout {
    let s = layout.scale;
    let strip = layout.buff_strip;
    let icon_w = (SELF_BUFF_ICON_W_BASE * s).round().max(24.0);
    let icon_h = (SELF_BUFF_ICON_H_BASE * s).round().max(29.0);
    if count == 0 {
        return SelfBuffRowLayout {
            row_rect: Rect::new(layout.player_param_bar.center_x().round(), strip.y, 0.0, strip.h),
            icon_w,
            icon_h,
            slots: Vec::new(),
        };
    }

    let mut item_w = (SELF_BUFF_ITEM_W_BASE * s).round().max(icon_w + 4.0);
    let mut gap = (SELF_BUFF_GAP_BASE * s).round().max(4.0);
    let max_row_w = strip.w.max(item_w);
    let raw_total = (count as f32) * item_w + ((count - 1) as f32) * gap;
    if raw_total > max_row_w && count > 1 {
        let shrink = (max_row_w / raw_total).clamp(0.55, 1.0);
        item_w = (item_w * shrink).floor().max(icon_w);
        gap = (gap * shrink).floor().max(2.0);
    }

    let total_w = (count as f32) * item_w + ((count - 1) as f32) * gap;
    let anchor_cx = layout.player_param_bar.center_x();
    let min_x = strip.x;
    let max_x = (strip.right() - total_w).max(min_x);
    let start_x = (anchor_cx - total_w * 0.5).clamp(min_x, max_x).round();
    let row_rect = Rect::new(start_x, strip.y, total_w, strip.h);

    let mut slots = Vec::with_capacity(count);
    let iy0 = (strip.y + (2.0 * s).round().max(1.0)).round();
    let text_y = (iy0 + icon_h + (1.0 * s).round()).round();
    for i in 0..count {
        let cx = start_x + (i as f32) * (item_w + gap) + item_w * 0.5;
        let ix0 = (cx - icon_w * 0.5).round();
        slots.push(SelfBuffSlotGeometry {
            icon_rect: Rect::new(ix0, iy0, icon_w, icon_h),
            text_center_x: cx,
            text_y,
        });
    }

    SelfBuffRowLayout {
        row_rect,
        icon_w,
        icon_h,
        slots,
    }
}

fn self_buff_window_flags() -> WindowFlags {
    WindowFlags::NO_TITLE_BAR
        | WindowFlags::NO_RESIZE
        | WindowFlags::NO_MOVE
        | WindowFlags::NO_SCROLLBAR
        | WindowFlags::NO_COLLAPSE
        | WindowFlags::NO_BACKGROUND
        | WindowFlags::NO_SAVED_SETTINGS
        | WindowFlags::NO_INPUTS
        | WindowFlags::NO_FOCUS_ON_APPEARING
        | WindowFlags::NO_BRING_TO_FRONT_ON_FOCUS
}

/// Format remaining buff duration cleanly (`24s` for >= 10s, `4.2s` for < 10s).
pub fn format_buff_remaining(remaining_secs: f32) -> String {
    if remaining_secs == f32::INFINITY {
        return String::new();
    }
    if remaining_secs >= 10.0 {
        format!("{:.0}s", remaining_secs.ceil())
    } else {
        format!("{:.1}s", remaining_secs.max(0.0))
    }
}

/// Render the active job's self-buff row centered tightly above `layout.player_param_bar`,
/// using the job's single static HUD atlas (`hud_uploads == 1`).
/// Keeps `NO_INPUTS` window flags so Souls mode never loses focus, and returns `Some(StatusHoverInfo)`
/// when the cursor hovers an active icon in `[F9]` MMO mode.
pub fn draw_self_buff_row(
    ui: &Ui,
    window_id: &str,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    layout: &HudLayout,
    entries: &[SelfBuffEntry],
    mode: ControlMode,
) -> Option<StatusHoverInfo> {
    if entries.is_empty() {
        return None;
    }

    let computed = compute_self_buff_row_layout(layout, entries.len());
    let r = layout.buff_strip;
    let s = layout.scale;

    let _pad = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
    let _bdr = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));

    ui.window(window_id)
        .position(r.pos(), Condition::Always)
        .size(r.size(), Condition::Always)
        .flags(self_buff_window_flags())
        .build(|| {
            let dl = ui.get_window_draw_list();
            let outline_col = [0.04, 0.03, 0.06, 0.96];

            for (entry, slot) in entries.iter().zip(computed.slots.iter()) {
                let ir = slot.icon_rect;
                if let Some(uv) = atlas.sprite_uv(entry.sprite) {
                    dl.add_image(tex_id, [ir.x, ir.y], [ir.right(), ir.bottom()])
                        .uv_min(uv.uv0)
                        .uv_max(uv.uv1)
                        .col([1.0, 1.0, 1.0, 1.0])
                        .build();
                } else {
                    dl.add_rect([ir.x, ir.y], [ir.right(), ir.bottom()], [0.16, 0.16, 0.22, 0.85])
                        .filled(true)
                        .rounding(4.0 * s)
                        .build();
                    dl.add_rect([ir.x, ir.y], [ir.right(), ir.bottom()], entry.accent)
                        .thickness(1.5)
                        .rounding(4.0 * s)
                        .build();
                }

                if let Some(stacks) = entry.stacks {
                    let st = format!("{stacks}");
                    let [sw, _] = ui.calc_text_size(&st);
                    draw_glow_text(
                        &dl,
                        [(ir.right() - sw - 2.0 * s).round(), (ir.y + 1.0 * s).round()],
                        [1.0, 0.94, 0.44, 1.0],
                        outline_col,
                        1.4 * s,
                        &st,
                    );
                }

                let time_txt = format_buff_remaining(entry.remaining_secs);
                let [tw, _] = ui.calc_text_size(&time_txt);
                draw_glow_text(
                    &dl,
                    [(slot.text_center_x - tw * 0.5).round(), slot.text_y],
                    entry.accent,
                    outline_col,
                    1.5 * s,
                    &time_txt,
                );
            }
        });

    hit_test_self_buff_hover(layout, entries, ui.io().mouse_pos, mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_buff_row_centers_on_player_param_bar_and_enlarges_icons_at_1080p_and_1440p() {
        for (vw, vh) in [(1920.0, 1080.0), (2560.0, 1440.0)] {
            let layout = HudLayout::compute(vw, vh);
            let param_cx = layout.player_param_bar.center_x();
            let gap = layout.player_param_bar.y - layout.buff_strip.bottom();
            assert!(
                gap >= 4.0 && gap <= 12.0 * layout.scale + 1.0,
                "self buff strip must sit tightly above player_param_bar (6..10px*s) at {vw}x{vh}, got gap={gap:.2}"
            );
            assert!(
                !layout.buff_strip.overlaps(layout.player_param_bar)
                    && !layout.buff_strip.overlaps(layout.cast_bar),
                "buff_strip must not overlap player_param_bar or cast_bar at {vw}x{vh}"
            );
            for count in [1usize, 2, 3, 5, 7] {
                let row = compute_self_buff_row_layout(&layout, count);
                assert_eq!(row.slots.len(), count);
                let err = (row.row_rect.center_x() - param_cx).abs();
                assert!(
                    err <= 1.5,
                    "self-buff row center_x ({:.2}) must align with HP+MP center_x ({param_cx:.2}) within 1.5px at {vw}x{vh} N={count} (err={err:.2})",
                    row.row_rect.center_x()
                );
                let legacy_w = (26.0 * layout.scale).round().max(18.0);
                let legacy_h = (32.0 * layout.scale).round().max(22.0);
                let ratio_w = row.icon_w / legacy_w;
                let ratio_h = row.icon_h / legacy_h;
                assert!(
                    (1.42..=1.58).contains(&ratio_w) && (1.42..=1.58).contains(&ratio_h),
                    "self-buff icons must enlarge ~1.45x..1.55x at {vw}x{vh}, got {ratio_w:.2}x / {ratio_h:.2}x ({}x{} vs legacy {}x{})",
                    row.icon_w,
                    row.icon_h,
                    legacy_w,
                    legacy_h
                );
            }
        }
    }
}
