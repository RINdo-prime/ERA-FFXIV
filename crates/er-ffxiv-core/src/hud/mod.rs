//! Shared FFXIV-style HUD framework (`er-ffxiv-core`):
//! responsive layout, top-center target bar, 2×12 dual-mode skill & quick-item hotbars,
//! and dark translucent CN EXD tooltip consuming job-agnostic `JobHudSnapshot` / `HotbarSlotView`.

use imgui::{DrawListMut, TextureId};

use crate::ffxiv_assets::SpriteUv;
use crate::native_items::{QuickBarSnapshot, QuickItemKind};

pub mod cast_bar;
pub mod chat_log;
pub mod compass;
pub mod desktop_panels;
pub mod flying_text;
pub mod hotbar;
pub mod layout;
pub mod limit_break_bar;
pub mod party_list;
pub mod player_param_bar;
pub mod self_buff_bar;
pub mod target_bar;
pub mod tooltip;

/// Single quad produced by 3-slice or 9-slice UI scaling (pure math, testable offline).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SlicedQuad {
    pub p_min: [f32; 2],
    pub p_max: [f32; 2],
    pub uv_min: [f32; 2],
    pub uv_max: [f32; 2],
}

/// Compute horizontal 3-slice quads preserving unstretched left/right endcaps (`cap_px_left`,
/// `cap_px_right` in destination screen pixels, mapped proportionally from the sprite's width).
pub fn compute_three_slice_h(
    p_min: [f32; 2],
    p_max: [f32; 2],
    uv: SpriteUv,
    cap_px_left: f32,
    cap_px_right: f32,
) -> [SlicedQuad; 3] {
    let w = (p_max[0] - p_min[0]).max(0.0);
    let cap_sum = (cap_px_left + cap_px_right).max(1e-4);
    let shrink = if cap_sum > w { w / cap_sum } else { 1.0 };
    let dl = (cap_px_left * shrink).max(0.0);
    let dr = (cap_px_right * shrink).max(0.0);

    let src_w = (uv.width.max(1)) as f32;
    let src_h = (uv.height.max(1)) as f32;
    let h = (p_max[1] - p_min[1]).max(1.0);
    let scale = (h / src_h).max(1e-3);
    let ul_frac = ((dl / scale) / src_w).clamp(0.0, 0.48);
    let ur_frac = ((dr / scale) / src_w).clamp(0.0, 0.48);

    let u0 = uv.uv0[0];
    let u3 = uv.uv1[0];
    let u_span = u3 - u0;
    let u1 = u0 + u_span * ul_frac;
    let u2 = u3 - u_span * ur_frac;
    let v0 = uv.uv0[1];
    let v1 = uv.uv1[1];

    let x0 = p_min[0];
    let x1 = p_min[0] + dl;
    let x2 = (p_max[0] - dr).max(x1);
    let x3 = p_max[0];
    let y0 = p_min[1];
    let y1 = p_max[1];

    [
        SlicedQuad { p_min: [x0, y0], p_max: [x1, y1], uv_min: [u0, v0], uv_max: [u1, v1] },
        SlicedQuad { p_min: [x1, y0], p_max: [x2, y1], uv_min: [u1, v0], uv_max: [u2, v1] },
        SlicedQuad { p_min: [x2, y0], p_max: [x3, y1], uv_min: [u2, v0], uv_max: [u3, v1] },
    ]
}

/// Compute 9-slice quads preserving sharp corners & borders across arbitrary aspect ratios.
/// Border sizes `(left_src, right_src, top_src, bottom_src)` are in source sprite pixels, scaled
/// cleanly to destination pixels via `dst_scale`.
pub fn compute_nine_slice(
    p_min: [f32; 2],
    p_max: [f32; 2],
    uv: SpriteUv,
    left_src: f32,
    right_src: f32,
    top_src: f32,
    bottom_src: f32,
    dst_scale: f32,
) -> [SlicedQuad; 9] {
    let w = (p_max[0] - p_min[0]).max(0.0);
    let h = (p_max[1] - p_min[1]).max(0.0);
    let sc = dst_scale.clamp(0.25, 4.0);

    let mut dl = (left_src * sc).max(0.0);
    let mut dr = (right_src * sc).max(0.0);
    if dl + dr > w && (dl + dr) > 1e-4 {
        let f = w / (dl + dr);
        dl *= f;
        dr *= f;
    }
    let mut dt = (top_src * sc).max(0.0);
    let mut db = (bottom_src * sc).max(0.0);
    if dt + db > h && (dt + db) > 1e-4 {
        let f = h / (dt + db);
        dt *= f;
        db *= f;
    }

    let src_w = (uv.width.max(1)) as f32;
    let src_h = (uv.height.max(1)) as f32;
    let ul = (left_src / src_w).clamp(0.0, 0.48);
    let ur = (right_src / src_w).clamp(0.0, 0.48);
    let vt = (top_src / src_h).clamp(0.0, 0.48);
    let vb = (bottom_src / src_h).clamp(0.0, 0.48);

    let xs = [p_min[0], p_min[0] + dl, (p_max[0] - dr).max(p_min[0] + dl), p_max[0]];
    let ys = [p_min[1], p_min[1] + dt, (p_max[1] - db).max(p_min[1] + dt), p_max[1]];
    let u_span = uv.uv1[0] - uv.uv0[0];
    let v_span = uv.uv1[1] - uv.uv0[1];
    let us = [
        uv.uv0[0],
        uv.uv0[0] + u_span * ul,
        uv.uv1[0] - u_span * ur,
        uv.uv1[0],
    ];
    let vs = [
        uv.uv0[1],
        uv.uv0[1] + v_span * vt,
        uv.uv1[1] - v_span * vb,
        uv.uv1[1],
    ];

    std::array::from_fn(|idx| {
        let row = idx / 3;
        let col = idx % 3;
        SlicedQuad {
            p_min: [xs[col], ys[row]],
            p_max: [xs[col + 1], ys[row + 1]],
            uv_min: [us[col], vs[row]],
            uv_max: [us[col + 1], vs[row + 1]],
        }
    })
}

