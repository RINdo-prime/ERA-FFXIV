//! Seekable Ogg view over an FFXIV SCD track. Only compressed pages and decoded packets in use
//! are held in memory. Vorbis comments and granules count source frames, not bytes.

use std::io::{self, Read, Seek, SeekFrom};

use lewton::audio::{read_audio_packet_generic, PreviousWindowRight};
use lewton::header::{IdentHeader, SetupHeader};
use lewton::inside_ogg::read_headers;
use ogg::reading::PacketReader;

use super::hca::FFXIV_SCD_XOR_TABLE;

pub type Stereo = [f32; 2];
const SEAM_TAPER_FRAMES: usize = 128;

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn codec_error(error: impl std::fmt::Display) -> io::Error {
    invalid(&error.to_string())
}

fn read_at<const N: usize>(source: &mut (impl Read + Seek), offset: u64) -> io::Result<[u8; N]> {
    source.seek(SeekFrom::Start(offset))?;
    let mut data = [0; N];
    source.read_exact(&mut data)?;
    Ok(data)
}

fn word(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(data[at..at + 4].try_into().expect("four-byte header field"))
}

enum Xor {
    None,
    Header { key: u8, len: u64 },
    Stream { key: u8, shift: usize },
}

pub struct ScdOgg<R> {
    source: R,
    start: u64,
    len: u64,
    position: u64,
    xor: Xor,
}

impl<R: Read + Seek> ScdOgg<R> {
    fn open(mut source: R) -> io::Result<(Self, u32, u32, u16)> {
        let header = read_at::<16>(&mut source, 0)?;
        if &header[..8] != b"SEDBSSCF" || header[12] != 0 {
            return Err(invalid("expected little-endian SEDBSSCF"));
        }
        let table = read_at::<16>(
            &mut source,
            u16::from_le_bytes([header[14], header[15]]) as u64,
        )?;
        let count = u16::from_le_bytes([table[4], table[5]]);
        for i in 0..count {
            let pointer =
                read_at::<4>(&mut source, u64::from(word(&table, 12)) + u64::from(i) * 4)?;
            let entry = u64::from(word(&pointer, 0));
            if entry == 0 {
                continue;
            }
            let track = read_at::<32>(&mut source, entry)?;
            let channels = word(&track, 4);
            if word(&track, 12) != 6 || channels < 2 || word(&track, 0) == 0 {
                continue;
            }
            let payload_len = u64::from(word(&track, 0));
            let aux_end = entry + 32 + u64::from(word(&track, 24));
            let mut aux = entry + 32;
            for _ in 0..u16::from_le_bytes([track[28], track[29]]) {
                let chunk = read_at::<8>(&mut source, aux)?;
                let length = u64::from(word(&chunk, 4));
                if length < 8 || aux + length > aux_end {
                    return Err(invalid("invalid SCD auxiliary chunk"));
                }
                aux += length;
            }
            let mini = read_at::<32>(&mut source, aux)?;
            let generation = u16::from_le_bytes([mini[0], mini[1]]);
            let (start, len, xor) = match generation {
                0 => (aux_end, payload_len, Xor::None),
                0x2002 | 0x2003 => {
                    let header_len = u64::from(word(&mini, 20));
                    let start = aux + 32 + u64::from(word(&mini, 16));
                    if start + header_len != aux_end {
                        return Err(invalid("SCD Vorbis header does not end at payload"));
                    }
                    let xor = if generation == 0x2002 {
                        Xor::Header {
                            key: mini[2],
                            len: header_len,
                        }
                    } else {
                        Xor::Stream {
                            key: (payload_len & 127) as u8,
                            shift: (payload_len & 63) as usize,
                        }
                    };
                    (start, header_len + payload_len, xor)
                }
                _ => return Err(invalid("unknown SCD Vorbis generation")),
            };
            source.seek(SeekFrom::Start(start))?;
            return Ok((
                Self {
                    source,
                    start,
                    len,
                    position: 0,
                    xor,
                },
                channels,
                word(&track, 8),
                generation,
            ));
        }
        Err(invalid("SCD has no multichannel Vorbis track"))
    }
}

impl<R: Read> Read for ScdOgg<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let length = buffer.len().min((self.len - self.position) as usize);
        let count = self.source.read(&mut buffer[..length])?;
        match self.xor {
            Xor::None => {}
            Xor::Header { key, len } => {
                let encrypted = count.min(len.saturating_sub(self.position) as usize);
                for byte in &mut buffer[..encrypted] {
                    *byte ^= key;
                }
            }
            Xor::Stream { key, shift } => {
                for (index, byte) in buffer[..count].iter_mut().enumerate() {
                    *byte ^=
                        FFXIV_SCD_XOR_TABLE[(shift + self.position as usize + index) & 255] ^ key;
                }
            }
        }
        self.position += count as u64;
        Ok(count)
    }
}

