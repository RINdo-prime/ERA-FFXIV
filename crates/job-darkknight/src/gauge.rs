//! Authentic 1:1 CN FFXIV `JobHudDRK0.uld` (Blood Gauge 0..=100 + Grit stance crest) and
//! `JobHudDRK1.uld` (Darkside 0..=60s + Dark Arts ruby gem + Living Shadow 0..=20s) dual gauges.
//!
//! Reverse-engineered directly from local CN SqPack `ui/uld/JobHudDRK0.uld` and
//! `ui/uld/JobHudDRK1.uld` (`ASHD`/`TPHD`/`COHD`/`WDHD`):
//! - Single static `PackedHudAtlas` (`hud_uploads == 1`), zero per-frame texture uploads.
//! - Strict `WDHD` bottom-to-top sibling draw order:
//!   * `JobHudDRK1` Standard: Living Shadow wing (`N[19]`) + countdown (`N[18]`) -> back orb ->
//!     Darkside baseplate (`N[14] part 0`) -> Darkside energy blade (`N[13]`/`N[8] part 1`) ->
//!     flame aura (`N[12]`/`N[11]`) -> Darkside seconds (`N[10]`) -> Dark Arts mirrored socket
//!     (`N[7] PL2 part 2`) -> Dark Arts lit mirrored ruby gem (`N[6] PL2 part 3`) + flame (`N[5]`).
//!   * `JobHudDRK0` Standard: `Comp[1001]` dark track (`N[6] part 4`) -> Blood fill (`N[5]`/`N[4] part 3`)
//!     -> glow (`N[3] part 2`) -> metallic blade frame (`N[2] part 1`, transparent trough) ->
//!     aura overlays (`N[12]`/`N[11]`) -> Grit crest frame (`N[9] part 0`) -> rotating Grit ring
//!     (`N[8] part 8`) -> Grit crest emblem (`N[7] part 5/12`) -> Blood `0..=100` readout (`N[3]`).
//!   * Simple mode (`JobHudDRK1 N[20]` + `JobHudDRK0 N[14]`): `Parameter_Gauge` track -> fill -> frame
//!     for Darkside & Blood, `JobHudNumBg` numeric boxes, Dark Arts orb, Grit & Living Shadow icons.

use er_ffxiv_core::ffxiv_assets::{
    HudColorCrop, HudSheetCrops, HudSprite, PackedHudAtlas, SpriteUv, TexCropSpec,
};
use er_ffxiv_core::combat::tank::DarkKnightHudSnapshot;
use er_ffxiv_core::hud::draw_shadowed_text;
use er_ffxiv_core::hud::layout::Rect;
use imgui::{DrawListMut, TextureId, Ui};

// Disjoint custom sprite namespace (status icons < 10_000; Scholar uses 50_000/51_000).
const SPRITE_BASE: u32 = 60_000;
const VARIANT_BASE: u32 = 61_000;

pub(crate) const PART_DRK0_CREST_FRAME: u32 = 0;
pub(crate) const PART_DRK0_BAR_FRAME: u32 = 1;
pub(crate) const PART_DRK0_BAR_GLOW: u32 = 2;
pub(crate) const PART_DRK0_BAR_FILL: u32 = 3;
pub(crate) const PART_DRK0_BAR_TRACK: u32 = 4;
pub(crate) const PART_DRK0_GRIT_ON: u32 = 5;
pub(crate) const PART_DRK0_AURA_RED: u32 = 6;
pub(crate) const PART_DRK0_AURA_BLUE: u32 = 7;
pub(crate) const PART_DRK0_GRIT_RING: u32 = 8;
pub(crate) const PART_DRK0_SIMPLE_GRIT: u32 = 10;
pub(crate) const PART_DRK0_GRIT_OFF: u32 = 12;

pub(crate) const PART_DRK1_DS_BASE: u32 = 20;
pub(crate) const PART_DRK1_DS_BLADE: u32 = 21;
pub(crate) const PART_DRK1_DA_SOCKET: u32 = 22;
pub(crate) const PART_DRK1_DA_GEM: u32 = 23;
pub(crate) const PART_DRK1_SHADOW_WING: u32 = 24;
pub(crate) const PART_DRK1_SIMPLE_SHADOW: u32 = 25;
pub(crate) const PART_DRK1_DS_FLAME: u32 = 26;
pub(crate) const PART_DRK1_DS_ORB: u32 = 27;
pub(crate) const PART_DRK1_DA_FLAME: u32 = 28;

