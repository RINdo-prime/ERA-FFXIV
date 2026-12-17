//! Authentic 1:1 `.uld` FFXIV Player HP / MP Parameter Bar (`ui/uld/parameter.uld`, `W08a` R2).
//!
//! Directly reverse-engineered from CN FFXIV `ui/uld/parameter.uld` (`WDHD` + `COHD Comp[1001]`):
//! - Exactly 2 side-by-side gauges (`N[3] xy=(96,12) 160x32` HP + `N[4] xy=(256,12) 160x32` MP;
//!   ZERO non-native third SP bar!).
//! - Exact layer order inside `Comp[1001]` (`ui/uld/parameter_gauge_hr1.tex`, single static atlas):
//!   1. `PL[1][5]` (`CastBarTrack`, `#493930` dark recessed trough)
//!   2. `PL[1][4]` (`CastBarFillOrange`, `#ff9100` delayed damage trail)
//!   3. `PL[1][2]` (`CastBarFillSilver`, 9-Slice `tblr=(0,0,7,0)` tinted to native HP emerald green
//!      `mul=(80,80,40) add=(20,75,0)` / MP rose-magenta `UIColor[524]` `#FF7092`)
//!   4. `PL[1][0]` (`CastBarFrame`, `#4C3A26` ornate bronze bevel frame OVER the fill!)
//!   5. Overlapping lower-edge text (`N[2] xy=(5,11)` `"HP"`/`"MP"` + `N[3] xy=(24,7) w=128`
//!      right-aligned bold current value in `UIColor[1]` `#FFFFFF` + `UIColor[23]` `#9D835B` gold edge).

use imgui::{Condition, DrawListMut, FontId, TextureId, Ui, WindowFlags};

use crate::combat::party;
use crate::combat::shield_pool::ShieldSnapshot;
use crate::desktop_data::PlayerDesktopSnapshot;
use crate::ffxiv_assets::{HudSprite, PackedHudAtlas};
use crate::hud::layout::HudLayout;
use crate::hud::{draw_glow_text, draw_three_slice_h};
use crate::input_mode::ControlMode;

/// Per-frame animated state for the player HP/MP parameter bar (delayed drain trail & heal flash).
#[derive(Debug, Clone, Copy, Default)]
pub struct PlayerParamBarState {
    hp_trail_frac: f32,
    last_hp: u32,
    heal_flash_secs: f32,
    initialized: bool,
}

impl PlayerParamBarState {
    pub const fn new() -> Self {
        Self {
            hp_trail_frac: 1.0,
            last_hp: 0,
            heal_flash_secs: 0.0,
            initialized: false,
        }
    }

    pub fn reset(&mut self) {
        self.hp_trail_frac = 1.0;
        self.last_hp = 0;
        self.heal_flash_secs = 0.0;
        self.initialized = false;
    }

    /// Advance delayed HP drain trail and brief heal feedback flash.
    pub fn update(&mut self, hp: u32, max_hp: u32, dt: f32) {
        if max_hp == 0 {
            return;
        }
        let frac = (hp as f32 / max_hp as f32).clamp(0.0, 1.0);
        let dt_c = dt.clamp(0.0, 0.25);
        if !self.initialized {
            self.hp_trail_frac = frac;
            self.last_hp = hp;
            self.heal_flash_secs = 0.0;
            self.initialized = true;
            return;
        }
        let healed = hp > self.last_hp && (hp - self.last_hp) >= 8;
        if healed {
            self.heal_flash_secs = 0.45;
        } else {
            self.heal_flash_secs = (self.heal_flash_secs - dt_c).max(0.0);
        }
        self.last_hp = hp;

        if healed || frac >= self.hp_trail_frac {
            self.hp_trail_frac = frac;
        } else {
            self.hp_trail_frac = (self.hp_trail_frac - dt_c * 0.60).max(frac);
        }
    }

    #[inline]
    pub fn hp_trail_fraction(&self) -> f32 {
        self.hp_trail_frac
    }

