//! Session-scoped RAM and GPU texture cache for in-app document previews.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::RenderImage;
use zalo_domain::model as domain;

use crate::media_pools::render_image_bytes;

/// Maximum number of cached document preview entries per session.
pub const MAX_DOC_CACHE_ENTRIES: usize = 6;
/// Maximum byte budget for cached document previews per session (48 MiB).
pub const MAX_DOC_CACHE_BYTES: usize = 48 * 1024 * 1024;
/// Minimum zoom factor for document page / SVG previews.
pub const DOC_ZOOM_MIN: f64 = 0.5;
/// Maximum zoom factor for document page / SVG previews.
pub const DOC_ZOOM_MAX: f64 = 2.5;

/// Rasterized PDF page cached with its GPUI [`RenderImage`].
#[derive(Clone, Debug)]
pub struct CachedPdfPage {
    pub width: u32,
    pub height: u32,
    pub image: Arc<RenderImage>,
}

/// GPU-ready parsed document payload stored in the session RAM cache.
#[derive(Clone, Debug)]
pub enum CachedDocumentPreview {
    Pdf {
        total_pages: usize,
        pages: Vec<CachedPdfPage>,
        page_texts: Vec<String>,
        truncated_pages: bool,
    },
    Docx {
        blocks: Vec<domain::DocxBlock>,
        plain_text: String,
        truncated: bool,
    },
    Spreadsheet {
        sheets: Vec<domain::DocumentSheet>,
        truncated_sheets: bool,
    },
    Text {
        language: String,
        content: String,
        line_count: usize,
        truncated: bool,
    },
    Svg {
        width: u32,
        height: u32,
        image: Arc<RenderImage>,
        source_text: String,
        truncated_source: bool,
    },
}

impl CachedDocumentPreview {
    /// Collect all [`RenderImage`] handles owned by this preview so they can be
    /// released from GPUI's GPU texture atlas via `window.drop_image` / `cx.drop_image`.
    pub fn collect_render_images(&self, out: &mut Vec<Arc<RenderImage>>) {
        match self {
            Self::Pdf { pages, .. } => {
                for p in pages {
                    out.push(Arc::clone(&p.image));
                }
            }
            Self::Svg { image, .. } => {
                out.push(Arc::clone(image));
            }
            Self::Docx { .. } | Self::Spreadsheet { .. } | Self::Text { .. } => {}
        }
    }

    /// Approximate RAM + GPU pixel footprint used for cache eviction accounting.
    pub fn estimated_bytes(&self) -> usize {
        match self {
            Self::Pdf {
                pages, page_texts, ..
            } => {
                let img_bytes: usize = pages
                    .iter()
                    .map(|p| render_image_bytes(&p.image))
                    .fold(0usize, usize::saturating_add);
                let txt_bytes: usize = page_texts
                    .iter()
                    .map(String::len)
                    .fold(0usize, usize::saturating_add);
                img_bytes.saturating_add(txt_bytes).max(4096)
            }
            Self::Docx {
                blocks, plain_text, ..
            } => {
                let block_bytes: usize = blocks
                    .iter()
                    .map(docx_block_bytes)
                    .fold(0usize, usize::saturating_add);
                plain_text.len().saturating_add(block_bytes).max(4096)
            }
            Self::Spreadsheet { sheets, .. } => {
                let sheet_bytes: usize = sheets
                    .iter()
                    .map(|s| {
                        let cells: usize = s
                            .rows
                            .iter()
                            .flat_map(|r| r.iter())
                            .map(String::len)
                            .fold(0usize, usize::saturating_add);
                        s.name.len().saturating_add(cells)
                    })
                    .fold(0usize, usize::saturating_add);
                sheet_bytes.max(4096)
            }
            Self::Text {
                language, content, ..
            } => language.len().saturating_add(content.len()).max(4096),
            Self::Svg {
                image, source_text, ..
            } => render_image_bytes(image)
                .saturating_add(source_text.len())
                .max(4096),
        }
    }

