//! 100% Authentic 1:1 CN FFXIV `.uld` Samurai Job Gauges (`jobhudsam0.uld` + `jobhudsam1.uld`,
//! `W08a` Round 2):
//! - Positioned on the RIGHT side (`layout.job_gauge`), completely clear of Elden Ring's
//!   bottom-center dialogue box, with ZERO opaque bounding box.
//! - **Sen Triad (`jobhudsam1.uld`, `170x156` SD)**: Authentic triangular layout (`雪` top-center
//!   `(44,4)`, `月` bottom-left `(0,76)`, `花` bottom-right `(90,73)`) with full 49-timeline
//!   light-up transition (`SEN_FLASH_CORE` white burst -> lit tsuba -> colored crest + dual-layer
//!   kanji `WHITE`+`GLOW` + expanding `HALO` -> steady breathing `PULSE`, plus smooth consume fade).
//! - **Kenki Katana (`jobhudsam0.uld`, `330x88` SD)**: Tassel + Silver/Red/Glow Blade + Hilt +
//!   authentic `KENKI_NUM_BG` black ink oval backing plate ABOVE the hilt (`N[18]` `(30,2)`) with
//!   bold bare number (`UIColor[1]` `#ffffff` + `UIColor[23]` `#9d835b` gold edge — NO `"剑气 xx/100"`).
//! - **Meditation 3-Diamond Tray (`jobhudsam0.uld N[19]`)**: Repositioned directly UNDERNEATH the
//!   katana HILT (`xy=(0,24)`) with `Comp[1003]` 28-timeline gem slam-in (`sc 2.0->1.0`),
//!   horizontal white `KENKI_SLASH_FLARE` sweep, orange `MEDITATION_GLOW` burst (`sc 1.5->0.57`),
//!   and 3-stack Shoha `KENKI_STAR_BURST` aura.
//! - Core Buff & DoT Timer Strip + Iaijutsu 1.3s Cast Bar.

use imgui::{Condition, DrawListMut, TextureId, Ui, WindowFlags};

use er_ffxiv_core::ffxiv_assets::{HudSprite, PackedHudAtlas};
use er_ffxiv_core::hud::cast_bar::{self, PlayerCastBarView};
use er_ffxiv_core::hud::layout::HudLayout;
use er_ffxiv_core::hud::draw_glow_text;

use crate::assets::sprites;
use crate::samurai::{ActiveCastKind, SamuraiHudSnapshot};

/// Verified `UIColor.exd` colors for `jobhudsam0.uld` Kenki numeric readout.
const UICOLOR_WHITE_FG: [f32; 4] = [1.0, 1.0, 1.0, 1.0]; // UIColor[1] #ffffff
const UICOLOR_KENKI_CAP_FG: [f32; 4] = [1.0, 0.90, 0.62, 1.0];
const UICOLOR_KENKI_CAP_EDGE: [f32; 4] = [0.78, 0.24, 0.12, 0.98];

/// Exact socket centers measured from `jobhudsam0.uld` `N[20..22]` relative to `N[23]`
/// (`MEDITATION_TRAY` `xy=(1,5) wh=(102x64)` SD, `hr1=(0,352,204,124)`):
/// - `N[20]` Left gem `xy=(17,29) 24x20`   -> rel `(16..40, 24..44)` -> center `(28/102, 34/64)`
/// - `N[21]` Center gem `xy=(40,23) 24x20` -> rel `(39..63, 18..38)` -> center `(51/102, 28/64)`
/// - `N[22]` Right gem `xy=(63,29) 24x20`  -> rel `(62..86, 24..44)` -> center `(74/102, 34/64)`
const MEDITATION_SOCKET_CENTERS: [(f32, f32); 3] = [
    (28.0 / 102.0, 34.0 / 64.0), // Left diamond
    (51.0 / 102.0, 28.0 / 64.0), // Top-center diamond
    (74.0 / 102.0, 34.0 / 64.0), // Right diamond
];

/// Smooth 1:1 `TLHD` timeline animation state for Samurai 3-Sen, Meditation 3-Diamonds, and Kenki cap.
#[derive(Debug, Clone)]
pub struct SamuraiGaugeAnimState {
    sen_lit_t: [f32; 3],
    sen_fade_t: [f32; 3],
    prev_sen: [bool; 3],
    med_lit_t: [f32; 3],
    med_full_t: f32,
    prev_med: u8,
    kenki_cap_t: f32,
    prev_kenki: u8,
    last_time_secs: Option<f32>,
}

impl Default for SamuraiGaugeAnimState {
    fn default() -> Self {
        Self::new()
    }
}

