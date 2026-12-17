//! Dual-mode 2×12 Samurai Skill Hotbar + Right-Side Elden Ring Quick-Item Bar (`W01b` Stage c).
//!
//! Pure consumer of `SamuraiHudSnapshot` / `QuickBarSnapshot`. All clicks emit `ActionRequest`
//! values routed through the single `dispatch_action` pipeline in `overlay.rs`.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use imgui::{Condition, DrawListMut, TextureId, Ui, WindowFlags};

use crate::desktop_data::{build_quick_bar_grid_with_refs, QUICK_BAR_REF_SLOT_COUNT};
use crate::ffxiv_assets::{HudSprite, PackedHudAtlas};
use crate::hud::layout::{HudLayout, Rect};
use crate::hud::{draw_shadowed_text, HotbarClick, HotbarSlotView, JobHudSnapshot};
use crate::input_mode::ControlMode;
use crate::native_items::{QuickBarSnapshot, QuickItemKind, QuickItemSlot};
use crate::plugin::ActionSource;

/// Render-thread lock-free mirror of user-configured safe quick-item reference overrides
/// (`W08a` Gate d) so shared `render_quick_item_bar` honors bindings with ZERO `job-samurai` changes.
static QUICK_REF_OVERRIDES: [AtomicU32; QUICK_BAR_REF_SLOT_COUNT] = [
    AtomicU32::new(0),
    AtomicU32::new(0),
    AtomicU32::new(0),
];
static QUICK_REF_DRAG_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Publish the active user quick-item reference overrides (`param_id`s, `0` = auto) and drag state
/// for the current frame before `JobPlugin::render_hud` runs.
pub fn set_quick_item_ref_overrides(
    refs: [u32; QUICK_BAR_REF_SLOT_COUNT],
    drag_active: bool,
) {
    for (i, &pid) in refs.iter().enumerate() {
        QUICK_REF_OVERRIDES[i].store(pid, Ordering::Relaxed);
    }
    QUICK_REF_DRAG_ACTIVE.store(drag_active, Ordering::Relaxed);
}

#[inline]
fn current_quick_item_ref_overrides() -> [u32; QUICK_BAR_REF_SLOT_COUNT] {
    [
        QUICK_REF_OVERRIDES[0].load(Ordering::Relaxed),
        QUICK_REF_OVERRIDES[1].load(Ordering::Relaxed),
        QUICK_REF_OVERRIDES[2].load(Ordering::Relaxed),
    ]
}

/// Screen rectangles of the top 3 quick-item bar slots (`row 0, col 0..3`) for drag-and-drop hit testing.
pub fn quick_item_top_slot_rects(layout: &HudLayout) -> [Rect; QUICK_BAR_REF_SLOT_COUNT] {
    let r = layout.quick_item_bar;
    let slot_sz = layout.slot_size;
    let gap = layout.slot_gap;
    let pad = layout.bar_pad;
    std::array::from_fn(|col_idx| {
        let sx = r.x + pad + (col_idx as f32) * (slot_sz + gap);
        let sy = r.y + pad;
        Rect::new(sx, sy, slot_sz, slot_sz)
    })
}

/// Hovered self-buff or target-debuff icon reported in `[F9]` MMO mode.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusHoverInfo {
    pub sprite: HudSprite,
    pub status_id: Option<u32>,
    pub fallback_name_cn: Option<&'static str>,
    pub fallback_desc_cn: Option<&'static str>,
    pub is_debuff: bool,
    pub remaining_secs: f32,
    pub stacks: Option<u8>,
    pub anchor: [f32; 2],
}

/// Hovered hotbar or status item reported to the CN EXD Tooltip renderer.
#[derive(Debug, Clone)]
pub enum HoverTarget {
    Skill {
        slot: HotbarSlotView,
        anchor: [f32; 2],
    },
    QuickItem {
        slot: QuickItemSlot,
        hotkey: Option<&'static str>,
        anchor: [f32; 2],
    },
    Status(StatusHoverInfo),
}

