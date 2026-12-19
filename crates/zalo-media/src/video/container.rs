//! Pure-Rust video container inspection (ISO-BMFF MP4/MOV/M4V/3GP & Matroska/WebM EBML).
//!
//! Supplements `symphonia` demuxers with:
//! - Magic-byte container detection (`ftyp` for MP4/MOV, `0x1A45DFA3` EBML for MKV/WebM).
//! - `moov/trak/tkhd` 3x3 rotation matrix parsing (`0° / 90° / 180° / 270°`) so portrait
//!   phone videos render upright.
//! - `moov/trak/mdia/minf/stbl/stsd` fourcc & codec configuration (`avcC`, `hvcC`, `av1C`)
//!   extraction for codecs whose sample entries `symphonia-format-isomp4` does not tag
//!   (`av01`, `vp09`, `vp08`, `avc3`, `mjpg`).
//! - ISO/IEC 14496-15 `HEVCDecoderConfigurationRecord` (`hvcC`) parsing.

use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::Path;

/// Maximum `moov` box size read into memory when inspecting ISO-BMFF headers (8 MiB).
const MAX_MOOV_BYTES: u64 = 8 * 1024 * 1024;
/// Maximum top-level atoms scanned before giving up on `moov` lookup.
const MAX_TOP_LEVEL_ATOMS: usize = 64;

/// Embedded pure-Rust video codec identifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VideoCodecKind {
    H264,
    Hevc,
    Vp9,
    Vp8,
    Av1,
    Mjpeg,
}

impl VideoCodecKind {
    /// Human-readable short codec tag for diagnostics and logging.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::H264 => "h264",
            Self::Hevc => "hevc",
            Self::Vp9 => "vp9",
            Self::Vp8 => "vp8",
            Self::Av1 => "av1",
            Self::Mjpeg => "mjpeg",
        }
    }
}

/// Clockwise display rotation decoded from MP4 `tkhd` transform matrix.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VideoRotation {
    #[default]
    Deg0,
    Deg90,
    Deg180,
    Deg270,
}

impl VideoRotation {
    /// Return `true` when display width and height are swapped relative to coded pixels.
    #[inline]
    pub const fn swaps_dimensions(self) -> bool {
        matches!(self, Self::Deg90 | Self::Deg270)
    }
}

/// Parsed ISO/IEC 14496-15 `HEVCDecoderConfigurationRecord` (`hvcC`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HvccConfig {
    pub nal_len_size: u8,
    pub param_nals: Vec<Vec<u8>>,
}

/// Supplemental ISO-BMFF video track metadata extracted directly from `moov`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IsoVideoTrackHint {
    pub codec: Option<VideoCodecKind>,
    pub rotation: VideoRotation,
    pub avcc: Option<Vec<u8>>,
    pub hvcc: Option<Vec<u8>>,
    pub av1c: Option<Vec<u8>>,
}

/// Return `true` when `bytes` begins with an ISO-BMFF `ftyp` box (MP4/MOV/M4V/3GP).
pub fn is_mp4_header(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[4..8] == b"ftyp"
}

/// Return `true` when `bytes` begins with an EBML header (Matroska `.mkv` / `.webm`).
pub fn is_ebml_header(bytes: &[u8]) -> bool {
    bytes.len() >= 4 && &bytes[..4] == b"\x1A\x45\xDF\xA3"
}

/// Return `true` when `bytes` begins with a supported embedded video container header.
pub fn is_supported_video_header(bytes: &[u8]) -> bool {
    is_mp4_header(bytes) || is_ebml_header(bytes)
}

/// Parse an ISO/IEC 14496-15 `HEVCDecoderConfigurationRecord` (`hvcC`) into NAL length size
/// and raw parameter-set NAL units (VPS, SPS, PPS, SEI).
pub fn parse_hvcc_config(extra: &[u8]) -> Option<HvccConfig> {
    if extra.len() < 23 {
        return None;
    }
    let nal_len_size = (extra[21] & 0x03) + 1;
    if !(1..=4).contains(&nal_len_size) {
        return None;
    }
    let num_arrays = usize::from(extra[22]);
    let mut pos = 23usize;
    let mut param_nals = Vec::new();
    for _ in 0..num_arrays {
        if pos + 3 > extra.len() {
            break;
        }
        let _nal_type_flags = extra[pos];
        let num_nalus = usize::from(u16::from_be_bytes([extra[pos + 1], extra[pos + 2]]));
        pos += 3;
        for _ in 0..num_nalus {
            if pos + 2 > extra.len() {
                break;
            }
            let nlen = usize::from(u16::from_be_bytes([extra[pos], extra[pos + 1]]));
            pos += 2;
            if nlen == 0 || pos + nlen > extra.len() {
                break;
            }
            param_nals.push(extra[pos..pos + nlen].to_vec());
            pos += nlen;
        }
    }
    Some(HvccConfig {
        nal_len_size,
        param_nals,
    })
}

