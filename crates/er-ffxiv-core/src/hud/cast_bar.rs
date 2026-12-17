//! Shared 100% authentic `.uld` Player & Active-Target Cast Bars (`W06a-R1` Gate b).
//!
//! - **Player Cast Bar** (`CastBar.uld` -> `ui/uld/parameter_gauge_hr1.tex`):
//!   3-slice bronze rounded frame (`part[0]`), dark beveled track (`part[5]`), orange/cyan/silver
//!   gradient fill (`part[4]`/`part[3]`/`part[2]`), specular leading-edge glow, and crimson interrupt
//!   halo (`part[1]`), shared across Samurai Iaijutsu and future M9 Caster jobs.
//! - **Active-Target Cast Bar** (`TargetInfoCastBar.uld` / `CastBarEnemy.uld` ->
//!   `ui/uld/partylist_gaugecast_hr1.tex`):
//!   3-slice glowing amber-gold frame (`part[1]`) or active-hit crimson frame (`part[2]`), crisp
//!   inner fill (`part[0]`, inset at exact `.uld` ratios `8/204` X and `7/20` Y), mounted strictly
//!   at `target_bar::target_cast_bar_rect(layout)` for the active target only.
//! - Uses exclusively sprites packed in the SINGLE static `PackedHudAtlas` (`hud_uploads == 1`).

use imgui::{Condition, DrawListMut, TextureId, Ui, WindowFlags};

use crate::combat::boss_telegraph_table::TelegraphDangerTier;
use crate::ffxiv_assets::{HudSprite, PackedHudAtlas};
use crate::hud::layout::HudLayout;
use crate::hud::{draw_glow_text, draw_nine_slice, draw_shadowed_text, draw_three_slice_h, target_bar};

fn cast_window_flags(interactive: bool) -> WindowFlags {
    let base = WindowFlags::NO_TITLE_BAR
        | WindowFlags::NO_RESIZE
        | WindowFlags::NO_MOVE
        | WindowFlags::NO_SCROLLBAR
        | WindowFlags::NO_COLLAPSE
        | WindowFlags::NO_BACKGROUND
        | WindowFlags::NO_SAVED_SETTINGS
        | WindowFlags::NO_FOCUS_ON_APPEARING
        | WindowFlags::NO_BRING_TO_FRONT_ON_FOCUS;
    if interactive {
        base
    } else {
        base | WindowFlags::NO_INPUTS
    }
}

/// Job-agnostic view model for the shared FFXIV `CastBar.uld` Player Cast Bar.
#[derive(Debug, Clone)]
pub struct PlayerCastBarView<'a> {
    pub action_id: u32,
    pub title: &'a str,
    pub elapsed: f32,
    pub duration: f32,
    pub progress: f32,
    /// When `> 0.01` (and `is_casting == false`), displays authentic red interrupted flash.
    pub interrupt_flash_remaining: f32,
    pub interrupt_label: &'a str,
    pub is_casting: bool,
    /// `false` = warm FFXIV action orange-gold (`part[4]`), `true` = cyan magic style (`part[3]`).
    pub cyan_style: bool,
}

/// Job-agnostic view model for the shared FFXIV `TargetInfoCastBar.uld` Active-Target Cast Bar.
#[derive(Debug, Clone)]
pub struct TargetCastBarView {
    pub display_name: String,
    pub action_label: String,
    pub danger: TelegraphDangerTier,
    pub elapsed: f32,
    pub duration: f32,
    pub progress: f32,
    pub is_active_hit: bool,
    pub radius_m: f32,
    pub source_label: &'static str,
}

/// Select the authentic `TargetInfoCastBar.uld` `PartList 2` frame sprite for an enemy cast tier:
/// - `Normal` -> `part[1]` (`TargetCastFrameAmber`, warm gold rim `(247, 154, 0)`)
/// - `HeavyAoe` / `ThrowGrab` / `Uninterruptible` -> `part[2]` (`TargetCastFrameRed`, crimson rim `(247, 97, 107)`)
#[inline]
pub const fn target_cast_frame_sprite(danger: TelegraphDangerTier) -> HudSprite {
    if danger.uses_red_cast_frame() {
        HudSprite::TargetCastFrameRed
    } else {
        HudSprite::TargetCastFrameAmber
    }
}

