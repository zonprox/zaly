//! Muối Mineral in-app document preview modal (`DocumentPreviewModalView`).

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, FocusHandle, Focusable, FontWeight, KeyDownEvent, MouseButton,
    SharedString, Subscription, Window, div, px,
};
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{
    ActiveModal, AppRegistry, CachedDocumentPreview, DOC_ZOOM_MAX, DOC_ZOOM_MIN,
    DocumentPreviewPhase, actions, media_cache::MediaCache, runtime,
};

use crate::design::format::{fmt_size, format_middle_truncated_filename};
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::modal_frame::{action_btn, icon_btn, modal_backdrop};
use crate::design::theme::{Palette, palette_of};
use crate::design::tokens::{Elevation, Radius};

use super::doc_preview_body::{DocBodyProps, render_doc_preview_body};

const DOC_ZOOM_STEP: f64 = 0.25;

/// Scoped GPUI view rendering the in-app document preview modal.
pub struct DocumentPreviewModalView {
    focus_handle: FocusHandle,
    was_open: bool,
    _subs: Vec<Subscription>,
}

impl Focusable for DocumentPreviewModalView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl DocumentPreviewModalView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let focus_handle = cx.focus_handle();
        let sub_ov = cx.observe(&reg.overlay, |this, overlay, cx| {
            let (open, has_drops) = {
                let ov = overlay.read(cx);
                (
                    matches!(ov.active_modal, Some(ActiveModal::DocumentPreview)),
                    ov.doc_preview.has_pending_drops(),
                )
            };
            if !open {
                this.was_open = false;
            }
            if has_drops {
                let drops = overlay.update(cx, |o, _| o.doc_preview.take_pending_drops());
                MediaCache::enqueue_external_drops_on_app(cx, drops);
            }
            cx.notify();
        });
        let sub_settings = cx.observe(&reg.settings, |_, _, cx| {
            if matches!(
                AppRegistry::get(cx).overlay.read(cx).active_modal,
                Some(ActiveModal::DocumentPreview)
            ) {
                cx.notify();
            }
        });
        let sub_chat = cx.observe(&reg.chat, |_, _, cx| {
            if matches!(
                AppRegistry::get(cx).overlay.read(cx).active_modal,
                Some(ActiveModal::DocumentPreview)
            ) {
                cx.notify();
            }
        });
        Self {
            focus_handle,
            was_open: false,
            _subs: vec![sub_ov, sub_settings, sub_chat],
        }
    }

    fn handle_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        let key = ev.keystroke.key.as_str();
        let ch = ev.keystroke.key_char.as_deref().unwrap_or("");
        let ctrl_or_cmd = ev.keystroke.modifiers.control || ev.keystroke.modifiers.platform;

        match key {
            "escape" => {
                cx.stop_propagation();
                actions::doc_preview::close_document_preview(cx);
            }
            "left" | "pageup" => {
                cx.stop_propagation();
                actions::doc_preview::step_doc_page(-1, cx);
            }
            "right" | "pagedown" => {
                cx.stop_propagation();
                actions::doc_preview::step_doc_page(1, cx);
            }
            "+" | "=" => {
                cx.stop_propagation();
                let z = AppRegistry::get(cx).overlay.read(cx).doc_preview.zoom;
                actions::doc_preview::set_doc_zoom(z + DOC_ZOOM_STEP, cx);
            }
            "-" | "_" => {
                cx.stop_propagation();
                let z = AppRegistry::get(cx).overlay.read(cx).doc_preview.zoom;
                actions::doc_preview::set_doc_zoom(z - DOC_ZOOM_STEP, cx);
            }
            "0" => {
                cx.stop_propagation();
                actions::doc_preview::set_doc_zoom(1.0, cx);
            }
            "c" | "C" if ctrl_or_cmd => {
                cx.stop_propagation();
                actions::doc_preview::copy_doc_content(cx);
            }
            _ => match ch {
                "+" | "=" => {
                    cx.stop_propagation();
                    let z = AppRegistry::get(cx).overlay.read(cx).doc_preview.zoom;
                    actions::doc_preview::set_doc_zoom(z + DOC_ZOOM_STEP, cx);
                }
                "-" | "_" => {
                    cx.stop_propagation();
                    let z = AppRegistry::get(cx).overlay.read(cx).doc_preview.zoom;
                    actions::doc_preview::set_doc_zoom(z - DOC_ZOOM_STEP, cx);
                }
                "0" => {
                    cx.stop_propagation();
                    actions::doc_preview::set_doc_zoom(1.0, cx);
                }
                _ => {}
            },
        }
    }
}

