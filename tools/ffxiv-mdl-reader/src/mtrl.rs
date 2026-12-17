//! Clean-room FFXIV `.mtrl` & `.imc` parser supporting Dawntrail 7.0 32-row ColorSets (`dataSetSize = 2176`) and legacy 16-row ColorSets (`512` / `544`).

use crate::mdl::f16_to_f32;

#[derive(Debug, Clone, Copy, Default)]
pub struct ColorSetRow {
    pub diffuse: [f32; 3],
    pub specular_power: f32,
    pub specular: [f32; 3],
    pub gloss_scale: f32,
    /// Dawntrail 7.0 `character.shpk` ColorSet `f16[16]` (roughness base, default `0.5`).
    pub roughness: f32,
    /// Dawntrail 7.0 `character.shpk` ColorSet `f16[18]` (linear metalness `[0..1]`).
    pub metalness: f32,
}

impl ColorSetRow {
    pub fn lerp(a: Self, b: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let inv = 1.0 - t;
        Self {
            diffuse: [
                a.diffuse[0] * inv + b.diffuse[0] * t,
                a.diffuse[1] * inv + b.diffuse[1] * t,
                a.diffuse[2] * inv + b.diffuse[2] * t,
            ],
            specular_power: a.specular_power * inv + b.specular_power * t,
            specular: [
                a.specular[0] * inv + b.specular[0] * t,
                a.specular[1] * inv + b.specular[1] * t,
                a.specular[2] * inv + b.specular[2] * t,
            ],
            gloss_scale: a.gloss_scale * inv + b.gloss_scale * t,
            roughness: a.roughness * inv + b.roughness * t,
            metalness: a.metalness * inv + b.metalness * t,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ParsedMtrl {
    pub shader_pack: String,
    pub texture_paths: Vec<String>,
    pub color_set_rows: Vec<ColorSetRow>,
    pub mat_flags: u32,
}

impl ParsedMtrl {
    /// True when FFXIV `.mtrl` enables two-sided / alpha cutout rendering (`mat_flags = 0x0D` on Myochin Haori vs `0x01` on opaque katana).
    pub fn is_double_sided(&self) -> bool {
        (self.mat_flags & 0x0C) != 0 || (self.mat_flags & 0x01) == 0
    }

    /// True for Dawntrail 7.0 PBR character shaders (`character.shpk`, `charactertransparency.shpk`, `charactertattoo.shpk`)
    /// which use `_norm.tex` + `_mask.tex` + 32-row ColorSet `f16[16]=roughness`, `f16[18]=metalness`.
    pub fn is_dawntrail_character_pbr(&self) -> bool {
        let sp = self.shader_pack.to_ascii_lowercase();
        sp == "character.shpk" || sp == "charactertransparency.shpk" || sp == "characterglass.shpk"
    }

    /// True for FFXIV character skin shader (`skin.shpk`, e.g. `mt_c0101b0001_a.mtrl` / `mt_c0101f0007_fac_a.mtrl`)
    /// used on bare fingers (`glv`), bare shins (`dwn`), split-toe sandal feet (`sho`), and character faces (`fac`).
    pub fn is_skin_shader(&self) -> bool {
        self.shader_pack.eq_ignore_ascii_case("skin.shpk")
    }

    /// True for FFXIV hair / eyebrow / 3D-stubble shader (`hair.shpk`), which stores normal XY in `_norm.rg`,
    /// alpha cutout in `_norm.a`, and strand/specular/roughness/highlight masks in `_mask.rgba`.
    pub fn is_hair_shader(&self) -> bool {
        self.shader_pack.eq_ignore_ascii_case("hair.shpk")
    }

    /// True for FFXIV eye/iris shader (`iris.shpk`), which stores sclera+iris luminance in `_base.rgb`
    /// and the exact iris-vs-sclera tint mask in `_mask.b`.
    pub fn is_iris_shader(&self) -> bool {
        self.shader_pack.eq_ignore_ascii_case("iris.shpk")
    }

    /// True for FFXIV eyelid occlusion overlay shader (`characterocclusion.shpk`), which uses
    /// multiplicative blending unsupported by opaque/1-bit `C[AMSN]` and should be skipped cleanly.
    pub fn is_occlusion_shader(&self) -> bool {
        self.shader_pack.eq_ignore_ascii_case("characterocclusion.shpk")
    }
}

#[inline]
fn u16_le(b: &[u8], o: usize) -> Result<u16, String> {
    let s = b.get(o..o + 2).ok_or_else(|| format!("EOF u16 at 0x{o:X}"))?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

#[inline]
fn u32_le(b: &[u8], o: usize) -> Result<u32, String> {
    let s = b.get(o..o + 4).ok_or_else(|| format!("EOF u32 at 0x{o:X}"))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn read_cstr(buf: &[u8], off: usize) -> String {
    if off >= buf.len() {
        return String::new();
    }
    let s = &buf[off..];
    let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
    String::from_utf8_lossy(&s[..end]).into_owned()
}

/// Resolve material variant ID (`vXXXX`) from an `.imc` file (`part_index`: 0 for weapon/single, `0=top,1=met,2=glv,3=dwn,4=sho`? In FFXIV equipment `.imc`: `0=met, 1=top, 2=glv, 3=dwn, 4=sho`!).
pub fn resolve_imc_material_variant(imc_bytes: &[u8], part_index: usize, variant_id: usize) -> u8 {
    if imc_bytes.len() < 4 || variant_id == 0 {
        return 1;
    }
    let subset_count = u16::from_le_bytes([imc_bytes[0], imc_bytes[1]]) as usize;
    let mask = u16::from_le_bytes([imc_bytes[2], imc_bytes[3]]);
    let parts_per_set = (mask.count_ones() as usize).max(1);
    // Entry 0 (default variant) starts at byte 4; variant `v` (1-based) is at index `v` if `v <= subset_count` else `v - 1`.
    let set_idx = if variant_id <= subset_count {
        variant_id
    } else {
        0
    };
    // Count enabled bits before `part_index`
    let mut sub_offset = 0usize;
    for b in 0..part_index {
        if (mask & (1 << b)) != 0 {
            sub_offset += 1;
        }
    }
    let entry_off = 4 + (set_idx * parts_per_set + sub_offset) * 6;
    if let Some(&mat_v) = imc_bytes.get(entry_off) {
        mat_v.max(1)
    } else {
        1
    }
}

pub fn parse_mtrl(raw: &[u8]) -> Result<ParsedMtrl, String> {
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
    let mut color_set_rows = Vec::new();
    if data_set_size >= 2048 {
        // Dawntrail 7.0: 32 rows * 32 f16s (64 bytes per row = 2048 bytes) + optional 128B dye
        // Empirically verified on CN 7.x `e0785` (Lv100 Sakonji) & `e0972`:
        //   f16[0..2] = Diffuse RGB, f16[3] = SpecPower, f16[4..6] = Specular RGB, f16[7] = GlossScale,
        //   f16[16] = Roughness (7.0 PBR), f16[18] = Metalness (7.0 PBR, 0.0=cloth / 1.0=gold/steel).
        for r in 0..32 {
            let ro = cs_start + r * 64;
            color_set_rows.push(ColorSetRow {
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
                roughness: f16_to_f32(u16_le(raw, ro + 32)?).clamp(0.0, 1.0),
                metalness: f16_to_f32(u16_le(raw, ro + 36)?).clamp(0.0, 1.0),
            });
        }
    } else if data_set_size >= 512 {
        // Legacy 6.x: 16 rows * 16 f16s (32 bytes per row = 512 bytes)
        for r in 0..16 {
            let ro = cs_start + r * 32;
            color_set_rows.push(ColorSetRow {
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
                roughness: 0.5,
                metalness: 0.0,
            });
        }
    }

    let mat_hdr = cs_start + data_set_size;
    let mat_flags = if mat_hdr + 12 <= raw.len() {
        u32_le(raw, mat_hdr + 8)?
    } else {
        1
    };

    Ok(ParsedMtrl {
        shader_pack,
        texture_paths,
        color_set_rows,
        mat_flags,
    })
}

/// Sample blended ColorSet row from Dawntrail BC5 `_id.tex` `(r_byte, g_byte)`:
/// - `pair_idx = round(r_byte / 17.0).clamp(0, 15)` selects the `(A, B)` pair `(Row[2*pair], Row[2*pair+1])`.
/// - **Dawntrail `G` polarity (verified empirically on Myochin Haori + Kiku-ichimonji blade & scabbard)**:
///   `g_byte == 0` (`0x00`) selects **100% Sub-row B (`Row[2*pair + 1]`)**,
///   `g_byte == 255` (`0xFF`) selects **100% Sub-row A (`Row[2*pair]`)**!
pub fn sample_colorset_pair(rows: &[ColorSetRow], r_byte: u8, g_byte: u8) -> ColorSetRow {
    if rows.is_empty() {
        return ColorSetRow {
            diffuse: [1.0, 1.0, 1.0],
            specular_power: 4.0,
            specular: [0.04, 0.04, 0.04],
            gloss_scale: 1.0,
            roughness: 0.5,
            metalness: 0.0,
        };
    }
    if rows.len() >= 32 {
        let pair_idx = ((r_byte as f32 / 17.0).round() as usize).min(15);
        let row_a = rows[pair_idx * 2];
        let row_b = rows[pair_idx * 2 + 1];
        // g=0 -> 100% row_b (odd), g=255 -> 100% row_a (even)
        ColorSetRow::lerp(row_b, row_a, g_byte as f32 / 255.0)
    } else {
        let idx = ((r_byte as f32 / 17.0).round() as usize).min(rows.len() - 1);
        rows[idx]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dawntrail_bc5_colorset_pair_lookup_maps_g0_to_subrow_b_and_g255_to_subrow_a() {
        let mut rows = vec![ColorSetRow::default(); 32];
        // Pair 7: Row[14] (A) = dark charcoal flame accent, Row[15] (B) = crimson main haori coat (G=0)
        rows[14] = ColorSetRow {
            diffuse: [0.032, 0.017, 0.016],
            specular_power: 6.0,
            specular: [0.023, 0.023, 0.023],
            gloss_scale: 1.0,
            roughness: 0.5,
            metalness: 0.0,
        };
        rows[15] = ColorSetRow {
            diffuse: [0.286, 0.023, 0.016],
            specular_power: 3.0,
            specular: [0.010, 0.010, 0.010],
            gloss_scale: 1.0,
            roughness: 0.5,
            metalness: 0.0,
        };
        let main_coat = sample_colorset_pair(&rows, 120, 0);
        assert!((main_coat.diffuse[0] - 0.286).abs() < 1e-5, "G=0 must select Sub-row B (Row[15] crimson)");
        let dark_flame = sample_colorset_pair(&rows, 120, 255);
        assert!((dark_flame.diffuse[0] - 0.032).abs() < 1e-5, "G=255 must select Sub-row A (Row[14] charcoal)");
    }
}
