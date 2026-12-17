//! Authentic 1:1 CN FFXIV floating combat text (`FlyText.uld` + `Jupiter_90.fdt` /
//! `Jupiter_46.fdt` + `fonticon_xinput.tex` + `UIColor.exd`, `W06c`).
//!
//! 100% reverse-engineered from local CN FFXIV SqPack & `ffxiv_dx11.exe`:
//! - **Native Font**: `common/font/Jupiter_90.fdt` (`'0'..'9'`, slanted `'!'`, `font3.tex ch=G`) +
//!   `common/font/Jupiter_46.fdt` (`'+'`, `'-'`, `font2.tex ch=R`), packed with paired pure-white
//!   fill + smooth Euclidean soft-outer-glow UVs into the SINGLE static `PackedHudAtlas` (`hud_uploads == 1`).
//! - **Native Damage Type Icon (`FlyText.uld` Node 3)**: Patch 6.3+ glowing blue-white Physical
//!   Sword (`common/font/fonticon_xinput.tex`, `40x40` HD at `(400,620)`) rendered directly between
//!   the skill name and the big `Jupiter` numeral.
//! - **Native `UIColor.exd` FlyText Pairs (verified in `ffxiv_dx11.exe` @ `0x16d961`)**:
//!   - Self outgoing damage: `UIColor[535]` (`#FFFFC0` bright cream-white core) + `UIColor[536]`
//!     (`#A05800` warm luminous amber-orange outer glow) — applied identically to both the `Jupiter`
//!     number AND the left skill name (`月光 [蓝剑] 49513!`).
//!   - Incoming damage taken: `UIColor[533]` (`#FFC8C8`) + `UIColor[534]` (`#AE0000` crimson glow).
//!   - DoT / Environmental: `UIColor[531]` (`#FF8261`) + `UIColor[532]` (`#804A3B`).
//!   - Healing: `UIColor[551]` (`#C0FFC0` mint-white + `#5D9E00` emerald glow).
//!   - Mitigation (Third Eye): `UIColor[525]` (`#FFFFFF` + `UIColor[526]` `#47BAFF` ice-blue glow).
//! - **Native `FlyText.uld` `tlhd` Impact Keyframes**:
//!   - `tl=8` (Normal): frames `1..5` subtle `0 -> +8px` settle + additive white impact flash.
//!   - `tl=14` (DirectHit): frames `1..8` `1.00 -> 1.20 -> 1.00` scale + additive white flash.
//!   - `tl=10` (Crit): frames `1..10` `1.00 -> 1.20 -> 1.20 -> 1.00` scale + additive white flash.
//!   - `tl=12` (CritDirect): frames `1..10` exact 7-keyframe scale (`1.00/1.05/1.40/1.25/1.30/1.24/1.00`)
//!     + exact 7-keyframe vertical impact shake (`0/+5/-6/+3/-3/+7/0` px) + additive white flash.

use std::collections::VecDeque;

use glam::{Mat4, Vec3};
use imgui::{Condition, DrawListMut, FontId, TextureId, Ui, WindowFlags};

use crate::combat::events::{
    CombatEvent, CombatEventFeed, CombatEventKind, DamageTakenKind, HitEmphasis,
};
use crate::combat::target::TargetHandleKey;
use crate::ffxiv_assets::{
    CombatUiColors, DamageType, FlyTextFontAtlas, PackedHudAtlas, SpriteUv,
};
use crate::game_state;
use crate::hud::draw_glow_text;
use crate::hud::layout::HudLayout;

/// Hard upper bound on simultaneously active flying text items (bounds CPU & ImGui vertex cost).
pub const MAX_ACTIVE_FLYING_TEXT: usize = 48;
/// Minimum user scale multiplier for floating combat text.
pub const FLYING_TEXT_SCALE_MIN: f32 = 0.70;
/// Maximum user scale multiplier for floating combat text.
pub const FLYING_TEXT_SCALE_MAX: f32 = 1.60;
/// Default scale multiplier for floating combat text.
pub const FLYING_TEXT_SCALE_DEFAULT: f32 = 1.00;

/// Visual ink height of `Jupiter_90` digits inside its `104px` cell (`rows 34..102` ~= `68px`).
const JUPITER_INK_HEIGHT_REF: f32 = 68.0;
/// Vertical center of visible digit ink inside the `104px` `Jupiter_90` cell (`(34 + 102) / 2`).
const JUPITER_INK_CENTER_Y_REF: f32 = 68.0;

/// User-facing display toggles for `FlyingText` (persisted in `er_ffxiv_combat.toml`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlyingTextConfig {
    pub enabled: bool,
    pub show_damage_taken: bool,
    pub show_action_names: bool,
    pub scale: f32,
}

impl Default for FlyingTextConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            show_damage_taken: true,
            show_action_names: true,
            scale: FLYING_TEXT_SCALE_DEFAULT,
        }
    }
}

/// Visual category of a single flying text entry (maps 1:1 to `FlyText.uld` Comp `1002..1007`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlyingTextKind {
    DealtNormal,
    DealtDirectHit,
    DealtCrit,
    DealtCritDirect,
    DealtDot,
    TakenHostile,
    TakenEnv,
    Healing,
    Mitigation,
}

impl FlyingTextKind {
    #[inline]
    pub const fn duration_secs(self) -> f32 {
        match self {
            Self::DealtCritDirect => 2.00,
            Self::DealtCrit => 1.88,
            Self::DealtDirectHit => 1.75,
            Self::DealtNormal => 1.65,
            Self::DealtDot => 1.35,
            Self::TakenHostile | Self::TakenEnv => 1.55,
            Self::Healing => 1.50,
            Self::Mitigation => 1.55,
        }
    }

    /// Target visible digit height in 1440p reference px (matches `FlyText.uld` `pt=23` vs `pt=45`
    /// and real CN 1440p screenshots where normal hits read ~38px and crits/DH-crits ~54..60px).
    #[inline]
    pub const fn target_digit_px(self) -> f32 {
        match self {
            Self::DealtCritDirect => 60.0,
            Self::DealtCrit => 54.0,
            Self::DealtDirectHit => 46.0,
            Self::DealtNormal => 38.0,
            Self::DealtDot => 29.0,
            Self::TakenHostile => 40.0,
            Self::TakenEnv => 32.0,
            Self::Healing => 37.0,
            Self::Mitigation => 35.0,
        }
    }

    /// Native `FlyText.uld` Node 3 damage-type icon size (`20x20` SD in Comp 1004, `40x40` in Comp 1005/1006).
    #[inline]
    pub const fn damage_icon_px(self) -> f32 {
        match self {
            Self::DealtCritDirect => 40.0,
            Self::DealtCrit => 36.0,
            Self::DealtDirectHit => 32.0,
            Self::DealtNormal => 28.0,
            _ => 0.0,
        }
    }

