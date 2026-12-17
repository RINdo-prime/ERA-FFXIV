//! Generic FFXIV `.avfx` (`XFVA`) TLV tag-tree parser and minimal data model.
//!
//! Covers Scheduler -> Timeline -> Binder (Point & Linear Projectile) -> Emitter ->
//! Particle (Powder/Billboard, Line, Model, Polygon/Quad, Disc, LightModel) +
//! Embedded `Modl` meshes (`VDrw` 36-byte f16 vertices + `VIdx` u16 indices + `VEmt`),
//! TextureColor1/2 (`TC1`/`TC2`), UV animation sets (`UvSt`), Color/Alpha/Scale/Rot/Pos
//! keyframe curves, and BlendMode (`RMT`). Any unknown or unsupported sub-blocks are
//! safely skipped and recorded without panicking.

use std::collections::BTreeSet;

/// Decode a 4-byte reversed AVFX tag (e.g. `b"XFVA"` -> `"AVFX"`, `b"xeT\0"` -> `"Tex"`).
pub fn decode_avfx_tag(raw: [u8; 4]) -> String {
    let bytes = [raw[3], raw[2], raw[1], raw[0]];
    let start = bytes.iter().position(|&b| b != 0).unwrap_or(4);
    let end = bytes.iter().rposition(|&b| b != 0).map(|i| i + 1).unwrap_or(start);
    if start >= end {
        String::new()
    } else {
        String::from_utf8_lossy(&bytes[start..end]).into_owned()
    }
}

/// Convert IEEE-754 binary16 (`f16`) bits to `f32`.
#[inline]
pub fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits >> 15) as u32) << 31;
    let exp = ((bits >> 10) & 0x1f) as u32;
    let frac = (bits & 0x03ff) as u32;
    let out = if exp == 0 {
        if frac == 0 {
            sign
        } else {
            let mut f = frac;
            let mut e = 127 - 14;
            while (f & 0x0400) == 0 {
                f <<= 1;
                e -= 1;
            }
            f &= 0x03ff;
            sign | (e << 23) | (f << 13)
        }
    } else if exp == 31 {
        sign | (0xff << 23) | (frac << 13)
    } else {
        sign | ((exp + (127 - 15)) << 23) | (frac << 13)
    };
    f32::from_bits(out)
}

#[derive(Debug, Clone)]
pub struct RawAvfxBlock<'a> {
    pub tag: String,
    pub payload: &'a [u8],
}

/// Iterate direct child TLV blocks inside an AVFX container byte slice.
pub fn iter_avfx_blocks(mut data: &[u8]) -> Vec<RawAvfxBlock<'_>> {
    let mut blocks = Vec::new();
    while data.len() >= 8 {
        let tag = decode_avfx_tag([data[0], data[1], data[2], data[3]]);
        let size = u32::from_le_bytes([data[4], data[5], data[6], data[7]]) as usize;
        let padded = (size + 3) & !3;
        if 8 + size > data.len() {
            break;
        }
        blocks.push(RawAvfxBlock {
            tag,
            payload: &data[8..8 + size],
        });
        let advance = (8 + padded).min(data.len());
        data = &data[advance..];
    }
    blocks
}

fn read_i32(p: &[u8]) -> Option<i32> {
    let b: [u8; 4] = p.get(0..4)?.try_into().ok()?;
    Some(i32::from_le_bytes(b))
}

fn read_f32(p: &[u8]) -> Option<f32> {
    let b: [u8; 4] = p.get(0..4)?.try_into().ok()?;
    let v = f32::from_le_bytes(b);
    v.is_finite().then_some(v)
}

fn read_bool(p: &[u8]) -> bool {
    match p.len() {
        1 => p[0] != 0,
        4 => read_i32(p).unwrap_or(0) != 0,
        _ => false,
    }
}

/// 1D scalar keyframe (16 bytes on disk: `u16 time, u16 key_type, f32 x, f32 y, f32 value`).
#[derive(Debug, Clone, Copy)]
pub struct CurveKey1D {
    pub time: f32,
    pub key_type: u16,
    /// Signed outgoing/incoming weights, quantized in fifteenths by the CN reader.
    pub weights: [i8; 2],
    pub value: f32,
}

#[derive(Debug, Clone, Default)]
pub struct AvfxCurve1D {
    /// Pre-behavior before first keyframe (`BvPr`: 0=Hold, 1=Repeat, 2=Cumulative/Linear).
    pub pre_behavior: i32,
    /// Post-behavior after last keyframe (`BvPo`: 0=Hold, 1=Repeat, 2=Cumulative/Linear).
    pub post_behavior: i32,
    pub keys: Vec<CurveKey1D>,
}

impl AvfxCurve1D {
    #[inline]
    pub fn has_cyclic_behavior(&self) -> bool {
        matches!(self.pre_behavior, 1 | 2) || matches!(self.post_behavior, 1 | 2)
    }

    #[inline]
    pub fn evaluate_dual_clock(
        &self,
        envelope_frame: f32,
        continuous_frame: f32,
        default: f32,
    ) -> f32 {
        let frame = if self.has_cyclic_behavior() {
            continuous_frame
        } else {
            envelope_frame
        };
        self.evaluate(frame, default)
    }

    fn evaluate_in_range(&self, frame: f32) -> f32 {
        let last = self.keys.last().unwrap();
        if frame <= self.keys[0].time {
            return self.keys[0].value;
        }
        if frame >= last.time {
            return last.value;
        }
        for (i, pair) in self.keys.windows(2).enumerate() {
            let [a, b] = [pair[0], pair[1]];
            if frame < a.time || frame > b.time {
                continue;
            }
            let span = b.time - a.time;
            if frame == b.time || span <= 0.0 {
                return b.value;
            }
            let t = (frame - a.time) / span;
            let delta = b.value - a.value;
            // CN 2026.11.25 RVA 3969E9: dispatch on the destination key alone.
            return match b.key_type {
                0 => {
                    let weight = |w: i8| w as f32 * (1.0 / 15.0);
                    let mut left = weight(a.weights[0]) * delta;
                    let mut right = weight(b.weights[1]) * delta;
                    // Nonuniform Hermite slopes (396A20). Missing neighbours use
                    // the one-sided term. A zero weight really does flatten it.
                    if let Some(prev) = i.checked_sub(1).map(|j| self.keys[j]) {
                        if b.time > prev.time {
                            left = (left + weight(a.weights[1]) * (a.value - prev.value))
                                * (span / (b.time - prev.time));
                        }
                    }
                    if let Some(next) = self.keys.get(i + 2) {
                        if next.time > a.time {
                            right = (right + weight(b.weights[0]) * (next.value - b.value))
                                * (span / (next.time - a.time));
                        }
                    }
                    let t2 = t * t;
                    let t3 = t2 * t;
                    (2.0 * t3 - 3.0 * t2 + 1.0) * a.value
                        + (3.0 * t2 - 2.0 * t3) * b.value
                        + (t3 - 2.0 * t2 + t) * left
                        + (t3 - t2) * right
                }
                2 => a.value,
                _ => a.value + delta * t,
            };
        }
        last.value
    }

    pub fn evaluate(&self, frame: f32, default: f32) -> f32 {
        if self.keys.is_empty() {
            return default;
        }
        if self.keys.len() == 1 {
            return self.keys[0].value;
        }
        let first = self.keys[0];
        let last = *self.keys.last().unwrap();
        let span = last.time - first.time;
        if frame < first.time {
            if span > 1e-4 {
                match self.pre_behavior {
                    1 => {
                        let wrapped = first.time + (frame - first.time).rem_euclid(span);
                        return self.evaluate_in_range(wrapped);
                    }
                    2 => {
                        let rel = frame - first.time;
                        let cycles = (rel / span).floor();
                        let t_in_cycle = first.time + (rel - cycles * span);
                        return self.evaluate_in_range(t_in_cycle)
                            + cycles * (last.value - first.value);
                    }
                    _ => {}
                }
            }
            return first.value;
        }
        if frame > last.time {
            if span > 1e-4 {
                match self.post_behavior {
                    1 => {
                        let wrapped = first.time + (frame - first.time).rem_euclid(span);
                        return self.evaluate_in_range(wrapped);
                    }
                    2 => {
                        let rel = frame - first.time;
                        let cycles = (rel / span).floor();
                        let t_in_cycle = first.time + (rel - cycles * span);
                        return self.evaluate_in_range(t_in_cycle)
                            + cycles * (last.value - first.value);
                    }
                    _ => {}
                }
            }
            return last.value;
        }
        self.evaluate_in_range(frame)
    }
}

/// RGB color keyframe (16 bytes on disk: `u16 time, u16 key_type, f32 r, f32 g, f32 b`).
#[derive(Debug, Clone, Copy)]
pub struct CurveKeyRgb {
    pub time: f32,
    pub key_type: u16,
    pub rgb: [f32; 3],
}

#[derive(Debug, Clone, Default)]
pub struct AvfxCurveRgb {
    pub pre_behavior: i32,
    pub post_behavior: i32,
    pub keys: Vec<CurveKeyRgb>,
}

impl AvfxCurveRgb {
    #[inline]
    pub fn has_cyclic_behavior(&self) -> bool {
        matches!(self.pre_behavior, 1 | 2) || matches!(self.post_behavior, 1 | 2)
    }

    fn evaluate_in_range(&self, frame: f32) -> [f32; 3] {
        let last = self.keys.last().unwrap();
        if frame <= self.keys[0].time {
            return self.keys[0].rgb;
        }
        if frame >= last.time {
            return last.rgb;
        }
        for w in self.keys.windows(2) {
            let a = w[0];
            let b = w[1];
            if frame >= a.time && frame <= b.time {
                if a.key_type == 2 || (b.time - a.time).abs() < 1e-5 {
                    return a.rgb;
                }
                let t = ((frame - a.time) / (b.time - a.time)).clamp(0.0, 1.0);
                return [
                    a.rgb[0] + (b.rgb[0] - a.rgb[0]) * t,
                    a.rgb[1] + (b.rgb[1] - a.rgb[1]) * t,
                    a.rgb[2] + (b.rgb[2] - a.rgb[2]) * t,
                ];
            }
        }
        last.rgb
    }

    pub fn evaluate(&self, frame: f32, default: [f32; 3]) -> [f32; 3] {
        if self.keys.is_empty() {
            return default;
        }
        if self.keys.len() == 1 {
            return self.keys[0].rgb;
        }
        let first = self.keys[0];
        let last = *self.keys.last().unwrap();
        let span = last.time - first.time;
        if frame < first.time {
            if span > 1e-4 && matches!(self.pre_behavior, 1 | 2) {
                let wrapped = first.time + (frame - first.time).rem_euclid(span);
                return self.evaluate_in_range(wrapped);
            }
            return first.rgb;
        }
        if frame > last.time {
            if span > 1e-4 && matches!(self.post_behavior, 1 | 2) {
                let wrapped = first.time + (frame - first.time).rem_euclid(span);
                return self.evaluate_in_range(wrapped);
            }
            return last.rgb;
        }
        self.evaluate_in_range(frame)
    }
}

#[derive(Debug, Clone, Default)]
pub struct AvfxCurve3Axis {
    /// FFXIV `ACT` (`AxisConnect`): 0=None, 1=X_YZ, 2=X_Y, 3=X_Z, 4=Y_XZ, 5=Y_X, 6=Y_Z, 7=Z_XY, 8=Z_X, 9=Z_Y, 10=XYZ.
    pub axis_connect: i32,
    /// FFXIV `ACTR` (`AxisConnectRandom`): same enum applied to per-particle random `XR/YR/ZR` offsets.
    pub axis_connect_random: i32,
    pub x: AvfxCurve1D,
    pub y: AvfxCurve1D,
    pub z: AvfxCurve1D,
    pub x_rand: AvfxCurve1D,
    pub y_rand: AvfxCurve1D,
    pub z_rand: AvfxCurve1D,
}

impl AvfxCurve3Axis {
    #[inline]
    fn apply_axis_connect(connect: i32, x: f32, y: f32, z: f32) -> [f32; 3] {
        match connect {
            1 | 10 => [x, x, x], // X_YZ / XYZ (uniform scale, e.g. Gekko full moon 2.85 x 2.85)
            2 => [x, x, z],      // X_Y
            3 => [x, y, x],      // X_Z (e.g. Midare moon cylinder X=Z=0.98)
            4 => [y, y, y],      // Y_XZ
            5 => [y, y, z],      // Y_X
            6 => [x, y, y],      // Y_Z
            7 => [z, z, z],      // Z_XY
            8 => [z, y, z],      // Z_X
            9 => [x, z, z],      // Z_Y
            _ => [x, y, z],      // 0 = None
        }
    }

    pub fn evaluate(&self, frame: f32, default: [f32; 3]) -> [f32; 3] {
        let x = self.x.evaluate(frame, default[0]);
        let y = self.y.evaluate(frame, default[1]);
        let z = self.z.evaluate(frame, default[2]);
        Self::apply_axis_connect(self.axis_connect, x, y, z)
    }

    /// Evaluate base 3-axis curve plus FFXIV `XR/YR/ZR` per-particle random offset (`rand_signed` in `[-1, 1]`),
    /// using `continuous_frame` for axes with cyclic `BvPr/BvPo = 1|2` and `envelope_frame` otherwise.
    pub fn evaluate_dual_clock_with_rand(
        &self,
        envelope_frame: f32,
        continuous_frame: f32,
        default: [f32; 3],
        rand_signed: [f32; 3],
    ) -> [f32; 3] {
        let fx = if self.x.has_cyclic_behavior() { continuous_frame } else { envelope_frame };
        let fy = if self.y.has_cyclic_behavior() { continuous_frame } else { envelope_frame };
        let fz = if self.z.has_cyclic_behavior() { continuous_frame } else { envelope_frame };
        let base = Self::apply_axis_connect(
            self.axis_connect,
            self.x.evaluate(fx, default[0]),
            self.y.evaluate(fy, default[1]),
            self.z.evaluate(fz, default[2]),
        );
        if self.x_rand.keys.is_empty() && self.y_rand.keys.is_empty() && self.z_rand.keys.is_empty() {
            return base;
        }
        let frx = if self.x_rand.has_cyclic_behavior() { continuous_frame } else { envelope_frame };
        let fry = if self.y_rand.has_cyclic_behavior() { continuous_frame } else { envelope_frame };
        let frz = if self.z_rand.has_cyclic_behavior() { continuous_frame } else { envelope_frame };
        let dx = 0.5 * self.x_rand.evaluate(frx, 0.0) * rand_signed[0];
        let dy = 0.5 * self.y_rand.evaluate(fry, 0.0) * rand_signed[1];
        let dz = 0.5 * self.z_rand.evaluate(frz, 0.0) * rand_signed[2];
        let delta = Self::apply_axis_connect(self.axis_connect_random, dx, dy, dz);
        [base[0] + delta[0], base[1] + delta[1], base[2] + delta[2]]
    }

