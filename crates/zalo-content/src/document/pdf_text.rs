//! Bounded PDF text extraction using `hayro_syntax` and `hayro_interpret`.

use hayro_interpret::font::GlyphRun;
use hayro_interpret::hayro_cmap::BfString;
use hayro_interpret::hayro_syntax::{LoadPdfError, Pdf};
use hayro_interpret::kurbo::{BezPath, Rect};
use hayro_interpret::{
    BlendMode, ClipPath, Context, Device, DrawMode, DrawProps, Image, ImageDrawProps,
    InterpreterCache, InterpreterSettings, SoftMask, TransformExt as _, interpret_page,
};
use zalo_domain::model::{DocumentPreviewError, MAX_PDF_TEXT_PAGES, MAX_TEXT_PREVIEW_CHARS};

/// Extract per-page Unicode text from a PDF up to `min(max_pages, MAX_PDF_TEXT_PAGES)`.
///
/// Returns `(total_pages, page_texts)`.
pub fn extract_pdf_text(
    bytes: &[u8],
    max_pages: usize,
) -> Result<(usize, Vec<String>), DocumentPreviewError> {
    let pdf = Pdf::new(bytes.to_vec()).map_err(|err| match err {
        LoadPdfError::Decryption(_) => DocumentPreviewError::EncryptedOrUnsupported(
            "PDF is encrypted or password-protected".into(),
        ),
        LoadPdfError::Invalid => DocumentPreviewError::Parse("invalid PDF file".into()),
    })?;

    let pages = pdf.pages();
    let total_pages = pages.len();
    let limit = max_pages.min(MAX_PDF_TEXT_PAGES);
    let cache = InterpreterCache::new();
    let settings = InterpreterSettings::default();
    let mut remaining_chars = MAX_TEXT_PREVIEW_CHARS;
    let mut page_texts = Vec::with_capacity(total_pages.min(limit));

    for page in pages.iter().take(limit) {
        if remaining_chars == 0 {
            page_texts.push(String::new());
            continue;
        }
        let (w, h) = page.render_dimensions();
        let target = if w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 {
            Rect::new(0.0, 0.0, f64::from(w), f64::from(h))
        } else {
            Rect::new(0.0, 0.0, 612.0, 792.0)
        };
        let transform = page.initial_transform(true).to_kurbo();
        let mut ctx = Context::new(transform, target, &cache, page.xref(), settings.clone());
        let mut device = TextCollectorDevice::new(remaining_chars);
        interpret_page(page, &mut ctx, &mut device);
        let text = device.text.trim().to_string();
        remaining_chars = remaining_chars.saturating_sub(text.len());
        page_texts.push(text);
    }

    Ok((total_pages, page_texts))
}

struct TextCollectorDevice {
    text: String,
    remaining_bytes: usize,
    last_baseline_y: Option<f64>,
}

impl TextCollectorDevice {
    fn new(remaining_bytes: usize) -> Self {
        Self {
            text: String::new(),
            remaining_bytes,
            last_baseline_y: None,
        }
    }

    fn push_bounded(&mut self, s: &str) {
        if self.remaining_bytes == 0 || s.is_empty() {
            return;
        }
        if s.len() <= self.remaining_bytes {
            self.text.push_str(s);
            self.remaining_bytes -= s.len();
        } else {
            let mut cut = self.remaining_bytes;
            while cut > 0 && !s.is_char_boundary(cut) {
                cut -= 1;
            }
            self.text.push_str(&s[..cut]);
            self.remaining_bytes = 0;
        }
    }
}

impl<'a> Device<'a> for TextCollectorDevice {
    fn draw_path(&mut self, _: &BezPath, _: DrawProps<'a>, _: &DrawMode) {}
    fn push_clip_path(&mut self, _: &ClipPath) {}
    fn push_transparency_group(
        &mut self,
        _: f32,
        _: Option<SoftMask<'a>>,
        _: BlendMode,
        _: bool,
        _: bool,
    ) {
    }
    fn draw_image(&mut self, _: Image<'a, '_>, _: ImageDrawProps<'a>) {}
    fn pop_clip(&mut self) {}
    fn pop_transparency_group(&mut self) {}

    fn draw_glyph_run(&mut self, glyph_run: &GlyphRun<'_, 'a>, props: DrawProps<'a>, _: &DrawMode) {
        if self.remaining_bytes == 0 {
            return;
        }
        for glyph in glyph_run.glyphs() {
            let full = props.transform * glyph.transform();
            let [_, _, _, d, _, ty] = full.as_coeffs();
            let line_threshold = (d.abs() * 350.0).max(2.5);
            if let Some(prev_y) = self.last_baseline_y
                && (ty - prev_y).abs() > line_threshold
                && !self.text.is_empty()
                && !self.text.ends_with('\n')
            {
                self.push_bounded("\n");
            }
            self.last_baseline_y = Some(ty);

            if let Some(unicode) = glyph.as_unicode() {
                match unicode {
                    BfString::Char(ch) => {
                        let mut buf = [0u8; 4];
                        self.push_bounded(ch.encode_utf8(&mut buf));
                    }
                    BfString::String(s) => {
                        self.push_bounded(&s);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn build_minimal_pdf(pages_text: &[&str]) -> Vec<u8> {
        // Objects:
        // 1: Catalog
        // 2: Pages
        // 3: Font (/F1 Helvetica)
        // For each page i:
        //   4 + 2*i: Page
        //   5 + 2*i: Content stream
        let mut objs: Vec<String> = Vec::new();
        let page_refs: Vec<String> = (0..pages_text.len())
            .map(|i| format!("{} 0 R", 4 + 2 * i))
            .collect();
        objs.push("<< /Type /Catalog /Pages 2 0 R >>".to_string());
        objs.push(format!(
            "<< /Type /Pages /Kids [{}] /Count {} >>",
            page_refs.join(" "),
            pages_text.len()
        ));
        objs.push("<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string());

        for (i, text) in pages_text.iter().enumerate() {
            let page_id = 4 + 2 * i;
            let content_id = page_id + 1;
            objs.push(format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 3 0 R >> >> /Contents {content_id} 0 R >>"
            ));
            let stream_body = format!("BT /F1 12 Tf 72 720 Td ({text}) Tj ET");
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
    fn extracts_text_from_multi_page_pdf_respecting_page_cap() {
        let pdf = build_minimal_pdf(&["Page One Hello", "Page Two World", "Page Three Skipped"]);
        let (total, texts) = extract_pdf_text(&pdf, 2).unwrap();
        assert_eq!(total, 3);
        assert_eq!(texts.len(), 2);
        assert!(texts[0].contains("Page One Hello"), "got: {:?}", texts[0]);
        assert!(texts[1].contains("Page Two World"), "got: {:?}", texts[1]);
    }

    #[test]
    fn rejects_invalid_pdf_bytes() {
        let err = extract_pdf_text(b"not a pdf", 8).unwrap_err();
        assert!(matches!(err, DocumentPreviewError::Parse(_)));
    }
}