pub(crate) const PART_NUM_BG: u32 = 40;
pub(crate) const PART_SIMPLE_SOCKET: u32 = 41;
pub(crate) const PART_SIMPLE_GEM: u32 = 42;
pub(crate) const PART_PG_FRAME: u32 = 50;
pub(crate) const PART_PG_FILL: u32 = 52;
pub(crate) const PART_PG_TRACK: u32 = 55;

pub(crate) const VAR_DRK0_FILL_LOW: u32 = 0;
pub(crate) const VAR_DRK0_FILL_HIGH: u32 = 1;
pub(crate) const VAR_DRK0_GLOW: u32 = 2;
pub(crate) const VAR_DRK0_AURA_RED: u32 = 3;
pub(crate) const VAR_DRK0_AURA_BLUE: u32 = 4;
pub(crate) const VAR_DRK0_GRIT_RING: u32 = 5;
pub(crate) const VAR_DRK1_BLADE_GLOW: u32 = 6;
pub(crate) const VAR_DRK1_DA_GEM_LIT: u32 = 7;
pub(crate) const VAR_DRK1_SHADOW_WING: u32 = 8;
pub(crate) const VAR_PG_BLOOD_LOW: u32 = 9;
pub(crate) const VAR_PG_BLOOD_HIGH: u32 = 10;
pub(crate) const VAR_PG_DARKSIDE: u32 = 11;
pub(crate) const VAR_SIMPLE_DA_ORB: u32 = 12;

pub(crate) const fn sprite(part: u32) -> HudSprite {
    HudSprite::Custom(SPRITE_BASE + part)
}

pub(crate) const fn variant(idx: u32) -> HudSprite {
    HudSprite::Custom(VARIANT_BASE + idx)
}

const fn crop(part: u32, x: u32, y: u32, w: u32, h: u32) -> TexCropSpec {
    TexCropSpec {
        sprite: sprite(part),
        x: x * 2,
        y: y * 2,
        w: w * 2,
        h: h * 2,
        clamp_edge: true,
    }
}

const DRK0_CROPS: &[TexCropSpec] = &[
    crop(PART_DRK0_CREST_FRAME, 0, 0, 96, 88),
    crop(PART_DRK0_BAR_FRAME, 96, 0, 228, 88),
    crop(PART_DRK0_BAR_GLOW, 57, 92, 173, 16),
    crop(PART_DRK0_BAR_FILL, 57, 116, 173, 16),
    crop(PART_DRK0_BAR_TRACK, 280, 92, 96, 16),
    crop(PART_DRK0_GRIT_ON, 0, 88, 56, 56),
    crop(PART_DRK0_AURA_RED, 0, 144, 276, 68),
    crop(PART_DRK0_AURA_BLUE, 0, 212, 240, 60),
    crop(PART_DRK0_GRIT_RING, 274, 114, 100, 100),
    crop(PART_DRK0_SIMPLE_GRIT, 324, 0, 28, 28),
    crop(PART_DRK0_GRIT_OFF, 324, 28, 56, 56),
];

const DRK1_CROPS: &[TexCropSpec] = &[
    crop(PART_DRK1_DS_BASE, 0, 0, 124, 136),
    crop(PART_DRK1_DS_BLADE, 124, 0, 100, 136),
    crop(PART_DRK1_DA_SOCKET, 224, 0, 28, 72),
    crop(PART_DRK1_DA_GEM, 224, 72, 28, 64),
    crop(PART_DRK1_SHADOW_WING, 0, 136, 96, 132),
    crop(PART_DRK1_SIMPLE_SHADOW, 168, 208, 28, 32),
    crop(PART_DRK1_DS_FLAME, 96, 136, 84, 76),
    crop(PART_DRK1_DS_ORB, 180, 136, 48, 48),
    crop(PART_DRK1_DA_FLAME, 96, 208, 36, 60),
];

const NUM_BG_CROPS: &[TexCropSpec] = &[crop(PART_NUM_BG, 0, 0, 60, 40)];

const SIMPLE_STACK_CROPS: &[TexCropSpec] = &[
    crop(PART_SIMPLE_SOCKET, 0, 0, 32, 32),
    crop(PART_SIMPLE_GEM, 32, 0, 32, 32),
];

