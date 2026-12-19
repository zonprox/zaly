//! In-process pure-Rust video & audio demuxer/decoder pipeline:
//! - Containers: MP4 / MOV / M4V / 3GP (`isomp4` + `tkhd` rotation & `stsd` config inspector)
//!   and MKV / WebM (`mkv`), with magic-byte sniffing fallback.
//! - Video codecs: H.264/AVC (`rust_h264` Baseline/Main/High/High 10/4:2:2 + B-frames),
//!   H.265/HEVC (`rust_h265` Main/Main 10/12-bit), VP9 (`rusty_vp9`), VP8 (`vp8-decoder`),
//!   AV1 (`fabric_av1`), and MJPEG (`image`).
//! - Audio codecs: AAC, MP3, Opus (`opus`), Vorbis, FLAC, ALAC, ADPCM, PCM.
//! - First-frame poster extraction to PNG without requiring external `ffmpeg` or `ffprobe`.

use std::fs::File;
use std::io::Cursor;
use std::path::Path;

use image::{DynamicImage, RgbaImage};
use symphonia::core::codecs::audio::well_known::CODEC_ID_OPUS;
use symphonia::core::codecs::audio::{AudioCodecParameters, AudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::video::well_known::extra_data::{
    VIDEO_EXTRA_DATA_ID_AV1_DECODER_CONFIG, VIDEO_EXTRA_DATA_ID_AVC_DECODER_CONFIG,
    VIDEO_EXTRA_DATA_ID_HEVC_DECODER_CONFIG,
};
use symphonia::core::codecs::video::well_known::{
    CODEC_ID_AV1, CODEC_ID_H264, CODEC_ID_HEVC, CODEC_ID_MJPEG, CODEC_ID_VP8, CODEC_ID_VP9,
};
use symphonia::core::codecs::video::{VideoCodecId, VideoCodecParameters};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase, Timestamp};

use super::codecs::{DecodedVideoFrame, EmbeddedVideoDecoder, VideoDecoderInit};
use super::container::{
    IsoVideoTrackHint, VideoCodecKind, VideoRotation, inspect_isobmff_video_track_bytes,
    inspect_isobmff_video_track_file, is_ebml_header,
};
pub use super::container::{is_mp4_header, is_supported_video_header};
use crate::error::MediaError;
use crate::image::encode_fast_png_bytes;

/// Maximum consecutive demux or decode errors tolerated before aborting stream playback.
const MAX_CONSECUTIVE_ERRORS: usize = 64;
/// Maximum video frames/packets scanned when extracting a single poster frame.
const MAX_POSTER_SCAN_PACKETS: usize = 96;
/// Maximum sample packets inspected during lightweight FPS estimation.
const MAX_FPS_SAMPLE_PACKETS: usize = 24;
/// Maximum accepted single Annex-B access unit size (8 MiB).
const MAX_ANNEXB_AU_BYTES: usize = 8 * 1024 * 1024;
/// Maximum in-memory video bytes accepted by [`extract_mp4_poster_png_from_bytes`].
pub const MAX_IN_MEMORY_MP4_POSTER_BYTES: usize = 32 * 1024 * 1024;
/// Maximum Opus decoded samples per channel in one 120 ms frame at 48 kHz.
const OPUS_MAX_FRAME_SAMPLES_PER_CH: usize = 5760;

/// Lightweight metadata probed in-process from an MP4/MOV/MKV/WebM container.
#[derive(Clone, Debug, PartialEq)]
pub struct Mp4Probe {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration: f64,
    pub has_video: bool,
    pub has_audio: bool,
    pub video_h264: bool,
    pub video_supported: bool,
    pub codec: Option<VideoCodecKind>,
    pub rotation: VideoRotation,
    pub audio_decodable: bool,
}

/// Parsed ISO/IEC 14496-15 `avcC` decoder configuration record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AvccConfig {
    pub nal_len_size: usize,
    pub sps_pps_annexb: Vec<u8>,
}

/// Single decoded video frame ready for GPUI (`bgra`) or PNG encoding (`rgba`).
pub type Mp4VideoFrame = DecodedVideoFrame;

