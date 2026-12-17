//! CLI entry point for `ffxiv-mdl-reader`: reads local CN FFXIV SqPack read-only via `ironworks`,
//! parses `.mdl` + `.imc` + `.mtrl` + `.tex` (and optional `.sklb`), and writes an intermediate
//! conversion bundle into a caller-provided temporary/staging directory.

use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use ironworks::sqpack::{Install, SqPack};
use ironworks::Ironworks;

use crate::mdl::{parse_mdl, ParsedMdl};
use crate::mtrl::{parse_mtrl, resolve_imc_material_variant};
use crate::pbr::{
    bake_mtrl_textures_with_options, MaterialTintOptions, DEFAULT_HAIR_CUSTOMIZE_RGB,
    DEFAULT_IRIS_CUSTOMIZE_RGB, DEFAULT_SKIN_CUSTOMIZE_RGB,
};
use crate::tex::decode_tex_rgba8;

fn default_root() -> PathBuf {
    env::var_os("ERA_FFXIV_ROOT").map(PathBuf::from)
        .or_else(|| env::var_os("ProgramFiles(x86)").map(|base| PathBuf::from(base).join("上海数龙科技有限公司/最终幻想XIV")))
        .unwrap_or_default()
}

fn normalize_ffxiv_root(p: &Path) -> PathBuf {
    if p.join("sqpack").is_dir() {
        if let Some(parent) = p.parent() {
            return parent.to_path_buf();
        }
    }
    p.to_path_buf()
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

/// Resolve a material reference from `.mdl` (either relative like `/mt_w2201b0012_a.mtrl`,
/// `/mt_c0101e0377_top_a.mtrl`, or already-qualified `bgcommon/.../gar_b0_m0086_0a.mtrl`)
/// to its full SqPack path.
pub fn resolve_mtrl_sqpack_path(mdl_path: &str, mat_rel: &str, mat_variant: u8) -> Option<String> {
    resolve_mtrl_sqpack_path_with_skin(mdl_path, mat_rel, mat_variant, false)
}

/// Extended material resolver that optionally preserves FFXIV bare-skin submeshes
/// (`mt_c0101b0001_a.mtrl` / `mt_c0201b0001_a.mtrl`, used for `glv` fingers, `dwn` shins,
/// and `sho` split-toe feet on wooden geta sandals).
pub fn resolve_mtrl_sqpack_path_with_skin(
    mdl_path: &str,
    mat_rel: &str,
    mat_variant: u8,
    keep_skin_meshes: bool,
) -> Option<String> {
    let trimmed = mat_rel.trim_start_matches('/');
    if trimmed.contains("b0001_") && trimmed.starts_with("mt_c") {
        if !keep_skin_meshes {
            return None;
        }
        // Extract race code from `mt_c0101b0001_a.mtrl` -> `c0101`
        let race = trimmed.get(3..8).unwrap_or("c0101");
        return Some(format!(
            "chara/human/{race}/obj/body/b0001/material/v0001/{trimmed}"
        ));
    }
    // Housing/BG models (`bgcommon/...`) store full SqPack material paths directly
    if trimmed.contains('/') {
        return Some(trimmed.to_string());
    }
    // mdl_path is either:
    //   `chara/weapon/w2201/obj/body/b0012/model/w2201b0012.mdl` -> base `chara/weapon/w2201/obj/body/b0012`
    //   `chara/equipment/e0377/model/c0101e0377_top.mdl`        -> base `chara/equipment/e0377`
    //   `chara/monster/m0332/obj/body/b0001/model/m0332b0001.mdl` -> base `chara/monster/m0332/obj/body/b0001`
    let base = mdl_path.rsplit_once("/model/")?.0;
    Some(format!("{base}/material/v{mat_variant:04}/{trimmed}"))
}

/// Resolve an `.mdl` path with automatic FFXIV race fallback (`c0201` female -> `c0101` male
/// when a slot such as `e0377_glv` shares the Type A mesh in SqPack).
fn read_mdl_with_race_fallback(iw: &Ironworks, mdl_path: &str) -> Result<(String, Vec<u8>), String> {
    if let Ok(bytes) = iw.file::<Vec<u8>>(mdl_path) {
        return Ok((mdl_path.to_string(), bytes));
    }
    if mdl_path.contains("/c0201") {
        let fallback = mdl_path.replace("/c0201", "/c0101");
        if let Ok(bytes) = iw.file::<Vec<u8>>(&fallback) {
            return Ok((fallback, bytes));
        }
    }
    Err(format!("SqPack read '{mdl_path}': not found (including race fallback)"))
}

fn parse_rgb_triplet(s: &str) -> Result<[u8; 3], String> {
    let parts: Vec<&str> = s.split(',').collect();
    if parts.len() != 3 {
        return Err(format!("expected R,G,B triplet, got '{s}'"));
    }
    Ok([
        parts[0].trim().parse::<u8>().map_err(|e| format!("{e}"))?,
        parts[1].trim().parse::<u8>().map_err(|e| format!("{e}"))?,
        parts[2].trim().parse::<u8>().map_err(|e| format!("{e}"))?,
    ])
}

fn parse_cone_pair(s: &str) -> Result<(f32, f32), String> {
    let parts: Vec<&str> = s.split(',').collect();
    if parts.len() != 2 {
        return Err(format!("expected apex_y,slope pair, got '{s}'"));
    }
    Ok((
        parts[0].trim().parse::<f32>().map_err(|e| format!("{e}"))?,
        parts[1].trim().parse::<f32>().map_err(|e| format!("{e}"))?,
    ))
}

/// Clamp any vertex protruding above a conical hat inner ceiling `y_max(r) = apex_y - slope * sqrt(x^2 + z^2)`
/// smoothly onto the inner ceiling so crown hair NEVER pokes through a Jingasa cone while preserving 100%
/// of bangs, sideburns, and nape strands below the brim.
pub fn clamp_mdl_to_inner_cone(mdl: &mut ParsedMdl, apex_y: f32, slope: f32) -> usize {
    let mut clamped = 0usize;
    for mesh in &mut mdl.lod0_meshes {
        for v in &mut mesh.vertices {
            let r = (v.position[0] * v.position[0] + v.position[2] * v.position[2]).sqrt();
            let y_cap = apex_y - slope * r;
            if v.position[1] > y_cap {
                v.position[1] = y_cap;
                clamped += 1;
            }
        }
    }
    clamped
}

#[allow(clippy::too_many_arguments)]
fn export_bundle(
    iw: &Ironworks,
    mdl_path: &str,
    imc_path: Option<&str>,
    imc_part_idx: usize,
    variant_id: usize,
    sklb_path: Option<&str>,
    out_dir: &Path,
    prefix: &str,
    keep_skin_meshes: bool,
    tints: MaterialTintOptions,
    apply_shapes: &[String],
    hide_attrs: &[String],
    clip_cone: Option<(f32, f32)>,
) -> Result<ParsedMdl, String> {
    fs::create_dir_all(out_dir).map_err(|e| format!("create out_dir: {e}"))?;

    let (resolved_mdl_path, mdl_bytes) = read_mdl_with_race_fallback(iw, mdl_path)?;
    let mut parsed_mdl = parse_mdl(&mdl_bytes)?;
    for shp in apply_shapes {
        parsed_mdl.apply_shape(shp);
    }
    if !hide_attrs.is_empty() {
        let refs: Vec<&str> = hide_attrs.iter().map(String::as_str).collect();
        parsed_mdl.filter_hidden_attributes(&refs);
    }
    if let Some((apex_y, slope)) = clip_cone {
        clamp_mdl_to_inner_cone(&mut parsed_mdl, apex_y, slope);
    }

    let mat_variant = if let Some(ip) = imc_path {
        if let Ok(imc_bytes) = iw.file::<Vec<u8>>(ip) {
            resolve_imc_material_variant(&imc_bytes, imc_part_idx, variant_id)
        } else {
            variant_id.max(1) as u8
        }
    } else {
        variant_id.max(1) as u8
    };

    if let Some(sp) = sklb_path {
        let sklb_bytes = iw
            .file::<Vec<u8>>(sp)
            .map_err(|e| format!("SqPack read sklb '{sp}': {e}"))?;
        fs::write(out_dir.join(format!("{prefix}_skeleton.sklb")), &sklb_bytes)
            .map_err(|e| format!("write sklb: {e}"))?;
    }

    let mut mesh_entries_json = Vec::new();
    for (mi, mesh) in parsed_mdl.lod0_meshes.iter().enumerate() {
        if mesh.indices.is_empty() {
            continue;
        }
        let Some(mtrl_path) = resolve_mtrl_sqpack_path_with_skin(
            &resolved_mdl_path,
            &mesh.material_name,
            mat_variant,
            keep_skin_meshes,
        ) else {
            // Bare FFXIV neck/body skin patch skipped cleanly when keep_skin_meshes == false
            continue;
        };

        let (mtrl_bytes, effective_mtrl_path) = match iw.file::<Vec<u8>>(&mtrl_path) {
            Ok(b) => (b, mtrl_path.clone()),
            Err(_) => {
                // FFXIV face materials omit the `vXXXX/` subdir (`.../material/mt_c0101f0007_fac_a.mtrl`),
                // and Type B `c0201` slots may fall back to `c0101`.
                let v_seg = format!("/material/v{mat_variant:04}/");
                let no_v = mtrl_path.replace(&v_seg, "/material/");
                if no_v != mtrl_path {
                    if let Ok(b) = iw.file::<Vec<u8>>(&no_v) {
                        (b, no_v)
                    } else if mtrl_path.contains("/c0201") {
                        let fb = mtrl_path.replace("/c0201", "/c0101");
                        let b = iw
                            .file::<Vec<u8>>(&fb)
                            .map_err(|e| format!("SqPack read '{mtrl_path}' (fallback '{fb}'): {e}"))?;
                        (b, fb)
                    } else {
                        return Err(format!("SqPack read '{mtrl_path}' (and '{no_v}'): not found"));
                    }
                } else if mtrl_path.contains("/c0201") {
                    let fb = mtrl_path.replace("/c0201", "/c0101");
                    let b = iw
                        .file::<Vec<u8>>(&fb)
                        .map_err(|e| format!("SqPack read '{mtrl_path}' (fallback '{fb}'): {e}"))?;
                    (b, fb)
                } else {
                    return Err(format!("SqPack read '{mtrl_path}': not found"));
                }
            }
        };
        let mtrl = parse_mtrl(&mtrl_bytes)?;
        if mtrl.is_occlusion_shader() {
            continue;
        }

        let mut decoded_texs = Vec::new();
        for tp in &mtrl.texture_paths {
            let tbytes = iw
                .file::<Vec<u8>>(tp)
                .map_err(|e| format!("SqPack read '{tp}': {e}"))?;
            let img = decode_tex_rgba8(&tbytes)?;
            decoded_texs.push((tp.clone(), img));
        }
        let baked = bake_mtrl_textures_with_options(&mtrl, &decoded_texs, tints)?;
        let _ = effective_mtrl_path;

        let a_file = format!("{prefix}_m{mi}_a.bin");
        let m_file = format!("{prefix}_m{mi}_m.bin");
        let n_file = format!("{prefix}_m{mi}_n.bin");
        fs::write(out_dir.join(&a_file), &baked.albedo_srgb_rgba).map_err(|e| e.to_string())?;
        fs::write(out_dir.join(&m_file), &baked.metallic_r8).map_err(|e| e.to_string())?;
        fs::write(out_dir.join(&n_file), &baked.normal_er_rgba).map_err(|e| e.to_string())?;

        // Write tight binary mesh file:
        // Header: u32 vtx_cnt, u32 idx_cnt
        // Per vertex (120 bytes LE):
        //   pos: 3*f32 (12B), nrm: 3*f32 (12B), tan: 4*f32 (16B), col: 4*f32 (16B),
        //   uv0: 2*f32 (8B), uv1: 2*f32 (8B), bone_idx: 8*u16 (16B), bone_wgt: 8*f32 (32B)
        // Indices: idx_cnt * u16
        let mesh_bin_name = format!("{prefix}_m{mi}_geom.bin");
        let mut gbuf = Vec::with_capacity(8 + mesh.vertices.len() * 120 + mesh.indices.len() * 2);
        gbuf.extend_from_slice(&(mesh.vertices.len() as u32).to_le_bytes());
        gbuf.extend_from_slice(&(mesh.indices.len() as u32).to_le_bytes());
        for v in &mesh.vertices {
            for f in v.position { gbuf.extend_from_slice(&f.to_le_bytes()); }
            for f in v.normal { gbuf.extend_from_slice(&f.to_le_bytes()); }
            for f in v.tangent { gbuf.extend_from_slice(&f.to_le_bytes()); }
            for f in v.color { gbuf.extend_from_slice(&f.to_le_bytes()); }
            for f in v.uv0 { gbuf.extend_from_slice(&f.to_le_bytes()); }
            for f in v.uv1 { gbuf.extend_from_slice(&f.to_le_bytes()); }
            for bi in v.bone_indices { gbuf.extend_from_slice(&bi.to_le_bytes()); }
            for bw in v.bone_weights { gbuf.extend_from_slice(&bw.to_le_bytes()); }
        }
        for &idx in &mesh.indices {
            gbuf.extend_from_slice(&idx.to_le_bytes());
        }
        fs::write(out_dir.join(&mesh_bin_name), &gbuf).map_err(|e| e.to_string())?;

        mesh_entries_json.push(format!(
            "    {{\"meshIndex\": {mi}, \"mtrlPath\": \"{}\", \"doubleSided\": {}, \"alphaCutout\": {}, \"texWidth\": {}, \"texHeight\": {}, \"vertexCount\": {}, \"indexCount\": {}, \"geomFile\": \"{}\", \"albedoFile\": \"{}\", \"metallicFile\": \"{}\", \"normalFile\": \"{}\"}}",
            json_escape(&mtrl_path),
            mtrl.is_double_sided(),
            baked.has_alpha_cutout,
            baked.width,
            baked.height,
            mesh.vertices.len(),
            mesh.indices.len(),
            json_escape(&mesh_bin_name),
            json_escape(&a_file),
            json_escape(&m_file),
            json_escape(&n_file),
        ));
    }

    let bones_json: Vec<String> = parsed_mdl
        .bone_names
        .iter()
        .map(|b| format!("\"{}\"", json_escape(b)))
        .collect();
    let sklb_field = if sklb_path.is_some() {
        format!("\"{}_skeleton.sklb\"", json_escape(prefix))
    } else {
        "null".to_string()
    };

    let manifest = format!(
        "{{\n  \"mdlPath\": \"{}\",\n  \"mdlVersion\": \"0x{:08X}\",\n  \"matVariant\": {},\n  \"sklbFile\": {},\n  \"bones\": [{}],\n  \"meshes\": [\n{}\n  ]\n}}\n",
        json_escape(&resolved_mdl_path),
        parsed_mdl.version,
        mat_variant,
        sklb_field,
        bones_json.join(", "),
        mesh_entries_json.join(",\n"),
    );
    let mut mf = fs::File::create(out_dir.join(format!("{prefix}_manifest.json")))
        .map_err(|e| e.to_string())?;
    mf.write_all(manifest.as_bytes()).map_err(|e| e.to_string())?;

    Ok(parsed_mdl)
}

pub fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut ffxiv_root = default_root();
    let mut mdl_path = String::new();
    let mut imc_path: Option<String> = None;
    let mut imc_part_idx = 0usize;
    let mut variant_id = 1usize;
    let mut sklb_path: Option<String> = None;
    let mut out_dir = PathBuf::new();
    let mut prefix = String::from("item");
    let mut keep_skin_meshes = false;
    let mut tints = MaterialTintOptions {
        skin_rgb: DEFAULT_SKIN_CUSTOMIZE_RGB,
        hair_rgb: DEFAULT_HAIR_CUSTOMIZE_RGB,
        iris_rgb: DEFAULT_IRIS_CUSTOMIZE_RGB,
    };
    let mut apply_shapes: Vec<String> = Vec::new();
    let mut hide_attrs: Vec<String> = Vec::new();
    let mut clip_cone: Option<(f32, f32)> = None;
    let mut extract_files: Vec<(String, PathBuf)> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--ffxiv-root" => { i += 1; ffxiv_root = PathBuf::from(&args[i]); }
            "--mdl" => { i += 1; mdl_path = args[i].clone(); }
            "--imc" => { i += 1; imc_path = Some(args[i].clone()); }
            "--imc-part" => { i += 1; imc_part_idx = args[i].parse().map_err(|e| format!("{e}"))?; }
            "--variant" => { i += 1; variant_id = args[i].parse().map_err(|e| format!("{e}"))?; }
            "--sklb" => { i += 1; sklb_path = Some(args[i].clone()); }
            "--out-dir" => { i += 1; out_dir = PathBuf::from(&args[i]); }
            "--prefix" => { i += 1; prefix = args[i].clone(); }
            "--keep-skin-meshes" => { keep_skin_meshes = true; }
            "--skin-rgb" => { i += 1; tints.skin_rgb = parse_rgb_triplet(&args[i])?; }
            "--hair-rgb" => { i += 1; tints.hair_rgb = parse_rgb_triplet(&args[i])?; }
            "--iris-rgb" => { i += 1; tints.iris_rgb = parse_rgb_triplet(&args[i])?; }
            "--apply-shape" => { i += 1; apply_shapes.push(args[i].clone()); }
            "--hide-attr" => { i += 1; hide_attrs.push(args[i].clone()); }
            "--clip-cone" => { i += 1; clip_cone = Some(parse_cone_pair(&args[i])?); }
            "--extract" => {
                i += 1;
                let (src, dst) = args[i]
                    .split_once('=')
                    .ok_or_else(|| format!("expected --extract <sqpack_path>=<out_path>, got '{}'", args[i]))?;
                extract_files.push((src.to_string(), PathBuf::from(dst)));
            }
            other => return Err(format!("unknown arg '{other}'")),
        }
        i += 1;
    }

    if !extract_files.is_empty() && mdl_path.is_empty() {
        let root = normalize_ffxiv_root(&ffxiv_root);
        let iw = Ironworks::new().with_resource(SqPack::new(Install::at(&root)));
        for (src, dst) in &extract_files {
            let bytes = iw
                .file::<Vec<u8>>(src)
                .map_err(|e| format!("SqPack read '{src}': {e}"))?;
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("create parent dir: {e}"))?;
            }
            fs::write(dst, &bytes).map_err(|e| format!("write '{}': {e}", dst.display()))?;
            println!("[OK] Extracted '{src}' ({} B) -> {}", bytes.len(), dst.display());
        }
        return Ok(());
    }

    if mdl_path.is_empty() || out_dir.as_os_str().is_empty() {
        return Err("Usage: ffxiv-mdl-reader --mdl <sqpack_mdl> --out-dir <dir> [--prefix <p>] [--ffxiv-root <dir>] [--imc <sqpack_imc> --imc-part <idx>] [--variant <v>] [--sklb <sqpack_sklb>] [--keep-skin-meshes] [--skin-rgb R,G,B] [--hair-rgb R,G,B] [--iris-rgb R,G,B] [--apply-shape <name>] [--hide-attr <name>] [--clip-cone apex_y,slope] | --extract <sqpack>=<out>".to_string());
    }

    let root = normalize_ffxiv_root(&ffxiv_root);
    let iw = Ironworks::new().with_resource(SqPack::new(Install::at(&root)));
    for (src, dst) in &extract_files {
        let bytes = iw
            .file::<Vec<u8>>(src)
            .map_err(|e| format!("SqPack read '{src}': {e}"))?;
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("create parent dir: {e}"))?;
        }
        fs::write(dst, &bytes).map_err(|e| format!("write '{}': {e}", dst.display()))?;
    }
    let parsed = export_bundle(
        &iw,
        &mdl_path,
        imc_path.as_deref(),
        imc_part_idx,
        variant_id,
        sklb_path.as_deref(),
        &out_dir,
        &prefix,
        keep_skin_meshes,
        tints,
        &apply_shapes,
        &hide_attrs,
        clip_cone,
    )?;
    println!(
        "[OK] Exported '{}' (ver=0x{:08X}, bones={}, lod0_meshes={}) -> {}",
        mdl_path,
        parsed.version,
        parsed.bone_names.len(),
        parsed.lod0_meshes.len(),
        out_dir.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pbr::bake_mtrl_textures;

    #[test]
    fn resolves_mtrl_paths_and_supports_opt_in_ffxiv_skin_meshes() {
        assert_eq!(
            resolve_mtrl_sqpack_path(
                "chara/weapon/w2201/obj/body/b0012/model/w2201b0012.mdl",
                "/mt_w2201b0012_a.mtrl",
                1
            ),
            Some("chara/weapon/w2201/obj/body/b0012/material/v0001/mt_w2201b0012_a.mtrl".to_string())
        );
        assert_eq!(
            resolve_mtrl_sqpack_path(
                "chara/equipment/e0377/model/c0101e0377_top.mdl",
                "/mt_c0101e0377_top_a.mtrl",
                1
            ),
            Some("chara/equipment/e0377/material/v0001/mt_c0101e0377_top_a.mtrl".to_string())
        );
        assert_eq!(
            resolve_mtrl_sqpack_path(
                "chara/equipment/e0377/model/c0101e0377_top.mdl",
                "/mt_c0101b0001_a.mtrl",
                1
            ),
            None
        );
        assert_eq!(
            resolve_mtrl_sqpack_path_with_skin(
                "chara/equipment/e0377/model/c0101e0377_dwn.mdl",
                "/mt_c0101b0001_a.mtrl",
                1,
                true
            ),
            Some("chara/human/c0101/obj/body/b0001/material/v0001/mt_c0101b0001_a.mtrl".to_string())
        );
        assert_eq!(
            resolve_mtrl_sqpack_path(
                "bgcommon/hou/outdoor/general/0086/bgparts/gar_b0_m0086.mdl",
                "bgcommon/hou/outdoor/general/0086/material/gar_b0_m0086_0a.mtrl",
                1
            ),
            Some("bgcommon/hou/outdoor/general/0086/material/gar_b0_m0086_0a.mtrl".to_string())
        );
    }

    #[test]
    fn local_sqpack_smoke_parses_kikuichimonji_and_myochin_haori_lod0() {
        let root = normalize_ffxiv_root(&default_root());
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let iw = Ironworks::new().with_resource(SqPack::new(Install::at(&root)));
        let kat_bytes = iw
            .file::<Vec<u8>>("chara/weapon/w2201/obj/body/b0012/model/w2201b0012.mdl")
            .expect("read w2201b0012.mdl");
        let kat = parse_mdl(&kat_bytes).expect("parse w2201b0012.mdl");
        assert_eq!(kat.version, 0x0100_0006);
        assert_eq!(kat.lod0_meshes.len(), 1);
        assert_eq!(kat.lod0_meshes[0].vertices.len(), 624);
        assert_eq!(kat.lod0_meshes[0].indices.len(), 1782);

        let top_bytes = iw
            .file::<Vec<u8>>("chara/equipment/e0377/model/c0101e0377_top.mdl")
            .expect("read c0101e0377_top.mdl");
        let top = parse_mdl(&top_bytes).expect("parse c0101e0377_top.mdl");
        assert_eq!(top.version, 0x0100_0006);
        assert_eq!(top.bone_names.len(), 39);
        assert_eq!(top.lod0_meshes.len(), 2);
        assert_eq!(top.lod0_meshes[0].vertices.len(), 2374);
        for v in &top.lod0_meshes[0].vertices {
            assert!(v.position.iter().all(|x| x.is_finite()));
            let wsum: f32 = v.bone_weights.iter().sum();
            assert!((wsum - 1.0).abs() < 0.02, "unexpected weight sum {wsum}");
        }
    }

    #[test]
    fn local_sqpack_smoke_parses_70_character_shpk_and_striking_dummy() {
        let root = normalize_ffxiv_root(&default_root());
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let iw = Ironworks::new().with_resource(SqPack::new(Install::at(&root)));
        // 1. Dawntrail 7.0 Lv100 Sakonji (`e0785`, `character.shpk` + `_norm.tex` + `_mask.tex` + `_id.tex`)
        let mtrl_70_bytes = iw
            .file::<Vec<u8>>("chara/equipment/e0785/material/v0001/mt_c0101e0785_top_a.mtrl")
            .expect("read e0785_top_a.mtrl");
        let mtrl_70 = parse_mtrl(&mtrl_70_bytes).expect("parse e0785_top_a.mtrl");
        assert!(mtrl_70.is_dawntrail_character_pbr());
        assert_eq!(mtrl_70.color_set_rows.len(), 32);
        assert!(mtrl_70.color_set_rows[2].metalness > 0.9, "Row[02] gold must have metalness=1.0");
        assert!(mtrl_70.color_set_rows[3].metalness < 0.1, "Row[03] cloth must have metalness=0.0");
        let mut texs_70 = Vec::new();
        for tp in &mtrl_70.texture_paths {
            let tb = iw.file::<Vec<u8>>(tp).expect("read 7.0 tex");
            texs_70.push((tp.clone(), decode_tex_rgba8(&tb).expect("decode 7.0 tex")));
        }
        let baked_70 = bake_mtrl_textures(&mtrl_70, &texs_70).expect("bake 7.0 character.shpk");
        assert_eq!((baked_70.width, baked_70.height), (1024, 2048));
        assert!(baked_70.metallic_r8.iter().any(|&m| m > 200), "7.0 baked metallic map must contain metal pixels");

        // 2. FFXIV Oriental Striking Dummy (`gar_b0_m0086.mdl`) & Classic Striking Dummy (`gar_b0_m0044.mdl`)
        for (mdl_p, mtrl_p) in [
            ("bgcommon/hou/outdoor/general/0086/bgparts/gar_b0_m0086.mdl", "bgcommon/hou/outdoor/general/0086/material/gar_b0_m0086_0a.mtrl"),
            ("bgcommon/hou/outdoor/general/0044/bgparts/gar_b0_m0044.mdl", "bgcommon/hou/outdoor/general/0044/material/gar_b0_m0044_0a.mtrl"),
        ] {
            let mb = iw.file::<Vec<u8>>(mdl_p).expect("read dummy mdl");
            let mdl = parse_mdl(&mb).expect("parse dummy mdl");
            assert!(!mdl.lod0_meshes.is_empty());
            let mtb = iw.file::<Vec<u8>>(mtrl_p).expect("read dummy mtrl");
            let mt = parse_mtrl(&mtb).expect("parse dummy mtrl");
            let mut dtexs = Vec::new();
            for tp in &mt.texture_paths {
                let tb = iw.file::<Vec<u8>>(tp).expect("read dummy tex");
                dtexs.push((tp.clone(), decode_tex_rgba8(&tb).expect("decode dummy tex")));
            }
            let baked = bake_mtrl_textures(&mt, &dtexs).expect("bake dummy textures");
            assert!(baked.width >= 256 && baked.height >= 256);
        }
    }

    #[test]
    fn local_sqpack_smoke_parses_stormblood_wol_face_f0007_and_hair_h0149() {
        let root = normalize_ffxiv_root(&default_root());
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let iw = Ironworks::new().with_resource(SqPack::new(Install::at(&root)));

        // Stormblood 4.0 Samurai WoL Midlander stubble face (`c0101f0007`, Dawntrail v6 fmt=17 8-bone weights)
        let f_bytes = iw
            .file::<Vec<u8>>("chara/human/c0101/obj/face/f0007/model/c0101f0007_fac.mdl")
            .expect("read c0101f0007_fac.mdl");
        let mut face = parse_mdl(&f_bytes).expect("parse c0101f0007_fac.mdl");
        assert_eq!(face.version, 0x0100_0006);
        assert_eq!(face.lod0_meshes.len(), 5);
        face.filter_hidden_attributes(&["atr_fv_a", "atr_fv_b", "atr_fv_c", "atr_fv_d", "atr_fv_e", "atr_fv_f", "atr_fv_g"]);
        assert!(face.lod0_meshes[0].indices.len() > 8000, "base face + ears must remain");
        assert_eq!(face.lod0_meshes[1].indices.len(), 960, "irises must remain intact");
        assert!(face.lod0_meshes[2].indices.len() > 2000, "3D brows + stubble must remain intact");
        assert_eq!(face.lod0_meshes[3].indices.len(), 0, "tribal cheek tattoos (etc_b) must be filtered out");
        for v in &face.lod0_meshes[0].vertices {
            let wsum: f32 = v.bone_weights.iter().sum();
            assert!((wsum - 1.0).abs() < 0.02, "fmt17 face bone weight sum drifted: {wsum}");
        }

        // Stormblood 4.0 Samurai WoL swept-bangs hair (`c0101h0149`) + `shp_hib` + Jingasa inner-cone clamp
        let h_bytes = iw
            .file::<Vec<u8>>("chara/human/c0101/obj/hair/h0149/model/c0101h0149_hir.mdl")
            .expect("read c0101h0149_hir.mdl");
        let mut hair = parse_mdl(&h_bytes).expect("parse c0101h0149_hir.mdl");
        assert!(hair.apply_shape("shp_hib"), "h0149 must contain shp_hib hat morph");
        let clamped = clamp_mdl_to_inner_cone(&mut hair, 1.766, 0.45);
        assert!(clamped > 0, "cone clamp should tuck upper crown vertices under Jingasa");
        for v in &hair.lod0_meshes[0].vertices {
            let r = (v.position[0] * v.position[0] + v.position[2] * v.position[2]).sqrt();
            assert!(v.position[1] <= 1.766 - 0.45 * r + 1e-5, "hair vertex still pokes above Jingasa inner cone");
        }
    }
}
