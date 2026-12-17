//! Pure-Rust, zero-dependency CRI HCA v2.0 (`codec = 0x1A`) decoder for FFXIV `.scd` containers.
//!
//! Supports:
//! - Standard CRI HCA v2.0 headers (`HCA\0`, `fmt\0`, `comp`, `dec\0`, `vbr\0`, `ath\0`, `loop`, `ciph`, `rva\0`, `comm`, `pad\0`)
//! - CRC-16/UMTS (`0x8005`) verification on headers and every compressed audio frame
//! - FFXIV SCD `0x1A` container payload XOR deobfuscation (`encode_mode = 0x02`) as well as raw unencrypted HCA (`encode_mode = 0x00`)
//! - Full mono/stereo/multi-channel spectral decoding, intensity stereo, HFR reconstruction, and 128-point IMDCT + overlap-add windowing
//! - Exact `inserted_samples` / `appended_samples` trimming and `rva` volume scaling
//!
//! Job-agnostic core infrastructure shared across all jobs (`sound/system/SE_UI.scd` and any HCA `.scd` bank).

const SAMPLES_PER_SUBFRAME: usize = 128;
const SUBFRAMES_PER_FRAME: usize = 8;
const SAMPLES_PER_FRAME: usize = SAMPLES_PER_SUBFRAME * SUBFRAMES_PER_FRAME;
const MDCT_BITS: usize = 7;

/// Standard Square Enix FFXIV SCD `encode_mode = 0x02` 256-byte XOR table.
pub(super) const FFXIV_SCD_XOR_TABLE: [u8; 256] = [
    0x3A, 0x32, 0x32, 0x32, 0x03, 0x7E, 0x12, 0xF7, 0xB2, 0xE2, 0xA2, 0x67, 0x32, 0x32, 0x22, 0x32,
    0x32, 0x52, 0x16, 0x1B, 0x3C, 0xA1, 0x54, 0x7B, 0x1B, 0x97, 0xA6, 0x93, 0x1A, 0x4B, 0xAA, 0xA6,
    0x7A, 0x7B, 0x1B, 0x97, 0xA6, 0xF7, 0x02, 0xBB, 0xAA, 0xA6, 0xBB, 0xF7, 0x2A, 0x51, 0xBE, 0x03,
    0xF4, 0x2A, 0x51, 0xBE, 0x03, 0xF4, 0x2A, 0x51, 0xBE, 0x12, 0x06, 0x56, 0x27, 0x32, 0x32, 0x36,
    0x32, 0xB2, 0x1A, 0x3B, 0xBC, 0x91, 0xD4, 0x7B, 0x58, 0xFC, 0x0B, 0x55, 0x2A, 0x15, 0xBC, 0x40,
    0x92, 0x0B, 0x5B, 0x7C, 0x0A, 0x95, 0x12, 0x35, 0xB8, 0x63, 0xD2, 0x0B, 0x3B, 0xF0, 0xC7, 0x14,
    0x51, 0x5C, 0x94, 0x86, 0x94, 0x59, 0x5C, 0xFC, 0x1B, 0x17, 0x3A, 0x3F, 0x6B, 0x37, 0x32, 0x32,
    0x30, 0x32, 0x72, 0x7A, 0x13, 0xB7, 0x26, 0x60, 0x7A, 0x13, 0xB7, 0x26, 0x50, 0xBA, 0x13, 0xB4,
    0x2A, 0x50, 0xBA, 0x13, 0xB5, 0x2E, 0x40, 0xFA, 0x13, 0x95, 0xAE, 0x40, 0x38, 0x18, 0x9A, 0x92,
    0xB0, 0x38, 0x00, 0xFA, 0x12, 0xB1, 0x7E, 0x00, 0xDB, 0x96, 0xA1, 0x7C, 0x08, 0xDB, 0x9A, 0x91,
    0xBC, 0x08, 0xD8, 0x1A, 0x86, 0xE2, 0x70, 0x39, 0x1F, 0x86, 0xE0, 0x78, 0x7E, 0x03, 0xE7, 0x64,
    0x51, 0x9C, 0x8F, 0x34, 0x6F, 0x4E, 0x41, 0xFC, 0x0B, 0xD5, 0xAE, 0x41, 0xFC, 0x0B, 0xD5, 0xAE,
    0x41, 0xFC, 0x3B, 0x70, 0x71, 0x64, 0x33, 0x32, 0x12, 0x32, 0x32, 0x36, 0x70, 0x34, 0x2B, 0x56,
    0x22, 0x70, 0x3A, 0x13, 0xB7, 0x26, 0x60, 0xBA, 0x1B, 0x94, 0xAA, 0x40, 0x38, 0x00, 0xFA, 0xB2,
    0xE2, 0xA2, 0x67, 0x32, 0x32, 0x12, 0x32, 0xB2, 0x32, 0x32, 0x32, 0x32, 0x75, 0xA3, 0x26, 0x7B,
    0x83, 0x26, 0xF9, 0x83, 0x2E, 0xFF, 0xE3, 0x16, 0x7D, 0xC0, 0x1E, 0x63, 0x21, 0x07, 0xE3, 0x01,
];

const fn build_crc16_table() -> [u16; 256] {
    let mut t = [0u16; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut v = (i as u16) << 8;
        let mut b = 0;
        while b < 8 {
            if (v & 0x8000) != 0 {
                v = (v << 1) ^ 0x8005;
            } else {
                v <<= 1;
            }
            b += 1;
        }
        t[i] = v;
        i += 1;
    }
    t
}

const CRC16_TABLE: [u16; 256] = build_crc16_table();

fn crc16_umts(data: &[u8]) -> u16 {
    let mut sum = 0u16;
    for &b in data {
        sum = (sum << 8) ^ CRC16_TABLE[((sum >> 8) as u8 ^ b) as usize];
    }
    sum
}

/// CRI HCA resolution curve (`curve_position = 0..=65`).
const INVERT_TABLE: [u8; 66] = [
    14, 14, 14, 14, 14, 14, 13, 13, 13, 13, 13, 13, 12, 12, 12, 12,
    12, 12, 11, 11, 11, 11, 11, 11, 10, 10, 10, 10, 10, 10, 10,  9,
     9,  9,  9,  9,  9,  8,  8,  8,  8,  8,  8,  7,  6,  6,  5,  4,
     4,  4,  3,  3,  3,  2,  2,  2,  2,  1,  1,  1,  1,  1,  1,  1,
     1,  1,
];

/// Coded resolution (0..=15) -> maximum peek bits.
const MAX_BIT_TABLE: [u8; 16] = [0, 2, 3, 3, 4, 4, 4, 4, 5, 6, 7, 8, 9, 10, 11, 12];

/// Huffman bit lengths for small resolutions (`res = 0..=7`, indexed by `(res << 4) | peek_code`).
const READ_BIT_TABLE: [u8; 128] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    1, 1, 2, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    2, 2, 2, 2, 2, 2, 3, 3, 0, 0, 0, 0, 0, 0, 0, 0,
    2, 2, 3, 3, 3, 3, 3, 3, 0, 0, 0, 0, 0, 0, 0, 0,
    3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 4, 4,
    3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4,
    3, 3, 3, 3, 3, 3, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4,
    3, 3, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4, 4,
];

