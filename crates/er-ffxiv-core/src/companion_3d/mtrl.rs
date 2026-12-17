//! Pure-Rust FFXIV `.mtrl` (Dawntrail 32-row ColorSet with HDR Emissive) & `.tex` decoder
//! for `characterlegacy.shpk` companion models (Eos, Selene, Seraph).

use bcndecode::{BcnDecoderFormat, BcnEncoding};

use crate::avfx::loader::generate_rgba8_mip_chain;

use super::mdl::{f16_to_f32, u16_le, u32_le};

#[derive(Debug, Clone, Copy, Default)]
pub struct CompanionColorSetRow {
    pub diffuse: [f32; 3],
    pub specular_power: f32,
    pub specular: [f32; 3],
    pub gloss_scale: f32,
    /// `f16[8..10]` (`ro + 16..22`): HDR emissive RGB (e.g. Seraph `Row[12] = [0.698, 1.075, 1.102]`).
    pub emissive: [f32; 3],
}

#[derive(Debug, Clone)]
pub struct ParsedCompanionMtrl {
    pub shader_pack: String,
    pub texture_paths: Vec<String>,
    pub color_set_rows: Vec<CompanionColorSetRow>,
    pub mat_flags: u32,
    pub alpha_threshold: f32,
}

impl ParsedCompanionMtrl {
    pub fn is_double_sided(&self) -> bool {
        (self.mat_flags & 0x0C) != 0 || (self.mat_flags & 0x01) == 0
    }
}

/// Decoded RGBA8 `.tex` surface with full mip chain ready for one-time GPU upload.
#[derive(Debug, Clone)]
pub struct DecodedCompanionTex {
    pub path: String,
    pub format_code: u32,
    pub width: u32,
    pub height: u32,
    /// Mip levels `[(w, h, rgba8_bytes), ...]`, mip 0 first.
    pub mips: Vec<(u32, u32, Vec<u8>)>,
}

fn read_cstr(buf: &[u8], off: usize) -> String {
    if off >= buf.len() {
        return String::new();
    }
    let s = &buf[off..];
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf8_lossy(&s[..end]).into_owned()
}

pub fn parse_companion_mtrl(raw: &[u8]) -> Result<ParsedCompanionMtrl, String> {
    if raw.len() < 16 {
        return Err("MTRL file too short".to_string());
    }
    let data_set_size = u16_le(raw, 6)? as usize;
    let str_table_size = u16_le(raw, 8)? as usize;
    let shpk_off = u16_le(raw, 10)? as usize;
    let tex_cnt = raw[12] as usize;
    let uv_cnt = raw[13] as usize;
    let cs_cnt = raw[14] as usize;
    let add_len = raw[15] as usize;

    let str_start = 16 + tex_cnt * 4 + uv_cnt * 4 + cs_cnt * 4;
    let str_buf = raw
        .get(str_start..str_start + str_table_size)
        .ok_or("EOF in MTRL string table")?;

    let mut texture_paths = Vec::with_capacity(tex_cnt);
    for ti in 0..tex_cnt {
        let toff = u16_le(raw, 16 + ti * 4)? as usize;
        let tp = read_cstr(str_buf, toff);
        if tp != "dummy.tex" && !tp.is_empty() {
            texture_paths.push(tp);
        }
    }
    let shader_pack = read_cstr(str_buf, shpk_off);

    let cs_start = str_start + str_table_size + add_len;
    let mut color_set_rows = Vec::with_capacity(32);
    if data_set_size >= 2048 {
        for r in 0..32 {
            let ro = cs_start + r * 64;
            color_set_rows.push(CompanionColorSetRow {
                diffuse: [
                    f16_to_f32(u16_le(raw, ro)?),
                    f16_to_f32(u16_le(raw, ro + 2)?),
                    f16_to_f32(u16_le(raw, ro + 4)?),
                ],
                specular_power: f16_to_f32(u16_le(raw, ro + 6)?).max(1.0),
                specular: [
                    f16_to_f32(u16_le(raw, ro + 8)?),
                    f16_to_f32(u16_le(raw, ro + 10)?),
                    f16_to_f32(u16_le(raw, ro + 12)?),
                ],
                gloss_scale: f16_to_f32(u16_le(raw, ro + 14)?),
                emissive: [
                    f16_to_f32(u16_le(raw, ro + 16)?).max(0.0),
                    f16_to_f32(u16_le(raw, ro + 18)?).max(0.0),
                    f16_to_f32(u16_le(raw, ro + 20)?).max(0.0),
                ],
            });
        }
    } else if data_set_size >= 512 {
        for r in 0..16 {
            let ro = cs_start + r * 32;
            color_set_rows.push(CompanionColorSetRow {
                diffuse: [
                    f16_to_f32(u16_le(raw, ro)?),
                    f16_to_f32(u16_le(raw, ro + 2)?),
                    f16_to_f32(u16_le(raw, ro + 4)?),
                ],
                specular_power: f16_to_f32(u16_le(raw, ro + 6)?).max(1.0),
                specular: [
                    f16_to_f32(u16_le(raw, ro + 8)?),
                    f16_to_f32(u16_le(raw, ro + 10)?),
                    f16_to_f32(u16_le(raw, ro + 12)?),
                ],
                gloss_scale: f16_to_f32(u16_le(raw, ro + 14)?),
                emissive: [
                    f16_to_f32(u16_le(raw, ro + 16)?).max(0.0),
                    f16_to_f32(u16_le(raw, ro + 18)?).max(0.0),
                    f16_to_f32(u16_le(raw, ro + 20)?).max(0.0),
                ],
            });
        }
    }

    let mat_hdr = cs_start + data_set_size;
    let mat_flags = if mat_hdr + 12 <= raw.len() {
        u32_le(raw, mat_hdr + 8)?
    } else {
        0x0D
    };

    let mut alpha_threshold = 0.5f32;
    if mat_hdr + 12 <= raw.len() {
        let const_buf_size = u16_le(raw, mat_hdr)? as usize;
        let key_cnt = u16_le(raw, mat_hdr + 2)? as usize;
        let const_cnt = u16_le(raw, mat_hdr + 4)? as usize;
        let sampler_cnt = u16_le(raw, mat_hdr + 6)? as usize;
        let consts_off = mat_hdr + 12 + key_cnt * 8;
        let values_off = consts_off + const_cnt * 8 + sampler_cnt * 12;
        if values_off + const_buf_size <= raw.len() {
            for ci in 0..const_cnt {
                let co = consts_off + ci * 8;
                let id = u32_le(raw, co)?;
                let val_off = u16_le(raw, co + 4)? as usize;
                let val_sz = u16_le(raw, co + 6)? as usize;
                // `g_AlphaThreshold` CRC32 = 0x29AC0223
                if id == 0x29AC_0223 && val_sz >= 4 && val_off + 4 <= const_buf_size {
                    let v = f32::from_bits(u32_le(raw, values_off + val_off)?);
                    if v.is_finite() && (0.0..=1.0).contains(&v) {
                        alpha_threshold = v;
                    }
                }
            }
        }
    }

    Ok(ParsedCompanionMtrl {
        shader_pack,
        texture_paths,
        color_set_rows,
        mat_flags,
        alpha_threshold,
    })
}