const PARAM_GAUGE_CROPS: &[TexCropSpec] = &[
    crop(PART_PG_FRAME, 0, 0, 160, 20),
    crop(PART_PG_FILL, 0, 40, 160, 20),
    crop(PART_PG_TRACK, 0, 100, 160, 20),
];

pub(crate) const SHEETS: &[HudSheetCrops] = &[
    HudSheetCrops {
        tex_path: "ui/uld/JobHudDRK0_hr1.tex",
        crops: DRK0_CROPS,
        rgb_offsets: &[],
    },
    HudSheetCrops {
        tex_path: "ui/uld/JobHudDRK1_hr1.tex",
        crops: DRK1_CROPS,
        rgb_offsets: &[],
    },
    HudSheetCrops {
        tex_path: "ui/uld/JobHudNumBg_hr1.tex",
        crops: NUM_BG_CROPS,
        rgb_offsets: &[],
    },
    HudSheetCrops {
        tex_path: "ui/uld/JobHudSimple_StackA_hr1.tex",
        crops: SIMPLE_STACK_CROPS,
        rgb_offsets: &[],
    },
    HudSheetCrops {
        tex_path: "ui/uld/Parameter_Gauge_hr1.tex",
        crops: PARAM_GAUGE_CROPS,
        rgb_offsets: &[],
    },
];

pub(crate) const COLOR_CROPS: &[HudColorCrop] = &[
    // JobHudDRK0 Comp[1001] N[5]: blue-violet blood bar (< 50)
    HudColorCrop {
        source: sprite(PART_DRK0_BAR_FILL),
        sprite: variant(VAR_DRK0_FILL_LOW),
        color: [100, 100, 100, -50, -50, 150],
    },
    // JobHudDRK0 Comp[1001] N[4]: crimson-red blood bar (>= 50)
    HudColorCrop {
        source: sprite(PART_DRK0_BAR_FILL),
        sprite: variant(VAR_DRK0_FILL_HIGH),
        color: [100, 100, 100, 200, -20, -20],
    },
    // JobHudDRK0 Comp[1001] N[3]: high-blood bar highlight
    HudColorCrop {
        source: sprite(PART_DRK0_BAR_GLOW),
        sprite: variant(VAR_DRK0_GLOW),
        color: [100, 100, 10, 0, 0, 0],
    },
    // JobHudDRK0 N[11] & N[12]: crimson and violet auras
    HudColorCrop {
        source: sprite(PART_DRK0_AURA_RED),
        sprite: variant(VAR_DRK0_AURA_RED),
        color: [100, 100, 100, 16, -33, 33],
    },
    HudColorCrop {
        source: sprite(PART_DRK0_AURA_BLUE),
        sprite: variant(VAR_DRK0_AURA_BLUE),
        color: [100, 100, 100, 41, 133, 221],
    },
    // JobHudDRK0 N[8]: rotating blue-purple Grit ring
    HudColorCrop {
        source: sprite(PART_DRK0_GRIT_RING),
        sprite: variant(VAR_DRK0_GRIT_RING),
        color: [100, 100, 100, -135, 9, 235],
    },
    // JobHudDRK1 N[8]: active Darkside fiery crimson overlay
    HudColorCrop {
        source: sprite(PART_DRK1_DS_BLADE),
        sprite: variant(VAR_DRK1_BLADE_GLOW),
        color: [100, 100, 100, 200, -50, -149],
    },
    // JobHudDRK1 N[6]: lit Dark Arts ruby-magenta gem
    HudColorCrop {
        source: sprite(PART_DRK1_DA_GEM),
        sprite: variant(VAR_DRK1_DA_GEM_LIT),
        color: [100, 100, 100, 255, -100, -100],
    },
    // JobHudDRK1 N[19]: Living Shadow dark-crimson wing
    HudColorCrop {
        source: sprite(PART_DRK1_SHADOW_WING),
        sprite: variant(VAR_DRK1_SHADOW_WING),
        color: [100, 100, 100, 12, 0, 0],
    },
    // JobHudDRK0 Comp[1003] simple blood fills
    HudColorCrop {
        source: sprite(PART_PG_FILL),
        sprite: variant(VAR_PG_BLOOD_LOW),
        color: [80, 80, 100, -30, -30, 120],
    },
    HudColorCrop {
        source: sprite(PART_PG_FILL),
        sprite: variant(VAR_PG_BLOOD_HIGH),
        color: [80, 80, 80, 150, 0, 0],
    },
    // JobHudDRK1 Comp[1001] N[3]: simple Darkside purple-crimson bar fill
    HudColorCrop {
        source: sprite(PART_PG_FILL),
        sprite: variant(VAR_PG_DARKSIDE),
        color: [80, 80, 100, 80, -60, 50],
    },
    // JobHudDRK1 Comp[1002] N[4]: simple Dark Arts crimson-purple orb
    HudColorCrop {
        source: sprite(PART_SIMPLE_GEM),
        sprite: variant(VAR_SIMPLE_DA_ORB),
        color: [100, 100, 100, 20, -50, -150],
    },
];

