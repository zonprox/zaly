//! Unified pure-Rust multi-codec video decoder (`H.264`, `H.265/HEVC`, `VP9`, `VP8`, `AV1`, `MJPEG`).
//!
//! Zero external C/FFI dependencies and zero `unsafe` code:
//! - H.264 / AVC: `rust_h264::threading::ThreadedDecoder` (Baseline, Main, High, High 10,
//!   High 4:2:2, B-frames, CABAC + CAVLC, interlaced, multi-threaded display-order output)
//! - H.265 / HEVC: `rust_h265::Decoder` (Main, Main 10, 4:2:0 / 4:4:4 up to 12-bit,
//!   multithreaded display-order output)
//! - VP9: `rusty_vp9::Vp9Decoder` (profiles 0..=3, 8/10/12-bit)
//! - VP8: `vp8_decoder::Decoder` (RFC 6386, SIMD loop filters)
//! - AV1: `fabric_av1::Decoder` (Main 8/10-bit & High 4:4:4, `av1C` & OBU temporal units)
//! - MJPEG: `image` crate JPEG decoder

use std::collections::VecDeque;

use image::imageops::FilterType;
use image::{ImageFormat, RgbaImage};
use rust_h264::decoder::ChromaFormat as H264Chroma;
use rust_h265::PixelData as H265PixelData;

use super::container::{VideoCodecKind, VideoRotation, parse_hvcc_config};
use crate::decode::fit_dimensions;
use crate::error::MediaError;

/// Maximum single video packet accepted by embedded decoders (16 MiB).
const MAX_VIDEO_PACKET_BYTES: usize = 16 * 1024 * 1024;
/// Maximum decoded dimension per axis accepted for safety (8K).
const MAX_VIDEO_DIMENSION: u32 = 8192;
/// Maximum PTS entries retained in display-order reordering queue.
const MAX_REORDER_PTS_QUEUE: usize = 64;

/// Single decoded RGBA8 video frame ready for GPUI rendering or PNG poster encoding.
#[derive(Clone, Debug)]
pub struct DecodedVideoFrame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub pts_secs: f64,
}

/// Configuration passed when instantiating [`EmbeddedVideoDecoder`].
#[derive(Clone, Debug, Default)]
pub struct VideoDecoderInit<'a> {
    pub codec: Option<VideoCodecKind>,
    pub extra_data: Option<&'a [u8]>,
    pub rotation: VideoRotation,
}

enum DecoderEngine {
    H264 {
        decoder: Box<rust_h264::threading::ThreadedDecoder>,
        nal_len_size: usize,
        is_avcc: bool,
        pts_queue: Vec<f64>,
    },
    Hevc {
        decoder: Box<rust_h265::Decoder>,
        nal_len_size: u8,
        is_hvcc: bool,
        pts_queue: Vec<f64>,
    },
    Vp9 {
        decoder: Box<rusty_vp9::Vp9Decoder>,
    },
    Vp8 {
        decoder: Box<vp8_decoder::Decoder>,
    },
    Av1 {
        decoder: Box<fabric_av1::Decoder>,
    },
    Mjpeg,
}

fn starts_with_annex_b(data: &[u8]) -> bool {
    data.starts_with(&[0, 0, 0, 1]) || data.starts_with(&[0, 0, 1])
}

/// Stateful pure-Rust video decoder supporting H.264, H.265/HEVC, VP9, VP8, AV1, and MJPEG.
pub struct EmbeddedVideoDecoder {
    engine: DecoderEngine,
    rotation: VideoRotation,
    pending: VecDeque<DecodedVideoFrame>,
    flushed: bool,
}

fn default_decode_threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get().clamp(1, 4))
        .unwrap_or(2)
}

