//! Actions for opening, navigating, zooming, copying, downloading, and closing in-app document previews.

use std::sync::Arc;

use gpui::{App, AsyncApp, RenderImage};
use zalo_domain::model as domain;

use crate::AppRegistry;
use crate::actions::message_archive::copy_text;
use crate::media_cache::MediaCache;
use crate::media_decode::render_image_from_rgba;
use crate::runtime::{self, spawn_bg};
use crate::stores::doc_preview::{
    CachedDocumentPreview, CachedPdfPage, DocumentPreviewPhase, clamp_doc_zoom,
};
use crate::stores::types::ActiveModal;

/// Input descriptor for opening the in-app document preview modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenDocPreviewInput {
    pub title: String,
    pub url: String,
    pub local_path: Option<String>,
    pub declared_size: Option<u64>,
    pub cache_key: Option<String>,
}

fn derive_cache_key(uid: &str, input: &OpenDocPreviewInput) -> String {
    let uid = uid.trim();
    let base = if let Some(key) = input
        .cache_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        key.to_string()
    } else {
        let url = input.url.trim();
        let title = input.title.trim();
        if !url.is_empty() {
            format!("url:{url}|{title}")
        } else if let Some(local) = input
            .local_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            format!("file:{local}|{title}")
        } else {
            format!("title:{title}")
        }
    };
    if uid.is_empty() {
        base
    } else {
        format!("uid:{uid}|{base}")
    }
}

fn build_cached_document_preview(
    parsed: domain::ParsedDocument,
) -> Result<CachedDocumentPreview, domain::DocumentPreviewError> {
    match parsed {
        domain::ParsedDocument::Pdf {
            total_pages,
            pages,
            page_texts,
            truncated_pages,
        } => {
            let mut cached_pages = Vec::with_capacity(pages.len());
            for page in pages {
                let Some(image) = render_image_from_rgba(page.width, page.height, page.rgba) else {
                    return Err(domain::DocumentPreviewError::Parse(format!(
                        "failed to convert rendered PDF page {} to GPU image",
                        page.page_index + 1
                    )));
                };
                cached_pages.push(CachedPdfPage {
                    width: page.width,
                    height: page.height,
                    image,
                });
            }
            Ok(CachedDocumentPreview::Pdf {
                total_pages,
                pages: cached_pages,
                page_texts,
                truncated_pages,
            })
        }
        domain::ParsedDocument::Docx {
            blocks,
            plain_text,
            truncated,
        } => Ok(CachedDocumentPreview::Docx {
            blocks,
            plain_text,
            truncated,
        }),
        domain::ParsedDocument::Spreadsheet {
            sheets,
            truncated_sheets,
        } => Ok(CachedDocumentPreview::Spreadsheet {
            sheets,
            truncated_sheets,
        }),
        domain::ParsedDocument::Text {
            language,
            content,
            line_count,
            truncated,
        } => Ok(CachedDocumentPreview::Text {
            language,
            content,
            line_count,
            truncated,
        }),
        domain::ParsedDocument::Svg {
            width,
            height,
            rgba,
            source_text,
            truncated_source,
        } => {
            let Some(image) = render_image_from_rgba(width, height, rgba) else {
                return Err(domain::DocumentPreviewError::Parse(
                    "failed to convert rendered SVG to GPU image".into(),
                ));
            };
            Ok(CachedDocumentPreview::Svg {
                width,
                height,
                image,
                source_text,
                truncated_source,
            })
        }
    }
}

fn should_commit_overlay(overlay: &crate::stores::OverlayStore, req_seq: u64) -> bool {
    overlay.doc_preview.req_seq == req_seq
        && matches!(overlay.active_modal, Some(ActiveModal::DocumentPreview))
}