impl SamuraiGaugeAnimState {
    pub fn new() -> Self {
        Self {
            sen_lit_t: [10.0; 3],
            sen_fade_t: [10.0; 3],
            prev_sen: [false; 3],
            med_lit_t: [10.0; 3],
            med_full_t: 10.0,
            prev_med: 0,
            kenki_cap_t: 10.0,
            prev_kenki: 0,
            last_time_secs: None,
        }
    }

    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Advance animation clocks and detect rising/falling transitions for 3-Sen, Meditation, and Kenki cap.
    pub fn update(&mut self, snap: &SamuraiHudSnapshot, time_secs: f32) {
        let dt = match self.last_time_secs {
            Some(prev) => (time_secs - prev).clamp(0.0, 0.15),
            None => 0.0,
        };
        self.last_time_secs = Some(time_secs);

        let cur_sen = [snap.sen_setsu, snap.sen_getsu, snap.sen_ka];
        for i in 0..3 {
            if cur_sen[i] && !self.prev_sen[i] {
                self.sen_lit_t[i] = 0.0;
                self.sen_fade_t[i] = 10.0;
            } else if !cur_sen[i] && self.prev_sen[i] {
                self.sen_fade_t[i] = 0.0;
            } else if cur_sen[i] {
                self.sen_lit_t[i] = (self.sen_lit_t[i] + dt).min(10.0);
            } else {
                self.sen_fade_t[i] = (self.sen_fade_t[i] + dt).min(10.0);
            }
            self.prev_sen[i] = cur_sen[i];
        }

        let cur_med = snap.meditation.min(3);
        for i in 0..3usize {
            let now_on = (cur_med as usize) > i;
            let was_on = (self.prev_med as usize) > i;
            if now_on && !was_on {
                self.med_lit_t[i] = 0.0;
            } else if now_on {
                self.med_lit_t[i] = (self.med_lit_t[i] + dt).min(10.0);
            } else {
                self.med_lit_t[i] = 10.0;
            }
        }
        if cur_med >= 3 && self.prev_med < 3 {
            self.med_full_t = 0.0;
        } else {
            self.med_full_t = (self.med_full_t + dt).min(10.0);
        }
        self.prev_med = cur_med;

        let cap = snap.kenki_max.max(1);
        if snap.kenki >= cap && self.prev_kenki < cap {
            self.kenki_cap_t = 0.0;
        } else {
            self.kenki_cap_t = (self.kenki_cap_t + dt).min(10.0);
        }
        self.prev_kenki = snap.kenki;
    }
}

