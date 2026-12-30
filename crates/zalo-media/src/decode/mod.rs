//! Zero-buffering real-time H.264 packet decoder backed by embedded OpenH264.
//!
//! Decodes Annex-B access units directly in-process to tightly-packed RGBA8 buffers
//! without external FFmpeg subprocesses or `libavcodec` dynamic FFI.

use image::RgbaImage;
use image::imageops::FilterType;
use openh264::decoder::{DecodedYUV, Decoder};
use openh264::formats::YUVSource as _;
use zalo_domain::ports::media::MediaPipelinePort;

use crate::error::MediaError;

/// Maximum accepted H.264 Annex-B access unit size (8 MiB).
const MAX_VIDEO_PACKET_BYTES: usize = 8 * 1024 * 1024;
/// Maximum accepted decoded frame dimension on either axis.
const MAX_VIDEO_DIMENSION: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Safe real-time H.264 packet decoder backed by embedded `openh264`.
///
/// Automatically detects mid-call SPS/PPS parameter-set changes (e.g., remote screen
/// rotation or resolution switch) and sustained decode failures to reset the decoder
/// cleanly without freezing playback.
pub struct LiveVideoDecoder {
    decoder: Decoder,
    last_sps: Vec<u8>,
    last_pps: Vec<u8>,
    consecutive_errors: u32,
}

impl LiveVideoDecoder {
    pub fn is_available() -> bool {
        true
    }

    pub fn new(hevc: bool) -> Result<Self, MediaError> {
        Self::new_by_name(if hevc { "hevc" } else { "h264" })
    }

    pub fn new_by_name(codec_raw: &str) -> Result<Self, MediaError> {
        let dec_name = normalize_decoder_name(codec_raw);
        if dec_name != "h264" {
            return Err(MediaError::DecoderUnavailable(format!(
                "embedded decoder only supports H.264, got {codec_raw}"
            )));
        }
        let decoder = Decoder::new()
            .map_err(|e| MediaError::DecoderUnavailable(format!("openh264 init: {e}")))?;
        Ok(Self {
            decoder,
            last_sps: Vec::new(),
            last_pps: Vec::new(),
            consecutive_errors: 0,
        })
    }

    pub fn reset(&mut self) {
        if let Ok(fresh) = Decoder::new() {
            self.decoder = fresh;
        }
        self.consecutive_errors = 0;
    }

    pub fn decode_rgba_scaled(&mut self, packet: &[u8], max_dim: u32) -> Option<DecodedFrame> {
        if packet.is_empty() || packet.len() > MAX_VIDEO_PACKET_BYTES {
            return None;
        }
        let (pkt_sps, pkt_pps, has_idr) = scan_annexb_param_sets(packet);
        let mut param_changed = false;
        if let Some(sps) = pkt_sps {
            if !self.last_sps.is_empty() && self.last_sps.as_slice() != sps {
                param_changed = true;
            }
            self.last_sps.clear();
            self.last_sps.extend_from_slice(sps);
        }
        if let Some(pps) = pkt_pps {
            if !self.last_pps.is_empty() && self.last_pps.as_slice() != pps {
                param_changed = true;
            }
            self.last_pps.clear();
            self.last_pps.extend_from_slice(pps);
        }
        if param_changed {
            self.reset();
        }

        match self.decoder.decode(packet) {
            Ok(Some(yuv)) => {
                self.consecutive_errors = 0;
                yuv_to_decoded_frame(&yuv, max_dim)
            }
            Ok(None) => None,
            Err(_) => {
                self.consecutive_errors = self.consecutive_errors.saturating_add(1);
                if has_idr || pkt_sps.is_some() || self.consecutive_errors >= 3 {
                    self.reset();
                    if let Ok(Some(yuv)) = self.decoder.decode(packet) {
                        self.consecutive_errors = 0;
                        return yuv_to_decoded_frame(&yuv, max_dim);
                    }
                }
                None
            }
        }
    }
}