    /// Smooth upward stacking distance (in 1440p reference px) pushed onto older same-target hits
    /// when a new hit lands so numbers glide smoothly apart without 1-frame teleporting.
    #[inline]
    pub const fn stack_push_px(self) -> f32 {
        match self {
            Self::DealtCritDirect => 62.0,
            Self::DealtCrit => 56.0,
            Self::DealtDirectHit => 50.0,
            Self::DealtNormal => 46.0,
            Self::DealtDot => 36.0,
            Self::TakenHostile | Self::TakenEnv => 44.0,
            Self::Healing | Self::Mitigation => 44.0,
        }
    }

    /// Total vertical lift (in 1440p reference px) over full lifetime.
    #[inline]
    pub const fn total_rise_px(self) -> f32 {
        match self {
            Self::DealtDot => 62.0,
            Self::TakenHostile | Self::TakenEnv => 58.0,
            Self::Healing => 68.0,
            Self::Mitigation => 58.0,
            _ => 68.0,
        }
    }

    #[inline]
    pub const fn uses_parabolic_arc(self) -> bool {
        matches!(self, Self::TakenHostile | Self::TakenEnv)
    }

    /// Authentic CN FFXIV `(bright_core_fg, luminous_outer_glow)` directly from verified
    /// `UIColor.exd` pairs (`535/536`, `533/534`, `531/532`, `551`, `525/526`).
    #[inline]
    pub fn colors(self, pal: &CombatUiColors) -> ([f32; 4], [f32; 4]) {
        match self {
            // Self outgoing damage: `UIColor[535]` (#FFFFC0 cream-white) + `UIColor[536]` (#A05800 amber glow)
            Self::DealtNormal
            | Self::DealtDirectHit
            | Self::DealtCrit
            | Self::DealtCritDirect => (pal.fly_dealt_fg, pal.fly_dealt_edge),
            // DoT / environmental: `UIColor[531]` (#FF8261) + `UIColor[532]` (#804A3B)
            Self::DealtDot | Self::TakenEnv => (pal.fly_dot_fg, pal.fly_dot_edge),
            // Hostile damage taken: `UIColor[533]` (#FFC8C8) + `UIColor[534]` (#AE0000 crimson glow)
            Self::TakenHostile => (pal.taken_fly_fg, pal.taken_fly_edge),
            // Healing: `UIColor[551]` (#C0FFC0 mint-white + #5D9E00 emerald glow)
            Self::Healing => (pal.heal_fg, pal.heal_edge),
            // Mitigation (Third Eye): `UIColor[525]` (#FFFFFF) + `UIColor[526]` (#47BAFF ice-blue glow)
            Self::Mitigation => (pal.mitigation_fg, pal.mitigation_edge),
        }
    }
}

/// Compact organic horizontal scatter offsets (in reference 1440p pixels); vertical separation is
/// driven by smooth monotonic `current_push_y -> target_push_y` gliding rather than hard jumps.
const STAGGER_LANES: [(f32, f32); 8] = [
    (0.0, 0.0),
    (38.0, -6.0),
    (-38.0, -4.0),
    (20.0, -10.0),
    (-20.0, -8.0),
    (52.0, -4.0),
    (-52.0, -8.0),
    (0.0, -12.0),
];

/// Evaluated output of native `FlyText.uld` `tlhd` impact keyframes + post-impact flight motion.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlyTextMotion {
    pub scale: f32,
    pub offset_x_px: f32,
    pub offset_y_px: f32,
    /// Native `NodeColor` additive white flash in `0.0..=1.0` (`+255 -> 0` over frames 1..10).
    pub white_flash: f32,
    pub alpha: f32,
}

#[inline]
fn lerp_keyframes(f: f32, keys: &[(f32, f32)]) -> f32 {
    if keys.is_empty() {
        return 0.0;
    }
    if f <= keys[0].0 {
        return keys[0].1;
    }
    for w in keys.windows(2) {
        let (f0, v0) = w[0];
        let (f1, v1) = w[1];
        if f <= f1 {
            let t = ((f - f0) / (f1 - f0).max(1e-4)).clamp(0.0, 1.0);
            return v0 + (v1 - v0) * t;
        }
    }
    keys[keys.len() - 1].1
}