/// Output of one hotbar render frame.
#[derive(Debug, Default)]
pub struct HotbarFrameOutput {
    pub clicks: Vec<(ActionSource, HotbarClick)>,
    pub hovered_target: Option<HoverTarget>,
    pub any_hud_hovered: bool,
    pub toggle_mode_clicked: bool,
    pub toggle_debug_clicked: bool,
    pub move_skill: Option<(usize, usize)>,
}

/// Use the same slot payload for the live HUD and the WindowA editor.
pub(super) fn skill_slot_drag(ui: &Ui, slot: usize, name: Option<&str>) -> Option<(usize, usize)> {
    const PAYLOAD: &str = "FFXIV_SKILL_SLOT";
    if let Some(name) = name {
        if let Some(_source) = ui.drag_drop_source_config(PAYLOAD).begin_payload(slot) {
            ui.text(name);
        }
    }
    let target = ui.drag_drop_target()?;
    let payload = target.accept_payload::<usize, _>(PAYLOAD, imgui::DragDropFlags::empty())?.ok()?;
    (payload.delivery && payload.data != slot).then_some((payload.data, slot))
}

fn bar_window_flags() -> WindowFlags {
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

/// Ray intersection from square center `(cx, cy)` with half-extent `half` at clockwise angle `theta`
/// where `theta = 0` is 12 o'clock `(0, -1)` and `theta = PI/2` is 3 o'clock `(+1, 0)`.
fn square_perimeter_point(cx: f32, cy: f32, half: f32, theta: f32) -> [f32; 2] {
    let dx = theta.sin();
    let dy = -theta.cos();
    let tx = if dx.abs() > 1e-6 { half / dx.abs() } else { f32::INFINITY };
    let ty = if dy.abs() > 1e-6 { half / dy.abs() } else { f32::INFINITY };
    let t = tx.min(ty);
    [cx + dx * t, cy + dy * t]
}

/// Generate clockwise triangle fan covering the remaining cooldown fraction `(0.0..=1.0)`
/// sweeping clockwise toward 12 o'clock (exact FFXIV radial recast mask, 100% convex triangles).
pub fn radial_sweep_triangles(
    center: [f32; 2],
    half: f32,
    remaining_frac: f32,
) -> Vec<([f32; 2], [f32; 2], [f32; 2])> {
    let frac = remaining_frac.clamp(0.0, 1.0);
    if frac <= 0.001 || half <= 0.5 {
        return Vec::new();
    }

    // Remaining wedge spans from `start_angle = (1.0 - frac) * TAU` clockwise to `TAU` (12 o'clock).
    let start_angle = (1.0 - frac) * TAU;
    let end_angle = TAU;

    // Square corners sit at odd multiples of PI/4: PI/4 (TR), 3PI/4 (BR), 5PI/4 (BL), 7PI/4 (TL).
    let corners = [
        FRAC_PI_2 * 0.5,
        FRAC_PI_2 * 1.5,
        FRAC_PI_2 * 2.5,
        FRAC_PI_2 * 3.5,
    ];

    let mut angles = Vec::with_capacity(6);
    angles.push(start_angle);
    for &c in &corners {
        if c > start_angle + 1e-4 && c < end_angle - 1e-4 {
            angles.push(c);
        }
    }
    angles.push(end_angle);

    let [cx, cy] = center;
    let mut tris = Vec::with_capacity(angles.len().saturating_sub(1));
    for w in angles.windows(2) {
        let p0 = square_perimeter_point(cx, cy, half, w[0]);
        let p1 = square_perimeter_point(cx, cy, half, w[1]);
        tris.push((center, p0, p1));
    }
    tris
}

fn draw_radial_cooldown_sweep(
    dl: &DrawListMut<'_>,
    p0: [f32; 2],
    p1: [f32; 2],
    remaining_frac: f32,
    color: [f32; 4],
) {
    let cx = (p0[0] + p1[0]) * 0.5;
    let cy = (p0[1] + p1[1]) * 0.5;
    let half = ((p1[0] - p0[0]).min(p1[1] - p0[1])) * 0.5;
    let tris = radial_sweep_triangles([cx, cy], half, remaining_frac);
    for (a, b, c) in &tris {
        dl.add_triangle(*a, *b, *c, color).filled(true).build();
    }
    // Crisp glowing leading sweep edge
    if let Some(&(center, edge_pt, _)) = tris.first() {
        if remaining_frac > 0.01 && remaining_frac < 0.99 {
            dl.add_line(center, edge_pt, [0.95, 0.96, 1.0, 0.72])
                .thickness(1.5)
                .build();
        }
    }
}

/// Format cooldown remaining text (FFXIV convention: `>=10s` integer, `<10s` one decimal).
pub fn format_cooldown_text(remaining: f32) -> String {
    if remaining >= 10.0 {
        format!("{:.0}", remaining.ceil())
    } else if remaining >= 0.05 {
        format!("{remaining:.1}")
    } else {
        String::new()
    }
}

/// Build the 6 display slots (top row: up to 3 OtherGoods; bottom row: Crimson, Cerulean, Physick)
/// from `QuickBarSnapshot` (pure & unit-testable).
pub fn build_quick_bar_grid(qb: &QuickBarSnapshot) -> [Option<QuickItemSlot>; 6] {
    let mut grid = [None; 6];
    if !qb.valid {
        return grid;
    }

    // Bottom row (indices 3, 4, 5): Red Flask, Blue Flask, Wondrous Physick
    if let Some(idx) = qb.crimson_slot {
        grid[3] = Some(qb.slots[idx]);
    }
    if let Some(idx) = qb.cerulean_slot {
        grid[4] = Some(qb.slots[idx]);
    }
    if let Some(idx) = qb.physick_slot {
        grid[5] = Some(qb.slots[idx]);
    }

    // Top row (indices 0, 1, 2): up to 3 equipped OtherGoods slots
    let mut top_cursor = 0usize;
    for slot in &qb.slots {
        if slot.kind == QuickItemKind::OtherGoods && top_cursor < 3 {
            grid[top_cursor] = Some(*slot);
            top_cursor += 1;
        }
    }
    grid
}

/// Render the bottom-center 2×12 job skill hotbar, right-side Elden Ring quick-item bar,
/// and subtle top-right mode/debug status pill.
pub fn render_hotbars(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    snap: &JobHudSnapshot,
    layout: &HudLayout,
    mode: ControlMode,
    show_debug: bool,
    time_secs: f32,
    editor_open: bool,
) -> HotbarFrameOutput {
    let mut out = HotbarFrameOutput::default();

    render_skill_hotbar(ui, tex_id, atlas, snap, layout, time_secs, mode == ControlMode::Mmo, editor_open, &mut out);
    render_quick_item_bar(ui, tex_id, atlas, snap, layout, &mut out);
    render_status_pill(ui, layout, mode, show_debug, &mut out);

    out
}

/// Pure wrap-around frame index (`0..8`) for the 8-frame FFXIV `icona_frame_hr1.tex` marching gold
/// dashed combo/proc border (`PartList id=3` `part[6..13]`). Uses `rem_euclid` so `time_secs > 21s`
/// NEVER saturates `as u8` to `255`!
#[inline]
pub fn combo_ants_frame_index(time_secs: f32) -> u8 {
    if !time_secs.is_finite() || time_secs < 0.0 {
        return 0;
    }
    ((time_secs * 14.0).rem_euclid(8.0) as u8) % 8
}

#[allow(clippy::too_many_arguments)]
fn render_skill_hotbar(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    snap: &JobHudSnapshot,
    layout: &HudLayout,
    time_secs: f32,
    mmo: bool,
    editor_open: bool,
    out: &mut HotbarFrameOutput,
) {
    let r = layout.skill_hotbar;
    let s = layout.scale;
    let slot_sz = layout.slot_size;
    let gap = layout.slot_gap;
    let pad = layout.bar_pad;
    let combo_frame = combo_ants_frame_index(time_secs);
    let pulse = 0.5 + 0.5 * (time_secs * 5.0).sin();

    let _wp = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
    let _wb = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));

    ui.window("##ffxiv_skill_hotbar")
        .position(r.pos(), Condition::Always)
        .size(r.size(), Condition::Always)
        .flags(bar_window_flags())
        .build(|| {
            if ui.is_window_hovered() {
                out.any_hud_hovered = true;
            }
            let dl = ui.get_window_draw_list();

            // Dark translucent backing bar behind the 3×12 grid
            dl.add_rect(r.pos(), [r.right(), r.bottom()], [0.04, 0.05, 0.07, 0.52])
                .rounding(8.0 * s)
                .filled(true)
                .build();
            dl.add_rect(r.pos(), [r.right(), r.bottom()], [0.42, 0.36, 0.24, 0.45])
                .rounding(8.0 * s)
                .thickness(1.0)
                .build();

            let rows = [&snap.row_extra, &snap.row_top, &snap.row_bottom];
            for (row_idx, row) in rows.iter().enumerate() {
                for (col_idx, slot_opt) in row.iter().enumerate() {
                    let sx = r.x + pad + (col_idx as f32) * (slot_sz + gap);
                    let sy = r.y + pad + (row_idx as f32) * (slot_sz + gap);
                    let p0 = [sx, sy];
                    let p1 = [sx + slot_sz, sy + slot_sz];

                    ui.set_cursor_screen_pos(p0);
                    let index = row_idx * 12 + col_idx;
                    let _id = ui.push_id_usize(index);
                    let clicked = ui.invisible_button("##ffxiv_hb_slot", [slot_sz, slot_sz]);
                    let is_hovered = ui.is_item_hovered();
                    let is_active = ui.is_item_active();
                    if mmo || editor_open {
                        if let Some(movement) = skill_slot_drag(ui, index, slot_opt.as_ref().map(|slot| slot.effective_name_cn)) {
                            out.move_skill = Some(movement);
                        }
                    }

                    let Some(slot) = slot_opt.as_ref() else {
                        // Authentic beveled empty slot
                        draw_sprite(&dl, tex_id, atlas, HudSprite::SlotEmpty, p0, p1, [0.80, 0.80, 0.84, 0.48]);
                        continue;
                    };
                    let hotkey = &slot.hotkey;

                    if clicked && !editor_open {
                        out.clicks.push((
                            ActionSource::MmoHotbar,
                            HotbarClick::SkillSlot {
                                slot_key: slot.slot_key,
                                action_id: slot.effective_action_id,
                            },
                        ));
                    }
                    if is_hovered {
                        out.any_hud_hovered = true;
                        out.hovered_target = Some(HoverTarget::Skill {
                            slot: slot.clone(),
                            anchor: [sx + slot_sz * 0.5, sy],
                        });
                    }

                    // 1. Dynamic morph skill icon (`effective_action_id`) inside frame inset
                    let inset = (slot_sz * 0.06).round().max(2.0);
                    let ip0 = [p0[0] + inset, p0[1] + inset];
                    let ip1 = [p1[0] - inset, p1[1] - inset];

                    let on_ogcd_cd = !slot.locked
                        && !slot.is_gcd
                        && slot.cooldown_remaining > 0.05
                        && slot.charges == 0;
                    let icon_tint = if slot.locked {
                        [0.30, 0.32, 0.36, 0.72]
                    } else if slot.resource_short {
                        [0.48, 0.34, 0.36, 0.92]
                    } else if !slot.usable && (!slot.is_gcd || slot.cooldown_remaining <= 0.05) {
                        [0.42, 0.42, 0.46, 0.92]
                    } else if is_active {
                        [0.82, 0.82, 0.86, 1.0]
                    } else {
                        [1.0, 1.0, 1.0, 1.0]
                    };

                    let icon_uv = atlas.action_uv(slot.effective_action_id);
                    dl.add_image(tex_id, ip0, ip1)
                        .uv_min(icon_uv.uv0)
                        .uv_max(icon_uv.uv1)
                        .col(icon_tint)
                        .build();

                    // 2. GCD / oGCD Clockwise Radial Sweep Mask (suppressed on locked slots)
                    if !slot.locked {
                        if slot.is_gcd && snap.gcd_remaining > 0.02 && snap.gcd_total > 0.01 {
                            let frac = (snap.gcd_remaining / snap.gcd_total).clamp(0.0, 1.0);
                            draw_radial_cooldown_sweep(&dl, ip0, ip1, frac, [0.02, 0.04, 0.08, 0.62]);
                        } else if !slot.is_gcd && slot.cooldown_remaining > 0.05 && slot.cooldown_total > 0.01 {
                            let frac = (slot.cooldown_remaining / slot.cooldown_total).clamp(0.0, 1.0);
                            let alpha = if slot.charges == 0 { 0.68 } else { 0.34 };
                            draw_radial_cooldown_sweep(&dl, ip0, ip1, frac, [0.02, 0.03, 0.06, alpha]);
                        }
                        if slot.is_gcd && slot.max_charges > 1 && slot.charges == 0 && slot.cooldown_remaining > 0.05 && slot.cooldown_total > 0.01 {
                            let frac = (slot.cooldown_remaining / slot.cooldown_total).clamp(0.0, 1.0);
                            draw_radial_cooldown_sweep(&dl, ip0, ip1, frac, [0.02, 0.03, 0.06, 0.66]);
                        }
                    }

                    // 3. Authentic FFXIV glossy beveled slot frame (`icona_frame_hr1`)
                    let frame_tint = if slot.locked {
                        [0.58, 0.58, 0.62, 0.78]
                    } else {
                        [1.0, 1.0, 1.0, 0.96]
                    };
                    draw_sprite(&dl, tex_id, atlas, HudSprite::SlotFrame, p0, p1, frame_tint);

                    // 4 & 5. Authentic FFXIV Combo / Proc Highlight (`actionbar.uld` `PartList id=3`):
                    //    BOTH combo-chain skills (`combo_highlighted`) and proc/ready skills
                    //    (`proc_highlighted`) display the breathing golden aura (`part[16]` 144x144)
                    //    AND the animated 8-frame marching gold dashed ants (`part[6..13]` 96x96)!
                    if !slot.locked && (slot.combo_highlighted || slot.proc_highlighted) {
                        let gpad = (slot_sz * 0.16).round();
                        let aura_alpha = if slot.proc_highlighted {
                            0.55 + 0.35 * pulse
                        } else {
                            0.36 + 0.24 * pulse
                        };
                        draw_sprite(
                            &dl,
                            tex_id,
                            atlas,
                            HudSprite::ProcGlow,
                            [p0[0] - gpad, p0[1] - gpad],
                            [p1[0] + gpad, p1[1] + gpad],
                            [1.0, 0.94, 0.66, aura_alpha],
                        );
                        // Native `.uld` `part[6..13]` is 96x96 over an 88x92 slot (~4.5% overhang per side).
                        let cpad = (slot_sz * 0.045).round().max(2.0);
                        draw_sprite(
                            &dl,
                            tex_id,
                            atlas,
                            HudSprite::ComboBorder(combo_frame),
                            [p0[0] - cpad, p0[1] - cpad],
                            [p1[0] + cpad, p1[1] + cpad],
                            [1.0, 0.98, 0.86, 1.0],
                        );
                    }

                    // 6. Queued pre-input highlight border
                    if slot.queued {
                        dl.add_rect(p0, p1, [0.42, 0.92, 1.0, 0.95])
                            .rounding(4.0)
                            .thickness(2.0)
                            .build();
                    }

                    // 7. Hover frame highlight in MMO mode
                    if is_hovered {
                        dl.add_rect(p0, p1, [1.0, 0.96, 0.78, 0.72])
                            .rounding(4.0)
                            .thickness(1.5)
                            .build();
                    }

                    // 8. Top-left slot shortcut, independent of the assigned action.
                    if !hotkey.is_empty() {
                        draw_shadowed_text(
                            &dl,
                            [p0[0] + 4.0 * s, p0[1] + 2.0 * s],
                            [0.95, 0.95, 0.98, 0.95],
                            hotkey,
                        );
                    }

                    // 9. Centered Cooldown Countdown Text (for oGCDs or 0-charge multi-charge skills)
                    if on_ogcd_cd || (slot.max_charges > 1 && slot.charges == 0 && slot.cooldown_remaining > 0.05) {
                        let cd_txt = format_cooldown_text(slot.cooldown_remaining);
                        if !cd_txt.is_empty() {
                            let [tw, th] = ui.calc_text_size(&cd_txt);
                            draw_shadowed_text(
                                &dl,
                                [
                                    (p0[0] + (slot_sz - tw) * 0.5).round(),
                                    (p0[1] + (slot_sz - th) * 0.5).round(),
                                ],
                                [1.0, 0.96, 0.78, 1.0],
                                &cd_txt,
                            );
                        }
                    }

                    // 10. Bottom-Left Resource Cost tag (hidden when locked to keep slot clean)
                    if !slot.locked && slot.resource_cost > 0 {
                        let cost_txt = format!("{}", slot.resource_cost);
                        let [_, th] = ui.calc_text_size(&cost_txt);
                        let cost_col = if slot.resource_short {
                            [1.0, 0.36, 0.36, 1.0]
                        } else {
                            [1.0, 0.82, 0.38, 0.95]
                        };
                        draw_shadowed_text(
                            &dl,
                            [p0[0] + 4.0 * s, p1[1] - th - 2.0 * s],
                            cost_col,
                            &cost_txt,
                        );
                    }

                    // 11. Bottom-Right Badge: RL lock hint when locked, else Charge Counter (`明镜止水`/`真北`)
                    if slot.locked {
                        if let Some(ref badge) = slot.lock_badge_text {
                            let [tw, th] = ui.calc_text_size(badge);
                            draw_shadowed_text(
                                &dl,
                                [p1[0] - tw - 4.0 * s, p1[1] - th - 2.0 * s],
                                [0.96, 0.74, 0.36, 0.92],
                                badge,
                            );
                        }
                    } else if slot.max_charges > 1 {
                        let ch_txt = format!("{}", slot.charges);
                        let [tw, th] = ui.calc_text_size(&ch_txt);
                        let ch_col = if slot.charges > 0 {
                            [1.0, 0.96, 0.72, 1.0]
                        } else {
                            [0.65, 0.65, 0.70, 0.90]
                        };
                        draw_shadowed_text(
                            &dl,
                            [p1[0] - tw - 5.0 * s, p1[1] - th - 2.0 * s],
                            ch_col,
                            &ch_txt,
                        );
                    }
                }
            }
        });
}