/// Huffman decoded values for small resolutions (`res = 0..=7`, indexed by `(res << 4) | peek_code`).
const READ_VAL_TABLE: [i8; 128] = [
    0, 0, 0,  0,  0,  0,  0,  0,  0,  0, 0,  0, 0,  0, 0,  0,
    0, 0, 1, -1,  0,  0,  0,  0,  0,  0, 0,  0, 0,  0, 0,  0,
    0, 0, 1,  1, -1, -1,  2, -2,  0,  0, 0,  0, 0,  0, 0,  0,
    0, 0, 1, -1,  2, -2,  3, -3,  0,  0, 0,  0, 0,  0, 0,  0,
    0, 0, 1,  1, -1, -1,  2,  2, -2, -2, 3,  3,-3, -3, 4, -4,
    0, 0, 1,  1, -1, -1,  2,  2, -2, -2, 3, -3, 4, -4, 5, -5,
    0, 0, 1,  1, -1, -1,  2, -2,  3, -3, 4, -4, 5, -5, 6, -6,
    0, 0, 1, -1,  2, -2,  3, -3,  4, -4, 5, -5, 6, -6, 7, -7,
];

/// Exact IEEE-754 CRI HCA 128-point MDCT window (with sign baked into second half for overlap-add).
const IMDCT_WINDOW_HEX: [u32; 128] = [
    0x3A3504F0, 0x3B0183B8, 0x3B70C538, 0x3BBB9268, 0x3C04A809, 0x3C308200, 0x3C61284C, 0x3C8B3F17,
    0x3CA83992, 0x3CC77FBD, 0x3CE91110, 0x3D0677CD, 0x3D198FC4, 0x3D2DD35C, 0x3D434643, 0x3D59ECC1,
    0x3D71CBA8, 0x3D85741E, 0x3D92A413, 0x3DA078B4, 0x3DAEF522, 0x3DBE1C9E, 0x3DCDF27B, 0x3DDE7A1D,
    0x3DEFB6ED, 0x3E00D62B, 0x3E0A2EDA, 0x3E13E72A, 0x3E1E00B1, 0x3E287CF2, 0x3E335D55, 0x3E3EA321,
    0x3E4A4F75, 0x3E56633F, 0x3E62DF37, 0x3E6FC3D1, 0x3E7D1138, 0x3E8563A2, 0x3E8C72B7, 0x3E93B561,
    0x3E9B2AEF, 0x3EA2D26F, 0x3EAAAAAB, 0x3EB2B222, 0x3EBAE706, 0x3EC34737, 0x3ECBD03D, 0x3ED47F46,
    0x3EDD5128, 0x3EE6425C, 0x3EEF4EFF, 0x3EF872D7, 0x3F00D4A9, 0x3F0576CA, 0x3F0A1D3B, 0x3F0EC548,
    0x3F136C25, 0x3F180EF2, 0x3F1CAAC2, 0x3F213CA2, 0x3F25C1A5, 0x3F2A36E7, 0x3F2E9998, 0x3F32E705,
    0xBF371C9E, 0xBF3B37FE, 0xBF3F36F2, 0xBF431780, 0xBF46D7E6, 0xBF4A76A4, 0xBF4DF27C, 0xBF514A6F,
    0xBF547DC5, 0xBF578C03, 0xBF5A74EE, 0xBF5D3887, 0xBF5FD707, 0xBF6250DA, 0xBF64A699, 0xBF66D908,
    0xBF68E90E, 0xBF6AD7B1, 0xBF6CA611, 0xBF6E5562, 0xBF6FE6E7, 0xBF715BEF, 0xBF72B5D1, 0xBF73F5E6,
    0xBF751D89, 0xBF762E13, 0xBF7728D7, 0xBF780F20, 0xBF78E234, 0xBF79A34C, 0xBF7A5397, 0xBF7AF439,
    0xBF7B8648, 0xBF7C0ACE, 0xBF7C82C8, 0xBF7CEF26, 0xBF7D50CB, 0xBF7DA88E, 0xBF7DF737, 0xBF7E3D86,
    0xBF7E7C2A, 0xBF7EB3CC, 0xBF7EE507, 0xBF7F106C, 0xBF7F3683, 0xBF7F57CA, 0xBF7F74B6, 0xBF7F8DB6,
    0xBF7FA32E, 0xBF7FB57B, 0xBF7FC4F6, 0xBF7FD1ED, 0xBF7FDCAD, 0xBF7FE579, 0xBF7FEC90, 0xBF7FF22E,
    0xBF7FF688, 0xBF7FF9D0, 0xBF7FFC32, 0xBF7FFDDA, 0xBF7FFEED, 0xBF7FFF8F, 0xBF7FFFDF, 0xBF7FFFFC,
];