/// Scan an Annex-B H.264 access unit for SPS (type 7), PPS (type 8), and IDR (type 5) NALs.
pub(crate) fn scan_annexb_param_sets(packet: &[u8]) -> (Option<&[u8]>, Option<&[u8]>, bool) {
    let mut sps: Option<&[u8]> = None;
    let mut pps: Option<&[u8]> = None;
    let mut has_idr = false;
    let mut starts: Vec<(usize, usize)> = Vec::new();
    let mut i = 0usize;
    while i + 3 <= packet.len() {
        if i + 4 <= packet.len()
            && packet[i] == 0
            && packet[i + 1] == 0
            && packet[i + 2] == 0
            && packet[i + 3] == 1
        {
            starts.push((i, i + 4));
            i += 4;
        } else if packet[i] == 0 && packet[i + 1] == 0 && packet[i + 2] == 1 {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    for idx in 0..starts.len() {
        let (_, payload_start) = starts[idx];
        let payload_end = if idx + 1 < starts.len() {
            starts[idx + 1].0
        } else {
            packet.len()
        };
        if payload_start >= payload_end {
            continue;
        }
        let nal = &packet[payload_start..payload_end];
        match nal[0] & 0x1f {
            7 => sps = Some(nal),
            8 => pps = Some(nal),
            5 => has_idr = true,
            _ => {}
        }
    }
    (sps, pps, has_idr)
}

fn yuv_to_decoded_frame(yuv: &DecodedYUV<'_>, max_dim: u32) -> Option<DecodedFrame> {
    let (w, h) = yuv.dimensions();
    if w == 0 || h == 0 || w > MAX_VIDEO_DIMENSION || h > MAX_VIDEO_DIMENSION {
        return None;
    }
    let rgba_len = w.checked_mul(h)?.checked_mul(4)?;
    let mut rgba = vec![0u8; rgba_len];
    yuv.write_rgba8(&mut rgba);

    let src_w = u32::try_from(w).ok()?;
    let src_h = u32::try_from(h).ok()?;
    if max_dim > 0 && src_w.max(src_h) > max_dim {
        let (dst_w, dst_h) = fit_dimensions(src_w, src_h, max_dim);
        if (dst_w, dst_h) != (src_w, src_h) {
            let img = RgbaImage::from_raw(src_w, src_h, rgba)?;
            let resized = image::imageops::resize(&img, dst_w, dst_h, FilterType::Triangle);
            return Some(DecodedFrame {
                width: dst_w,
                height: dst_h,
                rgba: resized.into_raw(),
            });
        }
    }

    Some(DecodedFrame {
        width: src_w,
        height: src_h,
        rgba,
    })
}

/// `zalo_domain::ports::media::MediaPipelinePort` implementation backed by `zalo-media`.
#[derive(Debug, Default, Clone, Copy)]
pub struct ZaloMediaPipelinePort;

impl MediaPipelinePort for ZaloMediaPipelinePort {
    fn has_hardware_video_decoder(&self) -> bool {
        LiveVideoDecoder::is_available()
    }
}

pub(crate) fn normalize_decoder_name(raw: &str) -> &'static str {
    let s = raw.trim().to_ascii_lowercase();
    if s.starts_with("hev1") || s.starts_with("hvc1") || s == "hevc" || s == "h265" {
        "hevc"
    } else if s.starts_with("vp09") || s == "vp9" {
        "vp9"
    } else if s.starts_with("vp08") || s == "vp8" {
        "vp8"
    } else {
        "h264"
    }
}

pub(crate) fn fit_dimensions(src_w: u32, src_h: u32, max_dim: u32) -> (u32, u32) {
    if max_dim == 0 || src_w == 0 || src_h == 0 {
        return (src_w, src_h);
    }
    let max_src = src_w.max(src_h) as f64;
    if max_src <= f64::from(max_dim) {
        return (src_w, src_h);
    }
    let scale = f64::from(max_dim) / max_src;
    let even = |v: f64| -> u32 {
        let n = (v.round() as u32).max(2);
        if !n.is_multiple_of(2) { n - 1 } else { n }
    };
    (
        even(f64::from(src_w) * scale),
        even(f64::from(src_h) * scale),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_decoder_name_maps_aliases() {
        assert_eq!(normalize_decoder_name("h264"), "h264");
        assert_eq!(normalize_decoder_name("HEVC"), "hevc");
        assert_eq!(normalize_decoder_name("hev1.1.6.L93.B0"), "hevc");
        assert_eq!(normalize_decoder_name("vp09.00.10.08"), "vp9");
        assert_eq!(normalize_decoder_name("vp8"), "vp8");
    }

    #[test]
    fn fit_dimensions_preserves_aspect_with_even_sizes() {
        assert_eq!(fit_dimensions(1920, 1080, 0), (1920, 1080));
        assert_eq!(fit_dimensions(640, 480, 960), (640, 480));
        let (w, h) = fit_dimensions(1920, 1080, 960);
        assert_eq!(w, 960);
        assert_eq!(h % 2, 0);
        assert_eq!(h, 540);
    }

    #[test]
    fn openh264_roundtrip_decodes_multi_nal_access_unit_and_resizes() {
        use openh264::encoder::Encoder;
        use openh264::formats::{RgbaSliceU8, YUVBuffer};

        let (w, h) = (128usize, 96usize);
        let mut src_rgba = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let idx = (y * w + x) * 4;
                src_rgba[idx] = ((x * 2) % 256) as u8;
                src_rgba[idx + 1] = ((y * 2) % 256) as u8;
                src_rgba[idx + 2] = 200;
                src_rgba[idx + 3] = 255;
            }
        }
        let yuv = YUVBuffer::from_rgba8_source(RgbaSliceU8::new(&src_rgba, (w, h)));
        let mut encoder = Encoder::new().expect("openh264 encoder");
        let bitstream = encoder.encode(&yuv).expect("encode synthetic frame");
        let annexb = bitstream.to_vec();
        assert!(!annexb.is_empty());

        let mut dec = LiveVideoDecoder::new(false).expect("h264 decoder");
        let full = dec
            .decode_rgba_scaled(&annexb, 0)
            .expect("decoded full frame");
        assert_eq!(full.width, 128);
        assert_eq!(full.height, 96);
        assert_eq!(full.rgba.len(), 128 * 96 * 4);

        let scaled = dec
            .decode_rgba_scaled(&annexb, 64)
            .expect("decoded scaled frame");
        assert_eq!(scaled.width, 64);
        assert_eq!(scaled.height, 48);
        assert_eq!(scaled.rgba.len(), 64 * 48 * 4);

        dec.reset();
        let after_reset = dec
            .decode_rgba_scaled(&annexb, 0)
            .expect("decoder remains usable after reset");
        assert_eq!((after_reset.width, after_reset.height), (128, 96));

        assert!(dec.decode_rgba_scaled(&[], 0).is_none());
        let oversized = vec![0u8; MAX_VIDEO_PACKET_BYTES + 1];
        assert!(dec.decode_rgba_scaled(&oversized, 0).is_none());
        assert!(LiveVideoDecoder::new(true).is_err());
        assert!(LiveVideoDecoder::new_by_name("vp9").is_err());
        assert!(LiveVideoDecoder::is_available());
    }
}