fn render_quick_item_bar(
    ui: &Ui,
    tex_id: TextureId,
    atlas: &PackedHudAtlas,
    snap: &JobHudSnapshot,
    layout: &HudLayout,
    out: &mut HotbarFrameOutput,
) {
    let qb = &snap.quick_items;
    let r = layout.quick_item_bar;
    let s = layout.scale;
    let slot_sz = layout.slot_size;
    let gap = layout.slot_gap;
    let pad = layout.bar_pad;
    let ref_overrides = current_quick_item_ref_overrides();
    let drag_active = QUICK_REF_DRAG_ACTIVE.load(Ordering::Relaxed);
    let grid = build_quick_bar_grid_with_refs(qb, &ref_overrides);

    let _wp = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
    let _wb = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));

    ui.window("##sam_quick_item_bar")
        .position(r.pos(), Condition::Always)
        .size(r.size(), Condition::Always)
        .flags(bar_window_flags())
        .build(|| {
            if ui.is_window_hovered() {
                out.any_hud_hovered = true;
            }
            let dl = ui.get_window_draw_list();

            dl.add_rect(r.pos(), [r.right(), r.bottom()], [0.04, 0.05, 0.07, 0.52])
                .rounding(8.0 * s)
                .filled(true)
                .build();
            dl.add_rect(r.pos(), [r.right(), r.bottom()], [0.42, 0.36, 0.24, 0.45])
                .rounding(8.0 * s)
                .thickness(1.0)
                .build();

            for row_idx in 0..HudLayout::ITEM_ROWS {
                for col_idx in 0..HudLayout::ITEM_COLS {
                    let g_idx = row_idx * HudLayout::ITEM_COLS + col_idx;
                    let sx = r.x + pad + (col_idx as f32) * (slot_sz + gap);
                    let sy = r.y + pad + (row_idx as f32) * (slot_sz + gap);
                    let p0 = [sx, sy];
                    let p1 = [sx + slot_sz, sy + slot_sz];

                    let Some(item) = grid[g_idx] else {
                        draw_sprite(&dl, tex_id, atlas, HudSprite::SlotEmpty, p0, p1, [0.80, 0.80, 0.84, 0.44]);
                        if drag_active && row_idx == 0 {
                            dl.add_rect(p0, p1, [1.0, 0.86, 0.34, 0.90])
                                .rounding(4.0)
                                .thickness(1.8)
                                .build();
                        }
                        continue;
                    };

                    let hotkey = snap.hotkey_label_for_item_kind(item.kind);

                    ui.set_cursor_screen_pos(p0);
                    let btn_id = format!("##ffxiv_qb_{g_idx}");
                    if ui.invisible_button(&btn_id, [slot_sz, slot_sz]) {
                        out.clicks.push((
                            ActionSource::MmoHotbar,
                            HotbarClick::NativeQuickItemSlot(item.slot_index),
                        ));
                    }
                    let is_hovered = ui.is_item_hovered();
                    if is_hovered {
                        out.any_hud_hovered = true;
                        out.hovered_target = Some(HoverTarget::QuickItem {
                            slot: item,
                            hotkey,
                            anchor: [sx + slot_sz * 0.5, sy],
                        });
                    }

                    let inset = (slot_sz * 0.06).round().max(2.0);
                    let ip0 = [p0[0] + inset, p0[1] + inset];
                    let ip1 = [p1[0] - inset, p1[1] - inset];

                    let tint = if item.usable && item.quantity > 0 {
                        [1.0, 1.0, 1.0, 1.0]
                    } else {
                        [0.36, 0.36, 0.40, 0.88]
                    };
                    if let Some(sp) = HudSprite::for_quick_item(item.kind) {
                        draw_sprite(&dl, tex_id, atlas, sp, ip0, ip1, tint);
                    }
                    draw_sprite(&dl, tex_id, atlas, HudSprite::SlotFrame, p0, p1, [1.0, 1.0, 1.0, 0.96]);

                    if item.is_selected {
                        dl.add_rect(p0, p1, [0.95, 0.80, 0.35, 0.82])
                            .rounding(4.0)
                            .thickness(1.5)
                            .build();
                    }
                    if is_hovered {
                        dl.add_rect(p0, p1, [1.0, 0.96, 0.78, 0.75])
                            .rounding(4.0)
                            .thickness(1.5)
                            .build();
                    }
                    if drag_active && row_idx == 0 {
                        dl.add_rect(p0, p1, [1.0, 0.86, 0.34, 0.92])
                            .rounding(4.0)
                            .thickness(1.8)
                            .build();
                    }

                    // Top-left hotkey label (`-` / `=`)
                    if let Some(hk) = hotkey {
                        draw_shadowed_text(
                            &dl,
                            [p0[0] + 4.0 * s, p0[1] + 2.0 * s],
                            [0.95, 0.95, 0.98, 0.95],
                            hk,
                        );
                    }

                    // Bottom-right live remaining quantity badge
                    let qty_txt = format!("{}", item.quantity);
                    let [tw, th] = ui.calc_text_size(&qty_txt);
                    let qty_col = if item.quantity > 0 {
                        [1.0, 0.96, 0.84, 1.0]
                    } else {
                        [1.0, 0.35, 0.35, 0.95]
                    };
                    draw_shadowed_text(
                        &dl,
                        [p1[0] - tw - 5.0 * s, p1[1] - th - 2.0 * s],
                        qty_col,
                        &qty_txt,
                    );
                }
            }
        });
}