/// Base ATH curve (41856 Hz reference) used only when an HCA file sets `ath_type == 1`.
const ATH_BASE_CURVE: [u8; 656] = [
    0x78, 0x5F, 0x56, 0x51, 0x4E, 0x4C, 0x4B, 0x49, 0x48, 0x48, 0x47, 0x46, 0x46, 0x45, 0x45, 0x45,
    0x44, 0x44, 0x44, 0x44, 0x43, 0x43, 0x43, 0x43, 0x43, 0x43, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42,
    0x42, 0x42, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x40, 0x40, 0x40, 0x40,
    0x40, 0x40, 0x40, 0x40, 0x40, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F,
    0x3F, 0x3F, 0x3F, 0x3E, 0x3E, 0x3E, 0x3E, 0x3E, 0x3E, 0x3D, 0x3D, 0x3D, 0x3D, 0x3D, 0x3D, 0x3D,
    0x3C, 0x3C, 0x3C, 0x3C, 0x3C, 0x3C, 0x3C, 0x3C, 0x3B, 0x3B, 0x3B, 0x3B, 0x3B, 0x3B, 0x3B, 0x3B,
    0x3B, 0x3B, 0x3B, 0x3B, 0x3B, 0x3B, 0x3B, 0x3B, 0x3B, 0x3B, 0x3B, 0x3B, 0x3B, 0x3B, 0x3B, 0x3B,
    0x3B, 0x3B, 0x3B, 0x3B, 0x3B, 0x3B, 0x3B, 0x3B, 0x3C, 0x3C, 0x3C, 0x3C, 0x3C, 0x3C, 0x3C, 0x3C,
    0x3D, 0x3D, 0x3D, 0x3D, 0x3D, 0x3D, 0x3D, 0x3D, 0x3E, 0x3E, 0x3E, 0x3E, 0x3E, 0x3E, 0x3E, 0x3F,
    0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F, 0x3F,
    0x3F, 0x3F, 0x3F, 0x3F, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40,
    0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x40, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41,
    0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41,
    0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x41, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42,
    0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x42, 0x43, 0x43, 0x43,
    0x43, 0x43, 0x43, 0x43, 0x43, 0x43, 0x43, 0x43, 0x43, 0x43, 0x43, 0x43, 0x43, 0x43, 0x44, 0x44,
    0x44, 0x44, 0x44, 0x44, 0x44, 0x44, 0x44, 0x44, 0x44, 0x44, 0x44, 0x44, 0x45, 0x45, 0x45, 0x45,
    0x45, 0x45, 0x45, 0x45, 0x45, 0x45, 0x45, 0x45, 0x46, 0x46, 0x46, 0x46, 0x46, 0x46, 0x46, 0x46,
    0x46, 0x46, 0x47, 0x47, 0x47, 0x47, 0x47, 0x47, 0x47, 0x47, 0x47, 0x47, 0x48, 0x48, 0x48, 0x48,
    0x48, 0x48, 0x48, 0x48, 0x49, 0x49, 0x49, 0x49, 0x49, 0x49, 0x49, 0x49, 0x4A, 0x4A, 0x4A, 0x4A,
    0x4A, 0x4A, 0x4A, 0x4A, 0x4B, 0x4B, 0x4B, 0x4B, 0x4B, 0x4B, 0x4B, 0x4C, 0x4C, 0x4C, 0x4C, 0x4C,
    0x4C, 0x4D, 0x4D, 0x4D, 0x4D, 0x4D, 0x4D, 0x4E, 0x4E, 0x4E, 0x4E, 0x4E, 0x4E, 0x4F, 0x4F, 0x4F,
    0x4F, 0x4F, 0x4F, 0x50, 0x50, 0x50, 0x50, 0x50, 0x51, 0x51, 0x51, 0x51, 0x51, 0x52, 0x52, 0x52,
    0x52, 0x52, 0x53, 0x53, 0x53, 0x53, 0x54, 0x54, 0x54, 0x54, 0x54, 0x55, 0x55, 0x55, 0x55, 0x56,
    0x56, 0x56, 0x56, 0x57, 0x57, 0x57, 0x57, 0x57, 0x58, 0x58, 0x58, 0x59, 0x59, 0x59, 0x59, 0x5A,
    0x5A, 0x5A, 0x5A, 0x5B, 0x5B, 0x5B, 0x5B, 0x5C, 0x5C, 0x5C, 0x5D, 0x5D, 0x5D, 0x5D, 0x5E, 0x5E,
    0x5E, 0x5F, 0x5F, 0x5F, 0x60, 0x60, 0x60, 0x61, 0x61, 0x61, 0x61, 0x62, 0x62, 0x62, 0x63, 0x63,
    0x63, 0x64, 0x64, 0x64, 0x65, 0x65, 0x66, 0x66, 0x66, 0x67, 0x67, 0x67, 0x68, 0x68, 0x68, 0x69,
    0x69, 0x6A, 0x6A, 0x6A, 0x6B, 0x6B, 0x6B, 0x6C, 0x6C, 0x6D, 0x6D, 0x6D, 0x6E, 0x6E, 0x6F, 0x6F,
    0x70, 0x70, 0x70, 0x71, 0x71, 0x72, 0x72, 0x73, 0x73, 0x73, 0x74, 0x74, 0x75, 0x75, 0x76, 0x76,
    0x77, 0x77, 0x78, 0x78, 0x78, 0x79, 0x79, 0x7A, 0x7A, 0x7B, 0x7B, 0x7C, 0x7C, 0x7D, 0x7D, 0x7E,
    0x7E, 0x7F, 0x7F, 0x80, 0x80, 0x81, 0x81, 0x82, 0x83, 0x83, 0x84, 0x84, 0x85, 0x85, 0x86, 0x86,
    0x87, 0x88, 0x88, 0x89, 0x89, 0x8A, 0x8A, 0x8B, 0x8C, 0x8C, 0x8D, 0x8D, 0x8E, 0x8F, 0x8F, 0x90,
    0x90, 0x91, 0x92, 0x92, 0x93, 0x94, 0x94, 0x95, 0x95, 0x96, 0x97, 0x97, 0x98, 0x99, 0x99, 0x9A,
    0x9B, 0x9B, 0x9C, 0x9D, 0x9D, 0x9E, 0x9F, 0xA0, 0xA0, 0xA1, 0xA2, 0xA2, 0xA3, 0xA4, 0xA5, 0xA5,
    0xA6, 0xA7, 0xA7, 0xA8, 0xA9, 0xAA, 0xAA, 0xAB, 0xAC, 0xAD, 0xAE, 0xAE, 0xAF, 0xB0, 0xB1, 0xB1,
    0xB2, 0xB3, 0xB4, 0xB5, 0xB6, 0xB6, 0xB7, 0xB8, 0xB9, 0xBA, 0xBA, 0xBB, 0xBC, 0xBD, 0xBE, 0xBF,
    0xC0, 0xC1, 0xC1, 0xC2, 0xC3, 0xC4, 0xC5, 0xC6, 0xC7, 0xC8, 0xC9, 0xC9, 0xCA, 0xCB, 0xCC, 0xCD,
    0xCE, 0xCF, 0xD0, 0xD1, 0xD2, 0xD3, 0xD4, 0xD5, 0xD6, 0xD7, 0xD8, 0xD9, 0xDA, 0xDB, 0xDC, 0xDD,
    0xDE, 0xDF, 0xE0, 0xE1, 0xE2, 0xE3, 0xE4, 0xE5, 0xE6, 0xE7, 0xE8, 0xE9, 0xEA, 0xEB, 0xED, 0xEE,
    0xEF, 0xF0, 0xF1, 0xF2, 0xF3, 0xF4, 0xF5, 0xF7, 0xF8, 0xF9, 0xFA, 0xFB, 0xFC, 0xFD, 0xFF, 0xFF,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChannelType {
    Discrete,
    StereoPrimary,
    StereoSecondary,
}

#[derive(Debug, Clone)]
pub struct HcaHeader {
    pub version: u16,
    pub header_size: usize,
    pub channels: usize,
    pub sample_rate: u32,
    pub frame_count: usize,
    pub inserted_samples: usize,
    pub appended_samples: usize,
    pub frame_size: usize,
    pub min_resolution: u8,
    pub max_resolution: u8,
    pub track_count: usize,
    pub channel_config: u8,
    pub total_band_count: usize,
    pub base_band_count: usize,
    pub stereo_band_count: usize,
    pub bands_per_hfr_group: usize,
    pub hfr_band_count: usize,
    pub hfr_group_count: usize,
    pub use_ath: bool,
    pub cipher_type: u16,
    pub rva_volume: f32,
}

fn read_u16_be(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_be_bytes(d.get(o..o + 2)?.try_into().ok()?))
}

fn read_u32_be(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes(d.get(o..o + 4)?.try_into().ok()?))
}

fn read_f32_be(d: &[u8], o: usize) -> Option<f32> {
    Some(f32::from_be_bytes(d.get(o..o + 4)?.try_into().ok()?))
}

fn chunk_tag_ascii(bytes: &[u8]) -> [u8; 4] {
    [
        bytes[0] & 0x7F,
        bytes[1] & 0x7F,
        bytes[2] & 0x7F,
        bytes[3] & 0x7F,
    ]
}

