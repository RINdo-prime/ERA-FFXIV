//! FFXIV `.tex` level-0 surface decoder supporting BGRA8, DXT1/3/5, BC4, BC5 (`0x6230`), and BC7.

use bcndecode::{BcnDecoderFormat, BcnEncoding};
use crate::bc7::decode_bc7_surface;

/// Decoded RGBA8 image (`width * height * 4` bytes).
#[derive(Debug, Clone)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub format_code: u32,
    pub data: Vec<u8>,
}

impl RgbaImage {
    #[inline]
    pub fn get_pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let cx = x.min(self.width.saturating_sub(1));
        let cy = y.min(self.height.saturating_sub(1));
        let idx = ((cy * self.width + cx) * 4) as usize;
        [
            self.data[idx],
            self.data[idx + 1],
            self.data[idx + 2],
            self.data[idx + 3],
        ]
    }

    /// Nearest-neighbor sample at wrapped UV `(u, v)`.
    pub fn sample_nearest(&self, u: f32, v: f32) -> [u8; 4] {
        let uu = u.rem_euclid(1.0);
        let vv = v.rem_euclid(1.0);
        let x = ((uu * self.width as f32) as u32).min(self.width.saturating_sub(1));
        let y = ((vv * self.height as f32) as u32).min(self.height.saturating_sub(1));
        self.get_pixel(x, y)
    }

    /// Wrapped bilinear sample returning `[f32; 4]` in `[0.0, 1.0]`.
    pub fn sample_bilinear_norm(&self, u: f32, v: f32) -> [f32; 4] {
        let w = self.width.max(1) as f32;
        let h = self.height.max(1) as f32;
        let fx = (u.rem_euclid(1.0) * w - 0.5).rem_euclid(w);
        let fy = (v.rem_euclid(1.0) * h - 0.5).rem_euclid(h);
        let x0 = fx.floor() as u32 % self.width;
        let y0 = fy.floor() as u32 % self.height;
        let x1 = (x0 + 1) % self.width;
        let y1 = (y0 + 1) % self.height;
        let tx = fx.fract();
        let ty = fy.fract();

        let p00 = self.get_pixel(x0, y0);
        let p10 = self.get_pixel(x1, y0);
        let p01 = self.get_pixel(x0, y1);
        let p11 = self.get_pixel(x1, y1);

        let mut out = [0.0f32; 4];
        for c in 0..4 {
            let a = (p00[c] as f32) * (1.0 - tx) + (p10[c] as f32) * tx;
            let b = (p01[c] as f32) * (1.0 - tx) + (p11[c] as f32) * tx;
            out[c] = (a * (1.0 - ty) + b * ty) / 255.0;
        }
        out
    }
}

