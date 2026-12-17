//! Specular-Glossiness (`characterlegacy.shpk`) -> Elden Ring `C[AMSN].spx` Metallic-Smoothness baker.
//!
//! Produces three synchronized maps at the normal-map resolution:
//! - `albedo_srgb_rgba`: RGB = sRGB BaseColor (metals get specular F0 tint so steel/gold are NEVER black!), A = Opacity (`_n.b`)
//! - `metallic_r8`: single-channel linear metallic `[0..255]` (`BC4_UNORM`)
//! - `normal_er_rgba`: R = Normal X, G = Normal Y, B = Smoothness (`1 - Roughness`), A = Ambient Occlusion

use crate::mtrl::{sample_colorset_pair, ColorSetRow, ParsedMtrl};
use crate::tex::RgbaImage;

#[derive(Debug, Clone)]
pub struct BakedErTextures {
    pub width: u32,
    pub height: u32,
    pub has_alpha_cutout: bool,
    pub albedo_srgb_rgba: Vec<u8>,
    pub metallic_r8: Vec<u8>,
    pub normal_er_rgba: Vec<u8>,
}

#[inline]
pub fn srgb_to_linear(c: f32) -> f32 {
    let c = c.clamp(0.0, 1.0);
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
pub fn linear_to_srgb_u8(c: f32) -> u8 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Convert a single linear `(diffuse_rgb, specular_rgb, spec_power)` texel into
/// `(base_color_srgb: [u8; 3], metallic_u8: u8, smoothness_u8: u8)`.
///
/// Calibrated empirically against vanilla Elden Ring 1.16 `WP_A_0550_n` (steel ~140/255, wrap ~48/255)
/// and `BD_M_1360_n` (cloth ~31/255, armor metal ~77/255):
/// - True conductors in FFXIV `characterlegacy.shpk` always have strong specular (`spec_max > 0.18`),
///   low diffuse luminance (`diff_lum < 0.25`), and high spec/diff ratio (`> 2.2`).
/// - Bright dielectric fabric (e.g. Myochin Haori Row[00] white silk sleeves with `diff=(1,1,1), spec=(1,1,1)`)
///   stays strictly dielectric (`metallic = 0`) with soft matte fabric smoothness (`26..56/255`) and a gentle
///   linear white ceiling (`~0.78`) so folds never clip in ER outdoor HDR lighting.
pub fn spec_gloss_to_er_pbr(
    diff_lin: [f32; 3],
    spec_lin: [f32; 3],
    spec_power: f32,
) -> ([u8; 3], u8, u8) {
    let spec_max = spec_lin[0].max(spec_lin[1]).max(spec_lin[2]).max(0.0);
    let diff_lum = (0.2126 * diff_lin[0] + 0.7152 * diff_lin[1] + 0.0722 * diff_lin[2]).max(0.0);

    let spec_ramp = ((spec_max - 0.16) / (0.45 - 0.16)).clamp(0.0, 1.0);
    let diff_suppress = ((0.28 - diff_lum) / (0.28 - 0.10)).clamp(0.0, 1.0);
    let ratio_ramp = ((spec_max / (diff_lum + 0.015) - 1.8) / (4.5 - 1.8)).clamp(0.0, 1.0);
    let metallic = (spec_ramp * diff_suppress * ratio_ramp).clamp(0.0, 1.0);

    let spec_clamped = [
        spec_lin[0].clamp(0.0, 1.0),
        spec_lin[1].clamp(0.0, 1.0),
        spec_lin[2].clamp(0.0, 1.0),
    ];

    // Gentle physically-plausible fabric albedo ceiling for pure white cloth (`~0.78` linear -> ~228 sRGB)
    let d_max = diff_lin[0].max(diff_lin[1]).max(diff_lin[2]).max(0.0);
    let d_scale = if d_max > 0.78 {
        (0.78 + (d_max - 0.78) * 0.15) / d_max
    } else {
        1.0
    };
    let diff_tamed = [
        (diff_lin[0] * d_scale).clamp(0.0, 1.0),
        (diff_lin[1] * d_scale).clamp(0.0, 1.0),
        (diff_lin[2] * d_scale).clamp(0.0, 1.0),
    ];

    let base_lin = [
        diff_tamed[0] * (1.0 - metallic) + spec_clamped[0] * metallic,
        diff_tamed[1] * (1.0 - metallic) + spec_clamped[1] * metallic,
        diff_tamed[2] * (1.0 - metallic) + spec_clamped[2] * metallic,
    ];
    let base_srgb = [
        linear_to_srgb_u8(base_lin[0]),
        linear_to_srgb_u8(base_lin[1]),
        linear_to_srgb_u8(base_lin[2]),
    ];

    let p_norm = (spec_power.max(1.0).ln() / 25.0f32.ln()).clamp(0.0, 1.0);
    let cloth_smooth = 0.10 + 0.12 * p_norm; // 26..56 / 255 (vanilla ER BD_M_1360_n cloth = 31/255)
    let metal_smooth = 0.36 + 0.32 * p_norm; // 92..173 / 255 (vanilla ER WP_A_0550_n steel = 140/255)
    let smooth = (cloth_smooth * (1.0 - metallic) + metal_smooth * metallic).clamp(0.08, 0.78);

    let metallic_u8 = (metallic * 255.0 + 0.5) as u8;
    let smoothness_u8 = (smooth * 255.0 + 0.5) as u8;
    (base_srgb, metallic_u8, smoothness_u8)
}

/// Convert a Dawntrail 7.0 `character.shpk` PBR texel (`ColorSetRow` diffuse + `f16[16]=roughness` +
/// `f16[18]=metalness` modulated by `_mask.tex` `[R=AO/cavity, G=roughness_map, B=specular_intensity]`)
/// into Elden Ring `C[AMSN]` `(base_color_srgb: [u8; 3], metallic_u8: u8, smoothness_u8: u8, ao_u8: u8)`.
///
/// Empirically verified on CN 7.x `e0785` (Lv100 Sakonji Samurai AF) & `e0972`:
/// - `character.shpk` stores metallic F0 directly in `ColorSetRow.diffuse` (e.g. gold `(0.81, 0.43, 0.16)`,
///   `metalness = 1.0`) while `ColorSetRow.specular` is neutral `(1, 1, 1)`.
/// - `_mask.tex` `R` = AO/cavity, `G` = roughness modulation, `B` = diffuse/spec intensity mask.
pub fn dawntrail_mask_to_er_pbr(
    diff_lin: [f32; 3],
    cs_roughness: f32,
    cs_metalness: f32,
    mask_rgba: [f32; 4],
) -> ([u8; 3], u8, u8, u8) {
    let cavity = mask_rgba[0].clamp(0.15, 1.0);
    let mask_rough = mask_rgba[1].clamp(0.0, 1.0);
    let intensity = mask_rgba[2].clamp(0.15, 1.0);
    let metal = cs_metalness.clamp(0.0, 1.0);

    // Modulate base color gently by cavity/intensity while preventing pure white fabric HDR clip
    let lum_mod = (0.45 + 0.55 * intensity) * (0.55 + 0.45 * cavity);
    let raw_lin = [
        (diff_lin[0] * lum_mod).max(0.0),
        (diff_lin[1] * lum_mod).max(0.0),
        (diff_lin[2] * lum_mod).max(0.0),
    ];
    let d_max = raw_lin[0].max(raw_lin[1]).max(raw_lin[2]);
    let d_scale = if metal < 0.5 && d_max > 0.78 {
        (0.78 + (d_max - 0.78) * 0.15) / d_max
    } else {
        1.0
    };
    let base_srgb = [
        linear_to_srgb_u8(raw_lin[0] * d_scale),
        linear_to_srgb_u8(raw_lin[1] * d_scale),
        linear_to_srgb_u8(raw_lin[2] * d_scale),
    ];

    // Calibrate ER smoothness (`_n.b`) to match vanilla ER BD_M_1360 cloth (~26..60/255) and metal (~105..175/255)
    let eff_rough = (mask_rough * (0.65 + 0.70 * cs_roughness.clamp(0.0, 1.0))).clamp(0.08, 0.96);
    let raw_smooth = 1.0 - eff_rough;
    let cloth_smooth = (0.10 + 0.18 * raw_smooth).clamp(0.09, 0.28);
    let metal_smooth = (0.38 + 0.36 * raw_smooth).clamp(0.32, 0.78);
    let smooth = cloth_smooth * (1.0 - metal) + metal_smooth * metal;

    let metallic_u8 = (metal * 255.0 + 0.5) as u8;
    let smoothness_u8 = (smooth * 255.0 + 0.5) as u8;
    let ao_u8 = (cavity.clamp(0.25, 1.0) * 255.0 + 0.5) as u8;
    (base_srgb, metallic_u8, smoothness_u8, ao_u8)
}

/// Bilinearly blend resolved `ColorSetRow`s across the 4 nearest texels of `_id.tex`
/// so integer row-pair indices NEVER interpolate through unrelated middle rows!
fn sample_id_colorset_smooth(rows: &[ColorSetRow], id_img: &RgbaImage, u: f32, v: f32) -> ColorSetRow {
    let w = id_img.width.max(1) as f32;
    let h = id_img.height.max(1) as f32;
    let fx = (u.rem_euclid(1.0) * w - 0.5).rem_euclid(w);
    let fy = (v.rem_euclid(1.0) * h - 0.5).rem_euclid(h);
    let x0 = fx.floor() as u32 % id_img.width;
    let y0 = fy.floor() as u32 % id_img.height;
    let x1 = (x0 + 1) % id_img.width;
    let y1 = (y0 + 1) % id_img.height;
    let tx = fx.fract();
    let ty = fy.fract();

    let p00 = id_img.get_pixel(x0, y0);
    let p10 = id_img.get_pixel(x1, y0);
    let p01 = id_img.get_pixel(x0, y1);
    let p11 = id_img.get_pixel(x1, y1);

    let c00 = sample_colorset_pair(rows, p00[0], p00[1]);
    let c10 = sample_colorset_pair(rows, p10[0], p10[1]);
    let c01 = sample_colorset_pair(rows, p01[0], p01[1]);
    let c11 = sample_colorset_pair(rows, p11[0], p11[1]);

    let top = ColorSetRow::lerp(c00, c10, tx);
    let bot = ColorSetRow::lerp(c01, c11, tx);
    ColorSetRow::lerp(top, bot, ty)
}

pub const DEFAULT_SKIN_CUSTOMIZE_RGB: [u8; 3] = [189, 148, 123];
/// Stormblood 4.0 CG Samurai Warrior of Light (Meteor) warm dark chestnut-brown hair sRGB.
pub const DEFAULT_HAIR_CUSTOMIZE_RGB: [u8; 3] = [74, 38, 26];
/// Stormblood 4.0 CG Samurai Warrior of Light steel grey-blue iris sRGB.
pub const DEFAULT_IRIS_CUSTOMIZE_RGB: [u8; 3] = [110, 152, 184];

#[derive(Debug, Clone, Copy)]
pub struct MaterialTintOptions {
    pub skin_rgb: [u8; 3],
    pub hair_rgb: [u8; 3],
    pub iris_rgb: [u8; 3],
}

impl Default for MaterialTintOptions {
    fn default() -> Self {
        Self {
            skin_rgb: DEFAULT_SKIN_CUSTOMIZE_RGB,
            hair_rgb: DEFAULT_HAIR_CUSTOMIZE_RGB,
            iris_rgb: DEFAULT_IRIS_CUSTOMIZE_RGB,
        }
    }
}

/// Bake an FFXIV Dawntrail 7.0 `hair.shpk` texel (`_norm.a` alpha + `_mask.rgba`:
/// `R=strand_value, G=spec_intensity, B=roughness, A=highlight_mask`) into Elden Ring `C[AMSN]_e`
/// `(base_color_srgb, metallic=0, smoothness, ao)`.
pub fn hair_shpk_to_er_pbr(
    mask_rgba: Option<[f32; 4]>,
    hair_rgb: [u8; 3],
) -> ([u8; 3], u8, u8, u8) {
    let strand = mask_rgba.map(|m| m[0].clamp(0.15, 1.0)).unwrap_or(0.65);
    let spec_int = mask_rgba.map(|m| m[1].clamp(0.0, 1.0)).unwrap_or(0.45);
    let hl_weight = mask_rgba.map(|m| m[3].clamp(0.0, 1.0)).unwrap_or(0.25);

    let base_lin = [
        srgb_to_linear(hair_rgb[0] as f32 / 255.0),
        srgb_to_linear(hair_rgb[1] as f32 / 255.0),
        srgb_to_linear(hair_rgb[2] as f32 / 255.0),
    ];
    // Subtle warm mahogany highlight tint matching the Stormblood 4.0 CG lighting on dark chestnut strands
    let hl_lin = [
        (base_lin[0] * 1.45 + 0.015).min(0.60),
        (base_lin[1] * 1.25 + 0.008).min(0.50),
        (base_lin[2] * 1.15 + 0.005).min(0.45),
    ];
    let strand_gain = 0.42 + 0.88 * strand;
    let out_lin = [
        (base_lin[0] * strand_gain + hl_lin[0] * (0.18 * hl_weight)).clamp(0.0, 0.85),
        (base_lin[1] * strand_gain + hl_lin[1] * (0.18 * hl_weight)).clamp(0.0, 0.85),
        (base_lin[2] * strand_gain + hl_lin[2] * (0.18 * hl_weight)).clamp(0.0, 0.85),
    ];
    let out_srgb = [
        linear_to_srgb_u8(out_lin[0]),
        linear_to_srgb_u8(out_lin[1]),
        linear_to_srgb_u8(out_lin[2]),
    ];
    let smooth = (0.16 + 0.24 * spec_int).clamp(0.14, 0.42);
    let smooth_u8 = (smooth * 255.0 + 0.5) as u8;
    let ao_u8 = ((0.42 + 0.58 * strand) * 255.0 + 0.5) as u8;
    (out_srgb, 0u8, smooth_u8, ao_u8)
}

/// Bake an FFXIV `iris.shpk` texel (`eyeXX_base.tex` + `eye01_mask.tex` where `mask.b == 1` marks
/// the iris/pupil and `mask.b == 0` marks the white sclera) into Elden Ring `C[AMSN]`.
pub fn iris_shpk_to_er_pbr(
    base_rgba: [f32; 4],
    mask_rgba: Option<[f32; 4]>,
    iris_rgb: [u8; 3],
) -> ([u8; 3], u8, u8, u8) {
    let iris_mask = mask_rgba.map(|m| m[2].clamp(0.0, 1.0)).unwrap_or(0.0);
    let base_lin = [
        srgb_to_linear(base_rgba[0]),
        srgb_to_linear(base_rgba[1]),
        srgb_to_linear(base_rgba[2]),
    ];
    let tint_lin = [
        srgb_to_linear(iris_rgb[0] as f32 / 255.0),
        srgb_to_linear(iris_rgb[1] as f32 / 255.0),
        srgb_to_linear(iris_rgb[2] as f32 / 255.0),
    ];
    // Preserve clean natural warm-white sclera while tinting the iris ring (pupil stays dark because base_lin is ~0.013)
    let sclera_lin = [
        (base_lin[0] * 1.15).clamp(0.0, 0.76),
        (base_lin[1] * 1.18).clamp(0.0, 0.76),
        (base_lin[2] * 1.18).clamp(0.0, 0.76),
    ];
    let iris_lin = [
        (base_lin[0] * tint_lin[0] * 3.1).clamp(0.0, 0.85),
        (base_lin[1] * tint_lin[1] * 3.1).clamp(0.0, 0.85),
        (base_lin[2] * tint_lin[2] * 3.1).clamp(0.0, 0.85),
    ];
    let out_lin = [
        sclera_lin[0] * (1.0 - iris_mask) + iris_lin[0] * iris_mask,
        sclera_lin[1] * (1.0 - iris_mask) + iris_lin[1] * iris_mask,
        sclera_lin[2] * (1.0 - iris_mask) + iris_lin[2] * iris_mask,
    ];
    let out_srgb = [
        linear_to_srgb_u8(out_lin[0]),
        linear_to_srgb_u8(out_lin[1]),
        linear_to_srgb_u8(out_lin[2]),
    ];
    // Wet glossy cornea catchlight (smoothness ~192/255), non-metallic
    (out_srgb, 0u8, 192u8, 240u8)
}

/// Bake an FFXIV `skin.shpk` texel (`c0101b0001_base.tex` / `c0201b0001_base.tex` + `skin_mask.tex`)
/// into Elden Ring `C[AMSN]` `(base_color_srgb, metallic=0, smoothness=46, ao)` calibrated to match
/// the player's `ChrCustomize` skin RGB (`FACE + 0xB3..0xB5`).
pub fn skin_shpk_to_er_pbr(
    base_rgba: [f32; 4],
    mask_rgba: Option<[f32; 4]>,
    customize_rgb: [u8; 3],
) -> ([u8; 3], u8, u8, u8) {
    // FFXIV c0101b0001_base.tex neutral center is ~(159, 131, 115) sRGB (= (0.624, 0.514, 0.451) norm).
    // Calibrated against ER 1.16 `P[ChrCustomize][Skin].spx` in daylight where customize_rgb=(189,148,123)
    // matches `C[AMSN]` baked albedo ~(155, 121, 101) sRGB (`customize_rgb * 0.82`).
    let target_srgb = [
        (customize_rgb[0] as f32 * 0.82 / 255.0).clamp(0.08, 0.92),
        (customize_rgb[1] as f32 * 0.82 / 255.0).clamp(0.06, 0.90),
        (customize_rgb[2] as f32 * 0.82 / 255.0).clamp(0.05, 0.88),
    ];
    const REF_BASE_SRGB: [f32; 3] = [162.0 / 255.0, 133.0 / 255.0, 117.0 / 255.0];
    let gain_lin = [
        srgb_to_linear(target_srgb[0]) / srgb_to_linear(REF_BASE_SRGB[0]).max(1e-4),
        srgb_to_linear(target_srgb[1]) / srgb_to_linear(REF_BASE_SRGB[1]).max(1e-4),
        srgb_to_linear(target_srgb[2]) / srgb_to_linear(REF_BASE_SRGB[2]).max(1e-4),
    ];

    let cavity = mask_rgba.map(|m| m[0].clamp(0.45, 1.0)).unwrap_or(0.88);
    let mod_cavity = 0.72 + 0.28 * cavity;
    let out_lin = [
        (srgb_to_linear(base_rgba[0]) * gain_lin[0] * mod_cavity).clamp(0.0, 0.85),
        (srgb_to_linear(base_rgba[1]) * gain_lin[1] * mod_cavity).clamp(0.0, 0.85),
        (srgb_to_linear(base_rgba[2]) * gain_lin[2] * mod_cavity).clamp(0.0, 0.85),
    ];
    let out_srgb = [
        linear_to_srgb_u8(out_lin[0]),
        linear_to_srgb_u8(out_lin[1]),
        linear_to_srgb_u8(out_lin[2]),
    ];
    let lum = 0.299 * base_rgba[0] + 0.587 * base_rgba[1] + 0.114 * base_rgba[2];
    let ao_u8 = ((0.55 + 0.45 * lum.clamp(0.0, 1.0)) * 255.0 + 0.5) as u8;
    // Strictly dielectric (metallic = 0) with natural human skin smoothness (~46/255)
    (out_srgb, 0u8, 46u8, ao_u8)
}

pub fn bake_mtrl_textures(
    mtrl: &ParsedMtrl,
    decoded_texs: &[(String, RgbaImage)],
) -> Result<BakedErTextures, String> {
    bake_mtrl_textures_with_options(mtrl, decoded_texs, MaterialTintOptions::default())
}

pub fn bake_mtrl_textures_with_skin(
    mtrl: &ParsedMtrl,
    decoded_texs: &[(String, RgbaImage)],
    skin_customize_rgb: [u8; 3],
) -> Result<BakedErTextures, String> {
    bake_mtrl_textures_with_options(
        mtrl,
        decoded_texs,
        MaterialTintOptions {
            skin_rgb: skin_customize_rgb,
            ..MaterialTintOptions::default()
        },
    )
}

pub fn bake_mtrl_textures_with_options(
    mtrl: &ParsedMtrl,
    decoded_texs: &[(String, RgbaImage)],
    opts: MaterialTintOptions,
) -> Result<BakedErTextures, String> {
    let find_suffix = |suf: &str| -> Option<&RgbaImage> {
        decoded_texs
            .iter()
            .find(|(p, _)| p.to_ascii_lowercase().ends_with(suf))
            .map(|(_, img)| img)
    };

    // Support both legacy (`_n.tex`) and Dawntrail 7.0 (`_norm.tex`) normal map suffixes
    let nrm_img = find_suffix("_n.tex")
        .or_else(|| find_suffix("_norm.tex"))
        .or_else(|| decoded_texs.first().map(|(_, i)| i))
        .ok_or("no textures in MTRL")?;
    let dif_img = find_suffix("_d.tex").or_else(|| find_suffix("_base.tex"));
    let mul_img = find_suffix("_m.tex");
    let mask_img = find_suffix("_mask.tex");
    let spc_img = find_suffix("_s.tex");
    let id_img = find_suffix("_id.tex");
    let is_skin = mtrl.is_skin_shader();
    let is_hair = mtrl.is_hair_shader();
    let is_iris = mtrl.is_iris_shader();
    let is_face_etc_hair = is_hair
        && decoded_texs
            .iter()
            .any(|(p, _)| p.to_ascii_lowercase().contains("_etc_"));
    let use_dawntrail_mask = !is_skin
        && !is_hair
        && !is_iris
        && mask_img.is_some()
        && (mtrl.is_dawntrail_character_pbr() || (dif_img.is_none() && mul_img.is_none()));
    let is_bg_shader = mtrl.shader_pack.to_ascii_lowercase().starts_with("bg");

    let width = nrm_img.width;
    let height = nrm_img.height;
    let px_cnt = (width * height) as usize;

    let mut albedo_srgb_rgba = vec![0u8; px_cnt * 4];
    let mut metallic_r8 = vec![0u8; px_cnt];
    let mut normal_er_rgba = vec![0u8; px_cnt * 4];
    let mut has_alpha_cutout = false;

    for y in 0..height {
        let v = (y as f32 + 0.5) / height as f32;
        for x in 0..width {
            let u = (x as f32 + 0.5) / width as f32;
            let pi = (y * width + x) as usize;

            let n_px = nrm_img.get_pixel(x, y);
            // Alpha channel rules verified directly against CN 7.x SqPack textures:
            // - `skin.shpk` & `iris.shpk`: always 100% opaque (255).
            // - `hair.shpk`: Dawntrail `_norm.tex` stores alpha cutout in channel `A` (`n_px[3]`)!
            // - `bg*.shpk`: `_d.a`.
            // - `character.shpk` / `characterlegacy.shpk`: `_n.b` / `_norm.b` (`n_px[2]`).
            let opacity_u8 = if is_skin || is_iris {
                255u8
            } else if is_hair {
                if is_face_etc_hair {
                    // Gently lift fine eyebrow/stubble alpha so sparse hairs survive BC1 1-bit cutout cleanly
                    ((n_px[3] as f32) * 1.25).min(255.0) as u8
                } else {
                    n_px[3]
                }
            } else if is_bg_shader {
                if let Some(d_tex) = dif_img {
                    (d_tex.sample_bilinear_norm(u, v)[3] * 255.0 + 0.5) as u8
                } else {
                    255u8
                }
            } else {
                n_px[2]
            };
            if opacity_u8 < 128 {
                has_alpha_cutout = true;
            }

            let cs = if let Some(id_tex) = id_img {
                sample_id_colorset_smooth(&mtrl.color_set_rows, id_tex, u, v)
            } else if !mtrl.color_set_rows.is_empty() {
                mtrl.color_set_rows[0]
            } else {
                ColorSetRow {
                    diffuse: [1.0, 1.0, 1.0],
                    specular_power: 4.0,
                    specular: [0.04, 0.04, 0.04],
                    gloss_scale: 1.0,
                    roughness: 0.5,
                    metalness: 0.0,
                }
            };

            let (base_srgb, metal_u8, smooth_u8, ao_u8) = if is_skin {
                let d_rgba = dif_img
                    .map(|d| d.sample_bilinear_norm(u, v))
                    .unwrap_or([0.63, 0.52, 0.46, 1.0]);
                let m_rgba = mask_img.map(|m| m.sample_bilinear_norm(u, v));
                skin_shpk_to_er_pbr(d_rgba, m_rgba, opts.skin_rgb)
            } else if is_iris {
                let d_rgba = dif_img
                    .map(|d| d.sample_bilinear_norm(u, v))
                    .unwrap_or([0.75, 0.75, 0.75, 1.0]);
                let m_rgba = mask_img.map(|m| m.sample_bilinear_norm(u, v));
                iris_shpk_to_er_pbr(d_rgba, m_rgba, opts.iris_rgb)
            } else if is_hair {
                let m_rgba = mask_img.map(|m| m.sample_bilinear_norm(u, v));
                // Eyebrows & stubble (`_etc_`) are naturally slightly darker than crown hair
                let eff_hair_rgb = if is_face_etc_hair {
                    [
                        ((opts.hair_rgb[0] as f32) * 0.78) as u8,
                        ((opts.hair_rgb[1] as f32) * 0.78) as u8,
                        ((opts.hair_rgb[2] as f32) * 0.78) as u8,
                    ]
                } else {
                    opts.hair_rgb
                };
                hair_shpk_to_er_pbr(m_rgba, eff_hair_rgb)
            } else if use_dawntrail_mask {
                let mask_rgba = mask_img.unwrap().sample_bilinear_norm(u, v);
                let diff_lin = if let Some(d_tex) = dif_img {
                    let d_rgba = d_tex.sample_bilinear_norm(u, v);
                    [
                        srgb_to_linear(d_rgba[0]) * cs.diffuse[0],
                        srgb_to_linear(d_rgba[1]) * cs.diffuse[1],
                        srgb_to_linear(d_rgba[2]) * cs.diffuse[2],
                    ]
                } else {
                    cs.diffuse
                };
                dawntrail_mask_to_er_pbr(diff_lin, cs.roughness, cs.metalness, mask_rgba)
            } else {
                let (diff_lin, spec_lin, gloss_mod, ao_u8) = if let Some(d_tex) = dif_img {
                    let d_rgba = d_tex.sample_bilinear_norm(u, v);
                    let d_lin = [
                        srgb_to_linear(d_rgba[0]) * cs.diffuse[0],
                        srgb_to_linear(d_rgba[1]) * cs.diffuse[1],
                        srgb_to_linear(d_rgba[2]) * cs.diffuse[2],
                    ];
                    if let Some(s_tex) = spc_img {
                        let s_rgba = s_tex.sample_bilinear_norm(u, v);
                        let s_lum = 0.299 * s_rgba[0] + 0.587 * s_rgba[1] + 0.114 * s_rgba[2];
                        let ao = (s_lum.clamp(0.25, 1.0) * 255.0 + 0.5) as u8;
                        let s_lin = [
                            cs.specular[0] * s_rgba[0],
                            cs.specular[1] * s_rgba[1],
                            cs.specular[2] * s_rgba[2],
                        ];
                        (d_lin, s_lin, s_lum.clamp(0.5, 1.2), ao)
                    } else {
                        (d_lin, cs.specular, 1.0, 255u8)
                    }
                } else if let Some(m_tex) = mul_img {
                    // Weapon / gear Multi map (_m.tex): R = diffuse cavity/value, G = specular mask, B = gloss modulation
                    let m_rgba = m_tex.sample_bilinear_norm(u, v);
                    let cavity = m_rgba[0].clamp(0.15, 1.0);
                    let spec_mask = m_rgba[1];
                    let d_lin = [
                        cs.diffuse[0] * cavity,
                        cs.diffuse[1] * cavity,
                        cs.diffuse[2] * cavity,
                    ];
                    let s_lin = [
                        cs.specular[0] * spec_mask * (0.55 + 0.45 * cavity),
                        cs.specular[1] * spec_mask * (0.55 + 0.45 * cavity),
                        cs.specular[2] * spec_mask * (0.55 + 0.45 * cavity),
                    ];
                    let ao = (cavity.clamp(0.25, 1.0) * 255.0 + 0.5) as u8;
                    (d_lin, s_lin, (0.5 + m_rgba[2]).clamp(0.5, 1.5), ao)
                } else {
                    (cs.diffuse, cs.specular, 1.0, 255u8)
                };
                let (b, m, s) =
                    spec_gloss_to_er_pbr(diff_lin, spec_lin, cs.specular_power * gloss_mod);
                (b, m, s, ao_u8)
            };

            albedo_srgb_rgba[pi * 4] = base_srgb[0];
            albedo_srgb_rgba[pi * 4 + 1] = base_srgb[1];
            albedo_srgb_rgba[pi * 4 + 2] = base_srgb[2];
            albedo_srgb_rgba[pi * 4 + 3] = opacity_u8;

            metallic_r8[pi] = metal_u8;

            normal_er_rgba[pi * 4] = n_px[0];
            normal_er_rgba[pi * 4 + 1] = n_px[1];
            normal_er_rgba[pi * 4 + 2] = smooth_u8;
            normal_er_rgba[pi * 4 + 3] = ao_u8;
        }
    }

    Ok(BakedErTextures {
        width,
        height,
        has_alpha_cutout,
        albedo_srgb_rgba,
        metallic_r8,
        normal_er_rgba,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steel_blade_and_gold_tsuba_convert_to_bright_metallic_basecolor_not_black() {
        let (steel_rgb, steel_metal, steel_smooth) =
            spec_gloss_to_er_pbr([0.01, 0.01, 0.01], [1.32, 1.32, 1.32], 10.0);
        assert!(
            steel_rgb[0] >= 220 && steel_rgb[1] >= 220 && steel_rgb[2] >= 220,
            "steel must be bright silver, got {steel_rgb:?}"
        );
        assert!(steel_metal >= 210, "steel must be highly metallic, got {steel_metal}");
        assert!(steel_smooth >= 150, "polished steel must have high smoothness, got {steel_smooth}");

        let (cloth_rgb, cloth_metal, cloth_smooth) =
            spec_gloss_to_er_pbr([0.29, 0.02, 0.02], [0.01, 0.01, 0.01], 3.0);
        assert!(
            cloth_rgb[0] > 120 && cloth_rgb[0] > cloth_rgb[1] * 2,
            "crimson fabric must be rich red in sRGB, got {cloth_rgb:?}"
        );
        assert!(cloth_metal <= 20, "matte cloth must be non-metallic, got {cloth_metal}");
        assert!(cloth_smooth < steel_smooth, "matte cloth must be rougher than steel");
    }

    #[test]
    fn white_silk_sleeves_and_maroon_haori_cloth_stay_matte_dielectric() {
        // Myochin Haori Row[00] (white kimono sleeves): diff=(0.98,0.98,0.98), spec=(0.93,0.93,0.93), p=10
        let (white_rgb, white_metal, white_smooth) =
            spec_gloss_to_er_pbr([0.98, 0.98, 0.98], [0.93, 0.93, 0.93], 10.0);
        assert!(
            white_metal <= 5,
            "white silk sleeves must NOT become metallic chrome, got metallic={white_metal}"
        );
        assert!(
            white_smooth <= 65,
            "white silk sleeves must stay soft matte fabric (<=65/255), got {white_smooth}"
        );
        assert!(
            white_rgb[0] >= 210 && white_rgb[0] <= 238,
            "white silk sleeves should stay bright white without HDR clip, got {white_rgb:?}"
        );

        // Myochin Haori Row[14] (dark maroon coat): diff=(0.032,0.017,0.016), spec=(0.023,0.023,0.023), p=6
        let (_coat_rgb, coat_metal, coat_smooth) =
            spec_gloss_to_er_pbr([0.032, 0.017, 0.016], [0.023, 0.023, 0.023], 6.0);
        assert_eq!(coat_metal, 0, "haori cloth must be non-metallic");
        assert!(
            (25..=55).contains(&coat_smooth),
            "haori cloth smoothness must match vanilla ER BD_M_1360_n (~31..48), got {coat_smooth}"
        );

        // Myochin Haori Row[02] (gold plates): diff=(0.09,0.036,0.002), spec=(0.931,0.552,0.261), p=4
        let (gold_rgb, gold_metal, gold_smooth) =
            spec_gloss_to_er_pbr([0.09, 0.036, 0.002], [0.931, 0.552, 0.261], 4.0);
        assert!(gold_metal >= 220, "gold plates must stay metallic, got {gold_metal}");
        assert!(gold_rgb[0] > gold_rgb[1] && gold_rgb[1] > gold_rgb[2], "gold must keep warm hue, got {gold_rgb:?}");
        assert!((90..=165).contains(&gold_smooth), "gold smoothness must be lustrous metal, got {gold_smooth}");
    }

    #[test]
    fn dawntrail_character_shpk_mask_preserves_gold_metal_and_matte_crimson_cloth() {
        // Verified CN 7.x Lv100 Sakonji (`e0785`) Row[02] gold metal: diff=(0.81,0.43,0.16), rough=0.50, metal=1.0
        let (gold_rgb, gold_m, gold_s, gold_ao) =
            dawntrail_mask_to_er_pbr([0.81, 0.43, 0.16], 0.50, 1.0, [0.92, 0.45, 0.90, 1.0]);
        assert!(gold_m >= 250, "7.0 gold metalness must be ~255, got {gold_m}");
        assert!(gold_rgb[0] > gold_rgb[1] && gold_rgb[1] > gold_rgb[2], "7.0 gold must keep warm gold F0, got {gold_rgb:?}");
        assert!((120..=195).contains(&gold_s), "7.0 polished gold smoothness expected 120..195, got {gold_s}");
        assert!(gold_ao >= 220, "7.0 exposed AO expected >=220, got {gold_ao}");

        // Verified CN 7.x Lv100 Sakonji (`e0785`) Row[03] crimson cloth: diff=(0.16,0.00,0.00), rough=0.50, metal=0.0
        let (cloth_rgb, cloth_m, cloth_s, _cloth_ao) =
            dawntrail_mask_to_er_pbr([0.16, 0.00, 0.00], 0.50, 0.0, [0.85, 0.65, 0.85, 1.0]);
        assert_eq!(cloth_m, 0, "7.0 cloth must stay non-metallic");
        assert!(cloth_rgb[0] > 90 && cloth_rgb[1] < 10, "7.0 crimson cloth must stay deep red, got {cloth_rgb:?}");
        assert!((25..=65).contains(&cloth_s), "7.0 matte cloth smoothness expected 25..65, got {cloth_s}");
    }

    #[test]
    fn hair_and_iris_shpk_bake_stormblood_wol_chestnut_hair_and_steel_blue_iris() {
        let (hair_rgb, hair_m, hair_s, hair_ao) =
            hair_shpk_to_er_pbr(Some([0.65, 0.55, 0.20, 0.35]), DEFAULT_HAIR_CUSTOMIZE_RGB);
        assert_eq!(hair_m, 0, "hair must stay non-metallic");
        assert!(hair_rgb[0] > hair_rgb[1] && hair_rgb[1] >= hair_rgb[2], "warm chestnut hair must stay brown-reddish, got {hair_rgb:?}");
        assert!((40..=110).contains(&hair_s), "hair smoothness expected 40..110, got {hair_s}");
        assert!(hair_ao >= 160);

        // Iris pixel (`mask.b == 1.0`) tints cool grey-blue while sclera (`mask.b == 0.0`) stays neutral off-white
        let (iris_rgb, iris_m, iris_s, _) =
            iris_shpk_to_er_pbr([0.55, 0.55, 0.55, 1.0], Some([0.0, 0.25, 1.0, 1.0]), DEFAULT_IRIS_CUSTOMIZE_RGB);
        assert_eq!(iris_m, 0);
        assert!(iris_s >= 180, "wet cornea must stay glossy");
        assert!(iris_rgb[2] > iris_rgb[0] + 15, "iris must be cool steel grey-blue, got {iris_rgb:?}");

        let (sclera_rgb, _, _, _) =
            iris_shpk_to_er_pbr([0.65, 0.60, 0.58, 1.0], Some([0.0, 0.25, 0.0, 1.0]), DEFAULT_IRIS_CUSTOMIZE_RGB);
        assert!(sclera_rgb[0] >= 160 && sclera_rgb[1] >= 150 && sclera_rgb[2] >= 145, "sclera must remain natural off-white, got {sclera_rgb:?}");
    }
}
