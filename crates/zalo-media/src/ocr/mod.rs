//! 100% Pure-Rust local multi-language PP-OCRv5 engine (Linux & Windows) backed by
//! `pure-onnx-ocr` (`tract-onnx`), pinned HuggingFace PP-OCRv5 mobile model specs with SHA-256
//! verification, and a fast lightweight text-presence heuristic for Lightbox auto-detection.

use std::path::{Path, PathBuf};

#[cfg(not(target_os = "macos"))]
use zalo_domain::model::OcrTextLine;
use zalo_domain::model::{OcrLanguagePack, OcrResult};

use crate::error::MediaError;

/// Pinned HTTPS model artifact specification with mandatory SHA-256 checksum & byte cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OcrModelArtifact {
    pub file_name: &'static str,
    pub url: &'static str,
    pub sha256: &'static str,
    pub max_bytes: u64,
}

/// Universal PP-OCRv5 mobile text detection model (~4.8 MB).
pub const DET_MODEL_ARTIFACTS: &[OcrModelArtifact] = &[
    OcrModelArtifact {
        file_name: "inference.onnx",
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv5_mobile_det_onnx/resolve/main/inference.onnx",
        sha256: "a431985659dc921974177a95adcfbb90fd9e51989a5e04d70d0b75f597b6e61d",
        max_bytes: 16 * 1024 * 1024,
    },
    OcrModelArtifact {
        file_name: "inference.yml",
        url: "https://huggingface.co/PaddlePaddle/PP-OCRv5_mobile_det_onnx/resolve/main/inference.yml",
        sha256: "98069072e1b6b37d727fd9d9f11725faa46d6ea0de012f2ed26caea011c37699",
        max_bytes: 256 * 1024,
    },
];

/// Return the pinned PP-OCRv5 mobile recognition model & dictionary artifacts for `pack`.
pub fn rec_model_artifacts(pack: OcrLanguagePack) -> &'static [OcrModelArtifact] {
    match pack {
        OcrLanguagePack::Latin => &[
            OcrModelArtifact {
                file_name: "inference.onnx",
                url: "https://huggingface.co/PaddlePaddle/latin_PP-OCRv5_mobile_rec_onnx/resolve/main/inference.onnx",
                sha256: "7888113072263cb471b93f66dd5e2ad70548dc526fa1ace760d0d973dd121498",
                max_bytes: 24 * 1024 * 1024,
            },
            OcrModelArtifact {
                file_name: "inference.yml",
                url: "https://huggingface.co/PaddlePaddle/latin_PP-OCRv5_mobile_rec_onnx/resolve/main/inference.yml",
                sha256: "0bbe984570f597af3638e50bdf2e8276f3ab26a61966096538b3b0d1849f5c84",
                max_bytes: 512 * 1024,
            },
        ],
        OcrLanguagePack::Cjk => &[
            OcrModelArtifact {
                file_name: "inference.onnx",
                url: "https://huggingface.co/PaddlePaddle/PP-OCRv5_mobile_rec_onnx/resolve/main/inference.onnx",
                sha256: "da72dc72ca4dc220df0dfde68c1dedc31c58d3e76a25871122e5056227d50092",
                max_bytes: 32 * 1024 * 1024,
            },
            OcrModelArtifact {
                file_name: "inference.yml",
                url: "https://huggingface.co/PaddlePaddle/PP-OCRv5_mobile_rec_onnx/resolve/main/inference.yml",
                sha256: "5dfeb2777f6d0db8177d8128a8acfcf6e6276dc4ac73ea3bf0dc06d6a5e85d8e",
                max_bytes: 1024 * 1024,
            },
        ],
        OcrLanguagePack::Korean => &[
            OcrModelArtifact {
                file_name: "inference.onnx",
                url: "https://huggingface.co/PaddlePaddle/korean_PP-OCRv5_mobile_rec_onnx/resolve/main/inference.onnx",
                sha256: "92f0b7785e64fc9090106a241cf4c1eb97472824558272751b88a2a4476d3a08",
                max_bytes: 28 * 1024 * 1024,
            },
            OcrModelArtifact {
                file_name: "inference.yml",
                url: "https://huggingface.co/PaddlePaddle/korean_PP-OCRv5_mobile_rec_onnx/resolve/main/inference.yml",
                sha256: "f757fa1c40e99edcf27e9cce879b93eb2a51fa46f5ef39095689b8c37dd75998",
                max_bytes: 1024 * 1024,
            },
        ],
        OcrLanguagePack::Cyrillic => &[
            OcrModelArtifact {
                file_name: "inference.onnx",
                url: "https://huggingface.co/PaddlePaddle/cyrillic_PP-OCRv5_mobile_rec_onnx/resolve/main/inference.onnx",
                sha256: "5371ee1ddaa7983cc62d0818d99e982b6804638c85e4f960d59a574094e172e5",
                max_bytes: 24 * 1024 * 1024,
            },
            OcrModelArtifact {
                file_name: "inference.yml",
                url: "https://huggingface.co/PaddlePaddle/cyrillic_PP-OCRv5_mobile_rec_onnx/resolve/main/inference.yml",
                sha256: "5c76cc91fa98410178a09f498db10050d0ec1634a660053d3005ab7be581f501",
                max_bytes: 512 * 1024,
            },
        ],
        OcrLanguagePack::Thai => &[
            OcrModelArtifact {
                file_name: "inference.onnx",
                url: "https://huggingface.co/PaddlePaddle/th_PP-OCRv5_mobile_rec_onnx/resolve/main/inference.onnx",
                sha256: "27618be66018f8598ac0a526a593f9f1cebf794e7eded93428e8fb016e537f5f",
                max_bytes: 24 * 1024 * 1024,
            },
            OcrModelArtifact {
                file_name: "inference.yml",
                url: "https://huggingface.co/PaddlePaddle/th_PP-OCRv5_mobile_rec_onnx/resolve/main/inference.yml",
                sha256: "f6ba7fefc38ca1ff398ddafa75d67d16e0b3757c4e6c833adffee98a981766c9",
                max_bytes: 512 * 1024,
            },
        ],
    }
}