impl EmbeddedVideoDecoder {
    /// Construct a multi-codec embedded decoder for the requested codec and extra config data.
    pub fn new(init: VideoDecoderInit<'_>) -> Result<Self, MediaError> {
        let codec = init
            .codec
            .ok_or_else(|| MediaError::DecoderUnavailable("unknown video codec".into()))?;
        let threads = default_decode_threads();
        let engine = match codec {
            VideoCodecKind::H264 => {
                let mut decoder = rust_h264::threading::ThreadedDecoder::new(threads);
                let mut nal_len_size = 4usize;
                let mut is_avcc = false;
                if let Some(extra) = init.extra_data.filter(|b| !b.is_empty()) {
                    if let Ok(cfg) = rust_h264::nal::parse_avcc_config(extra) {
                        nal_len_size = cfg.length_size.clamp(1, 4);
                        is_avcc = true;
                        for sps in &cfg.sps_nals {
                            let _ = decoder.decode_nal(sps);
                        }
                        for pps in &cfg.pps_nals {
                            let _ = decoder.decode_nal(pps);
                        }
                    } else {
                        for nal in rust_h264::nal::parse_annex_b(extra) {
                            let _ = decoder.decode_nal(&nal);
                        }
                    }
                }
                DecoderEngine::H264 {
                    decoder: Box::new(decoder),
                    nal_len_size,
                    is_avcc,
                    pts_queue: Vec::with_capacity(16),
                }
            }
            VideoCodecKind::Hevc => {
                let mut decoder = rust_h265::Decoder::new()
                    .with_display_order()
                    .with_threads(threads);
                let mut nal_len_size = 4u8;
                let mut is_hvcc = false;
                if let Some(extra) = init.extra_data.filter(|b| !b.is_empty()) {
                    if let Some(cfg) = parse_hvcc_config(extra) {
                        nal_len_size = cfg.nal_len_size;
                        is_hvcc = true;
                        for raw_nal in &cfg.param_nals {
                            if let Some(nal) = rust_h265::parse_nal(raw_nal) {
                                let _ = decoder.decode_nal(&nal);
                            }
                        }
                    } else {
                        for nal in rust_h265::parse_annex_b(extra) {
                            let _ = decoder.decode_nal(&nal);
                        }
                    }
                }
                DecoderEngine::Hevc {
                    decoder: Box::new(decoder),
                    nal_len_size,
                    is_hvcc,
                    pts_queue: Vec::with_capacity(16),
                }
            }
            VideoCodecKind::Vp9 => DecoderEngine::Vp9 {
                decoder: Box::new(rusty_vp9::Vp9Decoder::new()),
            },
            VideoCodecKind::Vp8 => DecoderEngine::Vp8 {
                decoder: Box::new(vp8_decoder::Decoder::new()),
            },
            VideoCodecKind::Av1 => {
                let dec = if let Some(extra) = init.extra_data.filter(|b| b.len() >= 4) {
                    fabric_av1::Decoder::from_av1c(extra)
                        .unwrap_or_else(|_| fabric_av1::Decoder::new())
                } else {
                    fabric_av1::Decoder::new()
                };
                DecoderEngine::Av1 {
                    decoder: Box::new(dec),
                }
            }
            VideoCodecKind::Mjpeg => DecoderEngine::Mjpeg,
        };

        Ok(Self {
            engine,
            rotation: init.rotation,
            pending: VecDeque::new(),
            flushed: false,
        })
    }

    /// Pop the next already-decoded frame from the internal output queue.
    pub fn pop_ready(&mut self) -> Option<DecodedVideoFrame> {
        self.pending.pop_front()
    }

