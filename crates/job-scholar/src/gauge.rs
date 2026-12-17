//! Authentic 1:1 CN FFXIV `JobHudSCH0.uld` (Aetherflow 0-3 stacks) + `JobHudSCH1.uld`
//! (Faerie Gauge 0-100 & Dissipation/Seraph timer) dual gauges.
//!
//! Reverse-engineered directly from local CN SqPack `ui/uld/JobHudSCH0.uld` and
//! `ui/uld/JobHudSCH1.uld`:
//! - Single static `PackedHudAtlas` (`hud_uploads == 1`), zero per-frame texture uploads.
//! - Strict `WDHD` bottom-to-top sibling draw order:
//!   * `JobHudSCH0` Standard: `N[6]` ornate baseplate (`part 0`) -> `N[5..3]` 3 Aetherflow gems
//!     (`Comp[1001]`: `N[6]` gem `part 1` -> `N[5]` breathing aura `part 2` -> `N[2]` gain flash `part 4`).
//!   * `JobHudSCH0` Simple: `N[10..8]` 3 `Comp[1002]` dots (`N[4]` socket `part 0` -> `N[3]` tinted orb `part 1`).
//!   * `JobHudSCH1` Standard: `N[25]` dimmed emblem (dissipated) -> `N[24]` ornate frame (`part 0`) ->
//!     `N[23]` / `N[22]` horizontal Faerie Gauge fill (`part 2`) -> `N[15]`/`N[21]` glass overlay (`part 1`) ->
//!     `N[14]` lit faerie emblem (`part 4`) -> `N[7]` high-gauge glow -> `N[16]` Dissipation timer -> `N[4]` value text.
//!   * `JobHudSCH1` Simple: `N[32]` `Comp[1001]` `Parameter_Gauge` (`N[7]` track -> `N[4]` tinted fill -> `N[2]` frame) ->
//!     `N[31]` `JobHudNumBg` + value text -> `N[28]` Dissipation timer (`N[30]` `JobHudNumBg` + `N[29]` mini icon).

use er_ffxiv_core::ffxiv_assets::{
    HudColorCrop, HudSheetCrops, HudSprite, PackedHudAtlas, SpriteUv, TexCropSpec,
};
use er_ffxiv_core::hud::draw_shadowed_text;
use er_ffxiv_core::hud::layout::Rect;
use imgui::{DrawListMut, TextureId, Ui};

use crate::state::ScholarGaugeSnapshot;

// Disjoint custom sprite namespace (status icons use Status.exd IDs < 10_000).
const SPRITE_BASE: u32 = 50_000;
const VARIANT_BASE: u32 = 51_000;

pub(crate) const PART_SCH0_BASE: u32 = 0;
pub(crate) const PART_SCH0_GEM: u32 = 1;
pub(crate) const PART_SCH0_AURA: u32 = 2;
pub(crate) const PART_SCH0_FLASH: u32 = 4;
pub(crate) const PART_SIMPLE_SOCKET: u32 = 10;
pub(crate) const PART_SIMPLE_GEM: u32 = 11;
pub(crate) const PART_SCH1_FRAME: u32 = 20;
pub(crate) const PART_SCH1_BAR_OVERLAY: u32 = 21;
pub(crate) const PART_SCH1_BAR_FILL: u32 = 22;
#[cfg(test)]
pub(crate) const PART_SCH1_SERAPH_AURA: u32 = 23;
pub(crate) const PART_SCH1_FAERIE: u32 = 24;
pub(crate) const PART_SCH1_AURA: u32 = 28;
#[cfg(test)]
pub(crate) const PART_SCH1_SERAPH_WING: u32 = 29;
pub(crate) const PART_SCH1_SERAPH_BLUE_WING: u32 = 30;
pub(crate) const PART_SCH1_SERAPH_CREST: u32 = 32;
pub(crate) const PART_SCH1_SIMPLE_ICON: u32 = 34;
pub(crate) const PART_NUM_BG: u32 = 40;
pub(crate) const PART_PG_FRAME: u32 = 50;
pub(crate) const PART_PG_FILL: u32 = 52;
pub(crate) const PART_PG_TRACK: u32 = 55;

