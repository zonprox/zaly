//! Pure-Rust MediaPipe Selfie Segmentation (`tract-onnx`) and background compositing.
//!
//! 100% safe Rust:
//! - Pins the official `mediapipe_selfie_segmentation_landscape` ONNX artifact URL, byte length,
//!   and SHA-256 digest (downloaded on demand by `zalo-engine`).
//! - Verifies `256x144` input/output tensor shapes via `tract-onnx` model introspection.
//! - Applies temporal EMA smoothing + 3x3 spatial feathering to prevent edge flicker.
//! - Provides fast O(W*H) separable box blur (`BlurLight` / `BlurStrong`) and cover-crop
//!   resizing for preset/custom backgrounds.

use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use tract_onnx::prelude::*;
use tract_onnx::tract_core::internal::TypedFact;
use tract_onnx::tract_hir::infer::Factoid;
use tract_onnx::tract_hir::internal::DimLike;

use super::VideoError;

pub const SELFIE_SEG_MODEL_URL: &str = "https://huggingface.co/onnx-community/mediapipe_selfie_segmentation_landscape/resolve/main/onnx/model.onnx";
pub const SELFIE_SEG_MODEL_SHA256: &str =
    "7a0adcfdb1715d3b0ff0f61486d8a181c33f4a208343a5abfccbc6540e872d24";
pub const SELFIE_SEG_MODEL_BYTES: u64 = 462_338;
pub const SELFIE_SEG_MAX_BYTES: u64 = 2 * 1024 * 1024;

pub const SEG_INPUT_WIDTH: usize = 256;
pub const SEG_INPUT_HEIGHT: usize = 144;
pub const SEG_MASK_LEN: usize = SEG_INPUT_WIDTH * SEG_INPUT_HEIGHT;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TensorLayout {
    Nchw,
    Nhwc,
}

/// Pure-Rust ONNX foreground segmenter (`256x144`) with temporal EMA and 3x3 feathering.
pub struct SelfieSegmenter {
    plan: Arc<TypedRunnableModel>,
    layout: TensorLayout,
    prev_mask: Vec<f32>,
    feather_buf: Vec<f32>,
}