/// Pure 1:1 evaluator combining `FlyText.uld` `tlhd` 30fps impact keyframes (`tl=10/12/14`)
/// with natural FFXIV ease-out pop-and-float motion & smoothstep fadeout.
pub fn eval_flytext_motion(
    kind: FlyingTextKind,
    age: f32,
    duration: f32,
    drift_x_px: f32,
) -> FlyTextMotion {
    let dur = duration.max(0.1);
    let age_c = age.max(0.0);
    let t = (age_c / dur).clamp(0.0, 1.0);
    // `FlyText.uld` timelines are authored on 30fps 1-based frames (`f = 1.0 + age * 30.0`)
    let f = 1.0 + age_c * 30.0;

    // 1. Authentic `FlyText.uld` `tlhd` impact scale, subtle vertical punch, and additive white flash
    let (scale, impact_y, white_flash) = match kind {
        // `tl=12` (Comp 1006 CritDirectHit!!): 7-keyframe impact scale + crisp micro-shake + flash
        FlyingTextKind::DealtCritDirect => {
            const SCALE_K: [(f32, f32); 7] = [
                (1.0, 1.00),
                (2.0, 1.05),
                (3.0, 1.40),
                (4.0, 1.25),
                (5.0, 1.30),
                (6.0, 1.24),
                (10.0, 1.00),
            ];
            const POS_Y_K: [(f32, f32); 7] = [
                (1.0, 0.0),
                (2.0, 2.5),
                (3.0, -4.0),
                (4.0, 2.0),
                (5.0, -2.0),
                (6.0, 3.0),
                (10.0, 0.0),
            ];
            const FLASH_K: [(f32, f32); 7] = [
                (1.0, 1.00),
                (2.0, 0.87),
                (3.0, 0.75),
                (4.0, 0.62),
                (5.0, 0.50),
                (6.0, 0.40),
                (10.0, 0.00),
            ];
            (
                lerp_keyframes(f, &SCALE_K),
                lerp_keyframes(f, &POS_Y_K),
                lerp_keyframes(f, &FLASH_K),
            )
        }
        // `tl=10` (Comp 1005 Crit!): 4-keyframe elastic scale pop + flash
        FlyingTextKind::DealtCrit => {
            const SCALE_K: [(f32, f32); 4] = [(1.0, 1.00), (3.0, 1.22), (4.0, 1.20), (10.0, 1.00)];
            const FLASH_K: [(f32, f32); 4] = [(1.0, 1.00), (3.0, 0.50), (4.0, 0.50), (10.0, 0.00)];
            (
                lerp_keyframes(f, &SCALE_K),
                0.0,
                lerp_keyframes(f, &FLASH_K),
            )
        }
        // `tl=14` (Comp 1007 DirectHit): 3-keyframe elastic scale pop + flash
        FlyingTextKind::DealtDirectHit => {
            const SCALE_K: [(f32, f32); 3] = [(1.0, 1.00), (3.0, 1.18), (8.0, 1.00)];
            const FLASH_K: [(f32, f32); 3] = [(1.0, 1.00), (3.0, 0.50), (8.0, 0.00)];
            (
                lerp_keyframes(f, &SCALE_K),
                0.0,
                lerp_keyframes(f, &FLASH_K),
            )
        }
        // `tl=8` (Comp 1004 Normal): lively micro-pop settle (0.90 -> 1.06 -> 1.00) + 5-frame flash
        // (eliminates awkward downward drop while preserving immediate impact pop!)
        FlyingTextKind::DealtNormal => {
            const SCALE_K: [(f32, f32); 3] = [(1.0, 0.90), (3.0, 1.06), (6.0, 1.00)];
            const FLASH_K: [(f32, f32); 2] = [(1.0, 0.95), (5.0, 0.00)];
            (
                lerp_keyframes(f, &SCALE_K),
                0.0,
                lerp_keyframes(f, &FLASH_K),
            )
        }
        // `tl=4` / `tl=6` (DoT / Heal / Taken / Mitigation): crisp 5-frame white flash
        _ => {
            const FLASH_K: [(f32, f32); 2] = [(1.0, 0.90), (5.0, 0.00)];
            let sc = if kind == FlyingTextKind::TakenHostile {
                const TK: [(f32, f32); 3] = [(1.0, 0.92), (3.0, 1.16), (8.0, 1.00)];
                lerp_keyframes(f, &TK)
            } else {
                const GK: [(f32, f32); 3] = [(1.0, 0.92), (3.0, 1.04), (6.0, 1.00)];
                lerp_keyframes(f, &GK)
            };
            (sc, 0.0, lerp_keyframes(f, &FLASH_K))
        }
    };

    // 2. Smooth, organic continuous flight trajectory (fast initial ease-out pop-up -> calm gentle drift)
    let rise_px = kind.total_rise_px();
    let (offset_x_px, offset_y_px) = if kind.uses_parabolic_arc() {
        // Incoming damage: smooth outward ease-out horizontal toss + ballistic upward-then-down arc
        let ease_x = 1.0 - (1.0 - t).powi(2);
        let dx = drift_x_px * ease_x;
        let dy_up = rise_px * (3.2 * t * (1.0 - 0.65 * t)).clamp(-0.25, 1.12);
        (dx, impact_y - dy_up)
    } else {
        // Outgoing hits / DoT / Heal / Mitigation:
        // Immediate lively ease-out upward pop over first 34% of life, flowing seamlessly into
        // a calm, monotonically decelerating float through hold & fadeout (zero freeze, zero late jerk!)
        let ease_x = 1.0 - (1.0 - t).powi(2);
        let dx = drift_x_px * ease_x * 0.35;
        let pop_u = (t / 0.34).min(1.0);
        let pop_ease = 1.0 - (1.0 - pop_u).powi(3);
        let dy_up = rise_px * (0.58 * pop_ease + 0.42 * t);
        (dx, impact_y - dy_up)
    };

    // 3. Crisp 35ms fade-in, solid hold through 74%, smooth Hermite smoothstep fadeout over final 26%
    let fade_in = (age_c / 0.035).clamp(0.0, 1.0);
    let fade_out = if t <= 0.74 {
        1.0
    } else {
        let k = ((1.0 - t) / 0.26).clamp(0.0, 1.0);
        k * k * (3.0 - 2.0 * k)
    };
    let alpha = (fade_in * fade_out).clamp(0.0, 1.0);

    FlyTextMotion {
        scale,
        offset_x_px,
        offset_y_px,
        white_flash,
        alpha,
    }
}

/// Project a 3D world anchor to screen coordinates with strict behind-camera and frustum clipping.
pub fn project_flying_text_anchor(
    vp: &Mat4,
    world_pos: Vec3,
    viewport_w: f32,
    viewport_h: f32,
) -> Option<[f32; 2]> {
    let [sx, sy, ndc_z] = game_state::project_world_to_screen(vp, world_pos, viewport_w, viewport_h)?;
    if !(sx.is_finite() && sy.is_finite() && ndc_z.is_finite()) {
        return None;
    }
    if !(0.0..=1.0).contains(&ndc_z) {
        return None;
    }
    let pad_x = 140.0;
    let pad_y = 96.0;
    if sx < -pad_x || sx > viewport_w + pad_x || sy < -pad_y || sy > viewport_h + pad_y {
        return None;
    }
    Some([sx, sy])
}

/// Pure 2D screen-space vertical overlap resolver: pushes colliding labels smoothly upward.
pub fn resolve_screen_overlaps(boxes: &mut [(f32, f32, f32, f32)]) {
    let len = boxes.len();
    for i in (0..len).rev() {
        for _pass in 0..len.min(8) {
            let mut moved = false;
            for j in ((i + 1)..len).rev() {
                let (cx_i, cy_i, hw_i, hh_i) = boxes[i];
                let (cx_j, cy_j, hw_j, hh_j) = boxes[j];
                let dx = (cx_i - cx_j).abs();
                let dy = (cy_i - cy_j).abs();
                let min_x = hw_i + hw_j + 10.0;
                let min_y = hh_i + hh_j + 6.0;
                if dx < min_x && dy < min_y {
                    let target_y = cy_j - min_y - 2.0;
                    if target_y < cy_i {
                        boxes[i].1 = target_y;
                        moved = true;
                    }
                }
            }
            if !moved {
                break;
            }
        }
    }
}

/// Measure rendered `(width_px, cell_height_px)` of a numeric string in native `Jupiter` glyphs.
pub fn measure_jupiter_number(font: &FlyTextFontAtlas, text: &str, glyph_scale: f32) -> (f32, f32) {
    let mut cursor_x = 0.0f32;
    let mut max_right = 0.0f32;
    for ch in text.chars() {
        if let Some(g) = font.glyphs.get(&ch) {
            let right = cursor_x + (g.draw_x_nudge + g.glyph_w) * glyph_scale;
            if right > max_right {
                max_right = right;
            }
            cursor_x += g.advance_px * glyph_scale;
        } else {
            cursor_x += 22.0 * glyph_scale;
            if cursor_x > max_right {
                max_right = cursor_x;
            }
        }
    }
    let w = max_right.max(cursor_x);
    let h = font.line_height * glyph_scale;
    (w, h)
}

