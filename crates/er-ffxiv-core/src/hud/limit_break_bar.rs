//! Authentic 1:1 reverse-engineered CN FFXIV 3-segment Limit Break Gauge (`LimitBreak.uld`).
//!
//! Strictly consumes the 4 `HudSprite::LimitBreak*` sprites packed inside the single static
//! `PackedHudAtlas` (`hud_uploads == 1`) + `UIColor[1]` / `UIColor[32]` from `CombatUiColors`:
//! - `COHD Obj 1001` exact layer order per segment (`i in 0..3`):
//!   1. `LimitBreakTrack` (`PartList 1[1]`, `328x24`, `COHD` Node 4 `y=3 SD` / `6/40`)
//!   2. `LimitBreakFillFull` (`PartList 1[3]`, `328x32` golden yellow) when full (`>= 0.999`)
//!      with `TLHD Timeline[2]` warm-white `AddRGB` breathing highlight inside `x = 36..=291`,
//!      or `LimitBreakFillCharge` (`PartList 1[2]`, `328x32` luminous ice-blue) horizontally
//!      cropped strictly across the reverse-engineered opaque inner span `x = 36..=291` inside
//!      `328px` (`COHD` Node 3 `y=1 SD` / `2/40`)
//!   3. `LimitBreakFrame` (`PartList 1[0]`, `328x40`, ornate metallic bronze bezel)
//! - `WDHD Obj 1 node 2` header: `"极限技"` (`UIColor[1]` `#FFFFFF` + `UIColor[32]` `#F08E37`).

use imgui::{Condition, DrawListMut, FontId, TextureId, Ui, WindowFlags};

use crate::combat::limit_break::LimitBreakSnapshot;
use crate::ffxiv_assets::{HudSprite, PackedHudAtlas};
use crate::hud::draw_glow_text;
use crate::hud::layout::HudLayout;

/// Measured opaque horizontal fill span of `limitbreak_hr1.tex` `part[2]` & `part[3]` (`328x32`):
/// left inner edge = `36px`, right inner edge = `291px` (`width = 255px`).
pub const LB_FILL_LEFT_INSET_FRAC: f32 = 36.0 / 328.0;
pub const LB_FILL_INNER_SPAN_FRAC: f32 = 255.0 / 328.0;
/// Measured opaque vertical solid core of `limitbreak_hr1.tex` `part[2]` & `part[3]` (`328x32`):
/// `y = 8..=23` (`top = 8/32`, `bottom = 24/32`).
pub const LB_FILL_CORE_TOP_FRAC: f32 = 8.0 / 32.0;
pub const LB_FILL_CORE_BOTTOM_FRAC: f32 = 24.0 / 32.0;

/// Select the authentic `LimitBreak.uld` fill sprite for a single gauge segment `[0.0..=1.0]`.
/// - `>= 0.999`: `LimitBreakFillFull` (`part[3]`, golden yellow solid bar)
/// - `> 0.001`: `LimitBreakFillCharge` (`part[2]`, luminous ice-blue charging bar)
/// - otherwise: `None` (empty track only)
#[inline]
pub fn select_segment_sprite(fill: f32) -> Option<HudSprite> {
    let f = fill.clamp(0.0, 1.0);
    if f >= 0.999 {
        Some(HudSprite::LimitBreakFillFull)
    } else if f > 0.001 {
        Some(HudSprite::LimitBreakFillCharge)
    } else {
        None
    }
}

/// Compute the horizontal UV crop fraction `[0.0..=1.0]` for a charging Limit Break segment.
#[inline]
pub fn compute_charging_crop_fraction(segment_fill: f32) -> f32 {
    let f = segment_fill.clamp(0.0, 1.0);
    if f <= 0.001 {
        0.0
    } else {
        (LB_FILL_LEFT_INSET_FRAC + LB_FILL_INNER_SPAN_FRAC * f).clamp(0.0, 1.0)
    }
}