impl<R: Seek> Seek for ScdOgg<R> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let offset = match from {
            SeekFrom::Start(value) => Some(value),
            SeekFrom::Current(value) => self.position.checked_add_signed(value),
            SeekFrom::End(value) => self.len.checked_add_signed(value),
        };
        let offset = offset
            .filter(|&n| n <= self.len)
            .ok_or_else(|| invalid("Ogg seek outside SCD"))?;
        self.source.seek(SeekFrom::Start(self.start + offset))?;
        self.position = offset;
        Ok(offset)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct TrackInfo {
    pub channels: u8,
    pub sample_rate: u32,
    pub generation: u16,
    pub frames: u64,
    pub loop_points: Option<(u64, u64)>,
}

/// Scan just page headers and lacing. Remember the latest complete preroll page before LoopStart.
fn scan_pages(
    source: &mut ScdOgg<impl Read + Seek>,
    serial: u32,
    loop_start: u64,
) -> io::Result<(u64, Option<u64>)> {
    let mut offset = 0;
    let mut preroll = None;
    let mut lacing = [0u8; 255];
    while offset < source.len {
        let head = read_at::<27>(source, offset)?;
        if &head[..4] != b"OggS" || word(&head, 14) != serial {
            return Err(invalid("expected a single logical Ogg stream"));
        }
        let granule = u64::from_le_bytes(head[6..14].try_into().expect("granule"));
        if granule != u64::MAX && granule > 0 && granule <= loop_start && head[5] & 1 == 0 {
            preroll = Some(offset);
        }
        let count = usize::from(head[26]);
        source.read_exact(&mut lacing[..count])?;
        offset += 27 + count as u64 + lacing[..count].iter().map(|&n| u64::from(n)).sum::<u64>();
        if offset > source.len {
            return Err(invalid("Ogg page exceeds SCD payload"));
        }
        if head[5] & 4 != 0 && granule > 0 && granule != u64::MAX {
            return Ok((granule, preroll));
        }
    }
    Err(invalid("missing Ogg EOS granule"))
}

pub struct VorbisStream<R: Read + Seek> {
    packets: PacketReader<ScdOgg<R>>,
    ident: IdentHeader,
    setup: SetupHeader,
    window: PreviousWindowRight,
    info: TrackInfo,
    looped: bool,
    preroll: Option<u64>,
    position: u64,
    pending: Vec<Vec<f32>>,
    pending_at: usize,
    playback_tail: Stereo,
    seam_offset: Stereo,
    seam_remaining: usize,
}

impl<R: Read + Seek> VorbisStream<R> {
    pub fn open(source: R, looped: bool) -> io::Result<Self> {
        let (ogg, channels, sample_rate, generation) = ScdOgg::open(source)?;
        let mut packets = PacketReader::new(ogg);
        let ((ident, comments, setup), serial) = read_headers(&mut packets).map_err(codec_error)?;
        if u32::from(ident.audio_channels) != channels
            || ident.audio_sample_rate != sample_rate
            || !matches!(channels, 2 | 4 | 6)
            || sample_rate == 0
        {
            return Err(invalid("SCD/Vorbis channel or sample-rate mismatch"));
        }
        let comment = |key: &str| {
            comments
                .comment_list
                .iter()
                .find(|(name, _)| name.eq_ignore_ascii_case(key))
                .map(|(_, value)| value.trim().parse::<u64>().map_err(codec_error))
                .transpose()
        };
        let start = comment("LoopStart")?;
        let end = comment("LoopEnd")?;
        let mut ogg = packets.into_inner();
        let (frames, preroll) = scan_pages(&mut ogg, serial, start.unwrap_or(0))?;
        let loop_points = match (start, end) {
            (None, None) => None,
            (Some(0), Some(0)) => None,
            (Some(start), Some(end)) if start < end && end <= frames => Some((start, end)),
            _ => return Err(invalid("Vorbis comment loop points outside PCM range")),
        };
        ogg.seek(SeekFrom::Start(0))?;
        let mut stream = Self {
            packets: PacketReader::new(ogg),
            ident,
            setup,
            window: PreviousWindowRight::new(),
            info: TrackInfo {
                channels: channels as u8,
                sample_rate,
                generation,
                frames,
                loop_points,
            },
            looped,
            preroll,
            position: 0,
            pending: Vec::new(),
            pending_at: 0,
            playback_tail: [0.0; 2],
            seam_offset: [0.0; 2],
            seam_remaining: 0,
        };
        stream.skip_headers()?;
        Ok(stream)
    }

    pub fn info(&self) -> TrackInfo {
        self.info
    }