/// Decoded interleaved `f32` audio chunk ready for `cpal` playback.
#[derive(Clone, Debug)]
pub struct Mp4AudioChunk {
    pub samples: Vec<f32>,
    pub sample_rate: u32,
    pub channels: u16,
    pub pts_secs: f64,
}

/// Parse an ISO/IEC 14496-15 `AVCDecoderConfigurationRecord` (`avcC`) into NAL length size
/// and an Annex-B byte stream containing all SPS and PPS parameter sets.
pub fn parse_avcc_config(extra: &[u8]) -> Option<AvccConfig> {
    if extra.len() < 7 || extra[0] != 1 {
        return None;
    }
    let nal_len_size = usize::from((extra[4] & 0x03) + 1);
    if !(1..=4).contains(&nal_len_size) {
        return None;
    }

    let mut pos = 5usize;
    let num_sps = usize::from(extra[pos] & 0x1F);
    pos += 1;

    let mut sps_pps = Vec::with_capacity(extra.len() + 16);
    for _ in 0..num_sps {
        if pos + 2 > extra.len() {
            return None;
        }
        let nlen = usize::from(u16::from_be_bytes([extra[pos], extra[pos + 1]]));
        pos += 2;
        if nlen == 0 || pos + nlen > extra.len() {
            return None;
        }
        sps_pps.extend_from_slice(&[0, 0, 0, 1]);
        sps_pps.extend_from_slice(&extra[pos..pos + nlen]);
        pos += nlen;
    }

    if pos >= extra.len() {
        return None;
    }
    let num_pps = usize::from(extra[pos]);
    pos += 1;
    for _ in 0..num_pps {
        if pos + 2 > extra.len() {
            return None;
        }
        let nlen = usize::from(u16::from_be_bytes([extra[pos], extra[pos + 1]]));
        pos += 2;
        if nlen == 0 || pos + nlen > extra.len() {
            return None;
        }
        sps_pps.extend_from_slice(&[0, 0, 0, 1]);
        sps_pps.extend_from_slice(&extra[pos..pos + nlen]);
        pos += nlen;
    }

    if sps_pps.is_empty() {
        return None;
    }

    Some(AvccConfig {
        nal_len_size,
        sps_pps_annexb: sps_pps,
    })
}

/// Convert an AVCC length-prefixed H.264 MP4 sample into Annex-B start-code framing.
/// Returns `Ok(is_idr)` where `is_idr` is `true` if the sample contains an IDR slice (NAL type 5).
pub fn avcc_sample_to_annexb(
    sample: &[u8],
    nal_len_size: usize,
    prepend_sps_pps: Option<&[u8]>,
    out: &mut Vec<u8>,
) -> Result<bool, MediaError> {
    out.clear();
    if sample.is_empty() || !(1..=4).contains(&nal_len_size) {
        return Ok(false);
    }

    let mut has_idr = false;
    let mut has_sps = false;
    let mut scan = 0usize;
    while scan + nal_len_size <= sample.len() {
        let nlen = read_be_uint(&sample[scan..scan + nal_len_size]);
        scan += nal_len_size;
        if nlen == 0 || scan + nlen > sample.len() {
            break;
        }
        let nal_type = sample[scan] & 0x1F;
        if nal_type == 5 {
            has_idr = true;
        } else if nal_type == 7 {
            has_sps = true;
        }
        scan += nlen;
    }

    if let Some(hdr) = prepend_sps_pps
        && !has_sps
        && !hdr.is_empty()
    {
        out.extend_from_slice(hdr);
    }

    let mut pos = 0usize;
    while pos + nal_len_size <= sample.len() {
        let nlen = read_be_uint(&sample[pos..pos + nal_len_size]);
        pos += nal_len_size;
        if nlen == 0 {
            continue;
        }
        if pos + nlen > sample.len() {
            break;
        }
        if out.len().saturating_add(4 + nlen) > MAX_ANNEXB_AU_BYTES {
            return Err(MediaError::Message(
                "H.264 access unit exceeds safety limit".into(),
            ));
        }
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(&sample[pos..pos + nlen]);
        pos += nlen;
    }

    Ok(has_idr)
}