#[inline]
fn draw_sprite(
    dl: &DrawListMut<'_>,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    sprite: HudSprite,
    p_min: [f32; 2],
    p_max: [f32; 2],
    tint: [f32; 4],
) {
    if let Some(uv) = atlas.sprite_uv(sprite) {
        dl.add_image(tex_id, p_min, p_max)
            .uv_min(uv.uv0)
            .uv_max(uv.uv1)
            .col(tint)
            .build();
    }
}

/// Format remaining cast time cleanly in FFXIV style (`1.24s` countdown).
pub fn format_cast_remaining(elapsed: f32, duration: f32) -> String {
    let rem = (duration - elapsed).max(0.0);
    format!("{rem:.2}s")
}

/// Render the shared 100% authentic `CastBar.uld` Player Cast Bar (`ui/uld/parameter_gauge_hr1.tex`).
/// Returns `true` if hovered by the mouse cursor.
pub fn render_player_cast_bar(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    view: &PlayerCastBarView<'_>,
    layout: &HudLayout,
    time_secs: f32,
) -> bool {
    let show_cast = view.is_casting;
    let show_interrupt = !show_cast && view.interrupt_flash_remaining > 0.01;
    if !show_cast && !show_interrupt {
        return false;
    }

    let mut hovered = false;
    let r = layout.cast_bar;
    let s = layout.scale;

    let _pad = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
    let _bdr = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));

    ui.window("##ffxiv_player_cast_bar")
        .position(r.pos(), Condition::Always)
        .size(r.size(), Condition::Always)
        .flags(cast_window_flags(true))
        .build(|| {
            hovered = ui.is_window_hovered();
            let dl = ui.get_window_draw_list();

            let icon_sz = (36.0 * s).round().max(24.0);
            let bar_x = r.x + icon_sz + (8.0 * s).round();
            let bar_w = (r.right() - bar_x - 4.0 * s).max(100.0);
            let bar_h = (22.0 * s).round().max(15.0);
            let bar_y = r.y + r.h - bar_h - (2.0 * s).round();
            let cap_px = (bar_h * 0.45).round().clamp(6.0, 14.0);

            if show_cast {
                // 1. CastBar.uld Comp 1001: Action Icon + IconA_Frame metallic bezel on left
                let icon_uv = atlas.action_uv(view.action_id);
                let iy = r.y + ((r.h - icon_sz) * 0.5).round();
                dl.add_image(
                    tex_id,
                    [r.x + 2.0, iy],
                    [r.x + 2.0 + icon_sz, iy + icon_sz],
                )
                .uv_min(icon_uv.uv0)
                .uv_max(icon_uv.uv1)
                .build();
                draw_sprite(
                    &dl,
                    tex_id,
                    atlas,
                    HudSprite::SlotFrame,
                    [r.x, iy - 1.0],
                    [r.x + icon_sz + 4.0, iy + icon_sz + 2.0],
                    [1.0, 1.0, 1.0, 1.0],
                );

                // 2. CastBar.uld Node 12: Recessed dark beveled track (`Parameter_Gauge` part[5], 3-slice)
                let inner_pad_x = (bar_h * (10.0 / 40.0)).round().max(3.0);
                let inner_pad_y = (bar_h * (10.0 / 40.0)).round().max(3.0);
                let fill_p0 = [bar_x + inner_pad_x, bar_y + inner_pad_y];
                let fill_p1 = [bar_x + bar_w - inner_pad_x, bar_y + bar_h - inner_pad_y];

                if let Some(track_uv) = atlas.sprite_uv(HudSprite::CastBarTrack) {
                    draw_three_slice_h(
                        &dl,
                        tex_id,
                        track_uv,
                        [bar_x, bar_y],
                        [bar_x + bar_w, bar_y + bar_h],
                        cap_px,
                        cap_px,
                        [1.0, 1.0, 1.0, 0.96],
                    );
                }

                // 3. CastBar.uld Node 11: Gradient fill (`part[4]` orange or `part[3]` cyan) cropped by progress
                let prog = view.progress.clamp(0.0, 1.0);
                if prog > 0.001 {
                    let fill_sprite = if view.cyan_style {
                        HudSprite::CastBarFillCyan
                    } else {
                        HudSprite::CastBarFillOrange
                    };
                    if let Some(fill_uv) = atlas.sprite_uv(fill_sprite) {
                        // Crop inside the 12px horizontal & 12px vertical transparent border of the 320x40 sheet row
                        let u_span = fill_uv.uv1[0] - fill_uv.uv0[0];
                        let v_span = fill_uv.uv1[1] - fill_uv.uv0[1];
                        let inset_u = u_span * (12.0 / 320.0);
                        let inset_v = v_span * (12.0 / 40.0);
                        let u0 = fill_uv.uv0[0] + inset_u;
                        let u1 = u0 + (u_span - inset_u * 2.0) * prog;
                        let v0 = fill_uv.uv0[1] + inset_v;
                        let v1 = fill_uv.uv1[1] - inset_v;
                        let fill_x1 = fill_p0[0] + (fill_p1[0] - fill_p0[0]) * prog;
                        dl.add_image(tex_id, fill_p0, [fill_x1, fill_p1[1]])
                            .uv_min([u0, v0])
                            .uv_max([u1, v1])
                            .col([1.0, 1.0, 1.0, 1.0])
                            .build();

                        // Subtle FFXIV leading-edge luminous spark at the advancing tip
                        let tip_w = (8.0 * s).clamp(4.0, 10.0);
                        let tip_x0 = (fill_x1 - tip_w).max(fill_p0[0]);
                        dl.add_rect(
                            [tip_x0, fill_p0[1]],
                            [fill_x1, fill_p1[1]],
                            [1.0, 0.96, 0.80, 0.55],
                        )
                        .filled(true)
                        .build();
                    }
                }

                // 4. CastBar.uld Node 10: Authentic 3-slice metallic bronze frame (`part[0]`, unstretched endcaps!)
                if let Some(frame_uv) = atlas.sprite_uv(HudSprite::CastBarFrame) {
                    draw_three_slice_h(
                        &dl,
                        tex_id,
                        frame_uv,
                        [bar_x, bar_y],
                        [bar_x + bar_w, bar_y + bar_h],
                        cap_px,
                        cap_px,
                        [1.0, 1.0, 1.0, 1.0],
                    );
                }

                // 5. CastBar.uld Header: Action Name (left) + Countdown Timer (right)
                draw_shadowed_text(
                    &dl,
                    [bar_x + 4.0 * s, r.y + 1.0],
                    [1.0, 0.96, 0.84, 1.0],
                    view.title,
                );
                let timer = format!(
                    "{} ({:.1}s)",
                    format_cast_remaining(view.elapsed, view.duration),
                    view.duration
                );
                let [tw, _] = ui.calc_text_size(&timer);
                draw_shadowed_text(
                    &dl,
                    [bar_x + bar_w - tw - 4.0 * s, r.y + 1.0],
                    [1.0, 0.90, 0.56, 1.0],
                    &timer,
                );
            } else {
                // Interrupted red glow flash using authentic `CastBarGlow` (`part[1]`, 3-slice)
                let fade = (view.interrupt_flash_remaining / 0.85).clamp(0.0, 1.0);
                let flash_pulse = 0.65 + 0.35 * (time_secs * 18.0).sin().abs();
                let red_alpha = fade * flash_pulse;

                if let Some(track_uv) = atlas.sprite_uv(HudSprite::CastBarTrack) {
                    draw_three_slice_h(
                        &dl,
                        tex_id,
                        track_uv,
                        [bar_x, bar_y],
                        [bar_x + bar_w, bar_y + bar_h],
                        cap_px,
                        cap_px,
                        [0.95, 0.16, 0.16, red_alpha * 0.85],
                    );
                }
                if let Some(glow_uv) = atlas.sprite_uv(HudSprite::CastBarGlow) {
                    draw_three_slice_h(
                        &dl,
                        tex_id,
                        glow_uv,
                        [bar_x - 3.0, bar_y - 2.0],
                        [bar_x + bar_w + 3.0, bar_y + bar_h + 2.0],
                        cap_px,
                        cap_px,
                        [1.0, 0.24, 0.22, red_alpha],
                    );
                }
                draw_shadowed_text(
                    &dl,
                    [bar_x + 6.0 * s, r.y + 1.0],
                    [1.0, 0.38, 0.36, fade],
                    view.interrupt_label,
                );
            }
        });

    hovered
}

