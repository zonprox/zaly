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

const MAX_CUSTOM_BG_FILE_BYTES: u64 = 16 * 1024 * 1024;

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
    segmenter: Option<SelfieSegmenter>,
    seg_load_attempted_path: Option<PathBuf>,
    cached_bg_key: Option<BgCacheKey>,
    cached_bg_rgb: Option<Vec<u8>>,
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
            segmenter: None,
            seg_load_attempted_path: None,
            cached_bg_key: None,
            cached_bg_rgb: None,
        }
    }

    pub fn set_seg_model_path(&mut self, path: Option<PathBuf>) {
        if self.seg_model_path != path {
            self.seg_model_path = path;
            self.segmenter = None;
            self.seg_load_attempted_path = None;
        }
    }

    fn ensure_segmenter(&mut self) -> Option<&mut SelfieSegmenter> {
        if self.segmenter.is_some() {
            return self.segmenter.as_mut();
        }
        let path = self.seg_model_path.as_ref()?;
        if !path.is_file() {
            return None;
        }
        if self.seg_load_attempted_path.as_ref() == Some(path) {
            return None;
        }
        self.seg_load_attempted_path = Some(path.clone());
        match SelfieSegmenter::load(path) {
            Ok(seg) => {
                self.segmenter = Some(seg);
                self.segmenter.as_mut()
            }
            Err(e) => {
                tracing::warn!(error = %e, path = %path.display(), "failed to load selfie segmentation ONNX model");
                None
            }
        }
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
    pub fn apply(&mut self, rgb: &mut [u8], width: u32, height: u32, cfg: &VideoEffectsConfig) {
        let expected = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(3);
        if width == 0 || height == 0 || rgb.len() < expected {
            return;
        }
        let frame = &mut rgb[..expected];

        if cfg.virtual_bg != VirtualBgMode::None {
            self.apply_virtual_bg(frame, width, height, cfg);
        } else if let Some(seg) = self.segmenter.as_mut() {
            seg.reset_temporal_state();
        }

        if cfg.mirror {
            mirror_rgb_horizontal(frame, width, height);
        }

        apply_color_filter(frame, width, height, cfg.filter);
    }

    fn apply_virtual_bg(
        &mut self,
        rgb: &mut [u8],
        width: u32,
        height: u32,
        cfg: &VideoEffectsConfig,
    ) {
        // Preload static background before borrowing `self.segmenter` mutably.
        let has_static_bg = matches!(
            cfg.virtual_bg,
            VirtualBgMode::Preset(_) | VirtualBgMode::Custom
        );
        if has_static_bg {
            let _ = self.cached_static_background(
                cfg.virtual_bg,
                cfg.custom_bg_path.as_deref(),
                width,
                height,
            );
        }

        let mask: Vec<f32> = {
            let Some(seg) = self.ensure_segmenter() else {
                return;
            };
            let Ok(m) = seg.segment_mask(rgb, width, height) else {
                return;
            };
            m.to_vec()
        };

        match cfg.virtual_bg {
            VirtualBgMode::None => {}
            VirtualBgMode::BlurLight => {
                let bg = fast_box_blur_rgb(rgb, width, height, 6, 2);
                composite_with_background(rgb, &bg, &mask, width, height);
            }
            VirtualBgMode::BlurStrong => {
                let bg = fast_box_blur_rgb(rgb, width, height, 14, 2);
                composite_with_background(rgb, &bg, &mask, width, height);
            }
            VirtualBgMode::Preset(_) | VirtualBgMode::Custom => {
                if let Some(bg) = self.cached_bg_rgb.as_deref() {
                    composite_with_background(rgb, bg, &mask, width, height);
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
) {
    proc.apply(rgb, width, height, cfg);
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
}