// Baked ULD `TLHD`/`WDHD` signed RGB tint variants (mul_rgb[0..3], add_rgb[3..6]).
const VAR_SIMPLE_GEM_EMERALD: u32 = 0;
const VAR_SCH1_FRAME_DIM: u32 = 1;
const VAR_SCH1_FILL_PRIMARY: u32 = 2;
const VAR_SCH1_FILL_TRAIL: u32 = 3;
const VAR_SCH1_OVERLAY_DIM: u32 = 4;
const VAR_SCH1_OVERLAY_IDLE: u32 = 5;
const VAR_SCH1_OVERLAY_GLOW: u32 = 6;
const VAR_SCH1_FAERIE_DIM: u32 = 7;
const VAR_PG_FILL_DORMANT: u32 = 8;
const VAR_PG_FILL_ACTIVE: u32 = 9;
const VAR_PG_FILL_FULL: u32 = 10;
pub(crate) const VAR_PG_FILL_DISSIPATE: u32 = 11;
pub(crate) const VAR_SCH1_OVERLAY_SERAPH: u32 = 12;
pub(crate) const VAR_PG_FILL_SERAPH: u32 = 13;

const fn sprite(part: u32) -> HudSprite {
    HudSprite::Custom(SPRITE_BASE + part)
}

const fn variant(idx: u32) -> HudSprite {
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

const SCH0_CROPS: &[TexCropSpec] = &[
    crop(PART_SCH0_BASE, 0, 0, 152, 76),
    crop(PART_SCH0_GEM, 0, 76, 44, 44),
    crop(PART_SCH0_AURA, 44, 76, 40, 52),
    crop(PART_SCH0_FLASH, 84, 76, 44, 32),
];

const SIMPLE_STACK_CROPS: &[TexCropSpec] = &[
    crop(PART_SIMPLE_SOCKET, 0, 0, 32, 32),
    crop(PART_SIMPLE_GEM, 32, 0, 32, 32),
];

const SCH1_CROPS: &[TexCropSpec] = &[
    crop(PART_SCH1_FRAME, 0, 0, 248, 80),
    crop(PART_SCH1_BAR_OVERLAY, 3, 80, 174, 44),
    crop(PART_SCH1_BAR_FILL, 3, 124, 174, 44),
    crop(PART_SCH1_FAERIE, 0, 304, 68, 76),
    crop(PART_SCH1_AURA, 0, 236, 196, 68),
    crop(PART_SCH1_SERAPH_BLUE_WING, 244, 192, 76, 188),
    crop(PART_SCH1_SERAPH_CREST, 198, 264, 44, 80),
    crop(PART_SCH1_SIMPLE_ICON, 68, 332, 36, 36),
];

const NUM_BG_CROPS: &[TexCropSpec] = &[crop(PART_NUM_BG, 0, 0, 60, 40)];

const PARAM_GAUGE_CROPS: &[TexCropSpec] = &[
    crop(PART_PG_FRAME, 0, 0, 160, 20),
    crop(PART_PG_FILL, 0, 40, 160, 20),
    crop(PART_PG_TRACK, 0, 100, 160, 20),
];

pub(crate) const SHEETS: &[HudSheetCrops] = &[
    HudSheetCrops {
        tex_path: "ui/uld/JobHudSCH0_hr1.tex",
        crops: SCH0_CROPS,
        rgb_offsets: &[],
    },
    HudSheetCrops {
        tex_path: "ui/uld/JobHudSimple_StackA_hr1.tex",
        crops: SIMPLE_STACK_CROPS,
        rgb_offsets: &[],
    },
    HudSheetCrops {
        tex_path: "ui/uld/JobHudSCH1_hr1.tex",
        crops: SCH1_CROPS,
        rgb_offsets: &[],
    },
    HudSheetCrops {
        tex_path: "ui/uld/JobHudNumBg_hr1.tex",
        crops: NUM_BG_CROPS,
        rgb_offsets: &[],
    },
    HudSheetCrops {
        tex_path: "ui/uld/Parameter_Gauge_hr1.tex",
        crops: PARAM_GAUGE_CROPS,
        rgb_offsets: &[],
    },
];

pub(crate) const COLOR_CROPS: &[HudColorCrop] = &[
    // JobHudSCH0 Track[9]: emerald Aetherflow simple dot
    HudColorCrop {
        source: sprite(PART_SIMPLE_GEM),
        sprite: variant(VAR_SIMPLE_GEM_EMERALD),
        color: [90, 100, 100, -50, 100, 0],
    },
    // JobHudSCH1 Track[28] f52: muted frame when faerie is dissipated
    HudColorCrop {
        source: sprite(PART_SCH1_FRAME),
        sprite: variant(VAR_SCH1_FRAME_DIM),
        color: [80, 80, 100, 20, 10, 50],
    },
    // JobHudSCH1 N[22]: primary warm-bright Faerie Gauge bar fill
    HudColorCrop {
        source: sprite(PART_SCH1_BAR_FILL),
        sprite: variant(VAR_SCH1_FILL_PRIMARY),
        color: [100, 100, 100, 161, 100, 48],
    },
    // JobHudSCH1 N[23]: secondary Faerie Gauge bar trail
    HudColorCrop {
        source: sprite(PART_SCH1_BAR_FILL),
        sprite: variant(VAR_SCH1_FILL_TRAIL),
        color: [100, 100, 100, 50, -50, 10],
    },
    // JobHudSCH1 N[21] Track[25] f52: dimmed overlay when dissipated
    HudColorCrop {
        source: sprite(PART_SCH1_BAR_OVERLAY),
        sprite: variant(VAR_SCH1_OVERLAY_DIM),
        color: [50, 50, 50, 0, 0, 0],
    },
    // JobHudSCH1 N[15] Track[19] f1: calm overlay when idle
    HudColorCrop {
        source: sprite(PART_SCH1_BAR_OVERLAY),
        sprite: variant(VAR_SCH1_OVERLAY_IDLE),
        color: [80, 80, 80, -50, -20, -30],
    },
    // JobHudSCH1 N[7]: high-gauge icy-cyan sheen overlay
    HudColorCrop {
        source: sprite(PART_SCH1_BAR_OVERLAY),
        sprite: variant(VAR_SCH1_OVERLAY_GLOW),
        color: [100, 100, 100, -50, -50, 200],
    },
    // JobHudSCH1 N[25] Track[29] f52: dimmed faerie emblem when dissipated
    HudColorCrop {
        source: sprite(PART_SCH1_FAERIE),
        sprite: variant(VAR_SCH1_FAERIE_DIM),
        color: [80, 80, 100, 20, 10, 50],
    },
    // JobHudSCH1 N[20] Track[24] f26..74: Seraph blue-white bar sheen overlay
    HudColorCrop {
        source: sprite(PART_SCH1_BAR_OVERLAY),
        sprite: variant(VAR_SCH1_OVERLAY_SERAPH),
        color: [100, 100, 100, 30, 30, 60],
    },
    // JobHudSCH1 Comp[1001] Track[3] simple gauge fills:
    // f1..10 dormant, f11..20 active, f21..30 full, f31..40 Seraph ice-white, f41..50 Dissipate dim gray
    HudColorCrop {
        source: sprite(PART_PG_FILL),
        sprite: variant(VAR_PG_FILL_DORMANT),
        color: [80, 80, 80, 0, 20, 20],
    },
    HudColorCrop {
        source: sprite(PART_PG_FILL),
        sprite: variant(VAR_PG_FILL_ACTIVE),
        color: [80, 80, 40, -80, 50, 90],
    },
    HudColorCrop {
        source: sprite(PART_PG_FILL),
        sprite: variant(VAR_PG_FILL_FULL),
        color: [100, 100, 100, 100, 120, -20],
    },
    HudColorCrop {
        source: sprite(PART_PG_FILL),
        sprite: variant(VAR_PG_FILL_SERAPH),
        color: [20, 100, 100, 200, 200, 200],
    },
    HudColorCrop {
        source: sprite(PART_PG_FILL),
        sprite: variant(VAR_PG_FILL_DISSIPATE),
        color: [100, 100, 100, -20, -20, -20],
    },
];

/// Combined SD canvas sizes (`JobHudSCH1` stacked cleanly above `JobHudSCH0`, mirroring CN default layout).
const STANDARD_SIZE: [f32; 2] = [248.0, 170.0];
const SIMPLE_SIZE: [f32; 2] = [160.0, 110.0];

/// Compute the rendered screen rect and uniform ULD scale anchored directly above `quick_item_bar`
/// and strictly clamped inside `safe_region` (zero overlap with compass, hotbars, or micro-menu).
pub(crate) fn compute_gauge_rect(
    safe_region: Rect,
    quick_item_bar: Rect,
    hud_scale: f32,
    simple: bool,
) -> (Rect, f32) {
    let size = if simple { SIMPLE_SIZE } else { STANDARD_SIZE };
    let target_mul = if simple { 1.48f32 } else { 1.24f32 };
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

/// Abstract draw sink enabling deterministic unit tests of `WDHD` bottom-to-top sibling order.
pub(crate) trait GaugeDrawSink {
    fn image(&mut self, sprite_id: HudSprite, rect: [f32; 4], alpha: f32);
    fn image_quad(&mut self, sprite_id: HudSprite, corners: [[f32; 2]; 4], alpha: f32);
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

    fn image_quad(&mut self, sprite_id: HudSprite, corners: [[f32; 2]; 4], alpha: f32) {
        let Some(uv) = self.uv_of(sprite_id) else { return };
        let [a, b, c, d] = corners.map(|[x, y]| self.pt(x, y));
        self.dl
            .add_image_quad(self.texture, a, b, c, d)
            .uv(uv.uv0, [uv.uv1[0], uv.uv0[1]], uv.uv1, [uv.uv0[0], uv.uv1[1]])
            .col([1.0, 1.0, 1.0, alpha])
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
                let col = if edge { [0.06, 0.08, 0.10, tint[3]] } else { tint };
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

/// Emit both `JobHudSCH1` (Faerie Gauge + Dissipation timer) and `JobHudSCH0` (Aetherflow 0-3 stacks)
/// in strict native `WDHD` bottom-to-top sibling order.
pub(crate) fn emit_dual_gauge<S: GaugeDrawSink>(
    sink: &mut S,
    snap: &ScholarGaugeSnapshot,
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
    snap: &ScholarGaugeSnapshot,
    time_secs: f32,
) {
    let faerie_frac = (f32::from(snap.faerie_gauge.min(100)) / 100.0).clamp(0.0, 1.0);
    let inactive = !snap.fairy_summoned || snap.faerie_suppressed;
    let seraph = snap.seraph_remaining_ms > 0;
    let pulse = 0.5 + 0.5 * (time_secs * 3.0).sin();

    // --- Top cluster: JobHudSCH1 Standard (`N[2]`, 248x96 SD at (0, 0)) ---
    // 1. N[25] (bottommost): dimmed faerie emblem when dissipated
    if inactive {
        sink.image(variant(VAR_SCH1_FAERIE_DIM), [5.0, 1.0, 68.0, 76.0], 0.85);
    }
    // 2. N[24]: Main ornate frame & recessed baseplate (`part 0` at (0, 19) 248x80)
    let frame_sprite = if inactive {
        variant(VAR_SCH1_FRAME_DIM)
    } else {
        sprite(PART_SCH1_FRAME)
    };
    sink.image(frame_sprite, [0.0, 19.0, 248.0, 80.0], 1.0);

    // 3. N[23] & N[22]: Horizontal Faerie Gauge fill (`part 2` at (50, 28) 174x44)
    //    Active fill spans the inner meter trough cleanly left-to-right.
    if faerie_frac > 0.0 {
        let fill_sprite = if inactive {
            variant(VAR_SCH1_FILL_TRAIL)
        } else {
            variant(VAR_SCH1_FILL_PRIMARY)
        };
        sink.clipped_h_image(fill_sprite, [50.0, 28.0, 174.0, 44.0], faerie_frac, 1.0);
    }

    // 4. Bar glass/bezel rim OVER the fill (`part 1` at (50, 28) 174x44)
    //    In Seraph state (`TL[13]` f26..74), `N[9]` (green faerie container) is hidden (`alpha=0`)
    //    and `N[8]` renders bottom-to-top: `N[20]` blue-white overlay -> `N[19]` blue-silver wing
    //    frame (`part=10`) -> `N[18]` silver-blue crest (`part=12`) -> `N[16]` countdown.
    if inactive {
        sink.image(variant(VAR_SCH1_OVERLAY_DIM), [50.0, 28.0, 174.0, 44.0], 0.45);
    } else if seraph {
        // N[20] (TL[24]): `part=1` (50, 28, 174x44) mul=(100,100,100) add=(+30,+30,+60)
        sink.image(variant(VAR_SCH1_OVERLAY_SERAPH), [50.0, 28.0, 174.0, 44.0], 1.0);
        // N[19] (TL[23]): `part=10` (244,192,76x188) at (16, 80) rotated -90 deg about (0, 0)
        sink.image_quad(
            sprite(PART_SCH1_SERAPH_BLUE_WING),
            [[16.0, 80.0], [16.0, 4.0], [204.0, 4.0], [204.0, 80.0]],
            1.0,
        );
        // N[18] (TL[22]): `part=12` (198,264,44x80) at (3, 94) rotated -90 deg about (0, 0)
        sink.image_quad(
            sprite(PART_SCH1_SERAPH_CREST),
            [[3.0, 94.0], [3.0, 50.0], [83.0, 50.0], [83.0, 94.0]],
            1.0,
        );
    } else {
        if snap.faerie_gauge >= 50 || snap.union_active {
            sink.image(
                variant(VAR_SCH1_OVERLAY_GLOW),
                [50.0, 28.0, 174.0, 44.0],
                0.22 + 0.16 * pulse,
            );
        } else {
            sink.image(variant(VAR_SCH1_OVERLAY_IDLE), [50.0, 28.0, 174.0, 44.0], 0.30);
        }
        // N[8] -> N[9] -> N[14]: Active lit Faerie emblem on the left (`part 4` at (5, 1) 68x76)
        sink.image(sprite(PART_SCH1_FAERIE), [5.0, 1.0, 68.0, 76.0], 1.0);
        if snap.faerie_gauge >= 50 || snap.union_active {
            sink.image(
                sprite(PART_SCH1_AURA),
                [15.0, 5.0, 196.0, 68.0],
                0.28 + 0.18 * pulse,
            );
        }
    }

    // 6. N[16]: Dissipation / Seraph countdown timer text at (108, 26, 40, 20)
    if let Some((seconds, tint)) = countdown(snap) {
        sink.number([128.0, 36.0], 19.0, &seconds.to_string(), tint);
    }

    // 7. N[3] -> N[4]: Faerie Gauge value readout (0..100) at (163, 58, 50, 20)
    let gauge_text = format!("{}", snap.faerie_gauge.min(100));
    sink.number([188.0, 68.0], 20.0, &gauge_text, [1.0, 1.0, 1.0, 1.0]);

    // --- Bottom cluster: JobHudSCH0 Standard (`N[2]`, 152x76 SD centered at (48, 94)) ---
    let ox = (STANDARD_SIZE[0] - 152.0) * 0.5;
    let oy = 94.0;
    // 1. N[6] (bottommost!): Ornate Aetherflow baseplate (`part 0` 152x76)
    sink.image(sprite(PART_SCH0_BASE), [ox, oy, 152.0, 76.0], 1.0);
    // 2. N[5], N[4], N[3]: 3 Aetherflow gems (`Comp[1001]` at x = 15, 53, 91; y = 15)
    let stacks = snap.aetherflow_stacks.min(3);
    for idx in 0..3u8 {
        if idx >= stacks {
            continue;
        }
        let gx = ox + 15.0 + f32::from(idx) * 38.0;
        let gy = oy + 15.0;
        // Comp[1001] bottom-to-top: N[6] gem (`part 1`) -> N[5] breathing flame aura (`part 2`)
        sink.image(sprite(PART_SCH0_GEM), [gx, gy, 44.0, 44.0], 1.0);
        let flame_alpha = 0.52 + 0.28 * (time_secs * 2.8 + f32::from(idx) * 1.1).sin().abs();
        sink.image(
            sprite(PART_SCH0_AURA),
            [gx + 2.0, gy - 6.0, 40.0, 52.0],
            flame_alpha,
        );
    }
}

fn emit_simple<S: GaugeDrawSink>(sink: &mut S, snap: &ScholarGaugeSnapshot) {
    let faerie_frac = (f32::from(snap.faerie_gauge.min(100)) / 100.0).clamp(0.0, 1.0);
    let inactive = !snap.fairy_summoned || snap.faerie_suppressed;

    // --- Top cluster: JobHudSCH1 Simple (`N[26]`, 160x76 SD at (0, 0)) ---
    // 1. N[32]: Comp[1001] `Parameter_Gauge` at (0, 30, 160, 20) bottom-to-top:
    //    N[7] dark track -> N[4] tinted fill -> N[2] bronze frame
    sink.image(sprite(PART_PG_TRACK), [0.0, 30.0, 160.0, 20.0], 1.0);
    if faerie_frac > 0.0 {
        let fill = if inactive {
            variant(VAR_PG_FILL_DISSIPATE)
        } else if snap.seraph_remaining_ms > 0 {
            variant(VAR_PG_FILL_SERAPH)
        } else if snap.faerie_gauge >= 100 {
            variant(VAR_PG_FILL_FULL)
        } else if snap.faerie_gauge >= 50 || snap.union_active {
            variant(VAR_PG_FILL_ACTIVE)
        } else {
            variant(VAR_PG_FILL_DORMANT)
        };
        sink.nine_grid_h(fill, [0.0, 30.0, 160.0, 20.0], 6.0, faerie_frac);
    }
    sink.image(sprite(PART_PG_FRAME), [0.0, 30.0, 160.0, 20.0], 1.0);

    // 2. N[31]: Comp[1002] `JobHudNumBg` + Faerie Gauge number at (112, 36, 47, 40)
    sink.nine_grid_h(sprite(PART_NUM_BG), [112.0, 36.0, 47.0, 40.0], 12.0, 1.0);
    let gauge_text = format!("{}", snap.faerie_gauge.min(100));
    sink.number([135.5, 56.0], 18.0, &gauge_text, [1.0, 1.0, 1.0, 1.0]);

    // 3. N[28]: Dissipation countdown badge at (0, 0, 88, 40) (N[30] NumBg -> N[29] mini icon)
    if let Some((seconds, tint)) = countdown(snap) {
        sink.nine_grid_h(sprite(PART_NUM_BG), [24.0, 0.0, 64.0, 40.0], 12.0, 1.0);
        sink.image(sprite(PART_SCH1_SIMPLE_ICON), [0.0, 4.0, 36.0, 36.0], 1.0);
        sink.number([56.0, 20.0], 17.0, &seconds.to_string(), tint);
    }

    // --- Bottom cluster: JobHudSCH0 Simple (`N[7]`, 68x32 SD centered at (46, 76)) ---
    let ox = (SIMPLE_SIZE[0] - 68.0) * 0.5;
    let oy = 76.0;
    let stacks = snap.aetherflow_stacks.min(3);
    for idx in 0..3u8 {
        let dx = ox + f32::from(idx) * 18.0;
        // Comp[1002] bottom-to-top: N[4] socket (`part 0`) -> N[3] emerald orb (`part 1`)
        sink.image(sprite(PART_SIMPLE_SOCKET), [dx, oy, 32.0, 32.0], 1.0);
        if idx < stacks {
            sink.image(variant(VAR_SIMPLE_GEM_EMERALD), [dx, oy, 32.0, 32.0], 1.0);
        }
    }
}

fn countdown(snap: &ScholarGaugeSnapshot) -> Option<(u32, [f32; 4])> {
    [
        (snap.seraph_remaining_ms, [0.76, 0.95, 1.0, 1.0]),
        (snap.dissipate_remaining_ms, [1.0, 0.90, 0.55, 1.0]),
        (snap.seraphism_remaining_ms, [0.76, 0.95, 1.0, 1.0]),
    ].into_iter().find(|(ms, _)| *ms > 0)
        .map(|(ms, tint)| (ms.div_ceil(1000), tint))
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
    snap: &ScholarGaugeSnapshot,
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