pub fn det_model_dir(models_root: &Path) -> PathBuf {
    models_root.join("det_v5")
}

pub fn rec_model_dir(models_root: &Path, pack: OcrLanguagePack) -> PathBuf {
    models_root.join(format!("rec_v5_{}", pack.id()))
}

/// Return `true` when both the universal detector and the chosen recognition language pack exist
/// cleanly on disk.
pub fn is_pack_installed(models_root: &Path, pack: OcrLanguagePack) -> bool {
    let det = det_model_dir(models_root);
    let rec = rec_model_dir(models_root, pack);
    det.join("inference.onnx").is_file()
        && det.join("inference.yml").is_file()
        && rec.join("inference.onnx").is_file()
        && rec.join("inference.yml").is_file()
}

/// Run local PP-OCRv5 recognition on encoded image bytes (`png` / `jpeg` / `webp`).
#[cfg(not(target_os = "macos"))]
pub fn recognize_image_bytes_ppocr(
    models_root: &Path,
    pack: OcrLanguagePack,
    image_bytes: &[u8],
) -> Result<OcrResult, MediaError> {
    if !is_pack_installed(models_root, pack) {
        return Err(MediaError::Image(format!(
            "OCR language pack '{}' is not downloaded yet",
            pack.id()
        )));
    }
    let dyn_img = image::load_from_memory(image_bytes)
        .map_err(|e| MediaError::Image(format!("decode image for OCR: {e}")))?;
    let w = dyn_img.width().max(1) as f32;
    let h = dyn_img.height().max(1) as f32;

    let engine = pure_onnx_ocr::OcrEngineBuilder::new()
        .det_model_dir(det_model_dir(models_root))
        .rec_model_dir(rec_model_dir(models_root, pack))
        .build()
        .map_err(|e| MediaError::Image(format!("init PP-OCRv5 engine: {e}")))?;

    let raw_results = engine
        .run_from_image(&dyn_img)
        .map_err(|e| MediaError::Image(format!("PP-OCRv5 inference: {e}")))?;

    let mut lines: Vec<OcrTextLine> = raw_results
        .into_iter()
        .filter(|r| !r.text.trim().is_empty())
        .map(|r| {
            let mut min_x = f64::INFINITY;
            let mut min_y = f64::INFINITY;
            let mut max_x = f64::NEG_INFINITY;
            let mut max_y = f64::NEG_INFINITY;
            for coord in r.bounding_box.exterior().coords() {
                min_x = min_x.min(coord.x);
                min_y = min_y.min(coord.y);
                max_x = max_x.max(coord.x);
                max_y = max_y.max(coord.y);
            }
            let bbox = if min_x.is_finite() {
                [
                    (min_x as f32 / w).clamp(0.0, 1.0),
                    (min_y as f32 / h).clamp(0.0, 1.0),
                    (max_x as f32 / w).clamp(0.0, 1.0),
                    (max_y as f32 / h).clamp(0.0, 1.0),
                ]
            } else {
                [0.0, 0.0, 1.0, 1.0]
            };
            OcrTextLine {
                text: r.text.trim().to_string(),
                confidence: r.confidence,
                bbox,
            }
        })
        .collect();

    // Sort lines in natural top-to-bottom, left-to-right reading order.
    lines.sort_by(|a, b| {
        let dy = (a.bbox[1] - b.bbox[1]).abs();
        if dy < 0.018 {
            a.bbox[0].total_cmp(&b.bbox[0])
        } else {
            a.bbox[1].total_cmp(&b.bbox[1])
        }
    });

    let text = lines
        .iter()
        .map(|l| l.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");

    Ok(OcrResult {
        text,
        lines,
        engine_label: format!("PP-OCRv5 ({})", pack.id()),
    })
}

#[cfg(target_os = "macos")]
pub fn recognize_image_bytes_ppocr(
    _models_root: &Path,
    _pack: OcrLanguagePack,
    _image_bytes: &[u8],
) -> Result<OcrResult, MediaError> {
    Err(MediaError::Image(
        "macOS uses built-in Apple Vision OCR".into(),
    ))
}

/// Fast (<3ms) heuristic detecting whether an image likely contains legible text (screenshots,
/// receipts, documents, chat bubbles) so Lightbox / Media Viewer can show a quick OCR scan button
/// without running neural inference on every photo.
pub fn image_likely_has_text(image_bytes: &[u8]) -> bool {
    let Ok(dyn_img) = image::load_from_memory(image_bytes) else {
        return false;
    };
    let (w, h) = (dyn_img.width(), dyn_img.height());
    if w < 32 || h < 16 {
        return false;
    }
    let thumb = if w > 320 || h > 320 {
        dyn_img.thumbnail(320, 320).to_luma8()
    } else {
        dyn_img.to_luma8()
    };
    let (tw, th) = thumb.dimensions();
    if tw < 16 || th < 12 {
        return false;
    }
    let pixels = thumb.as_raw();
    let mut text_like_rows = 0u32;
    for y in 0..th as usize {
        let row = &pixels[y * tw as usize..(y + 1) * tw as usize];
        let mut sharp_transitions = 0u32;
        for x in 1..tw as usize {
            let diff = row[x].abs_diff(row[x - 1]);
            if diff >= 42 {
                sharp_transitions += 1;
            }
        }
        // Horizontal rows containing text exhibit dense high-contrast character stroke edges.
        if sharp_transitions >= 8 && sharp_transitions <= (tw / 2) {
            text_like_rows += 1;
        }
    }
    text_like_rows >= 4
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_ocr_packs_have_pinned_https_urls_and_valid_sha256() {
        for art in DET_MODEL_ARTIFACTS {
            assert!(art.url.starts_with("https://huggingface.co/PaddlePaddle/"));
            assert_eq!(art.sha256.len(), 64);
            assert!(art.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
        }
        for pack in OcrLanguagePack::ALL {
            let arts = rec_model_artifacts(pack);
            assert_eq!(arts.len(), 2);
            for art in arts {
                assert!(art.url.starts_with("https://huggingface.co/PaddlePaddle/"));
                assert_eq!(art.sha256.len(), 64);
                assert!(art.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
            }
        }
    }

    #[test]
    fn blank_image_is_not_flagged_as_text() {
        let img = image::RgbaImage::from_pixel(120, 80, image::Rgba([255, 255, 255, 255]));
        let mut png = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        assert!(!image_likely_has_text(&png));
    }
}