/// Combined SD canvas sizes (`JobHudDRK1` stacked cleanly above `JobHudDRK0`).
const STANDARD_SIZE: [f32; 2] = [308.0, 206.0];
const SIMPLE_SIZE: [f32; 2] = [188.0, 122.0];

pub(crate) fn compute_gauge_rect(
    safe_region: Rect,
    quick_item_bar: Rect,
    hud_scale: f32,
    simple: bool,
) -> (Rect, f32) {
    let size = if simple { SIMPLE_SIZE } else { STANDARD_SIZE };
    let target_mul = if simple { 1.44f32 } else { 1.12f32 };
    let fit_scale = (safe_region.w / size[0])
        .min(safe_region.h / size[1])
        .max(0.1);
    let desired_scale = (hud_scale.max(0.45) * target_mul).max(0.1);
    let scale = desired_scale.min(fit_scale);
    let draw_w = size[0] * scale;
    let draw_h = size[1] * scale;
    let max_x = (safe_region.right() - draw_w).max(safe_region.x);
    let desired_x = quick_item_bar.center_x() - draw_w * 0.5;
    let x = desired_x.clamp(safe_region.x, max_x).round();
    let y = (safe_region.bottom() - draw_h)
        .max(safe_region.y)
        .round();
    (Rect::new(x, y, draw_w, draw_h), scale)
}

pub(crate) trait GaugeDrawSink {
    fn image(&mut self, sprite_id: HudSprite, rect: [f32; 4], alpha: f32);
    fn image_mirrored_h(&mut self, sprite_id: HudSprite, rect: [f32; 4], alpha: f32);
    fn image_rotated(&mut self, sprite_id: HudSprite, rect: [f32; 4], radians: f32, alpha: f32);
    fn clipped_h_image(&mut self, sprite_id: HudSprite, rect: [f32; 4], fill_frac: f32, alpha: f32);
    fn nine_grid_h(&mut self, sprite_id: HudSprite, rect: [f32; 4], mx: f32, fill_frac: f32);
    fn number(&mut self, center: [f32; 2], height: f32, text: &str, tint: [f32; 4]);
}

struct ImGuiPainter<'a, 'ui> {
    ui: &'ui Ui,
    dl: &'a DrawListMut<'ui>,
    atlas: &'a PackedHudAtlas,
    texture: TextureId,
    origin: [f32; 2],
    scale: f32,
}

impl ImGuiPainter<'_, '_> {
    fn pt(&self, x: f32, y: f32) -> [f32; 2] {
        [
            self.origin[0] + x * self.scale,
            self.origin[1] + y * self.scale,
        ]
    }

    fn uv_of(&self, sprite_id: HudSprite) -> Option<SpriteUv> {
        self.atlas.sprite_uv(sprite_id)
    }
}

impl GaugeDrawSink for ImGuiPainter<'_, '_> {
    fn image(&mut self, sprite_id: HudSprite, rect: [f32; 4], alpha: f32) {
        if alpha <= 0.005 {
            return;
        }
        let Some(uv) = self.uv_of(sprite_id) else {
            return;
        };
        let [x, y, w, h] = rect;
        self.dl
            .add_image(self.texture, self.pt(x, y), self.pt(x + w, y + h))
            .uv_min(uv.uv0)
            .uv_max(uv.uv1)
            .col([1.0, 1.0, 1.0, alpha.clamp(0.0, 1.0)])
            .build();
    }