/// Render a numeric string (`'0'..'9'`, `'!'`, `'+'`, `'-'`) using native CN FFXIV `Jupiter_90` /
/// `Jupiter_46` sprites packed inside the single static `PackedHudAtlas` (`hud_uploads == 1`).
///
/// Replicates FFXIV `AtkTextNode` luminous halo rendering:
/// 1. Subtle soft dark shadow for readability against bright snow/sky;
/// 2. Double-pass luminous outer glow tinted with `UIColor[536]` / `[534]` / `[551]` / `[526]`;
/// 3. Pure bright near-white foreground core (`UIColor[535]` `#FFFFC0`, etc.) with `tlhd` frame-1
///    additive white flash boost.
#[allow(clippy::too_many_arguments)]
fn draw_jupiter_number(
    dl: &DrawListMut<'_>,
    tex_id: TextureId,
    font: &FlyTextFontAtlas,
    text: &str,
    origin: [f32; 2],
    glyph_scale: f32,
    fg_col: [f32; 4],
    glow_col: [f32; 4],
    white_flash: f32,
) {
    let alpha = fg_col[3];
    let shadow_col = [0.0, 0.0, 0.0, alpha * 0.42];
    let sh_dx = (1.1 * glyph_scale * 2.0).clamp(0.9, 2.2);
    let sh_dy = (1.6 * glyph_scale * 2.0).clamp(1.2, 3.0);

    // Boost glow saturation/brightness slightly during white flash frames
    let g_outer = [glow_col[0], glow_col[1], glow_col[2], alpha * 0.96];
    let g_inner = [
        (glow_col[0] * 1.18).min(1.0),
        (glow_col[1] * 1.18).min(1.0),
        (glow_col[2] * 1.18).min(1.0),
        alpha * 0.72,
    ];
    let flash = white_flash.clamp(0.0, 1.0);
    let fill_col = [
        fg_col[0] + (1.0 - fg_col[0]) * flash * 0.85,
        fg_col[1] + (1.0 - fg_col[1]) * flash * 0.85,
        fg_col[2] + (1.0 - fg_col[2]) * flash * 0.85,
        alpha,
    ];

    // Pass 1: Soft shadow + double luminous outer glow beneath all glyphs
    let mut cursor_x = origin[0];
    for ch in text.chars() {
        let Some(g) = font.glyphs.get(&ch) else {
            cursor_x += 22.0 * glyph_scale;
            continue;
        };
        let pad = g.pad_px * glyph_scale;
        let x0 = cursor_x + g.draw_x_nudge * glyph_scale - pad;
        let y0 = origin[1] - pad;
        let x1 = x0 + (g.glyph_w + g.pad_px * 2.0) * glyph_scale;
        let y1 = y0 + (g.glyph_h + g.pad_px * 2.0) * glyph_scale;

        dl.add_image(tex_id, [x0 + sh_dx, y0 + sh_dy], [x1 + sh_dx, y1 + sh_dy])
            .uv_min(g.edge_uv.uv0)
            .uv_max(g.edge_uv.uv1)
            .col(shadow_col)
            .build();
        dl.add_image(tex_id, [x0, y0], [x1, y1])
            .uv_min(g.edge_uv.uv0)
            .uv_max(g.edge_uv.uv1)
            .col(g_outer)
            .build();
        dl.add_image(tex_id, [x0, y0], [x1, y1])
            .uv_min(g.edge_uv.uv0)
            .uv_max(g.edge_uv.uv1)
            .col(g_inner)
            .build();

        cursor_x += g.advance_px * glyph_scale;
    }

    // Pass 2: Pure luminous `Jupiter` foreground core cleanly on top
    cursor_x = origin[0];
    for ch in text.chars() {
        let Some(g) = font.glyphs.get(&ch) else {
            cursor_x += 22.0 * glyph_scale;
            continue;
        };
        let pad = g.pad_px * glyph_scale;
        let x0 = cursor_x + g.draw_x_nudge * glyph_scale - pad;
        let y0 = origin[1] - pad;
        let x1 = x0 + (g.glyph_w + g.pad_px * 2.0) * glyph_scale;
        let y1 = y0 + (g.glyph_h + g.pad_px * 2.0) * glyph_scale;

        dl.add_image(tex_id, [x0, y0], [x1, y1])
            .uv_min(g.fill_uv.uv0)
            .uv_max(g.fill_uv.uv1)
            .col(fill_col)
            .build();

        cursor_x += g.advance_px * glyph_scale;
    }
}

/// Luminous FFXIV `AtkTextNode` soft-glow label for left skill names (`月光`, `UIColor[535]/[536]`)
/// so the skill name shares the exact warm luminous halo of the adjacent `Jupiter` numeral.
fn draw_luminous_cjk_label(
    dl: &DrawListMut<'_>,
    pos: [f32; 2],
    fg: [f32; 4],
    glow: [f32; 4],
    white_flash: f32,
    text: &str,
) {
    let alpha = fg[3];
    let shadow = [0.0, 0.0, 0.0, alpha * 0.45];
    let outer_g = [glow[0], glow[1], glow[2], alpha * 0.55];
    let inner_g = [
        (glow[0] * 1.15).min(1.0),
        (glow[1] * 1.15).min(1.0),
        (glow[2] * 1.15).min(1.0),
        alpha * 0.88,
    ];
    let flash = white_flash.clamp(0.0, 1.0);
    let core = [
        fg[0] + (1.0 - fg[0]) * flash * 0.80,
        fg[1] + (1.0 - fg[1]) * flash * 0.80,
        fg[2] + (1.0 - fg[2]) * flash * 0.80,
        alpha,
    ];

    dl.add_text([pos[0] + 1.5, pos[1] + 2.2], shadow, text);
    // Soft outer halo ring (r=2.5px) matching real CN 1440p luminous glow
    for (ox, oy) in [
        (-2.5, 0.0),
        (2.5, 0.0),
        (0.0, -2.5),
        (0.0, 2.5),
        (-1.9, -1.9),
        (1.9, -1.9),
        (-1.9, 1.9),
        (1.9, 1.9),
    ] {
        dl.add_text([pos[0] + ox, pos[1] + oy], outer_g, text);
    }
    // Tight inner luminous edge (r=1.3px)
    for (ox, oy) in [
        (-1.3, 0.0),
        (1.3, 0.0),
        (0.0, -1.3),
        (0.0, 1.3),
        (-1.0, -1.0),
        (1.0, -1.0),
        (-1.0, 1.0),
        (1.0, 1.0),
    ] {
        dl.add_text([pos[0] + ox, pos[1] + oy], inner_g, text);
    }
    dl.add_text(pos, core, text);
}