fn read_be_uint(bytes: &[u8]) -> usize {
    let mut v = 0usize;
    for &b in bytes {
        v = (v << 8) | usize::from(b);
    }
    v
}

fn time_to_secs(t: Time) -> f64 {
    t.as_nanos() as f64 / 1_000_000_000.0
}

fn ts_to_secs(ts: Timestamp, tb: Option<TimeBase>) -> f64 {
    tb.map(|b| time_to_secs(b.calc_time_saturating(ts)))
        .unwrap_or(0.0)
}

fn frames_to_secs(frames: u64, tb: Option<TimeBase>) -> f64 {
    let ts = Timestamp::new(frames.min(i64::MAX as u64) as i64);
    ts_to_secs(ts, tb)
}

fn map_symphonia_video_codec(id: VideoCodecId) -> Option<VideoCodecKind> {
    match id {
        CODEC_ID_H264 => Some(VideoCodecKind::H264),
        CODEC_ID_HEVC => Some(VideoCodecKind::Hevc),
        CODEC_ID_VP9 => Some(VideoCodecKind::Vp9),
        CODEC_ID_VP8 => Some(VideoCodecKind::Vp8),
        CODEC_ID_AV1 => Some(VideoCodecKind::Av1),
        CODEC_ID_MJPEG => Some(VideoCodecKind::Mjpeg),
        _ => None,
    }
}

fn resolve_video_codec_and_extra<'a>(
    vp: &'a VideoCodecParameters,
    iso_hint: &'a IsoVideoTrackHint,
) -> (Option<VideoCodecKind>, Option<&'a [u8]>) {
    let codec = map_symphonia_video_codec(vp.codec).or(iso_hint.codec);
    let extra = match codec {
        Some(VideoCodecKind::H264) => vp
            .extra_data
            .iter()
            .find(|ed| ed.id == VIDEO_EXTRA_DATA_ID_AVC_DECODER_CONFIG)
            .map(|ed| ed.data.as_ref())
            .or(iso_hint.avcc.as_deref())
            .or_else(|| vp.extra_data.first().map(|ed| ed.data.as_ref())),
        Some(VideoCodecKind::Hevc) => vp
            .extra_data
            .iter()
            .find(|ed| ed.id == VIDEO_EXTRA_DATA_ID_HEVC_DECODER_CONFIG)
            .map(|ed| ed.data.as_ref())
            .or(iso_hint.hvcc.as_deref())
            .or_else(|| vp.extra_data.first().map(|ed| ed.data.as_ref())),
        Some(VideoCodecKind::Av1) => vp
            .extra_data
            .iter()
            .find(|ed| ed.id == VIDEO_EXTRA_DATA_ID_AV1_DECODER_CONFIG)
            .map(|ed| ed.data.as_ref())
            .or(iso_hint.av1c.as_deref()),
        _ => None,
    };
    (codec, extra)
}

fn open_video_format_file(path: &Path) -> Result<Box<dyn FormatReader>, MediaError> {
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let lower = ext.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "mp4" | "m4v" | "mov" | "3gp" | "mkv" | "webm" | "ogg" | "ogv"
        ) {
            hint.with_extension(&lower);
        }
    }
    let try_probe = |h: &Hint| -> Result<Box<dyn FormatReader>, MediaError> {
        let file = File::open(path)?;
        let mss = MediaSourceStream::new(Box::new(file), Default::default());
        symphonia::default::get_probe()
            .probe(h, mss, FormatOptions::default(), MetadataOptions::default())
            .map_err(|e| MediaError::Message(format!("video container probe failed: {e}")))
    };
    try_probe(&hint).or_else(|_| try_probe(&Hint::new()))
}

fn open_video_format_bytes(bytes: Vec<u8>) -> Result<Box<dyn FormatReader>, MediaError> {
    let mut hint = Hint::new();
    if is_ebml_header(&bytes) {
        hint.with_extension("mkv");
    } else if is_mp4_header(&bytes) {
        hint.with_extension("mp4");
    }
    let mss = MediaSourceStream::new(Box::new(Cursor::new(bytes)), Default::default());
    symphonia::default::get_probe()
        .probe(
            &hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )
        .map_err(|e| MediaError::Message(format!("video memory probe failed: {e}")))
}