fn hud_window_flags() -> WindowFlags {
    WindowFlags::NO_TITLE_BAR
        | WindowFlags::NO_RESIZE
        | WindowFlags::NO_MOVE
        | WindowFlags::NO_SCROLLBAR
        | WindowFlags::NO_COLLAPSE
        | WindowFlags::NO_BACKGROUND
        | WindowFlags::NO_SAVED_SETTINGS
        | WindowFlags::NO_FOCUS_ON_APPEARING
        | WindowFlags::NO_BRING_TO_FRONT_ON_FOCUS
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

#[inline]
fn draw_centered_sprite(
    dl: &DrawListMut<'_>,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    sprite: HudSprite,
    cx: f32,
    cy: f32,
    w: f32,
    h: f32,
    tint: [f32; 4],
) {
    if tint[3] <= 0.005 || w <= 0.5 || h <= 0.5 {
        return;
    }
    draw_sprite(
        dl,
        tex_id,
        atlas,
        sprite,
        [cx - w * 0.5, cy - h * 0.5],
        [cx + w * 0.5, cy + h * 0.5],
        tint,
    );
}

#[inline]
fn ease_out_cubic(x: f32) -> f32 {
    let t = x.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// Draw centered authentic CN FFXIV `MiedingerMid_36` wide geometric bitmap digits (already
/// packed in `PackedHudAtlas::gauge_num_font`) for the Samurai Kenki readout, matching original
/// FFXIV Samurai HUD (`jobhudsam0.uld` bold squared white numerals over dark ink plate).
#[allow(clippy::too_many_arguments)]
fn draw_kenki_miedinger_number(
    ui: &Ui,
    dl: &DrawListMut<'_>,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    center: [f32; 2],
    target_h: f32,
    u: f32,
    fg_col: [f32; 4],
    edge_col: [f32; 4],
    text: &str,
) {
    let ffont = &atlas.gauge_num_font;
    let all_present = !text.is_empty()
        && ffont.line_height > 1.0
        && text.chars().all(|c| ffont.glyphs.contains_key(&c));
    if !all_present {
        let num_font_scale = (1.30 * u).clamp(1.0, 1.75);
        ui.set_window_font_scale(num_font_scale);
        let [nw, nh] = ui.calc_text_size(text);
        draw_glow_text(
            dl,
            [(center[0] - nw * 0.5).round(), (center[1] - nh * 0.52).round()],
            fg_col,
            edge_col,
            (1.4 * u).clamp(1.1, 2.0),
            text,
        );
        ui.set_window_font_scale(1.0);
        return;
    }

    let g_scale = target_h / ffont.line_height;
    let tracking = 0.4 * g_scale;
    let mut total_w = 0.0f32;
    let mut max_gh = 0.0f32;
    for (idx, ch) in text.chars().enumerate() {
        if let Some(g) = ffont.glyphs.get(&ch) {
            total_w += g.advance_px * g_scale;
            max_gh = max_gh.max(g.glyph_h * g_scale);
            if idx + 1 < text.len() {
                total_w += tracking;
            }
        }
    }
    let start_x = center[0] - total_w * 0.5;
    let top_y = center[1] - max_gh * 0.52;

    // Pass 1: Crisp subtle outline (`edge_uv`)
    let mut cur_x = start_x;
    for ch in text.chars() {
        if let Some(g) = ffont.glyphs.get(&ch) {
            let pad = g.pad_px * g_scale;
            let x0 = cur_x + g.draw_x_nudge * g_scale - pad;
            let y0 = top_y - pad;
            let x1 = x0 + (g.glyph_w + g.pad_px * 2.0) * g_scale;
            let y1 = y0 + (g.glyph_h + g.pad_px * 2.0) * g_scale;
            dl.add_image(tex_id, [x0, y0], [x1, y1])
                .uv_min(g.edge_uv.uv0)
                .uv_max(g.edge_uv.uv1)
                .col(edge_col)
                .build();
            cur_x += g.advance_px * g_scale + tracking;
        }
    }

    // Pass 2: Bold pure white wide geometric `MiedingerMid` digit core (`fill_uv`)
    cur_x = start_x;
    for ch in text.chars() {
        if let Some(g) = ffont.glyphs.get(&ch) {
            let x0 = cur_x + g.draw_x_nudge * g_scale;
            let y0 = top_y;
            let x1 = x0 + g.glyph_w * g_scale;
            let y1 = y0 + g.glyph_h * g_scale;
            dl.add_image(tex_id, [x0, y0], [x1, y1])
                .uv_min(g.fill_uv.uv0)
                .uv_max(g.fill_uv.uv1)
                .col(fg_col)
                .build();
            cur_x += g.advance_px * g_scale + tracking;
        }
    }
}

/// Render the authentic 1:1 CN FFXIV Samurai Job Gauge cluster (Sen Triad + Kenki Katana +
/// Hilt-Mounted Meditation 3-Diamond Tray), Core Buff timer strip, and Iaijutsu 1.3s Cast Bar.
/// Returns `true` if the mouse cursor is hovering any of these gauge regions.
#[allow(clippy::too_many_arguments)]
pub fn render_samurai_gauges(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    snap: &SamuraiHudSnapshot,
    anim: &mut SamuraiGaugeAnimState,
    layout: &HudLayout,
    time_secs: f32,
    mode: er_ffxiv_core::input_mode::ControlMode,
) -> (bool, Option<er_ffxiv_core::hud::hotbar::StatusHoverInfo>) {
    anim.update(snap, time_secs);
    let mut hovered = false;

    // 1. Core Buff & DoT Timer Strip (bottom-center directly above Cast Bar)
    let hovered_buff = render_buff_strip(ui, tex_id, atlas, snap, layout, mode);
    if hovered_buff.is_some() {
        hovered = true;
    }

    // 2. Main Job Gauge Cluster (RIGHT side, completely clear of Elden Ring dialogue!)
    hovered |= render_job_gauge_cluster(ui, tex_id, atlas, snap, anim, layout, time_secs);

    // 3. Iaijutsu 1.3s Cast Bar (or Interrupt Red Flash)
    hovered |= render_cast_bar(ui, tex_id, atlas, snap, layout, time_secs);

    (hovered, hovered_buff)
}

#[allow(clippy::too_many_arguments)]
fn render_job_gauge_cluster(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    snap: &SamuraiHudSnapshot,
    anim: &SamuraiGaugeAnimState,
    layout: &HudLayout,
    time_secs: f32,
) -> bool {
    let mut hovered = false;
    let r = layout.job_gauge;

    let _pad = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
    let _bdr = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));

    ui.window("##sam_job_gauge")
        .position(r.pos(), Condition::Always)
        .size(r.size(), Condition::Always)
        .flags(hud_window_flags())
        .build(|| {
            hovered = ui.is_window_hovered();
            let dl = ui.get_window_draw_list();
            let pulse = 0.5 + 0.5 * (time_secs * 4.2).sin();

            // Uniform scale from native combined SD canvas:
            // Left: `jobhudsam1.uld` 3-Sen triad (`170x156` SD)
            // Gap:  `12` SD
            // Right: `jobhudsam0.uld` Kenki Katana + Under-Hilt Meditation (`336x118` SD)
            // Total combined SD footprint: `518 x 162` SD
            let u = (r.w / 518.0).min(r.h / 162.0).max(0.45);
            let total_w = 518.0 * u;
            let total_h = 162.0 * u;
            let ox = (r.x + (r.w - total_w) * 0.5).round();
            let oy = (r.y + (r.h - total_h) * 0.5).round();

            // =========================================================================
            // LEFT BLOCK: `jobhudsam1.uld` 1:1 Triangular 3-Sen Triad (`170x156` SD)
            // =========================================================================
            struct SenDef {
                active: bool,
                sd_x: f32,
                sd_y: f32,
                dark: HudSprite,
                lit: HudSprite,
                halo: HudSprite,
                pulse_sp: HudSprite,
                kanji: HudSprite,
                kanji_white: HudSprite,
                kanji_glow: HudSprite,
            }
            let sen_defs = [
                // 雪 Setsu (`N[3]` top-center: `xy=(44, 4) 80x80` SD)
                SenDef {
                    active: snap.sen_setsu,
                    sd_x: 44.0,
                    sd_y: 4.0,
                    dark: sprites::SEN_SETSU_DARK,
                    lit: sprites::SEN_SETSU_LIT,
                    halo: sprites::SEN_SETSU_HALO,
                    pulse_sp: sprites::SEN_SETSU_PULSE,
                    kanji: sprites::SEN_SETSU_KANJI,
                    kanji_white: sprites::SEN_SETSU_KANJI_WHITE,
                    kanji_glow: sprites::SEN_SETSU_KANJI_GLOW,
                },
                // 月 Getsu (`N[15]` bottom-left: `xy=(0, 76) 80x80` SD)
                SenDef {
                    active: snap.sen_getsu,
                    sd_x: 0.0,
                    sd_y: 76.0,
                    dark: sprites::SEN_GETSU_DARK,
                    lit: sprites::SEN_GETSU_LIT,
                    halo: sprites::SEN_GETSU_HALO,
                    pulse_sp: sprites::SEN_GETSU_PULSE,
                    kanji: sprites::SEN_GETSU_KANJI,
                    kanji_white: sprites::SEN_GETSU_KANJI_WHITE,
                    kanji_glow: sprites::SEN_GETSU_KANJI_GLOW,
                },
                // 花 Ka (`N[27]` bottom-right: `xy=(90, 73) 80x80` SD)
                SenDef {
                    active: snap.sen_ka,
                    sd_x: 90.0,
                    sd_y: 73.0,
                    dark: sprites::SEN_KA_DARK,
                    lit: sprites::SEN_KA_LIT,
                    halo: sprites::SEN_KA_HALO,
                    pulse_sp: sprites::SEN_KA_PULSE,
                    kanji: sprites::SEN_KA_KANJI,
                    kanji_white: sprites::SEN_KA_KANJI_WHITE,
                    kanji_glow: sprites::SEN_KA_KANJI_GLOW,
                },
            ];

            let tsuba_sz = 80.0 * u;
            for (i, sd) in sen_defs.iter().enumerate() {
                let cx = ox + (sd.sd_x + 40.0) * u;
                let cy = oy + (sd.sd_y + 40.0) * u;

                if sd.active {
                    let t = anim.sen_lit_t[i];
                    // Authentic `jobhudsam1.uld TLHD` 3-stage transition:
                    // - Stage 1 (0.00..0.22s): White flash core (`N[12]` `sc 2.0 -> 1.14`, fades to 0) + lit tsuba slam (`sc 1.14 -> 1.0`)
                    // - Stage 2 (0.08..0.55s): TRANSIENT cursive kanji flash (`N[9]/N[10]` `58x80`, `a: 0 -> 1 -> 0`) +
                    //                          expanding outer burst halo (`N[11]`, `sc 1.0 -> 1.40`, `a: 0.9 -> 0`)
                    // - Stage 3 (steady state): Crisp `SEN_*_LIT` (`N[13]`) + crisp painted `SEN_*_KANJI` (`N[8]`) +
                    //                           subtle `jobhudsam1.uld` breathing rim (`N[6]` a≈12%, `N[5]` a≈4%)!
                    let p1 = ease_out_cubic(t / 0.16);

                    // 1. Subtle steady-state outer breathing rim (`N[6]` a=30/255 & `N[5]` a=10/255 in `jobhudsam1.uld`)
                    let steady_halo_a = (t / 0.35).clamp(0.0, 1.0) * (0.09 + 0.09 * pulse);
                    draw_centered_sprite(
                        &dl,
                        tex_id,
                        atlas,
                        sd.halo,
                        cx,
                        cy,
                        tsuba_sz * (1.03 + 0.02 * pulse),
                        tsuba_sz * (1.03 + 0.02 * pulse),
                        [1.0, 1.0, 1.0, steady_halo_a],
                    );
                    let steady_pulse_a = (t / 0.35).clamp(0.0, 1.0) * (0.04 + 0.05 * pulse);
                    draw_centered_sprite(
                        &dl,
                        tex_id,
                        atlas,
                        sd.pulse_sp,
                        cx,
                        cy,
                        tsuba_sz * (1.01 + 0.03 * pulse),
                        tsuba_sz * (1.01 + 0.03 * pulse),
                        [1.0, 1.0, 1.0, steady_pulse_a],
                    );

                    // 2. Lit Tsuba crest (`N[13]`, `sc 1.14 -> 1.00`)
                    let tsuba_sc = 1.0 + 0.14 * (1.0 - p1);
                    draw_centered_sprite(
                        &dl,
                        tex_id,
                        atlas,
                        sd.lit,
                        cx,
                        cy,
                        tsuba_sz * tsuba_sc,
                        tsuba_sz * tsuba_sc,
                        [1.0, 1.0, 1.0, 0.35 + 0.65 * p1],
                    );

                    // 3. Steady-state crisp painted crest kanji (`N[8]`, `a=216/255` -> `0.90`, NEVER obscured by permanent burst!)
                    let crest_a = (t / 0.18).clamp(0.0, 1.0) * 0.90;
                    draw_centered_sprite(
                        &dl,
                        tex_id,
                        atlas,
                        sd.kanji,
                        cx,
                        cy,
                        tsuba_sz * (1.0 + 0.08 * (1.0 - p1)),
                        tsuba_sz * (1.0 + 0.08 * (1.0 - p1)),
                        [1.0, 1.0, 1.0, crest_a],
                    );

                    // 4. TRANSIENT Light-Up Burst ONLY (`0.00s..0.55s`): fades cleanly to ZERO after ignition!
                    if t < 0.55 {
                        // 4a. Expanding outer halo ring (`N[11]`, `sc 1.0 -> 1.40`, `a -> 0`)
                        let hf = (t / 0.55).clamp(0.0, 1.0);
                        let h_env = if hf < 0.25 {
                            hf / 0.25
                        } else {
                            (1.0 - (hf - 0.25) / 0.75).powf(1.5)
                        };
                        draw_centered_sprite(
                            &dl,
                            tex_id,
                            atlas,
                            sd.halo,
                            cx,
                            cy,
                            tsuba_sz * (1.0 + 0.40 * ease_out_cubic(hf)),
                            tsuba_sz * (1.0 + 0.40 * ease_out_cubic(hf)),
                            [1.0, 1.0, 1.0, h_env * 0.85],
                        );

                        // 4b. Transient huge cursive kanji bloom (`N[9]/N[10]` true `58x80` SD aspect, fades out by 0.55s!)
                        if t >= 0.06 {
                            let kf = ((t - 0.06) / 0.49).clamp(0.0, 1.0);
                            let k_env = if kf < 0.24 {
                                kf / 0.24
                            } else {
                                (1.0 - (kf - 0.24) / 0.76).powf(1.6)
                            };
                            let k_sc = 1.24 - 0.24 * ease_out_cubic(kf);
                            let kw = 58.0 * u * k_sc;
                            let kh = 80.0 * u * k_sc;
                            draw_centered_sprite(
                                &dl,
                                tex_id,
                                atlas,
                                sd.kanji_glow,
                                cx,
                                cy,
                                kw * 1.05,
                                kh * 1.05,
                                [1.0, 1.0, 1.0, k_env * 0.90],
                            );
                            draw_centered_sprite(
                                &dl,
                                tex_id,
                                atlas,
                                sd.kanji_white,
                                cx,
                                cy,
                                kw,
                                kh,
                                [1.0, 1.0, 1.0, k_env * 0.95],
                            );
                        }

                        // 4c. White core ignition burst (`N[12]`, `0.00..0.24s`, `sc 2.0 -> 1.14`)
                        if t < 0.24 {
                            let ff = t / 0.24;
                            let flash_sc = 2.0 - 0.86 * ease_out_cubic(ff);
                            let flash_a = if ff < 0.30 {
                                ff / 0.30
                            } else {
                                (1.0 - (ff - 0.30) / 0.70).powf(1.4)
                            };
                            draw_centered_sprite(
                                &dl,
                                tex_id,
                                atlas,
                                sprites::SEN_FLASH_CORE,
                                cx,
                                cy,
                                54.0 * u * flash_sc,
                                54.0 * u * flash_sc,
                                [1.0, 0.98, 0.92, flash_a * 0.95],
                            );
                        }
                    }
                } else {
                    // Unlit dark tsuba socket
                    draw_centered_sprite(
                        &dl,
                        tex_id,
                        atlas,
                        sd.dark,
                        cx,
                        cy,
                        tsuba_sz,
                        tsuba_sz,
                        [0.86, 0.86, 0.90, 0.84],
                    );
                    // Smooth `0.22s` consume fade-out when Iaijutsu spends the Sen
                    let ft = anim.sen_fade_t[i];
                    if ft < 0.22 {
                        let rem = (1.0 - ft / 0.22).clamp(0.0, 1.0);
                        let fade_a = rem * rem;
                        let expand = 1.0 + 0.14 * (1.0 - rem);
                        draw_centered_sprite(
                            &dl,
                            tex_id,
                            atlas,
                            sd.halo,
                            cx,
                            cy,
                            tsuba_sz * expand * 1.12,
                            tsuba_sz * expand * 1.12,
                            [1.0, 1.0, 1.0, fade_a * 0.85],
                        );
                        draw_centered_sprite(
                            &dl,
                            tex_id,
                            atlas,
                            sd.lit,
                            cx,
                            cy,
                            tsuba_sz * expand,
                            tsuba_sz * expand,
                            [1.0, 1.0, 1.0, fade_a],
                        );
                        draw_centered_sprite(
                            &dl,
                            tex_id,
                            atlas,
                            sd.kanji_white,
                            cx,
                            cy,
                            tsuba_sz * expand,
                            tsuba_sz * expand,
                            [1.0, 1.0, 1.0, fade_a],
                        );
                    }
                }
            }

            // =========================================================================
            // RIGHT BLOCK: `jobhudsam0.uld` Kenki Katana + Ink Number + Hilt Meditation
            // =========================================================================
            let sam0_x = ox + 182.0 * u;
            let sam0_y = oy + 26.0 * u;
            let pt0 = |sx: f32, sy: f32| -> [f32; 2] { [sam0_x + sx * u, sam0_y + sy * u] };

            // 1. `N[19]` + `N[23]` Meditation 3-Diamond Tray directly UNDERNEATH THE HILT (`102x64` exact SD ratio!)
            let tray_p0 = pt0(1.0, 44.0);
            let tray_w = 102.0 * u;
            let tray_h = 64.0 * u;
            let tray_p1 = [tray_p0[0] + tray_w, tray_p0[1] + tray_h];
            draw_sprite(
                &dl,
                tex_id,
                atlas,
                sprites::MEDITATION_TRAY,
                tray_p0,
                tray_p1,
                [1.0, 1.0, 1.0, 0.98],
            );

            // 2. `N[10]` Katana Hilt Tassel (`xy=(-4, 34)`)
            draw_sprite(
                &dl,
                tex_id,
                atlas,
                sprites::KENKI_TASSEL,
                pt0(-6.0, 34.0),
                pt0(18.0, 84.0),
                [1.0, 1.0, 1.0, 0.96],
            );

            // 3. `N[11..16]` Katana Blade (`276x44` SD at native 0.85 scale = `235x42` SD, tucked into habaki)
            let hilt_p0 = pt0(0.0, 26.0);
            let hilt_p1 = pt0(114.0, 68.0);
            let blade_x0 = sam0_x + 105.0 * u;
            let blade_y0 = sam0_y + 24.5 * u;
            let blade_w = 232.0 * u;
            let blade_h = 42.0 * u;
            let blade_p0 = [blade_x0, blade_y0];
            let blade_p1 = [blade_x0 + blade_w, blade_y0 + blade_h];

            // Silver base blade (UNDER hilt collar)
            draw_sprite(
                &dl,
                tex_id,
                atlas,
                sprites::KENKI_BLADE_SILVER,
                blade_p0,
                blade_p1,
                [0.94, 0.96, 1.0, 0.95],
            );

            // Filled Red Kenki Blade + Pulsing Aura
            let kenki_frac = if snap.kenki_max > 0 {
                (snap.kenki as f32 / snap.kenki_max as f32).clamp(0.0, 1.0)
            } else {
                0.0
            };
            if kenki_frac > 0.001 {
                let visual_frac = ((12.0 + 546.0 * kenki_frac) / 558.0).clamp(0.0, 1.0);
                if let Some(red_uv) = atlas.sprite_uv(sprites::KENKI_BLADE_RED) {
                    let cropped = red_uv.crop_horizontal(visual_frac);
                    let fill_x1 = blade_x0 + blade_w * visual_frac;
                    dl.add_image(tex_id, blade_p0, [fill_x1, blade_p1[1]])
                        .uv_min(cropped.uv0)
                        .uv_max(cropped.uv1)
                        .col([1.0, 1.0, 1.0, 1.0])
                        .build();
                }
                if snap.kenki >= 25 {
                    if let Some(glow_uv) = atlas.sprite_uv(sprites::KENKI_BLADE_GLOW) {
                        let cropped = glow_uv.crop_horizontal(visual_frac);
                        let fill_x1 = blade_x0 + blade_w * visual_frac;
                        let glow_a = if snap.kenki >= snap.kenki_max {
                            0.68 + 0.32 * pulse
                        } else {
                            0.30 + 0.24 * pulse
                        };
                        dl.add_image(tex_id, blade_p0, [fill_x1, blade_p1[1]])
                            .uv_min(cropped.uv0)
                            .uv_max(cropped.uv1)
                            .col([1.0, 1.0, 1.0, glow_a])
                            .build();
                    }
                }
            }

            // 4. `N[17]` Katana Hilt + Tsuba + Habaki ON TOP of blade root
            draw_sprite(
                &dl,
                tex_id,
                atlas,
                sprites::KENKI_HILT,
                hilt_p0,
                hilt_p1,
                [1.0, 1.0, 1.0, 1.0],
            );

            // 100-Kenki cap flare burst along the blade collar/tip
            if anim.kenki_cap_t < 0.45 {
                let kf = anim.kenki_cap_t / 0.45;
                let ka = (1.0 - kf).powf(1.3);
                draw_centered_sprite(
                    &dl,
                    tex_id,
                    atlas,
                    sprites::KENKI_SLASH_FLARE,
                    blade_x0 + blade_w * 0.52,
                    blade_y0 + blade_h * 0.46,
                    blade_w * (0.65 + 0.55 * ease_out_cubic(kf)),
                    blade_h * 0.85 * (1.0 - kf * 0.85),
                    [1.0, 0.90, 0.72, ka],
                );
                draw_centered_sprite(
                    &dl,
                    tex_id,
                    atlas,
                    sprites::KENKI_STAR_BURST,
                    blade_x0 + blade_w * 0.94,
                    blade_y0 + blade_h * 0.46,
                    56.0 * u * (0.7 + 0.7 * kf),
                    56.0 * u * (0.7 + 0.7 * kf),
                    [1.0, 0.88, 0.56, ka],
                );
            }

            // 5. `N[18]` + `N[4]` Authentic Kenki Black Ink Oval Backing + FFXIV `MiedingerMid_36` Wide Geometric Bare Number
            let bg_p0 = pt0(24.0, 2.0);
            let bg_p1 = pt0(102.0, 34.0);
            draw_sprite(
                &dl,
                tex_id,
                atlas,
                sprites::KENKI_NUM_BG,
                bg_p0,
                bg_p1,
                [1.0, 1.0, 1.0, 0.92],
            );
            let kenki_num = format!("{}", snap.kenki);
            let num_center = [(bg_p0[0] + bg_p1[0]) * 0.5, (bg_p0[1] + bg_p1[1]) * 0.5 + 1.0 * u];
            let (k_fg, k_edge) = if snap.kenki >= snap.kenki_max {
                (UICOLOR_KENKI_CAP_FG, UICOLOR_KENKI_CAP_EDGE)
            } else {
                (UICOLOR_WHITE_FG, [0.18, 0.14, 0.10, 0.95])
            };
            draw_kenki_miedinger_number(
                ui,
                &dl,
                tex_id,
                atlas,
                num_center,
                24.0 * u,
                u,
                k_fg,
                k_edge,
                &kenki_num,
            );

            // 6. `Comp[1003]` Meditation 3-Diamond Gems (`24x20` SD) + 28-Timeline Light-Up Animation (`N[20..22]`)
            let gem_w = 24.0 * u;
            let gem_h = 20.0 * u;
            let glow_w = 46.0 * u;
            let glow_h = 46.0 * u;
            let stacks = snap.meditation.min(3) as usize;

            for i in 0..stacks {
                let (rx, ry) = MEDITATION_SOCKET_CENTERS[i];
                let cx = tray_p0[0] + tray_w * rx;
                let cy = tray_p0[1] + tray_h * ry;
                let t = anim.med_lit_t[i];

                let slam = ease_out_cubic(t / 0.16);
                let gem_sc = 1.0 + 1.0 * (1.0 - slam);
                let glow_t = ((t - 0.04) / 0.36).clamp(0.0, 1.0);
                let glow_sc = if t < 0.40 {
                    1.55 - 0.72 * ease_out_cubic(glow_t)
                } else if stacks >= 3 {
                    0.82 + 0.06 * pulse
                } else {
                    0.74 + 0.04 * pulse
                };
                let glow_a = if t < 0.40 {
                    0.96 - 0.48 * glow_t
                } else if stacks >= 3 {
                    0.48 + 0.20 * pulse
                } else {
                    0.30 + 0.12 * pulse
                };

                // Orange Meditation Glow
                draw_centered_sprite(
                    &dl,
                    tex_id,
                    atlas,
                    sprites::MEDITATION_GLOW,
                    cx,
                    cy,
                    glow_w * glow_sc,
                    glow_h * glow_sc,
                    [1.0, 1.0, 1.0, glow_a],
                );

                // Glowing Orange Diamond Gem
                draw_centered_sprite(
                    &dl,
                    tex_id,
                    atlas,
                    sprites::MEDITATION_GEM,
                    cx,
                    cy,
                    gem_w * gem_sc,
                    gem_h * gem_sc,
                    [1.0, 1.0, 1.0, (0.35 + 0.65 * slam).clamp(0.0, 1.0)],
                );

                // Horizontal White Blade Slash Flash (`KENKI_SLASH_FLARE`) on stack gain (`0.00..0.28s`)
                if t < 0.28 {
                    let sf = t / 0.28;
                    let sw = 112.0 * u * (0.45 + 0.85 * ease_out_cubic(sf));
                    let sh = 20.0 * u * (1.0 - sf * 0.88);
                    let sa = (1.0 - sf).powf(1.15);
                    draw_centered_sprite(
                        &dl,
                        tex_id,
                        atlas,
                        sprites::KENKI_SLASH_FLARE,
                        cx,
                        cy,
                        sw,
                        sh,
                        [1.0, 0.96, 0.86, sa],
                    );
                }
            }

            // 3-Stack Shoha Full-Cap Star Burst over center gem
            if stacks >= 3 {
                let t_cx = tray_p0[0] + tray_w * MEDITATION_SOCKET_CENTERS[1].0;
                let t_cy = tray_p0[1] + tray_h * MEDITATION_SOCKET_CENTERS[1].1;
                if anim.med_full_t < 0.48 {
                    let mf = anim.med_full_t / 0.48;
                    let ma = (1.0 - mf).powf(1.2);
                    let msz = 84.0 * u * (0.6 + 0.8 * ease_out_cubic(mf));
                    draw_centered_sprite(
                        &dl,
                        tex_id,
                        atlas,
                        sprites::KENKI_STAR_BURST,
                        t_cx,
                        t_cy,
                        msz,
                        msz,
                        [1.0, 0.86, 0.48, ma],
                    );
                } else {
                    let ssz = 46.0 * u * (0.92 + 0.14 * pulse);
                    draw_centered_sprite(
                        &dl,
                        tex_id,
                        atlas,
                        sprites::KENKI_STAR_BURST,
                        t_cx,
                        t_cy,
                        ssz,
                        ssz,
                        [1.0, 0.84, 0.44, 0.30 + 0.26 * pulse],
                    );
                }
            }
        });

    hovered
}

