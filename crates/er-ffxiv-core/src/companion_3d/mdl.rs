//! Pure-Rust FFXIV `.mdl` v5 (`0x01000005`) & Dawntrail v6 (`0x01000006`) LOD0 parser
//! for runtime 3D companion rendering (zero external tools, read-only SqPack data).

use glam::Vec3;

#[derive(Debug, Clone)]
pub struct CompanionMdlVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub tangent: [f32; 4],
    pub color: [f32; 4],
    pub uv0: [f32; 2],
    /// Global bone indices into `ParsedCompanionMdl::bone_names` (4-bone skinning).
    pub bone_indices: [u16; 4],
    pub bone_weights: [f32; 4],
}

#[derive(Debug, Clone)]
pub struct CompanionMdlMesh {
    pub material_index: usize,
    pub material_name: String,
    pub vertices: Vec<CompanionMdlVertex>,
    pub indices: Vec<u16>,
}

#[derive(Debug, Clone)]
pub struct ParsedCompanionMdl {
    pub version: u32,
    pub material_names: Vec<String>,
    pub bone_names: Vec<String>,
    pub lod0_meshes: Vec<CompanionMdlMesh>,
}

#[derive(Debug, Clone, Copy)]
struct VertexElem {
    stream: u8,
    offset: u8,
    format: u8,
    usage: u8,
    usage_index: u8,
}