    fn image_mirrored_h(&mut self, sprite_id: HudSprite, rect: [f32; 4], alpha: f32) {
        if alpha <= 0.005 {
            return;
        }
        let Some(uv) = self.uv_of(sprite_id) else {
            return;
        };
        let [x, y, w, h] = rect;
        let half_w = w * 0.5;
        let col = [1.0, 1.0, 1.0, alpha.clamp(0.0, 1.0)];
        // Left half: outer edge (u0) -> center seam (u1).
        self.dl
            .add_image(self.texture, self.pt(x, y), self.pt(x + half_w, y + h))
            .uv_min(uv.uv0)
            .uv_max(uv.uv1)
            .col(col)
            .build();
        // Right half: center seam (u1) -> outer edge (u0).
        self.dl
            .add_image(
                self.texture,
                self.pt(x + half_w, y),
                self.pt(x + w, y + h),
            )
            .uv_min([uv.uv1[0], uv.uv0[1]])
            .uv_max([uv.uv0[0], uv.uv1[1]])
            .col(col)
            .build();
    }

    fn image_rotated(&mut self, sprite_id: HudSprite, rect: [f32; 4], radians: f32, alpha: f32) {
        if alpha <= 0.005 {
            return;
        }
        let Some(uv) = self.uv_of(sprite_id) else {
            return;
        };
        let [x, y, w, h] = rect;
        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        let (sin, cos) = radians.sin_cos();
        let hw = w * 0.5;
        let hh = h * 0.5;
        let rot = |dx: f32, dy: f32| self.pt(cx + dx * cos - dy * sin, cy + dx * sin + dy * cos);
        self.dl
            .add_image_quad(
                self.texture,
                rot(-hw, -hh),
                rot(hw, -hh),
                rot(hw, hh),
                rot(-hw, hh),
            )
            .uv(
                uv.uv0,
                [uv.uv1[0], uv.uv0[1]],
                uv.uv1,
                [uv.uv0[0], uv.uv1[1]],
            )
            .col([1.0, 1.0, 1.0, alpha.clamp(0.0, 1.0)])
            .build();
    }

    fn clipped_h_image(
        &mut self,
        sprite_id: HudSprite,
        rect: [f32; 4],
        fill_frac: f32,
        alpha: f32,
    ) {
        let f = fill_frac.clamp(0.0, 1.0);
        if f <= 0.002 || alpha <= 0.005 {
            return;
        }
        let Some(uv) = self.uv_of(sprite_id) else {
            return;
        };
        let [x, y, w, h] = rect;
        let fill_w = w * f;
        let u1 = uv.uv0[0] + (uv.uv1[0] - uv.uv0[0]) * f;
        self.dl
            .add_image(self.texture, self.pt(x, y), self.pt(x + fill_w, y + h))
            .uv_min(uv.uv0)
            .uv_max([u1, uv.uv1[1]])
            .col([1.0, 1.0, 1.0, alpha.clamp(0.0, 1.0)])
            .build();
    }

    fn nine_grid_h(&mut self, sprite_id: HudSprite, rect: [f32; 4], mx: f32, fill_frac: f32) {
        let f = fill_frac.clamp(0.0, 1.0);
        if f <= 0.002 {
            return;
        }
        let Some(uv) = self.uv_of(sprite_id) else {
            return;
        };
        let [x, y, w, h] = rect;
        let filled_w = w * f;
        let tex_w = (uv.width as f32 / 2.0).max(1.0);
        let dest = [0.0, mx, (w - mx).max(mx), w];
        let src = [0.0, mx, (tex_w - mx).max(mx), tex_w];
        for i in 0..3 {
            let seg_w = dest[i + 1] - dest[i];
            let right = filled_w.min(dest[i + 1]);
            if seg_w <= 0.0 || right <= dest[i] {
                continue;
            }
            let u = |s: f32| uv.uv0[0] + (uv.uv1[0] - uv.uv0[0]) * s / tex_w;
            let s_right = src[i] + (src[i + 1] - src[i]) * (right - dest[i]) / seg_w;
            self.dl
                .add_image(
                    self.texture,
                    self.pt(x + dest[i], y),
                    self.pt(x + right, y + h),
                )
                .uv_min([u(src[i]), uv.uv0[1]])
                .uv_max([u(s_right), uv.uv1[1]])
                .build();
        }
    }