fn render_buff_strip(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    snap: &SamuraiHudSnapshot,
    layout: &HudLayout,
    mode: er_ffxiv_core::input_mode::ControlMode,
) -> Option<er_ffxiv_core::hud::hotbar::StatusHoverInfo> {
    use er_ffxiv_core::hud::self_buff_bar::{draw_self_buff_row, SelfBuffEntry};

    let mut buffs: Vec<SelfBuffEntry> = Vec::with_capacity(14);
    let mut push_buff = |sprite, remaining_secs, stacks, accent, status_id, fallback_name_cn| {
        buffs.push(SelfBuffEntry {
            sprite,
            remaining_secs,
            stacks,
            accent,
            status_id: Some(status_id),
            fallback_name_cn: Some(fallback_name_cn),
            fallback_desc_cn: None,
        });
    };
    if snap.fugetsu_remaining > 0.05 {
        push_buff(sprites::STATUS_FUGETSU, snap.fugetsu_remaining, None, [0.95, 0.92, 0.80, 1.0], 1298, "风月");
    }
    if snap.fuka_remaining > 0.05 {
        push_buff(sprites::STATUS_FUKA, snap.fuka_remaining, None, [0.85, 0.95, 1.0, 1.0], 1299, "风花");
    }
    if snap.meikyo_stacks > 0 && snap.meikyo_remaining > 0.05 {
        push_buff(sprites::STATUS_MEIKYO, snap.meikyo_remaining, Some(snap.meikyo_stacks), [1.0, 0.86, 0.42, 1.0], 1233, "明镜止水");
    }
    if snap.kaiten_remaining > 0.05 {
        push_buff(sprites::STATUS_KAITEN, snap.kaiten_remaining, None, [1.0, 0.72, 0.35, 1.0], 1229, "必杀剑·回天");
    }
    if snap.tsubame_ready_remaining > 0.05 {
        push_buff(sprites::STATUS_TSUBAME_READY, snap.tsubame_ready_remaining, None, [0.55, 0.92, 1.0, 1.0], 3852, "燕回返预备");
    }
    if snap.tendo_remaining > 0.05 {
        push_buff(sprites::STATUS_TENDO, snap.tendo_remaining, None, [1.0, 0.84, 0.45, 1.0], 3856, "天道");
    }
    if snap.ogi_ready_remaining > 0.05 {
        push_buff(sprites::STATUS_OGI_READY, snap.ogi_ready_remaining, None, [0.70, 0.92, 1.0, 1.0], 2959, "奥义斩浪预备");
    }
    if snap.zanshin_ready_remaining > 0.05 {
        push_buff(sprites::STATUS_ZANSHIN_READY, snap.zanshin_ready_remaining, None, [1.0, 0.65, 0.42, 1.0], 3855, "残心预备");
    }
    if snap.enhanced_enpi_remaining > 0.05 {
        push_buff(sprites::STATUS_ENHANCED_ENPI, snap.enhanced_enpi_remaining, None, [0.60, 0.95, 1.0, 1.0], 1236, "燕飞效果提高");
    }
    if snap.third_eye_remaining > 0.05 {
        let (sprite, status_id, name_cn) = if snap.tengentsu_upgraded {
            (sprites::STATUS_TENGENTSU, 3853, "天眼通")
        } else {
            (sprites::STATUS_THIRD_EYE, 1232, "心眼")
        };
        push_buff(sprite, snap.third_eye_remaining, None, [0.75, 0.88, 1.0, 1.0], status_id, name_cn);
    }
    if snap.tengentsu_hot_remaining > 0.05 {
        push_buff(sprites::STATUS_TENGENTSU_HOT, snap.tengentsu_hot_remaining, None, [0.55, 1.0, 0.72, 1.0], 3854, "通天眼");
    }
    if snap.bloodbath_remaining > 0.05 {
        push_buff(sprites::STATUS_BLOODBATH, snap.bloodbath_remaining, None, [1.0, 0.50, 0.50, 1.0], 84, "浴血");
    }
    if snap.true_north_remaining > 0.05 {
        push_buff(sprites::STATUS_TRUE_NORTH, snap.true_north_remaining, None, [0.95, 0.92, 0.65, 1.0], 1250, "真北");
    }
    if snap.arms_length_remaining > 0.05 {
        push_buff(sprites::STATUS_ARMS_LENGTH, snap.arms_length_remaining, None, [0.80, 0.88, 1.0, 1.0], 1209, "亲疏自行");
    }
    if snap.higanbana_dot_remaining > 0.05 {
        push_buff(sprites::STATUS_HIGANBANA, snap.higanbana_dot_remaining, None, [1.0, 0.52, 0.56, 1.0], 1228, "彼岸花");
    }

    draw_self_buff_row(ui, "##sam_buff_strip", tex_id, atlas, layout, &buffs, mode)
}