    /// Evaluate base 3-axis curve plus FFXIV `XR/YR/ZR` per-particle random offset (`rand_signed` in `[-1, 1]`).
    pub fn evaluate_with_rand(
        &self,
        frame: f32,
        default: [f32; 3],
        rand_signed: [f32; 3],
    ) -> [f32; 3] {
        let base = self.evaluate(frame, default);
        if self.x_rand.keys.is_empty() && self.y_rand.keys.is_empty() && self.z_rand.keys.is_empty() {
            return base;
        }
        // FFXIV `XR/YR/ZR` stores total random span `R` (e.g. `2*PI` for full 360° spin, or `0.2`
        // around `base=0.2` -> `[0.1..0.3]`), so centered signed offset is `[-0.5*R, +0.5*R]`.
        let dx = 0.5 * self.x_rand.evaluate(frame, 0.0) * rand_signed[0];
        let dy = 0.5 * self.y_rand.evaluate(frame, 0.0) * rand_signed[1];
        let dz = 0.5 * self.z_rand.evaluate(frame, 0.0) * rand_signed[2];
        let delta = Self::apply_axis_connect(self.axis_connect_random, dx, dy, dz);
        [base[0] + delta[0], base[1] + delta[1], base[2] + delta[2]]
    }
}

#[derive(Debug, Clone, Default)]
pub struct AvfxCurve2Axis {
    /// FFXIV `ACT` (`AxisConnect`): 0=None, 1=X_Y, 2=Y_X.
    pub axis_connect: i32,
    /// FFXIV `ACTR` (`AxisConnectRandom`): same enum applied to per-particle random `XR/YR` offsets.
    pub axis_connect_random: i32,
    pub x: AvfxCurve1D,
    pub y: AvfxCurve1D,
    pub x_rand: AvfxCurve1D,
    pub y_rand: AvfxCurve1D,
}

impl AvfxCurve2Axis {
    #[inline]
    fn apply_axis_connect(connect: i32, x: f32, y: f32) -> [f32; 2] {
        match connect {
            1 => [x, x], // X_Y
            2 => [y, y], // Y_X
            _ => [x, y], // 0 = None
        }
    }

    pub fn evaluate(&self, frame: f32, default: [f32; 2]) -> [f32; 2] {
        Self::apply_axis_connect(
            self.axis_connect,
            self.x.evaluate(frame, default[0]),
            self.y.evaluate(frame, default[1]),
        )
    }

    /// Evaluate base 2-axis curve using `continuous_frame` for axes with cyclic
    /// `BvPr/BvPo = 1|2` and `envelope_frame` for clamped (`BvPo == 0`) axes.
    pub fn evaluate_dual_clock(
        &self,
        envelope_frame: f32,
        continuous_frame: f32,
        default: [f32; 2],
    ) -> [f32; 2] {
        Self::apply_axis_connect(
            self.axis_connect,
            self.x
                .evaluate_dual_clock(envelope_frame, continuous_frame, default[0]),
            self.y
                .evaluate_dual_clock(envelope_frame, continuous_frame, default[1]),
        )
    }

    /// Evaluate 2-axis curve plus native per-particle `XR/YR` random offset (`rand_signed` in `[-1, 1]`),
    /// routing each independent axis by its own `has_cyclic_behavior()` flag (`BvPr/BvPo ∈ {1, 2}`
    /// uses `continuous_frame`; `BvPo == 0` Clamp masks strictly use `envelope_frame`).
    pub fn evaluate_dual_clock_with_rand(
        &self,
        envelope_frame: f32,
        continuous_frame: f32,
        default: [f32; 2],
        rand_signed: [f32; 2],
    ) -> [f32; 2] {
        let base = self.evaluate_dual_clock(envelope_frame, continuous_frame, default);
        let rx = if self.x_rand.keys.is_empty() {
            0.0
        } else {
            self.x_rand
                .evaluate_dual_clock(envelope_frame, continuous_frame, 0.0)
                * rand_signed[0]
        };
        let ry = if self.y_rand.keys.is_empty() {
            0.0
        } else {
            self.y_rand
                .evaluate_dual_clock(envelope_frame, continuous_frame, 0.0)
                * rand_signed[1]
        };
        let rand = Self::apply_axis_connect(self.axis_connect_random, rx, ry);
        [base[0] + rand[0], base[1] + rand[1]]
    }

    /// Evaluate 2-axis curve plus native per-particle `XR/YR` random offset (`rand_signed` in `[-1, 1]`).
    pub fn evaluate_with_rand(
        &self,
        frame: f32,
        default: [f32; 2],
        rand_signed: [f32; 2],
    ) -> [f32; 2] {
        let base = self.evaluate(frame, default);
        let rx = if self.x_rand.keys.is_empty() {
            0.0
        } else {
            self.x_rand.evaluate(frame, 0.0) * rand_signed[0]
        };
        let ry = if self.y_rand.keys.is_empty() {
            0.0
        } else {
            self.y_rand.evaluate(frame, 0.0) * rand_signed[1]
        };
        let rand = Self::apply_axis_connect(self.axis_connect_random, rx, ry);
        [base[0] + rand[0], base[1] + rand[1]]
    }
}

#[derive(Debug, Clone, Default)]
pub struct AvfxCurveColor {
    pub rgb: AvfxCurveRgb,
    pub alpha: AvfxCurve1D,
    pub scale_r: AvfxCurve1D,
    pub scale_g: AvfxCurve1D,
    pub scale_b: AvfxCurve1D,
    pub scale_a: AvfxCurve1D,
    pub brightness: AvfxCurve1D,
}

