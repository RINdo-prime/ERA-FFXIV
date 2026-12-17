//! Read-only FFXIV `.fdt` (`fcsv0100` / `fthd`) bitmap font parser and crisp morphological
//! outline generator for authentic CN FFXIV `FlyText` numerals (`Jupiter_90.fdt` & `Jupiter_46.fdt`).
//!
//! Verified directly against local CN FFXIV SqPack:
//! - `common/font/Jupiter_90.fdt` (`256 B`, 11 glyphs: `'!'`, `'0'..'9'`, `pts=90.0`, `lh=104`,
//!   `asc=80`, `common/font/font3.tex` channel `1` = `G`).
//! - `common/font/Jupiter_46.fdt` (`31184 B`, 207 glyphs incl. `'+'`, `'-'`, `pts=46.0`, `lh=70`,
//!   `asc=52`, `common/font/font2.tex` channel `0` = `R`).
//! - All `font*.tex` sheets are `1024x1024` `0x1440` (`BGRA4`) storing 4 independent font planes
//!   in `(R, G, B, A)` indexed by `channel = tex_idx & 0x3` and `file_idx = (tex_idx >> 2) + 1`.

use std::collections::HashMap;

/// Parsed FFXIV `.fdt` font table (`fcsv0100` -> `fthd` header + glyph entries).
#[derive(Debug, Clone)]
pub struct FdtFont {
    pub tex_width: u16,
    pub tex_height: u16,
    pub size_pt: f32,
    pub line_height: u32,
    pub ascent: u32,
    pub glyphs: HashMap<char, FdtGlyph>,
}

/// Single glyph entry from an FFXIV `.fdt` `fthd` table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FdtGlyph {
    pub ch: char,
    /// 1-based font texture file index (`common/font/font{file_index}.tex`).
    pub file_index: u8,
    /// RGBA channel index (`0=R, 1=G, 2=B, 3=A`) in decoded `decode_ffxiv_tex_rgba8` output.
    pub channel: u8,
    pub x: u16,
    pub y: u16,
    pub width: u8,
    pub height: u8,
    pub x_offset: i8,
    pub y_offset: i8,
}

impl FdtGlyph {
    /// Tabular horizontal advance (`width + x_offset`, clamped >= 1) per FFXIV `.fdt` convention.
    #[inline]
    pub fn tabular_advance(self) -> f32 {
        (self.width as i32 + self.x_offset as i32).max(1) as f32
    }
}

