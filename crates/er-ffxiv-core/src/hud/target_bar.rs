//! Authentic FFXIV top-center Active Target HP & Status Bar (`W02c` Gate a -> `W06a` Gate b).
//!
//! - Uses exclusively sprites packed in the SINGLE static `PackedHudAtlas` (`hud_uploads == 1`):
//!   `CastBarFrame`, `CastBarTrack`, `TargetBarFillRed`, `CastBarGlow`, and job status sprites.
//! - Supports unified `HardLock` + `SoftSelect` active targets, smooth FFXIV delayed HP drain
//!   trail, optional positional badge (`正/侧/背`), multi-slot Debuff strip (`&[TargetDebuffDisplay]`),
//!   and cleanly exposes `target_cast_bar_rect(layout)` as the zero-overlap mount anchor for `W06b`.
//! - Strictly respects `F8`, `VanillaFallback` dormancy, and Esc/Map/Equipment menu auto-hide.

use imgui::{Condition, DrawListMut, TextureId, Ui, WindowFlags};

use crate::combat::party::{PartyMemberSnapshot, PARTY_SIZE};
use crate::combat::shield_pool::ShieldSnapshot;
use crate::combat::target::{LockedTargetSnapshot, TargetHandleKey, TargetSource};
use crate::desktop_data::PlayerDesktopSnapshot;
use crate::ffxiv_assets::{HudSprite, PackedHudAtlas};
use crate::hud::hotbar::StatusHoverInfo;
use crate::hud::layout::{HudLayout, Rect};
use crate::hud::party_list::SelectedPartyMember;
use crate::hud::player_param_bar::compute_shield_bar_fractions;
use crate::hud::{draw_glow_text, draw_nine_slice, draw_shadowed_text};
use crate::input_mode::ControlMode;

/// Maximum status/debuff icons rendered horizontally beneath the target HP bar.
pub const MAX_TARGET_DEBUFF_SLOTS: usize = 6;