    fn skip_headers(&mut self) -> io::Result<()> {
        for _ in 0..3 {
            self.packets.read_packet_expected().map_err(codec_error)?;
        }
        Ok(())
    }

    fn reset_to(&mut self, target: u64) -> io::Result<()> {
        self.window = PreviousWindowRight::new();
        self.pending.clear();
        self.pending_at = 0;
        self.packets
            .seek_bytes(SeekFrom::Start(self.preroll.unwrap_or(0)))?;
        self.position = 0;
        if self.preroll.is_some() {
            // Decode one full preroll page to recover Vorbis overlap and anchor the PCM cursor.
            loop {
                let packet = self.packets.read_packet_expected().map_err(codec_error)?;
                let _: Vec<Vec<f32>> = read_audio_packet_generic(
                    &self.ident,
                    &self.setup,
                    &packet.data,
                    &mut self.window,
                )
                .map_err(codec_error)?;
                if packet.last_in_page() {
                    self.position = packet.absgp_page();
                    break;
                }
            }
        } else {
            self.skip_headers()?;
        }
        while self.position < target {
            self.ensure_packet()?;
            let skip =
                (target - self.position).min((self.pending[0].len() - self.pending_at) as u64);
            self.position += skip;
            self.pending_at += skip as usize;
        }
        Ok(())
    }

    fn ensure_packet(&mut self) -> io::Result<()> {
        while self
            .pending
            .first()
            .is_none_or(|ch| self.pending_at == ch.len())
        {
            let packet = self.packets.read_packet_expected().map_err(codec_error)?;
            self.pending =
                read_audio_packet_generic(&self.ident, &self.setup, &packet.data, &mut self.window)
                    .map_err(codec_error)?;
            self.pending_at = 0;
        }
        Ok(())
    }

    pub fn read_frames(&mut self, output: &mut [Stereo]) -> io::Result<usize> {
        self.read_block(output, false)
    }

    pub(super) fn read_playback_frames(&mut self, output: &mut [Stereo]) -> io::Result<usize> {
        self.read_block(output, true)
    }

    fn read_block(&mut self, output: &mut [Stereo], declick: bool) -> io::Result<usize> {
        let (start, end) = if self.looped {
            self.info.loop_points.unwrap_or((0, self.info.frames))
        } else {
            (0, self.info.frames)
        };
        let mut written = 0;
        while written < output.len() {
            let wrapped = self.position == end;
            if wrapped {
                if !self.looped {
                    break;
                }
                self.reset_to(start)?;
            }
            self.ensure_packet()?;
            let count = (self.pending[0].len() - self.pending_at)
                .min((end - self.position) as usize)
                .min(output.len() - written);
            // Vorbis 6ch order is FL, FC, FR, RL, RR, LFE. Use the stereo front pair.
            let right = if self.info.channels == 6 { 2 } else { 1 };
            for (offset, frame) in output[written..written + count].iter_mut().enumerate() {
                let i = offset + self.pending_at;
                *frame = [self.pending[0][i], self.pending[right][i]];
            }
            if declick {
                self.declick(&mut output[written..written + count], wrapped);
            }
            self.pending_at += count;
            self.position += count as u64;
            written += count;
        }
        Ok(written)
    }

    /// Correct only the waveform step at the seam. Keep both loop positions and the period
    /// intact, and taper the correction over the next 2.9 ms at 44.1 kHz.
    fn declick(&mut self, frames: &mut [Stereo], wrapped: bool) {
        if wrapped {
            self.seam_offset = [
                self.playback_tail[0] - frames[0][0],
                self.playback_tail[1] - frames[0][1],
            ];
            self.seam_remaining = SEAM_TAPER_FRAMES;
        }
        let corrected = frames.len().min(self.seam_remaining);
        for frame in &mut frames[..corrected] {
            let t = self.seam_remaining as f32 / SEAM_TAPER_FRAMES as f32;
            let weight = t * t * (3.0 - 2.0 * t);
            frame[0] += self.seam_offset[0] * weight;
            frame[1] += self.seam_offset[1] * weight;
            self.seam_remaining -= 1;
        }
        self.playback_tail = frames[frames.len() - 1];
    }
}