#[inline]
fn read_u16_le(b: &[u8], off: usize) -> Result<u16, String> {
    let slice = b
        .get(off..off + 2)
        .ok_or_else(|| format!("fdt truncated reading u16 at {off}"))?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

#[inline]
fn read_u32_le(b: &[u8], off: usize) -> Result<u32, String> {
    let slice = b
        .get(off..off + 4)
        .ok_or_else(|| format!("fdt truncated reading u32 at {off}"))?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[inline]
fn read_f32_le(b: &[u8], off: usize) -> Result<f32, String> {
    let slice = b
        .get(off..off + 4)
        .ok_or_else(|| format!("fdt truncated reading f32 at {off}"))?;
    Ok(f32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Parse an FFXIV `.fdt` (`fcsv0100`) binary buffer safely without panicking on corrupt input.
pub fn parse_fdt(raw: &[u8]) -> Result<FdtFont, String> {
    if raw.len() < 64 {
        return Err(format!("fdt too short ({} bytes < 64)", raw.len()));
    }
    if &raw[0..4] != b"fcsv" {
        return Err("invalid fdt magic (expected 'fcsv')".to_string());
    }
    let fthd_off = read_u32_le(raw, 8)? as usize;
    if fthd_off + 32 > raw.len() || &raw[fthd_off..fthd_off + 4] != b"fthd" {
        return Err(format!("invalid fthd section at offset {fthd_off}"));
    }

    let glyph_count = read_u32_le(raw, fthd_off + 4)? as usize;
    let tex_width = read_u16_le(raw, fthd_off + 16)?;
    let tex_height = read_u16_le(raw, fthd_off + 18)?;
    let size_pt = read_f32_le(raw, fthd_off + 20)?;
    let line_height = read_u32_le(raw, fthd_off + 24)?;
    let ascent = read_u32_le(raw, fthd_off + 28)?;

    if line_height == 0 || line_height > 512 {
        return Err(format!("invalid fdt line_height {line_height}"));
    }

    let mut glyphs = HashMap::with_capacity(glyph_count.min(4096));
    let mut cur = fthd_off + 32;
    for _ in 0..glyph_count {
        if cur + 16 > raw.len() {
            break;
        }
        let code = read_u32_le(raw, cur)?;
        let tex_idx = read_u16_le(raw, cur + 6)?;
        let x = read_u16_le(raw, cur + 8)?;
        let y = read_u16_le(raw, cur + 10)?;
        let width = raw[cur + 12];
        let height = raw[cur + 13];
        let x_offset = raw[cur + 14] as i8;
        let y_offset = raw[cur + 15] as i8;
        cur += 16;

        if width == 0 || height == 0 {
            continue;
        }
        if let Some(ch) = char::from_u32(code) {
            let file_index = ((tex_idx >> 2) + 1) as u8;
            let channel = (tex_idx & 0x3) as u8;
            glyphs.insert(
                ch,
                FdtGlyph {
                    ch,
                    file_index,
                    channel,
                    x,
                    y,
                    width,
                    height,
                    x_offset,
                    y_offset,
                },
            );
        }
    }

    Ok(FdtFont {
        tex_width,
        tex_height,
        size_pt,
        line_height,
        ascent,
        glyphs,
    })
}

/// Extract a single glyph's 8-bit alpha mask from a decoded `font*.tex` RGBA8 sheet.
pub fn extract_glyph_alpha(
    sheet_rgba: &[u8],
    sheet_w: u32,
    sheet_h: u32,
    glyph: FdtGlyph,
) -> Result<(u32, u32, Vec<u8>), String> {
    let gx = glyph.x as u32;
    let gy = glyph.y as u32;
    let gw = glyph.width as u32;
    let gh = glyph.height as u32;
    let ch = (glyph.channel as usize).min(3);
    if gw == 0 || gh == 0 || gx + gw > sheet_w || gy + gh > sheet_h {
        return Err(format!(
            "glyph '{}' rect ({gx},{gy},{gw},{gh}) out of bounds for {sheet_w}x{sheet_h}",
            glyph.ch
        ));
    }
    let mut mask = vec![0u8; (gw * gh) as usize];
    for row in 0..gh {
        for col in 0..gw {
            let src_idx = (((gy + row) * sheet_w + (gx + col)) * 4) as usize + ch;
            mask[(row * gw + col) as usize] = sheet_rgba[src_idx];
        }
    }
    Ok((gw, gh, mask))
}

/// Bilinearly resample a single-channel 8-bit glyph alpha mask to `(dst_w, dst_h)`.
/// Used to align `Jupiter_46` `'+'`/`'-'` cleanly to `Jupiter_90` (`lh=104`) metrics.
pub fn resize_alpha_bilinear(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Vec<u8> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return Vec::new();
    }
    let mut dst = vec![0u8; (dst_w * dst_h) as usize];
    let scale_x = src_w as f32 / dst_w as f32;
    let scale_y = src_h as f32 / dst_h as f32;

    for dy in 0..dst_h {
        let sy = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, (src_h - 1) as f32);
        let y0 = sy.floor() as u32;
        let y1 = (y0 + 1).min(src_h - 1);
        let fy = sy - y0 as f32;
        for dx in 0..dst_w {
            let sx = ((dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, (src_w - 1) as f32);
            let x0 = sx.floor() as u32;
            let x1 = (x0 + 1).min(src_w - 1);
            let fx = sx - x0 as f32;

            let v00 = src[(y0 * src_w + x0) as usize] as f32;
            let v10 = src[(y0 * src_w + x1) as usize] as f32;
            let v01 = src[(y1 * src_w + x0) as usize] as f32;
            let v11 = src[(y1 * src_w + x1) as usize] as f32;
            let top = v00 + (v10 - v00) * fx;
            let bot = v01 + (v11 - v01) * fx;
            let v = (top + (bot - top) * fy).round().clamp(0.0, 255.0) as u8;
            dst[(dy * dst_w + dx) as usize] = v;
        }
    }
    dst
}

/// Build paired `(fill_rgba, glow_rgba)` padded textures from a single-channel 8-bit glyph mask,
/// matching FFXIV `AtkTextNode` bright core + luminous soft outer glow (`UIColor[535]/UIColor[536]`,
/// `UIColor[533]/UIColor[534]`, `UIColor[551]`, `UIColor[525]/UIColor[526]`).
///
/// - Adds `pad` pixels around all 4 sides so the soft glow halo never clips at UV boundaries.
/// - `fill_rgba`: pure crisp white `(255, 255, 255, a)` preserving every thin `Jupiter_90` serif.
/// - `glow_rgba`: smooth Euclidean soft outer glow (`1.5px` crisp inner edge smoothly decaying
///   through `glow_radius_px` via Gaussian falloff), recreating the authentic warm luminous halo
///   around CN FFXIV `FlyText` digits without bloating thin strokes into thick black blobs.
pub fn build_glyph_fill_and_outline_rgba(
    alpha: &[u8],
    w: u32,
    h: u32,
    glow_radius_px: f32,
) -> (u32, u32, u32, Vec<u8>, Vec<u8>) {
    let rad = glow_radius_px.clamp(1.5, 10.0);
    let pad = rad.ceil() as u32 + 1;
    let out_w = w + pad * 2;
    let out_h = h + pad * 2;
    let mut fill_rgba = vec![0u8; (out_w * out_h * 4) as usize];
    let mut glow_rgba = vec![0u8; (out_w * out_h * 4) as usize];

    // Precompute circular soft-glow kernel: strong inner rim (d <= 1.6px) + smooth Gaussian outer halo
    let r_ceil = rad.ceil() as i32;
    let inner_rim = (rad * 0.28).clamp(1.0, 2.0);
    let sigma = ((rad - inner_rim) * 0.48).max(0.9);
    let inv_2sigma2 = 0.5 / (sigma * sigma);
    let mut kernel: Vec<(i32, i32, f32)> = Vec::new();
    for ky in -r_ceil..=r_ceil {
        for kx in -r_ceil..=r_ceil {
            let d = ((kx * kx + ky * ky) as f32).sqrt();
            if d <= rad + 0.5 {
                let weight = if d <= inner_rim {
                    1.0
                } else {
                    let dd = d - inner_rim;
                    (-dd * dd * inv_2sigma2).exp()
                };
                if weight > 0.02 {
                    kernel.push((kx, ky, weight));
                }
            }
        }
    }

    for oy in 0..out_h {
        let sy_i = oy as i32 - pad as i32;
        for ox in 0..out_w {
            let sx_i = ox as i32 - pad as i32;
            let dst = ((oy * out_w + ox) * 4) as usize;

            // 1. Pure luminous white fill pixel (zero darkening gradient!)
            if sx_i >= 0 && sx_i < w as i32 && sy_i >= 0 && sy_i < h as i32 {
                let a = alpha[(sy_i as u32 * w + sx_i as u32) as usize];
                if a > 0 {
                    fill_rgba[dst] = 255;
                    fill_rgba[dst + 1] = 255;
                    fill_rgba[dst + 2] = 255;
                    fill_rgba[dst + 3] = a;
                }
            }

            // 2. Smooth Euclidean soft outer glow pixel
            let mut max_glow = 0.0f32;
            for &(kx, ky, kw) in &kernel {
                let nx = sx_i + kx;
                let ny = sy_i + ky;
                if nx >= 0 && nx < w as i32 && ny >= 0 && ny < h as i32 {
                    let sa = alpha[(ny as u32 * w + nx as u32) as usize] as f32 / 255.0;
                    if sa > 0.0 {
                        let contrib = (sa * 1.15).min(1.0) * kw;
                        if contrib > max_glow {
                            max_glow = contrib;
                            if max_glow >= 0.999 {
                                break;
                            }
                        }
                    }
                }
            }
            let ga = (max_glow * 255.0).round().clamp(0.0, 255.0) as u8;
            if ga > 0 {
                glow_rgba[dst] = 255;
                glow_rgba[dst + 1] = 255;
                glow_rgba[dst + 2] = 255;
                glow_rgba[dst + 3] = ga;
            }
        }
    }

    (out_w, out_h, pad, fill_rgba, glow_rgba)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ironworks::sqpack::{Install, SqPack};
    use ironworks::Ironworks;

    use super::*;
    use crate::ffxiv_assets::{decode_ffxiv_tex_rgba8, normalize_ffxiv_root, DEFAULT_FFXIV_ROOT};

    #[test]
    fn parse_fdt_rejects_short_and_corrupt_buffers_safely() {
        assert!(parse_fdt(&[]).is_err());
        assert!(parse_fdt(b"invalid_fdt_buffer_0123456789").is_err());
        let mut bad = vec![0u8; 80];
        bad[0..8].copy_from_slice(b"fcsv0100");
        bad[8..12].copy_from_slice(&32u32.to_le_bytes());
        assert!(parse_fdt(&bad).is_err());
    }

    #[test]
    fn build_glyph_outline_dilates_mask_cleanly_without_clipping() {
        // 8x8 mask with a solid 2x2 center square
        let mut mask = vec![0u8; 64];
        mask[3 * 8 + 3] = 255;
        mask[3 * 8 + 4] = 255;
        mask[4 * 8 + 3] = 255;
        mask[4 * 8 + 4] = 255;
        let (ow, oh, pad, fill, edge) = build_glyph_fill_and_outline_rgba(&mask, 8, 8, 2.0);
        assert_eq!(pad, 3);
        assert_eq!((ow, oh), (14, 14));
        // Center pixel is opaque in both fill and edge
        let c_idx = ((6 * ow + 6) * 4) as usize;
        assert_eq!(fill[c_idx + 3], 255);
        assert_eq!(edge[c_idx + 3], 255);
        // 1px outside center has zero fill and full opaque inner rim glow (255)
        let o1_idx = ((6 * ow + 5) * 4) as usize;
        assert_eq!(fill[o1_idx + 3], 0);
        assert_eq!(edge[o1_idx + 3], 255);
        // 2px outside center has smooth Gaussian outer glow falloff (strictly > 0 and < 255)
        let o2_idx = ((6 * ow + 4) * 4) as usize;
        assert_eq!(fill[o2_idx + 3], 0);
        assert!(
            edge[o2_idx + 3] >= 60 && edge[o2_idx + 3] < 255,
            "expected smooth outer glow falloff, got {}",
            edge[o2_idx + 3]
        );
    }

    #[test]
    fn parse_real_cn_jupiter_90_and_46_fdts_if_present() {
        let root = normalize_ffxiv_root(Path::new(DEFAULT_FFXIV_ROOT));
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let iw = Ironworks::new().with_resource(SqPack::new(Install::at(&root)));

        // 1. Jupiter_90.fdt -> exact 11 native FlyText glyphs ('!' and '0'..'9') on font3.tex ch=1 (G)
        let j90_raw = iw
            .file::<Vec<u8>>("common/font/Jupiter_90.fdt")
            .expect("read Jupiter_90.fdt");
        let j90 = parse_fdt(&j90_raw).expect("parse Jupiter_90.fdt");
        assert_eq!(j90.line_height, 104);
        assert_eq!(j90.ascent, 80);
        assert_eq!(j90.glyphs.len(), 11);
        for ch in ['!', '0', '1', '2', '3', '4', '5', '6', '7', '8', '9'] {
            let g = j90.glyphs.get(&ch).unwrap_or_else(|| panic!("missing '{ch}'"));
            assert_eq!(g.file_index, 3);
            assert_eq!(g.channel, 1);
        }

        // Verify live font3.tex decodes and '7' + '!' have rich non-zero pixel ink
        let f3_raw = iw.file::<Vec<u8>>("common/font/font3.tex").expect("read font3.tex");
        let (tw3, th3, _, rgba3) = decode_ffxiv_tex_rgba8(&f3_raw).expect("decode font3.tex");
        for ch in ['7', '!'] {
            let g = j90.glyphs[&ch];
            let (_, _, mask) = extract_glyph_alpha(&rgba3, tw3, th3, g).expect("extract mask");
            let ink_px = mask.iter().filter(|&&a| a > 128).count();
            assert!(ink_px > 200, "expected rich ink pixels for Jupiter_90 '{ch}', got {ink_px}");
        }

        // 2. Jupiter_46.fdt -> native '+' and '-' matching Jupiter style on font2.tex ch=0 (R)
        let j46_raw = iw
            .file::<Vec<u8>>("common/font/Jupiter_46.fdt")
            .expect("read Jupiter_46.fdt");
        let j46 = parse_fdt(&j46_raw).expect("parse Jupiter_46.fdt");
        assert_eq!(j46.line_height, 70);
        let f2_raw = iw.file::<Vec<u8>>("common/font/font2.tex").expect("read font2.tex");
        let (tw2, th2, _, rgba2) = decode_ffxiv_tex_rgba8(&f2_raw).expect("decode font2.tex");
        for ch in ['+', '-'] {
            let g = j46.glyphs[&ch];
            let (_, _, mask) = extract_glyph_alpha(&rgba2, tw2, th2, g).expect("extract sign mask");
            let ink_px = mask.iter().filter(|&&a| a > 100).count();
            assert!(ink_px > 20, "expected ink pixels for Jupiter_46 '{ch}', got {ink_px}");
        }

        // 3. MiedingerMid_36.fdt -> native wide geometric Job Gauge numerals ('0'..'9', e.g. SAM Kenki)
        let m36_raw = iw
            .file::<Vec<u8>>("common/font/MiedingerMid_36.fdt")
            .expect("read MiedingerMid_36.fdt");
        let m36 = parse_fdt(&m36_raw).expect("parse MiedingerMid_36.fdt");
        assert!(m36.line_height >= 24 && m36.line_height <= 96);
        let mut f_cache: HashMap<u8, (u32, u32, Vec<u8>)> = HashMap::new();
        for ch in ['0', '1', '2', '3', '4', '5', '6', '7', '8', '9'] {
            let g = *m36
                .glyphs
                .get(&ch)
                .unwrap_or_else(|| panic!("missing MiedingerMid_36 '{ch}'"));
            let (tw, th, rgba) = f_cache.entry(g.file_index).or_insert_with(|| {
                let raw = iw
                    .file::<Vec<u8>>(&format!("common/font/font{}.tex", g.file_index))
                    .expect("read Miedinger font sheet");
                let (w, h, _, data) = decode_ffxiv_tex_rgba8(&raw).expect("decode Miedinger sheet");
                (w, h, data)
            });
            let (_, _, mask) = extract_glyph_alpha(rgba, *tw, *th, g).expect("extract Miedinger glyph");
            let ink_px = mask.iter().filter(|&&a| a > 100).count();
            assert!(
                ink_px > 40,
                "expected rich ink pixels for MiedingerMid_36 '{ch}', got {ink_px}"
            );
        }
    }
}
