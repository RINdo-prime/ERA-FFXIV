//! Authentic 1:1 `.uld` Top-Right FFXIV NaviMap Radar (`navimap.uld`, `W08a` Round 2).
//!
//! Strictly 100% reverse-engineered from local CN FFXIV `ui/uld/navimap.uld` (`WDHD 218x218` SD)
//! and `ui/uld/navimap_hr1.tex` + `ui/uld/navimap_mask_hr1.tex`, packed into the SINGLE static
//! `PackedHudAtlas` (`hud_uploads == 1`, ZERO map tile textures, ZERO extra world traversals):
//! - `N[17]` (`xy=(21,18) 176x176`): dark circular disc + `NaviMapMask` vignette
//! - `Comp[1005]` (`96x96`): rotating soft FOV cone `NaviMapFieldGlow` (`rot=-45°` tip alignment)
//! - Blips: Hostile enemies (crimson), Party/Spirit Ash allies (`UIColor[35]`), Active target diamond
//! - `Comp[1001]` (`center (109,109)`): `NaviMapPlayerRing` (`#efba15`) + rotating `NaviMapPlayerArrow`
//! - `N[13,15,16]`: `NaviMapFrame` bronze bezel + `NaviMapCover` sheen + `NaviMapPinTop` top ornament
//! - Cardinal sprites `NaviMapDirN/W/S/E` (fixed in North-Lock mode or smoothly orbiting in rotating mode)
//! - 4 right-side interactive circular buttons: Map (`N[14]`), Zoom+ (`N[2]`), Zoom- (`N[3]`), Lock North (`N[4]`)
//! - `N[5]` (`xy=(44,194) 130x28`): `NaviMapBtnBg` coordinate strip (`X:xx.x  Y:yy.y`, `UIColor[8]` `#eee1c5`)

use std::f32::consts::FRAC_PI_4;

use glam::{Vec2, Vec3};
use imgui::{Condition, DrawListMut, FontId, MouseButton, TextureId, Ui, WindowFlags};

use crate::desktop_data::{CompassBlip, CompassBlipKind};
use crate::ffxiv_assets::{HudSprite, PackedHudAtlas, SpriteUv};
use crate::hud::draw_glow_text;
use crate::hud::layout::HudLayout;
use crate::input_mode::ControlMode;

pub const COMPASS_RADIUS_MIN_M: f32 = 15.0;
pub const COMPASS_RADIUS_MAX_M: f32 = 60.0;
pub const COMPASS_RADIUS_DEFAULT_M: f32 = 35.0;

/// Verified `UIColor.exd` colors for `navimap.uld`.
const UICOLOR_COORD_FG: [f32; 4] = [0.933, 0.882, 0.773, 1.0]; // UIColor[8] #eee1c5
const UICOLOR_EDGE_BLACK: [f32; 4] = [0.0, 0.0, 0.0, 0.95]; // UIColor[7] #000000
const NAVIMAP_NORTH_TINT: [f32; 4] = [1.0, 0.69, 0.53, 1.0]; // ULD add=(0,-80,-120) warm crimson-gold
const NAVIMAP_RING_GOLD: [f32; 4] = [0.937, 0.729, 0.082, 0.90]; // Comp[1001] #efba15

/// Frame interaction output returned by `render_compass`.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct CompassOutput {
    pub hovered: bool,
    /// Non-zero when the player clicks the right-side Zoom+ (`-5.0`) or Zoom- (`+5.0`) button.
    pub zoom_delta_m: f32,
    /// True when the player clicks the right-side Lock-North button (`N[4]`).
    pub toggle_north_lock: bool,
}