/// Parse and CRC-16 verify a CRI HCA header block starting at `"HCA\0"`.
pub fn parse_hca_header(hca_bytes: &[u8]) -> Result<HcaHeader, String> {
    if hca_bytes.len() < 8 {
        return Err("HCA header too short (< 8 bytes)".to_string());
    }
    if &chunk_tag_ascii(&hca_bytes[0..4]) != b"HCA\0" {
        return Err(format!("invalid HCA magic: {:?}", &hca_bytes[0..4]));
    }
    let version = read_u16_be(hca_bytes, 4).unwrap_or(0);
    let header_size = read_u16_be(hca_bytes, 6).unwrap_or(0) as usize;
    if header_size < 16 || header_size > hca_bytes.len() {
        return Err(format!(
            "invalid HCA header_size={header_size} (available={})",
            hca_bytes.len()
        ));
    }

    let hdr = &hca_bytes[..header_size];
    let calc_crc = crc16_umts(&hdr[..header_size - 2]);
    let stored_crc = read_u16_be(hdr, header_size - 2).unwrap_or(0);
    if calc_crc != stored_crc {
        return Err(format!(
            "HCA header CRC16 mismatch: calc=0x{calc_crc:04x} stored=0x{stored_crc:04x}"
        ));
    }

    let mut channels = 0usize;
    let mut sample_rate = 0u32;
    let mut frame_count = 0usize;
    let mut inserted_samples = 0usize;
    let mut appended_samples = 0usize;

    let mut frame_size = 0usize;
    let mut min_resolution = 1u8;
    let mut max_resolution = 15u8;
    let mut track_count = 1usize;
    let mut channel_config = 0u8;
    let mut total_band_count = 128usize;
    let mut base_band_count = 128usize;
    let mut stereo_band_count = 0usize;
    let mut bands_per_hfr_group = 0usize;

    let mut use_ath = version < 0x0200;
    let mut cipher_type = 0u16;
    let mut rva_volume = 1.0f32;

    let mut pos = 8usize;
    let end = header_size - 2;
    while pos + 4 <= end {
        let tag = chunk_tag_ascii(&hdr[pos..pos + 4]);
        match &tag {
            b"fmt\0" => {
                if pos + 16 > end {
                    return Err("truncated HCA fmt chunk".to_string());
                }
                channels = hdr[pos + 4] as usize;
                sample_rate = ((hdr[pos + 5] as u32) << 16)
                    | ((hdr[pos + 6] as u32) << 8)
                    | (hdr[pos + 7] as u32);
                frame_count = read_u32_be(hdr, pos + 8).unwrap_or(0) as usize;
                inserted_samples = read_u16_be(hdr, pos + 12).unwrap_or(0) as usize;
                appended_samples = read_u16_be(hdr, pos + 14).unwrap_or(0) as usize;
                pos += 16;
            }
            b"comp" => {
                if pos + 16 > end {
                    return Err("truncated HCA comp chunk".to_string());
                }
                frame_size = read_u16_be(hdr, pos + 4).unwrap_or(0) as usize;
                min_resolution = hdr[pos + 6];
                max_resolution = hdr[pos + 7];
                track_count = (hdr[pos + 8] as usize).max(1);
                channel_config = hdr[pos + 9];
                total_band_count = hdr[pos + 10] as usize;
                base_band_count = hdr[pos + 11] as usize;
                stereo_band_count = hdr[pos + 12] as usize;
                bands_per_hfr_group = hdr[pos + 13] as usize;
                pos += 16;
            }
            b"dec\0" => {
                if pos + 12 > end {
                    return Err("truncated HCA dec chunk".to_string());
                }
                frame_size = read_u16_be(hdr, pos + 4).unwrap_or(0) as usize;
                min_resolution = hdr[pos + 6];
                max_resolution = hdr[pos + 7];
                total_band_count = hdr[pos + 8] as usize + 1;
                base_band_count = hdr[pos + 9] as usize + 1;
                track_count = ((hdr[pos + 10] >> 4) as usize).max(1);
                channel_config = hdr[pos + 10] & 0x0F;
                let stereo_type = hdr[pos + 11];
                if stereo_type == 0 {
                    base_band_count = total_band_count;
                    stereo_band_count = 0;
                } else {
                    stereo_band_count = total_band_count.saturating_sub(base_band_count);
                }
                pos += 12;
            }
            b"vbr\0" => pos += 8,
            b"ath\0" => {
                if pos + 6 > end {
                    break;
                }
                use_ath = read_u16_be(hdr, pos + 4).unwrap_or(0) == 1;
                pos += 6;
            }
            b"loop" => pos += 16,
            b"ciph" => {
                if pos + 6 > end {
                    break;
                }
                cipher_type = read_u16_be(hdr, pos + 4).unwrap_or(0);
                pos += 6;
            }
            b"rva\0" => {
                if pos + 8 > end {
                    break;
                }
                let v = read_f32_be(hdr, pos + 4).unwrap_or(1.0);
                if v.is_finite() && v > 0.0 && v <= 16.0 {
                    rva_volume = v;
                }
                pos += 8;
            }
            b"comm" => {
                if pos + 5 > end {
                    break;
                }
                let len = hdr[pos + 4] as usize;
                pos = pos.saturating_add(5 + len);
            }
            b"pad\0" | [0, 0, 0, 0] => break,
            _ => break,
        }
    }

    if channels == 0 || channels > 16 {
        return Err(format!("invalid HCA channel count {channels}"));
    }
    if sample_rate == 0 {
        return Err("invalid HCA sample rate 0".to_string());
    }
    if frame_size < 8 {
        return Err(format!("invalid HCA frame_size {frame_size}"));
    }
    if total_band_count > SAMPLES_PER_SUBFRAME || base_band_count + stereo_band_count > SAMPLES_PER_SUBFRAME {
        return Err(format!(
            "invalid HCA band counts total={total_band_count} base={base_band_count} stereo={stereo_band_count}"
        ));
    }
    if cipher_type != 0 {
        return Err(format!(
            "unsupported HCA cipher_type={cipher_type} (only unencrypted ciph=0 is supported)"
        ));
    }

    let hfr_band_count = total_band_count.saturating_sub(base_band_count + stereo_band_count);
    let hfr_group_count = if bands_per_hfr_group > 0 {
        hfr_band_count.div_ceil(bands_per_hfr_group)
    } else {
        0
    };

    Ok(HcaHeader {
        version,
        header_size,
        channels,
        sample_rate,
        frame_count,
        inserted_samples,
        appended_samples,
        frame_size,
        min_resolution,
        max_resolution,
        track_count,
        channel_config,
        total_band_count,
        base_band_count,
        stereo_band_count,
        bands_per_hfr_group,
        hfr_band_count,
        hfr_group_count,
        use_ath,
        cipher_type,
        rva_volume,
    })
}