/// Inspect the primary video track of an ISO-BMFF file on disk (bounded read of `moov` only).
pub fn inspect_isobmff_video_track_file(path: &Path) -> IsoVideoTrackHint {
    let Ok(mut file) = File::open(path) else {
        return IsoVideoTrackHint::default();
    };
    inspect_isobmff_reader(&mut file)
}

/// Inspect the primary video track of an ISO-BMFF byte slice in memory.
pub fn inspect_isobmff_video_track_bytes(bytes: &[u8]) -> IsoVideoTrackHint {
    if !is_mp4_header(bytes) {
        return IsoVideoTrackHint::default();
    }
    let mut cursor = Cursor::new(bytes);
    inspect_isobmff_reader(&mut cursor)
}

fn inspect_isobmff_reader<R: Read + Seek>(reader: &mut R) -> IsoVideoTrackHint {
    let Ok(file_len) = reader.seek(SeekFrom::End(0)) else {
        return IsoVideoTrackHint::default();
    };
    if reader.seek(SeekFrom::Start(0)).is_err() {
        return IsoVideoTrackHint::default();
    }

    let mut offset = 0u64;
    for _ in 0..MAX_TOP_LEVEL_ATOMS {
        if offset + 8 > file_len {
            break;
        }
        if reader.seek(SeekFrom::Start(offset)).is_err() {
            break;
        }
        let mut hdr = [0u8; 8];
        if reader.read_exact(&mut hdr).is_err() {
            break;
        }
        let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
        let fourcc = [hdr[4], hdr[5], hdr[6], hdr[7]];
        let (box_size, header_len) = if size32 == 1 {
            if offset + 16 > file_len {
                break;
            }
            let mut ext = [0u8; 8];
            if reader.read_exact(&mut ext).is_err() {
                break;
            }
            (u64::from_be_bytes(ext), 16u64)
        } else if size32 == 0 {
            (file_len.saturating_sub(offset), 8u64)
        } else {
            (u64::from(size32), 8u64)
        };
        if box_size < header_len || offset.saturating_add(box_size) > file_len {
            break;
        }
        if &fourcc == b"moov" {
            let payload_len = box_size - header_len;
            if payload_len > 0 && payload_len <= MAX_MOOV_BYTES {
                let mut buf = vec![0u8; payload_len as usize];
                if reader.read_exact(&mut buf).is_ok() {
                    return parse_moov_video_hint(&buf);
                }
            }
            break;
        }
        offset = offset.saturating_add(box_size);
    }
    IsoVideoTrackHint::default()
}

fn iter_boxes(data: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 8 <= data.len() {
        let size32 = u32::from_be_bytes([data[pos], data[pos + 1], data[pos + 2], data[pos + 3]]);
        let fourcc = [data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]];
        let (box_size, hdr_len) = if size32 == 1 {
            if pos + 16 > data.len() {
                break;
            }
            let ext = u64::from_be_bytes([
                data[pos + 8],
                data[pos + 9],
                data[pos + 10],
                data[pos + 11],
                data[pos + 12],
                data[pos + 13],
                data[pos + 14],
                data[pos + 15],
            ]);
            let Ok(sz) = usize::try_from(ext) else {
                break;
            };
            (sz, 16usize)
        } else if size32 == 0 {
            (data.len() - pos, 8usize)
        } else {
            (size32 as usize, 8usize)
        };
        if box_size < hdr_len || pos + box_size > data.len() {
            break;
        }
        out.push((fourcc, &data[pos + hdr_len..pos + box_size]));
        pos += box_size;
    }
    out
}

