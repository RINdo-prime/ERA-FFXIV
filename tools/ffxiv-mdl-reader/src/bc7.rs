//! Clean-room, zero-dependency BC7 (`DXGI_FORMAT_BC7_UNORM`, FFXIV `.tex` `0x6432`) Modes 0..=7 decoder.

const WEIGHTS_2: [u16; 4] = [0, 21, 43, 64];
const WEIGHTS_3: [u16; 8] = [0, 9, 18, 27, 37, 46, 55, 64];
const WEIGHTS_4: [u16; 16] = [0, 4, 9, 13, 17, 21, 26, 30, 34, 38, 43, 47, 51, 55, 60, 64];

const PART_2: [u32; 64] = [
    0x50505050, 0x40404040, 0x54545454, 0x54505040, 0x50404000, 0x55545450, 0x55545040, 0x54504000,
    0x50400000, 0x55555450, 0x55544000, 0x54400000, 0x55555440, 0x55550000, 0x55555500, 0x55000000,
    0x55150100, 0x00004054, 0x15010000, 0x00405054, 0x00004050, 0x15050100, 0x05010000, 0x40505054,
    0x00404050, 0x05010100, 0x14141414, 0x05141450, 0x01155440, 0x00555500, 0x15014054, 0x05414150,
    0x44444444, 0x55005500, 0x11441144, 0x05055050, 0x05500550, 0x11114444, 0x41144114, 0x44111144,
    0x15055054, 0x01055040, 0x05041050, 0x05455150, 0x14414114, 0x50050550, 0x41411414, 0x00141400,
    0x00041504, 0x00105410, 0x10541000, 0x04150400, 0x50410514, 0x41051450, 0x05415014, 0x14054150,
    0x41050514, 0x41505014, 0x40011554, 0x54150140, 0x50505500, 0x00555050, 0x15151010, 0x54540404,
];

const ANCHOR_2: [u8; 64] = [
    15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15, 15,
    15, 2, 8, 2, 2, 8, 8, 15, 2, 8, 2, 2, 8, 8, 2, 2,
    15, 15, 6, 8, 2, 8, 15, 15, 2, 8, 2, 2, 2, 15, 15, 6,
    6, 2, 6, 8, 15, 15, 2, 2, 15, 15, 15, 15, 15, 2, 2, 15,
];

const PART_3: [u32; 64] = [
    0xAA685050, 0x6A5A5040, 0x5A5A4200, 0x5450A0A8, 0xA5A50000, 0xA0A05050, 0x5555A0A0, 0x5A5A5050,
    0xAA550000, 0xAA555500, 0xAAAA5500, 0x90909090, 0x94949494, 0xA4A4A4A4, 0xA9A59450, 0x2A0A4250,
    0xA5945040, 0x0A425054, 0xA5A5A500, 0x55A0A0A0, 0xA8A85454, 0x6A6A4040, 0xA4A45000, 0x1A1A0500,
    0x0050A4A4, 0xAAA59090, 0x14696914, 0x69691400, 0xA08585A0, 0xAA821414, 0x50A4A450, 0x6A5A0200,
    0xA9A58000, 0x5090A0A8, 0xA8A09050, 0x24242424, 0x00AA5500, 0x24924924, 0x24499224, 0x50A50A50,
    0x500AA550, 0xAAAA4444, 0x66660000, 0xA5A0A5A0, 0x50A050A0, 0x69286928, 0x44AAAA44, 0x66666600,
    0xAA444444, 0x54A854A8, 0x95809580, 0x96969600, 0xA85454A8, 0x80959580, 0xAA141414, 0x96960000,
    0xAAAA1414, 0xA05050A0, 0xA0A5A5A0, 0x96000000, 0x40804080, 0xA9A8A9A8, 0xAAAAAA44, 0x2A4A5254,
];

const ANCHOR_3: [(u8, u8); 64] = [
    (3, 15), (3, 8), (8, 15), (3, 15), (8, 15), (3, 15), (3, 15), (8, 15),
    (8, 15), (8, 15), (6, 15), (6, 15), (6, 15), (5, 15), (3, 15), (3, 8),
    (3, 15), (3, 8), (8, 15), (3, 15), (3, 15), (3, 8), (6, 15), (8, 10),
    (3, 5), (8, 15), (6, 8), (6, 10), (8, 15), (5, 15), (10, 15), (8, 15),
    (8, 15), (3, 15), (3, 15), (5, 10), (6, 10), (8, 10), (8, 9), (10, 15),
    (6, 15), (3, 15), (8, 15), (5, 15), (3, 15), (6, 15), (6, 15), (8, 15),
    (3, 15), (3, 15), (5, 15), (5, 15), (5, 15), (8, 15), (5, 15), (10, 15),
    (5, 15), (10, 15), (8, 15), (13, 15), (3, 15), (12, 15), (3, 15), (3, 8),
];

#[derive(Clone, Copy)]
struct ModeSpec {
    subsets: usize,
    part_bits: u32,
    rot_bits: u32,
    idx_mode_bits: u32,
    col_bits: u32,
    alpha_bits: u32,
    ep_pbits: u32,
    shared_pbits: u32,
    idx_bits: u32,
    idx2_bits: u32,
}