    fn number(&mut self, center: [f32; 2], height: f32, text: &str, tint: [f32; 4]) {
        let font = &self.atlas.gauge_num_font;
        if font.line_height <= 1.0 || !text.chars().all(|ch| font.glyphs.contains_key(&ch)) {
            let [w, h] = self.ui.calc_text_size(text);
            let [cx, cy] = self.pt(center[0], center[1]);
            draw_shadowed_text(self.dl, [cx - w * 0.5, cy - h * 0.5], tint, text);
            return;
        }
        let scale = height * self.scale / font.line_height;
        let width: f32 = text.chars().map(|ch| font.glyphs[&ch].advance_px).sum();
        let [cx, cy] = self.pt(center[0], center[1]);
        for edge in [true, false] {
            let mut x = cx - width * scale * 0.5;
            for ch in text.chars() {
                let glyph = font.glyphs[&ch];
                let pad = if edge { glyph.pad_px } else { 0.0 };
                let left = x + (glyph.draw_x_nudge - pad) * scale;
                let top = cy - (glyph.glyph_h * 0.5 + pad) * scale;
                let right = left + (glyph.glyph_w + pad * 2.0) * scale;
                let bottom = top + (glyph.glyph_h + pad * 2.0) * scale;
                let uv = if edge { glyph.edge_uv } else { glyph.fill_uv };
                let col = if edge {
                    [0.06, 0.03, 0.08, tint[3]]
                } else {
                    tint
                };
                self.dl
                    .add_image(self.texture, [left, top], [right, bottom])
                    .uv_min(uv.uv0)
                    .uv_max(uv.uv1)
                    .col(col)
                    .build();
                x += glyph.advance_px * scale;
            }
        }
    }
}

pub(crate) fn emit_dual_gauge<S: GaugeDrawSink>(
    sink: &mut S,
    snap: &DarkKnightHudSnapshot,
    simple: bool,
    time_secs: f32,
) {
    if simple {
        emit_simple(sink, snap);
    } else {
        emit_standard(sink, snap, time_secs);
    }
}

