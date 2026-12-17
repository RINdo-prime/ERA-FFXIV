//! Clean-room FFXIV `.mdl` binary parser supporting both Legacy v5 (`0x01000005`) and Dawntrail v6 (`0x01000006`).

#[derive(Debug, Clone)]
pub struct MdlVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub tangent: [f32; 4],
    pub color: [f32; 4],
    pub uv0: [f32; 2],
    pub uv1: [f32; 2],
    /// Global bone indices into `ParsedMdl::bone_names` (up to 8 in Dawntrail v6).
    pub bone_indices: [u16; 8],
    pub bone_weights: [f32; 8],
}

#[derive(Debug, Clone)]
pub struct MdlSubmesh {
    pub index_offset: u32,
    pub index_count: u32,
    pub attribute_mask: u32,
}

#[derive(Debug, Clone)]
pub struct MdlShapeValue {
    pub index_offset: u16,
    pub vertex_index: u16,
}

#[derive(Debug, Clone)]
pub struct MdlShapeMesh {
    pub mesh_start_index: u32,
    pub values: Vec<MdlShapeValue>,
}

#[derive(Debug, Clone)]
pub struct MdlShape {
    pub name: String,
    pub lod0_meshes: Vec<MdlShapeMesh>,
}

#[derive(Debug, Clone)]
pub struct MdlMesh {
    pub material_index: usize,
    pub material_name: String,
    pub start_index: u32,
    pub vertices: Vec<MdlVertex>,
    pub indices: Vec<u16>,
    pub submeshes: Vec<MdlSubmesh>,
}

#[derive(Debug, Clone)]
pub struct ParsedMdl {
    pub version: u32,
    pub material_names: Vec<String>,
    pub attribute_names: Vec<String>,
    pub bone_names: Vec<String>,
    pub lod0_meshes: Vec<MdlMesh>,
    pub shapes: Vec<MdlShape>,
}

impl ParsedMdl {
    /// Apply a named FFXIV `.mdl` shape key (e.g. `shp_hib` for hat-fitted hair, or facial
    /// variants `shp_brw_a`, `shp_eye_b`, etc.) by remapping matching LOD0 mesh indices.
    pub fn apply_shape(&mut self, shape_name: &str) -> bool {
        let Some(shape) = self.shapes.iter().find(|s| s.name == shape_name).cloned() else {
            return false;
        };
        let mut applied = false;
        for sm in &shape.lod0_meshes {
            if let Some(mesh) = self.lod0_meshes.iter_mut().find(|m| m.start_index == sm.mesh_start_index) {
                for sv in &sm.values {
                    let oi = sv.index_offset as usize;
                    if oi < mesh.indices.len() && (sv.vertex_index as usize) < mesh.vertices.len() {
                        mesh.indices[oi] = sv.vertex_index;
                        applied = true;
                    }
                }
            }
        }
        applied
    }