impl SelfieSegmenter {
    pub fn load(model_path: &Path) -> Result<Self, VideoError> {
        let model = tract_onnx::onnx()
            .model_for_path(model_path)
            .map_err(|e| VideoError::Msg(format!("load selfie seg onnx: {e}")))?;
        Self::from_inference_model(model)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, VideoError> {
        let mut cursor = Cursor::new(bytes);
        let model = tract_onnx::onnx()
            .model_for_read(&mut cursor)
            .map_err(|e| VideoError::Msg(format!("parse selfie seg onnx: {e}")))?;
        Self::from_inference_model(model)
    }

    fn from_inference_model(mut model: InferenceModel) -> Result<Self, VideoError> {
        let input_fact = model
            .input_fact(0)
            .map_err(|e| VideoError::Msg(format!("inspect selfie seg input fact: {e}")))?
            .clone();
        let layout = detect_input_layout(&input_fact)?;
        let concrete_shape: [usize; 4] = match layout {
            TensorLayout::Nchw => [1, 3, SEG_INPUT_HEIGHT, SEG_INPUT_WIDTH],
            TensorLayout::Nhwc => [1, SEG_INPUT_HEIGHT, SEG_INPUT_WIDTH, 3],
        };
        model
            .set_input_fact(0, f32::fact(concrete_shape).into())
            .map_err(|e| VideoError::Msg(format!("set selfie seg input fact: {e}")))?;
        let typed = model
            .into_typed()
            .map_err(|e| VideoError::Msg(format!("type-infer selfie seg model: {e}")))?;
        verify_output_shape(
            typed
                .output_fact(0)
                .map_err(|e| VideoError::Msg(format!("inspect selfie seg output fact: {e}")))?,
        )?;
        let plan = typed
            .into_optimized()
            .map_err(|e| VideoError::Msg(format!("optimize selfie seg model: {e}")))?
            .into_runnable()
            .map_err(|e| VideoError::Msg(format!("compile selfie seg plan: {e}")))?;

        Ok(Self {
            plan,
            layout,
            prev_mask: Vec::new(),
            feather_buf: vec![0.0; SEG_MASK_LEN],
        })
    }

    pub fn layout(&self) -> TensorLayout {
        self.layout
    }

    /// Run foreground segmentation on an RGB24 frame (`width x height`), returning a smoothed,
    /// 3x3-feathered `256x144` foreground alpha mask (`0.0..=1.0`).
    pub fn segment_mask(
        &mut self,
        rgb: &[u8],
        width: u32,
        height: u32,
    ) -> Result<&[f32], VideoError> {
        let expected_len = (width as usize)
            .checked_mul(height as usize)
            .and_then(|p| p.checked_mul(3))
            .ok_or_else(|| VideoError::Msg("frame dimensions overflow".into()))?;
        if width == 0 || height == 0 || rgb.len() < expected_len {
            return Err(VideoError::Msg(
                "invalid RGB24 frame buffer for segmentation".into(),
            ));
        }

        let tensor = build_input_tensor(rgb, width as usize, height as usize, self.layout)?;
        let outputs = self
            .plan
            .run(tvec!(tensor.into()))
            .map_err(|e| VideoError::Msg(format!("selfie seg inference failed: {e}")))?;
        let out_arr = outputs[0]
            .to_plain_array_view::<f32>()
            .map_err(|e| VideoError::Msg(format!("selfie seg output tensor not f32: {e}")))?;

        let raw_mask = extract_foreground_mask(out_arr.as_slice().unwrap_or(&[]), out_arr.shape())?;

        // Temporal EMA across consecutive frames reduces silhouette shimmer.
        if self.prev_mask.len() != SEG_MASK_LEN {
            self.prev_mask = raw_mask;
        } else {
            const EMA_ALPHA: f32 = 0.65;
            for (prev, &cur) in self.prev_mask.iter_mut().zip(raw_mask.iter()) {
                *prev = (*prev * (1.0 - EMA_ALPHA) + cur * EMA_ALPHA).clamp(0.0, 1.0);
            }
        }

        feather_mask_3x3(&self.prev_mask, &mut self.feather_buf);
        Ok(&self.feather_buf)
    }

    pub fn reset_temporal_state(&mut self) {
        self.prev_mask.clear();
    }
}

fn detect_input_layout(fact: &InferenceFact) -> Result<TensorLayout, VideoError> {
    let dims: Vec<Option<usize>> = fact
        .shape
        .dims()
        .map(|d| d.concretize().and_then(|t| t.to_usize().ok()))
        .collect();
    if dims.len() != 4 {
        return Err(VideoError::Msg(format!(
            "expected rank-4 selfie segmentation input, got rank {}",
            dims.len()
        )));
    }
    let (d1, d2, d3) = (dims[1], dims[2], dims[3]);
    if d1 == Some(3) {
        if d2.is_some_and(|h| h != SEG_INPUT_HEIGHT) || d3.is_some_and(|w| w != SEG_INPUT_WIDTH) {
            return Err(VideoError::Msg(format!(
                "unexpected NCHW selfie segmentation dimensions: {dims:?}"
            )));
        }
        return Ok(TensorLayout::Nchw);
    }
    if d3 == Some(3) {
        if d1.is_some_and(|h| h != SEG_INPUT_HEIGHT) || d2.is_some_and(|w| w != SEG_INPUT_WIDTH) {
            return Err(VideoError::Msg(format!(
                "unexpected NHWC selfie segmentation dimensions: {dims:?}"
            )));
        }
        return Ok(TensorLayout::Nhwc);
    }
    Err(VideoError::Msg(format!(
        "unable to determine NCHW/NHWC layout from input shape {dims:?}"
    )))
}

fn verify_output_shape(fact: &TypedFact) -> Result<(), VideoError> {
    let dims: Vec<usize> = fact
        .shape
        .iter()
        .filter_map(|d| d.to_usize().ok())
        .collect();
    let valid = match dims.as_slice() {
        [1, 1, h, w] | [1, h, w, 1] | [1, 2, h, w] | [1, h, w, 2] => {
            *h == SEG_INPUT_HEIGHT && *w == SEG_INPUT_WIDTH
        }
        [1, h, w] => *h == SEG_INPUT_HEIGHT && *w == SEG_INPUT_WIDTH,
        _ => false,
    };
    if !valid {
        return Err(VideoError::Msg(format!(
            "unexpected selfie segmentation output shape: {:?}",
            fact.shape
        )));
    }
    Ok(())
}

fn build_input_tensor(
    rgb: &[u8],
    src_w: usize,
    src_h: usize,
    layout: TensorLayout,
) -> Result<Tensor, VideoError> {
    let total = 3 * SEG_MASK_LEN;
    let mut data = vec![0.0f32; total];
    let plane = SEG_MASK_LEN;

    for dy in 0..SEG_INPUT_HEIGHT {
        let sy_f = (dy as f32 + 0.5) * (src_h as f32 / SEG_INPUT_HEIGHT as f32) - 0.5;
        let sy0 = (sy_f.floor() as isize).clamp(0, (src_h - 1) as isize) as usize;
        let sy1 = (sy0 + 1).min(src_h - 1);
        let wy = (sy_f - sy0 as f32).clamp(0.0, 1.0);

        for dx in 0..SEG_INPUT_WIDTH {
            let sx_f = (dx as f32 + 0.5) * (src_w as f32 / SEG_INPUT_WIDTH as f32) - 0.5;
            let sx0 = (sx_f.floor() as isize).clamp(0, (src_w - 1) as isize) as usize;
            let sx1 = (sx0 + 1).min(src_w - 1);
            let wx = (sx_f - sx0 as f32).clamp(0.0, 1.0);

            let i00 = (sy0 * src_w + sx0) * 3;
            let i10 = (sy0 * src_w + sx1) * 3;
            let i01 = (sy1 * src_w + sx0) * 3;
            let i11 = (sy1 * src_w + sx1) * 3;

            let w00 = (1.0 - wx) * (1.0 - wy);
            let w10 = wx * (1.0 - wy);
            let w01 = (1.0 - wx) * wy;
            let w11 = wx * wy;

            let r = (rgb[i00] as f32 * w00
                + rgb[i10] as f32 * w10
                + rgb[i01] as f32 * w01
                + rgb[i11] as f32 * w11)
                / 255.0;
            let g = (rgb[i00 + 1] as f32 * w00
                + rgb[i10 + 1] as f32 * w10
                + rgb[i01 + 1] as f32 * w01
                + rgb[i11 + 1] as f32 * w11)
                / 255.0;
            let b = (rgb[i00 + 2] as f32 * w00
                + rgb[i10 + 2] as f32 * w10
                + rgb[i01 + 2] as f32 * w01
                + rgb[i11 + 2] as f32 * w11)
                / 255.0;

            let pix = dy * SEG_INPUT_WIDTH + dx;
            match layout {
                TensorLayout::Nchw => {
                    data[pix] = r;
                    data[plane + pix] = g;
                    data[2 * plane + pix] = b;
                }
                TensorLayout::Nhwc => {
                    let base = pix * 3;
                    data[base] = r;
                    data[base + 1] = g;
                    data[base + 2] = b;
                }
            }
        }
    }

    let shape = match layout {
        TensorLayout::Nchw => [1, 3, SEG_INPUT_HEIGHT, SEG_INPUT_WIDTH],
        TensorLayout::Nhwc => [1, SEG_INPUT_HEIGHT, SEG_INPUT_WIDTH, 3],
    };
    tract_onnx::prelude::tract_ndarray::Array4::from_shape_vec(shape, data)
        .map(Into::into)
        .map_err(|e| VideoError::Msg(format!("build segmentation tensor: {e}")))
}

fn extract_foreground_mask(slice: &[f32], shape: &[usize]) -> Result<Vec<f32>, VideoError> {
    if slice.len() == SEG_MASK_LEN {
        let needs_sigmoid = slice.iter().any(|&v| v < -0.05 || v > 1.05);
        return Ok(slice
            .iter()
            .map(|&v| {
                let p = if needs_sigmoid {
                    1.0 / (1.0 + (-v).exp())
                } else {
                    v
                };
                p.clamp(0.0, 1.0)
            })
            .collect());
    }
    // Handle 2-class `[1, 2, 144, 256]` or `[1, 144, 256, 2]` softmax output.
    if slice.len() == SEG_MASK_LEN * 2 {
        let mut out = vec![0.0f32; SEG_MASK_LEN];
        let nchw_2 = shape.len() == 4 && shape[1] == 2;
        for i in 0..SEG_MASK_LEN {
            let (c0, c1) = if nchw_2 {
                (slice[i], slice[SEG_MASK_LEN + i])
            } else {
                (slice[i * 2], slice[i * 2 + 1])
            };
            let m = c0.max(c1);
            let e0 = (c0 - m).exp();
            let e1 = (c1 - m).exp();
            out[i] = (e1 / (e0 + e1)).clamp(0.0, 1.0);
        }
        return Ok(out);
    }
    Err(VideoError::Msg(format!(
        "unexpected selfie segmentation output length {} (shape={shape:?})",
        slice.len()
    )))
}

/// 3x3 tent/Gaussian spatial feathering (`[1,2,1; 2,4,2; 1,2,1] / 16`) on the `256x144` mask.
pub fn feather_mask_3x3(src: &[f32], dst: &mut [f32]) {
    if src.len() < SEG_MASK_LEN || dst.len() < SEG_MASK_LEN {
        return;
    }
    for y in 0..SEG_INPUT_HEIGHT {
        let ym1 = y.saturating_sub(1);
        let yp1 = (y + 1).min(SEG_INPUT_HEIGHT - 1);
        for x in 0..SEG_INPUT_WIDTH {
            let xm1 = x.saturating_sub(1);
            let xp1 = (x + 1).min(SEG_INPUT_WIDTH - 1);
            let acc = src[ym1 * SEG_INPUT_WIDTH + xm1]
                + 2.0 * src[ym1 * SEG_INPUT_WIDTH + x]
                + src[ym1 * SEG_INPUT_WIDTH + xp1]
                + 2.0 * src[y * SEG_INPUT_WIDTH + xm1]
                + 4.0 * src[y * SEG_INPUT_WIDTH + x]
                + 2.0 * src[y * SEG_INPUT_WIDTH + xp1]
                + src[yp1 * SEG_INPUT_WIDTH + xm1]
                + 2.0 * src[yp1 * SEG_INPUT_WIDTH + x]
                + src[yp1 * SEG_INPUT_WIDTH + xp1];
            dst[y * SEG_INPUT_WIDTH + x] = (acc / 16.0).clamp(0.0, 1.0);
        }
    }
}

/// Composite `fg_rgb` (`width x height`) over `bg_rgb` (`width x height`) using a `256x144`
/// foreground alpha mask (`0.0..=1.0`) bilinearly upsampled to frame dimensions.
pub fn composite_with_background(
    fg_rgb: &mut [u8],
    bg_rgb: &[u8],
    mask_256x144: &[f32],
    width: u32,
    height: u32,
) {
    let w = width as usize;
    let h = height as usize;
    let expected = w.saturating_mul(h).saturating_mul(3);
    if w == 0
        || h == 0
        || fg_rgb.len() < expected
        || bg_rgb.len() < expected
        || mask_256x144.len() < SEG_MASK_LEN
    {
        return;
    }

    for y in 0..h {
        let my_f = (y as f32 + 0.5) * (SEG_INPUT_HEIGHT as f32 / h as f32) - 0.5;
        let my0 = (my_f.floor() as isize).clamp(0, (SEG_INPUT_HEIGHT - 1) as isize) as usize;
        let my1 = (my0 + 1).min(SEG_INPUT_HEIGHT - 1);
        let wy = (my_f - my0 as f32).clamp(0.0, 1.0);
        let row0 = my0 * SEG_INPUT_WIDTH;
        let row1 = my1 * SEG_INPUT_WIDTH;

        for x in 0..w {
            let mx_f = (x as f32 + 0.5) * (SEG_INPUT_WIDTH as f32 / w as f32) - 0.5;
            let mx0 = (mx_f.floor() as isize).clamp(0, (SEG_INPUT_WIDTH - 1) as isize) as usize;
            let mx1 = (mx0 + 1).min(SEG_INPUT_WIDTH - 1);
            let wx = (mx_f - mx0 as f32).clamp(0.0, 1.0);

            let top = mask_256x144[row0 + mx0] * (1.0 - wx) + mask_256x144[row0 + mx1] * wx;
            let bot = mask_256x144[row1 + mx0] * (1.0 - wx) + mask_256x144[row1 + mx1] * wx;
            let a = (top * (1.0 - wy) + bot * wy).clamp(0.0, 1.0);
            let inv_a = 1.0 - a;

            let idx = (y * w + x) * 3;
            fg_rgb[idx] =
                (fg_rgb[idx] as f32 * a + bg_rgb[idx] as f32 * inv_a).clamp(0.0, 255.0) as u8;
            fg_rgb[idx + 1] = (fg_rgb[idx + 1] as f32 * a + bg_rgb[idx + 1] as f32 * inv_a)
                .clamp(0.0, 255.0) as u8;
            fg_rgb[idx + 2] = (fg_rgb[idx + 2] as f32 * a + bg_rgb[idx + 2] as f32 * inv_a)
                .clamp(0.0, 255.0) as u8;
        }
    }
}

/// Fast O(W*H) separable box blur on an RGB24 frame (`passes` >= 2 approximates Gaussian blur).
pub fn fast_box_blur_rgb(
    src: &[u8],
    width: u32,
    height: u32,
    radius: usize,
    passes: usize,
) -> Vec<u8> {
    let w = width as usize;
    let h = height as usize;
    let len = w.saturating_mul(h).saturating_mul(3);
    if w == 0 || h == 0 || src.len() < len || radius == 0 || passes == 0 {
        return src.to_vec();
    }
    let mut cur = src[..len].to_vec();
    let mut tmp = vec![0u8; len];
    let win = (radius * 2 + 1) as u32;

    for _ in 0..passes {
        // Horizontal pass: cur -> tmp
        for y in 0..h {
            let row = y * w * 3;
            let mut sum = [0u32; 3];
            for dx in -(radius as isize)..=(radius as isize) {
                let sx = dx.clamp(0, (w - 1) as isize) as usize;
                let idx = row + sx * 3;
                sum[0] += cur[idx] as u32;
                sum[1] += cur[idx + 1] as u32;
                sum[2] += cur[idx + 2] as u32;
            }
            for x in 0..w {
                let out_idx = row + x * 3;
                tmp[out_idx] = (sum[0] / win) as u8;
                tmp[out_idx + 1] = (sum[1] / win) as u8;
                tmp[out_idx + 2] = (sum[2] / win) as u8;

                let rem_x = (x as isize - radius as isize).clamp(0, (w - 1) as isize) as usize;
                let add_x = (x + radius + 1).min(w - 1);
                let rem_i = row + rem_x * 3;
                let add_i = row + add_x * 3;
                sum[0] = sum[0] + cur[add_i] as u32 - cur[rem_i] as u32;
                sum[1] = sum[1] + cur[add_i + 1] as u32 - cur[rem_i + 1] as u32;
                sum[2] = sum[2] + cur[add_i + 2] as u32 - cur[rem_i + 2] as u32;
            }
        }
        // Vertical pass: tmp -> cur
        for x in 0..w {
            let mut sum = [0u32; 3];
            for dy in -(radius as isize)..=(radius as isize) {
                let sy = dy.clamp(0, (h - 1) as isize) as usize;
                let idx = (sy * w + x) * 3;
                sum[0] += tmp[idx] as u32;
                sum[1] += tmp[idx + 1] as u32;
                sum[2] += tmp[idx + 2] as u32;
            }
            for y in 0..h {
                let out_idx = (y * w + x) * 3;
                cur[out_idx] = (sum[0] / win) as u8;
                cur[out_idx + 1] = (sum[1] / win) as u8;
                cur[out_idx + 2] = (sum[2] / win) as u8;

                let rem_y = (y as isize - radius as isize).clamp(0, (h - 1) as isize) as usize;
                let add_y = (y + radius + 1).min(h - 1);
                let rem_i = (rem_y * w + x) * 3;
                let add_i = (add_y * w + x) * 3;
                sum[0] = sum[0] + tmp[add_i] as u32 - tmp[rem_i] as u32;
                sum[1] = sum[1] + tmp[add_i + 1] as u32 - tmp[rem_i + 1] as u32;
                sum[2] = sum[2] + tmp[add_i + 2] as u32 - tmp[rem_i + 2] as u32;
            }
        }
    }
    cur
}

/// Decode an encoded background image (`webp`/`png`/`jpeg`) and cover-crop resize to `width x height` RGB24.
pub fn decode_cover_background_rgb(
    bytes: &[u8],
    width: u32,
    height: u32,
) -> Result<Vec<u8>, VideoError> {
    if width == 0 || height == 0 {
        return Err(VideoError::Msg(
            "background target dimensions must be non-zero".into(),
        ));
    }
    let img = crate::image::decode_image_bytes(bytes)
        .map_err(|e| VideoError::Msg(format!("decode background image: {e}")))?;
    let resized = img.resize_to_fill(width, height, image::imageops::FilterType::Triangle);
    Ok(resized.to_rgb8().into_raw())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pinned_selfie_seg_spec_is_valid_https_and_sha256() {
        assert!(SELFIE_SEG_MODEL_URL.starts_with("https://huggingface.co/"));
        assert_eq!(SELFIE_SEG_MODEL_SHA256.len(), 64);
        assert!(
            SELFIE_SEG_MODEL_SHA256
                .bytes()
                .all(|b| b.is_ascii_hexdigit())
        );
        assert_eq!(SELFIE_SEG_MODEL_BYTES, 462_338);
        assert_eq!(SELFIE_SEG_MAX_BYTES, 2 * 1024 * 1024);
    }

    #[test]
    fn feather_and_composite_blend_foreground_and_background() {
        let mut mask = vec![0.0f32; SEG_MASK_LEN];
        // Center region is foreground (1.0), outer border is background (0.0).
        for y in 40..104 {
            for x in 80..176 {
                mask[y * SEG_INPUT_WIDTH + x] = 1.0;
            }
        }
        let mut feathered = vec![0.0f32; SEG_MASK_LEN];
        feather_mask_3x3(&mask, &mut feathered);
        assert!(feathered[40 * SEG_INPUT_WIDTH + 80] > 0.2);
        assert!(feathered[40 * SEG_INPUT_WIDTH + 80] < 1.0);

        let w = 320u32;
        let h = 240u32;
        let mut fg = vec![0u8; (w * h * 3) as usize];
        let mut bg = vec![0u8; (w * h * 3) as usize];
        for px in fg.as_chunks_mut::<3>().0 {
            px.copy_from_slice(&[240, 20, 20]);
        }
        for px in bg.as_chunks_mut::<3>().0 {
            px.copy_from_slice(&[20, 20, 240]);
        }

        composite_with_background(&mut fg, &bg, &feathered, w, h);
        // Corner pixel (0,0) -> pure background blue.
        assert_eq!(&fg[0..3], &[20, 20, 240]);
        // Center pixel (160, 120) -> pure foreground red.
        let center_idx = ((120 * w + 160) * 3) as usize;
        assert_eq!(&fg[center_idx..center_idx + 3], &[240, 20, 20]);
    }

    #[test]
    fn fast_box_blur_smooths_step_edge() {
        let w = 32u32;
        let h = 32u32;
        let mut src = vec![0u8; (w * h * 3) as usize];
        for y in 0..h {
            for x in 16..w {
                let i = ((y * w + x) * 3) as usize;
                src[i] = 240;
                src[i + 1] = 240;
                src[i + 2] = 240;
            }
        }
        let blurred = fast_box_blur_rgb(&src, w, h, 3, 2);
        let mid = ((16 * w + 15) * 3) as usize;
        assert!(blurred[mid] > 20 && blurred[mid] < 220);
    }
}