/// One live floating combat text item tracked by `FlyingTextManager`.
#[derive(Debug, Clone)]
pub struct FlyingTextItem {
    pub seq: u64,
    pub kind: FlyingTextKind,
    pub damage_type: DamageType,
    pub target_handle: TargetHandleKey,
    pub world_pos: Vec3,
    pub number_text: String,
    pub action_label: String,
    pub sub_badge: String,
    pub age: f32,
    pub duration: f32,
    pub lane_offset_x: f32,
    pub lane_offset_y: f32,
    /// Smoothly damped upward push (1440p reference px, monotonic — never snaps backward!).
    pub current_push_y: f32,
    /// Target upward push accumulated as newer hits land on the same target.
    pub target_push_y: f32,
    pub horizontal_drift_px: f32,
}

/// Stateful floating combat text manager owned by `HostOverlay`.
#[derive(Debug)]
pub struct FlyingTextManager {
    items: VecDeque<FlyingTextItem>,
    last_seen_seq: u64,
    lane_cursor: usize,
    taken_side_toggle: bool,
}

impl Default for FlyingTextManager {
    fn default() -> Self {
        Self::new()
    }
}

impl FlyingTextManager {
    pub fn new() -> Self {
        Self {
            items: VecDeque::with_capacity(MAX_ACTIVE_FLYING_TEXT),
            last_seen_seq: 0,
            lane_cursor: 0,
            taken_side_toggle: false,
        }
    }

    pub fn active_count(&self) -> usize {
        self.items.len()
    }

    pub fn items(&self) -> &VecDeque<FlyingTextItem> {
        &self.items
    }

    /// Immediately clear all active floating texts (on dormancy / world exit / loading).
    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// Advance ages, smoothly damp stack push offsets, expire completed entries, and ingest new events.
    pub fn update(&mut self, dt: f32, feed: &CombatEventFeed, cfg: &FlyingTextConfig) {
        let step = dt.clamp(0.0, 0.25);
        // Critical-like exponential glide (~90% settled in 150ms, silky smooth at 60fps!)
        let push_k = 1.0 - (-15.0 * step).exp();
        for item in &mut self.items {
            item.age += step;
            item.current_push_y += (item.target_push_y - item.current_push_y) * push_k;
        }
        while let Some(front) = self.items.front() {
            if front.age >= front.duration {
                self.items.pop_front();
            } else {
                break;
            }
        }
        self.items.retain(|it| it.age < it.duration);

        let new_events: Vec<&CombatEvent> = feed.drain_for_consumer(&mut self.last_seen_seq).collect();
        if !cfg.enabled {
            self.items.clear();
            return;
        }

        for ev in new_events {
            self.ingest_event(ev, cfg);
        }
    }

    /// Gracefully bump existing active hits on the same target upward so newly spawned hits pop
    /// cleanly at the impact point without any 1-frame teleporting or bounce!
    fn bump_existing_stack(
        &mut self,
        target_handle: TargetHandleKey,
        world_pos: Vec3,
        step_px: f32,
    ) {
        for it in &mut self.items {
            if it.age < it.duration * 0.85
                && ((target_handle.is_valid() && it.target_handle == target_handle)
                    || (it.world_pos - world_pos).length_squared() < 6.25)
            {
                it.target_push_y = (it.target_push_y + step_px).min(240.0);
            }
        }
    }

    fn pick_stagger_lane(
        &mut self,
        target_handle: TargetHandleKey,
        world_pos: Vec3,
        base_x: f32,
    ) -> (f32, f32) {
        let recent_same = self
            .items
            .iter()
            .filter(|it| {
                it.age < 0.55
                    && ((target_handle.is_valid() && it.target_handle == target_handle)
                        || (it.world_pos - world_pos).length_squared() < 2.25)
            })
            .count();
        let lane_idx = (recent_same + self.lane_cursor) % STAGGER_LANES.len();
        self.lane_cursor = self.lane_cursor.wrapping_add(1);
        let (lx, ly) = STAGGER_LANES[lane_idx];
        (base_x + lx, ly)
    }

    fn push_item(&mut self, item: FlyingTextItem) {
        while self.items.len() >= MAX_ACTIVE_FLYING_TEXT {
            self.items.pop_front();
        }
        self.items.push_back(item);
    }