fn emit_standard<S: GaugeDrawSink>(
    sink: &mut S,
    snap: &DarkKnightHudSnapshot,
    time_secs: f32,
) {
    let pulse = 0.5 + 0.5 * (time_secs * 3.2).sin();
    let darkside_secs = snap.darkside_remaining_ms.div_ceil(1000).min(60);
    let shadow_secs = snap.living_shadow_remaining_ms.div_ceil(1000).min(20);
    let blood = snap.blood.min(100);
    let blood_frac = f32::from(blood) / 100.0;

    // --- Top cluster: JobHudDRK1 Standard (`139x138` SD centered at ox=84, oy=0) ---
    let d1x = 84.0;
    let d1y = 0.0;
    // 1. N[17]: Living Shadow (弗雷) left wing + countdown when summoned
    if shadow_secs > 0 {
        sink.image(
            variant(VAR_DRK1_SHADOW_WING),
            [d1x - 2.0, d1y - 2.0, 88.0, 124.0],
            0.94,
        );
        sink.number(
            [d1x + 19.0, d1y + 43.0],
            19.0,
            &shadow_secs.to_string(),
            [0.92, 0.78, 1.0, 1.0],
        );
    }
    // 2. N[9] Darkside crest (strict bottom-to-top: N[16] back orb -> N[14] baseplate ->
    //    N[13] energy blade -> N[12]/N[11] flame -> N[8] crimson sheen -> N[10] timer)
    let bx = d1x + 15.0;
    let by = d1y + 2.0;
    if darkside_secs > 0 {
        sink.image(
            sprite(PART_DRK1_DS_ORB),
            [bx + 32.0, by + 48.0, 48.0, 48.0],
            0.35 + 0.25 * pulse,
        );
    }
    sink.image(sprite(PART_DRK1_DS_BASE), [bx, by, 124.0, 136.0], 1.0);
    if darkside_secs > 0 {
        let strength = (snap.darkside_remaining_ms as f32 / 15_000.0).clamp(0.45, 1.0);
        sink.image(
            sprite(PART_DRK1_DS_BLADE),
            [bx + 9.0, by, 100.0, 136.0],
            strength,
        );
        sink.image(
            sprite(PART_DRK1_DS_FLAME),
            [bx + 16.0, by + 28.0, 84.0, 76.0],
            0.48 + 0.28 * pulse,
        );
        sink.image(
            variant(VAR_DRK1_BLADE_GLOW),
            [d1x + 24.0, d1y + 2.0, 100.0, 136.0],
            (0.45 + 0.25 * pulse) * strength,
        );
    }
    let ds_tint = if darkside_secs > 0 {
        [1.0, 0.88, 0.96, 1.0]
    } else {
        [0.58, 0.56, 0.62, 0.82]
    };
    sink.number([bx + 61.0, by + 40.0], 20.0, &darkside_secs.to_string(), ds_tint);

    // 3. N[3]->N[4]: Dark Arts gem (`N[7]` mirrored socket -> `N[6]` lit crimson-purple gem -> `N[5]` flame)
    let dax = d1x + 68.0;
    let day = d1y + 66.0;
    sink.image_mirrored_h(sprite(PART_DRK1_DA_SOCKET), [dax, day, 56.0, 72.0], 1.0);
    if snap.dark_arts_active {
        sink.image_mirrored_h(variant(VAR_DRK1_DA_GEM_LIT), [dax, day, 56.0, 64.0], 1.0);
        sink.image(
            sprite(PART_DRK1_DA_FLAME),
            [dax + 10.0, day + 4.0, 36.0, 60.0],
            0.55 + 0.30 * pulse,
        );
    }

    // --- Bottom cluster: JobHudDRK0 Standard (`308x88` SD at ox=0, oy=118) ---
    let d0y = 118.0;
    let bar_rect = [87.0, d0y + 31.0, 173.0, 16.0];
    // 1. N[13] Comp[1001] (bottom-to-top: N[6] track -> N[5]/N[4] fill -> N[3] glow -> N[2] frame)
    sink.image(sprite(PART_DRK0_BAR_TRACK), bar_rect, 1.0);
    if blood_frac > 0.0 {
        let fill = if blood >= 50 {
            variant(VAR_DRK0_FILL_HIGH)
        } else {
            variant(VAR_DRK0_FILL_LOW)
        };
        sink.clipped_h_image(fill, bar_rect, blood_frac, 1.0);
        if blood >= 50 {
            sink.clipped_h_image(
                variant(VAR_DRK0_GLOW),
                bar_rect,
                blood_frac,
                0.42 + 0.28 * pulse,
            );
        }
    }
    sink.image(sprite(PART_DRK0_BAR_FRAME), [67.0, d0y - 5.0, 228.0, 88.0], 1.0);

    // 2. N[10]: High-blood aura overlays (N[12] blue -> N[11] crimson)
    if blood >= 50 {
        sink.image(
            variant(VAR_DRK0_AURA_BLUE),
            [75.0, d0y + 10.0, 204.0, 60.0],
            0.20 + 0.14 * pulse,
        );
        sink.image(
            variant(VAR_DRK0_AURA_RED),
            [51.0, d0y + 5.0, 276.0, 68.0],
            0.28 + 0.18 * pulse,
        );
    }

    // 3. N[4]: Left Grit crest (N[9] frame -> N[8] rotating Grit ring -> N[7] emblem)
    sink.image(sprite(PART_DRK0_CREST_FRAME), [-2.0, d0y - 5.0, 96.0, 88.0], 1.0);
    if snap.grit_active {
        sink.image_rotated(
            variant(VAR_DRK0_GRIT_RING),
            [-8.0, d0y - 12.0, 100.0, 100.0],
            time_secs * 0.9,
            0.78 + 0.18 * pulse,
        );
    }
    let grit_emblem = if snap.grit_active {
        sprite(PART_DRK0_GRIT_ON)
    } else {
        sprite(PART_DRK0_GRIT_OFF)
    };
    sink.image(grit_emblem, [15.0, d0y + 13.0, 56.0, 56.0], 1.0);

    // 4. N[3]: Topmost Blood numeric readout (`0..=100`)
    let blood_tint = if blood >= 50 {
        [1.0, 0.88, 0.88, 1.0]
    } else {
        [1.0, 1.0, 1.0, 1.0]
    };
    sink.number([43.0, d0y + 41.0], 21.0, &blood.to_string(), blood_tint);
}