const MODES: [ModeSpec; 8] = [
    ModeSpec { subsets: 3, part_bits: 4, rot_bits: 0, idx_mode_bits: 0, col_bits: 4, alpha_bits: 0, ep_pbits: 1, shared_pbits: 0, idx_bits: 3, idx2_bits: 0 },
    ModeSpec { subsets: 2, part_bits: 6, rot_bits: 0, idx_mode_bits: 0, col_bits: 6, alpha_bits: 0, ep_pbits: 0, shared_pbits: 1, idx_bits: 3, idx2_bits: 0 },
    ModeSpec { subsets: 3, part_bits: 6, rot_bits: 0, idx_mode_bits: 0, col_bits: 5, alpha_bits: 0, ep_pbits: 0, shared_pbits: 0, idx_bits: 2, idx2_bits: 0 },
    ModeSpec { subsets: 2, part_bits: 6, rot_bits: 0, idx_mode_bits: 0, col_bits: 7, alpha_bits: 0, ep_pbits: 1, shared_pbits: 0, idx_bits: 2, idx2_bits: 0 },
    ModeSpec { subsets: 1, part_bits: 0, rot_bits: 2, idx_mode_bits: 1, col_bits: 5, alpha_bits: 6, ep_pbits: 0, shared_pbits: 0, idx_bits: 2, idx2_bits: 3 },
    ModeSpec { subsets: 1, part_bits: 0, rot_bits: 2, idx_mode_bits: 0, col_bits: 7, alpha_bits: 8, ep_pbits: 0, shared_pbits: 0, idx_bits: 2, idx2_bits: 2 },
    ModeSpec { subsets: 1, part_bits: 0, rot_bits: 0, idx_mode_bits: 0, col_bits: 7, alpha_bits: 7, ep_pbits: 1, shared_pbits: 0, idx_bits: 4, idx2_bits: 0 },
    ModeSpec { subsets: 2, part_bits: 6, rot_bits: 0, idx_mode_bits: 0, col_bits: 5, alpha_bits: 5, ep_pbits: 1, shared_pbits: 0, idx_bits: 2, idx2_bits: 0 },
];

#[inline]
fn expand_to_u8(val: u32, total_bits: u32) -> u8 {
    if total_bits >= 8 {
        val as u8
    } else {
        let shifted = val << (8 - total_bits);
        (shifted | (shifted >> total_bits)) as u8
    }
}

#[inline]
fn weight_for(bits: u32, idx: usize) -> u16 {
    match bits {
        2 => WEIGHTS_2[idx & 3],
        3 => WEIGHTS_3[idx & 7],
        4 => WEIGHTS_4[idx & 15],
        _ => 0,
    }
}

#[inline]
fn interp(e0: u8, e1: u8, w: u16) -> u8 {
    (((64 - w) * (e0 as u16) + w * (e1 as u16) + 32) >> 6) as u8
}