struct BitReader<'a> {
    data: &'a [u8],
    bit_pos: usize,
    bit_len: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            bit_pos: 0,
            bit_len: data.len() * 8,
        }
    }

    #[inline]
    fn remaining(&self) -> isize {
        self.bit_len as isize - self.bit_pos as isize
    }

    #[inline]
    fn peek_bits(&self, count: usize) -> u32 {
        if count == 0 {
            return 0;
        }
        let mut v = 0u32;
        let mut p = self.bit_pos;
        for _ in 0..count {
            let byte = self.data.get(p >> 3).copied().unwrap_or(0);
            let bit = (byte >> (7 - (p & 7))) & 1;
            v = (v << 1) | bit as u32;
            p += 1;
        }
        v
    }

    #[inline]
    fn read_bits(&mut self, count: usize) -> u32 {
        let v = self.peek_bits(count);
        self.bit_pos += count;
        v
    }

    #[inline]
    fn advance(&mut self, count: usize) {
        self.bit_pos += count;
    }
}

struct Mdct128 {
    sin_tables: Vec<Vec<f64>>,
    cos_tables: Vec<Vec<f64>>,
    shuffle: [usize; SAMPLES_PER_SUBFRAME],
    window: [f64; SAMPLES_PER_SUBFRAME],
    scale: f64,
}

impl Mdct128 {
    fn new() -> Self {
        let mut sin_tables = Vec::with_capacity(MDCT_BITS + 1);
        let mut cos_tables = Vec::with_capacity(MDCT_BITS + 1);
        for bits in 0..=MDCT_BITS {
            let size = 1usize << bits;
            let mut s = Vec::with_capacity(size);
            let mut c = Vec::with_capacity(size);
            for i in 0..size {
                let angle = std::f64::consts::PI * (4 * i + 1) as f64 / (4 * size) as f64;
                s.push(angle.sin());
                c.push(angle.cos());
            }
            sin_tables.push(s);
            cos_tables.push(c);
        }

        let mut shuffle = [0usize; SAMPLES_PER_SUBFRAME];
        for (i, slot) in shuffle.iter_mut().enumerate() {
            let gray = i ^ (i >> 1);
            *slot = (gray as u32).reverse_bits() as usize >> (32 - MDCT_BITS);
        }

        let mut window = [0.0f64; SAMPLES_PER_SUBFRAME];
        for (dst, &hex) in window.iter_mut().zip(IMDCT_WINDOW_HEX.iter()) {
            *dst = f32::from_bits(hex) as f64;
        }

        Self {
            sin_tables,
            cos_tables,
            shuffle,
            window,
            scale: (2.0 / SAMPLES_PER_SUBFRAME as f64).sqrt(),
        }
    }

    fn dct4(&self, input: &[f64; SAMPLES_PER_SUBFRAME], output: &mut [f64; SAMPLES_PER_SUBFRAME]) {
        let mut temp = [0.0f64; SAMPLES_PER_SUBFRAME];
        let half = SAMPLES_PER_SUBFRAME / 2;
        let last = SAMPLES_PER_SUBFRAME - 1;
        let sin_top = &self.sin_tables[MDCT_BITS];
        let cos_top = &self.cos_tables[MDCT_BITS];

        for i in 0..half {
            let i2 = i * 2;
            let a = input[i2];
            let b = input[last - i2];
            let s = sin_top[i];
            let c = cos_top[i];
            temp[i2] = a * c + b * s;
            temp[i2 + 1] = a * s - b * c;
        }

        let stage_count = MDCT_BITS - 1;
        for stage in 0..stage_count {
            let block_count = 1usize << stage;
            let block_size_bits = stage_count - stage;
            let block_half_bits = block_size_bits - 1;
            let block_size = 1usize << block_size_bits;
            let block_half = 1usize << block_half_bits;
            let sin_t = &self.sin_tables[block_half_bits];
            let cos_t = &self.cos_tables[block_half_bits];

            for block in 0..block_count {
                for i in 0..block_half {
                    let front = (block * block_size + i) * 2;
                    let back = front + block_size;
                    let a = temp[front] - temp[back];
                    let b = temp[front + 1] - temp[back + 1];
                    let s = sin_t[i];
                    let c = cos_t[i];
                    temp[front] += temp[back];
                    temp[front + 1] += temp[back + 1];
                    temp[back] = a * c + b * s;
                    temp[back + 1] = a * s - b * c;
                }
            }
        }

        for i in 0..SAMPLES_PER_SUBFRAME {
            output[i] = temp[self.shuffle[i]] * self.scale;
        }
    }

    fn run_imdct(
        &self,
        input: &[f64; SAMPLES_PER_SUBFRAME],
        prev: &mut [f64; SAMPLES_PER_SUBFRAME],
        output: &mut [f64; SAMPLES_PER_SUBFRAME],
    ) {
        let mut dct = [0.0f64; SAMPLES_PER_SUBFRAME];
        self.dct4(input, &mut dct);

        let size = SAMPLES_PER_SUBFRAME;
        let half = size / 2;
        for i in 0..half {
            // IMDCT_WINDOW_HEX already carries the negative sign in indices 64..128.
            output[i] = self.window[i] * dct[i + half] + prev[i];
            output[i + half] = self.window[i + half] * dct[size - 1 - i] - prev[i + half];
            prev[i] = self.window[size - 1 - i] * dct[half - i - 1];
            prev[i + half] = self.window[half - i - 1] * dct[i];
        }
    }
}

struct ChannelState {
    kind: ChannelType,
    coded_count: usize,
    scale_factors: [u8; SAMPLES_PER_SUBFRAME],
    resolution: [u8; SAMPLES_PER_SUBFRAME],
    gain: [f64; SAMPLES_PER_SUBFRAME],
    intensity: [u8; SUBFRAMES_PER_FRAME],
    hfr_scales: [u8; 8],
    quantized: [[i32; SAMPLES_PER_SUBFRAME]; SUBFRAMES_PER_FRAME],
    spectra: [[f64; SAMPLES_PER_SUBFRAME]; SUBFRAMES_PER_FRAME],
    imdct_prev: [f64; SAMPLES_PER_SUBFRAME],
    pcm: [[f64; SAMPLES_PER_SUBFRAME]; SUBFRAMES_PER_FRAME],
}

impl ChannelState {
    fn new(kind: ChannelType, coded_count: usize) -> Self {
        Self {
            kind,
            coded_count,
            scale_factors: [0; SAMPLES_PER_SUBFRAME],
            resolution: [0; SAMPLES_PER_SUBFRAME],
            gain: [0.0; SAMPLES_PER_SUBFRAME],
            intensity: [0; SUBFRAMES_PER_FRAME],
            hfr_scales: [0; 8],
            quantized: [[0; SAMPLES_PER_SUBFRAME]; SUBFRAMES_PER_FRAME],
            spectra: [[0.0; SAMPLES_PER_SUBFRAME]; SUBFRAMES_PER_FRAME],
            imdct_prev: [0.0; SAMPLES_PER_SUBFRAME],
            pcm: [[0.0; SAMPLES_PER_SUBFRAME]; SUBFRAMES_PER_FRAME],
        }
    }
}