    /// Push one demuxed container packet into the decoder and queue any display-ready frames.
    pub fn push_packet(
        &mut self,
        packet: &[u8],
        pts_secs: f64,
        max_dim: u32,
    ) -> Result<(), MediaError> {
        if packet.is_empty() || packet.len() > MAX_VIDEO_PACKET_BYTES {
            return Ok(());
        }
        let rotation = self.rotation;
        match &mut self.engine {
            DecoderEngine::H264 {
                decoder,
                nal_len_size,
                is_avcc,
                pts_queue,
            } => {
                let nals = if !*is_avcc || starts_with_annex_b(packet) {
                    rust_h264::nal::parse_annex_b(packet)
                } else {
                    let parsed = rust_h264::nal::parse_avcc(packet, *nal_len_size);
                    if parsed.is_empty() {
                        rust_h264::nal::parse_annex_b(packet)
                    } else {
                        parsed
                    }
                };
                if nals.is_empty() {
                    return Ok(());
                }
                let has_vcl = nals.iter().any(|n| {
                    matches!(
                        n.nal_unit_type,
                        rust_h264::nal::NalUnitType::Slice | rust_h264::nal::NalUnitType::SliceIdr
                    )
                });
                if has_vcl {
                    push_sorted_pts(pts_queue, pts_secs);
                }
                for nal in &nals {
                    if let Ok(frames) = decoder.decode_nal(nal) {
                        for f in frames {
                            let f_pts = pop_min_pts(pts_queue, pts_secs);
                            if let Some(df) = h264_frame_to_rgba(&f, f_pts, rotation, max_dim) {
                                self.pending.push_back(df);
                            }
                        }
                    }
                }
            }
            DecoderEngine::Hevc {
                decoder,
                nal_len_size,
                is_hvcc,
                pts_queue,
            } => {
                let nals = if !*is_hvcc || starts_with_annex_b(packet) {
                    rust_h265::parse_annex_b(packet)
                } else {
                    let parsed = rust_h265::parse_hvcc(packet, *nal_len_size);
                    if parsed.is_empty() {
                        rust_h265::parse_annex_b(packet)
                    } else {
                        parsed
                    }
                };
                if nals.is_empty() {
                    return Ok(());
                }
                let has_vcl = nals.iter().any(|n| n.nal_unit_type.is_vcl());
                if has_vcl {
                    push_sorted_pts(pts_queue, pts_secs);
                }
                for nal in &nals {
                    let _ = decoder.decode_nal(nal);
                    while let Some(f) = decoder.next_output() {
                        let f_pts = pop_min_pts(pts_queue, pts_secs);
                        if let Some(df) = h265_frame_to_rgba(&f, f_pts, rotation, max_dim) {
                            self.pending.push_back(df);
                        }
                    }
                    // Drain async worker error queue so errors do not accumulate unboundedly.
                    while decoder.next_error().is_some() {}
                }
            }
            DecoderEngine::Vp9 { decoder } => {
                let pts_us = (pts_secs * 1_000_000.0).round() as i64;
                if decoder.push(packet, Some(pts_us)).is_ok() {
                    while let Ok(frame) = decoder.next_frame() {
                        let f_pts = frame
                            .pts
                            .map(|us| us as f64 / 1_000_000.0)
                            .unwrap_or(pts_secs);
                        if let Some(df) = vp9_frame_to_rgba(&frame, f_pts, rotation, max_dim) {
                            self.pending.push_back(df);
                        }
                    }
                }
            }
            DecoderEngine::Vp8 { decoder } => {
                if let Ok(Some(pic)) = decoder.decode(packet)
                    && let Some(df) = vp8_pic_to_rgba(&pic, pts_secs, rotation, max_dim)
                {
                    self.pending.push_back(df);
                }
            }
            DecoderEngine::Av1 { decoder } => {
                if let Ok(pics) = decoder.decode(packet) {
                    for pic in pics {
                        if let Some(df) = av1_pic_to_rgba(&pic, pts_secs, rotation, max_dim) {
                            self.pending.push_back(df);
                        }
                    }
                }
            }
            DecoderEngine::Mjpeg => {
                if let Ok(img) = image::load_from_memory_with_format(packet, ImageFormat::Jpeg) {
                    let rgba_img = img.to_rgba8();
                    let (w, h) = (rgba_img.width(), rgba_img.height());
                    if let Some(df) =
                        finalize_rgba_frame(w, h, rgba_img.into_raw(), pts_secs, rotation, max_dim)
                    {
                        self.pending.push_back(df);
                    }
                }
            }
        }
        Ok(())
    }

    /// Flush any buffered display-order frames at end-of-stream.
    pub fn flush(&mut self, max_dim: u32) {
        if self.flushed {
            return;
        }
        self.flushed = true;
        let rotation = self.rotation;
        match &mut self.engine {
            DecoderEngine::H264 {
                decoder, pts_queue, ..
            } => {
                for f in decoder.flush() {
                    let f_pts = pop_min_pts(pts_queue, 0.0);
                    if let Some(df) = h264_frame_to_rgba(&f, f_pts, rotation, max_dim) {
                        self.pending.push_back(df);
                    }
                }
            }
            DecoderEngine::Hevc {
                decoder, pts_queue, ..
            } => {
                while let Some(f) = decoder.flush() {
                    let f_pts = pop_min_pts(pts_queue, 0.0);
                    if let Some(df) = h265_frame_to_rgba(&f, f_pts, rotation, max_dim) {
                        self.pending.push_back(df);
                    }
                }
            }
            DecoderEngine::Vp9 { decoder } => {
                decoder.flush();
            }
            DecoderEngine::Vp8 { .. } | DecoderEngine::Av1 { .. } | DecoderEngine::Mjpeg => {}
        }
    }
}