fn target_window_flags() -> WindowFlags {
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

/// Expose the clean, non-overlapping enemy cast-bar anchor rectangle directly beneath the target bar
/// for `W06b` (and `W04b` probe) so enemy cast bars mount with zero layout overlap or refactoring.
#[inline]
pub fn target_cast_bar_rect(layout: &HudLayout) -> Rect {
    layout.target_cast_bar_rect
}

/// Format target HP bar right-side percentage & distance text.
pub fn format_target_metrics(target: &LockedTargetSnapshot) -> String {
    format!("{:.1}%  {:.1}m", target.hp_percent(), target.distance)
}

/// Format target HP bar centered numeric HP readout (`HP / MaxHP`).
pub fn format_target_hp_text(target: &LockedTargetSnapshot) -> String {
    format!("{} / {}", target.hp.max(0), target.max_hp.max(1))
}

/// Format the left-side target header line with a compact HardLock/SoftSelect prefix.
pub fn format_target_header(target: &LockedTargetSnapshot) -> String {
    match target.source {
        TargetSource::HardLock => format!("[锁] {}", target.display_name),
        TargetSource::SoftSelect => format!("[选] {}", target.display_name),
        TargetSource::None => target.display_name.clone(),
    }
}

/// Pure per-target smooth HP-loss trail tracker (classic FFXIV white/amber delayed drain effect).
#[derive(Debug, Clone, Copy, Default)]
pub struct TargetBarTrailState {
    last_handle: TargetHandleKey,
    trail_fraction: f32,
}

impl TargetBarTrailState {
    pub const fn new() -> Self {
        Self {
            last_handle: TargetHandleKey::EMPTY,
            trail_fraction: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.last_handle = TargetHandleKey::EMPTY;
        self.trail_fraction = 0.0;
    }

    /// Advance delayed HP trail toward `target.hp_fraction()`. Snaps instantly when switching targets
    /// or when target heals, and decays smoothly when target takes damage.
    pub fn update(&mut self, target: &LockedTargetSnapshot, dt: f32) -> f32 {
        if !target.has_active_target() {
            self.reset();
            return 0.0;
        }
        let frac = target.hp_fraction();
        if target.handle != self.last_handle || frac >= self.trail_fraction {
            self.last_handle = target.handle;
            self.trail_fraction = frac;
        } else {
            let step = (dt.clamp(0.0, 0.25) * 0.65).max(0.0);
            self.trail_fraction = (self.trail_fraction - step).max(frac);
        }
        self.trail_fraction
    }
}

/// Optional active DoT / status debuff displayed below the target HP bar.
#[derive(Debug, Clone, Copy)]
pub struct TargetDebuffDisplay {
    pub sprite: HudSprite,
    pub label_cn: &'static str,
    pub remaining_secs: f32,
    pub status_id: Option<u32>,
    pub fallback_desc_cn: Option<&'static str>,
}

/// Pure screen-space rectangles for visible target debuff icons underneath the target HP bar.
pub fn compute_target_debuff_rects(
    target_bar_rect: Rect,
    scale: f32,
    bar_y: f32,
    bar_box_h: f32,
    count: usize,
) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    let pad_x = (12.0 * scale).round();
    let bar_x = target_bar_rect.x + pad_x;
    let bar_pad_px = bar_box_h * (8.0 / 24.0);
    let inner_pad_x = (bar_x + bar_pad_px).round();
    let debuff_y = bar_y + bar_box_h + (2.0 * scale).round().max(1.0);
    let icon_h = (36.0 * scale).round().max(26.0);
    let icon_w = (icon_h * 0.78).round().max(20.0);
    let slot_gap = (8.0 * scale).round().max(5.0);
    let mut cursor_x = inner_pad_x;
    let mut out = Vec::with_capacity(count.min(MAX_TARGET_DEBUFF_SLOTS));
    for _ in 0..count.min(MAX_TARGET_DEBUFF_SLOTS) {
        if cursor_x + icon_w > target_bar_rect.right() - pad_x {
            break;
        }
        out.push(Rect::new(cursor_x, debuff_y, icon_w, icon_h));
        cursor_x += icon_w + slot_gap;
    }
    out
}

/// Pure hit-test for hovering a target debuff icon in `[F9]` MMO mode.
/// Returns `None` outside `ControlMode::Mmo`.
pub fn hit_test_target_debuff_hover(
    rects: &[Rect],
    debuffs: &[TargetDebuffDisplay],
    mouse_pos: [f32; 2],
    mode: ControlMode,
) -> Option<StatusHoverInfo> {
    if mode != ControlMode::Mmo {
        return None;
    }
    for (rect, d) in rects.iter().zip(debuffs.iter()) {
        if rect.contains_point(mouse_pos[0], mouse_pos[1]) {
            return Some(StatusHoverInfo {
                sprite: d.sprite,
                status_id: d.status_id,
                fallback_name_cn: Some(d.label_cn),
                fallback_desc_cn: d.fallback_desc_cn,
                is_debuff: true,
                remaining_secs: d.remaining_secs,
                stacks: None,
                anchor: [rect.center_x(), rect.bottom()],
            });
        }
    }
    None
}

/// Render the refined FFXIV top-center target HP & status bar (2.0x zoomed for clarity).
/// Keeps `NO_INPUTS` window flags and returns `Some(StatusHoverInfo)` when hovering a debuff
/// icon in `[F9]` MMO mode.
#[allow(clippy::too_many_arguments)]
pub fn render_target_bar(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    target: &LockedTargetSnapshot,
    debuffs: &[TargetDebuffDisplay],
    _show_positional_badge: bool,
    trail_fraction: f32,
    layout: &HudLayout,
    time_secs: f32,
    mode: ControlMode,
) -> Option<StatusHoverInfo> {
    if !target.locked_on || target.max_hp <= 0 {
        return None;
    }

    let r = layout.target_bar;
    let s = layout.scale;
    let visible_debuffs: Vec<TargetDebuffDisplay> = debuffs
        .iter()
        .copied()
        .filter(|d| d.remaining_secs > 0.05)
        .take(MAX_TARGET_DEBUFF_SLOTS)
        .collect();
    let mut hovered_debuff: Option<StatusHoverInfo> = None;

    let _pad = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
    let _bdr = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));

    ui.window("##ffxiv_target_bar")
        .position(r.pos(), Condition::Always)
        .size(r.size(), Condition::Always)
        .flags(target_window_flags())
        .build(|| {
            // 2.0x TargetInfo HUD scale (`FFXIV 200% HUD Layout`): crisp enlarged typography & gauge.
            let font_scale = (1.65 * s).clamp(1.25, 1.95);
            ui.set_window_font_scale(font_scale);
            let dl = ui.get_window_draw_list();

            // 100% Reverse-Engineered `TargetInfoMainTarget.uld` (`WDHD` + `COHD` Component 1001)
            // + live `UIColor.exd` (`rows 12, 506, 508, 510, 511`) 1:1 port:
            // - Exact node order (higher child index renders behind lower child index):
            //   1. `Node 14` (`TargetUnderline` part[2], 64x24 HD, 3-slice `left=16, right=16`, `y=bar_y-1`)
            //      -> soft feathered outer crimson/amber drop-glow (ZERO synthetic `add_rect` boxes!)
            //   2. `Node 13 -> child 6` (`TargetHpFrame` part[4], 24x24 HD, 3-slice `left=10, right=10`)
            //      -> native feathered shadow (`y3..5`), 1px crisp rim (`y6..7`), 5px inner backing (`y8..17`)
            //   3. `Node 13 -> child 5` (`TargetHpTrack` part[5], 24x24 HD, 3-slice `left=10, right=10`, `a=242/255`)
            //      -> native `4px SD`-padded semi-transparent black trough aligned 1:1 inside `part[4]`
            //   4. Delayed damage drain trail (`TargetHpFill` part[6], 3-slice `left=10, right=10`)
            //   5. `Node 13 -> child 4` (`TargetHpFill` part[6], 24x24 HD, 3-slice `left=10, right=10`)
            //      -> pure solid white `5px SD` bar tinted live from `UIColor[12]` (`#FF9999`) / `UIColor[506]` (`#FFFF66`)
            //   6. `Node 13 -> child 2` (`TargetHpGlow` part[3], 24x88 HD, `.uld` Additive `0x02` emulated cleanly)
            //      -> subtle hairline luminous tip glint at current HP edge (`0.5% < HP < 99.8%`)
            //   7. `Node 11` (`HP%`, `x=bar_x+4`) + `Node 10` (`Target Name`) tinted from `UIColor[510]`/`[511]`/`[506]`
            //      (Strictly NO positional badge on target HP bar — positional cues live solely on ground target ring.)
            let pad_x = (12.0 * s).round();
            let top_y = r.y + (2.0 * s).round();
            let bar_x = r.x + pad_x;
            let bar_w = (r.w - pad_x * 2.0).max(160.0);
            let bar_box_h = (32.0 * s).round().clamp(24.0, 40.0);
            let bar_tex_scale = bar_box_h / 24.0;
            let bar_pad_px = bar_box_h * (8.0 / 24.0);
            let glow_radius = (1.4 * s).clamp(1.0, 2.0);
            let uic = atlas.ui_colors;

            let (text_col, edge_rgb) = if !target.is_alive {
                ([0.65, 0.65, 0.68, 0.90], [0.08, 0.08, 0.10])
            } else if !target.in_combat {
                (
                    uic.unengaged_fg,
                    [uic.unengaged_glow[0], uic.unengaged_glow[1], uic.unengaged_glow[2]],
                )
            } else {
                (
                    uic.hostile_text_fg,
                    [
                        uic.hostile_text_edge[0],
                        uic.hostile_text_edge[1],
                        uic.hostile_text_edge[2],
                    ],
                )
            };
            // Soft translucent FFXIV text edge glow (prevents opaque dark bleed into thin glyphs)
            let name_glow = [edge_rgb[0], edge_rgb[1], edge_rgb[2], 0.58];

            // 1. Header row (`Node 11` HP% flush-left + `Node 10` Target Name; right: distance only, ZERO positional badge)
            let pct_text = format!("{:.1}%", target.hp_percent());
            let pct_sz = ui.calc_text_size(&pct_text);
            let inner_pad_x = (bar_x + bar_pad_px).round();
            draw_glow_text(
                &dl,
                [inner_pad_x, top_y],
                text_col,
                name_glow,
                glow_radius,
                &pct_text,
            );

            let name_x = inner_pad_x + pct_sz[0] + (12.0 * s).round();
            draw_glow_text(
                &dl,
                [name_x, top_y],
                text_col,
                name_glow,
                glow_radius,
                &target.display_name,
            );

            let dist_text = format!("{:.1}m", target.distance);
            let dist_sz = ui.calc_text_size(&dist_text);
            let dist_x = (bar_x + bar_w - bar_pad_px - dist_sz[0]).round();
            draw_glow_text(
                &dl,
                [dist_x, top_y],
                [text_col[0], text_col[1], text_col[2], 0.92],
                name_glow,
                glow_radius,
                &dist_text,
            );

            // 2. Authentic `TargetInfoMainTarget.uld` Gauge (2.0x zoomed: `bar_box_h = 32*s`, giving
            //    exact 13.3px solid HP fill + crisp 2px native rim + native feathered drop-glow!)
            let bar_y = top_y + pct_sz[1] - (4.0 * s).round();
            let (glow_tint, frame_tint, fill_tint, spark_tint) = if !target.in_combat {
                (
                    [uic.unengaged_glow[0], uic.unengaged_glow[1], uic.unengaged_glow[2], 0.72],
                    [uic.unengaged_glow[0], uic.unengaged_glow[1], uic.unengaged_glow[2], 1.00],
                    uic.unengaged_fg,
                    [uic.unengaged_fg[0], uic.unengaged_fg[1], uic.unengaged_fg[2], 0.46],
                )
            } else {
                (
                    [uic.hostile_hp_glow[0], uic.hostile_hp_glow[1], uic.hostile_hp_glow[2], 0.78],
                    [uic.hostile_hp_glow[0], uic.hostile_hp_glow[1], uic.hostile_hp_glow[2], 1.00],
                    uic.hostile_hp_fill,
                    [uic.hostile_hp_fill[0], uic.hostile_hp_fill[1], uic.hostile_hp_fill[2], 0.44],
                )
            };

            // 2a. `Node 14` (`TargetUnderline` part[2], 64x24 HD, 3-slice `left=16, right=16`) BEHIND gauge
            if let Some(ul_uv) = atlas.sprite_uv(HudSprite::TargetUnderline) {
                draw_nine_slice(
                    &dl,
                    tex_id,
                    ul_uv,
                    [bar_x - 3.0 * s, bar_y - 2.0 * s],
                    [bar_x + bar_w + 3.0 * s, bar_y + bar_box_h + 2.0 * s],
                    16.0,
                    16.0,
                    0.0,
                    0.0,
                    bar_tex_scale,
                    glow_tint,
                );
            }

            // 2b. `Node 13 -> child 6` (`TargetHpFrame` part[4], 24x24 HD, 3-slice `left=10, right=10`)
            if let Some(frame_uv) = atlas.sprite_uv(HudSprite::TargetHpFrame) {
                draw_nine_slice(
                    &dl,
                    tex_id,
                    frame_uv,
                    [bar_x, bar_y],
                    [bar_x + bar_w, bar_y + bar_box_h],
                    10.0,
                    10.0,
                    0.0,
                    0.0,
                    bar_tex_scale,
                    frame_tint,
                );
            }

            // 2c. `Node 13 -> child 5` (`TargetHpTrack` part[5], 24x24 HD, 3-slice `left=10, right=10`, a=242/255)
            if let Some(track_uv) = atlas.sprite_uv(HudSprite::TargetHpTrack) {
                draw_nine_slice(
                    &dl,
                    tex_id,
                    track_uv,
                    [bar_x, bar_y],
                    [bar_x + bar_w, bar_y + bar_box_h],
                    10.0,
                    10.0,
                    0.0,
                    0.0,
                    bar_tex_scale,
                    [1.0, 1.0, 1.0, 242.0 / 255.0],
                );
            }

            let inner_w = (bar_w - bar_pad_px * 2.0).max(1.0);
            let frac = target.hp_fraction();
            let trail = trail_fraction.clamp(frac, 1.0);

            // 2d. Delayed HP drain trail aligned 1:1 via `TargetHpFill` (`part[6]`)
            if trail - frac > 0.004 {
                if let Some(fill_uv) = atlas.sprite_uv(HudSprite::TargetHpFill) {
                    let trail_box_w = bar_pad_px * 2.0 + inner_w * trail;
                    draw_nine_slice(
                        &dl,
                        tex_id,
                        fill_uv,
                        [bar_x, bar_y],
                        [bar_x + trail_box_w, bar_y + bar_box_h],
                        10.0,
                        10.0,
                        0.0,
                        0.0,
                        bar_tex_scale,
                        [1.00, 0.95, 0.84, 0.85],
                    );
                }
            }

            // 2e. `Node 13 -> child 4` (`TargetHpFill` part[6], 24x24 HD, 3-slice `left=10, right=10`)
            if frac > 0.001 {
                if let Some(fill_uv) = atlas.sprite_uv(HudSprite::TargetHpFill) {
                    let fill_box_w = bar_pad_px * 2.0 + inner_w * frac;
                    draw_nine_slice(
                        &dl,
                        tex_id,
                        fill_uv,
                        [bar_x, bar_y],
                        [bar_x + fill_box_w, bar_y + bar_box_h],
                        10.0,
                        10.0,
                        0.0,
                        0.0,
                        bar_tex_scale,
                        fill_tint,
                    );
                }
            }

            // 2f. `Node 13 -> child 2` (`TargetHpGlow` part[3], 24x88 HD, `.uld` Additive `0x02`)
            //     Soft narrow hairline vertical glint at the exact HP boundary (zero opaque white square!)
            if frac > 0.005 && frac < 0.998 {
                let edge_x = bar_x + bar_pad_px + inner_w * frac;
                let spark_w = (12.0 * s).round().clamp(8.0, 16.0);
                let spark_h = (bar_box_h * (34.0 / 12.0)).round().clamp(48.0, 88.0);
                let mid_y = bar_y + bar_box_h * 0.5;
                draw_sprite(
                    &dl,
                    tex_id,
                    atlas,
                    HudSprite::TargetHpGlow,
                    [edge_x - spark_w * 0.5, mid_y - spark_h * 0.5],
                    [edge_x + spark_w * 0.5, mid_y + spark_h * 0.5],
                    spark_tint,
                );
            }

            // 3. Bottom-left FFXIV Debuff strip: 2.0x scaled square icons with centered numeric countdown underneath
            if !visible_debuffs.is_empty() {
                let rects = compute_target_debuff_rects(r, s, bar_y, bar_box_h, visible_debuffs.len());
                // Slightly smaller countdown font beneath icons so digits stay crisp & proportional.
                ui.set_window_font_scale((1.25 * s).clamp(1.0, 1.45));
                for (rect, d) in rects.iter().zip(visible_debuffs.iter()) {
                    let p0 = [rect.x, rect.y];
                    let p1 = [rect.right(), rect.bottom()];
                    draw_sprite(
                        &dl,
                        tex_id,
                        atlas,
                        d.sprite,
                        p0,
                        p1,
                        [1.0, 1.0, 1.0, 1.0],
                    );
                    let dot_txt = format!("{:.0}", d.remaining_secs.ceil());
                    let txt_sz = ui.calc_text_size(&dot_txt);
                    draw_shadowed_text(
                        &dl,
                        [
                            rect.x + (rect.w - txt_sz[0]) * 0.5,
                            p1[1] - (1.0 * s).round(),
                        ],
                        [0.72, 1.00, 0.72, 1.0],
                        &dot_txt,
                    );
                }
                hovered_debuff = hit_test_target_debuff_hover(
                    &rects,
                    &visible_debuffs,
                    ui.io().mouse_pos,
                    mode,
                );
            }
            let _ = time_secs;
        });

    hovered_debuff
}