/// Render a horizontal 3-slice sprite with crisp, unstretched endcaps.
pub fn draw_three_slice_h(
    dl: &DrawListMut<'_>,
    tex_id: TextureId,
    uv: SpriteUv,
    p_min: [f32; 2],
    p_max: [f32; 2],
    cap_px_left: f32,
    cap_px_right: f32,
    tint: [f32; 4],
) {
    for q in compute_three_slice_h(p_min, p_max, uv, cap_px_left, cap_px_right) {
        if q.p_max[0] - q.p_min[0] > 0.25 && q.p_max[1] - q.p_min[1] > 0.25 {
            dl.add_image(tex_id, q.p_min, q.p_max)
                .uv_min(q.uv_min)
                .uv_max(q.uv_max)
                .col(tint)
                .build();
        }
    }
}

/// Render a 9-slice sprite with crisp corners & edges.
pub fn draw_nine_slice(
    dl: &DrawListMut<'_>,
    tex_id: TextureId,
    uv: SpriteUv,
    p_min: [f32; 2],
    p_max: [f32; 2],
    left_src: f32,
    right_src: f32,
    top_src: f32,
    bottom_src: f32,
    dst_scale: f32,
    tint: [f32; 4],
) {
    for q in compute_nine_slice(p_min, p_max, uv, left_src, right_src, top_src, bottom_src, dst_scale) {
        if q.p_max[0] - q.p_min[0] > 0.25 && q.p_max[1] - q.p_min[1] > 0.25 {
            dl.add_image(tex_id, q.p_min, q.p_max)
                .uv_min(q.uv_min)
                .uv_max(q.uv_max)
                .col(tint)
                .build();
        }
    }
}

/// Draw crisp shadowed text via the foreground/window draw list so numbers stay legible over bright scenes.
pub fn draw_shadowed_text(dl: &DrawListMut<'_>, pos: [f32; 2], color: [f32; 4], text: &str) {
    let shadow = [0.0, 0.0, 0.0, (color[3] * 0.92).min(1.0)];
    dl.add_text([pos[0] + 1.0, pos[1] + 1.0], shadow, text);
    dl.add_text([pos[0] - 0.5, pos[1] + 1.0], shadow, text);
    dl.add_text(pos, color, text);
}

/// Draw authentic FFXIV outlined/glowing HUD text (e.g. `TargetInfoMainTarget` & `TargetInfoCastBar`),
/// using an 8-direction soft halo with configurable pixel radius for 1x..2x scaled text.
pub fn draw_glow_text(
    dl: &DrawListMut<'_>,
    pos: [f32; 2],
    fg_col: [f32; 4],
    glow_col: [f32; 4],
    radius_px: f32,
    text: &str,
) {
    let r = radius_px.clamp(1.0, 2.5);
    let offsets = [
        [-r, 0.0],
        [r, 0.0],
        [0.0, -r],
        [0.0, r],
        [-r * 0.75, -r * 0.75],
        [r * 0.75, -r * 0.75],
        [-r * 0.75, r * 0.75],
        [r * 0.75, r * 0.75],
    ];
    for [ox, oy] in offsets {
        dl.add_text([pos[0] + ox, pos[1] + oy], glow_col, text);
    }
    dl.add_text(pos, fg_col, text);
}

/// Generic click emitted by shared 3×12 skill hotbar / right-side quick-item bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotbarClick {
    SkillSlot { slot_key: u32, action_id: u32 },
    NativeQuickItemSlot(usize),
    NativeQuickItemKind(QuickItemKind),
}

