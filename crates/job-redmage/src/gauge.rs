//! JobHudRDM0 standard and simple Balance Gauges. State drivers are documented in the W09b audit.

use std::collections::BTreeMap;
use std::path::Path;

use er_ffxiv_core::ffxiv_assets::{
    self, HudColorCrop, HudSheetCrops, HudSprite, PackedHudAtlas, SpriteUv, TexCropSpec,
};
use er_ffxiv_core::hud::draw_shadowed_text;
use imgui::{DrawListMut, TextureId, Ui};

use crate::gauge_timeline::{Pose, Timelines, IDENTITY_COLOR};
use crate::state::RdmHudSnapshot;

const ULD_PATH: &str = "ui/uld/JobHudRDM0.uld";
const ULD_FPS: f32 = 30.0;
const COMBO_MANA: u8 = 50;
const STACK_LEVEL: u32 = 68;
const STACK_ACCENT: [i16; 6] = [100, 100, 100, 150, 150, 150];
const CRYSTAL_DULL: [i16; 6] = [100, 100, 100, -30, -30, -30];
const SIMPLE_FILL_COLORS: [[i16; 6]; 2] =
    [[80, 80, 80, 150, 140, 140], [100, 100, 100, -40, -20, 120]];

const STANDARD: &[TexCropSpec] = &[
    crop(0, 0, 0, 116, 208),
    crop(1, 186, 3, 26, 124),
    crop(2, 212, 3, 26, 124),
    crop(3, 116, 0, 68, 144),
    crop(4, 0, 208, 40, 56),
    crop(5, 40, 208, 40, 56),
    crop(6, 116, 144, 40, 60),
    crop(7, 184, 132, 84, 188),
    crop(8, 125, 212, 24, 22),
    crop(9, 123, 234, 28, 20),
    crop(10, 148, 222, 14, 15),
    crop(11, 242, 3, 26, 124),
    crop(14, 81, 239, 30, 40),
    crop(15, 81, 279, 30, 40),
    crop(16, 0, 319, 117, 61),
    crop(17, 114, 258, 60, 60),
];
const STACKS: &[TexCropSpec] = &[crop(20, 0, 0, 32, 32), crop(21, 32, 0, 32, 32)];
const BARS: &[TexCropSpec] = &[
    crop(23, 0, 0, 160, 20),
    crop(25, 0, 40, 160, 20),
    crop(26, 0, 60, 160, 20),
    crop(27, 0, 80, 160, 20),
    crop(28, 0, 100, 160, 20),
];
const NUMBER_BG: &[TexCropSpec] = &[crop(29, 0, 0, 60, 40)];

pub(crate) const SHEETS: &[HudSheetCrops] = &[
    sheet("ui/uld/JobHudRDM0_hr1.tex", STANDARD),
    sheet("ui/uld/JobHudSimple_StackA_hr1.tex", STACKS),
    sheet("ui/uld/Parameter_Gauge_hr1.tex", BARS),
    sheet("ui/uld/JobHudNumBg_hr1.tex", NUMBER_BG),
];

const fn sheet(tex_path: &'static str, crops: &'static [TexCropSpec]) -> HudSheetCrops {
    HudSheetCrops {
        tex_path,
        crops,
        rgb_offsets: &[],
    }
}