fn emit_simple<S: GaugeDrawSink>(sink: &mut S, snap: &DarkKnightHudSnapshot) {
    let darkside_secs = snap.darkside_remaining_ms.div_ceil(1000).min(60);
    let darkside_frac = (snap.darkside_remaining_ms as f32 / 60_000.0).clamp(0.0, 1.0);
    let shadow_secs = snap.living_shadow_remaining_ms.div_ceil(1000).min(20);
    let blood = snap.blood.min(100);
    let blood_frac = f32::from(blood) / 100.0;

    // --- Top cluster: JobHudDRK1 Simple (`160x76` SD at x=28, y=0) ---
    let ox = 28.0;
    if shadow_secs > 0 {
        sink.nine_grid_h(sprite(PART_NUM_BG), [ox + 18.0, 0.0, 64.0, 40.0], 12.0, 1.0);
        sink.image(sprite(PART_DRK1_SIMPLE_SHADOW), [ox, 6.0, 28.0, 32.0], 1.0);
        sink.number(
            [ox + 50.0, 20.0],
            17.0,
            &shadow_secs.to_string(),
            [0.94, 0.80, 1.0, 1.0],
        );
    }
    // Darkside bar: track -> fill -> frame
    sink.image(sprite(PART_PG_TRACK), [ox, 30.0, 160.0, 20.0], 1.0);
    if darkside_frac > 0.0 {
        sink.nine_grid_h(variant(VAR_PG_DARKSIDE), [ox, 30.0, 160.0, 20.0], 6.0, darkside_frac);
    }
    sink.image(sprite(PART_PG_FRAME), [ox, 30.0, 160.0, 20.0], 1.0);
    sink.nine_grid_h(sprite(PART_NUM_BG), [ox + 112.0, 36.0, 47.0, 40.0], 12.0, 1.0);
    sink.number(
        [ox + 135.5, 56.0],
        18.0,
        &darkside_secs.to_string(),
        [1.0, 1.0, 1.0, 1.0],
    );
    // Dark Arts simple orb: socket -> lit orb
    sink.image(sprite(PART_SIMPLE_SOCKET), [ox + 2.0, 38.0, 32.0, 32.0], 1.0);
    if snap.dark_arts_active {
        sink.image(variant(VAR_SIMPLE_DA_ORB), [ox + 2.0, 38.0, 32.0, 32.0], 1.0);
    }

    // --- Bottom cluster: JobHudDRK0 Simple (`188x46` SD at x=0, y=76) ---
    let oy = 76.0;
    sink.image(
        sprite(PART_DRK0_SIMPLE_GRIT),
        [0.0, oy, 28.0, 28.0],
        if snap.grit_active { 1.0 } else { 0.25 },
    );
    sink.image(sprite(PART_PG_TRACK), [28.0, oy + 4.0, 160.0, 20.0], 1.0);
    if blood_frac > 0.0 {
        let fill = if blood >= 50 {
            variant(VAR_PG_BLOOD_HIGH)
        } else {
            variant(VAR_PG_BLOOD_LOW)
        };
        sink.nine_grid_h(fill, [28.0, oy + 4.0, 160.0, 20.0], 6.0, blood_frac);
    }
    sink.image(sprite(PART_PG_FRAME), [28.0, oy + 4.0, 160.0, 20.0], 1.0);
    sink.nine_grid_h(sprite(PART_NUM_BG), [140.0, oy + 10.0, 47.0, 40.0], 12.0, 1.0);
    sink.number(
        [163.5, oy + 30.0],
        18.0,
        &blood.to_string(),
        [1.0, 1.0, 1.0, 1.0],
    );
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw(
    ui: &Ui,
    dl: &DrawListMut<'_>,
    atlas: &PackedHudAtlas,
    texture: TextureId,
    safe_region: Rect,
    quick_item_bar: Rect,
    hud_scale: f32,
    snap: &DarkKnightHudSnapshot,
    simple: bool,
    time_secs: f32,
) {
    let (draw_rect, scale) = compute_gauge_rect(safe_region, quick_item_bar, hud_scale, simple);
    let mut painter = ImGuiPainter {
        ui,
        dl,
        atlas,
        texture,
        origin: [draw_rect.x, draw_rect.y],
        scale,
    };
    emit_dual_gauge(&mut painter, snap, simple, time_secs);
}