/// Friendly cyan-green overhead cursor palette (FFXIV friendly target highlight).
pub const FRIENDLY_CURSOR_GLOW_COLOR: [f32; 4] = [0.24, 0.96, 0.78, 0.92];
pub const FRIENDLY_CURSOR_CORE_COLOR: [f32; 4] = [0.88, 1.00, 0.96, 1.00];

/// Data for rendering an explicitly selected friendly party target (ally or player self)
/// in the top-center FFXIV target bar when no hostile enemy target is active.
#[derive(Debug, Clone, PartialEq)]
pub struct FriendlyTargetBarData {
    pub display_name: String,
    pub hp: u32,
    pub max_hp: u32,
    pub distance_m: f32,
    pub is_alive: bool,
    pub shield: ShieldSnapshot,
}

impl FriendlyTargetBarData {
    #[inline]
    pub fn hp_fraction(&self) -> f32 {
        if self.max_hp == 0 {
            0.0
        } else {
            (self.hp as f32 / self.max_hp as f32).clamp(0.0, 1.0)
        }
    }

    #[inline]
    pub fn hp_percent(&self) -> f32 {
        self.hp_fraction() * 100.0
    }
}

/// Build top-center friendly target bar data ONLY when a party member is explicitly selected.
/// Returns `None` when nothing is selected so startup never clutters the top of the viewport.
pub fn build_friendly_target_bar_data(
    selected: Option<SelectedPartyMember>,
    desktop: &PlayerDesktopSnapshot,
    roster: &[Option<PartyMemberSnapshot>; PARTY_SIZE],
) -> Option<FriendlyTargetBarData> {
    if !desktop.valid {
        return None;
    }
    match selected? {
        SelectedPartyMember::PlayerSelf => {
            if desktop.max_hp == 0 {
                return None;
            }
            let name = if desktop.character_name.is_empty() {
                "褪色者".to_string()
            } else {
                desktop.character_name.clone()
            };
            Some(FriendlyTargetBarData {
                display_name: name,
                hp: desktop.hp,
                max_hp: desktop.max_hp,
                distance_m: 0.0,
                is_alive: desktop.hp > 0,
                shield: roster[0].map(|m| m.shield).unwrap_or_default(),
            })
        }
        SelectedPartyMember::Ally(handle) => {
            let ally = desktop
                .allies
                .iter()
                .find(|a| a.handle == handle && a.is_alive && a.max_hp > 0)?;
            let shield = roster[1..]
                .iter()
                .flatten()
                .find(|m| m.target.handle == handle)
                .map(|m| m.shield)
                .unwrap_or_default();
            Some(FriendlyTargetBarData {
                display_name: ally.display_name.clone(),
                hp: ally.hp.max(0) as u32,
                max_hp: ally.max_hp.max(1) as u32,
                distance_m: ally.distance_m,
                is_alive: ally.is_alive,
                shield,
            })
        }
    }
}