fn push_sorted_pts(queue: &mut Vec<f64>, pts: f64) {
    if !pts.is_finite() {
        return;
    }
    if queue.len() >= MAX_REORDER_PTS_QUEUE {
        queue.remove(0);
    }
    let idx = queue.partition_point(|&x| x < pts);
    queue.insert(idx, pts);
}

fn pop_min_pts(queue: &mut Vec<f64>, fallback: f64) -> f64 {
    if queue.is_empty() {
        fallback
    } else {
        queue.remove(0)
    }
}

fn h264_frame_to_rgba(
    frame: &rust_h264::decoder::Frame,
    pts_secs: f64,
    rotation: VideoRotation,
    max_dim: u32,
) -> Option<DecodedVideoFrame> {
    let w = frame.width;
    let h = frame.height;
    if w == 0 || h == 0 || w > MAX_VIDEO_DIMENSION || h > MAX_VIDEO_DIMENSION {
        return None;
    }
    let ss_x = 1usize;
    let ss_y = match frame.chroma_format {
        H264Chroma::Yuv420 => 1usize,
        H264Chroma::Yuv422 => 0usize,
    };
    let cw = frame.chroma_width() as usize;
    let layout = YuvLayout {
        width: w as usize,
        height: h as usize,
        y_stride: w as usize,
        uv_stride: cw,
        ss_x,
        ss_y,
        bit_depth: frame.bit_depth,
    };
    let rgba = if frame.bit_depth <= 8 {
        yuv8_to_rgba(&frame.y, &frame.u, &frame.v, layout)?
    } else {
        yuv_le16_to_rgba(
            &frame.y,
            &frame.u,
            &frame.v,
            YuvLayout {
                y_stride: w as usize * 2,
                uv_stride: cw * 2,
                ..layout
            },
        )?
    };
    finalize_rgba_frame(w, h, rgba, pts_secs, rotation, max_dim)
}

fn h265_frame_to_rgba(
    frame: &rust_h265::Frame,
    pts_secs: f64,
    rotation: VideoRotation,
    max_dim: u32,
) -> Option<DecodedVideoFrame> {
    let w = frame.width;
    let h = frame.height;
    if w == 0 || h == 0 || w > MAX_VIDEO_DIMENSION || h > MAX_VIDEO_DIMENSION {
        return None;
    }
    let (ss_x, ss_y) = match frame.chroma_format_idc {
        3 => (0usize, 0usize), // 4:4:4
        2 => (1usize, 0usize), // 4:2:2
        _ => (1usize, 1usize), // 4:2:0
    };
    let cw = (w as usize).div_ceil(1 << ss_x);
    let layout = YuvLayout {
        width: w as usize,
        height: h as usize,
        y_stride: w as usize,
        uv_stride: cw,
        ss_x,
        ss_y,
        bit_depth: frame.bit_depth,
    };
    let rgba = match (&frame.y, &frame.u, &frame.v) {
        (H265PixelData::U8(y), H265PixelData::U8(u), H265PixelData::U8(v)) => {
            yuv8_to_rgba(y, u, v, layout)?
        }
        (H265PixelData::U16(y), H265PixelData::U16(u), H265PixelData::U16(v)) => {
            yuv16_to_rgba(y, u, v, layout)?
        }
        _ => return None,
    };
    finalize_rgba_frame(w, h, rgba, pts_secs, rotation, max_dim)
}