const fn sprite(part: u32) -> HudSprite {
    HudSprite::Custom(220 + part)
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

// Client RVA 15bc47e, 15bc522. Rows are old state, columns are new state.
const CRYSTAL_LABELS: [[u16; 4]; 4] = [
    [101, 106, 113, 109],
    [101, 0, 108, 109],
    [0, 107, 0, 109],
    [112, 114, 113, 0],
];

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
enum Crystal {
    #[default]
    Balanced,
    Black,
    White,
    Ready,
}

impl Crystal {
    fn from_snapshot(snap: &RdmHudSnapshot) -> Self {
        if !snap.magicked_swordplay {
            let difference = i16::from(snap.black_mana) - i16::from(snap.white_mana);
            if difference > 30 {
                return Self::Black;
            }
            if difference < -30 {
                return Self::White;
            }
        }
        if combo_ready(snap) {
            Self::Ready
        } else {
            Self::Balanced
        }
    }
}

fn combo_ready(snap: &RdmHudSnapshot) -> bool {
    snap.black_mana.min(snap.white_mana) >= COMBO_MANA
}

fn average(snap: &RdmHudSnapshot) -> u32 {
    (u32::from(snap.black_mana) + u32::from(snap.white_mana)) / 2
}

fn elapsed_frames(seconds: f32) -> u32 {
    (seconds * ULD_FPS).max(0.0) as u32
}

#[derive(Default, Debug, Clone, Copy)]
struct Bar {
    mana: u8,
    current: i32,
    target: i32,
    difference: i32,
    delay: f32,
}

impl Bar {
    fn change(&mut self, mana: u8) {
        if mana == self.mana {
            return;
        }
        // Client RVA 15bc36c, 15bc378. A new gain/loss starts from the prior gauge value.
        self.current = i32::from(self.mana) * 124 / 100;
        self.target = i32::from(mana) * 124 / 100;
        self.difference = (self.target - self.current).abs();
        self.delay = if self.current < self.target {
            -0.05
        } else {
            -0.25
        };
        self.mana = mana;
    }

    fn advance(&mut self, dt: f32) {
        if self.current == self.target {
            return;
        }
        let previous = self.delay;
        self.delay += dt;
        if self.delay <= 0.0 {
            return;
        }
        let step = 1
            + (self.difference as f32 / 0.75 * dt.min(self.delay - previous.max(0.0))).max(0.0)
                as i32;
        self.current += (self.target - self.current).clamp(-step, step);
        if self.delay >= 0.75 {
            self.current = self.target;
        }
    }
}

#[derive(Default)]
pub(crate) struct GaugeMotion {
    crystal: Crystal,
    crystal_label: u16,
    crystal_age: f32,
    simple_crystal_age: f32,
    combo: bool,
    combo_age: f32,
    full_mana: bool,
    full_mana_age: f32,
    gain_age: Option<f32>,
    gain_mana: u32,
    stacks: u8,
    stack_age: [f32; 3],
    full_age: f32,
    bars: [Bar; 2],
}

impl GaugeMotion {
    pub(crate) fn reset(&mut self, snap: &RdmHudSnapshot) {
        *self = Self::default();
        self.crystal = Crystal::from_snapshot(snap);
        self.crystal_label = CRYSTAL_LABELS[0][self.crystal as usize];
        self.crystal_age = if self.crystal == Crystal::Ready {
            0.3
        } else {
            1.0
        };
        self.simple_crystal_age = 1.0;
        self.combo = combo_ready(snap);
        self.combo_age = 1.0;
        self.full_mana = average(snap) == 100;
        self.full_mana_age = 2.0;
        self.stacks = snap.mana_stacks.min(3);
        self.stack_age = [2.0; 3];
        for (bar, mana) in self.bars.iter_mut().zip([snap.white_mana, snap.black_mana]) {
            bar.change(mana);
            bar.current = bar.target;
        }
    }

    pub(crate) fn update(&mut self, dt: f32, snap: &RdmHudSnapshot) {
        let dt = dt.max(0.0);
        self.crystal_age += dt;
        self.simple_crystal_age += dt;
        self.combo_age += dt;
        self.full_mana_age += dt;
        self.full_age += dt;
        for age in &mut self.stack_age {
            *age += dt;
        }
        for bar in &mut self.bars {
            bar.advance(dt);
        }
        self.gain_age = self
            .gain_age
            .map(|age| age + dt)
            .filter(|age| elapsed_frames(*age) < 18);

        let crystal = Crystal::from_snapshot(snap);
        if self.crystal != crystal {
            if self.crystal == Crystal::Balanced {
                self.simple_crystal_age = 0.0;
            }
            self.crystal_label = CRYSTAL_LABELS[self.crystal as usize][crystal as usize];
            self.crystal = crystal;
            self.crystal_age = 0.0;
        }
        let combo = combo_ready(snap);
        if self.combo != combo {
            self.combo = combo;
            self.combo_age = 0.0;
        }
        let full_mana = average(snap) == 100;
        if full_mana != self.full_mana {
            self.full_mana = full_mana;
            self.full_mana_age = 0.0;
        }
        let stacks = snap.mana_stacks.min(3);
        if stacks != self.stacks {
            let first = usize::from(stacks.min(self.stacks));
            let last = usize::from(stacks.max(self.stacks));
            self.stack_age[first..last].fill(0.0);
            if stacks == 3 {
                self.full_age = 0.0;
            }
            self.stacks = stacks;
        }
        // Client RVA 15bc2a0 samples the old average when either value increases.
        let [white, black] = &mut self.bars;
        if snap.white_mana > white.mana || snap.black_mana > black.mana {
            self.gain_age = Some(0.0);
            self.gain_mana = ((u32::from(white.mana) + u32::from(black.mana)) / 2).max(1);
        }
        white.change(snap.white_mana);
        black.change(snap.black_mana);
    }

    fn crystal_frame(&self, timelines: &Timelines, snap: &RdmHudSnapshot) -> u32 {
        let age = elapsed_frames(self.crystal_age);
        let start = timelines.label(33, self.crystal_label).unwrap_or(1);
        let transition_len = match self.crystal_label {
            106 | 109 => 8,
            107 | 108 => 9,
            112 | 113 | 114 => 6,
            _ => 0,
        };
        if age < transition_len {
            return start + age;
        }

        let steady_age = age - transition_len;
        match self.crystal {
            Crystal::Balanced => 1 + steady_age.min(9),
            Crystal::Black => 21 + steady_age.min(9),
            Crystal::White => 11 + steady_age.min(9),
            Crystal::Ready if !self.full_mana => {
                31 + (average(snap) - u32::from(COMBO_MANA)).max(1)
            }
            Crystal::Ready => {
                let full_age = steady_age.min(elapsed_frames(self.full_mana_age));
                147 + full_age.min(8) + full_age.saturating_sub(8) % 33
            }
        }
    }
}

#[derive(Default)]
pub(crate) struct GaugeArt {
    timelines: Timelines,
    variants: BTreeMap<(u32, [i16; 6]), HudSprite>,
}

impl GaugeArt {
    pub(crate) fn load(root: &Path) -> Result<Self, String> {
        let raw = ffxiv_assets::read_local_uld(root, ULD_PATH)?;
        let timelines = Timelines::parse(&raw).ok_or("invalid JobHudRDM0 TLHD")?;
        if timelines.len() != 55 || timelines.label(33, 114) != Some(206) {
            return Err("unsupported JobHudRDM0 timeline layout".into());
        }
        let mut art = Self {
            timelines,
            variants: BTreeMap::new(),
        };
        // Bake keyframed signed RGB changes once, using the same HD crops and same HUD texture.
        for (part, track, first, last) in [
            (4, 36, 1, 214),
            (5, 35, 31, 214),
            (6, 34, 101, 146),
            (7, 41, 1, 20),
            (1, 37, 147, 187),
            (2, 38, 147, 187),
            (14, 4, 11, 44),
            (23, 54, 1, 28),
            (23, 55, 1, 28),
            (8, 27, 14, 28),
            (9, 28, 11, 28),
            (10, 29, 13, 28),
        ] {
            for frame in first..=last {
                if let Some(color) = art.timelines.sample(track, frame).color {
                    art.add_variant(part, color);
                }
            }
        }
        for (part, color) in [
            (4, CRYSTAL_DULL),
            (11, [100, 100, 100, 100, -20, -20]),
            (11, [100, 100, 100, 255, -100, -100]),
            (14, STACK_ACCENT),
            (15, [100, 100, 100, 0, 128, 0]),
        ] {
            art.add_variant(part, color);
        }
        for (i, base) in SIMPLE_FILL_COLORS.into_iter().enumerate() {
            let track = if i == 0 { 14 } else { 12 };
            for frame in 1..=60 {
                if let Some(color) = art.timelines.sample(track, frame).color {
                    art.add_variant(25, tint_fill(base, color));
                }
            }
        }
        // COHD 1004.3 contributes +18 to each channel. Its child uses TLHD 10
        // for the crystal/stack color, and its parent pulses with TLHD 8.
        for frame in [11, 21, 31] {
            for flash_frame in 11..=20 {
                art.add_variant(21, simple_crystal_color(&art.timelines, frame, flash_frame));
            }
        }
        Ok(art)
    }

    fn add_variant(&mut self, part: u32, color: [i16; 6]) {
        if color != IDENTITY_COLOR {
            let variant = HudSprite::Custom(1000 + self.variants.len() as u32);
            self.variants.entry((part, color)).or_insert(variant);
        }
    }

    pub(crate) fn color_crops(&self) -> Vec<HudColorCrop> {
        self.variants
            .iter()
            .map(|(&(part, color), &sprite_id)| HudColorCrop {
                source: sprite(part),
                sprite: sprite_id,
                color,
            })
            .collect()
    }

    fn sprite(&self, part: u32, color: [i16; 6]) -> HudSprite {
        self.variants
            .get(&(part, color))
            .copied()
            .unwrap_or_else(|| sprite(part))
    }
}

fn tint_fill(mut color: [i16; 6], parent: [i16; 6]) -> [i16; 6] {
    // COHD 1005.3 / 1006.3 have identity multiplication on TLHD 12/14.
    for i in 3..6 {
        color[i] += parent[i];
    }
    color
}

fn simple_crystal_color(t: &Timelines, color_frame: u32, flash_frame: u32) -> [i16; 6] {
    let mut base = t.sample(10, color_frame).color.unwrap_or(IDENTITY_COLOR);
    let pulse = t.sample(8, flash_frame).color.unwrap_or(IDENTITY_COLOR);
    for i in 3..6 {
        base[i] += 18 + pulse[i];
    }
    base
}

#[derive(Clone, Copy)]
struct Node {
    part: u32,
    rect: [f32; 4],
    origin: [f32; 2],
    pose: Pose,
}

impl Node {
    fn new(part: u32, rect: [f32; 4]) -> Self {
        Self {
            part,
            rect,
            origin: [0.0; 2],
            pose: Pose::default(),
        }
    }

    fn centered(mut self, origin: [f32; 2]) -> Self {
        self.origin = origin;
        self
    }

    fn shade(mut self, color: [i16; 6]) -> Self {
        self.pose.color = Some(color);
        self
    }

    fn animated(mut self, pose: Pose) -> Self {
        self.pose = pose;
        self
    }
}

struct Painter<'a, 'ui> {
    ui: &'ui Ui,
    dl: &'a DrawListMut<'ui>,
    atlas: &'a PackedHudAtlas,
    art: &'a GaugeArt,
    texture: TextureId,
    origin: [f32; 2],
    scale: f32,
}

struct VerticalFill {
    part: u32,
    base: [f32; 2],
    height: i32,
    alpha: f32,
    color: [i16; 6],
    flip_x: bool,
}

impl VerticalFill {
    fn uv_bounds(&self, uv: SpriteUv, height: f32) -> [[f32; 2]; 2] {
        let v_top = uv.uv0[1] + (uv.uv1[1] - uv.uv0[1]) * (height / 124.0);
        let [u_left, u_right] = if self.flip_x {
            [uv.uv1[0], uv.uv0[0]]
        } else {
            [uv.uv0[0], uv.uv1[0]]
        };
        [[u_left, v_top], [u_right, uv.uv0[1]]]
    }
}

impl Painter<'_, '_> {
    fn point(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        [
            self.origin[0] + x * self.scale,
            self.origin[1] + y * self.scale,
        ]
    }

    fn image(&self, node: Node, parent: [f32; 2]) {
        let [x, y, w, h] = node.rect;
        let [x, y] = node.pose.position.unwrap_or([x, y]);
        let [sx, sy] = node.pose.scale.unwrap_or([1.0, 1.0]);
        let alpha = node.pose.alpha.unwrap_or(255.0) / 255.0;
        if alpha <= 0.0 || sx == 0.0 || sy == 0.0 {
            return;
        }
        let color = node.pose.color.unwrap_or(IDENTITY_COLOR);
        let Some(uv) = self
            .atlas
            .sprite_uv(self.art.sprite(node.part, color))
            .or_else(|| self.atlas.sprite_uv(sprite(node.part)))
        else {
            return;
        };
        let [ox, oy] = node.origin;
        let (sin, cos) = node.pose.rotation.unwrap_or(0.0).sin_cos();
        let [a, b, c, d] = [[0.0, 0.0], [w, 0.0], [w, h], [0.0, h]].map(|[u, v]| {
            let px = (u - ox) * sx;
            let py = (v - oy) * sy;
            self.point([
                parent[0] + x + ox + px * cos - py * sin,
                parent[1] + y + oy + px * sin + py * cos,
            ])
        });
        self.dl
            .add_image_quad(self.texture, a, b, c, d)
            .uv(
                uv.uv0,
                [uv.uv1[0], uv.uv0[1]],
                uv.uv1,
                [uv.uv0[0], uv.uv1[1]],
            )
            .col([1.0, 1.0, 1.0, alpha])
            .build();
    }

    fn vertical_fill(&self, fill: VerticalFill) {
        let height = fill.height.clamp(0, 124) as f32;
        if height <= 0.0 {
            return;
        }
        let Some(uv) = self.atlas.sprite_uv(self.art.sprite(fill.part, fill.color)) else {
            return;
        };
        let [x, y] = fill.base;
        let [uv_top_left, uv_bottom_right] = fill.uv_bounds(uv, height);
        self.dl
            .add_image(
                self.texture,
                self.point([x, y - height]),
                self.point([x + 26.0, y]),
            )
            .uv_min(uv_top_left)
            .uv_max(uv_bottom_right)
            .col([1.0, 1.0, 1.0, fill.alpha / 255.0])
            .build();
    }

    fn nine_grid(&self, part: u32, rect: [f32; 4], mx: f32, filled_width: f32, color: [i16; 6]) {
        let [x, y, w, h] = rect;
        let Some(uv) = self
            .atlas
            .sprite_uv(self.art.sprite(part, color))
            .or_else(|| self.atlas.sprite_uv(sprite(part)))
        else {
            return;
        };
        let texture_w = uv.width as f32 / 2.0;
        let texture_h = uv.height as f32 / 2.0;
        // Both selected ULD NineGrids have equal source and destination height and zero top/bottom.
        debug_assert_eq!(h, texture_h);
        let dest = [0.0, mx, w - mx, w];
        let src = [0.0, mx, texture_w - mx, texture_w];
        for i in 0..3 {
            let width = dest[i + 1] - dest[i];
            let right = filled_width.min(dest[i + 1]);
            if width <= 0.0 || right <= dest[i] {
                continue;
            }
            let u = |s: f32| uv.uv0[0] + (uv.uv1[0] - uv.uv0[0]) * s / texture_w;
            let s_right = src[i] + (src[i + 1] - src[i]) * (right - dest[i]) / width;
            self.dl
                .add_image(
                    self.texture,
                    self.point([x + dest[i], y]),
                    self.point([x + right, y + h]),
                )
                .uv_min([u(src[i]), uv.uv0[1]])
                .uv_max([u(s_right), uv.uv1[1]])
                .build();
        }
    }

    fn number(&self, center: [f32; 2], height: f32, mana: u8) {
        let label = mana.to_string();
        let font = &self.atlas.gauge_num_font;
        if font.line_height <= 1.0 || !label.chars().all(|ch| font.glyphs.contains_key(&ch)) {
            let [w, h] = self.ui.calc_text_size(&label);
            let [x, y] = self.point(center);
            draw_shadowed_text(self.dl, [x - w * 0.5, y - h * 0.5], [1.0; 4], &label);
            return;
        }
        let scale = height * self.scale / font.line_height;
        let width: f32 = label.chars().map(|ch| font.glyphs[&ch].advance_px).sum();
        let [cx, cy] = self.point(center);
        for edge in [true, false] {
            let mut x = cx - width * scale * 0.5;
            for ch in label.chars() {
                let glyph = font.glyphs[&ch];
                let padding = if edge { glyph.pad_px } else { 0.0 };
                let left = x + (glyph.draw_x_nudge - padding) * scale;
                let top = cy - (glyph.glyph_h * 0.5 + padding) * scale;
                let right = left + (glyph.glyph_w + padding * 2.0) * scale;
                let bottom = top + (glyph.glyph_h + padding * 2.0) * scale;
                let uv = if edge { glyph.edge_uv } else { glyph.fill_uv };
                let tint = if edge {
                    [0.07, 0.07, 0.07, 1.0]
                } else {
                    [1.0; 4]
                };
                self.dl
                    .add_image(self.texture, [left, top], [right, bottom])
                    .uv_min(uv.uv0)
                    .uv_max(uv.uv1)
                    .col(tint)
                    .build();
                x += glyph.advance_px * scale;
            }
        }
    }
}

/// Compute the exact rendered screen rectangle and uniform ULD scale for `JobHudRDM0`
/// centered directly above `quick_item_bar` (2x3 quick-item hotbar, matching Samurai's
/// visual neighborhood) and strictly clamped inside `safe_region` so it never overlaps
/// compass, hotbars, or micro-menu.
pub(crate) fn compute_gauge_rect(
    safe_region: er_ffxiv_core::hud::layout::Rect,
    quick_item_bar: er_ffxiv_core::hud::layout::Rect,
    hud_scale: f32,
    simple: bool,
) -> (er_ffxiv_core::hud::layout::Rect, f32) {
    let size = if simple {
        [178.0f32, 86.0f32]
    } else {
        [117.0f32, 232.0f32]
    };
    let target_mul = if simple { 1.52f32 } else { 1.42f32 };
    let fit_scale = (safe_region.w / size[0]).min(safe_region.h / size[1]).max(0.1);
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
    (er_ffxiv_core::hud::layout::Rect::new(x, y, draw_w, draw_h), scale)
}

pub(crate) fn draw(
    ui: &Ui,
    dl: &DrawListMut<'_>,
    atlas: &PackedHudAtlas,
    texture: TextureId,
    safe_region: er_ffxiv_core::hud::layout::Rect,
    quick_item_bar: er_ffxiv_core::hud::layout::Rect,
    hud_scale: f32,
    snap: &RdmHudSnapshot,
    art: &GaugeArt,
    motion: &GaugeMotion,
    simple: bool,
) {
    let (draw_rect, scale) = compute_gauge_rect(safe_region, quick_item_bar, hud_scale, simple);
    let origin = [
        draw_rect.x,
        draw_rect.y + if simple { 6.0 * scale } else { 0.0 },
    ];
    let painter = Painter {
        ui,
        dl,
        atlas,
        art,
        texture,
        origin,
        scale,
    };
    if simple {
        draw_simple(&painter, snap, motion);
    } else {
        draw_standard(&painter, snap, motion);
    }
}

trait StandardDrawSink {
    fn image(&mut self, node: Node, parent: [f32; 2]);
    fn vertical_fill(&mut self, fill: VerticalFill);
    fn number(&mut self, center: [f32; 2], size: f32, value: u8);
}

impl StandardDrawSink for &Painter<'_, '_> {
    fn image(&mut self, node: Node, parent: [f32; 2]) {
        Painter::image(self, node, parent);
    }

    fn vertical_fill(&mut self, fill: VerticalFill) {
        Painter::vertical_fill(self, fill);
    }

    fn number(&mut self, center: [f32; 2], size: f32, value: u8) {
        Painter::number(self, center, size, value);
    }
}

fn draw_standard(p: &Painter<'_, '_>, snap: &RdmHudSnapshot, motion: &GaugeMotion) {
    let mut sink = p;
    emit_standard_layers(&mut sink, &p.art.timelines, snap, motion);
}

/// Emit `JobHudRDM0` standard gauge primitives in authentic `WDHD` bottom-to-top sibling order:
/// `part 7` (combo ready backlight) -> `part 0` (solid black baseplate & outer frame) ->
/// `part 2/1` (black & white mana bars) -> `part 3` (inner metal divider frame) ->
/// `part 4 -> 5 -> 6` (balance crystal, outline, flare) -> sparkles/stacks -> mana numbers.
fn emit_standard_layers<S: StandardDrawSink>(
    p: &mut S,
    t: &Timelines,
    snap: &RdmHudSnapshot,
    motion: &GaugeMotion,
) {
    let frame = motion.crystal_frame(t, snap);
    let root = t.sample(33, frame).position.unwrap_or([0.0; 2]);

    // 1. Backmost layer: melee-combo-ready crimson backlight (`part 7`, only visible when ready).
    let combo_frame = if motion.combo {
        11 + elapsed_frames(motion.combo_age).min(9)
    } else {
        1
    };
    p.image(
        Node::new(7, [16.0, 23.0, 84.0, 188.0]).animated(t.sample(41, combo_frame)),
        root,
    );

    // 2. Solid black baseplate & outer frame (`part 0`) MUST render underneath mana bars & crystal!
    p.image(Node::new(0, [0.0, 0.0, 116.0, 208.0]), root);

    // 3. Mana fill bars: `part 2` (Black Mana, Comp 1001) & `part 1` (White Mana, Comp 1002).
    for i in [1usize, 0usize] {
        let bar = motion.bars[i];
        let x = root[0] + 30.0 + i as f32 * 30.0;
        let y = root[1] + 172.0;
        if bar.current != bar.target {
            let color = if bar.current < bar.target {
                [100, 100, 100, 100, -20, -20]
            } else {
                [100, 100, 100, 255, -100, -100]
            };
            p.vertical_fill(VerticalFill {
                part: 11,
                base: [x, y],
                height: bar.current.max(bar.target),
                alpha: 255.0,
                color,
                // COHD 1001.3/.4 mirror the shared left-column trail in the black column.
                flip_x: i == 1,
            });
        }
        let track = 37 + i as u32;
        let color = t.sample(track, frame).color.unwrap_or(IDENTITY_COLOR);
        p.vertical_fill(VerticalFill {
            part: 1 + i as u32,
            base: [x, y],
            height: bar.current.min(bar.target),
            alpha: 204.0,
            color,
            flip_x: false,
        });
    }

    // 4. Inner angled metallic divider frame (`part 3`).
    p.image(Node::new(3, [25.0, 40.0, 68.0, 144.0]), root);

    // 5. Top Balance Crystal (`part 4` tinted by Track 36) -> outline (`part 5`) -> flare (`part 6`).
    let mut base_crystal = t.sample(36, frame);
    base_crystal.color = Some(base_crystal.color.unwrap_or(CRYSTAL_DULL));
    p.image(
        Node::new(4, [39.0, 5.0, 40.0, 56.0]).animated(base_crystal),
        root,
    );
    let mut outline = t.sample(35, frame);
    outline.alpha = Some(outline.alpha.unwrap_or(0.0));
    p.image(
        Node::new(5, [39.0, 5.0, 40.0, 56.0])
            .centered([20.0, 28.0])
            .animated(outline),
        root,
    );
    let mut flare = t.sample(34, frame);
    flare.alpha = Some(flare.alpha.unwrap_or(0.0));
    p.image(
        Node::new(6, [38.0, -2.0, 40.0, 60.0])
            .centered([20.0, 33.0])
            .animated(flare),
        root,
    );

    if let Some(age) = motion.gain_age {
        let frame = 11 + elapsed_frames(age);
        let position = t
            .sample(26, motion.gain_mana)
            .position
            .unwrap_or([0.0, 80.0]);
        for (i, (part, w, h, ox)) in [
            (8, 24.0, 22.0, 24.0),
            (9, 28.0, 20.0, 28.0),
            (10, 14.0, 15.0, 0.0),
            (8, 24.0, 22.0, 0.0),
            (9, 28.0, 20.0, 0.0),
            (10, 14.0, 15.0, 0.0),
        ]
        .into_iter()
        .enumerate()
        {
            let mut pose = t.sample(27 + i as u32, frame);
            pose.alpha = Some(pose.alpha.unwrap_or(0.0));
            p.image(
                Node::new(part, [0.0, 0.0, w, h])
                    .centered([ox, 0.0])
                    .animated(pose),
                [position[0] - 12.0, position[1]],
            );
        }
    }

    if snap.effective_level >= STACK_LEVEL {
        p.image(Node::new(16, [0.0, 171.0, 117.0, 61.0]), [0.0; 2]);
        for i in 0..3 {
            let age = elapsed_frames(motion.stack_age[i]);
            let filled = i < usize::from(motion.stacks);
            if !filled && age >= 8 {
                continue;
            }
            let frame = if filled { 11 + age.min(15) } else { 36 + age };
            let parent = [14.0 + i as f32 * 26.0, 181.0];
            p.image(
                Node::new(14, [0.0, 0.0, 36.0, 48.0])
                    .centered([18.0, 24.0])
                    .animated(t.sample(4, frame)),
                parent,
            );
            for (track, part, rect, pivot) in [
                (3, 15, [0.0, 0.0, 36.0, 48.0], [18.0, 24.0]),
                (5, 17, [-12.0, -5.0, 60.0, 60.0], [30.0, 30.0]),
            ] {
                let mut pose = t.sample(track, frame);
                pose.alpha = Some(pose.alpha.unwrap_or(0.0));
                p.image(Node::new(part, rect).centered(pivot).animated(pose), parent);
            }
            if motion.stacks == 3 {
                let frame = 11 + elapsed_frames(motion.full_age) % 40;
                let mut pose = t.sample(6, frame);
                pose.alpha = Some(pose.alpha.unwrap_or(0.0));
                p.image(
                    Node::new(15, [0.0, 0.0, 36.0, 48.0])
                        .centered([18.0, 24.0])
                        .animated(pose),
                    parent,
                );
            }
        }
    }
    p.number([31.0, 172.0], 18.0, snap.white_mana);
    p.number([83.0, 172.0], 18.0, snap.black_mana);
}

fn draw_simple(p: &Painter<'_, '_>, snap: &RdmHudSnapshot, motion: &GaugeMotion) {
    let t = &p.art.timelines;
    let combo_frame = if !motion.combo {
        1
    } else if motion.full_mana {
        20 + elapsed_frames(motion.full_mana_age).min(8)
    } else {
        11 + elapsed_frames(motion.combo_age).min(8)
    };
    for (i, mana) in [snap.white_mana, snap.black_mana].into_iter().enumerate() {
        let y = 20.0 + i as f32 * 13.0;
        let parent = [0.0, y];
        let flash_color = t
            .sample(54 + i as u32, combo_frame)
            .color
            .unwrap_or(IDENTITY_COLOR);
        p.image(
            Node::new(23, [0.0, 0.0, 160.0, 20.0]).shade(flash_color),
            parent,
        );
        let fill_width = 148.0 * f32::from(mana) / 100.0;
        let bar = motion.bars[i];
        let trail_color = t
            .sample(
                if i == 0 { 14 } else { 12 },
                if motion.full_mana {
                    11 + elapsed_frames(motion.full_mana_age) % 50
                } else {
                    1
                },
            )
            .color
            .unwrap_or(IDENTITY_COLOR);
        let animated_width = 148.0 * bar.current as f32 / 124.0;
        let fill_rect = [6.0, y, 148.0, 20.0];
        if bar.current != bar.target {
            let (fill_part, width) = if bar.current < bar.target {
                (27, fill_width)
            } else {
                (26, animated_width)
            };
            p.nine_grid(fill_part, fill_rect, 7.0, width, IDENTITY_COLOR);
        }
        let transform = tint_fill(SIMPLE_FILL_COLORS[i], trail_color);
        let fill_width = fill_width.min(animated_width);
        p.nine_grid(25, fill_rect, 7.0, fill_width, transform);
        p.image(Node::new(28, [0.0, 0.0, 160.0, 20.0]), parent);

        let y = if i == 0 { -6.0 } else { 40.0 };
        p.nine_grid(29, [114.0, y, 60.0, 40.0], 28.0, 60.0, IDENTITY_COLOR);
        p.number([143.0, y + 20.0], 17.0, mana);
    }

    let state_frame = match motion.crystal {
        Crystal::Balanced => 1,
        Crystal::Ready => 11,
        Crystal::White => 21,
        Crystal::Black => 31,
    };
    let crystal_parent = [146.0, 20.0];
    p.image(Node::new(20, [0.0, 0.0, 32.0, 32.0]), crystal_parent);
    if motion.crystal != Crystal::Balanced {
        let flash_frame = 11 + elapsed_frames(motion.simple_crystal_age).min(9);
        let mut pose = t.sample(8, flash_frame);
        pose.color = Some(simple_crystal_color(t, state_frame, flash_frame));
        p.image(
            Node::new(21, [0.0, 0.0, 32.0, 32.0])
                .centered([16.0; 2])
                .animated(pose),
            crystal_parent,
        );
    }

    if snap.effective_level >= STACK_LEVEL {
        for i in 0..3 {
            let parent = [i as f32 * 20.0, 42.0];
            p.image(Node::new(20, [0.0, 0.0, 32.0, 32.0]), parent);
            if i < motion.stacks {
                let frame = 11 + elapsed_frames(motion.stack_age[usize::from(i)]).min(9);
                let mut pose = t.sample(8, frame);
                // The simple stack initializer sends label 104 to COHD 1004.3.
                pose.color = Some(simple_crystal_color(t, 31, frame));
                p.image(
                    Node::new(21, [0.0, 0.0, 32.0, 32.0])
                        .centered([16.0; 2])
                        .animated(pose),
                    parent,
                );
            }
            if motion.stacks == 3 {
                let frame = 11 + elapsed_frames(motion.full_age) % 40;
                let mut pose = t.sample(48 + u32::from(i), frame);
                pose.alpha = Some(pose.alpha.unwrap_or(0.0));
                p.image(
                    Node::new(15, [2.0, 2.0, 28.0, 28.0])
                        .centered([14.0; 2])
                        .animated(pose),
                    parent,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mana_and_stack_events_drive_the_hud_channels() {
        let mut snap = RdmHudSnapshot::default();
        let mut motion = GaugeMotion::default();
        motion.reset(&snap);
        snap.black_mana = 30;
        motion.update(0.0, &snap);
        assert_eq!(motion.crystal, Crystal::Balanced);
        snap.black_mana = 31;
        motion.update(0.0, &snap);
        assert_eq!(
            (motion.crystal, motion.crystal_label),
            (Crystal::Black, 106)
        );
        assert_eq!(motion.gain_mana, 15);
        assert_eq!(motion.bars[1].current, 37);
        assert_eq!(motion.bars[1].target, 38);
        motion.update(0.04, &snap);
        assert_eq!(motion.bars[1].current, 37);
        motion.update(0.02, &snap);
        assert_eq!(motion.bars[1].current, 38);

        snap.white_mana = 80;
        motion.update(0.0, &snap);
        assert_eq!(
            (motion.crystal, motion.crystal_label),
            (Crystal::White, 108)
        );
        snap.black_mana = 50;
        snap.mana_stacks = 2;
        motion.update(0.0, &snap);
        assert_eq!(
            (motion.crystal, motion.crystal_label),
            (Crystal::Ready, 109)
        );
        assert!(motion.combo);
        assert_eq!(&motion.stack_age[..2], &[0.0, 0.0]);
        motion.update(1.0, &snap);
        snap.mana_stacks = 3;
        motion.update(0.0, &snap);
        assert_eq!(motion.stack_age, [1.0, 1.0, 0.0]);
        assert_eq!(motion.full_age, 0.0);

        snap.black_mana = 20;
        snap.white_mana = 20;
        snap.mana_stacks = 0;
        motion.update(0.0, &snap);
        assert_eq!(
            (motion.crystal, motion.crystal_label),
            (Crystal::Balanced, 112)
        );
        assert!(!motion.combo);
        assert_eq!(motion.stack_age, [0.0; 3]);
        assert_eq!(motion.bars[0].current, 99);
        motion.update(0.24, &snap);
        assert_eq!(motion.bars[0].current, 99);
        motion.update(0.76, &snap);
        assert_eq!(motion.bars[0].current, 24);
        assert!(motion.gain_age.is_none());
    }

    #[test]
    fn actual_uld_parts_labels_and_timeline_samples_match_the_bindings() {
        let root = ffxiv_assets::resolve_ffxiv_root();
        if !ffxiv_assets::normalize_ffxiv_root(&root)
            .join("game/sqpack")
            .is_dir()
        {
            return;
        }
        let raw = ffxiv_assets::read_local_uld(&root, ULD_PATH).unwrap();
        let uld = er_ffxiv_core::uld::parse_uld(&raw).unwrap();
        for (list, offset, crops) in [
            (4, 0, STANDARD),
            (1, 20, STACKS),
            (3, 23, BARS),
            (2, 29, NUMBER_BG),
        ] {
            for crop in crops {
                let HudSprite::Custom(id) = crop.sprite else {
                    unreachable!()
                };
                let (path, x, y, w, h) = uld
                    .resolve_part_hr1(list, (id - 220 - offset) as usize)
                    .unwrap();
                let sheet = SHEETS
                    .iter()
                    .find(|sheet| sheet.tex_path.eq_ignore_ascii_case(&path))
                    .unwrap();
                assert!(sheet.crops.iter().any(|entry| entry.sprite == crop.sprite));
                assert_eq!((x, y, w, h), (crop.x, crop.y, crop.w, crop.h));
            }
        }
        let art = GaugeArt::load(&root).unwrap();
        let tl = art.timelines;
        assert_eq!(tl.len(), 55);
        for (label, frame) in [
            (101, 1),
            (104, 31),
            (106, 109),
            (108, 127),
            (109, 137),
            (114, 206),
        ] {
            assert_eq!(tl.label(33, label), Some(frame));
        }
        assert_eq!(tl.sample(36, 1).color, Some(CRYSTAL_DULL));
        assert_eq!(tl.sample(34, 111).alpha, Some(255.0));
        assert_eq!(tl.sample(34, 112).scale, Some([3.5, 4.0]));
        assert_eq!(
            tl.sample(36, 189).color,
            Some([100, 100, 100, 23, -17, -17])
        );
        assert_eq!(tl.sample(4, 19).color, Some(STACK_ACCENT));
        assert_eq!(tl.sample(4, 41).alpha, Some(0.0));
        assert_eq!(tl.sample(10, 31).color, Some([80, 80, 80, 120, 30, -40]));
        assert_eq!(tl.sample(54, 22).color, Some([100, 100, 100, 60, 60, 60]));
        assert_eq!(tl.sample(50, 23).alpha, Some(153.0));
        assert!(Timelines::parse(&raw[..0x4fac]).is_none());
    }

    #[test]
    fn standard_mana_trails_fit_their_native_columns() {
        #[derive(Default)]
        struct Fills(Vec<VerticalFill>);

        impl StandardDrawSink for Fills {
            fn image(&mut self, _node: Node, _parent: [f32; 2]) {}
            fn vertical_fill(&mut self, fill: VerticalFill) {
                self.0.push(fill);
            }
            fn number(&mut self, _center: [f32; 2], _size: f32, _value: u8) {}
        }

        let root = ffxiv_assets::resolve_ffxiv_root();
        if !ffxiv_assets::normalize_ffxiv_root(&root)
            .join("game/sqpack")
            .is_dir()
        {
            return;
        }
        let art = GaugeArt::load(&root).unwrap();
        let atlas = ffxiv_assets::load_hud_atlas_with_color_crops(
            &root,
            &ffxiv_assets::HudAtlasManifest {
                actions: Vec::new(),
                status_icons: Vec::new(),
                job_sheets: SHEETS.to_vec(),
            },
            &art.color_crops(),
        )
        .unwrap();

        for (from, to, color) in [
            ([40, 45], [20, 25], [100, 100, 100, 255, -100, -100]),
            ([20, 25], [40, 45], [100, 100, 100, 100, -20, -20]),
        ] {
            let mut snap = RdmHudSnapshot {
                white_mana: from[0],
                black_mana: from[1],
                ..RdmHudSnapshot::default()
            };
            let mut motion = GaugeMotion::default();
            motion.reset(&snap);
            snap.white_mana = to[0];
            snap.black_mana = to[1];
            motion.update(0.0, &snap);
            let mut sink = Fills::default();
            emit_standard_layers(&mut sink, &art.timelines, &snap, &motion);
            assert_eq!(sink.0.len(), 4);

            for (fill, part, x, height, flipped) in [
                (&sink.0[0], 11, 60.0, 55, true),
                (&sink.0[1], 2, 60.0, 31, false),
                (&sink.0[2], 11, 30.0, 49, false),
                (&sink.0[3], 1, 30.0, 24, false),
            ] {
                assert_eq!(
                    (fill.part, fill.base, fill.height),
                    (part, [x, 172.0], height)
                );
                if part == 11 {
                    assert_eq!(fill.color, color);
                }
                let uv = atlas.sprite_uv(art.sprite(part, fill.color)).unwrap();
                assert_eq!((uv.width, uv.height), (52, 248));
                let [[u_left, v_top], [u_right, v_bottom]] = fill.uv_bounds(uv, height as f32);
                let width = atlas.width as f32;
                let atlas_height = atlas.height as f32;
                let source_span = (u_right - u_left) * width;
                let source_height = (v_top - v_bottom) * atlas_height;
                assert!((source_height - 2.0 * height as f32).abs() < 0.01);
                let expected_span = if flipped { -52.0 } else { 52.0 };
                println!(
                    "{from:?} -> {to:?} part={part} x={x} height={height} U span={source_span:.2} V span={source_height:.2}"
                );
                assert!(
                    (source_span - expected_span).abs() < 0.01,
                    "{from:?} -> {to:?}, part {part} at x={x}: source U span {source_span}, native {expected_span}"
                );
            }
        }
    }

    #[test]
    fn red_mage_gauge_enlarged_and_non_overlapping_at_1080p_and_1440p() {
        use er_ffxiv_core::hud::layout::HudLayout;
        for (vw, vh) in [(1920.0, 1080.0), (2560.0, 1440.0)] {
            for d_scale in [0.80f32, 1.0, 1.25] {
                let layout = HudLayout::compute_with_options(vw, vh, 1.0, d_scale);
                let safe = layout.job_gauge_safe_region();
                let hud_scale = layout.scale * layout.desktop_scale;
                for simple in [false, true] {
                    let (rect, scale) =
                        compute_gauge_rect(safe, layout.quick_item_bar, hud_scale, simple);
                    assert!(
                        rect.inside_viewport(vw, vh),
                        "RDM gauge out of viewport {vw}x{vh} (simple={simple}, d={d_scale}): {rect:?}"
                    );
                    assert!(
                        rect.x >= safe.x - 0.5
                            && rect.y >= safe.y - 0.5
                            && rect.right() <= safe.right() + 0.5
                            && rect.bottom() <= safe.bottom() + 0.5,
                        "RDM gauge ({rect:?}) escaped safe region ({safe:?}) at {vw}x{vh}"
                    );
                    // Must anchor directly above `quick_item_bar` (not stranded at far right edge).
                    assert!(
                        rect.bottom() <= layout.quick_item_bar.y,
                        "RDM gauge ({rect:?}) must sit above quick_item_bar ({:?}) at {vw}x{vh}",
                        layout.quick_item_bar
                    );
                    let horiz_overlap_with_item_bar = rect.x < layout.quick_item_bar.right()
                        && rect.right() > layout.quick_item_bar.x;
                    assert!(
                        horiz_overlap_with_item_bar,
                        "RDM gauge ({rect:?}) must align horizontally over quick_item_bar ({:?}) at {vw}x{vh}",
                        layout.quick_item_bar
                    );
                    if !simple && (d_scale - 1.0).abs() < 1e-3 {
                        let center_err = (rect.center_x() - layout.quick_item_bar.center_x()).abs();
                        assert!(
                            center_err <= 24.0,
                            "Standard RDM gauge center_x ({:.1}) must sit centered above quick_item_bar ({:.1}) at {vw}x{vh} (err={center_err:.1})",
                            rect.center_x(),
                            layout.quick_item_bar.center_x()
                        );
                    }
                    if (d_scale - 1.0).abs() < 1e-3 {
                        if simple {
                            assert!(
                                scale >= layout.scale * 1.45,
                                "Simple RDM gauge must scale >= 1.45x layout.scale at {vw}x{vh}, got {scale:.3}"
                            );
                        } else {
                            assert!(
                                scale >= layout.scale * 1.35,
                                "Standard RDM gauge must scale >= 1.35x layout.scale at {vw}x{vh}, got {scale:.3}"
                            );
                        }
                    }
                    for (name, other) in [
                        ("compass_rect", layout.compass_rect),
                        ("skill_hotbar", layout.skill_hotbar),
                        ("quick_item_bar", layout.quick_item_bar),
                        ("micro_menu_rect", layout.micro_menu_rect),
                        ("target_bar", layout.target_bar),
                        ("target_cast_bar_rect", layout.target_cast_bar_rect),
                    ] {
                        assert!(
                            !rect.overlaps(other),
                            "RDM gauge ({rect:?}) overlaps {name} ({other:?}) at {vw}x{vh} d={d_scale}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn draw_standard_emits_wdhd_bottom_to_top_order_with_baseplate_under_bars_and_crystal() {
        struct RecordingSink {
            parts: Vec<u32>,
            numbers: usize,
        }
        impl StandardDrawSink for RecordingSink {
            fn image(&mut self, node: Node, _parent: [f32; 2]) {
                self.parts.push(node.part);
            }
            fn vertical_fill(&mut self, fill: VerticalFill) {
                self.parts.push(fill.part);
            }
            fn number(&mut self, _center: [f32; 2], _size: f32, _value: u8) {
                self.numbers += 1;
            }
        }

        let snap = RdmHudSnapshot {
            white_mana: 60,
            black_mana: 55,
            mana_stacks: 2,
            effective_level: 100,
            ..RdmHudSnapshot::default()
        };
        let mut motion = GaugeMotion::default();
        motion.reset(&snap);
        let timelines = Timelines::default();
        let mut sink = RecordingSink {
            parts: Vec::new(),
            numbers: 0,
        };
        emit_standard_layers(&mut sink, &timelines, &snap, &motion);

        let pos = |part: u32| -> usize {
            sink.parts
                .iter()
                .position(|&p| p == part)
                .unwrap_or_else(|| panic!("part {part} missing from draw list: {:?}", sink.parts))
        };
        let p7 = pos(7);
        let p0 = pos(0);
        let p2 = pos(2);
        let p1 = pos(1);
        let p3 = pos(3);
        let p4 = pos(4);
        let p5 = pos(5);
        let p6 = pos(6);

        assert!(p7 < p0, "combo glow part 7 ({p7}) must draw behind baseplate part 0 ({p0})");
        for (label, idx) in [
            ("part 1 (white mana)", p1),
            ("part 2 (black mana)", p2),
            ("part 3 (inner frame)", p3),
            ("part 4 (crystal)", p4),
            ("part 5 (crystal outline)", p5),
            ("part 6 (crystal flare)", p6),
        ] {
            assert!(
                p0 < idx,
                "black baseplate part 0 (@ {p0}) MUST draw strictly BEFORE {label} (@ {idx}): {:?}",
                sink.parts
            );
        }
        assert!(p2 < p3 && p1 < p3, "mana bars must draw behind inner frame part 3");
        assert!(p3 < p4 && p4 < p5 && p5 < p6, "crystal layers must draw 3 -> 4 -> 5 -> 6");
        assert_eq!(sink.numbers, 2, "must emit white & black mana numeric readouts");
    }
}