/// Job-agnostic view model for a single slot on the 3×12 FFXIV hotbar.
#[derive(Debug, Clone)]
pub struct HotbarSlotView {
    /// Opaque job-defined key echoed back in `HotbarClick::SkillSlot`.
    pub slot_key: u32,
    pub effective_action_id: u32,
    pub effective_name_cn: &'static str,
    pub hotkey: String,
    pub is_gcd: bool,
    pub usable: bool,
    pub combo_highlighted: bool,
    pub proc_highlighted: bool,
    pub queued: bool,
    pub cooldown_remaining: f32,
    pub cooldown_total: f32,
    pub charges: u8,
    pub max_charges: u8,
    /// Optional bottom-left resource cost badge (e.g. Kenki `25`, MP `400`). `0` hides badge.
    pub resource_cost: u32,
    /// True when the player lacks the required resource for this skill.
    pub resource_short: bool,
    /// Optional custom status line for tooltip when `resource_short` is true.
    pub resource_short_status: Option<String>,
    /// True when this skill slot is currently locked by Rune Level progression (`W07c` Gate b).
    pub locked: bool,
    /// Optional top-of-tooltip unlock requirement banner (e.g. `"[需角色等级 RL 76 解锁]"`).
    pub unlock_requirement_text: Option<String>,
    /// Optional compact badge drawn on a locked hotbar slot (e.g. `"RL76"`).
    pub lock_badge_text: Option<String>,
}

/// Job-agnostic HUD snapshot consumed by shared 3×12 `hotbar` and `tooltip` renderers.
#[derive(Debug, Clone)]
pub struct JobHudSnapshot {
    pub row_extra: [Option<HotbarSlotView>; 12],
    pub row_top: [Option<HotbarSlotView>; 12],
    pub row_bottom: [Option<HotbarSlotView>; 12],
    pub quick_items: QuickBarSnapshot,
    pub gcd_remaining: f32,
    pub gcd_total: f32,
    pub item_hotkey_crimson: Option<&'static str>,
    pub item_hotkey_cerulean: Option<&'static str>,
    pub item_hotkey_physick: Option<&'static str>,
}

impl Default for JobHudSnapshot {
    fn default() -> Self {
        Self {
            row_extra: std::array::from_fn(|_| None),
            row_top: std::array::from_fn(|_| None),
            row_bottom: std::array::from_fn(|_| None),
            quick_items: QuickBarSnapshot::default(),
            gcd_remaining: 0.0,
            gcd_total: 2.5,
            item_hotkey_crimson: Some("-"),
            item_hotkey_cerulean: Some("="),
            item_hotkey_physick: None,
        }
    }
}

impl JobHudSnapshot {
    pub fn hotkey_label_for_item_kind(&self, kind: QuickItemKind) -> Option<&'static str> {
        match kind {
            QuickItemKind::CrimsonFlask => self.item_hotkey_crimson,
            QuickItemKind::CeruleanFlask => self.item_hotkey_cerulean,
            QuickItemKind::WondrousPhysick => self.item_hotkey_physick,
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_slice_and_nine_slice_preserve_bounds_and_uv_monotonicity() {
        let uv = SpriteUv {
            uv0: [0.1, 0.2],
            uv1: [0.9, 0.6],
            width: 320,
            height: 40,
        };
        let quads3 = compute_three_slice_h([100.0, 50.0], [420.0, 74.0], uv, 12.0, 12.0);
        assert_eq!(quads3[0].p_min, [100.0, 50.0]);
        assert_eq!(quads3[2].p_max, [420.0, 74.0]);
        assert!((quads3[0].p_max[0] - quads3[1].p_min[0]).abs() < 1e-4);
        assert!((quads3[1].p_max[0] - quads3[2].p_min[0]).abs() < 1e-4);
        assert!(quads3[0].uv_min[0] < quads3[0].uv_max[0]);
        assert!(quads3[0].uv_max[0] < quads3[2].uv_min[0]);
        assert!(quads3[2].uv_min[0] < quads3[2].uv_max[0]);

        // Clamped narrow width (< cap_left + cap_right) must not invert or overflow
        let narrow = compute_three_slice_h([10.0, 10.0], [18.0, 30.0], uv, 12.0, 12.0);
        assert!(narrow[0].p_max[0] <= 18.01);
        assert!(narrow[1].p_min[0] <= narrow[1].p_max[0] + 1e-4);
        assert_eq!(narrow[2].p_max[0], 18.0);

        // 9-slice on 24x24 TargetInfo HP border sprite
        let hp_uv = SpriteUv {
            uv0: [0.2, 0.3],
            uv1: [0.25, 0.35],
            width: 24,
            height: 24,
        };
        let quads9 = compute_nine_slice([50.0, 20.0], [450.0, 34.0], hp_uv, 4.0, 4.0, 4.0, 4.0, 1.0);
        assert_eq!(quads9[0].p_min, [50.0, 20.0]);
        assert_eq!(quads9[8].p_max, [450.0, 34.0]);
        for q in quads9 {
            assert!(q.p_min[0] <= q.p_max[0] + 1e-4);
            assert!(q.p_min[1] <= q.p_max[1] + 1e-4);
            assert!(q.uv_min[0] <= q.uv_max[0] + 1e-6);
            assert!(q.uv_min[1] <= q.uv_max[1] + 1e-6);
        }
    }
}