fn vp9_frame_to_rgba(
    frame: &rusty_vp9::DecodedFrame,
    pts_secs: f64,
    rotation: VideoRotation,
    max_dim: u32,
) -> Option<DecodedVideoFrame> {
    let w = frame.width;
    let h = frame.height;
    if w == 0
        || h == 0
        || w > MAX_VIDEO_DIMENSION
        || h > MAX_VIDEO_DIMENSION
        || frame.planes.len() < 3
        || frame.strides.len() < 3
    {
        return None;
    }
    let layout = YuvLayout {
        width: w as usize,
        height: h as usize,
        y_stride: frame.strides[0],
        uv_stride: frame.strides[1],
        ss_x: (frame.subsampling_x as usize).min(1),
        ss_y: (frame.subsampling_y as usize).min(1),
        bit_depth: frame.bit_depth as u8,
    };
    let rgba = if frame.bit_depth <= 8 {
        yuv8_to_rgba(&frame.planes[0], &frame.planes[1], &frame.planes[2], layout)?
    } else {
        yuv_le16_to_rgba(&frame.planes[0], &frame.planes[1], &frame.planes[2], layout)?
    };
    finalize_rgba_frame(w, h, rgba, pts_secs, rotation, max_dim)
}

fn vp8_pic_to_rgba(
    pic: &vp8_decoder::Picture<'_>,
    pts_secs: f64,
    rotation: VideoRotation,
    max_dim: u32,
) -> Option<DecodedVideoFrame> {
    let w = pic.width;
    let h = pic.height;
    if w == 0 || h == 0 || w > MAX_VIDEO_DIMENSION || h > MAX_VIDEO_DIMENSION {
        return None;
    }
    let layout = YuvLayout {
        width: w as usize,
        height: h as usize,
        y_stride: pic.y_stride,
        uv_stride: pic.uv_stride,
        ss_x: 1,
        ss_y: 1,
        bit_depth: 8,
    };
    let rgba = yuv8_to_rgba(pic.y, pic.u, pic.v, layout)?;
    finalize_rgba_frame(w, h, rgba, pts_secs, rotation, max_dim)
}

fn av1_pic_to_rgba(
    pic: &fabric_av1::Picture,
    pts_secs: f64,
    rotation: VideoRotation,
    max_dim: u32,
) -> Option<DecodedVideoFrame> {
    let w = u32::try_from(pic.width).ok()?;
    let h = u32::try_from(pic.height).ok()?;
    if w == 0 || h == 0 || w > MAX_VIDEO_DIMENSION || h > MAX_VIDEO_DIMENSION {
        return None;
    }
    let rgba = pic.to_rgba();
    finalize_rgba_frame(w, h, rgba, pts_secs, rotation, max_dim)
}

/// Apply optional clockwise `tkhd` rotation and aspect-preserving downscaling to RGBA8 frame.
fn finalize_rgba_frame(
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    pts_secs: f64,
    rotation: VideoRotation,
    max_dim: u32,
) -> Option<DecodedVideoFrame> {
    let expected = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    if rgba.len() != expected {
        return None;
    }
    let needs_rotate = rotation != VideoRotation::Deg0;
    let needs_resize = max_dim > 0 && width.max(height) > max_dim;
    if !needs_rotate && !needs_resize {
        return Some(DecodedVideoFrame {
            width,
            height,
            rgba,
            pts_secs,
        });
    }
    let mut img = RgbaImage::from_raw(width, height, rgba)?;
    if needs_resize {
        let (dst_w, dst_h) = fit_dimensions(width, height, max_dim);
        if (dst_w, dst_h) != (width, height) {
            img = image::imageops::resize(&img, dst_w, dst_h, FilterType::Triangle);
        }
    }
    img = match rotation {
        VideoRotation::Deg0 => img,
        VideoRotation::Deg90 => image::imageops::rotate90(&img),
        VideoRotation::Deg180 => image::imageops::rotate180(&img),
        VideoRotation::Deg270 => image::imageops::rotate270(&img),
    };
    let (out_w, out_h) = (img.width(), img.height());
    Some(DecodedVideoFrame {
        width: out_w,
        height: out_h,
        rgba: img.into_raw(),
        pts_secs,
    })
}

#[derive(Clone, Copy)]
struct YuvLayout {
    width: usize,
    height: usize,
    y_stride: usize,
    uv_stride: usize,
    ss_x: usize,
    ss_y: usize,
    bit_depth: u8,
}