fn is_audio_decodable(ap: &AudioCodecParameters) -> bool {
    if ap.codec == CODEC_ID_OPUS {
        return true;
    }
    symphonia::default::get_codecs()
        .make_audio_decoder(ap, &AudioDecoderOptions::default())
        .is_ok()
}

/// Probe a video container (MP4/MOV/M4V/3GP/MKV/WebM) completely in-process without `ffprobe`.
pub fn probe_mp4(path: &Path) -> Result<Mp4Probe, MediaError> {
    let iso_hint = inspect_isobmff_video_track_file(path);
    let mut format = open_video_format_file(path)?;

    let mut width = 0u32;
    let mut height = 0u32;
    let mut duration = 0.0f64;
    let mut has_video = false;
    let mut has_audio = false;
    let mut codec: Option<VideoCodecKind> = None;
    let mut audio_decodable = false;
    let mut video_track_id: Option<u32> = None;
    let mut video_tb: Option<TimeBase> = None;

    for tr in format.tracks() {
        let Some(cp) = tr.codec_params.as_ref() else {
            continue;
        };
        if let Some(vp) = cp.video()
            && !has_video
        {
            has_video = true;
            video_track_id = Some(tr.id);
            video_tb = tr.time_base;
            width = u32::from(vp.width.unwrap_or(0));
            height = u32::from(vp.height.unwrap_or(0));
            let (resolved_codec, _) = resolve_video_codec_and_extra(vp, &iso_hint);
            codec = resolved_codec;
            if let Some(nframes) = tr.num_frames {
                let d = frames_to_secs(nframes, tr.time_base);
                if d.is_finite() && d > duration {
                    duration = d;
                }
            }
        } else if let Some(ap) = cp.audio()
            && !has_audio
        {
            has_audio = true;
            audio_decodable = is_audio_decodable(ap);
            if let Some(nframes) = tr.num_frames {
                let d = frames_to_secs(nframes, tr.time_base);
                if d.is_finite() && d > duration {
                    duration = d;
                }
            }
        }
    }

    if !has_video {
        return Err(MediaError::Message("container has no video track".into()));
    }

    let mut fps = 30.0f64;
    if let (Some(vtid), Some(tb)) = (video_track_id, video_tb) {
        let mut dur_sum = 0.0f64;
        let mut dur_cnt = 0usize;
        let mut scanned = 0usize;
        while scanned < MAX_FPS_SAMPLE_PACKETS * 3 && dur_cnt < MAX_FPS_SAMPLE_PACKETS {
            scanned += 1;
            let Ok(Some(pkt)) = format.next_packet() else {
                break;
            };
            if pkt.track_id != vtid {
                continue;
            }
            let dur_ticks = pkt.dur.get();
            if dur_ticks > 0 {
                let sec = frames_to_secs(dur_ticks, Some(tb));
                if sec.is_finite() && sec > 0.004 && sec < 0.5 {
                    dur_sum += sec;
                    dur_cnt += 1;
                }
            }
        }
        if dur_cnt > 0 && dur_sum > 0.0 {
            let est = dur_cnt as f64 / dur_sum;
            if est.is_finite() && (5.0..=120.0).contains(&est) {
                fps = est;
            }
        }
    }

    let (disp_w, disp_h) = if iso_hint.rotation.swaps_dimensions() {
        (height, width)
    } else {
        (width, height)
    };

    Ok(Mp4Probe {
        width: if disp_w > 0 { disp_w } else { 640 },
        height: if disp_h > 0 { disp_h } else { 360 },
        fps,
        duration,
        has_video,
        has_audio,
        video_h264: codec == Some(VideoCodecKind::H264),
        video_supported: codec.is_some(),
        codec,
        rotation: iso_hint.rotation,
        audio_decodable,
    })
}