fn render_cast_bar(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    snap: &SamuraiHudSnapshot,
    layout: &HudLayout,
    time_secs: f32,
) -> bool {
    let (is_casting, action_id, title, elapsed, duration, progress, cyan_style) =
        if let Some(cb) = snap.cast {
            let (prefix, cyan) = match cb.kind {
                ActiveCastKind::Iaijutsu { .. } => ("居合 · ", false),
                ActiveCastKind::OgiNamikiri => ("奥义 · ", false),
                ActiveCastKind::LimitBreak { tier, .. } => (
                    match tier {
                        1 => "极限技 LB1 · ",
                        2 => "极限技 LB2 · ",
                        _ => "极限技 LB3 · ",
                    },
                    true,
                ),
            };
            (
                true,
                cb.action_id,
                format!("{prefix}{}", cb.name_cn),
                cb.elapsed,
                cb.duration,
                cb.progress,
                cyan,
            )
        } else {
            (false, 7867, String::new(), 0.0, 1.3, 0.0, false)
        };
    let interrupt_label = match snap.last_interrupt_kind {
        Some(ActiveCastKind::LimitBreak { .. }) => "极限技咏唱已打断 — 极限槽未消耗",
        Some(ActiveCastKind::OgiNamikiri) => "奥义咏唱已打断 — 预备与回天完整保留",
        _ => "居合咏唱已打断 — 三闪完整保留",
    };
    let view = PlayerCastBarView {
        action_id,
        title: &title,
        elapsed,
        duration,
        progress,
        interrupt_flash_remaining: snap.interrupt_flash_remaining,
        interrupt_label,
        is_casting,
        cyan_style,
    };
    cast_bar::render_player_cast_bar(ui, tex_id, atlas, &view, layout, time_secs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use er_ffxiv_core::native_items::QuickBarSnapshot;

    #[test]
    fn samurai_gauge_anim_triggers_sen_and_meditation_transitions_cleanly() {
        let mut sm = crate::samurai::SamuraiStateMachine::new();
        let mut anim = SamuraiGaugeAnimState::new();

        let snap0 = sm.snapshot(QuickBarSnapshot::default());
        anim.update(&snap0, 1.0);
        assert!(anim.sen_lit_t[0] >= 10.0);
        assert!(anim.med_lit_t[0] >= 10.0);

        // Fill 3 Sen + 100 Kenki + 3 Meditation -> all transition clocks reset to 0.0
        sm.debug_fill_resources();
        let snap1 = sm.snapshot(QuickBarSnapshot::default());
        anim.update(&snap1, 1.1);
        assert_eq!(anim.sen_lit_t, [0.0, 0.0, 0.0]);
        assert_eq!(anim.med_lit_t, [0.0, 0.0, 0.0]);
        assert_eq!(anim.med_full_t, 0.0);
        assert_eq!(anim.kenki_cap_t, 0.0);

        // Advance 0.10s -> mid-transition
        anim.update(&snap1, 1.2);
        assert!((anim.sen_lit_t[0] - 0.10).abs() < 1e-4);
        assert!((anim.med_lit_t[2] - 0.10).abs() < 1e-4);

        // Reset consumes Sen -> triggers fade_t = 0.0
        sm.reset();
        let snap2 = sm.snapshot(QuickBarSnapshot::default());
        anim.update(&snap2, 1.3);
        assert_eq!(anim.sen_fade_t, [0.0, 0.0, 0.0]);
    }
}