fn spawn_document_preview_load(
    reg: AppRegistry,
    source: domain::DocumentSource,
    req_seq: u64,
    cx: &mut App,
) {
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let source_bg = source.clone();
        let load_res = spawn_bg(async move {
            let parsed = engine.media().load_document_preview(source_bg).await?;
            tokio::task::spawn_blocking(move || build_cached_document_preview(parsed))
                .await
                .map_err(|e| {
                    domain::DocumentPreviewError::Parse(format!(
                        "document GPU image worker failed: {e}"
                    ))
                })?
        })
        .await;

        cx.update(|cx| {
            let mut drops: Vec<Arc<RenderImage>> = Vec::new();
            let guard_valid = guard.is_valid(reg.session.read(cx));

            if !guard_valid {
                if let Ok(Ok(ref doc)) = load_res {
                    doc.collect_render_images(&mut drops);
                }
                MediaCache::enqueue_external_drops_on_app(cx, drops);
                return;
            }

            reg.overlay.update(cx, |o, cx| {
                if !should_commit_overlay(o, req_seq) {
                    if let Ok(Ok(ref doc)) = load_res {
                        doc.collect_render_images(&mut drops);
                    }
                    return;
                }

                match load_res {
                    Ok(Ok(doc)) => {
                        let arc_doc = Arc::new(doc);
                        let evicted = o
                            .doc_preview
                            .cache
                            .insert(source.cache_key.clone(), Arc::clone(&arc_doc));
                        drops.extend(evicted);
                        o.doc_preview.phase = DocumentPreviewPhase::Ready(arc_doc);
                    }
                    Ok(Err(domain::DocumentPreviewError::TooLarge { size, .. })) => {
                        o.doc_preview.phase = DocumentPreviewPhase::TooLarge { size };
                    }
                    Ok(Err(err)) => {
                        o.doc_preview.phase = DocumentPreviewPhase::Error(err);
                    }
                    Err(join_err) => {
                        o.doc_preview.phase = DocumentPreviewPhase::Error(
                            domain::DocumentPreviewError::Parse(join_err.to_string()),
                        );
                    }
                }
                drops.extend(o.doc_preview.take_pending_drops());
                cx.notify();
            });

            MediaCache::enqueue_external_drops_on_app(cx, drops);
        });
    })
    .detach();
}

/// Open the in-app document preview modal for `input`, using the session cache when available.
pub fn open_document_preview(input: OpenDocPreviewInput, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }

    let kind = domain::DocumentKind::detect(&input.title, &input.url).or_else(|| {
        input
            .local_path
            .as_deref()
            .and_then(|lp| domain::DocumentKind::detect(lp, ""))
    });
    let Some(kind) = kind else {
        return;
    };

    let uid = reg.session.read(cx).my_uid.clone();
    let cache_key = derive_cache_key(&uid, &input);
    let local_path = input
        .local_path
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let source = domain::DocumentSource {
        cache_key,
        title: input.title,
        url: input.url,
        local_path,
        declared_size: input.declared_size,
        kind,
    };

    let mut drops = Vec::new();
    let dispatch_load: Option<(domain::DocumentSource, u64)> = reg.overlay.update(cx, |o, cx| {
        // Clear any priority 55/65 overlays (`active_menu`, `lightbox`, other modals) first.
        o.close_overlay_modals();

        let cached = o.doc_preview.cache.get(&source.cache_key);
        o.doc_preview.req_seq = o.doc_preview.req_seq.wrapping_add(1);
        let req_seq = o.doc_preview.req_seq;
        o.doc_preview.page_idx = 0;
        o.doc_preview.zoom = 1.0;
        o.doc_preview.sheet_idx = 0;
        o.doc_preview.text_mode = false;
        o.doc_preview.source = Some(source.clone());

        let result = if let Some(hit) = cached {
            o.doc_preview.phase = DocumentPreviewPhase::Ready(hit);
            None
        } else if let Some(size) = source
            .declared_size
            .filter(|&sz| sz > domain::MAX_PREVIEW_BYTES as u64)
        {
            o.doc_preview.phase = DocumentPreviewPhase::TooLarge { size };
            None
        } else {
            o.doc_preview.phase = DocumentPreviewPhase::Loading;
            Some((source, req_seq))
        };

        o.open_modal(ActiveModal::DocumentPreview);
        drops.extend(o.doc_preview.take_pending_drops());
        cx.notify();
        result
    });

    MediaCache::enqueue_external_drops_on_app(cx, drops);
    if let Some((src, req_seq)) = dispatch_load {
        spawn_document_preview_load(reg, src, req_seq, cx);
    }
}

/// Retry loading the active document preview after an error.
pub fn retry_document_preview(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }

    let mut drops = Vec::new();
    let dispatch: Option<(domain::DocumentSource, u64)> = reg.overlay.update(cx, |o, cx| {
        let src = o.doc_preview.source.clone()?;
        o.doc_preview.req_seq = o.doc_preview.req_seq.wrapping_add(1);
        let req_seq = o.doc_preview.req_seq;
        o.doc_preview.page_idx = 0;
        o.doc_preview.sheet_idx = 0;
        if let Some(size) = src
            .declared_size
            .filter(|&sz| sz > domain::MAX_PREVIEW_BYTES as u64)
        {
            o.doc_preview.phase = DocumentPreviewPhase::TooLarge { size };
            drops.extend(o.doc_preview.take_pending_drops());
            cx.notify();
            None
        } else {
            o.doc_preview.phase = DocumentPreviewPhase::Loading;
            drops.extend(o.doc_preview.take_pending_drops());
            cx.notify();
            Some((src, req_seq))
        }
    });

    MediaCache::enqueue_external_drops_on_app(cx, drops);
    if let Some((src, req_seq)) = dispatch {
        spawn_document_preview_load(reg, src, req_seq, cx);
    }
}