    /// Extract copyable plain text for the active view context, if any text is available.
    pub fn extract_copy_text(&self, page_idx: usize, sheet_idx: usize) -> Option<String> {
        match self {
            Self::Pdf { page_texts, .. } => {
                if let Some(txt) = page_texts.get(page_idx).filter(|s| !s.trim().is_empty()) {
                    return Some(txt.clone());
                }
                let joined: Vec<&str> = page_texts
                    .iter()
                    .map(String::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .collect();
                if joined.is_empty() {
                    None
                } else {
                    Some(joined.join("\n\n"))
                }
            }
            Self::Docx { plain_text, .. } => {
                if plain_text.trim().is_empty() {
                    None
                } else {
                    Some(plain_text.clone())
                }
            }
            Self::Spreadsheet { sheets, .. } => {
                let sheet = sheets.get(sheet_idx).or_else(|| sheets.first())?;
                if sheet.rows.is_empty() {
                    return None;
                }
                let tsv = sheet
                    .rows
                    .iter()
                    .map(|row| row.join("\t"))
                    .collect::<Vec<_>>()
                    .join("\n");
                if tsv.trim().is_empty() {
                    None
                } else {
                    Some(tsv)
                }
            }
            Self::Text { content, .. } => {
                if content.is_empty() {
                    None
                } else {
                    Some(content.clone())
                }
            }
            Self::Svg { source_text, .. } => {
                if source_text.trim().is_empty() {
                    None
                } else {
                    Some(source_text.clone())
                }
            }
        }
    }
}

fn docx_block_bytes(block: &domain::DocxBlock) -> usize {
    match block {
        domain::DocxBlock::Heading { text, .. } => text.len(),
        domain::DocxBlock::Paragraph(runs) | domain::DocxBlock::ListItem { runs, .. } => runs
            .iter()
            .map(|r| r.text.len())
            .fold(0usize, usize::saturating_add),
        domain::DocxBlock::Table(rows) => rows
            .iter()
            .flat_map(|r| r.iter())
            .map(String::len)
            .fold(0usize, usize::saturating_add),
    }
}

#[derive(Clone, Debug)]
struct CacheEntry {
    doc: Arc<CachedDocumentPreview>,
    bytes: usize,
    last_tick: u64,
}

/// Session-only LRU cache for parsed/rasterized documents, owned inside [`crate::OverlayStore`].
#[derive(Debug, Default)]
pub struct DocumentPreviewCache {
    entries: HashMap<String, CacheEntry>,
    cur_bytes: usize,
    tick: u64,
}

impl DocumentPreviewCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn cur_bytes(&self) -> usize {
        self.cur_bytes
    }

    pub fn get(&mut self, key: &str) -> Option<Arc<CachedDocumentPreview>> {
        self.tick = self.tick.wrapping_add(1);
        let next_tick = self.tick;
        let entry = self.entries.get_mut(key)?;
        entry.last_tick = next_tick;
        Some(Arc::clone(&entry.doc))
    }

    /// Insert `doc` into the bounded LRU cache and return any [`RenderImage`]s evicted.
    ///
    /// If `doc.estimated_bytes() > MAX_DOC_CACHE_BYTES`, evicts older entries, returns their
    /// [`RenderImage`]s, and skips storing the oversized entry in the LRU map so it can still
    /// be displayed cleanly in [`DocumentPreviewSession::phase`] without exceeding cache caps.
    pub fn insert(
        &mut self,
        key: String,
        doc: Arc<CachedDocumentPreview>,
    ) -> Vec<Arc<RenderImage>> {
        let bytes = doc.estimated_bytes();
        let mut dropped = Vec::new();

        if bytes > MAX_DOC_CACHE_BYTES {
            dropped.extend(self.clear());
            return dropped;
        }

        self.tick = self.tick.wrapping_add(1);
        if let Some(old) = self.entries.insert(
            key.clone(),
            CacheEntry {
                doc,
                bytes,
                last_tick: self.tick,
            },
        ) {
            self.cur_bytes = self.cur_bytes.saturating_sub(old.bytes);
            old.doc.collect_render_images(&mut dropped);
        }
        self.cur_bytes = self.cur_bytes.saturating_add(bytes);

        self.evict_over_limit(&key, &mut dropped);
        dropped
    }