fn render_status_pill(
    ui: &Ui,
    layout: &HudLayout,
    mode: ControlMode,
    show_debug: bool,
    out: &mut HotbarFrameOutput,
) {
    let r = layout.status_pill;
    let _wp = ui.push_style_var(imgui::StyleVar::WindowPadding([6.0, 3.0]));
    let _wb = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));
    let _bg = ui.push_style_color(imgui::StyleColor::WindowBg, [0.05, 0.06, 0.09, 0.62]);

    ui.window("##sam_status_pill")
        .position(r.pos(), Condition::Always)
        .size(r.size(), Condition::Always)
        .flags(
            WindowFlags::NO_TITLE_BAR
                | WindowFlags::NO_RESIZE
                | WindowFlags::NO_MOVE
                | WindowFlags::NO_SCROLLBAR
                | WindowFlags::NO_COLLAPSE
                | WindowFlags::NO_SAVED_SETTINGS
                | WindowFlags::NO_FOCUS_ON_APPEARING,
        )
        .build(|| {
            if ui.is_window_hovered() {
                out.any_hud_hovered = true;
            }
            let mode_txt = match mode {
                ControlMode::Souls => "魂系 [F9]",
                ControlMode::Mmo => "MMO [F9]",
            };
            let mode_col = match mode {
                ControlMode::Souls => [0.22, 0.28, 0.38, 0.90],
                ControlMode::Mmo => [0.58, 0.40, 0.14, 0.95],
            };
            {
                let _c = ui.push_style_color(imgui::StyleColor::Button, mode_col);
                if ui.small_button(mode_txt) {
                    out.toggle_mode_clicked = true;
                }
            }
            ui.same_line();
            let dbg_txt = if show_debug { "收起遥测" } else { "遥测" };
            if ui.small_button(dbg_txt) {
                out.toggle_debug_clicked = true;
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn radial_sweep_triangles_stay_within_square_bounds_for_all_fractions() {
        let center = [100.0, 200.0];
        let half = 25.0;
        assert!(radial_sweep_triangles(center, half, 0.0).is_empty());

        for frac in [0.05, 0.25, 0.5, 0.75, 0.99, 1.0] {
            let tris = radial_sweep_triangles(center, half, frac);
            assert!(!tris.is_empty(), "expected triangles for frac={frac}");
            for (a, b, c) in tris {
                for pt in [a, b, c] {
                    assert!(
                        pt[0] >= center[0] - half - 1e-3 && pt[0] <= center[0] + half + 1e-3,
                        "x out of square for frac={frac}: {pt:?}"
                    );
                    assert!(
                        pt[1] >= center[1] - half - 1e-3 && pt[1] <= center[1] + half + 1e-3,
                        "y out of square for frac={frac}: {pt:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn quick_bar_grid_places_flasks_on_bottom_row_and_goods_on_top_row() {
        let mut qb = QuickBarSnapshot::default();
        qb.valid = true;
        qb.slots[0] = QuickItemSlot {
            slot_index: 0,
            kind: QuickItemKind::CrimsonFlask,
            quantity: 8,
            usable: true,
            ..Default::default()
        };
        qb.slots[1] = QuickItemSlot {
            slot_index: 1,
            kind: QuickItemKind::CeruleanFlask,
            quantity: 3,
            usable: true,
            ..Default::default()
        };
        qb.slots[2] = QuickItemSlot {
            slot_index: 2,
            kind: QuickItemKind::WondrousPhysick,
            quantity: 1,
            usable: true,
            ..Default::default()
        };
        qb.slots[4] = QuickItemSlot {
            slot_index: 4,
            kind: QuickItemKind::OtherGoods,
            quantity: 5,
            usable: true,
            ..Default::default()
        };
        qb.crimson_slot = Some(0);
        qb.cerulean_slot = Some(1);
        qb.physick_slot = Some(2);

        let grid = build_quick_bar_grid(&qb);
        assert_eq!(grid[0].map(|s| s.slot_index), Some(4));
        assert!(grid[1].is_none());
        assert_eq!(grid[3].map(|s| s.kind), Some(QuickItemKind::CrimsonFlask));
        assert_eq!(grid[4].map(|s| s.kind), Some(QuickItemKind::CeruleanFlask));
        assert_eq!(grid[5].map(|s| s.kind), Some(QuickItemKind::WondrousPhysick));
    }

    #[test]
    fn combo_ants_frame_index_wraps_smoothly_beyond_21_seconds_without_u8_saturation() {
        // Old `((time_secs * 12.0) as u8) % 8` saturated to `255 % 8 == 7` forever after 21.25s!
        let mut seen = [false; 8];
        for step in 0..16 {
            let t = 3600.0 + (step as f32) * (1.0 / 14.0);
            let f = combo_ants_frame_index(t);
            assert!(f < 8);
            seen[f as usize] = true;
        }
        assert!(
            seen.iter().all(|&v| v),
            "combo ants must visit all 8 frames even 1 hour into gameplay, got {seen:?}"
        );
    }
}