/// Close the document preview modal and release any uncached GPU textures.
pub fn close_document_preview(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let drops = reg.overlay.update(cx, |o, cx| {
        o.close_modal();
        let drops = o.doc_preview.take_pending_drops();
        cx.notify();
        drops
    });
    MediaCache::enqueue_external_drops_on_app(cx, drops);
}

/// Jump to a specific PDF page index (`0`-based), clamped to available rendered pages.
pub fn set_doc_page(page_idx: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.overlay.update(cx, |o, cx| {
        let max_idx = match &o.doc_preview.phase {
            DocumentPreviewPhase::Ready(doc) => match doc.as_ref() {
                CachedDocumentPreview::Pdf { pages, .. } => pages.len().saturating_sub(1),
                _ => 0,
            },
            _ => 0,
        };
        let next = page_idx.min(max_idx);
        if o.doc_preview.page_idx != next {
            o.doc_preview.page_idx = next;
            cx.notify();
        }
    });
}

/// Step the active PDF page index by `delta` (`-1` or `+1`), clamped to bounds.
pub fn step_doc_page(delta: isize, cx: &mut App) {
    let cur = AppRegistry::get(cx).overlay.read(cx).doc_preview.page_idx;
    let next = (cur as isize).saturating_add(delta).max(0) as usize;
    set_doc_page(next, cx);
}

/// Set the visual preview zoom (`0.5..=2.5`).
pub fn set_doc_zoom(zoom: f64, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let clamped = clamp_doc_zoom(zoom);
    reg.overlay.update(cx, |o, cx| {
        if (o.doc_preview.zoom - clamped).abs() > 0.001 {
            o.doc_preview.zoom = clamped;
            cx.notify();
        }
    });
}

/// Select a worksheet tab in a spreadsheet preview.
pub fn set_doc_sheet(sheet_idx: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.overlay.update(cx, |o, cx| {
        let max_idx = match &o.doc_preview.phase {
            DocumentPreviewPhase::Ready(doc) => match doc.as_ref() {
                CachedDocumentPreview::Spreadsheet { sheets, .. } => sheets.len().saturating_sub(1),
                _ => 0,
            },
            _ => 0,
        };
        let next = sheet_idx.min(max_idx);
        if o.doc_preview.sheet_idx != next {
            o.doc_preview.sheet_idx = next;
            cx.notify();
        }
    });
}

/// Toggle between visual rendering and extracted text/source mode (PDF / SVG).
pub fn toggle_doc_text_mode(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.overlay.update(cx, |o, cx| {
        o.doc_preview.text_mode = !o.doc_preview.text_mode;
        cx.notify();
    });
}

/// Copy available text content from the currently previewed document to the clipboard.
pub fn copy_doc_content(cx: &mut App) {
    let text_opt = {
        let ov = AppRegistry::get(cx).overlay.read(cx);
        match &ov.doc_preview.phase {
            DocumentPreviewPhase::Ready(doc) => {
                doc.extract_copy_text(ov.doc_preview.page_idx, ov.doc_preview.sheet_idx)
            }
            _ => None,
        }
    };
    if let Some(text) = text_opt {
        copy_text(&text, cx);
    }
}