/// Streaming in-process multi-codec video reader (`H.264`, `H.265/HEVC`, `VP9`, `VP8`, `AV1`, `MJPEG`)
/// over MP4/MOV/M4V/3GP and MKV/WebM containers.
pub struct Mp4VideoReader {
    format: Box<dyn FormatReader>,
    track_id: u32,
    time_base: Option<TimeBase>,
    decoder: EmbeddedVideoDecoder,
    start_sec: f64,
    eof: bool,
    consecutive_errors: usize,
}

impl Mp4VideoReader {
    /// Open a video file on disk and seek to `start_sec` ready to stream decoded RGBA frames.
    pub fn open(path: &Path, start_sec: f64) -> Result<Self, MediaError> {
        let iso_hint = inspect_isobmff_video_track_file(path);
        let format = open_video_format_file(path)?;
        Self::from_format(format, &iso_hint, start_sec)
    }

    /// Open a video container byte buffer in memory ready to decode frames.
    pub fn from_bytes(bytes: Vec<u8>, start_sec: f64) -> Result<Self, MediaError> {
        let iso_hint = inspect_isobmff_video_track_bytes(&bytes);
        let format = open_video_format_bytes(bytes)?;
        Self::from_format(format, &iso_hint, start_sec)
    }

    fn from_format(
        mut format: Box<dyn FormatReader>,
        iso_hint: &IsoVideoTrackHint,
        start_sec: f64,
    ) -> Result<Self, MediaError> {
        let track = format
            .default_track(TrackType::Video)
            .ok_or_else(|| MediaError::Message("container has no video track".into()))?;
        let track_id = track.id;
        let time_base = track.time_base;
        let vp = track
            .codec_params
            .as_ref()
            .and_then(|cp| cp.video())
            .ok_or_else(|| MediaError::Message("video track missing codec params".into()))?;
        let (codec, extra_data) = resolve_video_codec_and_extra(vp, iso_hint);
        let decoder = EmbeddedVideoDecoder::new(VideoDecoderInit {
            codec,
            extra_data,
            rotation: iso_hint.rotation,
        })?;

        let clamped_start = start_sec.max(0.0);
        if clamped_start > 0.05
            && let Some(t) = Time::try_from_secs_f64(clamped_start)
        {
            let _ = format.seek(
                SeekMode::Coarse,
                SeekTo::Time {
                    time: t,
                    track_id: Some(track_id),
                },
            );
        }

        Ok(Self {
            format,
            track_id,
            time_base,
            decoder,
            start_sec: clamped_start,
            eof: false,
            consecutive_errors: 0,
        })
    }

    /// Decode and return the next display-ordered RGBA frame scaled to fit `max_dim`, or `Ok(None)` at EOF.
    pub fn next_frame(&mut self, max_dim: u32) -> Result<Option<Mp4VideoFrame>, MediaError> {
        loop {
            while let Some(frame) = self.decoder.pop_ready() {
                if self.start_sec > 0.1 && frame.pts_secs + 0.08 < self.start_sec {
                    continue;
                }
                self.start_sec = 0.0;
                return Ok(Some(frame));
            }
            if self.eof {
                return Ok(None);
            }

            let pkt = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => {
                    self.eof = true;
                    self.decoder.flush(max_dim);
                    continue;
                }
                Err(SymphoniaError::IoError(err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    self.eof = true;
                    self.decoder.flush(max_dim);
                    continue;
                }
                Err(e) => {
                    self.consecutive_errors += 1;
                    if self.consecutive_errors > MAX_CONSECUTIVE_ERRORS {
                        return Err(MediaError::Message(format!("video demux error: {e}")));
                    }
                    continue;
                }
            };
            if pkt.track_id != self.track_id || pkt.data.is_empty() {
                continue;
            }
            let pts_secs = ts_to_secs(pkt.pts, self.time_base);
            self.decoder.push_packet(&pkt.data, pts_secs, max_dim)?;
            self.consecutive_errors = 0;
        }
    }
}

enum AudioDecodeBackend {
    Symphonia(Box<dyn AudioDecoder>),
    Opus {
        decoder: opus::Decoder,
        channels: u16,
        pcm_i16: Vec<i16>,
    },
}