impl AvfxCurveColor {
    /// Evaluate RGBA color with per-channel `SclR/G/B` and brightness applied to RGB and `A * SclA` to Alpha.
    pub fn evaluate(&self, frame: f32) -> [f32; 4] {
        let rgb = self.rgb.evaluate(frame, [1.0, 1.0, 1.0]);
        let sr = self.scale_r.evaluate(frame, 1.0);
        let sg = self.scale_g.evaluate(frame, 1.0);
        let sb = self.scale_b.evaluate(frame, 1.0);
        let a = self.alpha.evaluate(frame, 1.0);
        let scl_a = self.scale_a.evaluate(frame, 1.0);
        let bri = self.brightness.evaluate(frame, 1.0).clamp(0.0, 8.0);
        [
            (rgb[0] * sr * bri).clamp(0.0, 4.0),
            (rgb[1] * sg * bri).clamp(0.0, 4.0),
            (rgb[2] * sb * bri).clamp(0.0, 4.0),
            // Preserve authentic `SclA > 1.0` (e.g. `7506 P[0/3]` `SclA=3.0`, `7505 P[3]` `SclA=5.0`)
            // through to HLSL so texture alpha multiplies BEFORE final `saturate(col.a)`.
            (a * scl_a).clamp(0.0, 8.0),
        ]
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AvfxBlendMode {
    AlphaBlend,
    Multiply,
    Additive,
    Subtract,
    Screen,
}

impl AvfxBlendMode {
    /// Map FFXIV AVFX `RMT` (`DrawMode`) enum to GPU blend mode.
    /// Verified directly against VFXEditor (`DrawMode`: `0=Blend, 1=Multiply, 2=Add, 3=Subtract,
    /// 4=Screen, 5=Reverse, 6=Min, 7=Max`) and CN Dawntrail 7.0 SqPack (`8=Blend, 9=Multiply,
    /// 10/11=Add, 12=Screen`).
    pub fn from_rmt(rmt: i32) -> Self {
        match rmt {
            0 | 8 => Self::AlphaBlend,
            1 | 9 => Self::Multiply,
            2 | 10 | 11 => Self::Additive,
            3 | 5 => Self::Subtract,
            4 | 12 => Self::Screen,
            _ => Self::AlphaBlend,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParticleVariety {
    Powder,     // PrVT = 1 (billboard / simple particle cloud)
    Windmill,   // PrVT = 2 (windmill / crossed rotating radial quad blades)
    Line,       // PrVT = 3 (oriented ribbon / line quad)
    Model,      // PrVT = 5 (embedded 3D Modl mesh)
    Polyline,   // PrVT = 6 (textured trail / ribbon strip, e.g. Guren/Ikishoten)
    Polygon,    // PrVT = 8 (flat oriented quad / polygon)
    Decal,      // PrVT = 10 (ground-projected textured decal quad)
    DecalRing,  // PrVT = 11 (ground-projected textured ring/disc decal)
    Disc,       // PrVT = 12 (procedural disc / ring mesh)
    LightModel, // PrVT = 13 (embedded 3D Modl mesh via Data.MNO)
    ModelSkin,  // PrVT = 14 (aura on existing skinned geometry, not an embedded mesh)
    Unsupported(i32),
}

impl ParticleVariety {
    pub fn from_prvt(v: i32) -> Self {
        match v {
            1 => Self::Powder,
            2 => Self::Windmill,
            3 => Self::Line,
            5 => Self::Model,
            6 => Self::Polyline,
            8 => Self::Polygon,
            10 => Self::Decal,
            11 => Self::DecalRing,
            12 => Self::Disc,
            13 => Self::LightModel,
            14 => Self::ModelSkin,
            other => Self::Unsupported(other),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinderVariety {
    Point,      // BnVr = 0 (character or ground-projected point anchor)
    Linear,     // BnVr = 1 (source -> goal linear projectile flight)
    Spline,     // BnVr = 2
    Camera,     // BnVr = 3
    LinearAdjust, // BnVr = 4 (source-to-goal oriented anchor)
    Unsupported(i32),
}

impl BinderVariety {
    pub fn from_bnvr(v: i32) -> Self {
        match v {
            0 => Self::Point,
            1 => Self::Linear,
            2 => Self::Spline,
            3 => Self::Camera,
            4 => Self::LinearAdjust,
            other => Self::Unsupported(other),
        }
    }
}

/// Unified rotation / direction base type (`RBDT`) matching VFXEditor's `RotationDirectionBase`:
/// `0=X, 1=Y, 2=Z, 3=MoveDirection, 4=BillboardAxisY, 5=ScreenBillboard, 6=CameraBillboard,
///  7=MoveDirectionBillboard, 8=CameraBillboardAxisY, 9=TreeBillboard, 10=None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RotDirBase {
    /// Local / non-billboard frame (`0..=3`, `7=MoveDirectionBillboard`, `10=None`, or unknown).
    Local(i32),
    /// World-Y-up cylindrical billboard facing the camera (`4=BillboardAxisY | 8=CameraBillboardAxisY`).
    BillboardY,
    /// Full screen / camera-aligned billboard (`5=ScreenBillboard | 6=CameraBillboard`).
    BillboardCamera,
    /// Emitter-local-Y cylindrical billboard (`9=TreeBillboard`, e.g. blade-axis katana lightning).
    BillboardLocalY,
}

impl RotDirBase {
    pub const fn from_raw(v: i32) -> Self {
        match v {
            4 | 8 => Self::BillboardY,
            5 | 6 => Self::BillboardCamera,
            9 => Self::BillboardLocalY,
            other => Self::Local(other),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AvfxSchedulerItem {
    pub enabled: bool,
    pub start_time: i32,
    pub timeline_idx: i32,
}

#[derive(Debug, Clone, Default)]
pub struct AvfxScheduler {
    pub items: Vec<AvfxSchedulerItem>,
    /// Event-triggered timelines from `Schd.Trgr` (e.g. `mgc_2kt001c1t` `Trgr[0] -> TmLn[1]`
    /// fired on cast completion for Midare Setsugekka's expanding ground frost/moon rings).
    pub triggers: Vec<AvfxSchedulerItem>,
}

/// Native FFXIV `TmLn.Clip` 164-byte command block referenced by `TmLn.Item.ClNo`.
/// FourCC is stored little-endian in bytes `[0..4]` (`PLLU`->`ULLP`, `LLIK`->`KILL`,
/// ` DNE`->`END`, ` GRT`->`TRG`), with primary integer parameter in bytes `[4..8]`.
#[derive(Debug, Clone, PartialEq)]
pub enum AvfxTimelineClip {
    /// `ULLP` (`PLLU`): unlock cast-loop holding so emitters/particles advance past `[LpSt, LpEd]`.
    UnlockLoop,
    /// `KILL` (`LLIK`): smoothly kill active emitters/particles over `fade_frames` (30fps).
    Kill { fade_frames: f32 },
    /// `END` (` DNE` / `\0DNE`): terminate the timeline and clear remaining completed items.
    End,
    /// `TRG` (` GRT` / `\0GRT`): dynamically trigger `Schd.Trgr[trigger_idx]` on this effect.
    Trigger { trigger_idx: usize },
    /// Any other clip FourCC (`REST`, `RTRG`, etc.) safely preserved without panicking.
    Other([u8; 4]),
}

#[derive(Debug, Clone)]
pub struct AvfxTimelineItem {
    pub enabled: bool,
    pub start_time: i32,
    pub end_time: i32,
    pub binder_idx: i32,
    pub emitter_idx: i32,
    pub clip_idx: i32,
}

#[derive(Debug, Clone, Default)]
pub struct AvfxTimeline {
    pub binder_idx: i32,
    pub items: Vec<AvfxTimelineItem>,
    pub clips: Vec<AvfxTimelineClip>,
}

impl AvfxTimeline {
    pub fn has_any_clip(&self) -> bool {
        self.items
            .iter()
            .any(|it| it.enabled && it.clip_idx >= 0 && (it.clip_idx as usize) < self.clips.len())
    }

    pub fn has_unlock_loop(&self) -> bool {
        self.items.iter().any(|it| {
            it.enabled
                && it.clip_idx >= 0
                && matches!(
                    self.clips.get(it.clip_idx as usize),
                    Some(AvfxTimelineClip::UnlockLoop)
                )
        })
    }

    /// Return the fade duration (30fps frames) if this timeline schedules a `KILL` clip at `StTm <= 0`.
    pub fn immediate_kill_fade_frames(&self) -> Option<f32> {
        self.items.iter().find_map(|it| {
            if !it.enabled || it.start_time > 0 || it.clip_idx < 0 {
                return None;
            }
            match self.clips.get(it.clip_idx as usize) {
                Some(AvfxTimelineClip::Kill { fade_frames }) => Some(*fade_frames),
                _ => None,
            }
        })
    }
}

#[derive(Debug, Clone)]
pub struct AvfxBinderEndpoint {
    pub bind_type: i32,
    pub point_type: i32,
    pub point_id: i32,
    pub pos_offset: AvfxCurve3Axis,
    /// Ring center in the source-to-goal frame (lateral, vertical, fraction along the chord).
    pub ring_center: Option<[f32; 3]>,
    pub ring_radius: f32,
}

impl Default for AvfxBinderEndpoint {
    fn default() -> Self {
        Self {
            bind_type: 0,
            point_type: 0,
            point_id: -1,
            pos_offset: AvfxCurve3Axis::default(),
            ring_center: None,
            ring_radius: 0.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AvfxBinder {
    pub variety: BinderVariety,
    /// FFXIV `RoTp` (`BinderRotation`): `0 = Standard` (chord-aligned), non-zero = velocity/tangent-aligned.
    pub rot_type: i32,
    pub life: f32,
    /// Source bind target type (`PrpS.BPT`: 0 = Caster, 1 = Target).
    pub source_bind_type: i32,
    /// FFXIV `PrpS.BPTP` (`BindPointType`): 0/1 = Origin/Ground (ignore stale `BPID`),
    /// 2 = ByName (e.g. `"null"` target center), 3 = ById (honor `BPID` bone/weapon lookup).
    pub source_bind_point_type: i32,
    pub source_bind_point_id: i32,
    pub source_pos_offset: [f32; 3],
    pub goal: Option<AvfxBinderEndpoint>,
    pub spline_controls: [Option<AvfxBinderEndpoint>; 2],
    /// `bTSc`: inherit the bound actor's transform scale.
    pub inherit_transform_scale: bool,
    /// `bFTO`: follow target orientation flag on binder.
    pub follow_target_orientation: bool,
    pub carry_over_factor: AvfxCurve1D,
}

impl Default for AvfxBinder {
    fn default() -> Self {
        Self {
            variety: BinderVariety::Point,
            rot_type: 0,
            life: 60.0,
            source_bind_type: 0,
            source_bind_point_type: 3,
            source_bind_point_id: -1,
            source_pos_offset: [0.0; 3],
            goal: None,
            spline_controls: [None, None],
            inherit_transform_scale: false,
            follow_target_orientation: false,
            carry_over_factor: AvfxCurve1D::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AvfxEmitterSpawnItem {
    pub enabled: bool,
    pub target_idx: i32,
    /// FFXIV `LoDr` (`LocalDirection`): non-zero aligns spawned particle along `VEmt` emission normal.
    pub local_direction: i32,
    pub create_time: i32,
    pub create_count: i32,
    /// FFXIV `PICd` (`ParentInfluenceCoordOptions`):
    /// 0=InitialPosition, 1=InitialPosition_WithOptions, 2=AllAlways, 3=AllInitial,
    /// 4=AllAlways_NoPosition, 5=AllInitial_NoPosition, 6=None, 7=WithOptions_NoPosition.
    pub parent_influence_coord: i32,
    /// FFXIV `PICo` (`ParentInfluenceColorOptions`): non-zero inherits parent emitter color/alpha.
    pub parent_influence_color: i32,
    pub influence_scale: bool,
    pub influence_rot: bool,
    pub influence_pos: bool,
    pub override_life: bool,
    pub override_life_val: i32,
    pub start_frame: i32,
    pub generate_delay: i32,
    /// FFXIV `bGD` (`GenerateDelayByOne`): when true, spawns each of the `CrCn` instances
    /// sequentially spaced by `generate_delay` frames instead of simultaneously in one burst!
    pub generate_delay_by_one: bool,
    /// Per-instance angular step (`BIAX`/`BIAY`/`BIAZ` in radians, e.g. Enpi `BIAZ = +30°` twin X-blades).
    pub by_injection_angle: [f32; 3],
}

#[derive(Debug, Clone)]
pub struct AvfxEmitter {
    pub variety: i32, // EVT: 0=Point, 3=SphereModel, 5=Model, etc.
    /// FFXIV `RBDT` (`RotationDirectionBase`): 0=X, 1=Y, 2=Z, 4=BillboardAxisY, 5=ScreenBillboard, 6=CameraBillboard, 8=CameraBillboardAxisY.
    pub rot_dir_base: i32,
    /// Euler rotation order (`ROT`: 0=XYZ, 1=YZX, 2=ZXY, 3=XZY, 4=YXZ, 5=ZYX).
    pub rot_order: i32,
    /// FFXIV `CCOT` (`CoordComputeOrder`: 0=SRT, 1=STR, 2=RST, 3=RTS, 4=TSR, 5=TRS).
    pub coord_compute_order: i32,
    pub life: f32,
    pub infinite_life: bool,
    /// FFXIV `LpSt` / `LpEd` / `ClCn` emitter loop window (used by cast charging VFXs like
    /// `cmkt_castx0t` LB3 & `cmml_castx1f` LB1/2 to keep aura/sparks looping for the full cast bar).
    pub loop_start: i32,
    pub loop_end: i32,
    pub loop_count: i32,
    pub create_count: AvfxCurve1D,
    pub create_interval: AvfxCurve1D,
    pub pos: AvfxCurve3Axis,
    pub rot: AvfxCurve3Axis,
    pub scl: AvfxCurve3Axis,
    pub color: AvfxCurveColor,
    pub particles: Vec<AvfxEmitterSpawnItem>,
    pub child_emitters: Vec<AvfxEmitterSpawnItem>,
    pub model_idx: i32,
    pub radius: AvfxCurve1D,
    /// Cylinder length / height curve from `Emit.Data.Len` (e.g. Meikyo `EVT=4` 3-Sen height).
    pub len: AvfxCurve1D,
    /// Angular / radial division counts from `Emit.Data` (`DivX`/`DivY`, e.g. Meikyo `EVT=4 DivX=3` 3-Sen orbit).
    pub div_x: u32,
    pub div_y: u32,
    /// Radial/normal injection speed curves from `Emit.Data` (`IjS` / `IjSR`, units per 30fps frame).
    pub injection_speed: AvfxCurve1D,
    pub injection_speed_rand: AvfxCurve1D,
    /// Generation method from `Emit.Data.GeMT`.
    pub generate_method: i32,
}

impl Default for AvfxEmitter {
    fn default() -> Self {
        Self {
            variety: 0,
            rot_dir_base: 2,
            rot_order: 0,
            coord_compute_order: 0,
            life: 60.0,
            infinite_life: false,
            loop_start: 0,
            loop_end: 0,
            loop_count: 0,
            create_count: AvfxCurve1D::default(),
            create_interval: AvfxCurve1D::default(),
            pos: AvfxCurve3Axis::default(),
            rot: AvfxCurve3Axis::default(),
            scl: AvfxCurve3Axis::default(),
            color: AvfxCurveColor::default(),
            particles: Vec::new(),
            child_emitters: Vec::new(),
            model_idx: -1,
            radius: AvfxCurve1D::default(),
            len: AvfxCurve1D::default(),
            div_x: 1,
            div_y: 0,
            injection_speed: AvfxCurve1D::default(),
            injection_speed_rand: AvfxCurve1D::default(),
            generate_method: 0,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AvfxUvSet {
    /// Model UV channel selector (`CUvT`: 0 = UV1, 1 = UV2, 2 = UV3, 3 = UV4).
    pub uv_channel: u8,
    pub scale: AvfxCurve2Axis,
    pub scroll: AvfxCurve2Axis,
    pub rot: AvfxCurve1D,
}

/// FFXIV AVFX `TCCT` (`TextureColorCalculate` — verified against VFXEditor & CN SqPack).
/// WARNING: `0` is `Multiply`, NOT `None` (`5`)!
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TexColorCalc {
    #[default]
    Multiply = 0,
    Add = 1,
    Subtract = 2,
    Max = 3,
    Min = 4,
    None = 5,
}

impl TexColorCalc {
    #[inline]
    pub fn from_raw(raw: i32) -> Self {
        match raw {
            0 => Self::Multiply,
            1 => Self::Add,
            2 => Self::Subtract,
            3 => Self::Max,
            4 => Self::Min,
            5 => Self::None,
            _ => Self::Multiply,
        }
    }

    #[inline]
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// FFXIV AVFX `TCAT` (`TextureAlphaCalculate` — verified against VFXEditor & CN SqPack).
/// WARNING: `0` is `Multiply`, NOT `None` (`3`)!
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum TexAlphaCalc {
    #[default]
    Multiply = 0,
    Max = 1,
    Min = 2,
    None = 3,
}

impl TexAlphaCalc {
    #[inline]
    pub fn from_raw(raw: i32) -> Self {
        match raw {
            0 => Self::Multiply,
            1 => Self::Max,
            2 => Self::Min,
            3 => Self::None,
            _ => Self::Multiply,
        }
    }

    #[inline]
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

#[derive(Debug, Clone)]
pub struct AvfxTexColor1 {
    pub enabled: bool,
    pub color_to_alpha: bool,
    /// True when texture uses screen copy / refraction (`bUSC`).
    pub use_screen_copy: bool,
    pub uv_set_idx: usize,
    pub tex_indices: Vec<u8>,
    /// Animated texture list selector curve (`TxN` in VFXEditor `AvfxParticleTextureColor1`).
    pub tex_n: AvfxCurve1D,
    /// Texture border mode on U (`TBUT`: 0 = Repeat/Wrap, 1 = Clamp, 2 = Mirror).
    pub border_u: i32,
    /// Texture border mode on V (`TBVT`: 0 = Repeat/Wrap, 1 = Clamp, 2 = Mirror).
    pub border_v: i32,
    /// Texture color calculation (`TCCT`: 0 = Multiply, 1 = Add, 2 = Subtract, 3 = Max, 4 = Min, 5 = None).
    pub color_calc: TexColorCalc,
    /// Texture alpha calculation (`TCAT`: 0 = Multiply, 1 = Max, 2 = Min, 3 = None).
    pub alpha_calc: TexAlphaCalc,
}

impl Default for AvfxTexColor1 {
    fn default() -> Self {
        Self {
            enabled: false,
            color_to_alpha: false,
            use_screen_copy: false,
            uv_set_idx: 0,
            tex_indices: Vec::new(),
            tex_n: AvfxCurve1D::default(),
            border_u: 1,
            border_v: 1,
            color_calc: TexColorCalc::Add,
            alpha_calc: TexAlphaCalc::Max,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AvfxTexColor2 {
    pub enabled: bool,
    pub color_to_alpha: bool,
    pub use_screen_copy: bool,
    pub uv_set_idx: usize,
    pub tex_idx: i32,
    /// Texture border mode on U (`TBUT`: 0 = Repeat/Wrap, 1 = Clamp, 2 = Mirror).
    pub border_u: i32,
    /// Texture border mode on V (`TBVT`: 0 = Repeat/Wrap, 1 = Clamp, 2 = Mirror).
    pub border_v: i32,
    /// Texture color calculation (`TCCT`: 0 = Multiply, ..., 5 = None / alpha mask only).
    pub color_calc: TexColorCalc,
    /// Texture alpha calculation (`TCAT`: 0 = Multiply, 1 = Max, 2 = Min, 3 = None / color only).
    pub alpha_calc: TexAlphaCalc,
}

impl Default for AvfxTexColor2 {
    fn default() -> Self {
        Self {
            enabled: false,
            color_to_alpha: false,
            use_screen_copy: false,
            uv_set_idx: 0,
            tex_idx: -1,
            border_u: 1,
            border_v: 1,
            color_calc: TexColorCalc::Multiply,
            alpha_calc: TexAlphaCalc::Multiply,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AvfxSimpleParticle {
    pub create_count: i32,
    pub create_area: [f32; 3],
    pub drag: [f32; 3],
    pub gravity: [f32; 3],
    pub scale_begin: [f32; 2],
    pub scale_end: [f32; 2],
    pub scale_curve: f32,
    pub scale_rand_x: [f32; 2],
    pub scale_rand_y: [f32; 2],
    pub scale_rand_link: bool,
    pub pivot: [f32; 2],
    pub block_num: u32,
    pub rot_vel: [f32; 3],
    pub rot_base: [f32; 3],
    pub vel_min: f32,
    pub vel_max: f32,
    /// Authentic FFXIV `PrVT=3 (Line)` spark length range (`LLin` / `LLax`, in meters).
    pub line_len_min: f32,
    pub line_len_max: f32,
    pub uv_cell_u: u32,
    pub uv_cell_v: u32,
    pub uv_interval: u32,
    pub uv_num_random: u32,
    pub inject_model_idx: i32,
    pub create_interval: i32,
    pub create_interval_count: i32,
    pub create_interval_life: i32,
    pub colors: [[f32; 4]; 4],
    pub frames: [f32; 4],
}

impl Default for AvfxSimpleParticle {
    fn default() -> Self {
        Self {
            create_count: 16,
            create_area: [0.1, 0.1, 0.1],
            drag: [0.98, 0.98, 0.98],
            gravity: [0.0, 0.0, 0.0],
            scale_begin: [0.2, 0.2],
            scale_end: [0.1, 0.1],
            scale_curve: 1.0,
            scale_rand_x: [0.7, 1.3],
            scale_rand_y: [1.0, 1.0],
            scale_rand_link: false,
            pivot: [0.0, 0.0],
            block_num: 1,
            rot_vel: [0.0; 3],
            rot_base: [0.0, 0.0, std::f32::consts::TAU],
            vel_min: 0.02,
            vel_max: 0.08,
            line_len_min: 0.02,
            line_len_max: 0.08,
            uv_cell_u: 1,
            uv_cell_v: 1,
            uv_interval: 1,
            uv_num_random: 1,
            inject_model_idx: -1,
            create_interval: 1,
            create_interval_count: 4,
            create_interval_life: 24,
            colors: [[1.0; 4]; 4],
            frames: [0.0, 5.0, 15.0, 24.0],
        }
    }
}

#[derive(Debug, Clone)]
pub struct AvfxDiscData {
    pub part_count: u32,
    /// Radial tessellation count (`PCnU`, e.g. 5 on soft radial glow/shadow discs).
    pub part_count_u: u32,
    /// Circumferential tessellation count (`PCnV`, e.g. 64 for smooth Gekko moon arcs).
    pub part_count_v: u32,
    pub angle: AvfxCurve1D,
    pub width_begin: AvfxCurve1D,
    pub width_end: AvfxCurve1D,
    pub radius_begin: AvfxCurve1D,
    pub radius_end: AvfxCurve1D,
    pub color_edge_inner: AvfxCurveColor,
    pub color_edge_outer: AvfxCurveColor,
}

impl Default for AvfxDiscData {
    fn default() -> Self {
        Self {
            part_count: 1,
            part_count_u: 2,
            part_count_v: 24,
            angle: AvfxCurve1D::default(),
            width_begin: AvfxCurve1D::default(),
            width_end: AvfxCurve1D::default(),
            radius_begin: AvfxCurve1D::default(),
            radius_end: AvfxCurve1D::default(),
            color_edge_inner: AvfxCurveColor::default(),
            color_edge_outer: AvfxCurveColor::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AvfxPolylineData {
    /// Max trail sample points (`PnC`, e.g. 32 for Ikishoten, 42 for Guren).
    pub point_count: u32,
    /// Center control point index (`PnCC`).
    pub point_count_center: u32,
    /// Smooth spline interpolation along trail history (`bSpl`).
    pub use_spline: bool,
    /// Trail samples stored in emitter-local space (`bLcl`).
    pub is_local: bool,
    /// Orient ribbon along emitter frame instead of camera billboard (`bNtB`).
    pub not_billboard: bool,
    /// Bind ribbon directly across the live weapon blade from hilt to tip (`BdWp != 0`).
    pub bind_weapon: bool,
    /// Bilateral outer-edge feathering (`bEdg != 0` with `CoEB/CoEC/CoEE` 4-column mesh).
    pub use_edge: bool,
    pub width: AvfxCurve1D,
    pub width_begin: AvfxCurve1D,
    pub width_center: AvfxCurve1D,
    pub width_end: AvfxCurve1D,
    pub length: AvfxCurve1D,
    pub color_begin: AvfxCurveColor,
    pub color_center: AvfxCurveColor,
    pub color_end: AvfxCurveColor,
    pub color_edge_begin: AvfxCurveColor,
    pub color_edge_center: AvfxCurveColor,
    pub color_edge_end: AvfxCurveColor,
}

impl Default for AvfxPolylineData {
    fn default() -> Self {
        Self {
            point_count: 24,
            point_count_center: 12,
            use_spline: true,
            is_local: false,
            not_billboard: false,
            bind_weapon: false,
            use_edge: false,
            width: AvfxCurve1D::default(),
            width_begin: AvfxCurve1D::default(),
            width_center: AvfxCurve1D::default(),
            width_end: AvfxCurve1D::default(),
            length: AvfxCurve1D::default(),
            color_begin: AvfxCurveColor::default(),
            color_center: AvfxCurveColor::default(),
            color_end: AvfxCurveColor::default(),
            color_edge_begin: AvfxCurveColor::default(),
            color_edge_center: AvfxCurveColor::default(),
            color_edge_end: AvfxCurveColor::default(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AvfxDecalData {
    /// Scaling factor (`SS`, default 1.0).
    pub scaling_scale: f32,
    /// Decal type / depth test mode (`DDTT`).
    pub decal_type: i32,
}

impl Default for AvfxDecalData {
    fn default() -> Self {
        Self {
            scaling_scale: 1.0,
            decal_type: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct AvfxDecalRingData {
    /// Radial ring band width fraction (`WID`, e.g. 0.50 -> 0.20).
    pub width: AvfxCurve1D,
    /// Scaling factor (`SS`, default 1.0).
    pub scaling_scale: f32,
    /// Ring fan angular fraction (`RF`, 1.0 = full 360 deg).
    pub ring_fan: f32,
}

impl Default for AvfxDecalRingData {
    fn default() -> Self {
        Self {
            width: AvfxCurve1D::default(),
            scaling_scale: 1.0,
            ring_fan: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct AvfxWindmillData {
    /// Windmill UV mapping mode (`WUvT` inside `Data`).
    pub uv_type: i32,
}

#[derive(Debug, Clone)]
pub struct AvfxTexDistort {
    pub enabled: bool,
    pub affect_tc1: bool,
    pub affect_tc2: bool,
    pub affect_tc3: bool,
    pub affect_tc4: bool,
    pub uv_set_idx: usize,
    pub border_u: i32,
    pub border_v: i32,
    pub tex_idx: i32,
    pub power: AvfxCurve1D,
}

impl Default for AvfxTexDistort {
    fn default() -> Self {
        Self {
            enabled: false,
            affect_tc1: false,
            affect_tc2: false,
            affect_tc3: false,
            affect_tc4: false,
            uv_set_idx: 0,
            border_u: 0,
            border_v: 0,
            tex_idx: -1,
            power: AvfxCurve1D::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AvfxParticle {
    pub variety: ParticleVariety,
    pub blend_mode: AvfxBlendMode,
    /// Rotation direction base (`RBDT`: 0=X, 1=Y, 2=Z local axis; >=5 camera/billboard).
    pub rot_dir_base: i32,
    /// Euler rotation order (`RoOT`: 0=XYZ, 1=YZX, 2=ZXY, 3=XZY, 4=YXZ, 5=ZYX).
    pub rot_order: i32,
    /// FFXIV `CCOT` (`CoordComputeOrder`: 0=SRT, 1=STR, 2=RST, 3=RTS, 4=TSR, 5=TRS).
    pub coord_compute_order: i32,
    pub cull_type: i32,
    /// Native FFXIV particle draw priority (`DwPr`, lower values render behind higher values).
    pub draw_priority: i32,
    /// Native FFXIV particle loop window (`LpSt` / `LpEd`, used by cast loops such as `cmcs_castx1m`).
    pub loop_start: i32,
    pub loop_end: i32,
    /// Per-particle depth offset (`DpOf`, used to layer ground decals cleanly without Z-fighting).
    pub depth_offset: f32,
    /// Native FFXIV soft-particle depth fade flag (`DsSp != 0`, 418/1152 SAM particles).
    pub soft_particle: bool,
    /// Native FFXIV depth-write flag (`DsDw != 0`, e.g. solid crystalline ice shatter meshes).
    pub depth_write: bool,
    /// Model Fresnel mode (`Data.FrsT`: 0=None, 1=Normal view-angle fade).
    pub fresnel_type: i32,
    /// AuTT filter from the ModelSkin data block. Preserve unknown bits.
    pub aura_targets: u32,
    /// Model Fresnel exponent curve (`Data.FrC`, default 1.0).
    pub fresnel_curve: AvfxCurve1D,
    /// Model Fresnel normal rotation offset (`Data.FrRt`, 3-axis radians).
    pub fresnel_rot: AvfxCurve3Axis,
    /// Model Fresnel grazing/rim color & alpha (`Data.ColB`, e.g. `A=0` for smooth edge fade-out).
    pub fresnel_col_begin: AvfxCurveColor,
    /// Model Fresnel facing/center color & alpha (`Data.ColE`, e.g. `A=1`).
    pub fresnel_col_end: AvfxCurveColor,
    pub life: f32,
    pub infinite_life: bool,
    /// Particle vertical gravity / acceleration curve (`Gra`, e.g. shattering ice chunks in 7.0).
    pub gravity: AvfxCurve1D,
    /// Particle air resistance / velocity multiplier curve (`ARs`, default 1.0 when empty).
    pub air_resistance: AvfxCurve1D,
    /// Multi-model morph / transition curve (`Data.Moph`, e.g. `36968` intact->fractured ice pillars).
    pub model_morph: AvfxCurve1D,
    pub pos: AvfxCurve3Axis,
    pub rot: AvfxCurve3Axis,
    pub scl: AvfxCurve3Axis,
    pub color: AvfxCurveColor,
    pub uv_sets: Vec<AvfxUvSet>,
    pub model_indices: Vec<u8>,
    pub simple: Option<AvfxSimpleParticle>,
    pub disc: Option<AvfxDiscData>,
    pub polyline: Option<AvfxPolylineData>,
    pub decal: Option<AvfxDecalData>,
    pub decal_ring: Option<AvfxDecalRingData>,
    pub windmill: Option<AvfxWindmillData>,
    pub line_length: Option<AvfxCurve1D>,
    pub tc1: AvfxTexColor1,
    pub tc2: AvfxTexColor2,
    pub tc3: AvfxTexColor2,
    pub tc4: AvfxTexColor2,
    pub td: AvfxTexDistort,
}

impl Default for AvfxParticle {
    fn default() -> Self {
        Self {
            variety: ParticleVariety::Powder,
            blend_mode: AvfxBlendMode::AlphaBlend,
            rot_dir_base: 2,
            rot_order: 0,
            coord_compute_order: 0,
            cull_type: 0,
            draw_priority: 0,
            loop_start: 0,
            loop_end: 0,
            depth_offset: 0.0,
            soft_particle: false,
            depth_write: false,
            fresnel_type: 0,
            aura_targets: 0,
            fresnel_curve: AvfxCurve1D::default(),
            fresnel_rot: AvfxCurve3Axis::default(),
            fresnel_col_begin: AvfxCurveColor::default(),
            fresnel_col_end: AvfxCurveColor::default(),
            life: 20.0,
            infinite_life: false,
            gravity: AvfxCurve1D::default(),
            air_resistance: AvfxCurve1D::default(),
            model_morph: AvfxCurve1D::default(),
            pos: AvfxCurve3Axis::default(),
            rot: AvfxCurve3Axis::default(),
            scl: AvfxCurve3Axis::default(),
            color: AvfxCurveColor::default(),
            uv_sets: Vec::new(),
            model_indices: Vec::new(),
            simple: None,
            disc: None,
            polyline: None,
            decal: None,
            decal_ring: None,
            windmill: None,
            line_length: None,
            tc1: AvfxTexColor1::default(),
            tc2: AvfxTexColor2::default(),
            tc3: AvfxTexColor2::default(),
            tc4: AvfxTexColor2::default(),
            td: AvfxTexDistort::default(),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct AvfxModelVertex {
    pub pos: [f32; 3],
    /// Decoded unit vertex normal (`VDrw` bytes `8..11`, `(u8 - 128) / 127.0`).
    pub normal: [f32; 3],
    pub color: [f32; 4],
    /// Centered AVFX UV1 (`VDrw` bytes `20..24`, per VFXEditor `AvfxVertexes.cs`).
    pub uv1: [f32; 2],
    /// Centered AVFX UV2 (`VDrw` bytes `24..28`, per VFXEditor `AvfxVertexes.cs`).
    pub uv2: [f32; 2],
    /// Centered AVFX UV3 (`VDrw` bytes `28..32`, per VFXEditor `AvfxVertexes.cs`).
    pub uv3: [f32; 2],
    /// Centered AVFX UV4 (`VDrw` bytes `32..36`, per VFXEditor `AvfxVertexes.cs`).
    pub uv4: [f32; 2],
}

impl AvfxModelVertex {
    /// Select model UV pair by `AvfxUvSet.uv_channel` (`0..=3`), falling back to `uv1` when zeroed.
    #[inline]
    pub fn uv_for_channel(&self, channel: u8) -> [f32; 2] {
        let pair = match channel {
            0 => self.uv1,
            1 => self.uv2,
            2 => self.uv3,
            3 => self.uv4,
            _ => self.uv1,
        };
        if pair[0].abs() > 1e-6 || pair[1].abs() > 1e-6 {
            pair
        } else {
            self.uv1
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AvfxModel {
    pub vertices: Vec<AvfxModelVertex>,
    pub indices: Vec<u16>,
    /// Optional emitter spawn points from `VEmt` (28-byte stride: `pos: 3*f32, normal: 3*f32, color: 4*u8`).
    pub emit_points: Vec<[f32; 3]>,
    /// Corresponding unit emission normals from `VEmt` (used when `ItPr.LoDr != 0`).
    pub emit_normals: Vec<[f32; 3]>,
}

#[derive(Debug, Clone, Default)]
pub struct AvfxDocument {
    pub version: u32,
    /// Root revision scale. Missing channels have unit scale, including legacy documents.
    pub revision_scale: [Option<f32>; 3],
    pub schedulers: Vec<AvfxScheduler>,
    pub timelines: Vec<AvfxTimeline>,
    pub binders: Vec<AvfxBinder>,
    pub emitters: Vec<AvfxEmitter>,
    pub particles: Vec<AvfxParticle>,
    pub models: Vec<AvfxModel>,
    pub textures: Vec<String>,
    pub sound_paths: Vec<String>,
    pub unsupported_notes: Vec<String>,
}

fn parse_curve_1d(payload: &[u8]) -> AvfxCurve1D {
    let mut curve = AvfxCurve1D::default();
    for b in iter_avfx_blocks(payload) {
        match b.tag.as_str() {
            "BvPr" => curve.pre_behavior = read_i32(b.payload).unwrap_or(0),
            "BvPo" => curve.post_behavior = read_i32(b.payload).unwrap_or(0),
            "Keys" => {
                for chunk in b.payload.chunks_exact(16) {
                    let time = u16::from_le_bytes([chunk[0], chunk[1]]);
                    let key_type = u16::from_le_bytes([chunk[2], chunk[3]]);
                    let val = f32::from_le_bytes([chunk[12], chunk[13], chunk[14], chunk[15]]);
                    if val.is_finite() {
                        curve.keys.push(CurveKey1D {
                            time: (time & 0x3fff) as f32,
                            key_type: key_type & 3,
                            weights: [4, 8].map(|offset| {
                                // Truncate then retain the low byte, as at RVA 396488.
                                let w = read_f32(&chunk[offset..]).unwrap_or(0.0);
                                (w * 15.0) as i32 as i8
                            }),
                            value: val,
                        });
                    }
                }
            }
            _ => {}
        }
    }
    curve
}

fn parse_curve_rgb(payload: &[u8]) -> AvfxCurveRgb {
    let mut curve = AvfxCurveRgb::default();
    for b in iter_avfx_blocks(payload) {
        match b.tag.as_str() {
            "BvPr" => curve.pre_behavior = read_i32(b.payload).unwrap_or(0),
            "BvPo" => curve.post_behavior = read_i32(b.payload).unwrap_or(0),
            "Keys" => {
                for chunk in b.payload.chunks_exact(16) {
                    let time = u16::from_le_bytes([chunk[0], chunk[1]]) as f32;
                    let key_type = u16::from_le_bytes([chunk[2], chunk[3]]);
                    let r = f32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
                    let g = f32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]);
                    let bv = f32::from_le_bytes([chunk[12], chunk[13], chunk[14], chunk[15]]);
                    if r.is_finite() && g.is_finite() && bv.is_finite() {
                        curve.keys.push(CurveKeyRgb {
                            time,
                            key_type,
                            rgb: [r, g, bv],
                        });
                    }
                }
            }
            _ => {}
        }
    }
    curve
}

fn parse_curve_3axis(payload: &[u8]) -> AvfxCurve3Axis {
    let mut out = AvfxCurve3Axis::default();
    for b in iter_avfx_blocks(payload) {
        match b.tag.as_str() {
            "ACT" => out.axis_connect = read_i32(b.payload).unwrap_or(0),
            "ACTR" => out.axis_connect_random = read_i32(b.payload).unwrap_or(0),
            "X" => out.x = parse_curve_1d(b.payload),
            "Y" => out.y = parse_curve_1d(b.payload),
            "Z" => out.z = parse_curve_1d(b.payload),
            "XR" => out.x_rand = parse_curve_1d(b.payload),
            "YR" => out.y_rand = parse_curve_1d(b.payload),
            "ZR" => out.z_rand = parse_curve_1d(b.payload),
            _ => {}
        }
    }
    out
}

fn parse_curve_2axis(payload: &[u8]) -> AvfxCurve2Axis {
    let mut out = AvfxCurve2Axis::default();
    for b in iter_avfx_blocks(payload) {
        match b.tag.as_str() {
            "ACT" => out.axis_connect = read_i32(b.payload).unwrap_or(0),
            "ACTR" => out.axis_connect_random = read_i32(b.payload).unwrap_or(0),
            "X" => out.x = parse_curve_1d(b.payload),
            "Y" => out.y = parse_curve_1d(b.payload),
            "XR" => out.x_rand = parse_curve_1d(b.payload),
            "YR" => out.y_rand = parse_curve_1d(b.payload),
            _ => {}
        }
    }
    out
}

fn parse_curve_color(payload: &[u8]) -> AvfxCurveColor {
    let mut out = AvfxCurveColor::default();
    for b in iter_avfx_blocks(payload) {
        match b.tag.as_str() {
            "RGB" => out.rgb = parse_curve_rgb(b.payload),
            "A" => out.alpha = parse_curve_1d(b.payload),
            "SclR" => out.scale_r = parse_curve_1d(b.payload),
            "SclG" => out.scale_g = parse_curve_1d(b.payload),
            "SclB" => out.scale_b = parse_curve_1d(b.payload),
            "SclA" => out.scale_a = parse_curve_1d(b.payload),
            "Bri" => out.brightness = parse_curve_1d(b.payload),
            _ => {}
        }
    }
    out
}

fn parse_life_and_infinite(payload: &[u8], default: f32) -> (f32, bool) {
    if payload.len() == 4 {
        return match read_i32(payload) {
            Some(i) if i < 0 => (default, true),
            Some(i) => (i as f32, false),
            None => (default, false),
        };
    }
    for b in iter_avfx_blocks(payload) {
        if b.tag == "Val" {
            if let Some(v) = read_f32(b.payload) {
                if v < 0.0 && v > -1000.0 {
                    return (default, true);
                }
                if v > 0.0 && v < 100_000.0 {
                    return (v, false);
                }
            }
            if let Some(i) = read_i32(b.payload) {
                if i < 0 {
                    return (default, true);
                }
                if i > 0 && i < 100_000 {
                    return (i as f32, false);
                }
            }
        }
    }
    (default, false)
}

fn parse_life(payload: &[u8], default: f32) -> f32 {
    parse_life_and_infinite(payload, default).0
}

/// Parse cumulative AVFX list items inside a single `Item` / `ItPr` / `ItEm` payload.
/// Each item starts when `start_tag` reoccurs in the child TLV stream.
fn split_grouped_children<'a>(
    payload: &'a [u8],
    start_tag: &str,
) -> Vec<Vec<RawAvfxBlock<'a>>> {
    let children = iter_avfx_blocks(payload);
    let mut groups: Vec<Vec<RawAvfxBlock<'a>>> = Vec::new();
    for ch in children {
        if ch.tag == start_tag || groups.is_empty() {
            groups.push(Vec::new());
        }
        if let Some(last) = groups.last_mut() {
            last.push(ch);
        }
    }
    groups
}

fn parse_scheduler_item_list(payload: &[u8]) -> Vec<AvfxSchedulerItem> {
    let mut out = Vec::new();
    for grp in split_grouped_children(payload, "bEna") {
        let mut item = AvfxSchedulerItem {
            enabled: true,
            start_time: 0,
            timeline_idx: -1,
        };
        for f in grp {
            match f.tag.as_str() {
                "bEna" => item.enabled = read_bool(f.payload),
                "StTm" => item.start_time = read_i32(f.payload).unwrap_or(0),
                "TlNo" => item.timeline_idx = read_i32(f.payload).unwrap_or(-1),
                _ => {}
            }
        }
        out.push(item);
    }
    out
}

fn parse_scheduler(payload: &[u8]) -> AvfxScheduler {
    let mut sched = AvfxScheduler::default();
    // Cumulative `Item` and `Trgr` blocks: `Trgr` appends after `Item` (`ItCn` entries).
    let mut item_count: Option<usize> = None;
    let mut trgr_count: Option<usize> = None;
    let mut last_item_payload: Option<&[u8]> = None;
    let mut last_trgr_payload: Option<&[u8]> = None;
    for b in iter_avfx_blocks(payload) {
        match b.tag.as_str() {
            "ItCn" => item_count = read_i32(b.payload).map(|n| n.max(0) as usize),
            "TrCn" => trgr_count = read_i32(b.payload).map(|n| n.max(0) as usize),
            "Item" => last_item_payload = Some(b.payload),
            "Trgr" => last_trgr_payload = Some(b.payload),
            _ => {}
        }
    }
    if let Some(p) = last_item_payload {
        let mut items = parse_scheduler_item_list(p);
        if let Some(n) = item_count {
            items.truncate(n);
        }
        sched.items = items;
    }
    if let Some(p) = last_trgr_payload {
        let list = parse_scheduler_item_list(p);
        let skip = item_count.unwrap_or(sched.items.len());
        let mut triggers: Vec<AvfxSchedulerItem> = if skip < list.len() {
            list.into_iter().skip(skip).collect()
        } else {
            Vec::new()
        };
        if let Some(n) = trgr_count {
            triggers.truncate(n);
        }
        sched.triggers = triggers;
    }
    sched
}

fn parse_timeline_clip(payload: &[u8]) -> AvfxTimelineClip {
    if payload.len() < 4 {
        return AvfxTimelineClip::Other([0; 4]);
    }
    let raw = [payload[0], payload[1], payload[2], payload[3]];
    let tag = decode_avfx_tag(raw);
    let arg0 = if payload.len() >= 8 {
        read_i32(&payload[4..8]).unwrap_or(0)
    } else {
        0
    };
    match tag.trim() {
        "ULLP" => AvfxTimelineClip::UnlockLoop,
        "KILL" => AvfxTimelineClip::Kill {
            fade_frames: arg0.max(0) as f32,
        },
        "END" => AvfxTimelineClip::End,
        "TRG" => AvfxTimelineClip::Trigger {
            trigger_idx: arg0.max(0) as usize,
        },
        _ => AvfxTimelineClip::Other(raw),
    }
}

fn parse_timeline(payload: &[u8]) -> AvfxTimeline {
    let mut tl = AvfxTimeline {
        binder_idx: -1,
        items: Vec::new(),
        clips: Vec::new(),
    };
    let mut last_item_payload: Option<&[u8]> = None;
    for b in iter_avfx_blocks(payload) {
        match b.tag.as_str() {
            "BnNo" => tl.binder_idx = read_i32(b.payload).unwrap_or(-1),
            "Item" => last_item_payload = Some(b.payload),
            "Clip" => tl.clips.push(parse_timeline_clip(b.payload)),
            _ => {}
        }
    }
    if let Some(p) = last_item_payload {
        for grp in split_grouped_children(p, "bEna") {
            let mut item = AvfxTimelineItem {
                enabled: true,
                start_time: 0,
                end_time: 60,
                binder_idx: -1,
                emitter_idx: -1,
                clip_idx: -1,
            };
            for f in grp {
                match f.tag.as_str() {
                    "bEna" => item.enabled = read_bool(f.payload),
                    "StTm" => item.start_time = read_i32(f.payload).unwrap_or(0),
                    "EdTm" => item.end_time = read_i32(f.payload).unwrap_or(60),
                    "BdNo" => item.binder_idx = read_i32(f.payload).unwrap_or(-1),
                    "EmNo" => item.emitter_idx = read_i32(f.payload).unwrap_or(-1),
                    "ClNo" => item.clip_idx = read_i32(f.payload).unwrap_or(-1),
                    _ => {}
                }
            }
            tl.items.push(item);
        }
    }
    tl
}

fn parse_binder_endpoint(payload: &[u8]) -> AvfxBinderEndpoint {
    let mut endpoint = AvfxBinderEndpoint::default();
    let mut ring = [0.0; 3];
    let mut use_ring = false;
    for field in iter_avfx_blocks(payload) {
        match field.tag.as_str() {
            "BPT" => endpoint.bind_type = read_i32(field.payload).unwrap_or(0),
            "BPTP" => endpoint.point_type = read_i32(field.payload).unwrap_or(0),
            "BPID" => endpoint.point_id = read_i32(field.payload).unwrap_or(-1),
            "Pos" => endpoint.pos_offset = parse_curve_3axis(field.payload),
            "bRng" => use_ring = read_bool(field.payload),
            "RnPX" => ring[0] = read_f32(field.payload).unwrap_or(0.0),
            "RnPY" => ring[1] = read_f32(field.payload).unwrap_or(0.0),
            "RnPZ" => ring[2] = read_f32(field.payload).unwrap_or(0.0),
            "RnRd" => endpoint.ring_radius = read_f32(field.payload).unwrap_or(0.0),
            _ => {}
        }
    }
    endpoint.ring_center = use_ring.then_some(ring);
    endpoint
}

fn parse_binder(payload: &[u8]) -> AvfxBinder {
    let mut bind = AvfxBinder::default();
    for b in iter_avfx_blocks(payload) {
        match b.tag.as_str() {
            "BnVr" => bind.variety = BinderVariety::from_bnvr(read_i32(b.payload).unwrap_or(0)),
            "RoTp" => bind.rot_type = read_i32(b.payload).unwrap_or(0),
            "Life" => bind.life = parse_life(b.payload, 60.0),
            "bTSc" => bind.inherit_transform_scale = read_bool(b.payload),
            "bFTO" => bind.follow_target_orientation = read_bool(b.payload),
            "PrpS" => {
                for f in iter_avfx_blocks(b.payload) {
                    match f.tag.as_str() {
                        "BPT" => bind.source_bind_type = read_i32(f.payload).unwrap_or(0),
                        "BPTP" => bind.source_bind_point_type = read_i32(f.payload).unwrap_or(3),
                        "BPID" => bind.source_bind_point_id = read_i32(f.payload).unwrap_or(-1),
                        "Pos" => {
                            let c = parse_curve_3axis(f.payload);
                            bind.source_pos_offset = c.evaluate(0.0, [0.0; 3]);
                        }
                        _ => {}
                    }
                }
            }
            "Prp1" => bind.spline_controls[0] = Some(parse_binder_endpoint(b.payload)),
            "Prp2" => bind.spline_controls[1] = Some(parse_binder_endpoint(b.payload)),
            "PrpG" => bind.goal = Some(parse_binder_endpoint(b.payload)),
            "Data" => {
                for f in iter_avfx_blocks(b.payload) {
                    if f.tag == "COF" {
                        bind.carry_over_factor = parse_curve_1d(f.payload);
                    }
                }
            }
            _ => {}
        }
    }
    bind
}

fn parse_emitter_spawn_list(payload: &[u8]) -> Vec<AvfxEmitterSpawnItem> {
    let mut out = Vec::new();
    for grp in split_grouped_children(payload, "bEnb") {
        let mut item = AvfxEmitterSpawnItem {
            enabled: true,
            target_idx: -1,
            local_direction: 0,
            create_time: 1,
            create_count: 1,
            parent_influence_coord: 1, // VFXEditor default: InitialPosition_WithOptions when PICd absent
            parent_influence_color: 0,
            influence_scale: false,
            influence_rot: false,
            influence_pos: true,
            override_life: false,
            override_life_val: 60,
            start_frame: 0,
            generate_delay: 0,
            generate_delay_by_one: false,
            by_injection_angle: [0.0; 3],
        };
        for f in grp {
            match f.tag.as_str() {
                "bEnb" => item.enabled = read_bool(f.payload),
                "TgtB" => item.target_idx = read_i32(f.payload).unwrap_or(-1),
                "LoDr" => item.local_direction = read_i32(f.payload).unwrap_or(0),
                "CrTm" => item.create_time = read_i32(f.payload).unwrap_or(1),
                "CrCn" => item.create_count = read_i32(f.payload).unwrap_or(1),
                "PICd" => item.parent_influence_coord = read_i32(f.payload).unwrap_or(2),
                "PICo" => item.parent_influence_color = read_i32(f.payload).unwrap_or(0),
                "ICbS" => item.influence_scale = read_bool(f.payload),
                "ICbR" => item.influence_rot = read_bool(f.payload),
                "ICbP" => item.influence_pos = read_bool(f.payload),
                "bOvr" => item.override_life = read_bool(f.payload),
                "OvrV" => item.override_life_val = read_i32(f.payload).unwrap_or(60),
                "StFr" => item.start_frame = read_i32(f.payload).unwrap_or(0),
                "GenD" => item.generate_delay = read_i32(f.payload).unwrap_or(0),
                "bGD" => item.generate_delay_by_one = read_bool(f.payload),
                "BIAX" => item.by_injection_angle[0] = read_f32(f.payload).unwrap_or(0.0),
                "BIAY" => item.by_injection_angle[1] = read_f32(f.payload).unwrap_or(0.0),
                "BIAZ" => item.by_injection_angle[2] = read_f32(f.payload).unwrap_or(0.0),
                _ => {}
            }
        }
        // Apply official FFXIV `PICd` (`ParentInfluenceCoordOptions`) semantics:
        // 0=InitialPosition, 1=AlwaysPosition_WithOptions, 2=AllAlways, 3=AllInitial,
        // 4=AllAlways_NoParentDelay (e.g. Meikyo Emit[2] Pos.y=-0.5, Ikishoten Emit[4] Scl=0.25),
        // 5=AllInitial_NoParentDelay (e.g. Tenka Goken Emit[1]->Emit[2..4] Pos.z=2.6..7.8),
        // 6=None, 7=WithOptions_NoPosition.
        match item.parent_influence_coord {
            0 => {
                item.influence_pos = true;
                item.influence_rot = false;
                item.influence_scale = false;
            }
            1 => {
                item.influence_pos = true;
            }
            2 | 3 | 4 | 5 => {
                item.influence_pos = true;
                item.influence_rot = true;
                item.influence_scale = true;
            }
            6 => {
                item.influence_pos = false;
                item.influence_rot = false;
                item.influence_scale = false;
            }
            7 => {
                item.influence_pos = false;
            }
            _ => {}
        }
        out.push(item);
    }
    out
}

fn parse_emitter(payload: &[u8]) -> AvfxEmitter {
    let mut emit = AvfxEmitter::default();
    let mut last_itpr: Option<&[u8]> = None;
    let mut last_item: Option<&[u8]> = None;
    let mut pr_count: Option<usize> = None;
    let mut em_count: Option<usize> = None;
    for b in iter_avfx_blocks(payload) {
        match b.tag.as_str() {
            "EVT" => emit.variety = read_i32(b.payload).unwrap_or(0),
            "RBDT" => emit.rot_dir_base = read_i32(b.payload).unwrap_or(2),
            "ROT" => emit.rot_order = read_i32(b.payload).unwrap_or(0),
            "CCOT" => emit.coord_compute_order = read_i32(b.payload).unwrap_or(0),
            "PrCn" => pr_count = read_i32(b.payload).map(|v| v.max(0) as usize),
            "EmCn" => em_count = read_i32(b.payload).map(|v| v.max(0) as usize),
            "Life" => {
                let (life, inf) = parse_life_and_infinite(b.payload, 60.0);
                emit.life = life;
                emit.infinite_life = inf;
            }
            "LpSt" => emit.loop_start = read_i32(b.payload).unwrap_or(0),
            "LpEd" => emit.loop_end = read_i32(b.payload).unwrap_or(0),
            "ClCn" => emit.loop_count = read_i32(b.payload).unwrap_or(0),
            "CrC" => emit.create_count = parse_curve_1d(b.payload),
            "CrI" => emit.create_interval = parse_curve_1d(b.payload),
            "Pos" => emit.pos = parse_curve_3axis(b.payload),
            "Rot" => emit.rot = parse_curve_3axis(b.payload),
            "Scl" => emit.scl = parse_curve_3axis(b.payload),
            "Col" => emit.color = parse_curve_color(b.payload),
            "ItPr" => last_itpr = Some(b.payload),
            "ItEm" => last_item = Some(b.payload),
            "Data" => {
                for d in iter_avfx_blocks(b.payload) {
                    match d.tag.as_str() {
                        "MdNo" => emit.model_idx = read_i32(d.payload).unwrap_or(-1),
                        "Rad" | "Rads" => emit.radius = parse_curve_1d(d.payload),
                        "Len" => emit.len = parse_curve_1d(d.payload),
                        "DivX" => emit.div_x = read_i32(d.payload).unwrap_or(1).max(1) as u32,
                        "DivY" => emit.div_y = read_i32(d.payload).unwrap_or(0).max(0) as u32,
                        "IjS" => emit.injection_speed = parse_curve_1d(d.payload),
                        "IjSR" => emit.injection_speed_rand = parse_curve_1d(d.payload),
                        "GeMT" => emit.generate_method = read_i32(d.payload).unwrap_or(0),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(p) = last_itpr {
        let mut list = parse_emitter_spawn_list(p);
        if let Some(n) = pr_count {
            list.truncate(n);
        }
        emit.particles = list;
    }
    // In FFXIV AVFX, `ItPr` and `ItEm` share a single cumulative item stream:
    // `ItEm` repeats the first `PrCn` particle items followed by `EmCn` child emitter items!
    if let Some(p) = last_item {
        let list = parse_emitter_spawn_list(p);
        let skip = pr_count.unwrap_or(emit.particles.len());
        let mut children: Vec<AvfxEmitterSpawnItem> = if skip < list.len() {
            list.into_iter().skip(skip).collect()
        } else {
            Vec::new()
        };
        if let Some(n) = em_count {
            children.truncate(n);
        }
        emit.child_emitters = children;
    }
    emit
}

fn parse_uv_set(payload: &[u8]) -> AvfxUvSet {
    let mut uv = AvfxUvSet::default();
    for b in iter_avfx_blocks(payload) {
        match b.tag.as_str() {
            "CUvT" => uv.uv_channel = read_i32(b.payload).unwrap_or(0).clamp(0, 3) as u8,
            "Scl" => uv.scale = parse_curve_2axis(b.payload),
            "Scr" => uv.scroll = parse_curve_2axis(b.payload),
            "Rot" => uv.rot = parse_curve_1d(b.payload),
            _ => {}
        }
    }
    uv
}

fn parse_simple_particle(payload: &[u8]) -> AvfxSimpleParticle {
    let mut s = AvfxSimpleParticle::default();
    for b in iter_avfx_blocks(payload) {
        match b.tag.as_str() {
            "CCnt" => s.create_count = read_i32(b.payload).unwrap_or(s.create_count),
            "CrAX" => s.create_area[0] = read_f32(b.payload).unwrap_or(s.create_area[0]),
            "CrAY" => s.create_area[1] = read_f32(b.payload).unwrap_or(s.create_area[1]),
            "CrAZ" => s.create_area[2] = read_f32(b.payload).unwrap_or(s.create_area[2]),
            "CAX" => s.drag[0] = read_f32(b.payload).unwrap_or(s.drag[0]),
            "CAY" => s.drag[1] = read_f32(b.payload).unwrap_or(s.drag[1]),
            "CAZ" => s.drag[2] = read_f32(b.payload).unwrap_or(s.drag[2]),
            "CGX" => s.gravity[0] = read_f32(b.payload).unwrap_or(s.gravity[0]),
            "CGY" => s.gravity[1] = read_f32(b.payload).unwrap_or(s.gravity[1]),
            "CGZ" => s.gravity[2] = read_f32(b.payload).unwrap_or(s.gravity[2]),
            "SBX" => s.scale_begin[0] = read_f32(b.payload).unwrap_or(s.scale_begin[0]),
            "SBY" => s.scale_begin[1] = read_f32(b.payload).unwrap_or(s.scale_begin[1]),
            "SEX" => s.scale_end[0] = read_f32(b.payload).unwrap_or(s.scale_end[0]),
            "SEY" => s.scale_end[1] = read_f32(b.payload).unwrap_or(s.scale_end[1]),
            "SC" => s.scale_curve = read_f32(b.payload).unwrap_or(s.scale_curve),
            "SRX0" => s.scale_rand_x[0] = read_f32(b.payload).unwrap_or(s.scale_rand_x[0]),
            "SRX1" => s.scale_rand_x[1] = read_f32(b.payload).unwrap_or(s.scale_rand_x[1]),
            "SRY0" => s.scale_rand_y[0] = read_f32(b.payload).unwrap_or(s.scale_rand_y[0]),
            "SRY1" => s.scale_rand_y[1] = read_f32(b.payload).unwrap_or(s.scale_rand_y[1]),
            "bSRL" => s.scale_rand_link = read_bool(b.payload),
            "PvtX" => s.pivot[0] = read_f32(b.payload).unwrap_or(s.pivot[0]),
            "PvtY" => s.pivot[1] = read_f32(b.payload).unwrap_or(s.pivot[1]),
            "BlkN" => s.block_num = read_i32(b.payload).unwrap_or(1).max(1) as u32,
            "RBX" => s.rot_base[0] = read_f32(b.payload).unwrap_or(s.rot_base[0]),
            "RBY" => s.rot_base[1] = read_f32(b.payload).unwrap_or(s.rot_base[1]),
            "RBZ" => s.rot_base[2] = read_f32(b.payload).unwrap_or(s.rot_base[2]),
            "RVX" => s.rot_vel[0] = read_f32(b.payload).unwrap_or(s.rot_vel[0]),
            "RVY" => s.rot_vel[1] = read_f32(b.payload).unwrap_or(s.rot_vel[1]),
            "RVZ" => s.rot_vel[2] = read_f32(b.payload).unwrap_or(s.rot_vel[2]),
            "VMin" => s.vel_min = read_f32(b.payload).unwrap_or(s.vel_min),
            "VMax" => s.vel_max = read_f32(b.payload).unwrap_or(s.vel_max),
            "LLin" => s.line_len_min = read_f32(b.payload).unwrap_or(s.line_len_min).abs(),
            "LLax" => s.line_len_max = read_f32(b.payload).unwrap_or(s.line_len_max).abs(),
            "UvCU" => s.uv_cell_u = read_i32(b.payload).unwrap_or(1).max(1) as u32,
            "UvCV" => s.uv_cell_v = read_i32(b.payload).unwrap_or(1).max(1) as u32,
            "UvIv" => s.uv_interval = read_i32(b.payload).unwrap_or(1).max(1) as u32,
            "UvNR" => s.uv_num_random = read_i32(b.payload).unwrap_or(1).max(1) as u32,
            "IJMN" => s.inject_model_idx = read_i32(b.payload).unwrap_or(-1),
            "CrI" => s.create_interval = read_i32(b.payload).unwrap_or(1).max(1),
            "CrIC" => s.create_interval_count = read_i32(b.payload).unwrap_or(4).max(1),
            "CrIL" => s.create_interval_life = read_i32(b.payload).unwrap_or(24).max(1),
            "Cols" if b.payload.len() >= 16 => {
                for i in 0..4 {
                    s.colors[i] = [
                        b.payload[i * 4] as f32 / 255.0,
                        b.payload[i * 4 + 1] as f32 / 255.0,
                        b.payload[i * 4 + 2] as f32 / 255.0,
                        b.payload[i * 4 + 3] as f32 / 255.0,
                    ];
                }
            }
            "Frms" if b.payload.len() >= 8 => {
                for i in 0..4 {
                    s.frames[i] = u16::from_le_bytes([b.payload[i * 2], b.payload[i * 2 + 1]]) as f32;
                }
            }
            _ => {}
        }
    }
    s
}

fn parse_particle(payload: &[u8]) -> AvfxParticle {
    let mut pt = AvfxParticle::default();
    let mut last_uvst_payloads: Vec<&[u8]> = Vec::new();
    let mut disc = AvfxDiscData::default();
    let mut has_disc = false;
    let mut has_pcnv = false;
    let mut poly = AvfxPolylineData::default();
    let mut decal = AvfxDecalData::default();
    let mut decal_ring = AvfxDecalRingData::default();
    for b in iter_avfx_blocks(payload) {
        match b.tag.as_str() {
            "PrVT" => pt.variety = ParticleVariety::from_prvt(read_i32(b.payload).unwrap_or(1)),
            "RBDT" => pt.rot_dir_base = read_i32(b.payload).unwrap_or(2),
            "RoOT" => pt.rot_order = read_i32(b.payload).unwrap_or(0),
            "CCOT" => pt.coord_compute_order = read_i32(b.payload).unwrap_or(0),
            "RMT" => pt.blend_mode = AvfxBlendMode::from_rmt(read_i32(b.payload).unwrap_or(0)),
            "CulT" => pt.cull_type = read_i32(b.payload).unwrap_or(0),
            "DwPr" => pt.draw_priority = read_i32(b.payload).unwrap_or(0),
            "LpSt" => pt.loop_start = read_i32(b.payload).unwrap_or(0),
            "LpEd" => pt.loop_end = read_i32(b.payload).unwrap_or(0),
            "DpOf" => pt.depth_offset = read_f32(b.payload).unwrap_or(0.0),
            "DsSp" => pt.soft_particle = read_i32(b.payload).unwrap_or(0) != 0,
            "DsDw" => pt.depth_write = read_i32(b.payload).unwrap_or(0) != 0,
            "Life" => {
                let (life, inf) = parse_life_and_infinite(b.payload, 20.0);
                pt.life = life;
                pt.infinite_life = inf;
            }
            "Gra" => pt.gravity = parse_curve_1d(b.payload),
            "ARs" => pt.air_resistance = parse_curve_1d(b.payload),
            "Pos" => pt.pos = parse_curve_3axis(b.payload),
            "Rot" => pt.rot = parse_curve_3axis(b.payload),
            "Scl" => pt.scl = parse_curve_3axis(b.payload),
            "Col" => pt.color = parse_curve_color(b.payload),
            "Smpl" => pt.simple = Some(parse_simple_particle(b.payload)),
            "UvSt" => last_uvst_payloads.push(b.payload),
            "Data" => {
                for d in iter_avfx_blocks(b.payload) {
                    match d.tag.as_str() {
                        "MdNo" => {
                            pt.model_indices.extend_from_slice(d.payload);
                        }
                        "MNO" => {
                            if let Some(idx) = read_i32(d.payload) {
                                if idx >= 0 && idx < 256 {
                                    pt.model_indices.push(idx as u8);
                                }
                            }
                        }
                        "AuTT" => pt.aura_targets = read_i32(d.payload).unwrap_or(0) as u32,
                        "FrsT" => pt.fresnel_type = read_i32(d.payload).unwrap_or(0),
                        "FrC" => pt.fresnel_curve = parse_curve_1d(d.payload),
                        "FrRt" => pt.fresnel_rot = parse_curve_3axis(d.payload),
                        "Moph" => pt.model_morph = parse_curve_1d(d.payload),
                        "WUvT" => {
                            pt.windmill = Some(AvfxWindmillData {
                                uv_type: read_i32(d.payload).unwrap_or(0),
                            });
                        }
                        // Disc (`PrVT=12`)
                        "PrtC" => {
                            disc.part_count = read_i32(d.payload).unwrap_or(1).clamp(1, 64) as u32;
                            has_disc = true;
                        }
                        "PCnU" => {
                            disc.part_count_u = read_i32(d.payload).unwrap_or(2).clamp(1, 16) as u32;
                            has_disc = true;
                        }
                        "PCnV" => {
                            disc.part_count_v = read_i32(d.payload).unwrap_or(24).clamp(8, 64) as u32;
                            has_pcnv = true;
                            has_disc = true;
                        }
                        "Ang" => {
                            disc.angle = parse_curve_1d(d.payload);
                            has_disc = true;
                        }
                        "WB" => disc.width_begin = parse_curve_1d(d.payload),
                        "WE" => disc.width_end = parse_curve_1d(d.payload),
                        "RB" => disc.radius_begin = parse_curve_1d(d.payload),
                        "RE" => disc.radius_end = parse_curve_1d(d.payload),
                        "CEI" => disc.color_edge_inner = parse_curve_color(d.payload),
                        "CEO" => disc.color_edge_outer = parse_curve_color(d.payload),
                        // Polyline (`PrVT=6`) & Line (`PrVT=3`)
                        "PnC" => {
                            poly.point_count = read_i32(d.payload).unwrap_or(24).clamp(4, 64) as u32;
                        }
                        "PnCC" => {
                            poly.point_count_center = read_i32(d.payload).unwrap_or(12).clamp(1, 64) as u32;
                        }
                        "bSpl" => poly.use_spline = read_bool(d.payload),
                        "bLcl" => poly.is_local = read_bool(d.payload),
                        "bNtB" => poly.not_billboard = read_bool(d.payload),
                        "BdWp" => poly.bind_weapon = read_bool(d.payload),
                        "bEdg" => poly.use_edge = read_bool(d.payload),
                        "Wd" => poly.width = parse_curve_1d(d.payload),
                        "WdB" => poly.width_begin = parse_curve_1d(d.payload),
                        "WdC" => poly.width_center = parse_curve_1d(d.payload),
                        "WdE" => poly.width_end = parse_curve_1d(d.payload),
                        "ColB" => {
                            let c = parse_curve_color(d.payload);
                            poly.color_begin = c.clone();
                            pt.fresnel_col_begin = c;
                        }
                        "ColC" => poly.color_center = parse_curve_color(d.payload),
                        "ColE" => {
                            let c = parse_curve_color(d.payload);
                            poly.color_end = c.clone();
                            pt.fresnel_col_end = c;
                        }
                        "CoEB" => poly.color_edge_begin = parse_curve_color(d.payload),
                        "CoEC" => poly.color_edge_center = parse_curve_color(d.payload),
                        "CoEE" => poly.color_edge_end = parse_curve_color(d.payload),
                        "Len" => {
                            let c = parse_curve_1d(d.payload);
                            poly.length = c.clone();
                            pt.line_length = Some(c);
                        }
                        // Decal (`PrVT=10`) & DecalRing (`PrVT=11`)
                        "SS" => {
                            let ss = read_f32(d.payload).unwrap_or(1.0);
                            decal.scaling_scale = ss;
                            decal_ring.scaling_scale = ss;
                        }
                        "DDTT" => decal.decal_type = read_i32(d.payload).unwrap_or(0),
                        "WID" => decal_ring.width = parse_curve_1d(d.payload),
                        "RF" => decal_ring.ring_fan = read_f32(d.payload).unwrap_or(1.0),
                        _ => {}
                    }
                }
            }
            "TC1" => {
                for t in iter_avfx_blocks(b.payload) {
                    match t.tag.as_str() {
                        "bEna" => pt.tc1.enabled = read_bool(t.payload),
                        "bC2A" => pt.tc1.color_to_alpha = read_bool(t.payload),
                        "bUSC" => pt.tc1.use_screen_copy = read_bool(t.payload),
                        "UvSN" => pt.tc1.uv_set_idx = read_i32(t.payload).unwrap_or(0).max(0) as usize,
                        "TBUT" => pt.tc1.border_u = read_i32(t.payload).unwrap_or(1),
                        "TBVT" => pt.tc1.border_v = read_i32(t.payload).unwrap_or(1),
                        "TCCT" => pt.tc1.color_calc = TexColorCalc::from_raw(read_i32(t.payload).unwrap_or(1)),
                        "TCAT" => pt.tc1.alpha_calc = TexAlphaCalc::from_raw(read_i32(t.payload).unwrap_or(1)),
                        "TLst" => pt.tc1.tex_indices = t.payload.to_vec(),
                        "TxN" => pt.tc1.tex_n = parse_curve_1d(t.payload),
                        "TxNo" => {
                            if let Some(idx) = read_i32(t.payload) {
                                if idx >= 0 && idx < 256 {
                                    pt.tc1.tex_indices = vec![idx as u8];
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            "TC2" => {
                for t in iter_avfx_blocks(b.payload) {
                    match t.tag.as_str() {
                        "bEna" => pt.tc2.enabled = read_bool(t.payload),
                        "bC2A" => pt.tc2.color_to_alpha = read_bool(t.payload),
                        "bUSC" => pt.tc2.use_screen_copy = read_bool(t.payload),
                        "UvSN" => pt.tc2.uv_set_idx = read_i32(t.payload).unwrap_or(0).max(0) as usize,
                        "TBUT" => pt.tc2.border_u = read_i32(t.payload).unwrap_or(1),
                        "TBVT" => pt.tc2.border_v = read_i32(t.payload).unwrap_or(1),
                        "TCCT" => pt.tc2.color_calc = TexColorCalc::from_raw(read_i32(t.payload).unwrap_or(0)),
                        "TCAT" => pt.tc2.alpha_calc = TexAlphaCalc::from_raw(read_i32(t.payload).unwrap_or(0)),
                        "TxNo" => pt.tc2.tex_idx = read_i32(t.payload).unwrap_or(-1),
                        _ => {}
                    }
                }
            }
            "TC3" => {
                for t in iter_avfx_blocks(b.payload) {
                    match t.tag.as_str() {
                        "bEna" => pt.tc3.enabled = read_bool(t.payload),
                        "bC2A" => pt.tc3.color_to_alpha = read_bool(t.payload),
                        "bUSC" => pt.tc3.use_screen_copy = read_bool(t.payload),
                        "UvSN" => pt.tc3.uv_set_idx = read_i32(t.payload).unwrap_or(0).max(0) as usize,
                        "TBUT" => pt.tc3.border_u = read_i32(t.payload).unwrap_or(1),
                        "TBVT" => pt.tc3.border_v = read_i32(t.payload).unwrap_or(1),
                        "TCCT" => pt.tc3.color_calc = TexColorCalc::from_raw(read_i32(t.payload).unwrap_or(0)),
                        "TCAT" => pt.tc3.alpha_calc = TexAlphaCalc::from_raw(read_i32(t.payload).unwrap_or(0)),
                        "TxNo" => pt.tc3.tex_idx = read_i32(t.payload).unwrap_or(-1),
                        _ => {}
                    }
                }
            }
            "TC4" => {
                for t in iter_avfx_blocks(b.payload) {
                    match t.tag.as_str() {
                        "bEna" => pt.tc4.enabled = read_bool(t.payload),
                        "bC2A" => pt.tc4.color_to_alpha = read_bool(t.payload),
                        "bUSC" => pt.tc4.use_screen_copy = read_bool(t.payload),
                        "UvSN" => pt.tc4.uv_set_idx = read_i32(t.payload).unwrap_or(0).max(0) as usize,
                        "TBUT" => pt.tc4.border_u = read_i32(t.payload).unwrap_or(1),
                        "TBVT" => pt.tc4.border_v = read_i32(t.payload).unwrap_or(1),
                        "TCCT" => pt.tc4.color_calc = TexColorCalc::from_raw(read_i32(t.payload).unwrap_or(0)),
                        "TCAT" => pt.tc4.alpha_calc = TexAlphaCalc::from_raw(read_i32(t.payload).unwrap_or(0)),
                        "TxNo" => pt.tc4.tex_idx = read_i32(t.payload).unwrap_or(-1),
                        _ => {}
                    }
                }
            }
            "TD" => {
                for t in iter_avfx_blocks(b.payload) {
                    match t.tag.as_str() {
                        "bEna" => pt.td.enabled = read_bool(t.payload),
                        "bT1" => pt.td.affect_tc1 = read_bool(t.payload),
                        "bT2" => pt.td.affect_tc2 = read_bool(t.payload),
                        "bT3" => pt.td.affect_tc3 = read_bool(t.payload),
                        "bT4" => pt.td.affect_tc4 = read_bool(t.payload),
                        "UvSN" => pt.td.uv_set_idx = read_i32(t.payload).unwrap_or(0).max(0) as usize,
                        "TBUT" => pt.td.border_u = read_i32(t.payload).unwrap_or(0),
                        "TBVT" => pt.td.border_v = read_i32(t.payload).unwrap_or(0),
                        "TxNo" => pt.td.tex_idx = read_i32(t.payload).unwrap_or(-1),
                        "DPow" => pt.td.power = parse_curve_1d(t.payload),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    // Each `UvSt` block is a distinct UV set (up to 4 UV sets per particle).
    for p in last_uvst_payloads {
        pt.uv_sets.push(parse_uv_set(p));
    }
    if has_disc || pt.variety == ParticleVariety::Disc {
        if !has_pcnv && disc.part_count > 1 {
            disc.part_count_v = disc.part_count.clamp(12, 64);
        }
        pt.disc = Some(disc);
    }
    if pt.variety == ParticleVariety::Polyline {
        pt.polyline = Some(poly);
    }
    if pt.variety == ParticleVariety::Decal {
        pt.decal = Some(decal);
    }
    if pt.variety == ParticleVariety::DecalRing {
        pt.decal_ring = Some(decal_ring);
    }
    if pt.variety == ParticleVariety::Windmill && pt.windmill.is_none() {
        pt.windmill = Some(AvfxWindmillData::default());
    }
    pt
}

fn parse_model(payload: &[u8]) -> AvfxModel {
    let mut model = AvfxModel::default();
    for b in iter_avfx_blocks(payload) {
        match b.tag.as_str() {
            "VDrw" => {
                for v in b.payload.chunks_exact(36) {
                    let px = f16_to_f32(u16::from_le_bytes([v[0], v[1]]));
                    let py = f16_to_f32(u16::from_le_bytes([v[2], v[3]]));
                    let pz = f16_to_f32(u16::from_le_bytes([v[4], v[5]]));
                    let nx = (v[8] as f32 - 128.0) / 127.0;
                    let ny = (v[9] as f32 - 128.0) / 127.0;
                    let nz = (v[10] as f32 - 128.0) / 127.0;
                    let nlen = (nx * nx + ny * ny + nz * nz).sqrt();
                    let normal = if nlen > 1e-3 && nlen.is_finite() {
                        [nx / nlen, ny / nlen, nz / nlen]
                    } else {
                        [0.0, 1.0, 0.0]
                    };
                    let col = [
                        v[16] as f32 / 255.0,
                        v[17] as f32 / 255.0,
                        v[18] as f32 / 255.0,
                        v[19] as f32 / 255.0,
                    ];
                    // Authoritative VFXEditor `AvfxVertexes.cs` 36-byte VDrw layout:
                    // Pos(f16x4: 0..8), Normal(u8x4: 8..12), Tangent(u8x4: 12..16), Color(u8x4: 16..20),
                    // Uv1(f16x2: 20..24), Uv2(f16x2: 24..28), Uv3(f16x2: 28..32), Uv4(f16x2: 32..36).
                    let u1 = f16_to_f32(u16::from_le_bytes([v[20], v[21]]));
                    let v1 = f16_to_f32(u16::from_le_bytes([v[22], v[23]]));
                    let u2 = f16_to_f32(u16::from_le_bytes([v[24], v[25]]));
                    let v2 = f16_to_f32(u16::from_le_bytes([v[26], v[27]]));
                    let u3 = f16_to_f32(u16::from_le_bytes([v[28], v[29]]));
                    let v3 = f16_to_f32(u16::from_le_bytes([v[30], v[31]]));
                    let u4 = f16_to_f32(u16::from_le_bytes([v[32], v[33]]));
                    let v4 = f16_to_f32(u16::from_le_bytes([v[34], v[35]]));
                    model.vertices.push(AvfxModelVertex {
                        pos: [
                            if px.is_finite() { px } else { 0.0 },
                            if py.is_finite() { py } else { 0.0 },
                            if pz.is_finite() { pz } else { 0.0 },
                        ],
                        normal,
                        color: col,
                        uv1: [
                            if u1.is_finite() { u1 } else { 0.0 },
                            if v1.is_finite() { v1 } else { 0.0 },
                        ],
                        uv2: [
                            if u2.is_finite() { u2 } else { 0.0 },
                            if v2.is_finite() { v2 } else { 0.0 },
                        ],
                        uv3: [
                            if u3.is_finite() { u3 } else { 0.0 },
                            if v3.is_finite() { v3 } else { 0.0 },
                        ],
                        uv4: [
                            if u4.is_finite() { u4 } else { 0.0 },
                            if v4.is_finite() { v4 } else { 0.0 },
                        ],
                    });
                }
            }
            "VIdx" => {
                for idx_bytes in b.payload.chunks_exact(2) {
                    model
                        .indices
                        .push(u16::from_le_bytes([idx_bytes[0], idx_bytes[1]]));
                }
            }
            "VEmt" => {
                // Official FFXIV `VEmt` (`AvfxEmitVertex`): 28-byte stride
                // `pos: [f32; 3]`, `normal: [f32; 3]`, `color: [u8; 4]`.
                for chunk in b.payload.chunks_exact(28) {
                    let px = f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                    let py = f32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
                    let pz = f32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]);
                    let nx = f32::from_le_bytes([chunk[12], chunk[13], chunk[14], chunk[15]]);
                    let ny = f32::from_le_bytes([chunk[16], chunk[17], chunk[18], chunk[19]]);
                    let nz = f32::from_le_bytes([chunk[20], chunk[21], chunk[22], chunk[23]]);
                    if px.is_finite()
                        && py.is_finite()
                        && pz.is_finite()
                        && nx.is_finite()
                        && ny.is_finite()
                        && nz.is_finite()
                    {
                        model.emit_points.push([px, py, pz]);
                        model.emit_normals.push([nx, ny, nz]);
                    }
                }
            }
            _ => {}
        }
    }
    model
}

/// Parse a binary FFXIV `.avfx` (`XFVA`) file into a generic `AvfxDocument`.
pub fn parse_avfx(data: &[u8]) -> Result<AvfxDocument, String> {
    let top = iter_avfx_blocks(data);
    let root = top
        .iter()
        .find(|b| b.tag == "AVFX")
        .ok_or_else(|| "missing root AVFX (XFVA) block".to_string())?;

    let mut doc = AvfxDocument::default();
    let mut unsupported: BTreeSet<String> = BTreeSet::new();

    for ch in iter_avfx_blocks(root.payload) {
        match ch.tag.as_str() {
            "Ver" => doc.version = read_i32(ch.payload).unwrap_or(0) as u32,
            "RvSx" => doc.revision_scale[0] = read_f32(ch.payload),
            "RvSy" => doc.revision_scale[1] = read_f32(ch.payload),
            "RvSz" => doc.revision_scale[2] = read_f32(ch.payload),
            "Schd" => doc.schedulers.push(parse_scheduler(ch.payload)),
            "TmLn" => doc.timelines.push(parse_timeline(ch.payload)),
            "Bind" => {
                let b = parse_binder(ch.payload);
                if let BinderVariety::Unsupported(v) = b.variety {
                    unsupported.insert(format!("Binder(BnVr={v})"));
                }
                doc.binders.push(b);
            }
            "Emit" => doc.emitters.push(parse_emitter(ch.payload)),
            "Ptcl" => {
                let p = parse_particle(ch.payload);
                match p.variety {
                    ParticleVariety::Unsupported(v) => {
                        unsupported.insert(format!("Particle(PrVT={v})"));
                    }
                    ParticleVariety::ModelSkin => {
                        unsupported.insert(format!(
                            "ModelSkin(PrVT=14, AuTT={:#x}): skinned material pass unavailable",
                            p.aura_targets
                        ));
                    }
                    _ => {}
                }
                doc.particles.push(p);
            }
            "Modl" => doc.models.push(parse_model(ch.payload)),
            "Tex" => {
                let s = String::from_utf8_lossy(ch.payload)
                    .trim_end_matches('\0')
                    .to_string();
                if !s.is_empty() {
                    doc.textures.push(s);
                }
            }
            _ => {
                // Other unknown or global header sub-blocks safely skipped.
            }
        }
    }
    // Data-driven embedded `.scd` path discovery across all AVFX sub-blocks (e.g. CastVFX `mgc_2kt001c1t.avfx`).
    let mut cur_tok: Vec<u8> = Vec::new();
    for &b in data {
        if (0x20..0x7f).contains(&b) {
            cur_tok.push(b);
        } else {
            if b == 0 && cur_tok.len() >= 10 && cur_tok.len() <= 256 {
                if let Ok(s) = std::str::from_utf8(&cur_tok) {
                    if s.starts_with("sound/")
                        && s.to_ascii_lowercase().ends_with(".scd")
                        && !doc.sound_paths.iter().any(|p| p == s)
                    {
                        doc.sound_paths.push(s.to_string());
                    }
                }
            }
            cur_tok.clear();
        }
    }
    doc.unsupported_notes = unsupported.into_iter().collect();
    Ok(doc)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decode_avfx_tag_reverses_and_strips_nuls() {
        assert_eq!(decode_avfx_tag(*b"XFVA"), "AVFX");
        assert_eq!(decode_avfx_tag(*b"xeT\0"), "Tex");
        assert_eq!(decode_avfx_tag(*b"reV\0"), "Ver");
        assert_eq!(decode_avfx_tag(*b"lctP"), "Ptcl");
        assert_eq!(decode_avfx_tag(*b"\0\0\0\0"), "");
    }

    #[test]
    fn f16_to_f32_decodes_known_values() {
        assert_eq!(f16_to_f32(0x0000), 0.0);
        assert!((f16_to_f32(0x3c00) - 1.0).abs() < 1e-6);
        assert!((f16_to_f32(0xbc00) - (-1.0)).abs() < 1e-6);
        assert!((f16_to_f32(0x3800) - 0.5).abs() < 1e-6);
    }

    #[test]
    fn parse_avfx_skips_unknown_and_truncated_blocks_without_panic() {
        // Minimal valid AVFX root containing an unknown block `FOO` and a truncated trailing block.
        let mut inner = Vec::new();
        inner.extend_from_slice(b"OOF\0");
        inner.extend_from_slice(&4u32.to_le_bytes());
        inner.extend_from_slice(&42u32.to_le_bytes());
        // Truncated block claiming 9999 bytes
        inner.extend_from_slice(b"DAB\0");
        inner.extend_from_slice(&9999u32.to_le_bytes());

        let mut root = Vec::new();
        root.extend_from_slice(b"XFVA");
        root.extend_from_slice(&(inner.len() as u32).to_le_bytes());
        root.extend_from_slice(&inner);

        let doc = parse_avfx(&root).expect("should parse and skip unknown/truncated safely");
        assert!(doc.particles.is_empty());
        assert!(parse_avfx(&[1, 2, 3]).is_err());
    }

    #[test]
    fn curve_1d_evaluates_linear_step_and_clamps_bounds() {
        let c = AvfxCurve1D {
            keys: vec![
                CurveKey1D { time: 2.0, key_type: 1, weights: [0; 2], value: 0.0 },
                CurveKey1D { time: 10.0, key_type: 1, weights: [0; 2], value: 1.0 },
            ],
            ..AvfxCurve1D::default()
        };
        assert_eq!(c.evaluate(0.0, 9.0), 0.0);
        assert!((c.evaluate(6.0, 9.0) - 0.5).abs() < 1e-5);
        assert_eq!(c.evaluate(20.0, 9.0), 1.0);
    }

    #[test]
    fn parse_particle_windmill_prvt2_parses_wuvt_and_clears_cmws_shoot1c_unsupported() {
        assert_eq!(ParticleVariety::from_prvt(2), ParticleVariety::Windmill);

        let root = std::path::Path::new(crate::ffxiv_assets::DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let mut store = crate::avfx::loader::AvfxAssetStore::open(root).unwrap();
        let doc = store
            .ensure_avfx("vfx/common/eff/cmws_shoot1c.avfx")
            .expect("should parse cmws_shoot1c.avfx");
        assert!(
            doc.unsupported_notes.is_empty(),
            "cmws_shoot1c.avfx must have zero unsupported notes after PrVT=2 Windmill support: {:?}",
            doc.unsupported_notes
        );
        let wm_count = doc
            .particles
            .iter()
            .filter(|p| p.variety == ParticleVariety::Windmill && p.windmill.is_some())
            .count();
        assert!(wm_count >= 1, "cmws_shoot1c.avfx must contain a parsed Windmill particle");
    }

    #[test]
    fn parse_emitter_rbdt_and_vemt_normals_match_ffxiv_assets() {
        let root = std::path::Path::new(crate::ffxiv_assets::DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let mut store = crate::avfx::loader::AvfxAssetStore::open(root).unwrap();

        // Gekko: Emit[2] (moon + halo + rings) must parse RBDT=6 (CameraBillboard)
        let gekko = store
            .ensure_avfx("vfx/ws/2kt_ws_s05/eff/2kt_ws05c0t.avfx")
            .expect("parse gekko avfx");
        assert_eq!(gekko.emitters[0].rot_dir_base, 2);
        assert_eq!(gekko.emitters[1].rot_dir_base, 2);
        assert_eq!(gekko.emitters[2].rot_dir_base, 6);

        // Meikyo: all emitters must remain 3D oriented (RBDT=2) so ground marks stay horizontal
        let meikyo = store
            .ensure_avfx("vfx/action/ab_2kt010/eff/ab_2kt010c0t.avfx")
            .expect("parse meikyo avfx");
        assert!(meikyo.emitters.iter().all(|e| e.rot_dir_base == 2));

        // Yukikaze c1t: Modl[0] VEmt must parse 7 28-byte emit vertices with unit -Z normals,
        // and Emit[1].particles[0] must parse LoDr=1.
        let yuki = store
            .ensure_avfx("vfx/ws/2kt_ws_s04/eff/2kt_ws04c1t.avfx")
            .expect("parse yukikaze c1t avfx");
        assert_eq!(yuki.models[0].emit_points.len(), 7);
        assert_eq!(yuki.models[0].emit_normals.len(), 7);
        for n in &yuki.models[0].emit_normals {
            let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
            assert!((len - 1.0).abs() < 0.05, "VEmt normal not unit length: {n:?}");
            assert!(n[2] < -0.5, "VEmt normal should point along -Z: {n:?}");
        }
        assert_eq!(yuki.emitters[1].particles[0].local_direction, 1);
    }

    #[test]
    fn parse_polyline_decal_decal_ring_disc_pcnv_and_uv_act_from_real_sam_assets() {
        let root = std::path::Path::new(crate::ffxiv_assets::DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let mut store = crate::avfx::loader::AvfxAssetStore::open(root).unwrap();

        // 1. Polyline (`PrVT=6`) in Ikishoten (`ab_2kt018c0t`) & Guren (`ab_2kt020c0g`)
        let iki = store
            .ensure_avfx("vfx/action/ab_2kt018/eff/ab_2kt018c0t.avfx")
            .expect("parse ikishoten");
        let iki_poly = iki.particles[12]
            .polyline
            .as_ref()
            .expect("Ikishoten Ptcl[12] must parse AvfxPolylineData");
        assert_eq!(iki_poly.point_count, 32);
        assert!(iki_poly.use_spline);
        assert!(iki_poly.is_local);
        assert!((iki_poly.width.evaluate(0.0, 0.0) - 0.10).abs() < 0.01);
        assert!((iki_poly.length.evaluate(0.0, 0.0) - 9.0).abs() < 0.01);

        let guren = store
            .ensure_avfx("vfx/action/ab_2kt020/eff/ab_2kt020c0g.avfx")
            .expect("parse guren");
        let guren_poly = guren.particles[5]
            .polyline
            .as_ref()
            .expect("Guren Ptcl[5] must parse AvfxPolylineData");
        assert_eq!(guren_poly.point_count, 42);
        assert!(!guren_poly.is_local);
        assert!((guren_poly.width_end.evaluate(0.0, 1.0) - 0.25).abs() < 0.01);
        assert!((guren_poly.length.evaluate(0.0, 0.0) - 12.0).abs() < 0.01);

        // 2. Decal (`PrVT=10`) & DecalRing (`PrVT=11`) in Kaeshi Setsugekka (`mgc_2kt006c1t`) & Senei (`ab_2kt017c0t`)
        let kaeshi = store
            .ensure_avfx("vfx/action/mgc_2kt_001/eff/mgc_2kt006c1t.avfx")
            .expect("parse kaeshi");
        assert_eq!(kaeshi.particles[0].variety, ParticleVariety::Decal);
        assert!(kaeshi.particles[0].decal.is_some());
        assert_eq!(kaeshi.particles[1].variety, ParticleVariety::DecalRing);
        let ring = kaeshi.particles[1]
            .decal_ring
            .as_ref()
            .expect("Kaeshi Ptcl[1] must parse AvfxDecalRingData");
        assert!((ring.width.evaluate(0.0, 0.0) - 0.50).abs() < 0.02);
        assert!((ring.width.evaluate(80.0, 0.0) - 0.20).abs() < 0.02);
        assert!((ring.ring_fan - 1.0).abs() < 0.01);

        let senei = store
            .ensure_avfx("vfx/action/ab_2kt017/eff/ab_2kt017c0t.avfx")
            .expect("parse senei");
        assert_eq!(senei.particles[1].variety, ParticleVariety::Decal);
        assert!((senei.particles[1].depth_offset - 0.15).abs() < 0.01);
        assert_eq!(senei.particles[1].tc1.border_u, 2);
        assert_eq!(senei.particles[1].uv_sets[0].scale.axis_connect, 1);
        assert_eq!(
            senei.particles[1].uv_sets[0].scale.evaluate(0.0, [1.0, 1.0]),
            [2.0, 2.0]
        );
        assert!((senei.particles[1].color.scale_b.evaluate(0.0, 1.0) - 1.2).abs() < 0.01);

        // 3. Gekko Disc `PCnV=64`
        let gekko = store
            .ensure_avfx("vfx/ws/2kt_ws_s05/eff/2kt_ws05c0t.avfx")
            .expect("parse gekko");
        let disc = gekko.particles[6]
            .disc
            .as_ref()
            .expect("Gekko Ptcl[6] must parse AvfxDiscData");
        assert_eq!(disc.part_count_v, 64);

        // 4. Enpi (`2kt_ws10c1t`) `ItPr[0]` twin-blade burst (`CrTm=1, CrCn=2, BIAZ=+30 deg`)
        let enpi = store
            .ensure_avfx("vfx/ws/2kt_ws_s10/eff/2kt_ws10c1t.avfx")
            .expect("parse enpi c1t");
        let enpi_item = &enpi.emitters[0].particles[0];
        assert_eq!(enpi_item.create_time, 1);
        assert_eq!(enpi_item.create_count, 2);
        assert!(
            (enpi_item.by_injection_angle[2] - 30.0f32.to_radians()).abs() < 0.01,
            "Enpi ItPr[0] BIAZ must be +30 deg, got {:?}",
            enpi_item.by_injection_angle
        );
    }

    #[test]
    fn parse_dawntrail_rmt_8_to_12_soft_particle_gravity_morph_and_pico() {
        assert_eq!(AvfxBlendMode::from_rmt(0), AvfxBlendMode::AlphaBlend);
        assert_eq!(AvfxBlendMode::from_rmt(8), AvfxBlendMode::AlphaBlend);
        assert_eq!(AvfxBlendMode::from_rmt(9), AvfxBlendMode::Multiply);
        assert_eq!(AvfxBlendMode::from_rmt(10), AvfxBlendMode::Additive);
        assert_eq!(AvfxBlendMode::from_rmt(11), AvfxBlendMode::Additive);
        assert_eq!(AvfxBlendMode::from_rmt(12), AvfxBlendMode::Screen);

        let root = std::path::Path::new(crate::ffxiv_assets::DEFAULT_FFXIV_ROOT);
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let mut store = crate::avfx::loader::AvfxAssetStore::open(root).unwrap();

        // Tendo Setsugekka (`36966` -> `mgc_2kt011c0x`): DsSp, DsDw=1 LightModel shards, Gra, PICo
        let tendo = store
            .ensure_avfx("vfx/action/mgc_2kt_011/eff/mgc_2kt011c0x.avfx")
            .expect("parse mgc_2kt011c0x");
        assert!(
            tendo.particles.iter().any(|p| p.soft_particle),
            "mgc_2kt011c0x must parse DsSp soft particles"
        );
        let shard_pt = &tendo.particles[22];
        assert!(shard_pt.depth_write, "Ptcl[22] ice shard must parse DsDw=1");
        assert!(
            !shard_pt.gravity.keys.is_empty(),
            "Ptcl[22] ice shard must parse Gra gravity curve"
        );
        assert!(
            tendo.emitters.iter().any(|e| {
                e.particles.iter().any(|it| it.parent_influence_color != 0)
                    || e.child_emitters.iter().any(|it| it.parent_influence_color != 0)
            }),
            "mgc_2kt011c0x must parse PICo parent color influence"
        );
        // Emit[4].Col.SclA has [(0, Linear, 1.0), (14, Step, 0.0)]: holds 1.0 before shatter, snaps to 0.0 at f=14!
        assert!((tendo.emitters[4].color.evaluate(7.0)[3] - 1.0).abs() < 1e-4);
        assert!(tendo.emitters[4].color.evaluate(14.0)[3].abs() < 1e-4);

        // Tendo Kaeshi Setsugekka (`36968` -> `mgc_2kt013c0x`): RMT 9/10/11/12 + Data.Moph + Gra
        let kaeshi = store
            .ensure_avfx("vfx/action/mgc_2kt_013/eff/mgc_2kt013c0x.avfx")
            .expect("parse mgc_2kt013c0x");
        assert!(
            kaeshi.particles.iter().any(|p| p.blend_mode == AvfxBlendMode::Additive),
            "mgc_2kt013c0x RMT=10/11 must map to Additive"
        );
        assert!(
            kaeshi.particles.iter().any(|p| p.blend_mode == AvfxBlendMode::Screen),
            "mgc_2kt013c0x RMT=12 must map to Screen"
        );
        assert!(
            kaeshi.particles.iter().any(|p| !p.model_morph.keys.is_empty()),
            "mgc_2kt013c0x must parse Data.Moph model morph curve"
        );
        // Tendo Setsugekka CAST (`vfx/common/eff/mgc_2kt011c0x.avfx`) 3 spectral katanas use CCOT=4 (Translate_Scale_Rot)!
        let cast_tendo = store
            .ensure_avfx("vfx/common/eff/mgc_2kt011c0x.avfx")
            .expect("parse cast mgc_2kt011c0x");
        assert_eq!(cast_tendo.emitters[8].coord_compute_order, 4);
        assert_eq!(cast_tendo.emitters[9].coord_compute_order, 4);
        assert_eq!(cast_tendo.emitters[10].coord_compute_order, 4);
    }
}