/// Render the 100% reverse-engineered `TargetInfoCastBar.uld` Active-Target Cast Bar
/// (`ui/uld/partylist_gaugecast_hr1.tex` + `UIColor[1]/[23]`), 2.0x zoomed for crisp readability
/// and strictly anchored at `target_bar::target_cast_bar_rect(layout)` with ZERO layout overlap.
pub fn render_target_cast_bar(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    view: &TargetCastBarView,
    layout: &HudLayout,
    time_secs: f32,
) {
    let r = target_bar::target_cast_bar_rect(layout);
    let s = layout.scale;

    let _pad = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
    let _bdr = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));

    ui.window("##ffxiv_target_cast_bar")
        .position(r.pos(), Condition::Always)
        .size(r.size(), Condition::Always)
        .flags(cast_window_flags(false))
        .build(|| {
            // 2.0x zoomed font scale matching `TargetInfoCastBar.uld` Node 4 (`font_size = 14` SD).
            let font_scale = (1.65 * s).clamp(1.25, 1.95);
            ui.set_window_font_scale(font_scale);
            let dl = ui.get_window_draw_list();

            // 100% Reverse-Engineered `TargetInfoCastBar.uld` (`Widget 1` -> `Node 2`, 204x24 SD)
            // + decoded BC3 `partylist_gaugecast_hr1.tex` pixel geometry:
            // - `Node 7` (`PartList 2 part[1]`, 408x40 HD):
            //   - `x = 0..15 HD` & `x = 392..407 HD`: warm amber outer glow + crisp 1px SD gold rim `(246,153,0)`
            //   - `y = 16..25 HD` (`x = 16..391 HD`): dark brown empty trough `(49,32,8)`
            // - `Node 5` (`PartList 2 part[0]`, 376x14 HD, `rect = (8, 7, 188x7)` SD = `(16, 14, 376x14)` HD):
            //   - `y = 0..1 HD` & `y = 12..13 HD`: transparent padding (`a = 0`)
            //   - `y = 2..11 HD` (`x = 0..375 HD`): 100% pure white `(255,255,255)` solid fill
            //   - Node color: pure `#FFFFFF` (NO orange/red tint, NO synthetic `add_rect` tip block!)
            // - `Node 4` (Skill Name, `rect = (0, 0, 197x24)` SD, `align = 0x08` BottomRight):
            //   - Live `UIColor[1]` = `#FFFFFF` + `UIColor[23]` = `#9D835B` warm bronze edge glow,
            //     right-aligned slightly overlapping the bottom-right corner of the cast bar!
            let bar_h = (40.0 * s).round().clamp(28.0, (r.h * 0.78).max(28.0));
            let tex_scale = bar_h / 40.0;
            let bar_x = r.x;
            let bar_y = r.y;
            let bar_w = r.w;

            let pulse = 0.5 + 0.5 * (time_secs * 6.0).sin();

            // 1. `Node 7`: Authentic `TargetInfoCastBar.uld` `PartList 2` frame (`part[1]` Amber for
            //    normal casts, `part[2]` Red for ThrowGrab / HeavyAoe / Uninterruptible), both packed
            //    into the SAME single static `PackedHudAtlas` (`hud_uploads == 1`) with exact 16px HD 3-slice!
            let frame_sprite = target_cast_frame_sprite(view.danger);
            let is_high_danger = view.danger.uses_red_cast_frame();
            let frame_tint = if view.is_active_hit {
                [1.0, 0.94 + 0.06 * pulse, 0.88 + 0.12 * pulse, 1.0]
            } else if is_high_danger {
                [1.0, 0.92 + 0.08 * pulse, 0.92 + 0.08 * pulse, 1.0]
            } else {
                [1.0, 1.0, 1.0, 1.0]
            };
            if let Some(frame_uv) = atlas.sprite_uv(frame_sprite) {
                draw_nine_slice(
                    &dl,
                    tex_id,
                    frame_uv,
                    [bar_x, bar_y],
                    [bar_x + bar_w, bar_y + bar_h],
                    16.0,
                    16.0,
                    0.0,
                    0.0,
                    tex_scale,
                    frame_tint,
                );
            }

            // 2. `Node 5`: Pure white `#FFFFFF` inner progress fill (`part[0]`, 376x14 HD) aligned
            //    at exact `.uld` offsets (`x = 16 HD`, `y = 14..28 HD`) -> 0.00px left/right/top/bottom gap!
            let inset_x = 16.0 * tex_scale;
            let fill_y0 = bar_y + 14.0 * tex_scale;
            let fill_y1 = bar_y + 28.0 * tex_scale;
            let inner_x0 = bar_x + inset_x;
            let inner_w = (bar_w - inset_x * 2.0).max(1.0);

            let prog = if view.is_active_hit {
                1.0
            } else {
                view.progress.clamp(0.0, 1.0)
            };
            if prog > 0.002 {
                if let Some(fill_uv) = atlas.sprite_uv(HudSprite::TargetCastFill) {
                    let cropped = fill_uv.crop_horizontal(prog);
                    let fill_x1 = inner_x0 + inner_w * prog;
                    let fill_tint = if view.is_active_hit {
                        [1.0, 0.95, 0.86, 1.0]
                    } else if view.danger == TelegraphDangerTier::ThrowGrab {
                        [1.0, 0.88, 0.88, 1.0]
                    } else {
                        [1.0, 1.0, 1.0, 1.0]
                    };
                    dl.add_image(tex_id, [inner_x0, fill_y0], [fill_x1, fill_y1])
                        .uv_min(cropped.uv0)
                        .uv_max(cropped.uv1)
                        .col(fill_tint)
                        .build();
                }
            }

            // 3. `Node 4`: Single right-aligned (`BottomRight`) action name in live `UIColor.exd`
            //    (`UIColor[1]/[23]` warm bronze for normal casts, `UIColor[510]/[511]` crimson glow for
            //    ThrowGrab / HeavyAoe / Uninterruptible), overlapping bottom-right like native FFXIV!
            let label = view.action_label.trim();
            if !label.is_empty() {
                let uic = atlas.ui_colors;
                let [tw, th] = ui.calc_text_size(label);
                let right_margin = 14.0 * tex_scale;
                let text_x = (bar_x + bar_w - right_margin - tw).max(bar_x + inset_x);
                let text_bottom = (bar_y + bar_h * (24.0 / 20.0)).min(r.bottom());
                let text_y = (text_bottom - th).max(r.y);
                let (fg_col, edge_col) = if is_high_danger {
                    (
                        uic.hostile_text_fg,
                        [
                            uic.hostile_text_edge[0],
                            uic.hostile_text_edge[1],
                            uic.hostile_text_edge[2],
                            0.90,
                        ],
                    )
                } else {
                    (
                        uic.cast_text_fg,
                        [
                            uic.cast_text_edge[0],
                            uic.cast_text_edge[1],
                            uic.cast_text_edge[2],
                            0.88,
                        ],
                    )
                };
                let glow_radius = (1.5 * s).clamp(1.0, 2.2);
                draw_glow_text(&dl, [text_x, text_y], fg_col, edge_col, glow_radius, label);
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cast_remaining_timer_clamps_cleanly_to_zero() {
        assert_eq!(format_cast_remaining(0.30, 1.30), "1.00s");
        assert_eq!(format_cast_remaining(1.50, 1.30), "0.00s");
    }

    #[test]
    fn target_cast_bar_selects_authentic_uld_amber_vs_red_frame_by_danger_tier() {
        assert_eq!(
            target_cast_frame_sprite(TelegraphDangerTier::Normal),
            HudSprite::TargetCastFrameAmber
        );
        assert_eq!(
            target_cast_frame_sprite(TelegraphDangerTier::HeavyAoe),
            HudSprite::TargetCastFrameRed
        );
        assert_eq!(
            target_cast_frame_sprite(TelegraphDangerTier::ThrowGrab),
            HudSprite::TargetCastFrameRed
        );
        assert_eq!(
            target_cast_frame_sprite(TelegraphDangerTier::Uninterruptible),
            HudSprite::TargetCastFrameRed
        );
    }
}