/// Streaming in-process audio reader (`AAC`, `MP3`, `Opus`, `Vorbis`, `FLAC`, `ALAC`, `ADPCM`, `PCM` -> `f32`).
pub struct Mp4AudioReader {
    format: Box<dyn FormatReader>,
    track_id: u32,
    time_base: Option<TimeBase>,
    backend: AudioDecodeBackend,
    scratch: Vec<f32>,
    consecutive_errors: usize,
}

impl Mp4AudioReader {
    /// Open a video/audio container's primary audio track and seek to `start_sec`.
    pub fn open(path: &Path, start_sec: f64) -> Result<Self, MediaError> {
        let mut format = open_video_format_file(path)?;
        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| MediaError::Message("container has no audio track".into()))?;
        let track_id = track.id;
        let time_base = track.time_base;
        let ap = track
            .codec_params
            .as_ref()
            .and_then(|cp| cp.audio())
            .cloned()
            .ok_or_else(|| MediaError::Message("audio track missing codec params".into()))?;

        let backend = if ap.codec == CODEC_ID_OPUS {
            let ch_count = ap
                .channels
                .as_ref()
                .map(|c| c.count())
                .unwrap_or(2)
                .clamp(1, 2);
            let opus_ch = if ch_count == 1 {
                opus::Channels::Mono
            } else {
                opus::Channels::Stereo
            };
            let decoder = opus::Decoder::new(48_000, opus_ch)?;
            AudioDecodeBackend::Opus {
                decoder,
                channels: ch_count as u16,
                pcm_i16: vec![0i16; OPUS_MAX_FRAME_SAMPLES_PER_CH * ch_count],
            }
        } else {
            let decoder = symphonia::default::get_codecs()
                .make_audio_decoder(&ap, &AudioDecoderOptions::default())
                .map_err(|e| MediaError::DecoderUnavailable(format!("audio codec: {e}")))?;
            AudioDecodeBackend::Symphonia(decoder)
        };

        let clamped_start = start_sec.max(0.0);
        if clamped_start > 0.05
            && let Some(t) = Time::try_from_secs_f64(clamped_start)
        {
            let _ = format.seek(
                SeekMode::Coarse,
                SeekTo::Time {
                    time: t,
                    track_id: Some(track_id),
                },
            );
        }

        Ok(Self {
            format,
            track_id,
            time_base,
            backend,
            scratch: Vec::with_capacity(4096),
            consecutive_errors: 0,
        })
    }

    /// Decode the next interleaved `f32` audio packet, or `Ok(None)` at EOF.
    pub fn next_chunk(&mut self) -> Result<Option<Mp4AudioChunk>, MediaError> {
        loop {
            let pkt = match self.format.next_packet() {
                Ok(Some(p)) => p,
                Ok(None) => return Ok(None),
                Err(SymphoniaError::IoError(err))
                    if err.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    return Ok(None);
                }
                Err(e) => {
                    self.consecutive_errors += 1;
                    if self.consecutive_errors > MAX_CONSECUTIVE_ERRORS {
                        return Err(MediaError::Message(format!("audio demux: {e}")));
                    }
                    continue;
                }
            };
            if pkt.track_id != self.track_id || pkt.data.is_empty() {
                continue;
            }
            let pts_secs = ts_to_secs(pkt.pts, self.time_base);
            match &mut self.backend {
                AudioDecodeBackend::Opus {
                    decoder,
                    channels,
                    pcm_i16,
                } => {
                    let frames = match decoder.decode(&pkt.data, pcm_i16, false) {
                        Ok(n) if n > 0 => n,
                        Ok(_) => continue,
                        Err(_) => {
                            self.consecutive_errors += 1;
                            if self.consecutive_errors > MAX_CONSECUTIVE_ERRORS {
                                return Err(MediaError::Message(
                                    "too many opus audio decode errors".into(),
                                ));
                            }
                            continue;
                        }
                    };
                    let total = frames.saturating_mul(usize::from(*channels));
                    self.scratch.clear();
                    self.scratch
                        .extend(pcm_i16.iter().take(total).map(|&s| f32::from(s) / 32768.0));
                    self.consecutive_errors = 0;
                    return Ok(Some(Mp4AudioChunk {
                        samples: self.scratch.clone(),
                        sample_rate: 48_000,
                        channels: *channels,
                        pts_secs,
                    }));
                }
                AudioDecodeBackend::Symphonia(decoder) => {
                    let decoded = match decoder.decode(&pkt) {
                        Ok(buf) => buf,
                        Err(SymphoniaError::ResetRequired) => {
                            decoder.reset();
                            continue;
                        }
                        Err(_) => {
                            self.consecutive_errors += 1;
                            if self.consecutive_errors > MAX_CONSECUTIVE_ERRORS {
                                return Err(MediaError::Message(
                                    "too many audio decode errors".into(),
                                ));
                            }
                            continue;
                        }
                    };
                    let spec = decoded.spec();
                    let sample_rate = spec.rate();
                    let ch_count = spec.channels().count();
                    if sample_rate == 0 || ch_count == 0 {
                        continue;
                    }
                    self.scratch.clear();
                    decoded.copy_to_vec_interleaved::<f32>(&mut self.scratch);
                    if self.scratch.is_empty() {
                        continue;
                    }
                    self.consecutive_errors = 0;
                    return Ok(Some(Mp4AudioChunk {
                        samples: self.scratch.clone(),
                        sample_rate,
                        channels: ch_count.min(usize::from(u16::MAX)) as u16,
                        pts_secs,
                    }));
                }
            }
        }
    }
}