pub fn open_local(
    pack: &ironworks::sqpack::SqPack<ironworks::sqpack::Install>,
    path: &str,
    looped: bool,
) -> io::Result<VorbisStream<impl Read + Seek>> {
    VorbisStream::open(pack.file(path).map_err(codec_error)?, looped)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::bgm_catalog::track_by_row;
    use crate::ffxiv_assets::{normalize_ffxiv_root, resolve_ffxiv_root};
    use ironworks::sqpack::{Install, SqPack};

    fn advance<R: Read + Seek>(stream: &mut VorbisStream<R>, mut count: u64) {
        let mut scratch = [[0.0; 2]; 2048];
        while count != 0 {
            let next = count.min(scratch.len() as u64) as usize;
            assert_eq!(stream.read_frames(&mut scratch[..next]).unwrap(), next);
            count -= next as u64;
        }
    }

    #[test]
    fn real_cn_vorbis_loop_replays_the_exact_source_frames_in_both_generations() {
        let root = normalize_ffxiv_root(&resolve_ffxiv_root());
        if !root.join("game/sqpack").is_dir() {
            eprintln!(
                "BGM assets unavailable at {}. Loop asset check skipped.",
                root.display()
            );
            return;
        }
        let pack = SqPack::new(Install::at(&root));
        let tracks = [
            (36, 0x2002, 95_936, 5_351_423),
            (692, 0x2003, 131_613, 5_653_796),
        ];
        for (row, generation, start, end) in tracks {
            let track = track_by_row(row).unwrap();
            let mut decoder = open_local(&pack, track.path, true).unwrap();
            let info = decoder.info();
            assert_eq!(info.generation, generation);
            assert_eq!(info.loop_points, Some((start, end)));
            advance(&mut decoder, start);
            let mut baseline = [[0.0; 2]; 256];
            decoder.read_frames(&mut baseline).unwrap();
            advance(&mut decoder, end - start - baseline.len() as u64 - 1);
            let mut seam = [[0.0; 2]; 257];
            assert_eq!(decoder.read_frames(&mut seam).unwrap(), 257);
            assert_eq!(decoder.position, start + 256);
            assert_eq!(&seam[1..], baseline.as_slice());
            let step = (seam[1][0] - seam[0][0])
                .abs()
                .max((seam[1][1] - seam[0][1]).abs());
            println!("W10c loop row={row} XOR={generation:#06x} raw={start}..{end} sample_error=0 seam_step={step:.7}");
        }
    }

    #[test]
    fn real_cn_playback_removes_the_loop_step_without_inserting_frames() {
        let root = normalize_ffxiv_root(&resolve_ffxiv_root());
        if !root.join("game/sqpack").is_dir() {
            eprintln!(
                "BGM assets unavailable at {}. Playback seam check skipped.",
                root.display()
            );
            return;
        }
        let pack = SqPack::new(Install::at(&root));
        let row = 36;
        let mut decoder = open_local(&pack, track_by_row(row).unwrap().path, true).unwrap();
        let (start, end) = decoder.info().loop_points.unwrap();
        advance(&mut decoder, start);
        let mut baseline = [[0.0; 2]; 256];
        decoder.read_frames(&mut baseline).unwrap();
        advance(&mut decoder, end - start - baseline.len() as u64 - 1);
        let mut seam = [[0.0; 2]; 257];
        decoder.read_playback_frames(&mut seam).unwrap();
        let step = |a: Stereo, b: Stereo| (a[0] - b[0]).abs().max((a[1] - b[1]).abs());
        let before = step(seam[0], baseline[0]);
        let after = step(seam[0], seam[1]);
        assert!(before > 0.1);
        assert!(after <= f32::EPSILON);
        assert_eq!(decoder.position, start + 256);
        assert_eq!(
            &seam[SEAM_TAPER_FRAMES + 1..],
            &baseline[SEAM_TAPER_FRAMES..]
        );
        println!("W10c loop declick row={row} {start}..{end} step={before:.7}->{after:.7}, position_error=0");
    }

    #[test]
    fn real_cn_4_and_6_channel_scds_render_a_finite_stereo_front_pair() {
        let root = normalize_ffxiv_root(&resolve_ffxiv_root());
        if !root.join("game/sqpack").is_dir() {
            eprintln!(
                "BGM assets unavailable at {}. Multichannel check skipped.",
                root.display()
            );
            return;
        }
        let pack = SqPack::new(Install::at(&root));
        for (path, channels) in [
            ("music/ex1/BGM_EX1_Alex08.scd", 4),
            ("music/ffxiv/BGM_Con_Bahamut.scd", 6),
        ] {
            let mut decoder = open_local(&pack, path, false).unwrap();
            assert_eq!(decoder.info().channels, channels);
            let mut pcm = [[0.0; 2]; 2048];
            assert_eq!(decoder.read_frames(&mut pcm).unwrap(), pcm.len());
            for side in 0..2 {
                let rms =
                    (pcm.iter().map(|f| f64::from(f[side]).powi(2)).sum::<f64>() / 2048.0).sqrt();
                assert!(
                    rms.is_finite() && rms > 0.0,
                    "{path}: side {side} rms={rms}"
                );
                println!("W10c multichannel {path} {channels}->2 side={side} rms={rms:.7}");
            }
        }
    }
}