pub fn decode_companion_tex(path: &str, raw: &[u8]) -> Result<DecodedCompanionTex, String> {
    if raw.len() < 80 {
        return Err(format!("tex '{path}' too short ({} < 80)", raw.len()));
    }
    let format_code = u32_le(raw, 4)?;
    let width = u16_le(raw, 8)? as usize;
    let height = u16_le(raw, 10)? as usize;
    let surface0_offset = u32_le(raw, 28)? as usize;
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        return Err(format!("invalid tex dimensions {width}x{height} for '{path}'"));
    }
    let data_offset = if surface0_offset >= 80 && surface0_offset < raw.len() {
        surface0_offset
    } else {
        80
    };
    let payload = &raw[data_offset..];
    let pixel_count = width * height;

    let rgba = match format_code {
        0x1450 | 0x1451 => {
            let need = pixel_count * 4;
            if payload.len() < need {
                return Err(format!("truncated BGRA8 tex '{path}'"));
            }
            let mut out = Vec::with_capacity(need);
            for px in payload[..need].chunks_exact(4) {
                let a = if format_code == 0x1451 { 255 } else { px[3] };
                out.extend_from_slice(&[px[2], px[1], px[0], a]);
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
            let need = width.div_ceil(4) * height.div_ceil(4) * block_bytes;
            if payload.len() < need {
                return Err(format!("truncated BCn tex '{path}' 0x{format_code:04X}"));
            }
            let mut out = bcndecode::decode(
                &payload[..need],
                width,
                height,
                enc,
                BcnDecoderFormat::RGBA,
            )
            .map_err(|e| format!("BCn decode error '{path}' (0x{format_code:04X}): {e:?}"))?;
            if format_code == 0x6120 || format_code == 0x6230 {
                for px in out.chunks_exact_mut(4) {
                    px[3] = 255;
                }
            }
            out
        }
        other => return Err(format!("unsupported companion .tex format 0x{other:04X} for '{path}'")),
    };

    let mips = generate_rgba8_mip_chain(width as u32, height as u32, rgba);
    Ok(DecodedCompanionTex {
        path: path.to_string(),
        format_code,
        width: width as u32,
        height: height as u32,
        mips,
    })
}