/// Convert interleaved `f32` audio samples from `(src_rate, src_ch)` to `(dst_rate, dst_ch)`
/// using linear interpolation and stereo/mono channel fold-down.
pub fn resample_interleaved_f32(
    src: &[f32],
    src_rate: u32,
    src_ch: u16,
    dst_rate: u32,
    dst_ch: u16,
) -> Vec<f32> {
    let sc = usize::from(src_ch.max(1));
    let dc = usize::from(dst_ch.max(1));
    let src_frames = src.len() / sc;
    if src_frames == 0 || src_rate == 0 || dst_rate == 0 {
        return Vec::new();
    }
    if src_rate == dst_rate && sc == dc {
        return src[..src_frames * sc].to_vec();
    }

    let ratio = f64::from(src_rate) / f64::from(dst_rate);
    let dst_frames = ((src_frames as f64) / ratio).round().max(1.0) as usize;
    let mut out = Vec::with_capacity(dst_frames * dc);

    let sample_at = |frame: usize, ch: usize| -> f32 {
        let base = frame.min(src_frames - 1) * sc;
        if sc == 1 {
            src[base]
        } else if dc == 1 {
            (src[base] + src[base + 1]) * 0.5
        } else {
            src[base + ch.min(sc - 1)]
        }
    };

    for i in 0..dst_frames {
        let pos = (i as f64) * ratio;
        let idx0 = (pos.floor() as usize).min(src_frames - 1);
        let idx1 = (idx0 + 1).min(src_frames - 1);
        let frac = (pos - idx0 as f64) as f32;
        for ch in 0..dc {
            let s0 = sample_at(idx0, ch);
            let s1 = sample_at(idx1, ch);
            out.push(s0 + (s1 - s0) * frac);
        }
    }
    out
}

/// Extract the first decodable keyframe from a supported video file on disk as PNG bytes.
pub fn extract_mp4_poster_png(path: &Path, max_dim: u32) -> Result<Vec<u8>, MediaError> {
    let mut reader = Mp4VideoReader::open(path, 0.0)?;
    extract_poster_from_reader(&mut reader, max_dim)
}

/// Extract the first decodable keyframe from an in-memory video byte slice as PNG bytes.
pub fn extract_mp4_poster_png_from_bytes(
    bytes: Vec<u8>,
    max_dim: u32,
) -> Result<Vec<u8>, MediaError> {
    if bytes.len() > MAX_IN_MEMORY_MP4_POSTER_BYTES {
        return Err(MediaError::Message(
            "video poster buffer exceeds safety limit".into(),
        ));
    }
    let mut reader = Mp4VideoReader::from_bytes(bytes, 0.0)?;
    extract_poster_from_reader(&mut reader, max_dim)
}