/// Open the document locally if an openable path exists, otherwise trigger Save As download.
pub fn download_or_open_doc(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let Some(source) = reg.overlay.read(cx).doc_preview.source.clone() else {
        return;
    };
    let lang = reg.lang(cx);

    if let Some(lp) = source
        .local_path
        .as_deref()
        .map(str::trim)
        .filter(|p| runtime::is_openable_local(p))
    {
        if runtime::is_dangerous_executable_ext(std::path::Path::new(lp)) {
            runtime::reveal_in_folder(lp);
            reg.show_toast(
                zalo_domain::i18n::t(
                    lang,
                    "Đã mở thư mục chứa tệp (chặn thực thi trực tiếp)",
                    "Revealed in folder (direct execution blocked)",
                ),
                false,
                cx,
            );
        } else {
            runtime::open_local(lp);
        }
        return;
    }

    let trimmed_url = source.url.trim();
    if !trimmed_url.is_empty() {
        let saved_local = reg
            .chat
            .read(cx)
            .saved_files
            .get(trimmed_url)
            .cloned()
            .filter(|p| runtime::is_openable_local(p));
        if let Some(lp) = saved_local {
            if runtime::is_dangerous_executable_ext(std::path::Path::new(&lp)) {
                runtime::reveal_in_folder(&lp);
                reg.show_toast(
                    zalo_domain::i18n::t(
                        lang,
                        "Đã mở thư mục chứa tệp (chặn thực thi trực tiếp)",
                        "Revealed in folder (direct execution blocked)",
                    ),
                    false,
                    cx,
                );
            } else {
                runtime::open_local(&lp);
            }
            return;
        }
        crate::actions::media::download_file_save_as(trimmed_url.to_string(), source.title, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::SessionSnapshotGuard;
    use crate::stores::{OverlayStore, SessionStore};

    #[test]
    fn derive_cache_key_prefers_explicit_then_url_then_local_path_and_scopes_by_uid() {
        let explicit = OpenDocPreviewInput {
            title: "a.pdf".into(),
            url: "https://cdn.zdn.vn/a.pdf".into(),
            local_path: None,
            declared_size: None,
            cache_key: Some(" msg:123 ".into()),
        };
        assert_eq!(derive_cache_key("u1", &explicit), "uid:u1|msg:123");
        assert_ne!(
            derive_cache_key("u1", &explicit),
            derive_cache_key("u2", &explicit)
        );

        let by_url = OpenDocPreviewInput {
            cache_key: None,
            ..explicit.clone()
        };
        assert_eq!(
            derive_cache_key("u1", &by_url),
            "uid:u1|url:https://cdn.zdn.vn/a.pdf|a.pdf"
        );

        let by_local = OpenDocPreviewInput {
            title: "notes.txt".into(),
            url: String::new(),
            local_path: Some("/tmp/notes.txt".into()),
            declared_size: None,
            cache_key: None,
        };
        assert_eq!(
            derive_cache_key("u1", &by_local),
            "uid:u1|file:/tmp/notes.txt|notes.txt"
        );
    }

    #[test]
    fn should_commit_validates_session_guard_req_seq_and_modal() {
        let mut session = SessionStore::new(10);
        session.logged_in = true;
        session.my_uid = "user-1".into();
        let guard = SessionSnapshotGuard::from_store(&session);

        let mut overlay = OverlayStore::new();
        overlay.open_modal(ActiveModal::DocumentPreview);
        overlay.doc_preview.req_seq = 5;

        assert!(guard.is_valid(&session) && should_commit_overlay(&overlay, 5));
        assert!(!(guard.is_valid(&session) && should_commit_overlay(&overlay, 4)));

        // Switching modal invalidates commit.
        overlay.open_modal(ActiveModal::Sync);
        assert!(!(guard.is_valid(&session) && should_commit_overlay(&overlay, 6)));

        // Account switch / logout invalidates commit even if req_seq matches.
        overlay.open_modal(ActiveModal::DocumentPreview);
        overlay.doc_preview.req_seq = 7;
        session.session_gen = 11;
        assert!(!(guard.is_valid(&session) && should_commit_overlay(&overlay, 7)));
    }

    #[test]
    fn build_cached_document_preview_converts_pdf_and_svg_rgba() {
        let pdf = domain::ParsedDocument::Pdf {
            total_pages: 1,
            pages: vec![domain::DocumentPageImage {
                page_index: 0,
                width: 4,
                height: 4,
                rgba: vec![255u8; 4 * 4 * 4],
            }],
            page_texts: vec!["Hello PDF".into()],
            truncated_pages: false,
        };
        let cached_pdf = build_cached_document_preview(pdf).expect("pdf conversion succeeds");
        assert_eq!(
            cached_pdf.extract_copy_text(0, 0).as_deref(),
            Some("Hello PDF")
        );

        let svg = domain::ParsedDocument::Svg {
            width: 4,
            height: 4,
            rgba: vec![128u8; 4 * 4 * 4],
            source_text: "<svg/>".into(),
            truncated_source: false,
        };
        let cached_svg = build_cached_document_preview(svg).expect("svg conversion succeeds");
        assert_eq!(
            cached_svg.extract_copy_text(0, 0).as_deref(),
            Some("<svg/>")
        );
    }
}
