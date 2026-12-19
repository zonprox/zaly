//! Pure-Rust PDF page rasterization using `hayro`.

use hayro::hayro_interpret::InterpreterSettings;
use hayro::hayro_syntax::{LoadPdfError, Pdf};
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::peniko::ImageAlphaType;
use hayro::{PixmapSettings, RenderCache, RenderSettings, render};
use zalo_domain::model::{DocumentPageImage, DocumentPreviewError, MAX_PDF_PREVIEW_PAGES};

const MAX_PDF_RENDER_DIM: f32 = 1600.0;

/// Rasterize up to `min(max_pages, MAX_PDF_PREVIEW_PAGES)` PDF pages into unpremultiplied RGBA8 images.
///
/// Returns `(total_pages, rendered_pages)`.
pub fn render_pdf_pages(
    bytes: &[u8],
    max_pages: usize,
    scale: f32,
) -> Result<(usize, Vec<DocumentPageImage>), DocumentPreviewError> {
    let pdf = Pdf::new(bytes.to_vec()).map_err(|err| match err {
        LoadPdfError::Decryption(_) => DocumentPreviewError::EncryptedOrUnsupported(
            "PDF is encrypted or password-protected".into(),
        ),
        LoadPdfError::Invalid => DocumentPreviewError::Parse("invalid PDF file".into()),
    })?;

    let pages = pdf.pages();
    let total_pages = pages.len();
    let limit = max_pages.min(MAX_PDF_PREVIEW_PAGES);
    let base_scale = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.5
    };

    let cache = RenderCache::new();
    let interp_settings = InterpreterSettings::default();
    let render_settings = RenderSettings::default();
    let mut images = Vec::with_capacity(total_pages.min(limit));

    for (page_index, page) in pages.iter().take(limit).enumerate() {
        let (w, h) = page.render_dimensions();
        if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
            return Err(DocumentPreviewError::Parse(format!(
                "invalid PDF page {} dimensions ({w}x{h})",
                page_index + 1
            )));
        }

        let eff_scale = (MAX_PDF_RENDER_DIM / w.max(h)).min(base_scale);
        if !eff_scale.is_finite()
            || eff_scale <= 0.0
            || (w * eff_scale) < 1.0
            || (h * eff_scale) < 1.0
        {
            return Err(DocumentPreviewError::Parse(format!(
                "PDF page {} scaled dimensions are invalid",
                page_index + 1
            )));
        }

        let pixmap = render(
            page,
            &cache,
            &interp_settings,
            &render_settings,
            &PixmapSettings {
                x_scale: eff_scale,
                y_scale: eff_scale,
                bg_color: WHITE,
            },
        );
        let width = u32::from(pixmap.width());
        let height = u32::from(pixmap.height());
        if width == 0 || height == 0 {
            return Err(DocumentPreviewError::Parse(format!(
                "PDF page {} rendered to empty image",
                page_index + 1
            )));
        }
        let rgba = pixmap.take_rgba8(ImageAlphaType::Alpha);
        images.push(DocumentPageImage {
            page_index,
            width,
            height,
            rgba,
        });
    }

    Ok((total_pages, images))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_minimal_pdf(page_count: usize, media_box: &str) -> Vec<u8> {
        let mut objs: Vec<String> = Vec::new();
        let page_refs: Vec<String> = (0..page_count)
            .map(|i| format!("{} 0 R", 4 + 2 * i))
            .collect();
        objs.push("<< /Type /Catalog /Pages 2 0 R >>".to_string());
        objs.push(format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            page_refs.join(" "),
            page_count
        ));
        objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string());

        for i in 0..page_count {
            let page_id = 4 + 2 * i;
            let content_id = page_id + 1;
            objs.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox {media_box} /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"
            ));
            let stream_body = format!("BT /F1 18 Tf 40 40 Td (Page {}) Tj ET", i + 1);
            objs.push(format!(
                "<< /Length {} >>\nstream\n{stream_body}\nendstream",
                stream_body.len()
            ));
        }

        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = Vec::with_capacity(objs.len() + 1);
        offsets.push(0usize);
        for (idx, body) in objs.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.push_str(&format!("{} 0 obj\n{body}\nendobj\n", idx + 1));
        }
        let xref_offset = pdf.len();
        pdf.push_str(&format!(
            "xref\n0 {}\n0000000000 65535 f \n",
            objs.len() + 1
        ));
        for off in offsets.iter().skip(1) {
            pdf.push_str(&format!("{off:010} 00000 n \n"));
        }
        pdf.push_str(&format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            objs.len() + 1
        ));
        pdf.into_bytes()
    }

    #[test]
    fn renders_capped_pages_and_clamps_dimensions() {
        let pdf = build_minimal_pdf(10, "[0 0 2400 1200]");
        let (total, images) = render_pdf_pages(&pdf, 20, 1.5).unwrap();
        assert_eq!(total, 10);
        assert_eq!(images.len(), MAX_PDF_PREVIEW_PAGES);
        for img in &images {
            assert!(img.width <= 1600 && img.height <= 1600);
            assert_eq!(img.rgba.len(), (img.width * img.height * 4) as usize);
        }
    }

    #[test]
    fn handles_zero_dimension_fallback_and_rejects_degenerate_aspect_ratio() {
        let zero_box_pdf = build_minimal_pdf(1, "[0 0 0 0]");
        let (total, images) = render_pdf_pages(&zero_box_pdf, 8, 1.5).unwrap();
        assert_eq!(total, 1);
        assert_eq!(images.len(), 1);
        assert!(images[0].width > 0 && images[0].height > 0);

        let degenerate_pdf = build_minimal_pdf(1, "[0 0 200000 10]");
        let err = render_pdf_pages(&degenerate_pdf, 8, 1.5).unwrap_err();
        assert!(matches!(err, DocumentPreviewError::Parse(_)));
    }
}