fn extract_poster_from_reader(
    reader: &mut Mp4VideoReader,
    max_dim: u32,
) -> Result<Vec<u8>, MediaError> {
    for _ in 0..MAX_POSTER_SCAN_PACKETS {
        let Some(frame) = reader.next_frame(max_dim)? else {
            break;
        };
        if let Some(rgba) = RgbaImage::from_raw(frame.width, frame.height, frame.rgba) {
            return encode_fast_png_bytes(&DynamicImage::ImageRgba8(rgba));
        }
    }
    Err(MediaError::Message(
        "video poster extraction found no decodable keyframe".into(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_avcc_config_extracts_sps_pps_and_length_size() {
        let avcc = [
            0x01, 0x42, 0x00, 0x1E, 0xFF, 0xE1, 0x00, 0x04, 0x67, 0x42, 0x00, 0x1E, 0x01, 0x00,
            0x03, 0x68, 0xCE, 0x38,
        ];
        let cfg = parse_avcc_config(&avcc).expect("valid avcC");
        assert_eq!(cfg.nal_len_size, 4);
        assert_eq!(
            cfg.sps_pps_annexb,
            vec![
                0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1E, 0, 0, 0, 1, 0x68, 0xCE, 0x38
            ]
        );
        assert!(parse_avcc_config(&[]).is_none());
        assert!(parse_avcc_config(&[0x02, 0, 0, 0, 0, 0, 0]).is_none());
    }

    #[test]
    fn avcc_sample_to_annexb_converts_length_prefixed_nals_and_detects_idr() {
        let cfg = [0, 0, 0, 1, 0x67, 0x42];
        let sample = [0x00, 0x00, 0x00, 0x03, 0x65, 0xAA, 0xBB];
        let mut out = Vec::new();
        let idr = avcc_sample_to_annexb(&sample, 4, Some(&cfg), &mut out).expect("convert");
        assert!(idr);
        assert_eq!(
            out,
            vec![0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x65, 0xAA, 0xBB]
        );
    }

    #[test]
    fn resample_interleaved_f32_handles_rate_and_channel_conversion() {
        let mono_24k = vec![0.25f32, 0.5, 0.75, 1.0];
        let stereo_48k = resample_interleaved_f32(&mono_24k, 24_000, 1, 48_000, 2);
        assert_eq!(stereo_48k.len(), 8 * 2);
        assert!((stereo_48k[0] - 0.25).abs() < 1e-5);
        assert!((stereo_48k[1] - 0.25).abs() < 1e-5);
    }

    #[test]
    fn video_header_detection_covers_mp4_mov_and_mkv_webm() {
        assert!(is_mp4_header(b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00"));
        assert!(is_supported_video_header(
            b"\x00\x00\x00\x18ftypqt  \x00\x00\x00\x00"
        ));
        assert!(is_supported_video_header(b"\x1A\x45\xDF\xA3\x9F\x42"));
        assert!(!is_supported_video_header(
            b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0D"
        ));
        assert!(!is_mp4_header(b"short"));
    }

    #[test]
    fn symphonia_codec_mapping_covers_all_six_embedded_codecs() {
        assert_eq!(
            map_symphonia_video_codec(CODEC_ID_H264),
            Some(VideoCodecKind::H264)
        );
        assert_eq!(
            map_symphonia_video_codec(CODEC_ID_HEVC),
            Some(VideoCodecKind::Hevc)
        );
        assert_eq!(
            map_symphonia_video_codec(CODEC_ID_VP9),
            Some(VideoCodecKind::Vp9)
        );
        assert_eq!(
            map_symphonia_video_codec(CODEC_ID_VP8),
            Some(VideoCodecKind::Vp8)
        );
        assert_eq!(
            map_symphonia_video_codec(CODEC_ID_AV1),
            Some(VideoCodecKind::Av1)
        );
        assert_eq!(
            map_symphonia_video_codec(CODEC_ID_MJPEG),
            Some(VideoCodecKind::Mjpeg)
        );
    }
}