fn channel_types(hdr: &HcaHeader) -> Vec<ChannelType> {
    let ch_per_track = (hdr.channels / hdr.track_count.max(1)).max(1);
    if hdr.stereo_band_count == 0 || ch_per_track == 1 {
        return vec![ChannelType::Discrete; hdr.channels];
    }
    let pattern: &[ChannelType] = match ch_per_track {
        2 => &[ChannelType::StereoPrimary, ChannelType::StereoSecondary],
        3 => &[ChannelType::StereoPrimary, ChannelType::StereoSecondary, ChannelType::Discrete],
        4 if hdr.channel_config != 0 => &[
            ChannelType::StereoPrimary,
            ChannelType::StereoSecondary,
            ChannelType::Discrete,
            ChannelType::Discrete,
        ],
        4 => &[
            ChannelType::StereoPrimary,
            ChannelType::StereoSecondary,
            ChannelType::StereoPrimary,
            ChannelType::StereoSecondary,
        ],
        5 if hdr.channel_config > 2 => &[
            ChannelType::StereoPrimary,
            ChannelType::StereoSecondary,
            ChannelType::Discrete,
            ChannelType::Discrete,
            ChannelType::Discrete,
        ],
        5 => &[
            ChannelType::StereoPrimary,
            ChannelType::StereoSecondary,
            ChannelType::Discrete,
            ChannelType::StereoPrimary,
            ChannelType::StereoSecondary,
        ],
        6 => &[
            ChannelType::StereoPrimary,
            ChannelType::StereoSecondary,
            ChannelType::Discrete,
            ChannelType::Discrete,
            ChannelType::StereoPrimary,
            ChannelType::StereoSecondary,
        ],
        7 => &[
            ChannelType::StereoPrimary,
            ChannelType::StereoSecondary,
            ChannelType::Discrete,
            ChannelType::Discrete,
            ChannelType::StereoPrimary,
            ChannelType::StereoSecondary,
            ChannelType::Discrete,
        ],
        8 => &[
            ChannelType::StereoPrimary,
            ChannelType::StereoSecondary,
            ChannelType::Discrete,
            ChannelType::Discrete,
            ChannelType::StereoPrimary,
            ChannelType::StereoSecondary,
            ChannelType::StereoPrimary,
            ChannelType::StereoSecondary,
        ],
        _ => return vec![ChannelType::Discrete; hdr.channels],
    };
    let mut out = Vec::with_capacity(hdr.channels);
    for i in 0..hdr.channels {
        out.push(pattern[i % pattern.len()]);
    }
    out
}

fn build_ath_curve(sample_rate: u32, use_ath: bool) -> [u8; SAMPLES_PER_SUBFRAME] {
    let mut ath = [0u8; SAMPLES_PER_SUBFRAME];
    if !use_ath {
        return ath;
    }
    let mut acc = 0usize;
    let sr = sample_rate as usize;
    let mut i = 0usize;
    while i < SAMPLES_PER_SUBFRAME {
        acc += sr;
        let idx = acc >> 13;
        if idx >= ATH_BASE_CURVE.len() {
            break;
        }
        ath[i] = ATH_BASE_CURVE[idx];
        i += 1;
    }
    while i < SAMPLES_PER_SUBFRAME {
        ath[i] = 0xFF;
        i += 1;
    }
    ath
}

fn build_dequant_tables() -> ([f64; 64], [f64; 16], [f64; 128], [f64; 16]) {
    let base = 2.0_f64.powf(53.0 / 128.0);
    let sqrt128 = 128.0_f64.sqrt();

    let mut dequant_scale = [0.0f64; 64];
    for (i, slot) in dequant_scale.iter_mut().enumerate() {
        *slot = sqrt128 * base.powi(i as i32 - 63);
    }

    let mut step_size = [0.0f64; 16];
    for r in 1..16 {
        let max_val = if r < 8 { r } else { (1usize << (r - 4)) - 1 };
        step_size[r] = 1.0 / (max_val as f64 + 0.5);
    }

    let mut scale_conv = [0.0f64; 128];
    for i in 2..127 {
        scale_conv[i] = base.powi(i as i32 - 64);
    }

    let mut intensity_ratio = [0.0f64; 16];
    for i in 0..15 {
        intensity_ratio[i] = (28 - (i as i32) * 2) as f64 / 14.0;
    }

    (dequant_scale, step_size, scale_conv, intensity_ratio)
}

#[inline]
fn calculate_resolution(sf: u8, noise_level: i32, min_res: u8, max_res: u8) -> u8 {
    if sf == 0 {
        return 0;
    }
    let curve_pos = noise_level + 1 - ((5 * sf as i32) >> 1);
    let raw = if curve_pos < 0 {
        15u8
    } else if curve_pos <= 65 {
        INVERT_TABLE[curve_pos as usize]
    } else {
        0u8
    };
    raw.clamp(min_res, max_res)
}

/// Decode an FFXIV SCD `0x1A` (CRI HCA) track from its `aux` slice and compressed `payload` bytes.
///
/// Automatically locates the embedded `"HCA\0"` header inside `aux`, detects FFXIV SCD XOR
/// deobfuscation (`aux[0] == 0x02`), verifies CRC-16 on header + every frame, and returns
/// `(channels, sample_rate, interleaved_f32_pcm)` clamped cleanly to `[-1.0, 1.0]`.
pub fn decode_scd_hca(aux: &[u8], payload: &[u8]) -> Result<(u32, u32, Vec<f32>), String> {
    let hca_pos = aux
        .windows(4)
        .position(|w| &chunk_tag_ascii(w) == b"HCA\0")
        .ok_or_else(|| "SCD 0x1A aux chunk missing 'HCA\\0' header".to_string())?;
    let hdr = parse_hca_header(&aux[hca_pos..])?;

    // Detect FFXIV SCD container XOR mode (`aux[0] == 0x02` before the HCA header).
    let encode_mode = if hca_pos >= 4 { aux[0] } else { 0 };
    let decrypted_buf: Vec<u8>;
    let frames_bytes: &[u8] = if encode_mode == 0x02 {
        let dsz = payload.len();
        let b1 = (dsz & 0x7F) as u8;
        let b2 = dsz & 0x3F;
        let shift = hdr.header_size;
        decrypted_buf = payload
            .iter()
            .enumerate()
            .map(|(i, &b)| b ^ FFXIV_SCD_XOR_TABLE[(b2 + shift + i) & 0xFF] ^ b1)
            .collect();
        &decrypted_buf
    } else if encode_mode == 0x00 {
        payload
    } else {
        return Err(format!("unsupported SCD HCA encode_mode=0x{encode_mode:02x}"));
    };

    decode_hca_frames(&hdr, frames_bytes)
}