    #[inline]
    pub fn heal_flash_alpha(&self) -> f32 {
        (self.heal_flash_secs / 0.45).clamp(0.0, 1.0)
    }
}

fn param_window_flags(interactive: bool) -> WindowFlags {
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

/// Computed normalized fractions for FFXIV bright-yellow HP barrier overlay.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShieldBarFractions {
    pub base_end: f32,
    pub total_end: f32,
    pub has_catalyze: bool,
    pub overflow: bool,
}

/// Map a live `ShieldSnapshot` onto `[0.0..=1.0]` HP bar fractions.
/// Standard barriers fill `[0..base_end]` in bright yellow. Crit Catalyze extends
/// `[base_end..total_end]` in gold-amber.
pub fn compute_shield_bar_fractions(shield: ShieldSnapshot, max_hp: u32) -> ShieldBarFractions {
    let denom = max_hp.max(shield.max_hp.max(0) as u32).max(1) as f32;
    let cat = shield.catalyze_shield.max(0) as f32;
    let total = shield.total_shield.max(0) as f32;
    let base = (total - cat).max(0.0);
    let base_end = (base / denom).clamp(0.0, 1.0);
    let total_end = (total / denom).clamp(base_end, 1.0);
    ShieldBarFractions {
        base_end,
        total_end,
        has_catalyze: cat > 0.0,
        overflow: total > denom,
    }
}