/// Pure horizontal `(right_xz, fwd_xz)` camera basis on the XZ plane for compass projection.
///
/// Guarantees:
/// - `fwd_xz` maps to 12 o'clock (`(0, -1)` on screen)
/// - `right_xz` maps to 3 o'clock (`(+1, 0)` on screen)
pub fn compass_camera_basis_xz(cam_right: Vec3, cam_fwd: Vec3) -> (Vec2, Vec2) {
    let mut f = Vec2::new(cam_fwd.x, cam_fwd.z);
    if !f.is_finite() || f.length_squared() < 1e-6 {
        f = Vec2::new(0.0, -1.0); // Default North = -Z
    } else {
        f = f.normalize();
    }
    let mut r = Vec2::new(cam_right.x, cam_right.z);
    if !r.is_finite() || r.length_squared() < 1e-6 {
        r = Vec2::new(-f.y, f.x);
    } else {
        r = r - f * r.dot(f);
        if r.length_squared() < 1e-6 {
            r = Vec2::new(-f.y, f.x);
        } else {
            r = r.normalize();
        }
    }
    (r, f)
}

/// Fixed North-up horizontal basis (`right = +X`, `fwd = -Z`) for authentic FFXIV North-Locked NaviMap.
#[inline]
pub fn north_locked_basis_xz() -> (Vec2, Vec2) {
    (Vec2::new(1.0, 0.0), Vec2::new(0.0, -1.0))
}

/// Project a world-space horizontal vector `delta_xz` onto 2D radar pixel offset `(dx, dy)`
/// relative to the compass center, clamping cleanly to `disc_radius_px` when beyond `radius_m`.
///
/// Returns `([dx_px, dy_px], was_clamped)`.
pub fn project_delta_to_compass(
    delta_world: Vec3,
    cam_right_xz: Vec2,
    cam_fwd_xz: Vec2,
    radius_m: f32,
    disc_radius_px: f32,
) -> ([f32; 2], bool) {
    let rad_m = radius_m.clamp(COMPASS_RADIUS_MIN_M, COMPASS_RADIUS_MAX_M);
    let d = Vec2::new(delta_world.x, delta_world.z);
    if !d.is_finite() {
        return ([0.0, 0.0], false);
    }
    let local_right = d.dot(cam_right_xz);
    let local_fwd = d.dot(cam_fwd_xz);
    let mut nx = local_right / rad_m;
    let mut ny = -local_fwd / rad_m;
    let len_sq = nx * nx + ny * ny;
    let clamped = len_sq > 1.0;
    if clamped {
        let inv = 1.0 / len_sq.sqrt();
        nx *= inv;
        ny *= inv;
    }
    ([nx * disc_radius_px, ny * disc_radius_px], clamped)
}

/// Project a unit world direction `(dir_x, dir_z)` onto unit 2D radar screen direction `(sx, sy)`.
#[inline]
pub fn project_dir_to_compass(dir_world: Vec3, cam_right_xz: Vec2, cam_fwd_xz: Vec2) -> Vec2 {
    let d = Vec2::new(dir_world.x, dir_world.z);
    if !d.is_finite() || d.length_squared() < 1e-6 {
        return Vec2::new(0.0, -1.0);
    }
    let dn = d.normalize();
    let v = Vec2::new(dn.dot(cam_right_xz), -dn.dot(cam_fwd_xz));
    if v.length_squared() < 1e-6 {
        Vec2::new(0.0, -1.0)
    } else {
        v.normalize()
    }
}

/// Convert a 2D radar screen direction `(dx, dy)` (where `(0, -1)` is 12 o'clock UP) into a
/// clockwise rotation angle in radians (`0.0` = UP, `+PI/2` = RIGHT).
#[inline]
fn screen_dir_to_angle_cw(dir: Vec2) -> f32 {
    dir.x.atan2(-dir.y)
}

/// Draw a sprite quad rotated clockwise around `center` by `angle_rad` (`0` = upright).
#[allow(clippy::too_many_arguments)]
fn draw_rotated_sprite(
    dl: &DrawListMut<'_>,
    tex_id: TextureId,
    uv: SpriteUv,
    center: [f32; 2],
    w: f32,
    h: f32,
    angle_rad: f32,
    tint: [f32; 4],
) {
    let hw = w * 0.5;
    let hh = h * 0.5;
    let (sin_a, cos_a) = angle_rad.sin_cos();
    let rot = |lx: f32, ly: f32| -> [f32; 2] {
        [
            center[0] + lx * cos_a - ly * sin_a,
            center[1] + lx * sin_a + ly * cos_a,
        ]
    };
    let p1 = rot(-hw, -hh);
    let p2 = rot(hw, -hh);
    let p3 = rot(hw, hh);
    let p4 = rot(-hw, hh);
    let u0 = uv.uv0[0];
    let v0 = uv.uv0[1];
    let u1 = uv.uv1[0];
    let v1 = uv.uv1[1];
    dl.add_image_quad(tex_id, p1, p2, p3, p4)
        .uv([u0, v0], [u1, v0], [u1, v1], [u0, v1])
        .col(tint)
        .build();
}