pub fn decode_tex_rgba8(raw: &[u8]) -> Result<RgbaImage, String> {
    if raw.len() < 80 {
        return Err(format!("tex file too short ({} < 80)", raw.len()));
    }
    let format_code = u32::from_le_bytes(raw[4..8].try_into().unwrap());
    let width = u16::from_le_bytes(raw[8..10].try_into().unwrap()) as usize;
    let height = u16::from_le_bytes(raw[10..12].try_into().unwrap()) as usize;
    let surface0_offset = u32::from_le_bytes(raw[28..32].try_into().unwrap()) as usize;

    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        return Err(format!("invalid tex dimensions {width}x{height}"));
    }
    let data_offset = if surface0_offset >= 80 && surface0_offset < raw.len() {
        surface0_offset
    } else {
        80
    };
    let payload = &raw[data_offset..];
    let pixel_count = width * height;

    let rgba = match format_code {
        0x1130 => {
            if payload.len() < pixel_count {
                return Err("truncated L8 tex".to_string());
            }
            let mut out = Vec::with_capacity(pixel_count * 4);
            for &l in &payload[..pixel_count] {
                out.extend_from_slice(&[l, l, l, 255]);
            }
            out
        }
        0x1131 => {
            if payload.len() < pixel_count {
                return Err("truncated A8 tex".to_string());
            }
            let mut out = Vec::with_capacity(pixel_count * 4);
            for &a in &payload[..pixel_count] {
                out.extend_from_slice(&[255, 255, 255, a]);
            }
            out
        }
        0x1450 | 0x1451 => {
            let need = pixel_count * 4;
            if payload.len() < need {
                return Err("truncated BGRA8 tex".to_string());
            }
            let mut out = Vec::with_capacity(need);
            for px in payload[..need].chunks_exact(4) {
                let a = if format_code == 0x1451 { 255 } else { px[3] };
                out.extend_from_slice(&[px[2], px[1], px[0], a]);
            }
            out
        }
        0x1440 => {
            let need = pixel_count * 2;
            if payload.len() < need {
                return Err("truncated BGRA4 tex".to_string());
            }
            let mut out = Vec::with_capacity(pixel_count * 4);
            for px in payload[..need].chunks_exact(2) {
                let v = u16::from_le_bytes([px[0], px[1]]);
                let b = ((v & 0x0F) * 17) as u8;
                let g = (((v >> 4) & 0x0F) * 17) as u8;
                let r = (((v >> 8) & 0x0F) * 17) as u8;
                let a = (((v >> 12) & 0x0F) * 17) as u8;
                out.extend_from_slice(&[r, g, b, a]);
            }
            out
        }
        0x1441 => {
            let need = pixel_count * 2;
            if payload.len() < need {
                return Err("truncated BGR5A1 tex".to_string());
            }
            let mut out = Vec::with_capacity(pixel_count * 4);
            for px in payload[..need].chunks_exact(2) {
                let v = u16::from_le_bytes([px[0], px[1]]);
                let b = (((v & 0x1F) * 255 + 15) / 31) as u8;
                let g = ((((v >> 5) & 0x1F) * 255 + 15) / 31) as u8;
                let r = ((((v >> 10) & 0x1F) * 255 + 15) / 31) as u8;
                let a = if (v >> 15) != 0 { 255 } else { 0 };
                out.extend_from_slice(&[r, g, b, a]);
            }
            out
        }
        0x3420 | 0x3421 | 0x3430 | 0x3431 | 0x6120 | 0x6230 => {
            let (enc, block_bytes) = match format_code {
                0x3420 | 0x3421 => (BcnEncoding::Bc1, 8usize),
                0x3430 => (BcnEncoding::Bc2, 16usize),
                0x3431 => (BcnEncoding::Bc3, 16usize),
                0x6120 => (BcnEncoding::Bc4, 8usize),
                0x6230 => (BcnEncoding::Bc5, 16usize),
                _ => unreachable!(),
            };
            let bw = width.div_ceil(4);
            let bh = height.div_ceil(4);
            let need = bw * bh * block_bytes;
            if payload.len() < need {
                return Err(format!("truncated BCn tex 0x{format_code:04X}: {} < {need}", payload.len()));
            }
            let mut out = bcndecode::decode(
                &payload[..need],
                width,
                height,
                enc,
                BcnDecoderFormat::RGBA,
            )
            .map_err(|e| format!("BCn decode error (0x{format_code:04X}): {e:?}"))?;
            if format_code == 0x6120 || format_code == 0x6230 {
                for px in out.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
            out
        }
        0x6432 | 0x6433 => decode_bc7_surface(payload, width, height)?,
        other => return Err(format!("unsupported FFXIV .tex format 0x{other:04X}")),
    };

    Ok(RgbaImage {
        width: width as u32,
        height: height as u32,
        format_code,
        data: rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_bc5_id_tex_header_and_channels() {
        let mut raw = vec![0u8; 80 + 16];
        raw[4..8].copy_from_slice(&0x6230u32.to_le_bytes()); // BC5_UNORM
        raw[8..10].copy_from_slice(&4u16.to_le_bytes());
        raw[10..12].copy_from_slice(&4u16.to_le_bytes());
        raw[28..32].copy_from_slice(&80u32.to_le_bytes());
        raw[80] = 120;
        raw[81] = 120;
        raw[88] = 255;
        raw[89] = 255;

        let img = decode_tex_rgba8(&raw).expect("BC5 should decode");
        assert_eq!((img.width, img.height, img.format_code), (4, 4, 0x6230));
        assert_eq!(&img.data[0..4], &[120, 255, 0, 255]);
    }
}
