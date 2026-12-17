use crate::{havok, mdl, read, write_new, Result};
use glam::{Mat3, Mat4, Vec3};
use ironworks::Ironworks;
use std::{collections::BTreeMap, path::Path};
type Skin = BTreeMap<String, Mat4>;

pub fn dummy(path: &Path, id: u32) -> Result<Mat4> {
    let raw = std::fs::read_to_string(path).map_err(|e| e.to_string())?;
    let line = raw
        .lines()
        .find(|l| l.starts_with(&format!("{id}\t")))
        .ok_or_else(|| format!("missing dummy {id}"))?;
    let vs: Vec<f32> = line
        .split('\t')
        .skip(3)
        .map(|s| s.parse().map_err(|_| "invalid dummy".to_owned()))
        .collect::<Result<_>>()?;
    if vs.len() != 9 {
        return Err("invalid dummy length".into());
    }
    let f = Vec3::from_slice(&vs[3..]).normalize();
    let r = Vec3::from_slice(&vs[6..]).cross(f).normalize();
    let rotation = Mat3::from_cols(r, f.cross(r), f);
    if !rotation.is_finite() {
        return Err("degenerate dummy".into());
    }
    Ok(Mat4::from_mat3_translation(rotation, Vec3::from_slice(&vs)))
}

fn skin(
    skel: &havok::ParsedSkeleton,
    pap: &havok::ParsedPap,
    index: usize,
    name: &str,
) -> Result<Skin> {
    let clip = pap
        .clips
        .get(index)
        .filter(|c| c.name == name)
        .ok_or_else(|| format!("missing {name} at {index}"))?;
    let pose = skel.compute_model_transforms(&clip.sample_pose(skel, 0., false));
    let rest = skel.compute_model_transforms(&skel.reference_pose);
    let mut skin = Skin::new();
    for ((n, a), b) in skel.bone_names.iter().zip(pose).zip(rest) {
        let r = a.rotation * b.rotation.inverse();
        skin.insert(
            n.clone(),
            Mat4::from_rotation_translation(r, a.translation - r * b.translation),
        );
    }
    skin.insert(
        "j_ex_parts_hane".into(),
        *skin.get("n_page_r").ok_or("missing n_page_r")?,
    );
    Ok(skin)
}
fn matrices(skin: &Skin) -> Result<String> {
    let mut pairs = Vec::new();
    for (name, m) in skin {
        if !m.is_finite() || !name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_') {
            return Err("invalid book bone".into());
        }
        pairs.push(format!(r#""{name}":{:?}"#, m.transpose().to_cols_array()));
    }
    Ok(format!("{{{}}}", pairs.join(",")))
}

pub fn build(iw: &Ironworks, out: &Path, dummy_path: &Path) -> Result<()> {
    let skel = havok::parse_sklb(&read(
        iw,
        "chara/weapon/w1753/skeleton/base/b0001/skl_w1753b0001.sklb",
    )?)?;
    let pap = crate::pipeline::ordered_pap(&read(
        iw,
        "chara/weapon/w1753/animation/a0001/wp_common/resident/weapon.pap",
    )?)?;
    let open = skin(&skel, &pap, 5, "cbbw_id0")?;
    let closed = skin(&skel, &pap, 8, "cbnw_id0")?;
    let bytes = read(iw, "chara/weapon/w1753/obj/body/b0001/model/w1753b0001.mdl")?;
    let book = ffxiv_mdl_reader::mdl::parse_mdl(&bytes)?;
    let scale = 0.9008;
    let (s, c) = 12_f32.to_radians().sin_cos();
    let rot = Mat3::from_cols(Vec3::new(0., -c, -s), Vec3::X, Vec3::new(0., s, -c)) * scale;
    let mut min = Vec3::splat(f32::INFINITY);
    let mut max = -min;
    for v in book.lod0_meshes.iter().flat_map(|m| &m.vertices) {
        let p = Vec3::from_array(v.position);
        let mut q = Vec3::ZERO;
        let mut sum = 0.;
        for (i, w) in v.bone_indices.into_iter().zip(v.bone_weights) {
            if w <= 1e-6 {
                continue;
            }
            let b = book
                .bone_names
                .get(i as usize)
                .ok_or("bad book bone index")?;
            q += closed.get(b).unwrap_or(&Mat4::IDENTITY).transform_point3(p) * w;
            sum += w;
        }
        let pt = rot * if sum > 1e-6 { q / sum } else { p };
        min = min.min(pt);
        max = max.max(pt);
    }
    let shift = Vec3::new(0.190 - min.x, 1.060 - max.y, -0.080 - (min.z + max.z) * 0.5);
    let folded = dummy(dummy_path, 30)?.inverse() * Mat4::from_mat3_translation(rot, shift);
    if !folded.is_finite() {
        return Err("invalid book bounds".into());
    }
    let spread = Mat4::from_scale(Vec3::new(scale, -scale, scale));
    let table = 76 + 136 * mdl::u16_le(&bytes, 12)? as usize;
    let header = table + mdl::u32_le(&bytes, table - 4)? as usize;
    let mut eids = Vec::new();
    for i in 0..mdl::u16_le(&bytes, header + 24)? as usize {
        let pos = header + 56 + i * 32;
        let id = mdl::u32_le(&bytes, pos)?;
        let p = Vec3::new(
            mdl::f32_le(&bytes, pos + 8)?,
            mdl::f32_le(&bytes, pos + 12)?,
            mdl::f32_le(&bytes, pos + 16)?,
        );
        let pt = spread.transform_point3(p).to_array();
        eids.push(format!(
            r#"{{"id":{id},"position":{pt:?},"forward":[0,0,1],"upward":[-1,0,0]}}"#
        ));
    }
    let json = format!(
        r#"{{"scale":{scale},"openBoneMatrices":{},"closedBoneMatrices":{},"openTransform":{:?},"closedTransform":{:?},"openDummies":[{}]}}"#,
        matrices(&open)?,
        matrices(&closed)?,
        spread.transpose().to_cols_array(),
        folded.transpose().to_cols_array(),
        eids.join(",")
    );
    write_new(out, json.as_bytes())
}