/// Render the FFXIV top-center target bar in friendly cyan-green + bright-yellow `ShieldPool`
/// overlay when no hostile target is active and a friendly party member is explicitly selected.
pub fn render_friendly_target_bar(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    friendly: &FriendlyTargetBarData,
    layout: &HudLayout,
    _time_secs: f32,
) {
    if friendly.max_hp == 0 {
        return;
    }

    let r = layout.target_bar;
    let s = layout.scale;
    let _pad = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
    let _bdr = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));

    ui.window("##ffxiv_friendly_target_bar")
        .position(r.pos(), Condition::Always)
        .size(r.size(), Condition::Always)
        .flags(target_window_flags())
        .build(|| {
            let font_scale = (1.65 * s).clamp(1.25, 1.95);
            ui.set_window_font_scale(font_scale);
            let dl = ui.get_window_draw_list();

            let pad_x = (12.0 * s).round();
            let top_y = r.y + (2.0 * s).round();
            let bar_x = r.x + pad_x;
            let bar_w = (r.w - pad_x * 2.0).max(160.0);
            let bar_box_h = (32.0 * s).round().clamp(24.0, 40.0);
            let bar_tex_scale = bar_box_h / 24.0;
            let bar_pad_px = bar_box_h * (8.0 / 24.0);
            let glow_radius = (1.4 * s).clamp(1.0, 2.0);

            let text_col = if friendly.is_alive {
                [0.78, 1.00, 0.94, 1.00]
            } else {
                [0.65, 0.65, 0.68, 0.90]
            };
            let name_glow = [0.05, 0.34, 0.28, 0.64];

            let pct_text = format!("{:.1}%", friendly.hp_percent());
            let pct_sz = ui.calc_text_size(&pct_text);
            let inner_pad_x = (bar_x + bar_pad_px).round();
            draw_glow_text(&dl, [inner_pad_x, top_y], text_col, name_glow, glow_radius, &pct_text);

            let name_x = inner_pad_x + pct_sz[0] + (12.0 * s).round();
            draw_glow_text(
                &dl,
                [name_x, top_y],
                text_col,
                name_glow,
                glow_radius,
                &friendly.display_name,
            );

            let right_text = if friendly.shield.total_shield > 0 {
                format!(
                    "{}/{} (+{})  {:.1}m",
                    friendly.hp, friendly.max_hp, friendly.shield.total_shield, friendly.distance_m
                )
            } else {
                format!("{}/{}  {:.1}m", friendly.hp, friendly.max_hp, friendly.distance_m)
            };
            let right_sz = ui.calc_text_size(&right_text);
            let right_x = (bar_x + bar_w - bar_pad_px - right_sz[0]).round();
            draw_glow_text(
                &dl,
                [right_x, top_y],
                [text_col[0], text_col[1], text_col[2], 0.94],
                name_glow,
                glow_radius,
                &right_text,
            );

            let bar_y = top_y + pct_sz[1] - (4.0 * s).round();
            let glow_tint = [0.16, 0.84, 0.68, 0.76];
            let frame_tint = [0.22, 0.90, 0.74, 1.00];
            let fill_tint = [0.46, 1.00, 0.86, 1.00];
            let spark_tint = [0.80, 1.00, 0.94, 0.48];

            if let Some(ul_uv) = atlas.sprite_uv(HudSprite::TargetUnderline) {
                draw_nine_slice(
                    &dl,
                    tex_id,
                    ul_uv,
                    [bar_x - 3.0 * s, bar_y - 2.0 * s],
                    [bar_x + bar_w + 3.0 * s, bar_y + bar_box_h + 2.0 * s],
                    16.0,
                    16.0,
                    0.0,
                    0.0,
                    bar_tex_scale,
                    glow_tint,
                );
            }
            if let Some(frame_uv) = atlas.sprite_uv(HudSprite::TargetHpFrame) {
                draw_nine_slice(
                    &dl,
                    tex_id,
                    frame_uv,
                    [bar_x, bar_y],
                    [bar_x + bar_w, bar_y + bar_box_h],
                    10.0,
                    10.0,
                    0.0,
                    0.0,
                    bar_tex_scale,
                    frame_tint,
                );
            }
            if let Some(track_uv) = atlas.sprite_uv(HudSprite::TargetHpTrack) {
                draw_nine_slice(
                    &dl,
                    tex_id,
                    track_uv,
                    [bar_x, bar_y],
                    [bar_x + bar_w, bar_y + bar_box_h],
                    10.0,
                    10.0,
                    0.0,
                    0.0,
                    bar_tex_scale,
                    [1.0, 1.0, 1.0, 242.0 / 255.0],
                );
            }

            let inner_w = (bar_w - bar_pad_px * 2.0).max(1.0);
            let frac = friendly.hp_fraction();
            if frac > 0.001 {
                if let Some(fill_uv) = atlas.sprite_uv(HudSprite::TargetHpFill) {
                    let fill_box_w = bar_pad_px * 2.0 + inner_w * frac;
                    draw_nine_slice(
                        &dl,
                        tex_id,
                        fill_uv,
                        [bar_x, bar_y],
                        [bar_x + fill_box_w, bar_y + bar_box_h],
                        10.0,
                        10.0,
                        0.0,
                        0.0,
                        bar_tex_scale,
                        fill_tint,
                    );
                }
            }

            if friendly.is_alive && friendly.shield.total_shield > 0 {
                let sf = compute_shield_bar_fractions(friendly.shield, friendly.max_hp);
                if let Some(fill_uv) = atlas.sprite_uv(HudSprite::TargetHpFill) {
                    if sf.base_end > 0.002 {
                        let w_base = bar_pad_px * 2.0 + inner_w * sf.base_end;
                        draw_nine_slice(
                            &dl,
                            tex_id,
                            fill_uv,
                            [bar_x, bar_y],
                            [bar_x + w_base, bar_y + bar_box_h],
                            10.0,
                            10.0,
                            0.0,
                            0.0,
                            bar_tex_scale,
                            [1.00, 0.93, 0.36, 0.96],
                        );
                    }
                    if sf.has_catalyze && sf.total_end > sf.base_end + 0.002 {
                        let w_total = bar_pad_px * 2.0 + inner_w * sf.total_end;
                        draw_nine_slice(
                            &dl,
                            tex_id,
                            fill_uv,
                            [bar_x, bar_y],
                            [bar_x + w_total, bar_y + bar_box_h],
                            10.0,
                            10.0,
                            0.0,
                            0.0,
                            bar_tex_scale,
                            [1.00, 0.78, 0.16, 0.96],
                        );
                    }
                }
            }

            if frac > 0.005 && frac < 0.998 {
                let edge_x = bar_x + bar_pad_px + inner_w * frac;
                let spark_w = (12.0 * s).round().clamp(8.0, 16.0);
                let spark_h = (bar_box_h * (34.0 / 12.0)).round().clamp(48.0, 88.0);
                let mid_y = bar_y + bar_box_h * 0.5;
                draw_sprite(
                    &dl,
                    tex_id,
                    atlas,
                    HudSprite::TargetHpGlow,
                    [edge_x - spark_w * 0.5, mid_y - spark_h * 0.5],
                    [edge_x + spark_w * 0.5, mid_y + spark_h * 0.5],
                    spark_tint,
                );
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn draw_overhead_cursor_arrow(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    screen_pos: Option<[f32; 3]>,
    distance: f32,
    layout: &HudLayout,
    glow_col: [f32; 4],
    core_col: [f32; 4],
) {
    let Some([sx, sy, _ndc_z]) = screen_pos else {
        return;
    };
    if !(sx.is_finite() && sy.is_finite()) {
        return;
    }
    let vw = layout.viewport_w;
    let vh = layout.viewport_h;
    if sx < -80.0 || sx > vw + 80.0 || sy < -120.0 || sy > vh + 80.0 {
        return;
    }

    // Native `TargetCursor.uld` part aspect ratio: 144x248 (w/h = 0.5806).
    let dist_scale = (12.0 / distance.clamp(4.5, 24.0)).clamp(0.68, 1.12);
    let arrow_h = (84.0 * layout.scale * dist_scale).round().clamp(44.0, 112.0);
    let arrow_w = (arrow_h * (144.0 / 248.0)).round().max(26.0);

    let p_min = [(sx - arrow_w * 0.5).round(), (sy - arrow_h).round()];
    let p_max = [p_min[0] + arrow_w, p_min[1] + arrow_h];

    let bg_dl = ui.get_background_draw_list();
    draw_sprite(
        &bg_dl,
        tex_id,
        atlas,
        HudSprite::TargetCursorArrowGlow,
        p_min,
        p_max,
        glow_col,
    );
    draw_sprite(
        &bg_dl,
        tex_id,
        atlas,
        HudSprite::TargetCursorArrowCore,
        p_min,
        p_max,
        core_col,
    );
}

/// Render the 100% authentic FFXIV floating overhead target lock-on cursor arrow
/// (`TargetCursor.uld` PartList 1 `part[2]` glow + `part[3]` white core from `targetcursor_hr1.tex`)
/// directly above the active target's head:
/// - Out of combat (`!target.in_combat`): luminous warm yellow-gold halo + ivory-yellow core
/// - In combat (`target.in_combat`): vivid hostile crimson halo + crisp rose-white core
pub fn render_target_overhead_cursor(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    target: &LockedTargetSnapshot,
    screen_pos: Option<[f32; 3]>,
    layout: &HudLayout,
    time_secs: f32,
) {
    if !target.has_active_target() {
        return;
    }
    let pulse = 0.5 + 0.5 * (time_secs * 3.8).sin();
    let (glow_col, core_col) = if target.in_combat {
        (
            [1.00, 0.16, 0.14, 0.90 + 0.08 * pulse],
            [1.00, 0.92, 0.92, 1.00],
        )
    } else {
        (
            [1.00, 0.90, 0.24, 0.90 + 0.08 * pulse],
            [1.00, 0.99, 0.84, 1.00],
        )
    };
    draw_overhead_cursor_arrow(
        ui,
        tex_id,
        atlas,
        screen_pos,
        target.distance,
        layout,
        glow_col,
        core_col,
    );
}

/// Render the FFXIV floating overhead downward cursor arrow in friendly cyan-green above a
/// selected living party ally (`TargetCursorArrowGlow` / `TargetCursorArrowCore`, zero new uploads).
pub fn render_friendly_overhead_cursor(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    screen_pos: Option<[f32; 3]>,
    distance: f32,
    layout: &HudLayout,
) {
    draw_overhead_cursor_arrow(
        ui,
        tex_id,
        atlas,
        screen_pos,
        distance,
        layout,
        FRIENDLY_CURSOR_GLOW_COLOR,
        FRIENDLY_CURSOR_CORE_COLOR,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::target::TargetPositional;

    #[test]
    fn target_bar_formatting_trail_and_w06b_cast_anchor_work() {
        let mut t = LockedTargetSnapshot {
            locked_on: true,
            source: TargetSource::SoftSelect,
            handle: TargetHandleKey {
                selector_raw: 0x1010_0001,
                block_id_raw: 1,
            },
            hp: 312,
            max_hp: 624,
            distance: 4.25,
            positional: TargetPositional::Rear,
            display_name: "葛瑞克士兵".to_string(),
            ..Default::default()
        };
        assert_eq!(format_target_hp_text(&t), "312 / 624");
        assert_eq!(format_target_metrics(&t), "50.0%  4.2m");
        assert_eq!(format_target_header(&t), "[选] 葛瑞克士兵");

        t.source = TargetSource::HardLock;
        assert_eq!(format_target_header(&t), "[锁] 葛瑞克士兵");

        // Delayed damage trail starts at 0.50, then decays smoothly when HP drops to 0.25
        let mut trail = TargetBarTrailState::new();
        assert!((trail.update(&t, 0.016) - 0.50).abs() < 1e-5);
        t.hp = 156;
        let mid = trail.update(&t, 0.10);
        assert!(mid > 0.25 && mid < 0.50, "expected smooth trail decay, got {mid}");

        // Switching target snaps trail immediately
        t.handle.selector_raw = 0x1010_0002;
        assert!((trail.update(&t, 0.016) - 0.25).abs() < 1e-5);

        // W06b cast bar anchor sits cleanly below target_bar without overlap across breakpoints
        for (vw, vh) in [(2560.0, 1440.0), (1920.0, 1080.0), (1280.0, 720.0)] {
            let layout = HudLayout::compute(vw, vh);
            let cast_r = target_cast_bar_rect(&layout);
            assert!(cast_r.inside_viewport(vw, vh));
            assert!(cast_r.y >= layout.target_bar.bottom());
            assert!(!cast_r.overlaps(layout.target_bar));
            assert!(!cast_r.overlaps(layout.status_pill));
        }
    }

    #[test]
    fn friendly_target_bar_data_builds_for_ally_and_self_with_shield_and_hides_when_unselected() {
        let ally_handle = TargetHandleKey {
            selector_raw: 0x3001,
            block_id_raw: 1,
        };
        let mut desktop = PlayerDesktopSnapshot::default();
        desktop.valid = true;
        desktop.character_name = "学者".to_string();
        desktop.hp = 1400;
        desktop.max_hp = 1800;
        desktop.allies.push(crate::desktop_data::PartyAllySnapshot {
            handle: ally_handle,
            npc_id: 2100,
            display_name: "测试友灵".to_string(),
            hp: 1000,
            max_hp: 1600,
            is_alive: true,
            is_spirit_ash: true,
            world_pos: glam::Vec3::new(0.0, 0.0, -4.0),
            forward: glam::Vec3::NEG_Z,
            hit_radius: 0.45,
            hit_height: 1.8,
            distance_m: 4.0,
        });
        let mut ally_member = crate::combat::party::test_member(1, 1000, 1600);
        ally_member.target.handle = ally_handle;
        ally_member.shield = ShieldSnapshot {
            base_shield: 360,
            catalyze_shield: 180,
            total_shield: 540,
            max_hp: 1600,
            ..Default::default()
        };
        let roster = [Some(crate::combat::party::test_member(0, 1400, 1800)), Some(ally_member), None, None, None];

        // Startup default (unselected): returns None so top target bar stays hidden
        assert!(build_friendly_target_bar_data(None, &desktop, &roster).is_none());

        // Selected ally includes live HP, distance, and ShieldPool values
        let ally_bar = build_friendly_target_bar_data(
            Some(SelectedPartyMember::Ally(ally_handle)),
            &desktop,
            &roster,
        )
        .expect("selected ally should populate friendly target bar");
        assert_eq!(ally_bar.display_name, "测试友灵");
        assert_eq!(ally_bar.hp, 1000);
        assert_eq!(ally_bar.max_hp, 1600);
        assert_eq!(ally_bar.shield.total_shield, 540);
        assert!((ally_bar.distance_m - 4.0).abs() < 1e-4);

        // Explicit F1 self selection displays player self in friendly target bar
        let self_bar = build_friendly_target_bar_data(
            Some(SelectedPartyMember::PlayerSelf),
            &desktop,
            &roster,
        )
        .expect("explicit self selection should populate friendly target bar");
        assert_eq!(self_bar.display_name, "学者");
        assert_eq!(self_bar.hp, 1400);
        assert_eq!(self_bar.max_hp, 1800);
    }
}