/// Fixed-point limited-range YUV8 -> RGBA8 conversion (BT.709 for HD, BT.601 for SD).
fn yuv8_to_rgba(
    y_plane: &[u8],
    u_plane: &[u8],
    v_plane: &[u8],
    layout: YuvLayout,
) -> Option<Vec<u8>> {
    let YuvLayout {
        width,
        height,
        y_stride,
        uv_stride,
        ss_x,
        ss_y,
        ..
    } = layout;
    if width == 0 || height == 0 || y_stride < width {
        return None;
    }
    let cw = width.div_ceil(1 << ss_x);
    let ch = height.div_ceil(1 << ss_y);
    if y_plane.len() < (height - 1) * y_stride + width {
        return None;
    }
    let has_chroma = !u_plane.is_empty()
        && !v_plane.is_empty()
        && uv_stride >= cw
        && u_plane.len() >= (ch - 1) * uv_stride + cw
        && v_plane.len() >= (ch - 1) * uv_stride + cw;

    // 10-bit fixed-point coefficients (scale = 1024).
    let hd = width >= 1280 || height >= 720;
    let (c_y, c_rv, c_gu, c_gv, c_bu) = if hd {
        (1192i32, 1836i32, -218i32, -546i32, 2163i32) // BT.709
    } else {
        (1192i32, 1634i32, -401i32, -833i32, 2066i32) // BT.601
    };

    let out_len = width.checked_mul(height)?.checked_mul(4)?;
    let mut out = vec![0u8; out_len];
    for row in 0..height {
        let y_row = &y_plane[row * y_stride..row * y_stride + width];
        let c_off = (row >> ss_y) * uv_stride;
        let dst_row = &mut out[row * width * 4..(row + 1) * width * 4];
        for (col, &y_sample) in y_row.iter().enumerate() {
            let yv = (i32::from(y_sample) - 16).max(0);
            let (uv, vv) = if has_chroma {
                let ci = c_off + (col >> ss_x);
                (i32::from(u_plane[ci]) - 128, i32::from(v_plane[ci]) - 128)
            } else {
                (0, 0)
            };
            let base = c_y * yv + 512;
            let r = ((base + c_rv * vv) >> 10).clamp(0, 255) as u8;
            let g = ((base + c_gu * uv + c_gv * vv) >> 10).clamp(0, 255) as u8;
            let b = ((base + c_bu * uv) >> 10).clamp(0, 255) as u8;
            let d = col * 4;
            dst_row[d] = r;
            dst_row[d + 1] = g;
            dst_row[d + 2] = b;
            dst_row[d + 3] = 255;
        }
    }
    Some(out)
}

/// Fixed-point 10/12-bit `u16` YUV -> RGBA8 conversion.
fn yuv16_to_rgba(
    y_plane: &[u16],
    u_plane: &[u16],
    v_plane: &[u16],
    layout: YuvLayout,
) -> Option<Vec<u8>> {
    let shift = layout.bit_depth.saturating_sub(8);
    let y8: Vec<u8> = y_plane
        .iter()
        .map(|&s| (s >> shift).min(255) as u8)
        .collect();
    let u8p: Vec<u8> = u_plane
        .iter()
        .map(|&s| (s >> shift).min(255) as u8)
        .collect();
    let v8p: Vec<u8> = v_plane
        .iter()
        .map(|&s| (s >> shift).min(255) as u8)
        .collect();
    yuv8_to_rgba(&y8, &u8p, &v8p, layout)
}

