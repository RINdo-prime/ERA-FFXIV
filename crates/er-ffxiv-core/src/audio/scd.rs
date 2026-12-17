//! Pure-Rust read-only parser and decoder for FFXIV `.scd` (`SEDBSSCF`) audio containers.
//!
//! Supports:
//! - MS-ADPCM (`codec = 0x0C`, mono & stereo, with optional leading aux chunks such as `MARK`)
//! - CRI HCA v2.0 (`codec = 0x1A`, mono & stereo, including FFXIV SCD XOR mode `0x02`, used by `sound/system/SE_UI.scd`)
//! - Uncompressed 16-bit signed LE PCM (`codec = 0x01`, mono & stereo)
//! - Clean error reporting for unsupported or empty entries without panicking.
//!
//! Normalizes decoded audio to interleaved stereo `f32` PCM at `STANDARD_SAMPLE_RATE` (48,000 Hz)
//! for lock-free static caching and zero-I/O runtime playback.

/// Canonical sample rate (Hz) for statically cached decoded `.scd` clips.
pub const STANDARD_SAMPLE_RATE: u32 = 48_000;

/// Canonical FFXIV SqPack path for the shared system/UI/job-gauge CRI HCA sound bank.
pub const SE_UI_SCD_PATH: &str = "sound/system/SE_UI.scd";

/// Standard Microsoft MS-ADPCM step adaptation table.
const MS_ADPCM_ADAPTATION_TABLE: [i32; 16] = [
    230, 230, 230, 230, 307, 409, 512, 614,
    768, 614, 512, 409, 307, 230, 230, 230,
];