fn find_box<'a>(data: &'a [u8], tag: &[u8; 4]) -> Option<&'a [u8]> {
    iter_boxes(data)
        .into_iter()
        .find(|(cc, _)| cc == tag)
        .map(|(_, body)| body)
}

fn parse_moov_video_hint(moov: &[u8]) -> IsoVideoTrackHint {
    for (cc, trak) in iter_boxes(moov) {
        if &cc != b"trak" {
            continue;
        }
        let Some(mdia) = find_box(trak, b"mdia") else {
            continue;
        };
        let Some(hdlr) = find_box(mdia, b"hdlr") else {
            continue;
        };
        // FullBox (4 bytes) + pre_defined (4 bytes) + handler_type (4 bytes)
        if hdlr.len() < 12 || &hdlr[8..12] != b"vide" {
            continue;
        }

        let mut hint = IsoVideoTrackHint::default();
        if let Some(tkhd) = find_box(trak, b"tkhd") {
            hint.rotation = parse_tkhd_rotation(tkhd);
        }
        if let Some(minf) = find_box(mdia, b"minf")
            && let Some(stbl) = find_box(minf, b"stbl")
            && let Some(stsd) = find_box(stbl, b"stsd")
        {
            parse_stsd_visual_entry(stsd, &mut hint);
        }
        return hint;
    }
    IsoVideoTrackHint::default()
}

/// Decode clockwise display rotation from a `tkhd` box's 3x3 fixed-point matrix.
pub fn parse_tkhd_rotation(tkhd: &[u8]) -> VideoRotation {
    if tkhd.is_empty() {
        return VideoRotation::Deg0;
    }
    let version = tkhd[0];
    // FullBox(4) + times/track_id/reserved/duration: v0 = 4+36=40, v1 = 4+48=52
    let matrix_off = if version == 1 { 52usize } else { 40usize };
    if tkhd.len() < matrix_off + 36 {
        return VideoRotation::Deg0;
    }
    let read_i32 = |off: usize| -> i32 {
        i32::from_be_bytes([tkhd[off], tkhd[off + 1], tkhd[off + 2], tkhd[off + 3]])
    };
    // 16.16 fixed-point entries [a, b, u; c, d, v; x, y, w]
    let a = read_i32(matrix_off) as f64 / 65536.0;
    let b = read_i32(matrix_off + 4) as f64 / 65536.0;
    let c = read_i32(matrix_off + 12) as f64 / 65536.0;
    let d = read_i32(matrix_off + 16) as f64 / 65536.0;
    let angle = b.atan2(a).to_degrees();
    let norm = ((angle.round() as i32) % 360 + 360) % 360;
    let _ = (c, d);
    match norm {
        45..=134 => VideoRotation::Deg90,
        135..=224 => VideoRotation::Deg180,
        225..=314 => VideoRotation::Deg270,
        _ => VideoRotation::Deg0,
    }
}