impl Render for DocumentPreviewModalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (
            lang,
            pal,
            active_is_doc,
            source_opt,
            phase,
            page_idx,
            zoom,
            sheet_idx,
            text_mode,
            saved_local_opt,
        ) = {
            let reg = AppRegistry::get(cx);
            let s = reg.settings.read(cx);
            let ov = reg.overlay.read(cx);
            let saved_local = ov
                .doc_preview
                .source
                .as_ref()
                .map(|src| src.url.trim())
                .filter(|u| !u.is_empty())
                .and_then(|u| reg.chat.read(cx).saved_files.get(u).cloned());
            (
                s.lang(),
                palette_of(s),
                matches!(ov.active_modal, Some(ActiveModal::DocumentPreview)),
                ov.doc_preview.source.clone(),
                ov.doc_preview.phase.clone(),
                ov.doc_preview.page_idx,
                ov.doc_preview.zoom,
                ov.doc_preview.sheet_idx,
                ov.doc_preview.text_mode,
                saved_local,
            )
        };

        let Some(source) = (if active_is_doc { source_opt } else { None }) else {
            self.was_open = false;
            return div().into_any_element();
        };

        if !self.was_open {
            self.was_open = true;
            window.focus(&self.focus_handle, cx);
        }

        let is_local = source
            .local_path
            .as_deref()
            .is_some_and(runtime::is_openable_local)
            || saved_local_opt
                .as_deref()
                .is_some_and(runtime::is_openable_local);
        let has_download_or_open = is_local || !source.url.trim().is_empty();

        let can_copy = match &phase {
            DocumentPreviewPhase::Ready(doc) => {
                doc.extract_copy_text(page_idx, sheet_idx).is_some()
            }
            _ => false,
        };

        let vp = window.viewport_size();
        let modal_w = (f32::from(vp.width) - 48.0).clamp(480.0, 1080.0);
        let modal_h = (f32::from(vp.height) - 48.0).clamp(360.0, 820.0);

        let header = render_doc_header(
            &source,
            &phase,
            can_copy,
            has_download_or_open,
            is_local,
            lang,
            pal,
        );

        let toolbar = match &phase {
            DocumentPreviewPhase::Ready(doc) => render_doc_toolbar(
                doc.as_ref(),
                page_idx,
                zoom,
                sheet_idx,
                text_mode,
                lang,
                pal,
            ),
            _ => None,
        };

        let body = render_doc_preview_body(
            DocBodyProps {
                phase: &phase,
                page_idx,
                zoom,
                sheet_idx,
                text_mode,
                has_download_or_open,
                is_local,
                stage_w: modal_w,
                lang,
                pal,
            },
            cx,
        );

        let card = div()
            .w(px(modal_w))
            .h(px(modal_h))
            .rounded(px(Radius::SHEET))
            .bg(pal.popover_bg)
            .border_1()
            .border_color(pal.border_strong)
            .shadow(Elevation::sheet(pal.is_dark))
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(header)
            .when_some(toolbar, |el, bar| el.child(bar))
            .child(body);

        let backdrop = modal_backdrop(
            "doc-preview-backdrop",
            pal,
            |_, cx| actions::doc_preview::close_document_preview(cx),
            card,
        );

        div()
            .id("doc-preview-modal-root")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .absolute()
            .inset_0()
            .child(backdrop)
            .into_any_element()
    }
}