/// Fixed-point 10/12-bit little-endian byte-packed YUV -> RGBA8 conversion.
fn yuv_le16_to_rgba(
    y_bytes: &[u8],
    u_bytes: &[u8],
    v_bytes: &[u8],
    layout: YuvLayout,
) -> Option<Vec<u8>> {
    let shift = layout.bit_depth.saturating_sub(8);
    let pack = |raw: &[u8]| -> Vec<u8> {
        raw.as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                let s = u16::from_le_bytes(*pair);
                (s >> shift).min(255) as u8
            })
            .collect()
    };
    let y8 = pack(y_bytes);
    let u8p = pack(u_bytes);
    let v8p = pack(v_bytes);
    yuv8_to_rgba(
        &y8,
        &u8p,
        &v8p,
        YuvLayout {
            y_stride: layout.y_stride / 2,
            uv_stride: layout.uv_stride / 2,
            ..layout
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn yuv8_neutral_grey_and_rotation_preserve_dimensions() {
        let y = vec![128u8; 4 * 2];
        let u = vec![128u8; 2];
        let v = vec![128u8; 2];
        let rgba = yuv8_to_rgba(
            &y,
            &u,
            &v,
            YuvLayout {
                width: 4,
                height: 2,
                y_stride: 4,
                uv_stride: 2,
                ss_x: 1,
                ss_y: 1,
                bit_depth: 8,
            },
        )
        .expect("yuv8");
        assert_eq!(rgba.len(), 4 * 2 * 4);
        assert_eq!(rgba[3], 255);
        assert!((i32::from(rgba[0]) - i32::from(rgba[1])).abs() <= 2);

        let rot = finalize_rgba_frame(4, 2, rgba, 1.5, VideoRotation::Deg90, 0).expect("rotate90");
        assert_eq!((rot.width, rot.height), (2, 4));
        assert!((rot.pts_secs - 1.5).abs() < 1e-6);
    }

    #[test]
    fn embedded_h264_decoder_decodes_openh264_encoded_stream() {
        use openh264::encoder::Encoder;
        use openh264::formats::{RgbaSliceU8, YUVBuffer};

        let (w, h) = (64usize, 48usize);
        let mut src = vec![0u8; w * h * 4];
        for px in src.as_chunks_mut::<4>().0 {
            *px = [80, 160, 220, 255];
        }
        let yuv = YUVBuffer::from_rgba8_source(RgbaSliceU8::new(&src, (w, h)));
        let mut enc = Encoder::new().expect("encoder");
        let bs = enc.encode(&yuv).expect("encode");
        let annexb = bs.to_vec();

        let mut dec = EmbeddedVideoDecoder::new(VideoDecoderInit {
            codec: Some(VideoCodecKind::H264),
            extra_data: None,
            rotation: VideoRotation::Deg0,
        })
        .expect("init h264");
        dec.push_packet(&annexb, 0.033, 0).expect("push");
        dec.flush(0);
        let frame = dec.pop_ready().expect("decoded frame from rust_h264");
        assert_eq!((frame.width, frame.height), (64, 48));
        assert_eq!(frame.rgba.len(), 64 * 48 * 4);

        // Also test real MP4/MKV AVCC framing (avcC config + 4-byte length-prefixed IDR sample).
        let raw_nals: Vec<&[u8]> = openh264::nal_units(&annexb)
            .map(|u| {
                u.strip_prefix(&[0, 0, 0, 1])
                    .or_else(|| u.strip_prefix(&[0, 0, 1]))
                    .unwrap_or(u)
            })
            .filter(|u| !u.is_empty())
            .collect();
        let sps = raw_nals
            .iter()
            .copied()
            .find(|n| (n[0] & 0x1F) == 7)
            .expect("sps");
        let pps = raw_nals
            .iter()
            .copied()
            .find(|n| (n[0] & 0x1F) == 8)
            .expect("pps");
        let idr = raw_nals
            .iter()
            .copied()
            .find(|n| (n[0] & 0x1F) == 5)
            .expect("idr");
        let mut avcc = vec![
            1,
            sps.get(1).copied().unwrap_or(66),
            sps.get(2).copied().unwrap_or(0),
            sps.get(3).copied().unwrap_or(30),
            0xFF, // 4-byte length prefix
            0xE1, // 1 SPS
        ];
        avcc.extend_from_slice(&(sps.len() as u16).to_be_bytes());
        avcc.extend_from_slice(sps);
        avcc.push(1); // 1 PPS
        avcc.extend_from_slice(&(pps.len() as u16).to_be_bytes());
        avcc.extend_from_slice(pps);

        let mut avcc_sample = Vec::with_capacity(4 + idr.len());
        avcc_sample.extend_from_slice(&(idr.len() as u32).to_be_bytes());
        avcc_sample.extend_from_slice(idr);

        let mut dec_avcc = EmbeddedVideoDecoder::new(VideoDecoderInit {
            codec: Some(VideoCodecKind::H264),
            extra_data: Some(&avcc),
            rotation: VideoRotation::Deg90,
        })
        .expect("init avcc h264");
        dec_avcc
            .push_packet(&avcc_sample, 0.066, 0)
            .expect("push avcc");
        dec_avcc.flush(0);
        let rot_frame = dec_avcc.pop_ready().expect("decoded avcc rotated frame");
        assert_eq!((rot_frame.width, rot_frame.height), (48, 64));
        assert!((rot_frame.pts_secs - 0.066).abs() < 1e-6);
    }
}