    /// Filter LOD0 mesh indices by excluding submeshes whose `attribute_mask` matches any attribute
    /// name in `hidden_attrs` (e.g. `atr_kam` hides upper-crown hair under hats, or `atr_fv_*`
    /// toggles facial feature submeshes like stubble/beard).
    pub fn filter_hidden_attributes(&mut self, hidden_attrs: &[&str]) {
        let mut hide_mask = 0u32;
        for (idx, name) in self.attribute_names.iter().enumerate() {
            if idx < 32 && hidden_attrs.iter().any(|h| h == name) {
                hide_mask |= 1u32 << idx;
            }
        }
        if hide_mask == 0 {
            return;
        }
        for mesh in &mut self.lod0_meshes {
            if mesh.submeshes.is_empty() {
                continue;
            }
            let mut kept = Vec::with_capacity(mesh.indices.len());
            let mut kept_subs = Vec::new();
            for sm in &mesh.submeshes {
                if (sm.attribute_mask & hide_mask) != 0 {
                    continue;
                }
                let start = sm.index_offset as usize;
                let end = (start + sm.index_count as usize).min(mesh.indices.len());
                if start < end {
                    let new_off = kept.len() as u32;
                    kept.extend_from_slice(&mesh.indices[start..end]);
                    kept_subs.push(MdlSubmesh {
                        index_offset: new_off,
                        index_count: (end - start) as u32,
                        attribute_mask: sm.attribute_mask,
                    });
                }
            }
            mesh.indices = kept;
            mesh.submeshes = kept_subs;
        }
    }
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
fn u16_le(b: &[u8], o: usize) -> Result<u16, String> {
    let s = b.get(o..o + 2).ok_or_else(|| format!("EOF reading u16 at 0x{o:X}"))?;
    Ok(u16::from_le_bytes([s[0], s[1]]))
}

#[inline]
fn u32_le(b: &[u8], o: usize) -> Result<u32, String> {
    let s = b.get(o..o + 4).ok_or_else(|| format!("EOF reading u32 at 0x{o:X}"))?;
    Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

#[inline]
fn f32_le(b: &[u8], o: usize) -> Result<f32, String> {
    Ok(f32::from_bits(u32_le(b, o)?))
}

/// Exact IEEE-754 binary16 -> binary32 conversion (zero external crate dependency).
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

/// Parse Dawntrail v6 variable-length bone tables (`(u16 offset_u32_words, u16 count)` headers).
pub fn parse_v6_bone_tables(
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
    let nv = glam::Vec3::from_array(n).normalize_or_zero();
    let up = if nv.y.abs() < 0.9 { glam::Vec3::Y } else { glam::Vec3::X };
    let t = up.cross(nv).normalize_or_zero();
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
            let s = raw.get(off..off + 4).ok_or_else(|| format!("EOF attr u8x4 at 0x{off:X}"))?;
            Ok([
                s[0] as f32 / 255.0,
                s[1] as f32 / 255.0,
                s[2] as f32 / 255.0,
                s[3] as f32 / 255.0,
            ])
        }
        9 => {
            let s = raw.get(off..off + 4).ok_or_else(|| format!("EOF attr i8x4 at 0x{off:X}"))?;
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

pub fn parse_mdl(raw: &[u8]) -> Result<ParsedMdl, String> {
    if raw.len() < 0x44 {
        return Err(format!("MDL file too short ({} < 68)", raw.len()));
    }
    let version = u32_le(raw, 0)?;
    if version != 0x0100_0005 && version != 0x0100_0006 {
        return Err(format!("unsupported MDL version 0x{version:08X}"));
    }
    let _stack_size = u32_le(raw, 4)? as usize;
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

    let _string_count = u16_le(raw, pos)?;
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
    let shape_count = u16_le(raw, mh + 16)? as usize;
    let shape_mesh_count = u16_le(raw, mh + 18)? as usize;
    let shape_value_count = u16_le(raw, mh + 20)? as usize;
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
        // Note: in modular_bitfield Flags2, bit 3 (0x08) is extra_lod_enabled!
        p += 3 * 40;
    }

    #[derive(Clone, Copy)]
    struct RawMeshHdr {
        vtx_cnt: usize,
        idx_cnt: usize,
        mat_idx: usize,
        sub_idx: usize,
        sub_cnt: usize,
        bone_tbl_idx: usize,
        start_idx: usize,
        vb_off: [usize; 3],
        vb_stride: [usize; 3],
        stream_cnt: usize,
    }
    let mut raw_meshes = Vec::with_capacity(mesh_count);
    for _ in 0..mesh_count {
        raw_meshes.push(RawMeshHdr {
            vtx_cnt: u16_le(raw, p)? as usize,
            idx_cnt: u32_le(raw, p + 4)? as usize,
            mat_idx: u16_le(raw, p + 8)? as usize,
            sub_idx: u16_le(raw, p + 10)? as usize,
            sub_cnt: u16_le(raw, p + 12)? as usize,
            bone_tbl_idx: u16_le(raw, p + 14)? as usize,
            start_idx: u32_le(raw, p + 16)? as usize,
            vb_off: [
                u32_le(raw, p + 20)? as usize,
                u32_le(raw, p + 24)? as usize,
                u32_le(raw, p + 28)? as usize,
            ],
            vb_stride: [
                raw[p + 32] as usize,
                raw[p + 33] as usize,
                raw[p + 34] as usize,
            ],
            // Dawntrail v6 sets bit 2 (0x04) when 8-bone fmt=17 streams are present; lower 2 bits hold stream count
            stream_cnt: (raw[p + 35] & 0x03) as usize,
        });
        p += 36;
    }

    let mut attribute_names = Vec::with_capacity(attr_count);
    for i in 0..attr_count {
        attribute_names.push(read_cstr(str_buf, u32_le(raw, p + i * 4)? as usize));
    }
    p += attr_count * 4 + terr_shad_mesh_count * 20;

    let mut all_submeshes = Vec::with_capacity(submesh_count);
    for _ in 0..submesh_count {
        all_submeshes.push(MdlSubmesh {
            index_offset: u32_le(raw, p)?,
            index_count: u32_le(raw, p + 4)?,
            attribute_mask: u32_le(raw, p + 8)?,
        });
        p += 16;
    }
    p += terr_shad_sub_count * 10;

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

    let (bone_tables, shapes_start) = if version == 0x0100_0006 {
        parse_v6_bone_tables(raw, p, bone_table_count, v6_total_bone_table_u16s)?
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
        (tbls, p + bone_table_count * 132)
    };

    // Parse optional FFXIV Shapes (Shape[16B] -> ShapeMesh[12B] -> ShapeValue[4B])
    let mut shapes = Vec::with_capacity(shape_count);
    if shape_count > 0 {
        let sm_base = shapes_start + shape_count * 16;
        let sv_base = sm_base + shape_mesh_count * 12;
        if sv_base + shape_value_count * 4 <= raw.len() {
            let mut raw_sm = Vec::with_capacity(shape_mesh_count);
            for i in 0..shape_mesh_count {
                let o = sm_base + i * 12;
                raw_sm.push((u32_le(raw, o)?, u32_le(raw, o + 4)? as usize, u32_le(raw, o + 8)? as usize));
            }
            let mut raw_sv = Vec::with_capacity(shape_value_count);
            for i in 0..shape_value_count {
                let o = sv_base + i * 4;
                raw_sv.push(MdlShapeValue {
                    index_offset: u16_le(raw, o)?,
                    vertex_index: u16_le(raw, o + 2)?,
                });
            }
            for i in 0..shape_count {
                let o = shapes_start + i * 16;
                let name = read_cstr(str_buf, u32_le(raw, o)? as usize);
                let lod0_sm_start = u16_le(raw, o + 4)? as usize;
                let lod0_sm_cnt = u16_le(raw, o + 10)? as usize;
                let mut lod0_meshes = Vec::with_capacity(lod0_sm_cnt);
                for smi in lod0_sm_start..(lod0_sm_start + lod0_sm_cnt).min(raw_sm.len()) {
                    let (mesh_start_index, cnt, off) = raw_sm[smi];
                    let end = (off + cnt).min(raw_sv.len());
                    let values = if off < end {
                        raw_sv[off..end].to_vec()
                    } else {
                        Vec::new()
                    };
                    lod0_meshes.push(MdlShapeMesh {
                        mesh_start_index,
                        values,
                    });
                }
                shapes.push(MdlShape { name, lod0_meshes });
            }
        }
    }

    let mut lod0_meshes = Vec::with_capacity(lod0_mesh_cnt);
    for mi in lod0_mesh_idx..(lod0_mesh_idx + lod0_mesh_cnt).min(raw_meshes.len()) {
        let rm = raw_meshes[mi];
        let elems = vdecls
            .get(mi)
            .ok_or_else(|| format!("missing VertexDeclaration for mesh {mi}"))?;
        let bone_tbl = bone_tables.get(rm.bone_tbl_idx).cloned().unwrap_or_default();

        let mut vertices = Vec::with_capacity(rm.vtx_cnt);
        for vi in 0..rm.vtx_cnt {
            let mut v = MdlVertex {
                position: [0.0; 3],
                normal: [0.0, 1.0, 0.0],
                tangent: [1.0, 0.0, 0.0, 1.0],
                color: [1.0, 1.0, 1.0, 1.0],
                uv0: [0.0; 2],
                uv1: [0.0; 2],
                bone_indices: [0; 8],
                bone_weights: [0.0; 8],
            };
            let mut has_tangent = false;
            for el in elems {
                let s_idx = el.stream as usize;
                if s_idx >= rm.stream_cnt {
                    continue;
                }
                let attr_off =
                    vertex_offset_lod0 + rm.vb_off[s_idx] + vi * rm.vb_stride[s_idx] + el.offset as usize;
                match el.usage {
                    0 => {
                        let a = read_vec4_attr(raw, attr_off, el.format)?;
                        v.position = [a[0], a[1], a[2]];
                    }
                    1 => {
                        if el.format == 17 {
                            // Dawntrail v6 8-bone weights packed as 8x u8 normalized [0..1]
                            let s = raw
                                .get(attr_off..attr_off + 8)
                                .ok_or("EOF reading fmt17 BlendWeights")?;
                            for k in 0..8 {
                                v.bone_weights[k] = s[k] as f32 / 255.0;
                            }
                        } else {
                            let a = read_vec4_attr(raw, attr_off, el.format)?;
                            let base = if el.usage_index == 0 { 0 } else { 4 };
                            for k in 0..4 {
                                v.bone_weights[base + k] = a[k];
                            }
                        }
                    }
                    2 => {
                        if el.format == 17 {
                            // Dawntrail v6 8-bone indices packed as 8x u8 into bone table
                            let s = raw
                                .get(attr_off..attr_off + 8)
                                .ok_or("EOF reading fmt17 BlendIndices")?;
                            for k in 0..8 {
                                let local_bi = s[k] as usize;
                                let global_bi = bone_tbl.get(local_bi).copied().unwrap_or(0);
                                v.bone_indices[k] = global_bi;
                            }
                        } else {
                            let s = raw
                                .get(attr_off..attr_off + 4)
                                .ok_or("EOF reading BlendIndices")?;
                            let base = if el.usage_index == 0 { 0 } else { 4 };
                            for k in 0..4 {
                                let local_bi = s[k] as usize;
                                let global_bi = bone_tbl.get(local_bi).copied().unwrap_or(0);
                                v.bone_indices[base + k] = global_bi;
                            }
                        }
                    }
                    3 => {
                        let a = read_vec4_attr(raw, attr_off, el.format)?;
                        let nv = glam::Vec3::new(a[0], a[1], a[2]).normalize_or(glam::Vec3::Y);
                        v.normal = nv.to_array();
                    }
                    4 => {
                        let a = read_vec4_attr(raw, attr_off, el.format)?;
                        if el.usage_index == 0 {
                            v.uv0 = [a[0], a[1]];
                            v.uv1 = [a[2], a[3]];
                        } else if el.usage_index == 1 {
                            v.uv1 = [a[0], a[1]];
                        }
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
                            let tv = glam::Vec3::new(tx, ty, tz);
                            if tv.length_squared() > 1e-4 {
                                let tn = tv.normalize();
                                v.tangent = [tn.x, tn.y, tn.z, tw];
                                has_tangent = true;
                            }
                        }
                    }
                    7 => {
                        if el.usage_index == 0 {
                            v.color = read_vec4_attr(raw, attr_off, el.format)?;
                        }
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
            }
            vertices.push(v);
        }

        let idx_byte_start = index_offset_lod0 + rm.start_idx * 2;
        let mut indices = Vec::with_capacity(rm.idx_cnt);
        for ii in 0..rm.idx_cnt {
            indices.push(u16_le(raw, idx_byte_start + ii * 2)?);
        }
        let mut subs = Vec::new();
        for si in rm.sub_idx..(rm.sub_idx + rm.sub_cnt).min(all_submeshes.len()) {
            let mut sm = all_submeshes[si].clone();
            sm.index_offset = sm.index_offset.saturating_sub(rm.start_idx as u32);
            subs.push(sm);
        }
        let mat_name = material_names
            .get(rm.mat_idx)
            .cloned()
            .unwrap_or_default();

        lod0_meshes.push(MdlMesh {
            material_index: rm.mat_idx,
            material_name: mat_name,
            start_index: rm.start_idx as u32,
            vertices,
            indices,
            submeshes: subs,
        });
    }

    Ok(ParsedMdl {
        version,
        material_names,
        attribute_names,
        bone_names,
        lod0_meshes,
        shapes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dawntrail_v6_variable_bone_tables_exact_offsets() {
        let bytes: [u8; 28] = [
            0x03, 0x00, 0x02, 0x00,
            0x03, 0x00, 0x02, 0x00,
            0x03, 0x00, 0x02, 0x00,
            0x00, 0x00, 0x01, 0x00,
            0x00, 0x00, 0x01, 0x00,
            0x00, 0x00, 0x01, 0x00,
            0x18, 0x00, 0x00, 0x00,
        ];
        let (tables, next_pos) = parse_v6_bone_tables(&bytes, 0, 3, 6).expect("v6 bone tables");
        assert_eq!(next_pos, 24);
        assert_eq!(tables, vec![vec![0, 1], vec![0, 1], vec![0, 1]]);
    }
}