fn parse_stsd_visual_entry(stsd: &[u8], hint: &mut IsoVideoTrackHint) {
    // FullBox (4) + entry_count (4)
    if stsd.len() < 8 {
        return;
    }
    for (fourcc, entry) in iter_boxes(&stsd[8..]) {
        hint.codec = match &fourcc {
            b"avc1" | b"avc3" => Some(VideoCodecKind::H264),
            b"hvc1" | b"hev1" | b"dvh1" | b"dvhe" => Some(VideoCodecKind::Hevc),
            b"vp09" => Some(VideoCodecKind::Vp9),
            b"vp08" => Some(VideoCodecKind::Vp8),
            b"av01" => Some(VideoCodecKind::Av1),
            b"jpeg" | b"mjpa" | b"mjpb" | b"mjpg" | b"MJPG" => Some(VideoCodecKind::Mjpeg),
            _ => None,
        };
        // VisualSampleEntry fixed body is 78 bytes before child configuration boxes.
        if entry.len() > 78 {
            for (sub_cc, sub_body) in iter_boxes(&entry[78..]) {
                match &sub_cc {
                    b"avcC" => {
                        hint.avcc = Some(sub_body.to_vec());
                        if hint.codec.is_none() {
                            hint.codec = Some(VideoCodecKind::H264);
                        }
                    }
                    b"hvcC" => {
                        hint.hvcc = Some(sub_body.to_vec());
                        if hint.codec.is_none() {
                            hint.codec = Some(VideoCodecKind::Hevc);
                        }
                    }
                    b"av1C" => {
                        hint.av1c = Some(sub_body.to_vec());
                        if hint.codec.is_none() {
                            hint.codec = Some(VideoCodecKind::Av1);
                        }
                    }
                    _ => {}
                }
            }
        }
        if hint.codec.is_some() {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_box(tag: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let len = (8 + body.len()) as u32;
        let mut v = Vec::with_capacity(len as usize);
        v.extend_from_slice(&len.to_be_bytes());
        v.extend_from_slice(tag);
        v.extend_from_slice(body);
        v
    }

    #[test]
    fn parses_hvcc_configuration_record_and_parameter_nals() {
        let mut hvcc = vec![0u8; 23];
        hvcc[0] = 1; // configurationVersion
        hvcc[21] = 0xFC | 3; // lengthSizeMinusOne = 3 -> 4 bytes
        hvcc[22] = 2; // 2 arrays (VPS + SPS)
        // Array 0: VPS
        hvcc.push(32);
        hvcc.extend_from_slice(&1u16.to_be_bytes());
        hvcc.extend_from_slice(&4u16.to_be_bytes());
        hvcc.extend_from_slice(&[0x40, 0x01, 0xAA, 0xBB]);
        // Array 1: SPS
        hvcc.push(33);
        hvcc.extend_from_slice(&1u16.to_be_bytes());
        hvcc.extend_from_slice(&3u16.to_be_bytes());
        hvcc.extend_from_slice(&[0x42, 0x01, 0xCC]);

        let parsed = parse_hvcc_config(&hvcc).expect("valid hvcC");
        assert_eq!(parsed.nal_len_size, 4);
        assert_eq!(parsed.param_nals.len(), 2);
        assert_eq!(parsed.param_nals[0], vec![0x40, 0x01, 0xAA, 0xBB]);
        assert_eq!(parsed.param_nals[1], vec![0x42, 0x01, 0xCC]);
    }

    #[test]
    fn parses_tkhd_rotation_and_stsd_av1_box() {
        let mut tkhd = vec![0u8; 92];
        tkhd[0] = 0; // version 0 -> matrix at offset 40
        // 90 deg CW: a=0, b=+1 (0x00010000), c=-1 (0xFFFF0000), d=0
        tkhd[44..48].copy_from_slice(&0x0001_0000i32.to_be_bytes());
        tkhd[52..56].copy_from_slice(&(-0x0001_0000i32).to_be_bytes());
        assert_eq!(parse_tkhd_rotation(&tkhd), VideoRotation::Deg90);

        let av1c_body = [0x81, 0x04, 0x0C, 0x00];
        let mut av01_body = vec![0u8; 78];
        av01_body.extend_from_slice(&mk_box(b"av1C", &av1c_body));
        let mut stsd_body = vec![0u8; 8];
        stsd_body[7] = 1;
        stsd_body.extend_from_slice(&mk_box(b"av01", &av01_body));

        let mut hdlr_body = vec![0u8; 16];
        hdlr_body[8..12].copy_from_slice(b"vide");
        let stbl = mk_box(b"stbl", &mk_box(b"stsd", &stsd_body));
        let minf = mk_box(b"minf", &stbl);
        let mut mdia_body = mk_box(b"hdlr", &hdlr_body);
        mdia_body.extend_from_slice(&minf);
        let mut trak_body = mk_box(b"tkhd", &tkhd);
        trak_body.extend_from_slice(&mk_box(b"mdia", &mdia_body));
        let moov = mk_box(b"moov", &mk_box(b"trak", &trak_body));
        let mut mp4 = mk_box(b"ftyp", b"isom\0\0\x02\0isom");
        mp4.extend_from_slice(&moov);

        assert!(is_supported_video_header(&mp4));
        assert!(is_supported_video_header(b"\x1A\x45\xDF\xA3\x9F"));
        let hint = inspect_isobmff_video_track_bytes(&mp4);
        assert_eq!(hint.codec, Some(VideoCodecKind::Av1));
        assert_eq!(hint.rotation, VideoRotation::Deg90);
        assert_eq!(hint.av1c.as_deref(), Some(&av1c_body[..]));
    }
}