    fn evict_over_limit(&mut self, keep_key: &str, dropped: &mut Vec<Arc<RenderImage>>) {
        while self.entries.len() > MAX_DOC_CACHE_ENTRIES || self.cur_bytes > MAX_DOC_CACHE_BYTES {
            let oldest_key = self
                .entries
                .iter()
                .filter(|(k, _)| k.as_str() != keep_key)
                .min_by_key(|(_, entry)| entry.last_tick)
                .map(|(k, _)| k.clone());
            let Some(old_k) = oldest_key else {
                break;
            };
            if let Some(old) = self.entries.remove(&old_k) {
                self.cur_bytes = self.cur_bytes.saturating_sub(old.bytes);
                old.doc.collect_render_images(dropped);
            }
        }
    }

    /// Clear all cached documents and return every [`RenderImage`] for GPU atlas cleanup.
    pub fn clear(&mut self) -> Vec<Arc<RenderImage>> {
        let mut dropped = Vec::new();
        for (_, entry) in self.entries.drain() {
            entry.doc.collect_render_images(&mut dropped);
        }
        self.cur_bytes = 0;
        dropped
    }
}

/// Active display phase of the in-app document preview modal.
#[derive(Clone, Debug, Default)]
pub enum DocumentPreviewPhase {
    #[default]
    Idle,
    Loading,
    Ready(Arc<CachedDocumentPreview>),
    TooLarge {
        size: u64,
    },
    Error(domain::DocumentPreviewError),
}

/// Scoped session state for the active document preview modal and its session RAM cache.
#[derive(Debug)]
pub struct DocumentPreviewSession {
    pub req_seq: u64,
    pub source: Option<domain::DocumentSource>,
    pub phase: DocumentPreviewPhase,
    pub page_idx: usize,
    pub zoom: f64,
    pub sheet_idx: usize,
    pub text_mode: bool,
    pub cache: DocumentPreviewCache,
    pending_drops: Vec<Arc<RenderImage>>,
}

impl Default for DocumentPreviewSession {
    fn default() -> Self {
        Self::new()
    }
}

impl DocumentPreviewSession {
    pub fn new() -> Self {
        Self {
            req_seq: 0,
            source: None,
            phase: DocumentPreviewPhase::Idle,
            page_idx: 0,
            zoom: 1.0,
            sheet_idx: 0,
            text_mode: false,
            cache: DocumentPreviewCache::new(),
            pending_drops: Vec::new(),
        }
    }

    /// Close the active preview, advance `req_seq` to invalidate in-flight tasks, and queue
    /// any uncached `RenderImage`s (e.g. oversized entries) for GPU texture atlas release.
    pub fn close_active(&mut self) {
        self.req_seq = self.req_seq.wrapping_add(1);
        self.source = None;
        let prev_phase = std::mem::replace(&mut self.phase, DocumentPreviewPhase::Idle);
        if let DocumentPreviewPhase::Ready(doc) = prev_phase
            && Arc::strong_count(&doc) == 1
        {
            doc.collect_render_images(&mut self.pending_drops);
        }
        self.page_idx = 0;
        self.zoom = 1.0;
        self.sheet_idx = 0;
        self.text_mode = false;
    }

    /// Return `true` when uncached `RenderImage`s are queued for GPU atlas release.
    pub fn has_pending_drops(&self) -> bool {
        !self.pending_drops.is_empty()
    }

    /// Drain pending uncached `RenderImage` drops collected during `close_active`.
    pub fn take_pending_drops(&mut self) -> Vec<Arc<RenderImage>> {
        if self.pending_drops.is_empty() {
            Vec::new()
        } else {
            std::mem::take(&mut self.pending_drops)
        }
    }

    /// Clear the session cache and drain any pending uncached `RenderImage` drops.
    pub fn drain_cache_and_pending(&mut self) -> Vec<Arc<RenderImage>> {
        let mut drops = self.take_pending_drops();
        drops.extend(self.cache.clear());
        drops
    }

    /// Close active preview, clear the session cache, and return all `RenderImage`s to release.
    pub fn reset_and_drain(&mut self) -> Vec<Arc<RenderImage>> {
        self.close_active();
        self.drain_cache_and_pending()
    }
}

