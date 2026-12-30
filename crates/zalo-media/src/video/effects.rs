//! Real-time RGB24 camera effects: horizontal mirror, 6 color filters, and local virtual
//! background compositing (`SelfieSegmenter` + blurred/preset/custom backgrounds).
//!
//! 100% safe Rust. Preset background bytes are injected via a [`PresetBgLoader`] callback
//! so `zalo-media` remains cleanly decoupled from `zaly-assets`.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use zalo_domain::model::call::{VideoEffectsConfig, VideoFilter, VirtualBgMode, VirtualBgPreset};

use super::segmentation::{
    SelfieSegmenter, composite_with_background, decode_cover_background_rgb, fast_box_blur_rgb,
};

pub type PresetBgLoader = Arc<dyn Fn(VirtualBgPreset) -> Option<&'static [u8]> + Send + Sync>;
pub type VbgFallbackCallback = Arc<dyn Fn(&str) + Send + Sync>;

const MAX_CUSTOM_BG_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Outcome of applying virtual background effects to a camera frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VirtualBgApplyStatus {
    /// Virtual background compositing ran cleanly.
    Applied,
    /// Virtual background was disabled (`VirtualBgMode::None`), buffer was invalid,
    /// or a fallback for the current failure episode was already reported.
    Bypassed,
    /// Virtual background could not run (missing/corrupt model or background image)
    /// and fell back to the original camera background; reported once per episode.
    Fallback(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum FallbackKind {
    ModelMissing,
    ModelLoadFailed,
    SegmentationFailed,
    BackgroundUnavailable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FallbackEpisodeKey {
    mode: VirtualBgMode,
    custom_path: Option<String>,
    seg_model_path: Option<PathBuf>,
    kind: FallbackKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BgCacheKey {
    mode: VirtualBgMode,
    custom_path: Option<String>,
    file_stamp: Option<(u64, Option<SystemTime>)>,
    width: u32,
    height: u32,
}

/// Stateful per-stream video effects processor caching the ONNX [`SelfieSegmenter`],
/// temporal mask state, and pre-scaled static background RGB24 buffer.
pub struct VideoEffectsProcessor {
    seg_model_path: Option<PathBuf>,
    preset_loader: Option<PresetBgLoader>,
    on_fallback: Option<VbgFallbackCallback>,
    segmenter: Option<SelfieSegmenter>,
    seg_load_attempted_path: Option<PathBuf>,
    seg_load_error: Option<String>,
    cached_bg_key: Option<BgCacheKey>,
    cached_bg_rgb: Option<Vec<u8>>,
    fallback_notified_key: Option<FallbackEpisodeKey>,
}

impl Default for VideoEffectsProcessor {
    fn default() -> Self {
        Self::new(None, None)
    }
}

impl VideoEffectsProcessor {
    pub fn new(seg_model_path: Option<PathBuf>, preset_loader: Option<PresetBgLoader>) -> Self {
        Self {
            seg_model_path,
            preset_loader,
            on_fallback: None,
            segmenter: None,
            seg_load_attempted_path: None,
            seg_load_error: None,
            cached_bg_key: None,
            cached_bg_rgb: None,
            fallback_notified_key: None,
        }
    }

    pub fn set_on_fallback(&mut self, cb: Option<VbgFallbackCallback>) {
        self.on_fallback = cb;
    }

    pub fn set_seg_model_path(&mut self, path: Option<PathBuf>) {
        if self.seg_model_path != path {
            self.seg_model_path = path;
            self.segmenter = None;
            self.seg_load_attempted_path = None;
            self.seg_load_error = None;
            self.fallback_notified_key = None;
        }
    }

    fn ensure_segmenter_result(&mut self) -> Result<&mut SelfieSegmenter, (FallbackKind, String)> {
        if let Some(ref mut seg) = self.segmenter {
            return Ok(seg);
        }
        let Some(path) = self.seg_model_path.as_ref() else {
            return Err((
                FallbackKind::ModelMissing,
                "selfie segmentation model path is not configured".to_string(),
            ));
        };
        if !path.is_file() {
            return Err((
                FallbackKind::ModelMissing,
                "selfie segmentation model file is missing".to_string(),
            ));
        }
        if self.seg_load_attempted_path.as_ref() == Some(path) {
            return Err((
                FallbackKind::ModelLoadFailed,
                self.seg_load_error
                    .clone()
                    .unwrap_or_else(|| "failed to load selfie segmentation model".to_string()),
            ));
        }
        self.seg_load_attempted_path = Some(path.clone());
        match SelfieSegmenter::load(path) {
            Ok(seg) => {
                self.seg_load_error = None;
                self.segmenter = Some(seg);
                self.segmenter.as_mut().ok_or_else(|| {
                    (
                        FallbackKind::ModelLoadFailed,
                        "selfie segmentation model unavailable".to_string(),
                    )
                })
            }
            Err(e) => {
                let msg = format!("failed to load selfie segmentation model: {e}");
                tracing::warn!(error = %e, path = %path.display(), "failed to load selfie segmentation ONNX model");
                self.seg_load_error = Some(msg.clone());
                Err((FallbackKind::ModelLoadFailed, msg))
            }
        }
    }

    fn report_fallback(
        &mut self,
        cfg: &VideoEffectsConfig,
        kind: FallbackKind,
        reason: String,
    ) -> VirtualBgApplyStatus {
        let key = FallbackEpisodeKey {
            mode: cfg.virtual_bg,
            custom_path: cfg.custom_bg_path.clone(),
            seg_model_path: self.seg_model_path.clone(),
            kind,
        };
        if self.fallback_notified_key.as_ref() == Some(&key) {
            return VirtualBgApplyStatus::Bypassed;
        }
        self.fallback_notified_key = Some(key);
        if let Some(cb) = self.on_fallback.as_ref() {
            cb(&reason);
        }
        VirtualBgApplyStatus::Fallback(reason)
    }

    fn cached_static_background(
        &mut self,
        mode: VirtualBgMode,
        custom_path: Option<&str>,
        width: u32,
        height: u32,
    ) -> Option<&[u8]> {
        let trimmed_custom = custom_path
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_string);
        let file_stamp = if mode == VirtualBgMode::Custom {
            let Some(ref p) = trimmed_custom else {
                self.cached_bg_key = None;
                self.cached_bg_rgb = None;
                return None;
            };
            let Some(stamp) = safe_custom_bg_stamp(std::path::Path::new(p)) else {
                self.cached_bg_key = None;
                self.cached_bg_rgb = None;
                return None;
            };
            Some(stamp)
        } else {
            None
        };

        let key = BgCacheKey {
            mode,
            custom_path: trimmed_custom.clone(),
            file_stamp,
            width,
            height,
        };
        if self.cached_bg_key.as_ref() != Some(&key) {
            self.cached_bg_rgb = match mode {
                VirtualBgMode::Preset(preset) => self
                    .preset_loader
                    .as_ref()
                    .and_then(|loader| loader(preset))
                    .and_then(|bytes| decode_cover_background_rgb(bytes, width, height).ok()),
                VirtualBgMode::Custom => trimmed_custom
                    .as_deref()
                    .and_then(|p| load_safe_custom_bg_bytes(std::path::Path::new(p)))
                    .and_then(|bytes| decode_cover_background_rgb(&bytes, width, height).ok()),
                _ => None,
            };
            self.cached_bg_key = Some(key);
        }
        self.cached_bg_rgb.as_deref()
    }

    /// Apply virtual background, horizontal mirror, and color filter in-place on `rgb` (`width x height`).
    pub fn apply(
        &mut self,
        rgb: &mut [u8],
        width: u32,
        height: u32,
        cfg: &VideoEffectsConfig,
    ) -> VirtualBgApplyStatus {
        let expected = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(3);
        if width == 0 || height == 0 || rgb.len() < expected {
            return VirtualBgApplyStatus::Bypassed;
        }
        let frame = &mut rgb[..expected];

        let vbg_status = if cfg.virtual_bg != VirtualBgMode::None {
            self.apply_virtual_bg(frame, width, height, cfg)
        } else {
            self.fallback_notified_key = None;
            if let Some(seg) = self.segmenter.as_mut() {
                seg.reset_temporal_state();
            }
            VirtualBgApplyStatus::Bypassed
        };

        if cfg.mirror {
            mirror_rgb_horizontal(frame, width, height);
        }

        apply_color_filter(frame, width, height, cfg.filter);
        vbg_status
    }

    pub fn apply_virtual_bg(
        &mut self,
        rgb: &mut [u8],
        width: u32,
        height: u32,
        cfg: &VideoEffectsConfig,
    ) -> VirtualBgApplyStatus {
        if cfg.virtual_bg == VirtualBgMode::None {
            self.fallback_notified_key = None;
            return VirtualBgApplyStatus::Bypassed;
        }
        let expected = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(3);
        if width == 0 || height == 0 || rgb.len() < expected {
            return VirtualBgApplyStatus::Bypassed;
        }

        // Preload static background before borrowing `self.segmenter` mutably.
        let has_static_bg = matches!(
            cfg.virtual_bg,
            VirtualBgMode::Preset(_) | VirtualBgMode::Custom
        );
        if has_static_bg
            && self
                .cached_static_background(
                    cfg.virtual_bg,
                    cfg.custom_bg_path.as_deref(),
                    width,
                    height,
                )
                .is_none()
        {
            let reason = match cfg.virtual_bg {
                VirtualBgMode::Custom => "failed to load custom virtual background image",
                VirtualBgMode::Preset(_) => "failed to load preset virtual background image",
                _ => "virtual background image unavailable",
            };
            return self.report_fallback(
                cfg,
                FallbackKind::BackgroundUnavailable,
                reason.to_string(),
            );
        }

        let mask: Vec<f32> = match self.ensure_segmenter_result() {
            Ok(seg) => match seg.segment_mask(rgb, width, height) {
                Ok(m) => m.to_vec(),
                Err(e) => {
                    return self.report_fallback(
                        cfg,
                        FallbackKind::SegmentationFailed,
                        format!("selfie segmentation failed: {e}"),
                    );
                }
            },
            Err((kind, reason)) => {
                return self.report_fallback(cfg, kind, reason);
            }
        };

        match cfg.virtual_bg {
            VirtualBgMode::None => VirtualBgApplyStatus::Bypassed,
            VirtualBgMode::BlurLight => {
                let bg = fast_box_blur_rgb(rgb, width, height, 6, 2);
                composite_with_background(rgb, &bg, &mask, width, height);
                self.fallback_notified_key = None;
                VirtualBgApplyStatus::Applied
            }
            VirtualBgMode::BlurStrong => {
                let bg = fast_box_blur_rgb(rgb, width, height, 14, 2);
                composite_with_background(rgb, &bg, &mask, width, height);
                self.fallback_notified_key = None;
                VirtualBgApplyStatus::Applied
            }
            VirtualBgMode::Preset(_) | VirtualBgMode::Custom => {
                if let Some(bg) = self.cached_bg_rgb.as_deref() {
                    composite_with_background(rgb, bg, &mask, width, height);
                    self.fallback_notified_key = None;
                    VirtualBgApplyStatus::Applied
                } else {
                    self.report_fallback(
                        cfg,
                        FallbackKind::BackgroundUnavailable,
                        "virtual background image unavailable".to_string(),
                    )
                }
            }
        }
    }
}

/// Apply [`VideoEffectsConfig`] to an RGB24 frame using `proc`.
pub fn apply_video_effects(
    rgb: &mut [u8],
    width: u32,
    height: u32,
    cfg: &VideoEffectsConfig,
    proc: &mut VideoEffectsProcessor,
) -> VirtualBgApplyStatus {
    proc.apply(rgb, width, height, cfg)
}

fn safe_custom_bg_stamp(path: &std::path::Path) -> Option<(u64, Option<SystemTime>)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_CUSTOM_BG_FILE_BYTES {
        return None;
    }
    Some((meta.len(), meta.modified().ok()))
}

fn load_safe_custom_bg_bytes(path: &std::path::Path) -> Option<Vec<u8>> {
    safe_custom_bg_stamp(path)?;
    std::fs::read(path).ok()
}

/// Flip an RGB24 buffer horizontally in-place (`x -> width - 1 - x`).
pub fn mirror_rgb_horizontal(rgb: &mut [u8], width: u32, height: u32) {
    let w = width as usize;
    let h = height as usize;
    let row_bytes = w.saturating_mul(3);
    if w <= 1 || h == 0 || rgb.len() < row_bytes.saturating_mul(h) {
        return;
    }
    for row in rgb[..row_bytes * h].chunks_exact_mut(row_bytes) {
        let mut left = 0usize;
        let mut right = w - 1;
        while left < right {
            let l = left * 3;
            let r = right * 3;
            row.swap(l, r);
            row.swap(l + 1, r + 1);
            row.swap(l + 2, r + 2);
            left += 1;
            right -= 1;
        }
    }
}

/// Apply one of the 6 [`VideoFilter`] color presets in-place on an RGB24 buffer.
pub fn apply_color_filter(rgb: &mut [u8], width: u32, height: u32, filter: VideoFilter) {
    let expected = (width as usize)
        .saturating_mul(height as usize)
        .saturating_mul(3);
    if width == 0 || height == 0 || rgb.len() < expected || filter == VideoFilter::Natural {
        return;
    }
    let slice = &mut rgb[..expected];
    match filter {
        VideoFilter::Natural => {}
        VideoFilter::SoftBright => {
            for px in slice.as_chunks_mut::<3>().0 {
                for c in px.iter_mut() {
                    // Gentle gamma lift (~0.88) + soft highlight headroom.
                    let n = *c as f32 / 255.0;
                    let lifted = (n.powf(0.86) * 0.96 + 0.04).clamp(0.0, 1.0);
                    *c = (lifted * 255.0).round() as u8;
                }
            }
        }
        VideoFilter::Warm => {
            for px in slice.as_chunks_mut::<3>().0 {
                let r = (px[0] as f32 * 1.08 + 5.0).clamp(0.0, 255.0) as u8;
                let g = (px[1] as f32 * 1.02 + 2.0).clamp(0.0, 255.0) as u8;
                let b = (px[2] as f32 * 0.89).clamp(0.0, 255.0) as u8;
                px[0] = r;
                px[1] = g;
                px[2] = b;
            }
        }
        VideoFilter::Crisp => {
            for px in slice.as_chunks_mut::<3>().0 {
                let r = px[0] as f32 / 255.0;
                let g = px[1] as f32 / 255.0;
                let b = px[2] as f32 / 255.0;
                let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                // S-curve contrast around 0.5 + 15% saturation boost.
                let contrast = |v: f32| -> f32 { ((v - 0.5) * 1.18 + 0.5).clamp(0.0, 1.0) };
                let sat = 1.16;
                let cr = contrast(luma + (r - luma) * sat);
                let cg = contrast(luma + (g - luma) * sat);
                let cb = contrast(luma + (b - luma) * sat);
                px[0] = (cr * 255.0).round() as u8;
                px[1] = (cg * 255.0).round() as u8;
                px[2] = (cb * 255.0).round() as u8;
            }
        }
        VideoFilter::LightSmooth => {
            // Edge-preserving 3x3 smoothing + gentle +4% brightness lift.
            let w = width as usize;
            let h = height as usize;
            let src = slice.to_vec();
            for y in 1..h.saturating_sub(1) {
                for x in 1..w.saturating_sub(1) {
                    let c_idx = (y * w + x) * 3;
                    let c = [
                        src[c_idx] as i32,
                        src[c_idx + 1] as i32,
                        src[c_idx + 2] as i32,
                    ];
                    let mut sum = [c[0] * 2, c[1] * 2, c[2] * 2];
                    let mut wt = 2i32;
                    for (nx, ny) in [(x - 1, y), (x + 1, y), (x, y - 1), (x, y + 1)] {
                        let n_idx = (ny * w + nx) * 3;
                        let diff = (src[n_idx] as i32 - c[0]).abs()
                            + (src[n_idx + 1] as i32 - c[1]).abs()
                            + (src[n_idx + 2] as i32 - c[2]).abs();
                        if diff < 54 {
                            sum[0] += src[n_idx] as i32;
                            sum[1] += src[n_idx + 1] as i32;
                            sum[2] += src[n_idx + 2] as i32;
                            wt += 1;
                        }
                    }
                    for ch in 0..3 {
                        let v = (sum[ch] as f32 / wt as f32) * 1.04 + 2.0;
                        slice[c_idx + ch] = v.clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
        VideoFilter::Bw => {
            for px in slice.as_chunks_mut::<3>().0 {
                let y = 0.2126 * px[0] as f32 + 0.7152 * px[1] as f32 + 0.0722 * px[2] as f32;
                let curved = (((y / 255.0) - 0.5) * 1.12 + 0.5).clamp(0.0, 1.0);
                let v = (curved * 255.0).round() as u8;
                px[0] = v;
                px[1] = v;
                px[2] = v;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_rgb_horizontal_flips_columns_symmetrically() {
        let mut rgb = vec![
            10, 0, 0, 20, 0, 0, 30, 0, 0, // row 0: [10, 20, 30]
            40, 1, 1, 50, 1, 1, 60, 1, 1, // row 1: [40, 50, 60]
        ];
        mirror_rgb_horizontal(&mut rgb, 3, 2);
        assert_eq!(
            rgb,
            vec![
                30, 0, 0, 20, 0, 0, 10, 0, 0, // row 0 flipped
                60, 1, 1, 50, 1, 1, 40, 1, 1, // row 1 flipped
            ]
        );
    }

    #[test]
    fn all_video_filters_transform_deterministically_within_bounds() {
        let base = [120u8, 100, 140].repeat(4 * 4);
        for filter in VideoFilter::ALL {
            let mut buf = base.clone();
            apply_color_filter(&mut buf, 4, 4, *filter);
            assert_eq!(buf.len(), base.len());
            match filter {
                VideoFilter::Natural => assert_eq!(buf, base),
                VideoFilter::Bw => {
                    for px in buf.as_chunks::<3>().0 {
                        assert_eq!(px[0], px[1]);
                        assert_eq!(px[1], px[2]);
                    }
                }
                VideoFilter::Warm => assert!(buf[0] > base[0] && buf[2] < base[2]),
                VideoFilter::SoftBright => assert!(buf[0] > base[0]),
                _ => {}
            }
        }
    }

    #[test]
    fn processor_applies_mirror_and_filter_even_without_seg_model() {
        let mut proc = VideoEffectsProcessor::default();
        let mut rgb = vec![10, 20, 30, 100, 110, 120];
        let cfg = VideoEffectsConfig {
            mirror: true,
            filter: VideoFilter::Bw,
            virtual_bg: VirtualBgMode::BlurLight, // gracefully skipped if model absent
            custom_bg_path: None,
        };
        apply_video_effects(&mut rgb, 2, 1, &cfg, &mut proc);
        assert_eq!(rgb[0], rgb[1]);
        assert_eq!(rgb[3], rgb[4]);
        // Brighter pixel (100,110,120) moved from x=1 to x=0 after mirror.
        assert!(rgb[0] > rgb[3]);
    }

    #[test]
    fn custom_background_cache_invalidates_when_file_replaced_at_same_path() {
        let dir = std::env::temp_dir().join(format!("zalo-media-vbg-cache-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("vbg_custom.png");

        let write_solid_png = |r: u8, g: u8, b: u8, w: u32, h: u32| {
            let img = image::RgbImage::from_pixel(w, h, image::Rgb([r, g, b]));
            img.save(&path).expect("save png");
        };

        // First solid red image (8x8).
        write_solid_png(240, 20, 20, 8, 8);
        let mut proc = VideoEffectsProcessor::default();
        let path_str = path.to_string_lossy().to_string();
        let bg1 = proc
            .cached_static_background(VirtualBgMode::Custom, Some(&path_str), 4, 4)
            .expect("initial custom bg")
            .to_vec();
        assert_eq!(&bg1[0..3], &[240, 20, 20]);

        // Overwrite same path with solid blue image of different dimensions (12x12 -> different len/mtime).
        write_solid_png(20, 30, 245, 12, 12);
        let bg2 = proc
            .cached_static_background(VirtualBgMode::Custom, Some(&path_str), 4, 4)
            .expect("reloaded custom bg")
            .to_vec();
        assert_eq!(&bg2[0..3], &[20, 30, 245]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn virtual_bg_fallback_is_reported_once_per_failure_episode() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let callback_count = Arc::new(AtomicUsize::new(0));
        let callback_count_clone = Arc::clone(&callback_count);
        let mut proc = VideoEffectsProcessor::new(
            Some(PathBuf::from("/nonexistent/selfie_seg_model.onnx")),
            None,
        );
        proc.set_on_fallback(Some(Arc::new(move |_reason: &str| {
            callback_count_clone.fetch_add(1, Ordering::SeqCst);
        })));

        let mut rgb = vec![100u8; 4 * 4 * 3];
        let cfg_blur = VideoEffectsConfig {
            mirror: false,
            filter: VideoFilter::Natural,
            virtual_bg: VirtualBgMode::BlurLight,
            custom_bg_path: None,
        };

        // First frame reports Fallback; subsequent frames in the same episode return Bypassed.
        assert!(matches!(
            proc.apply(&mut rgb, 4, 4, &cfg_blur),
            VirtualBgApplyStatus::Fallback(_)
        ));
        assert_eq!(
            proc.apply(&mut rgb, 4, 4, &cfg_blur),
            VirtualBgApplyStatus::Bypassed
        );
        assert_eq!(
            proc.apply(&mut rgb, 4, 4, &cfg_blur),
            VirtualBgApplyStatus::Bypassed
        );
        assert_eq!(callback_count.load(Ordering::SeqCst), 1);

        // Switching to a missing custom background image triggers a new fallback episode.
        let cfg_custom = VideoEffectsConfig {
            mirror: false,
            filter: VideoFilter::Natural,
            virtual_bg: VirtualBgMode::Custom,
            custom_bg_path: Some("/nonexistent/custom_bg.png".to_string()),
        };
        assert!(matches!(
            proc.apply(&mut rgb, 4, 4, &cfg_custom),
            VirtualBgApplyStatus::Fallback(_)
        ));
        assert_eq!(
            proc.apply(&mut rgb, 4, 4, &cfg_custom),
            VirtualBgApplyStatus::Bypassed
        );
        assert_eq!(callback_count.load(Ordering::SeqCst), 2);

        // Disabling virtual background resets the episode so re-enabling notifies once again.
        let cfg_none = VideoEffectsConfig::default();
        assert_eq!(
            proc.apply(&mut rgb, 4, 4, &cfg_none),
            VirtualBgApplyStatus::Bypassed
        );
        assert!(matches!(
            proc.apply(&mut rgb, 4, 4, &cfg_blur),
            VirtualBgApplyStatus::Fallback(_)
        ));
        assert_eq!(callback_count.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn corrupt_onnx_model_reports_model_load_failed_once_per_episode() {
        let dir =
            std::env::temp_dir().join(format!("zalo-media-vbg-bad-onnx-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let bad_model = dir.join("corrupt.onnx");
        std::fs::write(&bad_model, b"not-an-onnx-model").expect("write corrupt file");

        let mut proc = VideoEffectsProcessor::new(Some(bad_model), None);
        let mut rgb = vec![90u8; 4 * 4 * 3];
        let cfg = VideoEffectsConfig {
            mirror: false,
            filter: VideoFilter::Natural,
            virtual_bg: VirtualBgMode::BlurStrong,
            custom_bg_path: None,
        };
        match proc.apply(&mut rgb, 4, 4, &cfg) {
            VirtualBgApplyStatus::Fallback(reason) => {
                assert!(
                    reason.contains("selfie segmentation"),
                    "unexpected reason: {reason}"
                );
            }
            other => panic!("expected Fallback, got {other:?}"),
        }
        assert_eq!(
            proc.apply(&mut rgb, 4, 4, &cfg),
            VirtualBgApplyStatus::Bypassed
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