/// Render authentic 1:1 `Parameter.uld` HP & MP gauges (`N[3]` + `N[4]`).
#[allow(clippy::too_many_arguments)]
pub fn render_player_param_bar(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    cjk_font: Option<FontId>,
    snap: &PlayerDesktopSnapshot,
    mp_override: Option<(u32, u32)>,
    anim: &PlayerParamBarState,
    layout: &HudLayout,
    mode: ControlMode,
    time_secs: f32,
) -> bool {
    if !snap.valid || snap.max_hp == 0 {
        return false;
    }

    let r = layout.player_param_bar;
    let interactive = mode == ControlMode::Mmo;
    let mut hovered = false;

    let _pad = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
    let _bdr = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));

    ui.window("##ffxiv_player_param_bar")
        .position(r.pos(), Condition::Always)
        .size(r.size(), Condition::Always)
        .flags(param_window_flags(interactive))
        .build(|| {
            let _font_tok = cjk_font.map(|f| ui.push_font(f));
            hovered = interactive && ui.is_window_hovered();
            let dl = ui.get_window_draw_list();

            let hp_frac = (snap.hp as f32 / snap.max_hp as f32).clamp(0.0, 1.0);
            let (mp_cur, mp_max) = mp_override.unwrap_or((snap.fp, snap.max_fp));
            let mp_frac = if mp_max > 0 {
                (mp_cur as f32 / mp_max as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };

            // Authentic `Parameter.uld` proportions: two identical `160x32` SD gauges side-by-side
            // with an 8px native separation gap (`N[3] x=96 w=160`, `N[4] x=256 w=160`).
            let gap = (r.w * 0.025).clamp(6.0, 14.0).round();
            let bar_w = ((r.w - gap) * 0.5).floor();
            // Scale factor relative to SD `160x32` component box
            let comp_s = (bar_w / 160.0).min(r.h / 32.0).clamp(0.65, 2.2);
            let gauge_h = (20.0 * comp_s).round().max(14.0);
            let comp_y = r.y + ((r.h - 32.0 * comp_s) * 0.5).max(0.0).round();

            // Authentic `Parameter.uld` colors:
            // - HP: `Comp[1001] N[5]` emerald green (`UIColor[67]` / `mul=(80,80,40) add=(20,75,0)`)
            // - MP: `UIColor[524]` `#FF7092` rose-magenta
            // - Text: `UIColor[1]` `#FFFFFF` + `UIColor[23]` `#9D835B` warm bronze-gold edge!
            let low_hp = hp_frac > 0.0 && hp_frac < 0.25;
            let low_pulse = if low_hp {
                0.5 + 0.5 * (time_secs * 6.5).sin()
            } else {
                0.0
            };
            let hp_fill_col = if low_hp {
                [
                    1.0,
                    0.34 + 0.22 * low_pulse,
                    0.28 + 0.16 * low_pulse,
                    1.0,
                ]
            } else {
                // Bright authentic FFXIV HP bar green (multiplied against silver `PL[1][2]` `#636363`)
                [0.62, 1.0, 0.42, 1.0]
            };
            let mp_fill_col = [1.0, 0.52, 0.72, 1.0];
            let text_fg = atlas.ui_colors.cast_text_fg; // UIColor[1] #FFFFFF
            let text_edge = [
                atlas.ui_colors.cast_text_edge[0],
                atlas.ui_colors.cast_text_edge[1],
                atlas.ui_colors.cast_text_edge[2],
                0.96,
            ]; // UIColor[23] #9D835B warm gold edge

            // 1. Left Gauge: HP (`N[3]`) + live FFXIV bright-yellow barrier overlay (`ShieldPool`)
            let player_shield = party::party_snapshot()[0]
                .and_then(|m| party::shield_snapshot(m.target))
                .unwrap_or_default();
            draw_native_parameter_gauge(
                ui,
                &dl,
                tex_id,
                atlas,
                [r.x, comp_y],
                bar_w,
                gauge_h,
                comp_s,
                "HP",
                snap.hp,
                hp_frac,
                anim.hp_trail_fraction(),
                anim.heal_flash_alpha(),
                Some((player_shield, snap.max_hp)),
                hp_fill_col,
                text_fg,
                text_edge,
            );

            // 2. Right Gauge: MP (`N[4]`, native FFXIV job MP when overridden, else Elden Ring FP)
            draw_native_parameter_gauge(
                ui,
                &dl,
                tex_id,
                atlas,
                [r.x + bar_w + gap, comp_y],
                bar_w,
                gauge_h,
                comp_s,
                "MP",
                mp_cur,
                mp_frac,
                mp_frac,
                0.0,
                None,
                mp_fill_col,
                text_fg,
                text_edge,
            );

            // Rich hover tooltip showing exact `current / max` (including Stamina/RL readout without cluttering the native 2-bar HUD!)
            if hovered {
                ui.tooltip(|| {
                    ui.text_colored(
                        atlas.combat_colors.chat_system_fg,
                        format!("{}  ·  RL {}", snap.character_name, snap.rune_level),
                    );
                    ui.separator();
                    ui.text(format!("HP: {} / {}", snap.hp, snap.max_hp));
                    if player_shield.total_shield > 0 {
                        let other = player_shield.total_shield
                            .saturating_sub(player_shield.base_shield)
                            .saturating_sub(player_shield.catalyze_shield);
                        let other = if other > 0 { format!(" / 伴飞 {other}") } else { String::new() };
                        ui.text_colored(
                            [1.0, 0.90, 0.34, 1.0],
                            format!(
                                "护盾: +{} (鼓舞 {} / 激励 {}{other})",
                                player_shield.total_shield,
                                player_shield.base_shield,
                                player_shield.catalyze_shield
                            ),
                        );
                    }
                    if let Some((jcur, jmax)) = mp_override {
                        ui.text(format!("MP (职业魔力): {jcur} / {jmax}"));
                        ui.text(format!("FP (原版专注): {} / {}", snap.fp, snap.max_fp));
                    } else {
                        ui.text(format!("MP (专注): {} / {}", snap.fp, snap.max_fp));
                    }
                    ui.text(format!("精力 (Stamina): {} / {}", snap.stamina, snap.max_stamina));
                });
            }
        });

    hovered
}