fn render_doc_header(
    source: &domain::DocumentSource,
    phase: &DocumentPreviewPhase,
    can_copy: bool,
    has_download_or_open: bool,
    is_local: bool,
    lang: Lang,
    pal: Palette,
) -> AnyElement {
    let badge_label = match phase {
        DocumentPreviewPhase::Ready(doc) => match doc.as_ref() {
            CachedDocumentPreview::Text { language, .. } if !language.is_empty() => {
                language.to_ascii_uppercase()
            }
            _ => source.kind.badge_label().to_string(),
        },
        _ => source.kind.badge_label().to_string(),
    };

    let size_label = source
        .declared_size
        .and_then(|s| i64::try_from(s).ok())
        .map(fmt_size)
        .filter(|s| !s.is_empty());

    let title_display = if source.title.trim().is_empty() {
        t(lang, "Xem trước tài liệu", "Document preview").to_string()
    } else {
        format_middle_truncated_filename(&source.title, 56)
    };

    let mut right_controls = div().flex().items_center().gap(px(6.0)).flex_shrink_0();
    if can_copy {
        right_controls = right_controls.child(action_btn(
            "doc-prev-copy",
            t(lang, "Sao chép", "Copy"),
            false,
            false,
            pal,
            |_, cx| actions::doc_preview::copy_doc_content(cx),
        ));
    }
    if has_download_or_open {
        let open_lbl = if is_local {
            t(lang, "Mở ngoài", "Open")
        } else {
            t(lang, "Tải về", "Download")
        };
        right_controls = right_controls.child(action_btn(
            "doc-prev-open-dl",
            open_lbl,
            true,
            false,
            pal,
            |_, cx| actions::doc_preview::download_or_open_doc(cx),
        ));
    }
    right_controls = right_controls.child(icon_btn(
        "doc-prev-close",
        IconKind::Close,
        16.0,
        false,
        pal,
        |_, cx| actions::doc_preview::close_document_preview(cx),
    ));

    div()
        .flex_shrink_0()
        .w_full()
        .px(px(16.0))
        .py(px(12.0))
        .border_b_1()
        .border_color(pal.border)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .flex_shrink_0()
                        .px(px(8.0))
                        .py(px(3.5))
                        .rounded(px(Radius::SM))
                        .bg(pal.accent_soft)
                        .border_1()
                        .border_color(pal.accent_border())
                        .text_size(pal.fs(11.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.accent_fg)
                        .child(badge_label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .child(
                            div()
                                .text_size(pal.fs(14.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .truncate()
                                .child(title_display),
                        )
                        .when_some(size_label, |el, sz| {
                            el.child(
                                div()
                                    .text_size(pal.fs(12.0))
                                    .text_color(pal.muted)
                                    .child(sz),
                            )
                        }),
                ),
        )
        .child(right_controls)
        .into_any_element()
}

fn render_doc_toolbar(
    doc: &CachedDocumentPreview,
    page_idx: usize,
    zoom: f64,
    sheet_idx: usize,
    text_mode: bool,
    lang: Lang,
    pal: Palette,
) -> Option<AnyElement> {
    match doc {
        CachedDocumentPreview::Pdf {
            total_pages,
            pages,
            truncated_pages,
            ..
        } => {
            let shown_pages = pages.len();
            let cur_page = page_idx.min(shown_pages.saturating_sub(1)) + 1;
            let can_prev = !text_mode && page_idx > 0;
            let can_next = !text_mode && page_idx + 1 < shown_pages;

            let mut left = div().flex().items_center().gap(px(8.0));
            if !text_mode && shown_pages > 0 {
                left = left
                    .child(toolbar_icon_btn(
                        "doc-pdf-prev",
                        IconKind::ChevronLeft,
                        t(lang, "Trang trước", "Previous Page"),
                        can_prev,
                        pal,
                        |_, cx| actions::doc_preview::step_doc_page(-1, cx),
                    ))
                    .child(
                        div()
                            .px(px(8.0))
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text)
                            .child(format!("{cur_page} / {shown_pages}")),
                    )
                    .child(toolbar_icon_btn(
                        "doc-pdf-next",
                        IconKind::ChevronRight,
                        t(lang, "Trang sau", "Next Page"),
                        can_next,
                        pal,
                        |_, cx| actions::doc_preview::step_doc_page(1, cx),
                    ));
            }
            if *truncated_pages {
                let notice = if lang.is_en() {
                    format!("Showing first {shown_pages} of {total_pages} pages")
                } else {
                    format!("Hiển thị {shown_pages}/{total_pages} trang đầu")
                };
                left = left.child(truncation_chip(notice, pal));
            }

            let mut right = div().flex().items_center().gap(px(6.0));
            if !text_mode {
                right = right.child(render_zoom_controls(zoom, lang, pal));
            }
            right = right.child(mode_toggle_btn(
                "doc-pdf-mode",
                text_mode,
                t(lang, "Văn bản", "Text"),
                t(lang, "Trang xem", "Pages"),
                pal,
            ));

            Some(toolbar_shell(left, right, pal))
        }

        CachedDocumentPreview::Spreadsheet {
            sheets,
            truncated_sheets,
        } => {
            let mut tabs = div()
                .id("doc-sheet-tabs")
                .flex_1()
                .min_w(px(0.0))
                .overflow_x_scroll()
                .flex()
                .items_center()
                .gap(px(6.0));

            for (idx, sh) in sheets.iter().enumerate() {
                let active = idx == sheet_idx;
                tabs = tabs.child(
                    div()
                        .id(SharedString::from(format!("doc-sheet-tab-{idx}")))
                        .flex_shrink_0()
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(Radius::SM))
                        .bg(if active {
                            pal.accent_soft
                        } else {
                            pal.surface2
                        })
                        .border_1()
                        .border_color(if active {
                            pal.accent_border_strong()
                        } else {
                            pal.border
                        })
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if active { pal.accent_fg } else { pal.text2 })
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(if active {
                                pal.accent_soft
                            } else {
                                pal.surface3
                            })
                        })
                        .on_click(move |_, _, cx| {
                            actions::doc_preview::set_doc_sheet(idx, cx);
                        })
                        .child(sh.name.clone()),
                );
            }

            let mut right = div().flex().items_center().gap(px(6.0)).flex_shrink_0();
            if let Some(active_sh) = sheets.get(sheet_idx).or_else(|| sheets.first())
                && (*truncated_sheets || active_sh.truncated_rows || active_sh.truncated_cols)
            {
                let shown_r = active_sh.rows.len();
                let shown_c = active_sh.rows.iter().map(Vec::len).max().unwrap_or(0);
                let msg = if lang.is_en() {
                    format!(
                        "Truncated to {shown_r}×{shown_c} (full {}×{})",
                        active_sh.total_rows, active_sh.total_cols
                    )
                } else {
                    format!(
                        "Giới hạn {shown_r}×{shown_c} (gốc {}×{})",
                        active_sh.total_rows, active_sh.total_cols
                    )
                };
                right = right.child(truncation_chip(msg, pal));
            }

            Some(toolbar_shell(tabs, right, pal))
        }

        CachedDocumentPreview::Docx { truncated, .. } => {
            if !*truncated {
                return None;
            }
            let notice = t(
                lang,
                "Nội dung dài đã được rút gọn để xem trước nhanh",
                "Long document truncated for fast preview",
            )
            .to_string();
            Some(toolbar_shell(
                truncation_chip(notice, pal),
                div().into_any_element(),
                pal,
            ))
        }

        CachedDocumentPreview::Text {
            language,
            line_count,
            truncated,
            ..
        } => {
            let line_lbl = if lang.is_en() {
                format!("{line_count} lines")
            } else {
                format!("{line_count} dòng")
            };
            let mut left = div().flex().items_center().gap(px(8.0)).child(
                div()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.muted)
                    .child(format!("{} · {line_lbl}", language.to_ascii_uppercase())),
            );
            if *truncated {
                left = left.child(truncation_chip(
                    t(
                        lang,
                        "Đã rút gọn (giới hạn 256 KiB / 4.000 dòng)",
                        "Truncated (256 KiB / 4,000 lines cap)",
                    )
                    .to_string(),
                    pal,
                ));
            }
            Some(toolbar_shell(left, div().into_any_element(), pal))
        }

        CachedDocumentPreview::Svg {
            truncated_source, ..
        } => {
            let left = if text_mode && *truncated_source {
                truncation_chip(
                    t(lang, "Mã nguồn SVG đã được rút gọn", "SVG source truncated").to_string(),
                    pal,
                )
            } else {
                div().into_any_element()
            };

            let mut right = div().flex().items_center().gap(px(6.0));
            if !text_mode {
                right = right.child(render_zoom_controls(zoom, lang, pal));
            }
            right = right.child(mode_toggle_btn(
                "doc-svg-mode",
                text_mode,
                t(lang, "Mã nguồn", "Source"),
                t(lang, "Hình ảnh", "Preview"),
                pal,
            ));

            Some(toolbar_shell(left, right, pal))
        }
    }
}