/// Decode raw (already un-XORed) CRI HCA audio frames using a parsed `HcaHeader`.
pub fn decode_hca_frames(hdr: &HcaHeader, frames_bytes: &[u8]) -> Result<(u32, u32, Vec<f32>), String> {
    let avail_frames = frames_bytes.len() / hdr.frame_size;
    let total_frames = hdr.frame_count.min(avail_frames);
    if total_frames == 0 {
        return Err("HCA stream contains 0 complete frames".to_string());
    }

    let (dequant_scale, step_size, scale_conv, intensity_ratio) = build_dequant_tables();
    let ath_curve = build_ath_curve(hdr.sample_rate, hdr.use_ath);
    let mdct = Mdct128::new();

    let ch_types = channel_types(hdr);
    let mut channels: Vec<ChannelState> = ch_types
        .into_iter()
        .map(|kind| {
            let coded = if kind == ChannelType::StereoSecondary {
                hdr.base_band_count
            } else {
                hdr.base_band_count + hdr.stereo_band_count
            };
            ChannelState::new(kind, coded)
        })
        .collect();

    let raw_total_samples = total_frames * SAMPLES_PER_FRAME;
    let trimmed_samples = raw_total_samples
        .saturating_sub(hdr.inserted_samples)
        .saturating_sub(hdr.appended_samples);
    let out_frames_count = if trimmed_samples > 0 {
        trimmed_samples
    } else {
        raw_total_samples
    };
    let out_ch = hdr.channels.min(2); // Mix/keep mono or stereo (all FFXIV SE_UI tracks are 1ch or 2ch)
    let mut out = vec![0.0f32; out_frames_count * out_ch];
    let vol = hdr.rva_volume as f64;

    for frame_idx in 0..total_frames {
        let fr = &frames_bytes[frame_idx * hdr.frame_size..(frame_idx + 1) * hdr.frame_size];
        let sync = read_u16_be(fr, 0).unwrap_or(0);
        if sync != 0xFFFF {
            return Err(format!(
                "HCA frame {frame_idx} invalid sync 0x{sync:04x} (expected 0xFFFF)"
            ));
        }
        let calc_crc = crc16_umts(&fr[..hdr.frame_size - 2]);
        let stored_crc = read_u16_be(fr, hdr.frame_size - 2).unwrap_or(0);
        if calc_crc != stored_crc {
            return Err(format!(
                "HCA frame {frame_idx} CRC16 mismatch: calc=0x{calc_crc:04x} stored=0x{stored_crc:04x}"
            ));
        }

        let mut br = BitReader::new(&fr[2..hdr.frame_size - 2]);
        let acceptable_noise_level = br.read_bits(9) as i32;
        let evaluation_boundary = br.read_bits(7) as i32;
        let packed_noise_level = (acceptable_noise_level << 8) - evaluation_boundary;

        // 1. Unpack per-channel scale factors, resolutions, intensity / HFR
        for ch in &mut channels {
            let delta_bits = br.read_bits(3) as usize;
            if delta_bits == 0 {
                ch.scale_factors.fill(0);
            } else if delta_bits >= 6 {
                for i in 0..ch.coded_count {
                    ch.scale_factors[i] = br.read_bits(6) as u8;
                }
            } else {
                let first = br.read_bits(6) as i32;
                ch.scale_factors[0] = first as u8;
                let escape = (1u32 << delta_bits) - 1;
                let bias = (1i32 << (delta_bits - 1)) - 1;
                for i in 1..ch.coded_count {
                    let d = br.read_bits(delta_bits);
                    if d == escape {
                        ch.scale_factors[i] = br.read_bits(6) as u8;
                    } else {
                        let val = ch.scale_factors[i - 1] as i32 + (d as i32 - bias);
                        if !(0..=63).contains(&val) {
                            return Err(format!(
                                "HCA frame {frame_idx} scale factor out of range ({val}) at band {i}"
                            ));
                        }
                        ch.scale_factors[i] = val as u8;
                    }
                }
            }

            for i in 0..ch.coded_count {
                let noise = ath_curve[i] as i32 + ((packed_noise_level + i as i32) >> 8);
                ch.resolution[i] = calculate_resolution(
                    ch.scale_factors[i],
                    noise,
                    hdr.min_resolution,
                    hdr.max_resolution,
                );
                ch.gain[i] =
                    dequant_scale[ch.scale_factors[i] as usize] * step_size[ch.resolution[i] as usize];
            }

            if ch.kind == ChannelType::StereoSecondary {
                for slot in &mut ch.intensity {
                    *slot = br.read_bits(4) as u8;
                }
            } else if hdr.hfr_group_count > 0 {
                for g in 0..hdr.hfr_group_count.min(8) {
                    ch.hfr_scales[g] = br.read_bits(6) as u8;
                }
            }
        }

        // 2. Unpack & dequantize spectral coefficients across all 8 subframes
        for sf in 0..SUBFRAMES_PER_FRAME {
            for ch in &mut channels {
                for s in 0..ch.coded_count {
                    let res = ch.resolution[s] as usize;
                    let max_bits = MAX_BIT_TABLE[res] as usize;
                    let q: i32 = if res == 0 {
                        0
                    } else if res < 8 {
                        let code = br.peek_bits(max_bits) as usize;
                        let idx = (res << 4) | code;
                        let used = READ_BIT_TABLE[idx] as usize;
                        br.advance(used);
                        READ_VAL_TABLE[idx] as i32
                    } else {
                        let code = br.peek_bits(max_bits);
                        let mag = (code >> 1) as i32;
                        if mag == 0 {
                            br.advance(max_bits - 1);
                            0
                        } else {
                            br.advance(max_bits);
                            if (code & 1) == 0 {
                                mag
                            } else {
                                -mag
                            }
                        }
                    };
                    ch.quantized[sf][s] = q;
                    ch.spectra[sf][s] = (q as f64) * ch.gain[s];
                }
                for s in ch.coded_count..SAMPLES_PER_SUBFRAME {
                    ch.spectra[sf][s] = 0.0;
                }
            }
        }

        if br.remaining() < 0 {
            return Err(format!(
                "HCA frame {frame_idx} bitstream overrun by {} bits",
                -br.remaining()
            ));
        }

        // 3. Reconstruct HFR bands (if any)
        if hdr.hfr_group_count > 0 && hdr.bands_per_hfr_group > 0 {
            let total_b = hdr.total_band_count.min(127);
            let hfr_start = hdr.base_band_count + hdr.stereo_band_count;
            let hfr_count = hdr.hfr_band_count.min(total_b.saturating_sub(hdr.hfr_band_count));
            for ch in &mut channels {
                if ch.kind == ChannelType::StereoSecondary {
                    continue;
                }
                let mut band = 0usize;
                for group in 0..hdr.hfr_group_count.min(8) {
                    for _ in 0..hdr.bands_per_hfr_group {
                        if band >= hfr_count || hfr_start + band >= SAMPLES_PER_SUBFRAME {
                            break;
                        }
                        let high = hfr_start + band;
                        if band + 1 > hfr_start {
                            break;
                        }
                        let low = hfr_start - band - 1;
                        let idx = (ch.hfr_scales[group] as i32 - ch.scale_factors[low] as i32 + 64)
                            .clamp(0, 127) as usize;
                        let sc = scale_conv[idx];
                        for sf in 0..SUBFRAMES_PER_FRAME {
                            ch.spectra[sf][high] = sc * ch.spectra[sf][low];
                        }
                        band += 1;
                    }
                }
            }
        }

        // 4. Apply intensity stereo (if stereo_band_count > 0)
        if hdr.stereo_band_count > 0 {
            let mut c = 0usize;
            while c + 1 < channels.len() {
                if channels[c].kind == ChannelType::StereoPrimary {
                    let (left_slice, right_slice) = channels.split_at_mut(c + 1);
                    let primary = &mut left_slice[c];
                    let secondary = &mut right_slice[0];
                    for sf in 0..SUBFRAMES_PER_FRAME {
                        let ratio_l = intensity_ratio[(secondary.intensity[sf] as usize).min(15)];
                        let ratio_r = ratio_l - 2.0;
                        for b in hdr.base_band_count..hdr.total_band_count.min(SAMPLES_PER_SUBFRAME) {
                            let val = primary.spectra[sf][b];
                            secondary.spectra[sf][b] = val * ratio_r;
                            primary.spectra[sf][b] = val * ratio_l;
                        }
                    }
                }
                c += 1;
            }
        }

        // 5. Run 128-point IMDCT + overlap-add windowing
        for sf in 0..SUBFRAMES_PER_FRAME {
            for ch in &mut channels {
                mdct.run_imdct(&ch.spectra[sf], &mut ch.imdct_prev, &mut ch.pcm[sf]);
            }
        }

        // 6. Write trimmed samples into interleaved f32 output
        let frame_start_sample = frame_idx as isize * SAMPLES_PER_FRAME as isize - hdr.inserted_samples as isize;
        for local_s in 0..SAMPLES_PER_FRAME {
            let out_s = frame_start_sample + local_s as isize;
            if out_s < 0 || (out_s as usize) >= out_frames_count {
                continue;
            }
            let sf = local_s / SAMPLES_PER_SUBFRAME;
            let s = local_s % SAMPLES_PER_SUBFRAME;
            let dst = (out_s as usize) * out_ch;
            for c in 0..out_ch {
                let sample = (channels[c].pcm[sf][s] * vol).clamp(-1.0, 1.0) as f32;
                out[dst + c] = sample;
            }
        }
    }

    Ok((out_ch as u32, hdr.sample_rate, out))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ironworks::sqpack::{Install, SqPack};
    use ironworks::Ironworks;

    use crate::ffxiv_assets::{normalize_ffxiv_root, DEFAULT_FFXIV_ROOT};

    use super::*;

    #[test]
    fn mdct128_fast_dct4_matches_exact_naive_dct4_to_1e_11() {
        let mdct = Mdct128::new();
        let mut input = [0.0f64; SAMPLES_PER_SUBFRAME];
        for (i, slot) in input.iter_mut().enumerate() {
            *slot = ((i as f64 * 0.37).sin() * 0.8) + ((i as f64 * 1.13).cos() * 0.4);
        }
        let mut fast = [0.0f64; SAMPLES_PER_SUBFRAME];
        mdct.dct4(&input, &mut fast);
        let mut max_err = 0.0f64;
        for k in 0..SAMPLES_PER_SUBFRAME {
            let mut exact = 0.0f64;
            for n in 0..SAMPLES_PER_SUBFRAME {
                let angle = std::f64::consts::PI / SAMPLES_PER_SUBFRAME as f64
                    * (k as f64 + 0.5)
                    * (n as f64 + 0.5);
                exact += angle.cos() * input[n];
            }
            exact *= mdct.scale;
            max_err = max_err.max((fast[k] - exact).abs());
        }
        assert!(max_err < 1e-11, "fast DCT-IV diverged from exact DCT-IV: max_err={max_err}");
    }

    #[test]
    fn hca_parser_rejects_corrupt_or_bad_crc_headers_safely() {
        assert!(parse_hca_header(&[]).is_err());
        assert!(parse_hca_header(b"NOTHCA00").is_err());
        // Valid magic + length=16, corrupted CRC16
        let bad = [b'H', b'C', b'A', 0, 0x02, 0x00, 0x00, 0x10, 0, 0, 0, 0, 0, 0, 0xDE, 0xAD];
        assert!(parse_hca_header(&bad).is_err());
        assert!(decode_scd_hca(b"nope", b"1234").is_err());
    }

    #[test]
    fn real_ffxiv_se_ui_all_75_hca_tracks_decode_cleanly() {
        let root = normalize_ffxiv_root(Path::new(DEFAULT_FFXIV_ROOT));
        if !root.join("game").join("sqpack").is_dir() {
            return;
        }
        let iw = Ironworks::new().with_resource(SqPack::new(Install::at(&root)));
        let scd = iw
            .file::<Vec<u8>>("sound/system/SE_UI.scd")
            .expect("read CN FFXIV sound/system/SE_UI.scd");

        let hdr_sz = u16::from_le_bytes([scd[0x0E], scd[0x0F]]) as usize;
        let wav_cnt = u16::from_le_bytes([scd[hdr_sz + 4], scd[hdr_sz + 5]]) as usize;
        let wav_tbl = u32::from_le_bytes(scd[hdr_sz + 0x0C..hdr_sz + 0x10].try_into().unwrap()) as usize;

        let mut decoded_count = 0usize;
        for idx in 0..wav_cnt {
            let w_off = u32::from_le_bytes(scd[wav_tbl + idx * 4..wav_tbl + idx * 4 + 4].try_into().unwrap()) as usize;
            if w_off == 0 || w_off + 0x20 > scd.len() {
                continue;
            }
            let dsz = u32::from_le_bytes(scd[w_off..w_off + 4].try_into().unwrap()) as usize;
            let codec = u32::from_le_bytes(scd[w_off + 12..w_off + 16].try_into().unwrap());
            if codec != 0x1A || dsz == 0 {
                continue;
            }
            let aux_sz = u32::from_le_bytes(scd[w_off + 24..w_off + 28].try_into().unwrap()) as usize;
            let aux = &scd[w_off + 32..w_off + 32 + aux_sz];
            let payload = &scd[w_off + 32 + aux_sz..w_off + 32 + aux_sz + dsz];

            let (ch, sr, samples) = decode_scd_hca(aux, payload)
                .unwrap_or_else(|e| panic!("SE_UI.scd wave[{idx}] HCA decode failed: {e}"));
            assert!(ch == 1 || ch == 2, "wave[{idx}] unexpected ch={ch}");
            assert!(sr == 44_100 || sr == 48_000, "wave[{idx}] unexpected sr={sr}");
            assert!(!samples.is_empty(), "wave[{idx}] empty PCM");
            assert!(
                samples.iter().all(|s| s.is_finite()),
                "wave[{idx}] contains NaN/Inf"
            );
            let peak = samples.iter().fold(0.0f32, |a, &s| a.max(s.abs()));
            let rms = (samples.iter().map(|&s| (s as f64) * (s as f64)).sum::<f64>()
                / samples.len() as f64)
                .sqrt() as f32;
            assert!(peak > 0.01 && peak <= 1.0, "wave[{idx}] bad peak={peak}");
            assert!(rms > 0.001, "wave[{idx}] looks silent rms={rms}");
            decoded_count += 1;
        }
        assert_eq!(
            decoded_count, 75,
            "expected all 75 playable HCA tracks in CN SE_UI.scd to decode"
        );
    }
}