#[allow(clippy::too_many_arguments)]
fn draw_native_parameter_gauge(
    ui: &Ui,
    dl: &DrawListMut<'_>,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    origin: [f32; 2],
    w: f32,
    gauge_h: f32,
    comp_s: f32,
    label: &str,
    current_val: u32,
    frac: f32,
    trail_frac: f32,
    heal_flash: f32,
    shield: Option<(ShieldSnapshot, u32)>,
    fill_tint: [f32; 4],
    text_fg: [f32; 4],
    text_edge: [f32; 4],
) {
    let x0 = origin[0];
    let y0 = origin[1];
    let x1 = x0 + w;
    let y1 = y0 + gauge_h;

    // `Parameter_Gauge_hr1.tex` (`320x40` HD): inner fill occupies x=12..307, y=12..27 -> exact 7px SD border!
    let cap_px = (7.0 * comp_s).round().clamp(4.0, 14.0);
    let inner_x0 = x0 + cap_px * 0.85;
    let inner_x1 = x1 - cap_px * 0.85;
    let inner_w = (inner_x1 - inner_x0).max(1.0);

    // Layer 1 (`N[8] PL[1][5]`): Dark recessed brown-black track (`CastBarTrack`)
    if let Some(uv) = atlas.sprite_uv(HudSprite::CastBarTrack) {
        draw_three_slice_h(dl, tex_id, uv, [x0, y0], [x1, y1], cap_px, cap_px, [1.0, 1.0, 1.0, 0.98]);
    } else {
        dl.add_rect([x0, y0], [x1, y1], [0.16, 0.12, 0.10, 0.94])
            .rounding(3.0)
            .filled(true)
            .build();
    }

    // Layer 2 (`N[6] PL[1][4]`): Delayed amber-orange damage drain trail (`CastBarFillOrange`)
    let tf = trail_frac.clamp(frac, 1.0);
    if tf > frac + 0.004 {
        let tx0 = inner_x0 + inner_w * frac;
        let tx1 = inner_x0 + inner_w * tf;
        if let Some(uv) = atlas.sprite_uv(HudSprite::CastBarFillOrange) {
            dl.with_clip_rect([tx0, y0], [tx1, y1], || {
                draw_three_slice_h(
                    dl,
                    tex_id,
                    uv,
                    [x0, y0],
                    [x1, y1],
                    cap_px,
                    cap_px,
                    [1.0, 0.88, 0.72, 0.95],
                );
            });
        }
    }

    // Layer 3 (`N[5] PL[1][2]`): Authentic 9-Slice gauge fill clipped to `[0..frac]`
    if frac > 0.002 {
        let fx1 = inner_x0 + inner_w * frac;
        if let Some(uv) = atlas.sprite_uv(HudSprite::CastBarFillSilver) {
            // Boost brightness cleanly because `PL[1][2]` average luminance is `#636363` (~0.39);
            // draw solid vibrant core + silver specular sheen over it so colors match live FFXIV!
            let core_y0 = y0 + gauge_h * 0.30;
            let core_y1 = y0 + gauge_h * 0.68;
            dl.add_rect_filled_multicolor(
                [inner_x0, core_y0],
                [fx1, core_y1],
                [
                    (fill_tint[0] * 1.05).min(1.0),
                    (fill_tint[1] * 1.05).min(1.0),
                    (fill_tint[2] * 1.05).min(1.0),
                    0.96,
                ],
                [
                    (fill_tint[0] * 1.05).min(1.0),
                    (fill_tint[1] * 1.05).min(1.0),
                    (fill_tint[2] * 1.05).min(1.0),
                    0.96,
                ],
                [
                    fill_tint[0] * 0.58,
                    fill_tint[1] * 0.58,
                    fill_tint[2] * 0.58,
                    0.98,
                ],
                [
                    fill_tint[0] * 0.58,
                    fill_tint[1] * 0.58,
                    fill_tint[2] * 0.58,
                    0.98,
                ],
            );
            dl.with_clip_rect([x0, y0], [fx1, y1], || {
                draw_three_slice_h(
                    dl,
                    tex_id,
                    uv,
                    [x0, y0],
                    [x1, y1],
                    cap_px,
                    cap_px,
                    [fill_tint[0], fill_tint[1], fill_tint[2], 0.55],
                );
            });
        }
    }

    // Layer 3b: Authentic FFXIV bright-yellow HP Barrier / Shield overlay (Galvanize + Catalyze)
    // drawn OVER the HP fill and UNDER the ornate bronze frame (`CastBarFrame`).
    if let Some((sh, max_hp)) = shield.filter(|(s, _)| s.total_shield > 0) {
        let sf = compute_shield_bar_fractions(sh, max_hp);
        let core_y0 = y0 + gauge_h * 0.28;
        let core_y1 = y0 + gauge_h * 0.72;
        if sf.base_end > 0.002 {
            let bx1 = inner_x0 + inner_w * sf.base_end;
            dl.add_rect_filled_multicolor(
                [inner_x0, core_y0],
                [bx1, core_y1],
                [1.0, 0.94, 0.36, 0.96],
                [1.0, 0.94, 0.36, 0.96],
                [0.92, 0.72, 0.12, 0.98],
                [0.92, 0.72, 0.12, 0.98],
            );
        }
        if sf.total_end > sf.base_end + 0.002 {
            let cx0 = inner_x0 + inner_w * sf.base_end;
            let cx1 = inner_x0 + inner_w * sf.total_end;
            dl.add_rect_filled_multicolor(
                [cx0, core_y0],
                [cx1, core_y1],
                [1.0, 0.80, 0.22, 0.98],
                [1.0, 0.80, 0.22, 0.98],
                [0.96, 0.56, 0.08, 1.0],
                [0.96, 0.56, 0.08, 1.0],
            );
            if sf.base_end > 0.002 {
                dl.add_line([cx0, core_y0], [cx0, core_y1], [1.0, 0.98, 0.80, 0.95])
                    .thickness((1.5 * comp_s).clamp(1.0, 2.5))
                    .build();
            }
        }
        let sx1 = inner_x0 + inner_w * sf.total_end;
        if let Some(uv) = atlas.sprite_uv(HudSprite::CastBarGlow) {
            dl.with_clip_rect([x0, y0], [sx1 + 2.0, y1], || {
                draw_three_slice_h(
                    dl,
                    tex_id,
                    uv,
                    [x0, y0],
                    [x1, y1],
                    cap_px,
                    cap_px,
                    if sf.has_catalyze || sf.overflow {
                        [1.0, 0.86, 0.28, 0.68]
                    } else {
                        [1.0, 0.94, 0.45, 0.52]
                    },
                );
            });
        }
        dl.add_line([sx1, core_y0], [sx1, core_y1], [1.0, 1.0, 0.86, 0.95])
            .thickness((1.5 * comp_s).clamp(1.0, 2.5))
            .build();
    }

    // Brief luminous white-green heal pulse (`CastBarGlow` `PL[1][1]`)
    if heal_flash > 0.02 {
        if let Some(uv) = atlas.sprite_uv(HudSprite::CastBarGlow) {
            draw_three_slice_h(
                dl,
                tex_id,
                uv,
                [x0, y0],
                [x1, y1],
                cap_px,
                cap_px,
                [0.75, 1.0, 0.78, heal_flash * 0.72],
            );
        }
    }

    // Layer 4 (`N[4] PL[1][0]`): Ornate FFXIV bronze-gold frame OVER the fill!
    if let Some(uv) = atlas.sprite_uv(HudSprite::CastBarFrame) {
        draw_three_slice_h(
            dl,
            tex_id,
            uv,
            [x0, y0],
            [x1, y1],
            cap_px,
            cap_px,
            [1.0, 1.0, 1.0, 1.0],
        );
    }

    // Layer 5 (`N[2]` & `N[3]`): Authentic FFXIV text overlapping the LOWER edge of the bar!
    // Left `N[2] xy=(5,11)` (`HP` / `MP`), Right `N[3] xy=(24,7) w=128` right-aligned current value!
    let text_y_label = y0 + (11.0 * comp_s).round();
    let text_y_val = y0 + (9.0 * comp_s).round();
    let label_x = x0 + (5.0 * comp_s).round();
    let val_str = format!("{current_val}");
    let val_sz = ui.calc_text_size(&val_str);
    let val_x = (x1 - (6.0 * comp_s).round() - val_sz[0]).max(label_x + (24.0 * comp_s));

    let glow_r = (1.35 * comp_s).clamp(1.0, 2.0);
    draw_glow_text(dl, [label_x, text_y_label], text_fg, text_edge, glow_r, label);
    draw_glow_text(dl, [val_x, text_y_val], text_fg, text_edge, glow_r, &val_str);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn param_bar_state_tracks_damage_trail_and_heal_flash() {
        let mut st = PlayerParamBarState::new();
        st.update(1000, 1000, 0.016);
        assert!((st.hp_trail_fraction() - 1.0).abs() < 1e-4);
        assert!(st.heal_flash_alpha() < 1e-4);

        st.update(500, 1000, 0.016);
        assert!(st.hp_trail_fraction() > 0.90 && st.hp_trail_fraction() < 1.0);

        for _ in 0..80 {
            st.update(500, 1000, 0.016);
        }
        assert!((st.hp_trail_fraction() - 0.50).abs() < 1e-3);

        st.update(850, 1000, 0.016);
        assert!(st.heal_flash_alpha() > 0.95);
        assert!((st.hp_trail_fraction() - 0.85).abs() < 1e-4);
    }

    #[test]
    fn shield_bar_fractions_distinguish_galvanize_catalyze_and_shrink_on_damage() {
        let normal = ShieldSnapshot {
            base_shield: 540,
            catalyze_shield: 0,
            total_shield: 540,
            max_hp: 1800,
        };
        let f_norm = compute_shield_bar_fractions(normal, 1800);
        assert!((f_norm.base_end - 0.30).abs() < 1e-4);
        assert!((f_norm.total_end - 0.30).abs() < 1e-4);
        assert!(!f_norm.has_catalyze && !f_norm.overflow);

        let crit_double = ShieldSnapshot {
            base_shield: 540,
            catalyze_shield: 540,
            total_shield: 1080,
            max_hp: 1800,
        };
        let f_crit = compute_shield_bar_fractions(crit_double, 1800);
        assert!((f_crit.base_end - 0.30).abs() < 1e-4);
        assert!((f_crit.total_end - 0.60).abs() < 1e-4);
        assert!(f_crit.has_catalyze && !f_crit.overflow);

        let after_hit = ShieldSnapshot {
            base_shield: 0,
            catalyze_shield: 360,
            total_shield: 360,
            max_hp: 1800,
        };
        let f_hit = compute_shield_bar_fractions(after_hit, 1800);
        assert_eq!(f_hit.base_end, 0.0);
        assert!((f_hit.total_end - 0.20).abs() < 1e-4);
        assert!(f_hit.has_catalyze);

        use crate::combat::shield_pool::{ShieldKind, ShieldPool};
        use std::time::{Duration, Instant};
        let now = Instant::now();
        let mut pool = ShieldPool::default();
        pool.grant(ShieldKind::Seraphic, 180, Duration::from_secs(30), now);
        let f_seraphic = compute_shield_bar_fractions(pool.snapshot(1800, now), 1800);
        assert_eq!(f_seraphic.base_end, 0.10);
        assert_eq!(f_seraphic.total_end, 0.10);
        assert!(!f_seraphic.has_catalyze);

        let massive = ShieldSnapshot {
            base_shield: 1200,
            catalyze_shield: 1200,
            total_shield: 2400,
            max_hp: 1800,
        };
        let f_over = compute_shield_bar_fractions(massive, 1800);
        assert_eq!(f_over.total_end, 1.0);
        assert!(f_over.overflow);
    }
}