#[inline]
pub(crate) fn u16_le(b: &[u8], o: usize) -> Result<u16, String> {
    let s = b
        .get(o..o + 2)
        .ok_or_else(|| format!("EOF reading u16 at 0x{o:X}"))?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

#[inline]
pub(crate) fn u32_le(b: &[u8], o: usize) -> Result<u32, String> {
    let s = b
        .get(o..o + 4)
        .ok_or_else(|| format!("EOF reading u32 at 0x{o:X}"))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[inline]
pub(crate) fn f32_le(b: &[u8], o: usize) -> Result<f32, String> {
    Ok(f32::from_bits(u32_le(b, o)?))
}

/// Exact IEEE-754 binary16 -> binary32 conversion.
#[inline]
pub fn f16_to_f32(bits: u16) -> f32 {
    let sign = ((bits & 0x8000) as u32) << 16;
    let exp = ((bits >> 10) & 0x1F) as u32;
    let mant = (bits & 0x03FF) as u32;
    if exp == 0 {
        if mant == 0 {
            f32::from_bits(sign)
        } else {
            let val = (mant as f32) * (1.0 / 16_777_216.0);
            if sign != 0 { -val } else { val }
        }
    } else if exp == 31 {
        f32::from_bits(sign | 0x7F80_0000 | (mant << 13))
    } else {
        f32::from_bits(sign | ((exp + 112) << 23) | (mant << 13))
    }
}

fn read_cstr(buf: &[u8], rel_off: usize) -> String {
    if rel_off >= buf.len() {
        return String::new();
    }
    let slice = &buf[rel_off..];
    let end = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).into_owned()
}

fn parse_v6_bone_tables(
    raw: &[u8],
    pos: usize,
    table_count: usize,
    total_u16_count: usize,
) -> Result<(Vec<Vec<u16>>, usize), String> {
    let mut tables = Vec::with_capacity(table_count);
    for ti in 0..table_count {
        let hdr_pos = pos + ti * 4;
        let off_words = u16_le(raw, hdr_pos)? as usize;
        let cnt = u16_le(raw, hdr_pos + 2)? as usize;
        let data_pos = hdr_pos + off_words * 4;
        let mut tbl = Vec::with_capacity(cnt);
        for k in 0..cnt {
            tbl.push(u16_le(raw, data_pos + k * 2)?);
        }
        tables.push(tbl);
    }
    let next_pos = pos + table_count * 4 + total_u16_count * 2;
    if next_pos > raw.len() {
        return Err(format!("v6 bone tables exceed buffer ({next_pos} > {})", raw.len()));
    }
    Ok((tables, next_pos))
}

fn orthonormal_fallback_tangent(n: [f32; 3]) -> [f32; 4] {
    let nv = Vec3::from_array(n).normalize_or(Vec3::Y);
    let up = if nv.y.abs() < 0.9 { Vec3::Y } else { Vec3::X };
    let t = up.cross(nv).normalize_or(Vec3::X);
    [t.x, t.y, t.z, 1.0]
}

fn read_vec4_attr(raw: &[u8], off: usize, fmt: u8) -> Result<[f32; 4], String> {
    match fmt {
        1 => Ok([f32_le(raw, off)?, 0.0, 0.0, 0.0]),
        2 => Ok([f32_le(raw, off)?, f32_le(raw, off + 4)?, f32_le(raw, off + 8)?, 1.0]),
        3 => Ok([
            f32_le(raw, off)?,
            f32_le(raw, off + 4)?,
            f32_le(raw, off + 8)?,
            f32_le(raw, off + 12)?,
        ]),
        5 | 8 => {
            let s = raw
                .get(off..off + 4)
                .ok_or_else(|| format!("EOF attr u8x4 at 0x{off:X}"))?;
            Ok([
                s[0] as f32 / 255.0,
                s[1] as f32 / 255.0,
                s[2] as f32 / 255.0,
                s[3] as f32 / 255.0,
            ])
        }
        9 => {
            let s = raw
                .get(off..off + 4)
                .ok_or_else(|| format!("EOF attr i8x4 at 0x{off:X}"))?;
            Ok([
                (s[0] as i8 as f32 / 127.0).clamp(-1.0, 1.0),
                (s[1] as i8 as f32 / 127.0).clamp(-1.0, 1.0),
                (s[2] as i8 as f32 / 127.0).clamp(-1.0, 1.0),
                (s[3] as i8 as f32 / 127.0).clamp(-1.0, 1.0),
            ])
        }
        13 => Ok([
            f16_to_f32(u16_le(raw, off)?),
            f16_to_f32(u16_le(raw, off + 2)?),
            0.0,
            0.0,
        ]),
        14 | 15 => Ok([
            f16_to_f32(u16_le(raw, off)?),
            f16_to_f32(u16_le(raw, off + 2)?),
            f16_to_f32(u16_le(raw, off + 4)?),
            f16_to_f32(u16_le(raw, off + 6)?),
        ]),
        other => Err(format!("unsupported MDL vertex element format {other}")),
    }
}

#[derive(Clone, Copy)]
struct RawMeshHdr {
    vtx_cnt: usize,
    idx_cnt: usize,
    mat_idx: usize,
    bone_tbl_idx: usize,
    start_idx: usize,
    vb_off: [usize; 3],
    vb_stride: [usize; 3],
    stream_cnt: usize,
}

fn decode_lod0_mesh(
    raw: &[u8],
    vertex_offset_lod0: usize,
    index_offset_lod0: usize,
    rm: RawMeshHdr,
    elems: &[VertexElem],
    bone_tbl: &[u16],
    material_name: String,
) -> Result<CompanionMdlMesh, String> {
    let mut vertices = Vec::with_capacity(rm.vtx_cnt);
    for vi in 0..rm.vtx_cnt {
        let mut v = CompanionMdlVertex {
            position: [0.0; 3],
            normal: [0.0, 1.0, 0.0],
            tangent: [1.0, 0.0, 0.0, 1.0],
            color: [1.0, 1.0, 1.0, 1.0],
            uv0: [0.0; 2],
            bone_indices: [0; 4],
            bone_weights: [0.0; 4],
        };
        let mut has_tangent = false;
        for el in elems {
            let s_idx = el.stream as usize;
            if s_idx >= rm.stream_cnt {
                continue;
            }
            let attr_off = vertex_offset_lod0
                + rm.vb_off[s_idx]
                + vi * rm.vb_stride[s_idx]
                + el.offset as usize;
            match el.usage {
                0 => {
                    let a = read_vec4_attr(raw, attr_off, el.format)?;
                    v.position = [a[0], a[1], a[2]];
                }
                1 if el.usage_index == 0 => {
                    let a = read_vec4_attr(raw, attr_off, el.format)?;
                    v.bone_weights = a;
                }
                2 if el.usage_index == 0 => {
                    let s = raw
                        .get(attr_off..attr_off + 4)
                        .ok_or("EOF reading BlendIndices")?;
                    for k in 0..4 {
                        v.bone_indices[k] = bone_tbl.get(s[k] as usize).copied().unwrap_or(0);
                    }
                }
                3 => {
                    let a = read_vec4_attr(raw, attr_off, el.format)?;
                    let nv = Vec3::new(a[0], a[1], a[2]).normalize_or(Vec3::Y);
                    v.normal = nv.to_array();
                }
                4 if el.usage_index == 0 => {
                    let a = read_vec4_attr(raw, attr_off, el.format)?;
                    v.uv0 = [a[0], a[1]];
                }
                5 | 6 => {
                    if !has_tangent || el.usage == 6 {
                        let a = read_vec4_attr(raw, attr_off, el.format)?;
                        let (tx, ty, tz, tw) = if el.format == 5 || el.format == 8 {
                            (
                                a[0] * 2.0 - 1.0,
                                a[1] * 2.0 - 1.0,
                                a[2] * 2.0 - 1.0,
                                if a[3] >= 0.5 { 1.0 } else { -1.0 },
                            )
                        } else {
                            (a[0], a[1], a[2], if a[3] >= 0.0 { 1.0 } else { -1.0 })
                        };
                        let tv = Vec3::new(tx, ty, tz);
                        if tv.length_squared() > 1e-4 {
                            let tn = tv.normalize();
                            v.tangent = [tn.x, tn.y, tn.z, tw];
                            has_tangent = true;
                        }
                    }
                }
                7 if el.usage_index == 0 => {
                    v.color = read_vec4_attr(raw, attr_off, el.format)?;
                }
                _ => {}
            }
        }
        if !has_tangent {
            v.tangent = orthonormal_fallback_tangent(v.normal);
        }
        let wsum: f32 = v.bone_weights.iter().sum();
        if wsum <= 1e-6 {
            v.bone_indices[0] = bone_tbl.first().copied().unwrap_or(0);
            v.bone_weights[0] = 1.0;
        } else {
            for w in &mut v.bone_weights {
                *w /= wsum;
            }
        }
        vertices.push(v);
    }

    let idx_byte_start = index_offset_lod0 + rm.start_idx * 2;
    let mut indices = Vec::with_capacity(rm.idx_cnt);
    for ii in 0..rm.idx_cnt {
        indices.push(u16_le(raw, idx_byte_start + ii * 2)?);
    }

    Ok(CompanionMdlMesh {
        material_index: rm.mat_idx,
        material_name,
        vertices,
        indices,
    })
}

pub fn parse_companion_mdl(raw: &[u8]) -> Result<ParsedCompanionMdl, String> {
    if raw.len() < 0x44 {
        return Err(format!("MDL file too short ({} < 68)", raw.len()));
    }
    let version = u32_le(raw, 0)?;
    if version != 0x0100_0005 && version != 0x0100_0006 {
        return Err(format!("unsupported MDL version 0x{version:08X}"));
    }
    let vdecl_count = u16_le(raw, 12)? as usize;
    let vertex_offset_lod0 = u32_le(raw, 16)? as usize;
    let index_offset_lod0 = u32_le(raw, 28)? as usize;

    let mut pos = 0x44usize;
    let mut vdecls = Vec::with_capacity(vdecl_count);
    for _ in 0..vdecl_count {
        let mut elems = Vec::new();
        for e in 0..17 {
            let eo = pos + e * 8;
            let s = raw.get(eo..eo + 5).ok_or("EOF in VertexDeclaration")?;
            if s[0] == 255 {
                break;
            }
            elems.push(VertexElem {
                stream: s[0],
                offset: s[1],
                format: s[2],
                usage: s[3],
                usage_index: s[4],
            });
        }
        vdecls.push(elems);
        pos += 17 * 8;
    }

    let string_size = u32_le(raw, pos + 4)? as usize;
    let str_buf_start = pos + 8;
    let str_buf = raw
        .get(str_buf_start..str_buf_start + string_size)
        .ok_or("EOF in MDL string buffer")?;

    let mh = str_buf_start + string_size;
    let mesh_count = u16_le(raw, mh + 4)? as usize;
    let attr_count = u16_le(raw, mh + 6)? as usize;
    let submesh_count = u16_le(raw, mh + 8)? as usize;
    let mat_count = u16_le(raw, mh + 10)? as usize;
    let bone_count = u16_le(raw, mh + 12)? as usize;
    let bone_table_count = u16_le(raw, mh + 14)? as usize;
    let elem_id_count = u16_le(raw, mh + 24)? as usize;
    let terr_shad_mesh_count = *raw.get(mh + 26).ok_or("EOF mh+26")? as usize;
    let flags2 = *raw.get(mh + 27).ok_or("EOF mh+27")?;
    let terr_shad_sub_count = u16_le(raw, mh + 38)? as usize;
    let v6_total_bone_table_u16s = u16_le(raw, mh + 44)? as usize;

    let mut p = mh + 56 + elem_id_count * 32;
    let lod0_mesh_idx = u16_le(raw, p)? as usize;
    let lod0_mesh_cnt = u16_le(raw, p + 2)? as usize;
    p += 3 * 60;
    if (flags2 & 0x08) != 0 {
        p += 3 * 40;
    }

    let mut raw_meshes = Vec::with_capacity(mesh_count);
    for _ in 0..mesh_count {
        raw_meshes.push(RawMeshHdr {
            vtx_cnt: u16_le(raw, p)? as usize,
            idx_cnt: u32_le(raw, p + 4)? as usize,
            mat_idx: u16_le(raw, p + 8)? as usize,
            bone_tbl_idx: u16_le(raw, p + 14)? as usize,
            start_idx: u32_le(raw, p + 16)? as usize,
            vb_off: [
                u32_le(raw, p + 20)? as usize,
                u32_le(raw, p + 24)? as usize,
                u32_le(raw, p + 28)? as usize,
            ],
            vb_stride: [
                *raw.get(p + 32).ok_or("EOF vb_stride[0]")? as usize,
                *raw.get(p + 33).ok_or("EOF vb_stride[1]")? as usize,
                *raw.get(p + 34).ok_or("EOF vb_stride[2]")? as usize,
            ],
            stream_cnt: (*raw.get(p + 35).ok_or("EOF stream_cnt")? & 0x03) as usize,
        });
        p += 36;
    }

    p += attr_count * 4 + terr_shad_mesh_count * 20;
    p += submesh_count * 16 + terr_shad_sub_count * 10;

    let mut material_names = Vec::with_capacity(mat_count);
    for i in 0..mat_count {
        material_names.push(read_cstr(str_buf, u32_le(raw, p + i * 4)? as usize));
    }
    p += mat_count * 4;

    let mut bone_names = Vec::with_capacity(bone_count);
    for i in 0..bone_count {
        bone_names.push(read_cstr(str_buf, u32_le(raw, p + i * 4)? as usize));
    }
    p += bone_count * 4;

    let bone_tables = if version == 0x0100_0006 {
        parse_v6_bone_tables(raw, p, bone_table_count, v6_total_bone_table_u16s)?.0
    } else {
        let mut tbls = Vec::with_capacity(bone_table_count);
        for ti in 0..bone_table_count {
            let bo = p + ti * 132;
            let cnt = (*raw.get(bo + 128).ok_or("EOF v5 BoneTable")? as usize).min(64);
            let mut tbl = Vec::with_capacity(cnt);
            for k in 0..cnt {
                tbl.push(u16_le(raw, bo + k * 2)?);
            }
            tbls.push(tbl);
        }
        tbls
    };

    let mut lod0_meshes = Vec::with_capacity(lod0_mesh_cnt);
    for mi in lod0_mesh_idx..(lod0_mesh_idx + lod0_mesh_cnt).min(raw_meshes.len()) {
        let rm = raw_meshes[mi];
        let elems = vdecls
            .get(mi)
            .ok_or_else(|| format!("missing VertexDeclaration for mesh {mi}"))?;
        let bone_tbl = bone_tables.get(rm.bone_tbl_idx).map(Vec::as_slice).unwrap_or(&[]);
        let mat_name = material_names.get(rm.mat_idx).cloned().unwrap_or_default();
        lod0_meshes.push(decode_lod0_mesh(
            raw,
            vertex_offset_lod0,
            index_offset_lod0,
            rm,
            elems,
            bone_tbl,
            mat_name,
        )?);
    }

    Ok(ParsedCompanionMdl {
        version,
        material_names,
        bone_names,
        lod0_meshes,
    })
}