/// Clamp document zoom to `DOC_ZOOM_MIN..=DOC_ZOOM_MAX` rounded to two decimal places.
pub fn clamp_doc_zoom(zoom: f64) -> f64 {
    if !zoom.is_finite() {
        return 1.0;
    }
    let rounded = (zoom * 100.0).round() / 100.0;
    rounded.clamp(DOC_ZOOM_MIN, DOC_ZOOM_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media_decode::render_image_from_rgba;

    fn dummy_render_image(w: u32, h: u32) -> Arc<RenderImage> {
        let rgba = vec![255u8; (w as usize) * (h as usize) * 4];
        render_image_from_rgba(w, h, rgba).expect("valid rgba image")
    }

    fn pdf_preview(pages: usize, w: u32, h: u32) -> Arc<CachedDocumentPreview> {
        let page_vec = (0..pages)
            .map(|_| CachedPdfPage {
                width: w,
                height: h,
                image: dummy_render_image(w, h),
            })
            .collect();
        Arc::new(CachedDocumentPreview::Pdf {
            total_pages: pages,
            pages: page_vec,
            page_texts: vec!["page text".into(); pages],
            truncated_pages: false,
        })
    }

    #[test]
    fn cache_evicts_by_entry_count_and_collects_render_images() {
        let mut cache = DocumentPreviewCache::new();
        let mut all_dropped = Vec::new();

        for i in 0..(MAX_DOC_CACHE_ENTRIES + 2) {
            let doc = pdf_preview(1, 32, 32);
            let dropped = cache.insert(format!("doc-{i}"), doc);
            all_dropped.extend(dropped);
        }

        assert_eq!(cache.len(), MAX_DOC_CACHE_ENTRIES);
        assert_eq!(all_dropped.len(), 2);
        // `doc-0` and `doc-1` were evicted; `doc-2`..`doc-7` remain.
        assert!(cache.get("doc-0").is_none());
        assert!(cache.get("doc-1").is_none());
        assert!(cache.get("doc-2").is_some());
    }

    #[test]
    fn cache_evicts_by_byte_budget_and_skips_oversized_entry() {
        let mut cache = DocumentPreviewCache::new();
        // ~16 MiB SVG (2048 x 2048 x 4 = 16 MiB)
        let img16 = dummy_render_image(2048, 2048);
        let doc16_a = Arc::new(CachedDocumentPreview::Svg {
            width: 2048,
            height: 2048,
            image: img16.clone(),
            source_text: String::new(),
            truncated_source: false,
        });
        assert!(cache.insert("a".into(), doc16_a).is_empty());

        let doc16_b = Arc::new(CachedDocumentPreview::Svg {
            width: 2048,
            height: 2048,
            image: dummy_render_image(2048, 2048),
            source_text: String::new(),
            truncated_source: false,
        });
        assert!(cache.insert("b".into(), doc16_b).is_empty());

        let doc16_c = Arc::new(CachedDocumentPreview::Svg {
            width: 2048,
            height: 2048,
            image: dummy_render_image(2048, 2048),
            source_text: "<svg><!-- push past 48 MiB budget --></svg>".into(),
            truncated_source: false,
        });
        // 3 * 16 MiB + small text/overhead > 48 MiB -> evicts oldest ("a")
        let dropped_c = cache.insert("c".into(), doc16_c);
        assert_eq!(dropped_c.len(), 1);
        assert!(cache.get("a").is_none());
        assert!(cache.cur_bytes() <= MAX_DOC_CACHE_BYTES);

        // Oversized entry (> 48 MiB): 4 pages x 2048 x 2048 x 4 = 64 MiB
        let oversized = pdf_preview(4, 2048, 2048);
        assert!(oversized.estimated_bytes() > MAX_DOC_CACHE_BYTES);
        let dropped_over = cache.insert("oversized".into(), oversized);
        // Existing cached entries ("b", "c") are evicted and their images returned.
        assert_eq!(dropped_over.len(), 2);
        assert!(cache.is_empty());
        assert_eq!(cache.cur_bytes(), 0);
        assert!(cache.get("oversized").is_none());
    }

    #[test]
    fn close_active_advances_req_seq_and_queues_uncached_drops() {
        let mut sess = DocumentPreviewSession::new();
        let oversized = pdf_preview(4, 2048, 2048);
        sess.req_seq = 7;
        sess.source = Some(domain::DocumentSource {
            cache_key: "over".into(),
            title: "big.pdf".into(),
            url: String::new(),
            local_path: None,
            declared_size: None,
            kind: domain::DocumentKind::Pdf,
        });
        sess.phase = DocumentPreviewPhase::Ready(oversized);
        sess.page_idx = 2;
        sess.zoom = 1.75;
        sess.text_mode = true;

        sess.close_active();
        assert_eq!(sess.req_seq, 8);
        assert!(sess.source.is_none());
        assert!(matches!(sess.phase, DocumentPreviewPhase::Idle));
        assert_eq!(sess.page_idx, 0);
        assert!((sess.zoom - 1.0).abs() < f64::EPSILON);
        assert!(!sess.text_mode);

        let pending = sess.take_pending_drops();
        assert_eq!(pending.len(), 4);
        assert!(sess.take_pending_drops().is_empty());
    }

    #[test]
    fn cache_get_updates_lru_order_and_reset_and_drain_clears_all() {
        let mut cache = DocumentPreviewCache::new();
        for i in 0..MAX_DOC_CACHE_ENTRIES {
            assert!(
                cache
                    .insert(format!("doc-{i}"), pdf_preview(1, 16, 16))
                    .is_empty()
            );
        }
        // Touch `doc-0` so `doc-1` becomes the oldest entry.
        assert!(cache.get("doc-0").is_some());
        let dropped = cache.insert("doc-new".into(), pdf_preview(1, 16, 16));
        assert_eq!(dropped.len(), 1);
        assert!(cache.get("doc-0").is_some());
        assert!(cache.get("doc-1").is_none());

        let mut sess = DocumentPreviewSession::new();
        assert!(
            sess.cache
                .insert("k".into(), pdf_preview(2, 16, 16))
                .is_empty()
        );
        sess.phase = DocumentPreviewPhase::Ready(pdf_preview(1, 2048, 2048));
        let drained = sess.reset_and_drain();
        // 1 image from uncached oversized/active Ready phase + 2 images from cache.
        assert_eq!(drained.len(), 3);
        assert!(sess.cache.is_empty());
        assert!(matches!(sess.phase, DocumentPreviewPhase::Idle));
    }

    #[test]
    fn clamp_doc_zoom_and_extract_copy_text_cover_all_variants() {
        assert!((clamp_doc_zoom(f64::NAN) - 1.0).abs() < f64::EPSILON);
        assert!((clamp_doc_zoom(f64::INFINITY) - 1.0).abs() < f64::EPSILON);
        assert!((clamp_doc_zoom(0.1) - DOC_ZOOM_MIN).abs() < f64::EPSILON);
        assert!((clamp_doc_zoom(9.9) - DOC_ZOOM_MAX).abs() < f64::EPSILON);
        assert!((clamp_doc_zoom(1.337) - 1.34).abs() < f64::EPSILON);

        let pdf = CachedDocumentPreview::Pdf {
            total_pages: 2,
            pages: vec![],
            page_texts: vec![String::new(), "Page two text".into()],
            truncated_pages: false,
        };
        // Empty current page falls back to non-empty pages.
        assert_eq!(
            pdf.extract_copy_text(0, 0).as_deref(),
            Some("Page two text")
        );
        assert_eq!(
            pdf.extract_copy_text(1, 0).as_deref(),
            Some("Page two text")
        );

        let docx = CachedDocumentPreview::Docx {
            blocks: vec![],
            plain_text: "Docx body".into(),
            truncated: false,
        };
        assert_eq!(docx.extract_copy_text(0, 0).as_deref(), Some("Docx body"));

        let sheet = CachedDocumentPreview::Spreadsheet {
            sheets: vec![
                domain::DocumentSheet {
                    name: "S1".into(),
                    rows: vec![vec!["a".into(), "b".into()]],
                    total_rows: 1,
                    total_cols: 2,
                    truncated_rows: false,
                    truncated_cols: false,
                },
                domain::DocumentSheet {
                    name: "S2".into(),
                    rows: vec![vec!["x".into(), "y".into()]],
                    total_rows: 1,
                    total_cols: 2,
                    truncated_rows: false,
                    truncated_cols: false,
                },
            ],
            truncated_sheets: false,
        };
        assert_eq!(sheet.extract_copy_text(0, 1).as_deref(), Some("x\ty"));

        let txt = CachedDocumentPreview::Text {
            language: "rust".into(),
            content: "let x = 1;".into(),
            line_count: 1,
            truncated: false,
        };
        assert_eq!(txt.extract_copy_text(0, 0).as_deref(), Some("let x = 1;"));
    }
}