fn lb_window_flags() -> WindowFlags {
    WindowFlags::NO_TITLE_BAR
        | WindowFlags::NO_RESIZE
        | WindowFlags::NO_MOVE
        | WindowFlags::NO_SCROLLBAR
        | WindowFlags::NO_COLLAPSE
        | WindowFlags::NO_BACKGROUND
        | WindowFlags::NO_SAVED_SETTINGS
        | WindowFlags::NO_FOCUS_ON_APPEARING
        | WindowFlags::NO_BRING_TO_FRONT_ON_FOCUS
        | WindowFlags::NO_INPUTS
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

/// Render the click-through top-left 3-segment FFXIV Limit Break gauge (`hud_uploads == 1`).
pub fn render_limit_break_bar(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    cjk_hd_font: Option<FontId>,
    lb: LimitBreakSnapshot,
    layout: &HudLayout,
    time_secs: f32,
) {
    let r = layout.limit_break_bar;
    let u = (r.w / 390.0).clamp(0.65, 1.55);
    let pulse = 0.5 + 0.5 * (time_secs * 4.5).sin();

    let _wp = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
    let _wb = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));

    ui.window("##ffxiv_limit_break_bar")
        .position(r.pos(), Condition::Always)
        .size(r.size(), Condition::Always)
        .flags(lb_window_flags())
        .build(|| {
            let _hd = cjk_hd_font.map(|f| ui.push_font(f));
            let font_scale = if cjk_hd_font.is_some() {
                (0.62 * u).clamp(0.46, 0.90)
            } else {
                (1.04 * u).clamp(0.82, 1.45)
            };
            ui.set_window_font_scale(font_scale);
            let dl = ui.get_window_draw_list();

            // 1. Header text (`WDHD Obj 1 node 2`: `UIColor[1]` white fg + `UIColor[32]` warm gold edge)
            let header_label = match lb.tier {
                1 => "极限技  [LB1 就绪]",
                2 => "极限技  [LB2 就绪]",
                3 => "极限技  [LB3 满槽]",
                _ => "极限技",
            };
            let fg = atlas.combat_colors.action_name_fg;
            let edge = atlas.combat_colors.lb_text_edge;
            draw_glow_text(
                &dl,
                [r.x + (6.0 * u).round(), r.y + (1.0 * u).round()],
                fg,
                [edge[0], edge[1], edge[2], 0.92],
                (1.30 * u).clamp(1.0, 2.0),
                header_label,
            );

            // 2. Three horizontal `LimitBreak.uld` Component 1001 segments (native 328:40 = 8.2:1 ratio).
            // Vertical offsets match `COHD` Node 4 (`y=3 SD, h=12 SD` -> `6/40, 24/40`) and
            // Node 3 (`y=1 SD, h=16 SD` -> `2/40, 32/40`) inside the `40px` HD bezel.
            let title_h = (20.0 * u).round().max(15.0);
            let bar_y = r.y + title_h;
            let avail_h = (r.bottom() - bar_y).max(16.0);
            let seg_overlap = (6.0 * u).round().max(2.0);
            let seg_w = ((r.w + seg_overlap * 2.0) / 3.0).floor().max(48.0);
            let seg_h = (seg_w * (40.0 / 328.0)).round().min(avail_h).max(16.0);
            let track_y_pad = (seg_h * (6.0 / 40.0)).round();
            let track_h = (seg_h * (24.0 / 40.0)).round().max(1.0);
            let fill_y_pad = (seg_h * (2.0 / 40.0)).round();
            let fill_h = (seg_h * (32.0 / 40.0)).round().max(1.0);
            let is_lb3_full = lb.tier >= 3;

            for i in 0..3usize {
                let sx = (r.x + (i as f32) * (seg_w - seg_overlap)).round();
                let frame_p0 = [sx, bar_y];
                let frame_p1 = [sx + seg_w, bar_y + seg_h];

                let track_p0 = [sx, bar_y + track_y_pad];
                let track_p1 = [sx + seg_w, bar_y + track_y_pad + track_h];

                let fill_p0 = [sx, bar_y + fill_y_pad];
                let fill_p1 = [sx + seg_w, bar_y + fill_y_pad + fill_h];

                let inner_x0 = sx + seg_w * LB_FILL_LEFT_INSET_FRAC;
                let inner_x1 = sx + seg_w * (LB_FILL_LEFT_INSET_FRAC + LB_FILL_INNER_SPAN_FRAC);

                // Bottom layer: dark recessed track (`part[1]`)
                draw_sprite(
                    &dl,
                    tex_id,
                    atlas,
                    HudSprite::LimitBreakTrack,
                    track_p0,
                    track_p1,
                    [1.0, 1.0, 1.0, 0.96],
                );

                // Middle layer: golden solid full bar (`part[3]`) or ice-blue charging progress (`part[2]`)
                let fill = lb.segment_fills[i].clamp(0.0, 1.0);
                match select_segment_sprite(fill) {
                    Some(HudSprite::LimitBreakFillFull) => {
                        draw_sprite(
                            &dl,
                            tex_id,
                            atlas,
                            HudSprite::LimitBreakFillFull,
                            fill_p0,
                            fill_p1,
                            [1.0, 1.0, 1.0, 1.0],
                        );
                        // Replicate `TLHD Timeline[2]` `AddRGB` breathing pulse with a warm-white
                        // highlight strictly clipped to the inner core `[36/328..291/328]`.
                        let hl_alpha = if is_lb3_full {
                            0.35 * pulse
                        } else {
                            0.18 * pulse
                        };
                        if hl_alpha > 0.002 {
                            let core_y0 = fill_p0[1] + fill_h * LB_FILL_CORE_TOP_FRAC;
                            let core_y1 = fill_p0[1] + fill_h * LB_FILL_CORE_BOTTOM_FRAC;
                            dl.add_rect(
                                [inner_x0, core_y0],
                                [inner_x1, core_y1],
                                [1.0, 0.97, 0.84, hl_alpha],
                            )
                            .filled(true)
                            .rounding((fill_h * 0.12).clamp(1.0, 3.0))
                            .build();
                        }
                    }
                    Some(HudSprite::LimitBreakFillCharge) => {
                        let crop = compute_charging_crop_fraction(fill);
                        if let Some(uv) = atlas.sprite_uv(HudSprite::LimitBreakFillCharge) {
                            let cropped = uv.crop_horizontal(crop);
                            let clip_x1 = sx + seg_w * crop;
                            dl.add_image(tex_id, fill_p0, [clip_x1, fill_p1[1]])
                                .uv_min(cropped.uv0)
                                .uv_max(cropped.uv1)
                                .col([1.0, 1.0, 1.0, 1.0])
                                .build();
                        }
                    }
                    _ => {}
                }

                // Top layer: ornate bronze metallic bezel (`part[0]`)
                draw_sprite(
                    &dl,
                    tex_id,
                    atlas,
                    HudSprite::LimitBreakFrame,
                    frame_p0,
                    frame_p1,
                    [1.0, 1.0, 1.0, 1.0],
                );
                // LB3 full-gauge synchronized bezel brightening (`TLHD Timeline[2]`)
                if is_lb3_full {
                    let bezel_alpha = 0.22 * pulse;
                    if bezel_alpha > 0.002 {
                        dl.add_rect(
                            [inner_x0, track_p0[1]],
                            [inner_x1, track_p1[1]],
                            [1.0, 0.95, 0.78, bezel_alpha],
                        )
                        .thickness((1.5 * u).clamp(1.0, 2.5))
                        .rounding((track_h * 0.18).clamp(1.0, 3.0))
                        .build();
                    }
                }
            }
            ui.set_window_font_scale(1.0);
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ffxiv_assets::{
        DEFAULT_FFXIV_ROOT, HudAtlasManifest, load_hud_atlas, normalize_ffxiv_root,
    };
    use std::path::Path;

    #[test]
    fn limit_break_charging_crop_stays_inside_measured_inner_bezel_bounds() {
        assert_eq!(compute_charging_crop_fraction(0.0), 0.0);
        let half = compute_charging_crop_fraction(0.5);
        assert!(half > LB_FILL_LEFT_INSET_FRAC && half < LB_FILL_LEFT_INSET_FRAC + LB_FILL_INNER_SPAN_FRAC);
        let full = compute_charging_crop_fraction(1.0);
        assert!((full - (291.0 / 328.0)).abs() < 1e-4);
    }

    #[test]
    fn limit_break_segment_sprite_matrix_matches_lb1_lb2_lb3_states() {
        let full = Some(HudSprite::LimitBreakFillFull);
        let charge = Some(HudSprite::LimitBreakFillCharge);

        let cases: [(u32, u8, [Option<HudSprite>; 3]); 7] = [
            (0, 0, [None, None, None]),
            (500, 0, [charge, None, None]),
            (1000, 1, [full, None, None]),
            (1500, 1, [full, charge, None]),
            (2000, 2, [full, full, None]),
            (2500, 2, [full, full, charge]),
            (3000, 3, [full, full, full]),
        ];

        for (points, expected_tier, expected_sprites) in cases {
            let snap = LimitBreakSnapshot::from_points(points);
            assert_eq!(snap.tier, expected_tier, "unexpected tier for points={points}");
            let actual = [
                select_segment_sprite(snap.segment_fills[0]),
                select_segment_sprite(snap.segment_fills[1]),
                select_segment_sprite(snap.segment_fills[2]),
            ];
            assert_eq!(
                actual, expected_sprites,
                "segment sprite mismatch at points={points} (fills={:?})",
                snap.segment_fills
            );
        }
    }

    fn average_sprite_core_rgb(atlas: &PackedHudAtlas, sprite: HudSprite) -> (f64, f64, f64) {
        let uv = atlas
            .sprite_uv(sprite)
            .unwrap_or_else(|| panic!("missing sprite {sprite:?} in PackedHudAtlas"));
        assert_eq!(
            (uv.width, uv.height),
            (328, 32),
            "expected 328x32 native HR1 part for {sprite:?}"
        );
        let ox = (uv.uv0[0] * (atlas.width as f32)).round() as u32;
        let oy = (uv.uv0[1] * (atlas.height as f32)).round() as u32;
        let mut sum_r = 0u64;
        let mut sum_g = 0u64;
        let mut sum_b = 0u64;
        let mut count = 0u64;
        for ly in 8..=23u32 {
            for lx in 36..=291u32 {
                let idx = (((oy + ly) * atlas.width + (ox + lx)) * 4) as usize;
                sum_r += atlas.rgba[idx] as u64;
                sum_g += atlas.rgba[idx + 1] as u64;
                sum_b += atlas.rgba[idx + 2] as u64;
                count += 1;
            }
        }
        let n = count as f64;
        (sum_r as f64 / n, sum_g as f64 / n, sum_b as f64 / n)
    }

    #[test]
    fn limit_break_real_cn_atlas_pixels_match_gold_full_and_ice_blue_charge_if_present() {
        let root = normalize_ffxiv_root(Path::new(DEFAULT_FFXIV_ROOT));
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let manifest = HudAtlasManifest {
            actions: Vec::new(),
            status_icons: Vec::new(),
            job_sheets: Vec::new(),
        };
        let atlas = load_hud_atlas(&root, &manifest).expect("load CN PackedHudAtlas");

        let (full_r, full_g, full_b) = average_sprite_core_rgb(&atlas, HudSprite::LimitBreakFillFull);
        let (chg_r, chg_g, chg_b) = average_sprite_core_rgb(&atlas, HudSprite::LimitBreakFillCharge);

        eprintln!(
            "[limit_break_bar] LimitBreakFillFull core avgRGB=({full_r:.1}, {full_g:.1}, {full_b:.1}) | LimitBreakFillCharge core avgRGB=({chg_r:.1}, {chg_g:.1}, {chg_b:.1})"
        );

        assert!(
            full_r >= 240.0 && full_g >= 180.0 && full_b <= 40.0,
            "LimitBreakFillFull (part[3]) must be golden yellow, got avgRGB=({full_r:.1}, {full_g:.1}, {full_b:.1})"
        );
        assert!(
            chg_b >= 240.0 && chg_g >= 180.0 && chg_r <= 130.0,
            "LimitBreakFillCharge (part[2]) must be ice-blue, got avgRGB=({chg_r:.1}, {chg_g:.1}, {chg_b:.1})"
        );
    }
}