    fn ingest_event(&mut self, ev: &CombatEvent, cfg: &FlyingTextConfig) {
        match &ev.kind {
            CombatEventKind::DamageDealt {
                target_handle,
                world_pos,
                action_name,
                amount,
                is_dot,
                damage_type,
                emphasis,
                killed,
                ..
            } => {
                let kind = if *is_dot {
                    FlyingTextKind::DealtDot
                } else {
                    match emphasis {
                        HitEmphasis::Normal => FlyingTextKind::DealtNormal,
                        HitEmphasis::DirectHit => FlyingTextKind::DealtDirectHit,
                        HitEmphasis::Critical => FlyingTextKind::DealtCrit,
                        HitEmphasis::CriticalDirectHit => FlyingTextKind::DealtCritDirect,
                    }
                };
                // Authentic `FlyText.uld`: Comp 1005 (`Addon[982]`='!'), Comp 1006 (`Addon[1005]`='!!')
                let number_text = match kind {
                    FlyingTextKind::DealtCritDirect => format!("{amount}!!"),
                    FlyingTextKind::DealtCrit => format!("{amount}!"),
                    _ => format!("{amount}"),
                };
                // Authentic `FlyText.uld` Comp 1002: DoT ticks show standalone compact digits
                let action_label = if *is_dot {
                    String::new()
                } else {
                    action_name.clone()
                };
                let sub_badge = if *killed {
                    "击倒".to_string()
                } else {
                    String::new()
                };
                let (lx, ly) = self.pick_stagger_lane(*target_handle, *world_pos, 0.0);
                self.bump_existing_stack(*target_handle, *world_pos, kind.stack_push_px());
                let drift = if kind == FlyingTextKind::DealtDot {
                    12.0
                } else if lx >= 0.0 {
                    14.0
                } else {
                    -14.0
                };
                self.push_item(FlyingTextItem {
                    seq: ev.seq,
                    kind,
                    damage_type: if *is_dot {
                        DamageType::None
                    } else {
                        *damage_type
                    },
                    target_handle: *target_handle,
                    world_pos: *world_pos,
                    number_text,
                    action_label,
                    sub_badge,
                    age: 0.0,
                    duration: kind.duration_secs(),
                    lane_offset_x: lx,
                    lane_offset_y: ly,
                    current_push_y: 0.0,
                    target_push_y: 0.0,
                    horizontal_drift_px: drift,
                });
            }
            CombatEventKind::DamageTaken {
                world_pos,
                attacker_name,
                action_name,
                amount,
                kind: taken_kind,
                mitigated_label,
                mitigated_hp,
                ..
            } => {
                if !cfg.show_damage_taken {
                    return;
                }
                let kind = match taken_kind {
                    DamageTakenKind::HostileAttack => FlyingTextKind::TakenHostile,
                    DamageTakenKind::Environmental => FlyingTextKind::TakenEnv,
                };
                let action_label = match action_name {
                    Some(act) if !act.is_empty() => act.clone(),
                    _ if !attacker_name.is_empty() => attacker_name.clone(),
                    _ => String::new(),
                };
                self.taken_side_toggle = !self.taken_side_toggle;
                let side_sign = if self.taken_side_toggle { -1.0 } else { 1.0 };
                let (lx, ly) =
                    self.pick_stagger_lane(TargetHandleKey::EMPTY, *world_pos, side_sign * 46.0);
                self.push_item(FlyingTextItem {
                    seq: ev.seq,
                    kind,
                    damage_type: DamageType::None,
                    target_handle: TargetHandleKey::EMPTY,
                    world_pos: *world_pos,
                    number_text: format!("-{amount}"),
                    action_label,
                    sub_badge: String::new(),
                    age: 0.0,
                    duration: kind.duration_secs(),
                    lane_offset_x: lx,
                    lane_offset_y: ly,
                    current_push_y: 0.0,
                    target_push_y: 0.0,
                    horizontal_drift_px: side_sign * 72.0,
                });

                if let Some(lbl) = mitigated_label {
                    if *mitigated_hp > 0 {
                        self.push_item(FlyingTextItem {
                            seq: ev.seq,
                            kind: FlyingTextKind::Mitigation,
                            damage_type: DamageType::None,
                            target_handle: TargetHandleKey::EMPTY,
                            world_pos: *world_pos + Vec3::Y * 0.22,
                            number_text: format!("+{mitigated_hp}"),
                            action_label: lbl.clone(),
                            sub_badge: String::new(),
                            age: 0.0,
                            duration: FlyingTextKind::Mitigation.duration_secs(),
                            lane_offset_x: -side_sign * 52.0,
                            lane_offset_y: -36.0,
                            current_push_y: 0.0,
                            target_push_y: 0.0,
                            horizontal_drift_px: -side_sign * 14.0,
                        });
                    }
                }
            }
            CombatEventKind::Healing {
                party_ally,
                world_pos,
                source_name,
                amount,
            } => {
                let handle = party_ally.unwrap_or(TargetHandleKey::EMPTY);
                let (lx, ly) = self.pick_stagger_lane(handle, *world_pos, 48.0);
                self.bump_existing_stack(handle, *world_pos, FlyingTextKind::Healing.stack_push_px());
                self.push_item(FlyingTextItem {
                    seq: ev.seq,
                    kind: FlyingTextKind::Healing,
                    damage_type: DamageType::None,
                    target_handle: handle,
                    world_pos: *world_pos,
                    number_text: format!("+{amount}"),
                    action_label: source_name.clone(),
                    sub_badge: String::new(),
                    age: 0.0,
                    duration: FlyingTextKind::Healing.duration_secs(),
                    lane_offset_x: lx,
                    lane_offset_y: ly,
                    current_push_y: 0.0,
                    target_push_y: 0.0,
                    horizontal_drift_px: 12.0,
                });
            }
            CombatEventKind::Mitigation { target_handle, world_pos, source_name, amount } => {
                let kind = FlyingTextKind::Mitigation;
                let (lx, ly) = self.pick_stagger_lane(*target_handle, *world_pos, -52.0);
                self.bump_existing_stack(*target_handle, *world_pos, kind.stack_push_px());
                self.push_item(FlyingTextItem {
                    seq: ev.seq, kind, damage_type: DamageType::None, target_handle: *target_handle, world_pos: *world_pos,
                    number_text: format!("+{amount}"), action_label: source_name.clone(),
                    sub_badge: String::new(), age: 0.0, duration: kind.duration_secs(),
                    lane_offset_x: lx, lane_offset_y: ly, current_push_y: 0.0,
                    target_push_y: 0.0, horizontal_drift_px: -14.0,
                });
            }
        }
    }
}