/// Decode a single 16-byte BC7 block into 16 RGBA8 pixels (`64` bytes, row-major 4x4).
pub fn decode_bc7_block(block16: &[u8; 16], out_rgba64: &mut [u8; 64]) {
    let raw = u128::from_le_bytes(*block16);
    let mode = raw.trailing_zeros() as usize;
    if mode >= 8 {
        out_rgba64.fill(0);
        return;
    }
    let m = MODES[mode];
    let mut bit_pos = (mode + 1) as u32;
    let mut read_bits = |cnt: u32| -> u32 {
        if cnt == 0 {
            return 0;
        }
        let v = ((raw >> bit_pos) as u32) & ((1u32 << cnt) - 1);
        bit_pos += cnt;
        v
    };

    let part = read_bits(m.part_bits) as usize;
    let rot = read_bits(m.rot_bits);
    let idx_mode = read_bits(m.idx_mode_bits);

    // Endpoints: [subset][endpoint 0..2][channel R,G,B,A]
    let mut ep = [[[0u32; 4]; 2]; 3];
    for ch in 0..3 {
        for s in 0..m.subsets {
            ep[s][0][ch] = read_bits(m.col_bits);
            ep[s][1][ch] = read_bits(m.col_bits);
        }
    }
    if m.alpha_bits > 0 {
        for s in 0..m.subsets {
            ep[s][0][3] = read_bits(m.alpha_bits);
            ep[s][1][3] = read_bits(m.alpha_bits);
        }
    }

    let has_pbit = m.ep_pbits > 0 || m.shared_pbits > 0;
    let col_tot_bits = m.col_bits + if has_pbit { 1 } else { 0 };
    let alpha_tot_bits = if m.alpha_bits > 0 {
        m.alpha_bits + if has_pbit { 1 } else { 0 }
    } else {
        0
    };

    if m.ep_pbits > 0 {
        for s in 0..m.subsets {
            for e in 0..2 {
                let pb = read_bits(1);
                for ch in 0..3 {
                    ep[s][e][ch] = (ep[s][e][ch] << 1) | pb;
                }
                if m.alpha_bits > 0 {
                    ep[s][e][3] = (ep[s][e][3] << 1) | pb;
                }
            }
        }
    } else if m.shared_pbits > 0 {
        for s in 0..m.subsets {
            let pb = read_bits(1);
            for e in 0..2 {
                for ch in 0..3 {
                    ep[s][e][ch] = (ep[s][e][ch] << 1) | pb;
                }
                if m.alpha_bits > 0 {
                    ep[s][e][3] = (ep[s][e][3] << 1) | pb;
                }
            }
        }
    }

    let mut ep8 = [[[255u8; 4]; 2]; 3];
    for s in 0..m.subsets {
        for e in 0..2 {
            for ch in 0..3 {
                ep8[s][e][ch] = expand_to_u8(ep[s][e][ch], col_tot_bits);
            }
            if m.alpha_bits > 0 {
                ep8[s][e][3] = expand_to_u8(ep[s][e][3], alpha_tot_bits);
            }
        }
    }

    let part_mask = match m.subsets {
        1 => 0u32,
        2 => PART_2[part],
        _ => PART_3[part],
    };
    let is_anchor = |px: usize| -> bool {
        if px == 0 {
            return true;
        }
        match m.subsets {
            1 => false,
            2 => px == ANCHOR_2[part] as usize,
            _ => px == ANCHOR_3[part].0 as usize || px == ANCHOR_3[part].1 as usize,
        }
    };

    let mut idx1 = [0usize; 16];
    for (px, dst) in idx1.iter_mut().enumerate() {
        let b = if is_anchor(px) { m.idx_bits - 1 } else { m.idx_bits };
        *dst = read_bits(b) as usize;
    }

    let mut idx2 = [0usize; 16];
    if m.idx2_bits > 0 {
        for (px, dst) in idx2.iter_mut().enumerate() {
            let b = if px == 0 { m.idx2_bits - 1 } else { m.idx2_bits };
            *dst = read_bits(b) as usize;
        }
    }

    for px in 0..16 {
        let sub = ((part_mask >> (px * 2)) & 3) as usize;
        let (wc, wa) = if m.idx2_bits > 0 {
            if idx_mode == 0 {
                (weight_for(m.idx_bits, idx1[px]), weight_for(m.idx2_bits, idx2[px]))
            } else {
                (weight_for(m.idx2_bits, idx2[px]), weight_for(m.idx_bits, idx1[px]))
            }
        } else {
            let w = weight_for(m.idx_bits, idx1[px]);
            (w, w)
        };

        let mut rgba = [
            interp(ep8[sub][0][0], ep8[sub][1][0], wc),
            interp(ep8[sub][0][1], ep8[sub][1][1], wc),
            interp(ep8[sub][0][2], ep8[sub][1][2], wc),
            if m.alpha_bits > 0 {
                interp(ep8[sub][0][3], ep8[sub][1][3], wa)
            } else {
                255
            },
        ];
        match rot {
            1 => rgba.swap(0, 3),
            2 => rgba.swap(1, 3),
            3 => rgba.swap(2, 3),
            _ => {}
        }
        out_rgba64[px * 4..px * 4 + 4].copy_from_slice(&rgba);
    }
}

/// Decode a full BC7 (`width * height`) surface into tight RGBA8 bytes.
pub fn decode_bc7_surface(payload: &[u8], width: usize, height: usize) -> Result<Vec<u8>, String> {
    let bw = width.div_ceil(4);
    let bh = height.div_ceil(4);
    let need = bw * bh * 16;
    if payload.len() < need {
        return Err(format!("truncated BC7 tex ({} < {need})", payload.len()));
    }
    let mut out = vec![0u8; width * height * 4];
    let mut tile = [0u8; 64];
    for by in 0..bh {
        for bx in 0..bw {
            let boff = (by * bw + bx) * 16;
            let blk: &[u8; 16] = payload[boff..boff + 16].try_into().unwrap();
            decode_bc7_block(blk, &mut tile);
            for py in 0..4 {
                let y = by * 4 + py;
                if y >= height {
                    continue;
                }
                for px in 0..4 {
                    let x = bx * 4 + px;
                    if x >= width {
                        continue;
                    }
                    let si = (py * 4 + px) * 4;
                    let di = (y * width + x) * 4;
                    out[di..di + 4].copy_from_slice(&tile[si..si + 4]);
                }
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_bc7_mode6_and_mode1_blocks() {
        // Mode 6 (prefix 0b1000000 = 0x40), all zeros -> opaque black (0,0,0,0)
        let mut blk6 = [0u8; 16];
        blk6[0] = 0x40;
        let mut out6 = [255u8; 64];
        decode_bc7_block(&blk6, &mut out6);
        assert_eq!(&out6[0..4], &[0, 0, 0, 0]);

        // Mode 1 (prefix 0b10 = 0x02, no alpha -> alpha must always expand to 255!)
        let mut blk1 = [0u8; 16];
        blk1[0] = 0x02;
        let mut out1 = [0u8; 64];
        decode_bc7_block(&blk1, &mut out1);
        assert_eq!(out1[3], 255);
        assert_eq!(out1[63], 255);
    }
}