/// Fallback standard Microsoft MS-ADPCM 7-pair predictor coefficients (8.8 fixed point).
const MS_ADPCM_DEFAULT_COEFS: [(i32, i32); 7] = [
    (256, 0),
    (512, -256),
    (0, 0),
    (192, 64),
    (240, 0),
    (460, -208),
    (392, -232),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ScdCodec {
    Pcm16,
    OggVorbis,
    MsAdpcm,
    CriHca,
    Empty,
    Unknown(u32),
}

impl ScdCodec {
    pub fn from_raw(code: u32) -> Self {
        match code {
            0x01 => Self::Pcm16,
            0x06 => Self::OggVorbis,
            0x0C => Self::MsAdpcm,
            0x1A => Self::CriHca,
            0xFFFF_FFFF => Self::Empty,
            other => Self::Unknown(other),
        }
    }

    pub fn raw_code(self) -> u32 {
        match self {
            Self::Pcm16 => 0x01,
            Self::OggVorbis => 0x06,
            Self::MsAdpcm => 0x0C,
            Self::CriHca => 0x1A,
            Self::Empty => 0xFFFF_FFFF,
            Self::Unknown(c) => c,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pcm16 => "PCM16(0x01)",
            Self::OggVorbis => "OggVorbis(0x06)",
            Self::MsAdpcm => "MS-ADPCM(0x0C)",
            Self::CriHca => "CRI-HCA(0x1A)",
            Self::Empty => "Empty(0xFFFFFFFF)",
            Self::Unknown(_) => "Unknown",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ScdTrackEntry {
    pub index: usize,
    pub codec: ScdCodec,
    pub channels: u32,
    pub sample_rate: u32,
    pub data_size: usize,
    pub loop_start: u32,
    pub loop_end: u32,
    pub aux_count: u16,
    pub aux_offset: usize,
    pub aux_size: usize,
    pub payload_offset: usize,
}

#[derive(Debug, Clone)]
pub struct ScdHeaderInfo {
    pub version: u32,
    pub header_size: usize,
    pub sound_count: usize,
    pub tracks: Vec<ScdTrackEntry>,
}

/// Statically cached, normalized interleaved stereo `f32` clip (`48,000 Hz`, range `[-1.0, 1.0]`).
#[derive(Debug, Clone)]
pub struct DecodedScdClip {
    pub path: String,
    pub track_index: usize,
    pub source_codec: ScdCodec,
    pub source_sample_rate: u32,
    pub source_channels: u32,
    pub sample_rate: u32,
    /// Interleaved stereo samples `[L0, R0, L1, R1, ...]`.
    pub samples_stereo: Vec<f32>,
}

impl DecodedScdClip {
    pub fn frame_count(&self) -> usize {
        self.samples_stereo.len() / 2
    }

    pub fn duration_sec(&self) -> f32 {
        if self.sample_rate == 0 {
            return 0.0;
        }
        self.frame_count() as f32 / self.sample_rate as f32
    }

    /// Root-mean-square amplitude across all stereo samples (for non-silence verification).
    pub fn rms(&self) -> f32 {
        if self.samples_stereo.is_empty() {
            return 0.0;
        }
        let sum_sq: f64 = self.samples_stereo.iter().map(|&s| (s as f64) * (s as f64)).sum();
        (sum_sq / self.samples_stereo.len() as f64).sqrt() as f32
    }

    pub fn peak_abs(&self) -> f32 {
        self.samples_stereo
            .iter()
            .fold(0.0f32, |acc, &s| acc.max(s.abs()))
    }
}

fn read_u16_le(data: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(data.get(off..off + 2)?.try_into().ok()?))
}

fn read_i16_le(data: &[u8], off: usize) -> Option<i16> {
    Some(i16::from_le_bytes(data.get(off..off + 2)?.try_into().ok()?))
}

fn read_u32_le(data: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(data.get(off..off + 4)?.try_into().ok()?))
}

/// Parse the `SEDBSSCF` header and sound entry table from raw `.scd` bytes.
pub fn parse_scd_header(data: &[u8]) -> Result<ScdHeaderInfo, String> {
    if data.len() < 0x40 {
        return Err(format!("SCD too short ({} bytes < 64)", data.len()));
    }
    if &data[0..8] != b"SEDBSSCF" {
        return Err(format!("invalid SCD magic: {:?}", &data[0..8]));
    }
    let version = read_u32_le(data, 0x08).unwrap_or(0);
    let endian = data[0x0C];
    if endian != 0 {
        return Err(format!("unsupported SCD big-endian flag: {endian}"));
    }
    let header_size = read_u16_le(data, 0x0E).unwrap_or(0) as usize;
    if header_size < 0x20 || header_size + 0x18 > data.len() {
        return Err(format!("invalid SCD header_size 0x{header_size:x}"));
    }

    let sound_count = read_u16_le(data, header_size + 0x04).unwrap_or(0) as usize;
    let sound_table_off = read_u32_le(data, header_size + 0x0C).unwrap_or(0) as usize;
    if sound_count == 0 {
        return Ok(ScdHeaderInfo {
            version,
            header_size,
            sound_count: 0,
            tracks: Vec::new(),
        });
    }
    if sound_table_off == 0 || sound_table_off + sound_count * 4 > data.len() {
        return Err(format!(
            "SCD sound table out of bounds: off=0x{sound_table_off:x} count={sound_count} len={}",
            data.len()
        ));
    }

    let mut tracks = Vec::with_capacity(sound_count);
    for idx in 0..sound_count {
        let entry_off = read_u32_le(data, sound_table_off + idx * 4).unwrap_or(0) as usize;
        if entry_off == 0 || entry_off + 0x20 > data.len() {
            continue;
        }
        let data_size = read_u32_le(data, entry_off + 0x00).unwrap_or(0) as usize;
        let channels = read_u32_le(data, entry_off + 0x04).unwrap_or(0);
        let sample_rate = read_u32_le(data, entry_off + 0x08).unwrap_or(0);
        let codec_raw = read_u32_le(data, entry_off + 0x0C).unwrap_or(0xFFFF_FFFF);
        let loop_start = read_u32_le(data, entry_off + 0x10).unwrap_or(0);
        let loop_end = read_u32_le(data, entry_off + 0x14).unwrap_or(0);
        let aux_size = read_u32_le(data, entry_off + 0x18).unwrap_or(0) as usize;
        let aux_count = read_u16_le(data, entry_off + 0x1C).unwrap_or(0);
        let aux_offset = entry_off + 0x20;
        let payload_offset = aux_offset.saturating_add(aux_size);
        tracks.push(ScdTrackEntry {
            index: idx,
            codec: ScdCodec::from_raw(codec_raw),
            channels,
            sample_rate,
            data_size,
            loop_start,
            loop_end,
            aux_count,
            aux_offset,
            aux_size,
            payload_offset,
        });
    }

    Ok(ScdHeaderInfo {
        version,
        header_size,
        sound_count,
        tracks,
    })
}

/// Skip `aux_count` leading SCD auxiliary chunks (e.g. `MARK`) and return the remaining bytes
/// starting at the codec-specific `WAVEFORMATEX` header.
fn slice_waveformat_from_aux(aux: &[u8], aux_count: u16) -> Result<&[u8], String> {
    let mut pos = 0usize;
    for _ in 0..aux_count {
        if pos + 8 > aux.len() {
            return Err(format!("truncated SCD aux chunk header at +{pos}"));
        }
        let chunk_size = read_u32_le(aux, pos + 4).unwrap_or(0) as usize;
        if chunk_size < 8 || pos + chunk_size > aux.len() {
            return Err(format!(
                "invalid SCD aux chunk size {chunk_size} at +{pos} (aux_len={})",
                aux.len()
            ));
        }
        pos += chunk_size;
    }
    Ok(&aux[pos..])
}

#[inline]
fn expand_ms_adpcm_nibble(
    nibble: u8,
    coef1: i32,
    coef2: i32,
    delta: &mut i32,
    samp1: &mut i32,
    samp2: &mut i32,
) -> i16 {
    let signed_nibble = if nibble >= 8 {
        (nibble as i32) - 16
    } else {
        nibble as i32
    };
    let predicted = ((*samp1 * coef1 + *samp2 * coef2) / 256) + signed_nibble * (*delta);
    let clamped = predicted.clamp(-32768, 32767);
    *samp2 = *samp1;
    *samp1 = clamped;
    *delta = ((MS_ADPCM_ADAPTATION_TABLE[(nibble & 0x0F) as usize] * (*delta)) / 256).max(16);
    clamped as i16
}

/// Decode MS-ADPCM (`0x0C`) payload using its `WAVEFORMATEX` + predictor table into interleaved `f32`
/// (`channels` = 1 or 2).
fn decode_ms_adpcm(wf: &[u8], payload: &[u8], fallback_channels: u32) -> Result<(u32, Vec<f32>), String> {
    if wf.len() < 22 {
        return Err(format!("MS-ADPCM WAVEFORMATEX too short ({} < 22)", wf.len()));
    }
    let format_tag = read_u16_le(wf, 0).unwrap_or(0);
    if format_tag != 0x0002 {
        return Err(format!("unexpected MS-ADPCM format tag 0x{format_tag:04x} (expected 0x0002)"));
    }
    let channels = (read_u16_le(wf, 2).unwrap_or(fallback_channels as u16) as u32).clamp(1, 2);
    let block_align = read_u16_le(wf, 12).unwrap_or(0) as usize;
    let samples_per_block = read_u16_le(wf, 18).unwrap_or(0) as usize;
    let num_coef = read_u16_le(wf, 20).unwrap_or(0) as usize;

    let min_hdr = if channels == 1 { 7 } else { 14 };
    if block_align < min_hdr {
        return Err(format!("invalid MS-ADPCM block_align {block_align} for ch={channels}"));
    }

    let mut coefs: Vec<(i32, i32)> = Vec::with_capacity(num_coef.max(7));
    if num_coef > 0 && wf.len() >= 22 + num_coef * 4 {
        for i in 0..num_coef {
            let c1 = read_i16_le(wf, 22 + i * 4).unwrap_or(0) as i32;
            let c2 = read_i16_le(wf, 22 + i * 4 + 2).unwrap_or(0) as i32;
            coefs.push((c1, c2));
        }
    } else {
        coefs.extend_from_slice(&MS_ADPCM_DEFAULT_COEFS);
    }

    let full_blocks = payload.len() / block_align;
    let max_samples_per_ch = if samples_per_block >= 2 {
        samples_per_block
    } else if channels == 1 {
        2 + (block_align - 7) * 2
    } else {
        2 + (block_align - 14)
    };
    let mut out = Vec::with_capacity(full_blocks * max_samples_per_ch * channels as usize);
    const INV_I16: f32 = 1.0 / 32768.0;

    for b in 0..full_blocks {
        let block = &payload[b * block_align..(b + 1) * block_align];
        if channels == 1 {
            let pred_idx = (block[0] as usize).min(coefs.len() - 1);
            let (c1, c2) = coefs[pred_idx];
            let mut delta = read_i16_le(block, 1).unwrap_or(16) as i32;
            let mut samp1 = read_i16_le(block, 3).unwrap_or(0) as i32;
            let mut samp2 = read_i16_le(block, 5).unwrap_or(0) as i32;

            out.push((samp2 as f32) * INV_I16);
            out.push((samp1 as f32) * INV_I16);
            let mut produced = 2usize;

            for &byte in &block[7..] {
                if produced >= max_samples_per_ch {
                    break;
                }
                let hi = (byte >> 4) & 0x0F;
                let s_hi = expand_ms_adpcm_nibble(hi, c1, c2, &mut delta, &mut samp1, &mut samp2);
                out.push((s_hi as f32) * INV_I16);
                produced += 1;
                if produced >= max_samples_per_ch {
                    break;
                }
                let lo = byte & 0x0F;
                let s_lo = expand_ms_adpcm_nibble(lo, c1, c2, &mut delta, &mut samp1, &mut samp2);
                out.push((s_lo as f32) * INV_I16);
                produced += 1;
            }
        } else {
            let pred0 = (block[0] as usize).min(coefs.len() - 1);
            let pred1 = (block[1] as usize).min(coefs.len() - 1);
            let (c1_0, c2_0) = coefs[pred0];
            let (c1_1, c2_1) = coefs[pred1];
            let mut delta0 = read_i16_le(block, 2).unwrap_or(16) as i32;
            let mut delta1 = read_i16_le(block, 4).unwrap_or(16) as i32;
            let mut samp1_0 = read_i16_le(block, 6).unwrap_or(0) as i32;
            let mut samp1_1 = read_i16_le(block, 8).unwrap_or(0) as i32;
            let mut samp2_0 = read_i16_le(block, 10).unwrap_or(0) as i32;
            let mut samp2_1 = read_i16_le(block, 12).unwrap_or(0) as i32;

            out.push((samp2_0 as f32) * INV_I16);
            out.push((samp2_1 as f32) * INV_I16);
            out.push((samp1_0 as f32) * INV_I16);
            out.push((samp1_1 as f32) * INV_I16);
            let mut produced = 2usize;

            for &byte in &block[14..] {
                if produced >= max_samples_per_ch {
                    break;
                }
                let n0 = (byte >> 4) & 0x0F;
                let n1 = byte & 0x0F;
                let s0 = expand_ms_adpcm_nibble(n0, c1_0, c2_0, &mut delta0, &mut samp1_0, &mut samp2_0);
                let s1 = expand_ms_adpcm_nibble(n1, c1_1, c2_1, &mut delta1, &mut samp1_1, &mut samp2_1);
                out.push((s0 as f32) * INV_I16);
                out.push((s1 as f32) * INV_I16);
                produced += 1;
            }
        }
    }

    Ok((channels, out))
}

/// Decode uncompressed signed 16-bit LE PCM (`codec = 0x01`) into interleaved `f32`.
fn decode_pcm16(payload: &[u8], channels: u32) -> Result<(u32, Vec<f32>), String> {
    let ch = channels.clamp(1, 2);
    let sample_count = payload.len() / 2;
    let mut out = Vec::with_capacity(sample_count);
    const INV_I16: f32 = 1.0 / 32768.0;
    for chunk in payload.chunks_exact(2) {
        let s = i16::from_le_bytes([chunk[0], chunk[1]]) as f32 * INV_I16;
        out.push(s);
    }
    Ok((ch, out))
}

/// Convert mono or stereo interleaved `f32` at `src_rate` into interleaved stereo `f32` at `dst_rate`
/// using smooth linear interpolation (exact pitch preservation for arbitrary FFXIV sample rates).
pub fn resample_to_stereo_f32(
    src: &[f32],
    src_channels: u32,
    src_rate: u32,
    dst_rate: u32,
) -> Vec<f32> {
    if src.is_empty() || src_channels == 0 || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    let ch = src_channels as usize;
    let src_frames = src.len() / ch;
    if src_frames == 0 {
        return Vec::new();
    }
    let dst_frames = (((src_frames as u64) * (dst_rate as u64)) / (src_rate as u64)).max(1) as usize;
    let mut out = Vec::with_capacity(dst_frames * 2);
    let ratio = src_rate as f64 / dst_rate as f64;

    for i in 0..dst_frames {
        let pos = i as f64 * ratio;
        let idx0 = (pos.floor() as usize).min(src_frames - 1);
        let idx1 = (idx0 + 1).min(src_frames - 1);
        let frac = (pos - idx0 as f64) as f32;

        if ch == 1 {
            let s0 = src[idx0];
            let s1 = src[idx1];
            let s = (s0 + (s1 - s0) * frac).clamp(-1.0, 1.0);
            out.push(s);
            out.push(s);
        } else {
            let l0 = src[idx0 * ch];
            let r0 = src[idx0 * ch + 1];
            let l1 = src[idx1 * ch];
            let r1 = src[idx1 * ch + 1];
            out.push((l0 + (l1 - l0) * frac).clamp(-1.0, 1.0));
            out.push((r0 + (r1 - r0) * frac).clamp(-1.0, 1.0));
        }
    }
    out
}

/// Resolve a 1-based FFXIV `SE_UI` / `PlaySoundEffect(sound_id)` Sound Entry index from an `.scd`
/// container's Sound Table (`header_size + 0x20`) into its 0-based Wave Entry index.
pub fn resolve_scd_sound_id_wave_index(data: &[u8], sound_id_1based: u32) -> Result<usize, String> {
    if sound_id_1based == 0 {
        return Err("SCD sound_id must be 1-based (>= 1)".to_string());
    }
    if data.len() < 0x50 || &data[0..8] != b"SEDBSSCF" {
        return Err("invalid SCD header for sound_id lookup".to_string());
    }
    let header_size = read_u16_le(data, 0x0E).unwrap_or(0) as usize;
    if header_size < 0x20 || header_size + 0x20 > data.len() {
        return Err(format!("invalid SCD header_size 0x{header_size:x}"));
    }
    let sound_entry_count = read_u16_le(data, header_size).unwrap_or(0) as usize;
    let wave_count = read_u16_le(data, header_size + 0x04).unwrap_or(0) as usize;
    let idx = (sound_id_1based - 1) as usize;
    if idx >= sound_entry_count {
        return Err(format!(
            "SCD sound_id {sound_id_1based} out of range (1..={sound_entry_count})"
        ));
    }
    let sound_table_off = header_size + 0x20;
    let entry_off = read_u32_le(data, sound_table_off + idx * 4)
        .ok_or_else(|| format!("SCD sound table truncated at id={sound_id_1based}"))? as usize;
    if entry_off == 0 || entry_off + 0x24 > data.len() {
        return Err(format!("SCD sound_id {sound_id_1based} has empty/invalid entry"));
    }
    let wave_idx = read_u16_le(data, entry_off + 0x22).unwrap_or(u16::MAX) as usize;
    if wave_idx >= wave_count {
        return Err(format!(
            "SCD sound_id {sound_id_1based} references wave {wave_idx} >= {wave_count}"
        ));
    }
    Ok(wave_idx)
}

/// Decode a specific 0-based track index from raw `.scd` bytes into a normalized `48,000 Hz`
/// interleaved stereo `f32` clip.
pub fn decode_scd_track(
    path: &str,
    data: &[u8],
    requested_track_idx: usize,
) -> Result<DecodedScdClip, String> {
    let hdr = parse_scd_header(data)?;
    if hdr.tracks.is_empty() {
        return Err(format!("SCD '{path}' contains no sound entries"));
    }

    // Prefer requested_track_idx if valid & non-empty; otherwise fall back to first non-empty track.
    let track = hdr
        .tracks
        .iter()
        .find(|t| t.index == requested_track_idx && t.codec != ScdCodec::Empty && t.data_size > 0)
        .or_else(|| {
            hdr.tracks
                .iter()
                .find(|t| t.codec != ScdCodec::Empty && t.data_size > 0)
        })
        .ok_or_else(|| format!("SCD '{path}' has no playable non-empty tracks"))?;

    if track.payload_offset > data.len() {
        return Err(format!(
            "SCD '{path}' track {} payload offset 0x{:x} > len {}",
            track.index,
            track.payload_offset,
            data.len()
        ));
    }
    let payload_end = track.payload_offset.saturating_add(track.data_size).min(data.len());
    let payload = &data[track.payload_offset..payload_end];

    let (decoded_ch, src_sr, raw_samples) = match track.codec {
        ScdCodec::MsAdpcm => {
            let aux_end = track.aux_offset.saturating_add(track.aux_size).min(data.len());
            if track.aux_offset >= aux_end {
                return Err(format!("SCD '{path}' track {} missing MS-ADPCM WAVEFORMATEX", track.index));
            }
            let wf = slice_waveformat_from_aux(&data[track.aux_offset..aux_end], track.aux_count)?;
            let (ch, pcm) = decode_ms_adpcm(wf, payload, track.channels)?;
            (ch, track.sample_rate.max(8_000), pcm)
        }
        ScdCodec::CriHca => {
            let aux_end = track.aux_offset.saturating_add(track.aux_size).min(data.len());
            if track.aux_offset >= aux_end {
                return Err(format!("SCD '{path}' track {} missing CRI HCA header aux", track.index));
            }
            super::hca::decode_scd_hca(&data[track.aux_offset..aux_end], payload)?
        }
        ScdCodec::Pcm16 => {
            let (ch, pcm) = decode_pcm16(payload, track.channels)?;
            (ch, track.sample_rate.max(8_000), pcm)
        }
        ScdCodec::OggVorbis => {
            return Err(format!(
                "SCD '{path}' track {} uses Ogg Vorbis (0x06), not yet enabled in W04a probe",
                track.index
            ));
        }
        other => {
            return Err(format!(
                "SCD '{path}' track {} uses unsupported codec {}",
                track.index,
                other.label()
            ));
        }
    };

    let samples_stereo = resample_to_stereo_f32(&raw_samples, decoded_ch, src_sr, STANDARD_SAMPLE_RATE);
    if samples_stereo.is_empty() {
        return Err(format!("SCD '{path}' track {} decoded to 0 samples", track.index));
    }

    Ok(DecodedScdClip {
        path: path.to_string(),
        track_index: track.index,
        source_codec: track.codec,
        source_sample_rate: src_sr,
        source_channels: decoded_ch,
        sample_rate: STANDARD_SAMPLE_RATE,
        samples_stereo,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal valid `SEDBSSCF` v3 buffer containing a single PCM16 track for unit testing.
    fn build_synthetic_pcm16_scd(sample_rate: u32, samples: &[i16]) -> Vec<u8> {
        let mut buf = vec![0u8; 0x80];
        buf[0..8].copy_from_slice(b"SEDBSSCF");
        buf[0x08..0x0C].copy_from_slice(&3u32.to_le_bytes());
        buf[0x0E..0x10].copy_from_slice(&0x30u16.to_le_bytes()); // header_size = 0x30
        // Tables at 0x30:
        buf[0x34..0x36].copy_from_slice(&1u16.to_le_bytes()); // sound_count = 1
        buf[0x3C..0x40].copy_from_slice(&0x60u32.to_le_bytes()); // sound_table_off = 0x60
        buf[0x60..0x64].copy_from_slice(&0x80u32.to_le_bytes()); // track[0] offset = 0x80

        let data_size = (samples.len() * 2) as u32;
        // Sound entry header (0x20 bytes) at 0x80
        buf.extend_from_slice(&data_size.to_le_bytes());
        buf.extend_from_slice(&1u32.to_le_bytes()); // mono
        buf.extend_from_slice(&sample_rate.to_le_bytes());
        buf.extend_from_slice(&0x01u32.to_le_bytes()); // PCM16
        buf.extend_from_slice(&0u32.to_le_bytes()); // loop_start
        buf.extend_from_slice(&0u32.to_le_bytes()); // loop_end
        buf.extend_from_slice(&0u32.to_le_bytes()); // aux_size
        buf.extend_from_slice(&0u16.to_le_bytes()); // aux_count
        buf.extend_from_slice(&0u16.to_le_bytes());
        for &s in samples {
            buf.extend_from_slice(&s.to_le_bytes());
        }
        buf
    }

    #[test]
    fn scd_parser_rejects_short_or_corrupt_bytes_safely() {
        assert!(parse_scd_header(&[]).is_err());
        assert!(parse_scd_header(&[0u8; 64]).is_err());
        assert!(decode_scd_track("bad.scd", b"NOPE", 0).is_err());
    }

    #[test]
    fn synthetic_pcm16_scd_decodes_and_resamples_to_48khz_stereo() {
        // 441 samples (~10ms at 44.1kHz) of 1kHz sine wave
        let samples: Vec<i16> = (0..441)
            .map(|i| {
                let t = i as f32 / 44100.0;
                ((t * 1000.0 * std::f32::consts::TAU).sin() * 16384.0) as i16
            })
            .collect();
        let raw = build_synthetic_pcm16_scd(44100, &samples);
        let clip = decode_scd_track("synthetic/test.scd", &raw, 0).expect("decode synthetic PCM16");
        assert_eq!(clip.source_codec, ScdCodec::Pcm16);
        assert_eq!(clip.sample_rate, STANDARD_SAMPLE_RATE);
        assert_eq!(clip.frame_count(), 480);
        assert!(clip.rms() > 0.25 && clip.rms() < 0.45);
        assert!(clip.peak_abs() <= 0.55);
        assert!(clip.samples_stereo.iter().all(|s| s.is_finite()));
    }
}