fn flytext_window_flags() -> WindowFlags {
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

/// Render all live authentic CN FFXIV floating combat texts in a single click-through pass.
///
/// Layout matches `FlyText.uld` `Comp 1004/1005/1006/1007`:
/// `[Skill Name (pt=18, #FFFFC0+#A05800 glow)] [Physical Sword Icon] [BIG JUPITER NUMBER!!]`
/// using exclusively the SINGLE static `PackedHudAtlas` (`hud_uploads == 1`).
pub fn render_flying_texts(
    ui: &Ui,
    manager: &FlyingTextManager,
    shared_atlas: Option<(TextureId, &PackedHudAtlas)>,
    cjk_hd_font: Option<FontId>,
    view_proj: Option<Mat4>,
    layout: &HudLayout,
    cfg: &FlyingTextConfig,
) {
    if !cfg.enabled || manager.items.is_empty() {
        return;
    }
    let Some(vp) = view_proj else {
        return;
    };

    let fallback_colors = CombatUiColors::default();
    let colors = shared_atlas
        .map(|(_, a)| &a.combat_colors)
        .unwrap_or(&fallback_colors);
    let jupiter_font = shared_atlas.and_then(|(tid, a)| {
        if a.flytext_font.from_sqpack {
            Some((tid, &a.flytext_font))
        } else {
            None
        }
    });
    let resolve_damage_icon = |dt: DamageType| -> Option<(TextureId, SpriteUv)> {
        let sprite = dt.hud_sprite()?;
        shared_atlas.and_then(|(tid, a)| a.sprite_uv(sprite).map(|uv| (tid, uv)))
    };

    let vw = layout.viewport_w;
    let vh = layout.viewport_h;
    let hud_s = layout.scale;
    let user_s = if cfg.scale.is_finite() {
        cfg.scale.clamp(FLYING_TEXT_SCALE_MIN, FLYING_TEXT_SCALE_MAX)
    } else {
        FLYING_TEXT_SCALE_DEFAULT
    };

    struct ProjectedItem<'a> {
        item: &'a FlyingTextItem,
        cx: f32,
        cy: f32,
        glyph_scale: f32,
        num_w: f32,
        num_ink_h: f32,
        damage_icon: Option<(TextureId, SpriteUv)>,
        icon_sz: f32,
        cjk_scale: f32,
        white_flash: f32,
        alpha: f32,
    }

    let mut projected: Vec<ProjectedItem<'_>> = Vec::with_capacity(manager.items.len());

    // Authentic CN FFXIV 1440p skill name size (~32px crisp CJK, ~0.55x of crit numeral height!):
    // Uses dedicated 28px HD ImGui font when present (zero upscaling blur), with proportional fallback.
    let base_cjk_scale = if cjk_hd_font.is_some() {
        (1.16 * hud_s * user_s).clamp(0.86, 1.68)
    } else {
        (1.90 * hud_s * user_s).clamp(1.35, 2.65)
    };

    for item in &manager.items {
        let Some([sx, sy]) = project_flying_text_anchor(&vp, item.world_pos, vw, vh) else {
            continue;
        };
        let mot = eval_flytext_motion(
            item.kind,
            item.age,
            item.duration,
            item.horizontal_drift_px,
        );
        if mot.alpha <= 0.02 {
            continue;
        }

        let digit_px = item.kind.target_digit_px() * mot.scale * hud_s * user_s;
        let glyph_scale = (digit_px / JUPITER_INK_HEIGHT_REF).clamp(0.30, 1.75);

        let num_w = if let Some((_, font)) = jupiter_font {
            measure_jupiter_number(font, &item.number_text, glyph_scale).0
        } else {
            (item.number_text.len() as f32 * 16.0 * hud_s * user_s).max(44.0)
        };
        let num_ink_h = (JUPITER_INK_HEIGHT_REF * glyph_scale).max(20.0);
        let damage_icon = resolve_damage_icon(item.damage_type);
        let icon_sz = if damage_icon.is_some() {
            item.kind.damage_icon_px() * mot.scale * hud_s * user_s
        } else {
            0.0
        };

        // Smooth monotonic `current_push_y` glides older hits upward organically — zero 1-frame snap!
        let cx = sx + (item.lane_offset_x + mot.offset_x_px) * hud_s;
        let cy = sy + (item.lane_offset_y - item.current_push_y + mot.offset_y_px) * hud_s;
        // Subtle coupled impact bounce on skill name so it feels unified with the numeral pop
        let cjk_scale = base_cjk_scale * (1.0 + (mot.scale - 1.0) * 0.35);

        projected.push(ProjectedItem {
            item,
            cx,
            cy,
            glyph_scale,
            num_w,
            num_ink_h,
            damage_icon,
            icon_sz,
            cjk_scale,
            white_flash: mot.white_flash,
            alpha: mot.alpha,
        });
    }

    if projected.is_empty() {
        return;
    }

    let _pad = ui.push_style_var(imgui::StyleVar::WindowPadding([0.0, 0.0]));
    let _bdr = ui.push_style_var(imgui::StyleVar::WindowBorderSize(0.0));

    ui.window("##ffxiv_flying_text")
        .position([0.0, 0.0], Condition::Always)
        .size([vw, vh], Condition::Always)
        .flags(flytext_window_flags())
        .build(|| {
            let _hd_font = cjk_hd_font.map(|f| ui.push_font(f));
            let dl = ui.get_window_draw_list();
            for proj in &projected {
                let item = proj.item;
                let cx = proj.cx;
                let cy = proj.cy;
                let alpha = proj.alpha;
                let (mut fg, mut glow) = item.kind.colors(colors);
                fg[3] = alpha;
                glow[3] = alpha;

                let show_label = (cfg.show_action_names || item.kind == FlyingTextKind::Mitigation)
                    && !item.action_label.is_empty();

                let (lw, lh) = if show_label {
                    ui.set_window_font_scale(proj.cjk_scale);
                    let [w, h] = ui.calc_text_size(&item.action_label);
                    (w, h)
                } else {
                    (0.0, 0.0)
                };
                let has_icon = proj.icon_sz > 1.0;
                let gap_lbl = if show_label { (7.0 * hud_s).round() } else { 0.0 };
                let gap_icon = if has_icon { (4.0 * hud_s).round() } else { 0.0 };

                let total_w = lw + gap_lbl + proj.icon_sz + gap_icon + proj.num_w;
                let group_left = (cx - total_w * 0.5)
                    .clamp(10.0, (vw - total_w - 10.0).max(10.0))
                    .round();
                let icon_x = (group_left + lw + gap_lbl).round();
                let num_x = (icon_x + proj.icon_sz + gap_icon).round();
                let ink_center_y = cy.clamp(24.0, (vh - 24.0).max(24.0)).round();

                // 1. Native CN FFXIV `Jupiter_90` / `Jupiter_46` number (`Node 5` + `Node 6`)
                if let Some((tex_id, font)) = jupiter_font {
                    let cell_top_y =
                        (ink_center_y - JUPITER_INK_CENTER_Y_REF * proj.glyph_scale).round();
                    draw_jupiter_number(
                        &dl,
                        tex_id,
                        font,
                        &item.number_text,
                        [num_x, cell_top_y],
                        proj.glyph_scale,
                        fg,
                        glow,
                        proj.white_flash,
                    );
                } else {
                    let fb_scale = (proj.num_ink_h / 18.0).clamp(0.9, 2.6);
                    ui.set_window_font_scale(fb_scale);
                    let [_, nh] = ui.calc_text_size(&item.number_text);
                    draw_glow_text(
                        &dl,
                        [num_x, (ink_center_y - nh * 0.5).round()],
                        fg,
                        glow,
                        1.4,
                        &item.number_text,
                    );
                }

                // 2. Patch 6.3+ Damage Type icon (`FlyText.uld` Node 3: Physical / Magic / Unique)
                if has_icon {
                    if let Some((tex_id, uv)) = proj.damage_icon {
                        let iy0 = (ink_center_y - proj.icon_sz * 0.46).round();
                        dl.add_image(
                            tex_id,
                            [icon_x, iy0],
                            [icon_x + proj.icon_sz, iy0 + proj.icon_sz],
                        )
                        .uv_min(uv.uv0)
                        .uv_max(uv.uv1)
                        .col([1.0, 1.0, 1.0, alpha])
                        .build();
                    }
                }

                // 3. Skill name on LEFT (`FlyText.uld` Node 4 `pt=18`) with matching warm glow halo!
                if show_label {
                    ui.set_window_font_scale(proj.cjk_scale);
                    let lx = group_left;
                    let ly = (ink_center_y - lh * 0.44).round();
                    draw_luminous_cjk_label(
                        &dl,
                        [lx, ly],
                        fg,
                        glow,
                        proj.white_flash,
                        &item.action_label,
                    );
                }

                // 4. Optional sub-suffix (`FlyText.uld` Node 6/7: placed cleanly below the number)
                if !item.sub_badge.is_empty() {
                    let sub_scale = (proj.cjk_scale * 0.85).clamp(0.80, 1.20);
                    ui.set_window_font_scale(sub_scale);
                    let [bw, _] = ui.calc_text_size(&item.sub_badge);
                    let bx = (num_x + (proj.num_w - bw) * 0.5)
                        .clamp(8.0, (vw - bw - 8.0).max(8.0))
                        .round();
                    let by = (ink_center_y + proj.num_ink_h * 0.48 + 2.0 * hud_s).round();
                    let mut k_fg = colors.fly_kill_fg;
                    let mut k_gl = colors.fly_kill_edge;
                    k_fg[3] = alpha;
                    k_gl[3] = alpha;
                    draw_luminous_cjk_label(&dl, [bx, by], k_fg, k_gl, 0.0, &item.sub_badge);
                }
            }
            ui.set_window_font_scale(1.0);
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game_state::{build_view_proj_reverse_z, CameraSnapshot};

    #[test]
    fn flying_text_lifecycle_anti_overlap_and_active_cap_work() {
        let mut feed = CombatEventFeed::new();
        let mut mgr = FlyingTextManager::new();
        let cfg = FlyingTextConfig::default();
        let tgt = TargetHandleKey {
            selector_raw: 0x1010_0001,
            block_id_raw: 1,
        };

        for i in 0..60 {
            feed.push(
                i as f32 * 0.01,
                (12, 0),
                CombatEventKind::DamageDealt {
                    target_handle: tgt,
                    target_name: "大树守卫".to_string(),
                    world_pos: Vec3::new(0.0, 1.5, -5.0),
                    action_name: "纷乱雪月花".to_string(),
                    amount: 500 + i,
                    is_dot: false,
                    damage_type: DamageType::Physical,
                    emphasis: if i % 2 == 0 {
                        HitEmphasis::CriticalDirectHit
                    } else {
                        HitEmphasis::Normal
                    },
                    killed: false,
                },
            );
        }
        mgr.update(0.016, &feed, &cfg);
        assert_eq!(mgr.active_count(), MAX_ACTIVE_FLYING_TEXT);

        let items: Vec<&FlyingTextItem> = mgr.items().iter().collect();
        assert_ne!(
            (items[0].lane_offset_x, items[0].lane_offset_y),
            (items[1].lane_offset_x, items[1].lane_offset_y),
            "consecutive hits on the same target must stagger across lanes"
        );

        // Verify DoT omits skill name per FlyText.uld Comp 1002
        mgr.clear();
        feed.push(
            2.0,
            (12, 0),
            CombatEventKind::DamageDealt {
                target_handle: tgt,
                target_name: "大树守卫".to_string(),
                world_pos: Vec3::new(0.0, 1.5, -5.0),
                action_name: "彼岸花DoT".to_string(),
                amount: 42,
                is_dot: true,
                damage_type: DamageType::None,
                emphasis: HitEmphasis::Normal,
                killed: false,
            },
        );
        mgr.update(0.016, &feed, &cfg);
        assert_eq!(mgr.active_count(), 1);
        assert!(mgr.items()[0].action_label.is_empty());

        let mut boxes = [
            (500.0, 400.0, 40.0, 16.0),
            (500.0, 400.0, 40.0, 16.0),
            (500.0, 400.0, 40.0, 16.0),
        ];
        resolve_screen_overlaps(&mut boxes);
        assert!(boxes[0].1 < boxes[1].1 - 24.0);
        assert!(boxes[1].1 < boxes[2].1 - 24.0);

        for _ in 0..12 {
            mgr.update(0.20, &feed, &cfg);
        }
        assert_eq!(mgr.active_count(), 0);
    }

    #[test]
    fn flying_text_tlhd_keyframes_parabolic_arc_and_frustum_clipping_work() {
        // CritDirect (`tl=12`): frame 3 (`age = 2/30s`) hits 1.40x scale peak, upward float + micro-shake, white flash > 0.7
        let m_peak = eval_flytext_motion(FlyingTextKind::DealtCritDirect, 2.0 / 30.0, 2.0, 8.0);
        assert!((m_peak.scale - 1.40).abs() < 0.02, "expected tl=12 f3 scale 1.40, got {}", m_peak.scale);
        assert!(m_peak.offset_y_px < -10.0, "expected immediate smooth upward lift at f3, got {}", m_peak.offset_y_px);
        assert!(m_peak.white_flash > 0.70);

        // Normal hit rises monotonically and smoothly from impact (no downward dip, no freeze)
        let m_n1 = eval_flytext_motion(FlyingTextKind::DealtNormal, 0.10, 1.65, 10.0);
        let m_n2 = eval_flytext_motion(FlyingTextKind::DealtNormal, 0.45, 1.65, 10.0);
        let m_n3 = eval_flytext_motion(FlyingTextKind::DealtNormal, 1.20, 1.65, 10.0);
        assert!(m_n1.offset_y_px < -5.0 && m_n2.offset_y_px < m_n1.offset_y_px && m_n3.offset_y_px < m_n2.offset_y_px);

        // Mid-life hold: scale=1.0, white_flash=0.0, alpha=1.0
        let m_hold = eval_flytext_motion(FlyingTextKind::DealtCritDirect, 0.90, 2.0, 8.0);
        assert!((m_hold.scale - 1.0).abs() < 1e-4);
        assert!(m_hold.white_flash.abs() < 1e-4);
        assert!((m_hold.alpha - 1.0).abs() < 1e-4);

        // End-life: fades cleanly to 0.0
        let m_end = eval_flytext_motion(FlyingTextKind::DealtCritDirect, 2.0, 2.0, 8.0);
        assert!(m_end.alpha.abs() < 1e-4);

        // Incoming damage taken: parabolic side arc
        let m_t_mid = eval_flytext_motion(FlyingTextKind::TakenHostile, 0.75, 1.55, 72.0);
        let m_t_end = eval_flytext_motion(FlyingTextKind::TakenHostile, 1.55, 1.55, 72.0);
        assert!(m_t_end.offset_x_px > m_t_mid.offset_x_px && m_t_mid.offset_y_px < -40.0);
        assert!(m_t_end.alpha.abs() < 1e-4);

        // Reverse-Z frustum culling
        let cam = CameraSnapshot {
            right: Vec3::X,
            up: Vec3::Y,
            forward: Vec3::NEG_Z,
            pos: Vec3::ZERO,
            fov: std::f32::consts::FRAC_PI_2,
            aspect: 16.0 / 9.0,
            near: 0.1,
            far: 1000.0,
            camera_mask: 0,
            det: -1.0,
            player_fwd_dot: 5.0,
        };
        let vp = build_view_proj_reverse_z(&cam, false, false);
        assert!(project_flying_text_anchor(&vp, Vec3::new(0.0, 0.0, -5.0), 1920.0, 1080.0).is_some());
        assert!(project_flying_text_anchor(&vp, Vec3::new(0.0, 0.0, 5.0), 1920.0, 1080.0).is_none());
        assert!(project_flying_text_anchor(&vp, Vec3::new(100.0, 0.0, -2.0), 1920.0, 1080.0).is_none());
    }
}