#[inline]
fn draw_sprite(
    dl: &DrawListMut<'_>,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    sprite: HudSprite,
    p0: [f32; 2],
    p1: [f32; 2],
    tint: [f32; 4],
) {
    if let Some(uv) = atlas.sprite_uv(sprite) {
        dl.add_image(tex_id, p0, p1)
            .uv_min(uv.uv0)
            .uv_max(uv.uv1)
            .col(tint)
            .build();
    }
}

fn compass_window_flags(interactive: bool) -> WindowFlags {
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

/// Render the top-right 1:1 authentic CN FFXIV `navimap.uld` radar (`hud_uploads == 1`).
#[allow(clippy::too_many_arguments)]
pub fn render_compass(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    cjk_hd_font: Option<FontId>,
    player_pos: Vec3,
    player_fwd: Vec3,
    cam_right: Vec3,
    cam_fwd: Vec3,
    blips: &[CompassBlip],
    radius_m: f32,
    north_locked: bool,
    layout: &HudLayout,
    mode: ControlMode,
    time_secs: f32,
) -> CompassOutput {
    let r = layout.compass_rect;
    let interactive = mode == ControlMode::Mmo;
    let pal = &atlas.combat_colors;
    let rad_m = radius_m.clamp(COMPASS_RADIUS_MIN_M, COMPASS_RADIUS_MAX_M);
    let mut out = CompassOutput::default();

    // Uniform scale from native `navimap.uld` SD coordinate space (218 x 224 including bottom coords).
    let u = (r.w / 218.0).min(r.h / 224.0).max(0.45);
    let canvas_w = 218.0 * u;
    let canvas_h = 224.0 * u;
    let ox = (r.x + (r.w - canvas_w) * 0.5).round();
    let oy = (r.y + (r.h - canvas_h) * 0.5).round();
    let pt_sd = |sx: f32, sy: f32| -> [f32; 2] { [ox + sx * u, oy + sy * u] };

    let _pad = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
    let _bdr = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));

    ui.window("##ffxiv_navimap_compass")
        .position(r.pos(), Condition::Always)
        .size(r.size(), Condition::Always)
        .flags(compass_window_flags(interactive))
        .build(|| {
            let _hd_font = cjk_hd_font.map(|f| ui.push_font(f));
            let font_scale = if cjk_hd_font.is_some() {
                (0.52 * u).clamp(0.40, 0.90)
            } else {
                (0.88 * u).clamp(0.74, 1.32)
            };
            ui.set_window_font_scale(font_scale);
            if interactive && ui.is_window_hovered() {
                out.hovered = true;
            }
            let dl = ui.get_window_draw_list();

            let (cam_r_xz, cam_f_xz) = compass_camera_basis_xz(cam_right, cam_fwd);
            let (radar_r_xz, radar_f_xz) = if north_locked {
                north_locked_basis_xz()
            } else {
                (cam_r_xz, cam_f_xz)
            };

            // Center of `N[13]` (`xy=(21,21) 176x176`) -> `(109, 109)` in SD space.
            let center = pt_sd(109.0, 109.0);
            let cx = center[0];
            let cy = center[1];
            let disc_r = 81.0 * u;
            let blip_r = 74.0 * u;

            // 1. Dark circular radar disc strictly bounded inside the bronze bezel
            //    (NOTE: `navimap_mask_hr1.tex` is an opaque BC1 stencil mask — never draw it raw as a square quad!)
            dl.add_circle(center, disc_r, [0.055, 0.070, 0.098, 0.86])
                .num_segments(64)
                .filled(true)
                .build();
            // Subtle inner dark vignette ring + clean 50% range ring
            dl.add_circle(center, disc_r - 2.0 * u, [0.0, 0.0, 0.0, 0.28])
                .num_segments(64)
                .thickness(4.0 * u)
                .build();
            dl.add_circle(center, disc_r * 0.50, [0.68, 0.62, 0.46, 0.14])
                .num_segments(44)
                .thickness(1.0)
                .build();

            // 2. `Comp[1005]` Authentic rotating camera FOV cone (`NaviMapFieldGlow`, strictly inside `disc_r`)
            if let Some(cone_uv) = atlas.sprite_uv(HudSprite::NaviMapFieldGlow) {
                let cam_dir_radar = if north_locked {
                    project_dir_to_compass(
                        Vec3::new(cam_f_xz.x, 0.0, cam_f_xz.y),
                        radar_r_xz,
                        radar_f_xz,
                    )
                } else {
                    Vec2::new(0.0, -1.0)
                };
                let cam_angle = screen_dir_to_angle_cw(cam_dir_radar);
                let cone_sz = 82.0 * u;
                let cone_center = [
                    cx + cam_dir_radar.x * (16.0 * u),
                    cy + cam_dir_radar.y * (16.0 * u),
                ];
                draw_rotated_sprite(
                    &dl,
                    tex_id,
                    cone_uv,
                    cone_center,
                    cone_sz,
                    cone_sz,
                    cam_angle - FRAC_PI_4,
                    [0.92, 0.96, 1.0, 0.34],
                );
            }

            // 3. Plot Blips (Hostiles -> Party/Spirit Ash Allies -> Active Target on top)
            let dot_r = (3.4 * u).clamp(2.4, 4.8);
            for blip in blips {
                if blip.kind != CompassBlipKind::HostileEnemy {
                    continue;
                }
                let ([dx, dy], clamped) = project_delta_to_compass(
                    blip.world_pos - player_pos,
                    radar_r_xz,
                    radar_f_xz,
                    rad_m,
                    blip_r,
                );
                let pt = [cx + dx, cy + dy];
                let rad = if blip.is_boss { dot_r * 1.35 } else { dot_r };
                let alpha = if clamped { 0.56 } else { 0.94 };
                dl.add_circle(pt, rad + 1.1, [0.0, 0.0, 0.0, alpha * 0.88])
                    .num_segments(14)
                    .filled(true)
                    .build();
                dl.add_circle(pt, rad, [0.95, 0.27, 0.23, alpha])
                    .num_segments(14)
                    .filled(true)
                    .build();
            }

            for blip in blips {
                if blip.kind != CompassBlipKind::PartyAlly {
                    continue;
                }
                let ([dx, dy], _) = project_delta_to_compass(
                    blip.world_pos - player_pos,
                    radar_r_xz,
                    radar_f_xz,
                    rad_m,
                    blip_r,
                );
                let pt = [cx + dx, cy + dy];
                let rad = dot_r * 1.15;
                dl.add_circle(pt, rad + 1.2, [0.04, 0.12, 0.22, 0.94])
                    .num_segments(14)
                    .filled(true)
                    .build();
                dl.add_circle(pt, rad, pal.party_ally_fg)
                    .num_segments(14)
                    .filled(true)
                    .build();
            }

            let pulse = 0.5 + 0.5 * (time_secs * 6.0).sin();
            for blip in blips {
                if blip.kind != CompassBlipKind::ActiveTarget {
                    continue;
                }
                let ([dx, dy], _) = project_delta_to_compass(
                    blip.world_pos - player_pos,
                    radar_r_xz,
                    radar_f_xz,
                    rad_m,
                    blip_r,
                );
                let tx = cx + dx;
                let ty = cy + dy;
                let d_sz = (dot_r * (1.75 + 0.22 * pulse)).clamp(4.5, 9.0);
                dl.add_polyline(
                    vec![
                        [tx, ty - d_sz - 1.2],
                        [tx + d_sz + 1.2, ty],
                        [tx, ty + d_sz + 1.2],
                        [tx - d_sz - 1.2, ty],
                    ],
                    [1.0, 0.88, 0.36, 0.96],
                )
                .filled(true)
                .build();
                dl.add_polyline(
                    vec![
                        [tx, ty - d_sz + 0.6],
                        [tx + d_sz - 0.6, ty],
                        [tx, ty + d_sz - 0.6],
                        [tx - d_sz + 0.6, ty],
                    ],
                    [1.0, 0.20, 0.18, 1.0],
                )
                .filled(true)
                .build();
            }

            // 4. `Comp[1001]` Authentic Player Beacon: Gold Ring (`40x40` SD) + Rotating Arrow (`24x24` SD)
            if let Some(ring_uv) = atlas.sprite_uv(HudSprite::NaviMapPlayerRing) {
                let rs = 28.0 * u;
                dl.add_image(tex_id, [cx - rs * 0.5, cy - rs * 0.5], [cx + rs * 0.5, cy + rs * 0.5])
                    .uv_min(ring_uv.uv0)
                    .uv_max(ring_uv.uv1)
                    .col(NAVIMAP_RING_GOLD)
                    .build();
            }
            let p_dir = project_dir_to_compass(player_fwd, radar_r_xz, radar_f_xz);
            let p_angle = screen_dir_to_angle_cw(p_dir);
            if let Some(arrow_uv) = atlas.sprite_uv(HudSprite::NaviMapPlayerArrow) {
                let asz = 22.0 * u;
                draw_rotated_sprite(
                    &dl,
                    tex_id,
                    arrow_uv,
                    center,
                    asz,
                    asz,
                    p_angle,
                    [1.0, 0.98, 0.90, 1.0],
                );
            }

            // 5. `N[13]` Circular Bronze Bezel + `N[15]` Glass Cover + `N[16]` Top Ornament Pin
            draw_sprite(
                &dl,
                tex_id,
                atlas,
                HudSprite::NaviMapFrame,
                pt_sd(21.0, 21.0),
                pt_sd(197.0, 197.0),
                [1.0, 1.0, 1.0, 0.98],
            );
            draw_sprite(
                &dl,
                tex_id,
                atlas,
                HudSprite::NaviMapCover,
                pt_sd(21.0, 21.0),
                pt_sd(197.0, 197.0),
                [1.0, 1.0, 1.0, 0.52],
            );
            draw_sprite(
                &dl,
                tex_id,
                atlas,
                HudSprite::NaviMapPinTop,
                pt_sd(91.0, 0.0),
                pt_sd(127.0, 36.0),
                [1.0, 1.0, 1.0, 0.98],
            );

            // 6. Authentic Native Cardinal Sprites (`N`, `W`, `S`, `E`) from `navimap_hr1.tex`
            let cardinals = [
                (HudSprite::NaviMapDirN, Vec3::NEG_Z, 92.0, 11.0, 32.0, 32.0, NAVIMAP_NORTH_TINT),
                (HudSprite::NaviMapDirW, Vec3::NEG_X, 7.0, 89.0, 32.0, 32.0, [0.95, 0.92, 0.85, 0.95]),
                (HudSprite::NaviMapDirS, Vec3::Z, 99.0, 169.0, 20.0, 32.0, [0.95, 0.92, 0.85, 0.95]),
                (HudSprite::NaviMapDirE, Vec3::X, 179.0, 89.0, 20.0, 32.0, [0.95, 0.92, 0.85, 0.95]),
            ];
            for (sprite, wdir, sd_x, sd_y, sd_w, sd_h, tint) in cardinals {
                let (p0, p1) = if north_locked {
                    (pt_sd(sd_x, sd_y), pt_sd(sd_x + sd_w, sd_y + sd_h))
                } else {
                    let d2 = project_dir_to_compass(wdir, radar_r_xz, radar_f_xz);
                    let ring_r = 84.0 * u;
                    let sx = cx + d2.x * ring_r;
                    let sy = cy + d2.y * ring_r;
                    let hw = sd_w * 0.5 * u;
                    let hh = sd_h * 0.5 * u;
                    ([sx - hw, sy - hh], [sx + hw, sy + hh])
                };
                draw_sprite(&dl, tex_id, atlas, sprite, p0, p1, tint);
            }

            // 7. 4 Right-Side Authentic `navimap.uld` Circular Buttons:
            //    Map (`N[14]`), Zoom+ (`N[2]`), Zoom- (`N[3]`), Lock-North (`N[4]`)
            let [mx, my] = ui.io().mouse_pos;
            let mut hovered_tip: Option<String> = None;

            let mut draw_round_btn = |sd_x: f32,
                                      sd_y: f32,
                                      sd_sz: f32,
                                      bg_sp: HudSprite,
                                      icon_sp: HudSprite,
                                      active: bool,
                                      tip: String|
             -> bool {
                let p0 = pt_sd(sd_x, sd_y);
                let p1 = pt_sd(sd_x + sd_sz, sd_y + sd_sz);
                let hov = interactive && mx >= p0[0] && mx <= p1[0] && my >= p0[1] && my <= p1[1];
                if hov {
                    out.hovered = true;
                    hovered_tip = Some(tip);
                }
                let bg_tint = if hov {
                    [1.0, 0.98, 0.88, 1.0]
                } else {
                    [0.92, 0.90, 0.86, 0.94]
                };
                draw_sprite(&dl, tex_id, atlas, bg_sp, p0, p1, bg_tint);
                let pad = sd_sz * 0.14 * u;
                let ic_tint = if active {
                    [1.0, 0.88, 0.44, 1.0]
                } else if hov {
                    [1.0, 1.0, 1.0, 1.0]
                } else {
                    [0.86, 0.86, 0.88, 0.94]
                };
                draw_sprite(
                    &dl,
                    tex_id,
                    atlas,
                    icon_sp,
                    [p0[0] + pad, p0[1] + pad],
                    [p1[0] - pad, p1[1] - pad],
                    ic_tint,
                );
                hov && ui.is_mouse_clicked(MouseButton::Left)
            };

            // Map button (`N[14]`: `xy=(158, 24) 36x36`)
            let _ = draw_round_btn(
                158.0,
                24.0,
                36.0,
                HudSprite::NaviMapBtnMapBg,
                HudSprite::NaviMapBtnMapIcon,
                false,
                format!("轻量雷达 · 半径 {:.0}m", rad_m),
            );
            // Zoom+ (`N[2]`: `xy=(174, 75) 28x28`)
            if draw_round_btn(
                174.0,
                75.0,
                28.0,
                HudSprite::NaviMapBtnBg,
                HudSprite::NaviMapBtnZoomIn,
                false,
                format!("放大雷达视野（当前 {:.0}m）", rad_m),
            ) {
                out.zoom_delta_m = -5.0;
            }
            // Zoom- (`N[3]`: `xy=(174, 111) 28x28`)
            if draw_round_btn(
                174.0,
                111.0,
                28.0,
                HudSprite::NaviMapBtnBg,
                HudSprite::NaviMapBtnZoomOut,
                false,
                format!("缩小雷达视野（当前 {:.0}m）", rad_m),
            ) {
                out.zoom_delta_m = 5.0;
            }
            // Lock-North (`N[4]`: `xy=(170, 138) 32x32`)
            if draw_round_btn(
                170.0,
                141.0,
                32.0,
                HudSprite::NaviMapRingSmall,
                HudSprite::NaviMapBtnLock,
                north_locked,
                if north_locked {
                    "北向锁定：已开启（点击切为视角跟随旋转）".to_string()
                } else {
                    "视角跟随旋转中（点击锁定正北朝上）".to_string()
                },
            ) {
                out.toggle_north_lock = true;
            }

            // 8. `N[5]` Bottom Coordinate Strip (`xy=(44, 194) 130x28` SD, `a=191`, `UIColor[8] #eee1c5`)
            let strip_p0 = pt_sd(44.0, 194.0);
            let strip_p1 = pt_sd(174.0, 222.0);
            draw_sprite(
                &dl,
                tex_id,
                atlas,
                HudSprite::NaviMapBtnBg,
                strip_p0,
                strip_p1,
                [0.85, 0.85, 0.88, 0.78],
            );
            let coord_x = (21.0 + player_pos.x * 0.04).rem_euclid(41.0) + 1.0;
            let coord_y = (21.0 + player_pos.z * 0.04).rem_euclid(41.0) + 1.0;
            let coord_txt = format!("X:{:04.1}  Y:{:04.1}", coord_x, coord_y);
            let [cw, ch] = ui.calc_text_size(&coord_txt);
            let strip_cx = (strip_p0[0] + strip_p1[0]) * 0.5;
            let strip_cy = (strip_p0[1] + strip_p1[1]) * 0.5;
            draw_glow_text(
                &dl,
                [(strip_cx - cw * 0.5).round(), (strip_cy - ch * 0.5).round()],
                UICOLOR_COORD_FG,
                UICOLOR_EDGE_BLACK,
                (1.1 * u).clamp(1.0, 1.6),
                &coord_txt,
            );

            if let Some(tip) = hovered_tip {
                let fg = ui.get_foreground_draw_list();
                let [tw, th] = ui.calc_text_size(&tip);
                let tx = (ox - tw - 12.0).max(8.0);
                let ty = (my - th * 0.5).clamp(8.0, (layout.viewport_h - th - 12.0).max(8.0));
                fg.add_rect([tx - 6.0, ty - 4.0], [tx + tw + 6.0, ty + th + 4.0], [0.05, 0.06, 0.09, 0.92])
                    .filled(true)
                    .rounding(4.0)
                    .build();
                fg.add_rect([tx - 6.0, ty - 4.0], [tx + tw + 6.0, ty + th + 4.0], [0.68, 0.56, 0.34, 0.85])
                    .rounding(4.0)
                    .build();
                draw_glow_text(&fg, [tx, ty], UICOLOR_COORD_FG, UICOLOR_EDGE_BLACK, 1.0, &tip);
            }

            ui.set_window_font_scale(1.0);
        });

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compass_projection_maps_north_east_south_west_and_clamps_rim() {
        // Looking North (-Z) with East (+X) to camera right
        let (r_xz, f_xz) = compass_camera_basis_xz(Vec3::X, Vec3::NEG_Z);

        // Target 17.5m North (-Z) at 35m radar radius -> straight UP (0, -0.5 * disc_r)
        let ([dx, dy], clamped) =
            project_delta_to_compass(Vec3::new(0.0, 0.0, -17.5), r_xz, f_xz, 35.0, 100.0);
        assert!(!clamped);
        assert!(dx.abs() < 1e-3 && (dy + 50.0).abs() < 1e-3);

        // Target 17.5m East (+X) -> straight RIGHT (+50, 0)
        let ([ex, ey], clamped_e) =
            project_delta_to_compass(Vec3::new(17.5, 0.0, 0.0), r_xz, f_xz, 35.0, 100.0);
        assert!(!clamped_e);
        assert!((ex - 50.0).abs() < 1e-3 && ey.abs() < 1e-3);

        // Target 80m away (> 35m radius) -> clamped strictly to rim radius 100px
        let ([fx, fy], clamped_f) =
            project_delta_to_compass(Vec3::new(80.0, 0.0, -80.0), r_xz, f_xz, 35.0, 100.0);
        assert!(clamped_f);
        let len = (fx * fx + fy * fy).sqrt();
        assert!((len - 100.0).abs() < 1e-2, "expected clamped len 100, got {len}");

        // Rotate camera to look East (+X, right = +Z): North (-Z) must now appear at 9 o'clock (-1, 0)!
        let (r_east, f_east) = compass_camera_basis_xz(Vec3::Z, Vec3::X);
        let north_dir = project_dir_to_compass(Vec3::NEG_Z, r_east, f_east);
        assert!((north_dir.x + 1.0).abs() < 1e-4 && north_dir.y.abs() < 1e-4);

        // North-locked basis keeps North at 12 o'clock unconditionally.
        let (nr, nf) = north_locked_basis_xz();
        let locked_n = project_dir_to_compass(Vec3::NEG_Z, nr, nf);
        assert!(locked_n.x.abs() < 1e-4 && (locked_n.y + 1.0).abs() < 1e-4);
    }
}