fn toolbar_shell(left: impl IntoElement, right: impl IntoElement, pal: Palette) -> AnyElement {
    div()
        .flex_shrink_0()
        .w_full()
        .px(px(16.0))
        .py(px(8.0))
        .bg(pal.surface)
        .border_b_1()
        .border_color(pal.border)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(left)
        .child(right)
        .into_any_element()
}

fn toolbar_icon_btn(
    id: impl Into<gpui::ElementId>,
    kind: IconKind,
    tip: &'static str,
    enabled: bool,
    pal: Palette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .size(px(28.0))
        .rounded(px(Radius::SM))
        .bg(pal.surface2)
        .border_1()
        .border_color(pal.border)
        .flex()
        .items_center()
        .justify_center()
        .opacity(if enabled { 1.0 } else { 0.40 })
        .when(enabled, |el| {
            el.cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .tooltip(move |w, cx| Tooltip::new(tip).build(w, cx))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    on_click(w, cx);
                })
        })
        .child(icon(kind, 15.0, pal.text))
        .into_any_element()
}

fn render_zoom_controls(zoom: f64, lang: Lang, pal: Palette) -> AnyElement {
    let pct = (zoom * 100.0).round() as i32;
    let can_out = zoom > DOC_ZOOM_MIN + 0.01;
    let can_in = zoom < DOC_ZOOM_MAX - 0.01;

    div()
        .flex()
        .items_center()
        .gap(px(4.0))
        .child(toolbar_icon_btn(
            "doc-zoom-out",
            IconKind::ZoomOut,
            t(lang, "Thu nhỏ (-)", "Zoom Out (-)"),
            can_out,
            pal,
            move |_, cx| actions::doc_preview::set_doc_zoom(zoom - DOC_ZOOM_STEP, cx),
        ))
        .child(
            div()
                .id("doc-zoom-reset")
                .h(px(28.0))
                .px(px(8.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .justify_center()
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.text)
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .tooltip(move |w, cx| {
                    Tooltip::new(t(lang, "Đặt lại 100% (0)", "Reset 100% (0)")).build(w, cx)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| {
                    cx.stop_propagation();
                    actions::doc_preview::set_doc_zoom(1.0, cx);
                })
                .child(format!("{pct}%")),
        )
        .child(toolbar_icon_btn(
            "doc-zoom-in",
            IconKind::ZoomIn,
            t(lang, "Phóng to (+)", "Zoom in (+)"),
            can_in,
            pal,
            move |_, cx| actions::doc_preview::set_doc_zoom(zoom + DOC_ZOOM_STEP, cx),
        ))
        .into_any_element()
}

fn mode_toggle_btn(
    id: impl Into<gpui::ElementId>,
    text_mode: bool,
    text_label: &'static str,
    visual_label: &'static str,
    pal: Palette,
) -> AnyElement {
    let label = if text_mode { visual_label } else { text_label };
    div()
        .id(id)
        .h(px(28.0))
        .px(px(10.0))
        .rounded(px(Radius::SM))
        .bg(if text_mode {
            pal.accent_soft
        } else {
            pal.surface2
        })
        .border_1()
        .border_color(if text_mode {
            pal.accent_border_strong()
        } else {
            pal.border
        })
        .flex()
        .items_center()
        .justify_center()
        .text_size(pal.fs(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(if text_mode { pal.accent_fg } else { pal.text })
        .cursor_pointer()
        .hover(move |s| {
            s.bg(if text_mode {
                pal.accent_hover()
            } else {
                pal.surface3
            })
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(|_, _, cx| {
            cx.stop_propagation();
            actions::doc_preview::toggle_doc_text_mode(cx);
        })
        .child(label)
        .into_any_element()
}

fn truncation_chip(text: String, pal: Palette) -> AnyElement {
    div()
        .px(px(8.0))
        .py(px(3.5))
        .rounded(px(Radius::SM))
        .bg(pal.amber_alpha(if pal.is_dark { 0.14 } else { 0.12 }))
        .border_1()
        .border_color(pal.amber_alpha(0.32))
        .text_size(pal.fs(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(pal.amber)
        .child(text)
        .into_any_element()
}
