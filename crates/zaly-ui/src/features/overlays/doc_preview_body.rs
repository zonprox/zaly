//! Body renderers for [`super::doc_preview::DocumentPreviewModalView`] covering
//! `Loading`, `TooLarge`, `Error`, and `Ready` states (PDF, DOCX, Spreadsheet, Text, SVG).

use std::ops::Range;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, FontStyle, FontWeight, HighlightStyle, ImageSource, ObjectFit, SharedString,
    StyledText, UnderlineStyle, div, img, px,
};
use gpui_component::ActiveTheme as _;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{CachedDocumentPreview, DocumentPreviewPhase, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::modal_frame::action_btn;
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

pub(super) struct DocBodyProps<'a> {
    pub phase: &'a DocumentPreviewPhase,
    pub page_idx: usize,
    pub zoom: f64,
    pub sheet_idx: usize,
    pub text_mode: bool,
    pub has_download_or_open: bool,
    pub is_local: bool,
    pub stage_w: f32,
    pub lang: Lang,
    pub pal: Palette,
}

pub(super) fn render_doc_preview_body(props: DocBodyProps<'_>, cx: &App) -> AnyElement {
    let pal = props.pal;
    let lang = props.lang;

    match props.phase {
        DocumentPreviewPhase::Idle | DocumentPreviewPhase::Loading => div()
            .flex_1()
            .w_full()
            .min_h(px(260.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .p(px(24.0))
            .child(
                div()
                    .size(px(48.0))
                    .rounded(px(Radius::PANEL))
                    .bg(pal.accent_soft)
                    .border_1()
                    .border_color(pal.accent_border())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(IconKind::Sync, 22.0, pal.accent_fg)),
            )
            .child(
                div()
                    .text_size(pal.fs(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.text)
                    .child(t(
                        lang,
                        "Đang tải và xử lý tài liệu…",
                        "Loading and rendering document…",
                    )),
            )
            .child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                lang,
                "Tài liệu được xử lý an toàn trong bộ nhớ tạm",
                "Processed securely in memory without writing temp files",
            )))
            .into_any_element(),

        DocumentPreviewPhase::TooLarge { size } => {
            let err = domain::DocumentPreviewError::TooLarge {
                size: *size,
                limit: domain::MAX_PREVIEW_BYTES,
            };
            render_error_state(ErrorStateProps {
                ico: IconKind::File,
                tint: pal.amber,
                heading: t(
                    lang,
                    "Tệp vượt quá giới hạn xem trước",
                    "File exceeds preview size limit",
                ),
                detail: err.localized(lang),
                allow_retry: false,
                has_download_or_open: props.has_download_or_open,
                is_local: props.is_local,
                lang,
                pal,
            })
        }

        DocumentPreviewPhase::Error(err) => {
            let is_expired = matches!(err, domain::DocumentPreviewError::Expired);
            render_error_state(ErrorStateProps {
                ico: IconKind::Info,
                tint: pal.danger_fg,
                heading: t(
                    lang,
                    "Không thể xem trước tài liệu",
                    "Unable to preview document",
                ),
                detail: err.localized(lang),
                allow_retry: !is_expired,
                has_download_or_open: if is_expired {
                    props.is_local
                } else {
                    props.has_download_or_open
                },
                is_local: props.is_local,
                lang,
                pal,
            })
        }

        DocumentPreviewPhase::Ready(doc) => match doc.as_ref() {
            CachedDocumentPreview::Pdf {
                pages, page_texts, ..
            } => {
                if props.text_mode {
                    let txt = page_texts
                        .get(props.page_idx)
                        .map(String::as_str)
                        .unwrap_or("");
                    render_pdf_text_view(txt, lang, pal, cx)
                } else {
                    render_pdf_visual_view(
                        pages,
                        props.page_idx,
                        props.zoom,
                        props.stage_w,
                        lang,
                        pal,
                    )
                }
            }
            CachedDocumentPreview::Docx { blocks, .. } => render_docx_view(blocks, lang, pal),
            CachedDocumentPreview::Spreadsheet { sheets, .. } => {
                render_spreadsheet_view(sheets, props.sheet_idx, lang, pal)
            }
            CachedDocumentPreview::Text { content, .. } => {
                render_code_lines_view(content, lang, pal, cx)
            }
            CachedDocumentPreview::Svg {
                width,
                height,
                image,
                source_text,
                ..
            } => {
                if props.text_mode {
                    render_code_lines_view(source_text, lang, pal, cx)
                } else {
                    render_svg_visual_view(
                        *width,
                        *height,
                        image.clone(),
                        props.zoom,
                        props.stage_w,
                        pal,
                    )
                }
            }
        },
    }
}

struct ErrorStateProps {
    ico: IconKind,
    tint: gpui::Hsla,
    heading: &'static str,
    detail: String,
    allow_retry: bool,
    has_download_or_open: bool,
    is_local: bool,
    lang: Lang,
    pal: Palette,
}

fn render_error_state(props: ErrorStateProps) -> AnyElement {
    let ErrorStateProps {
        ico,
        tint,
        heading,
        detail,
        allow_retry,
        has_download_or_open,
        is_local,
        lang,
        pal,
    } = props;
    let mut actions_row = div().flex().items_center().gap(px(8.0));
    if allow_retry {
        actions_row = actions_row.child(action_btn(
            "doc-prev-retry",
            t(lang, "Thử lại", "Retry"),
            true,
            false,
            pal,
            |_, cx| actions::doc_preview::retry_document_preview(cx),
        ));
    }
    if has_download_or_open {
        let label = if is_local {
            t(lang, "Mở bằng ứng dụng ngoài", "Open externally")
        } else {
            t(lang, "Tải về máy", "Download")
        };
        actions_row = actions_row.child(action_btn(
            "doc-prev-err-open",
            label,
            !allow_retry,
            false,
            pal,
            |_, cx| actions::doc_preview::download_or_open_doc(cx),
        ));
    }

    div()
        .flex_1()
        .w_full()
        .min_h(px(260.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(12.0))
        .p(px(28.0))
        .child(
            div()
                .size(px(48.0))
                .rounded(px(Radius::PANEL))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border_strong)
                .flex()
                .items_center()
                .justify_center()
                .child(icon(ico, 22.0, tint)),
        )
        .child(
            div()
                .text_size(pal.fs(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.text)
                .child(heading),
        )
        .child(
            div()
                .max_w(px(460.0))
                .text_center()
                .text_size(pal.fs(12.0))
                .text_color(pal.muted)
                .child(detail),
        )
        .when(allow_retry || has_download_or_open, |el| {
            el.child(actions_row)
        })
        .into_any_element()
}

fn render_pdf_visual_view(
    pages: &[zaly_state::CachedPdfPage],
    page_idx: usize,
    zoom: f64,
    stage_w: f32,
    lang: Lang,
    pal: Palette,
) -> AnyElement {
    let Some(page) = pages.get(page_idx).or_else(|| pages.first()) else {
        return div()
            .flex_1()
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .text_size(pal.fs(13.0))
            .text_color(pal.muted)
            .child(t(
                lang,
                "Tài liệu PDF không có trang nào để hiển thị.",
                "This PDF has no renderable pages.",
            ))
            .into_any_element();
    };

    let base_fit_w = (stage_w - 48.0).clamp(320.0, 760.0);
    let nat_w = (page.width as f32).max(1.0);
    let nat_h = (page.height as f32).max(1.0);
    let aspect = nat_h / nat_w;
    let disp_w = (base_fit_w * zoom as f32).max(160.0);
    let disp_h = (disp_w * aspect).max(120.0);

    div()
        .id("doc-prev-pdf-scroll")
        .flex_1()
        .w_full()
        .min_h(px(0.0))
        .overflow_scroll()
        .rounded_b(px(Radius::SHEET - 1.0))
        .bg(pal.bg2)
        .p(px(20.0))
        .child(
            div().min_w_full().flex().justify_center().child(
                div()
                    .w(px(disp_w))
                    .h(px(disp_h))
                    .rounded(px(Radius::MENU_ITEM))
                    .overflow_hidden()
                    .bg(pal.white())
                    .border_1()
                    .border_color(pal.border_strong)
                    .shadow_md()
                    .child(
                        img(ImageSource::Render(page.image.clone()))
                            .w(px(disp_w))
                            .h(px(disp_h))
                            .object_fit(ObjectFit::Contain),
                    ),
            ),
        )
        .into_any_element()
}

fn render_pdf_text_view(text: &str, lang: Lang, pal: Palette, cx: &App) -> AnyElement {
    if text.trim().is_empty() {
        return div()
            .flex_1()
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .text_size(pal.fs(13.0))
            .text_color(pal.muted)
            .child(t(
                lang,
                "Trang này không có văn bản trích xuất được (có thể là trang ảnh/scan).",
                "No extractable text on this page (it may be scanned or image-only).",
            ))
            .into_any_element();
    }
    render_code_lines_view(text, lang, pal, cx)
}

fn render_svg_visual_view(
    width: u32,
    height: u32,
    image: std::sync::Arc<gpui::RenderImage>,
    zoom: f64,
    stage_w: f32,
    pal: Palette,
) -> AnyElement {
    let nat_w = (width as f32).max(1.0);
    let nat_h = (height as f32).max(1.0);
    let max_fit = (stage_w - 64.0).clamp(240.0, 680.0);
    let fit_scale = (max_fit / nat_w.max(nat_h)).min(1.5);
    let disp_w = (nat_w * fit_scale * zoom as f32).max(48.0);
    let disp_h = (nat_h * fit_scale * zoom as f32).max(48.0);

    div()
        .id("doc-prev-svg-scroll")
        .flex_1()
        .w_full()
        .min_h(px(0.0))
        .overflow_scroll()
        .rounded_b(px(Radius::SHEET - 1.0))
        .bg(pal.bg2)
        .p(px(24.0))
        .child(
            div()
                .min_w_full()
                .min_h_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .p(px(12.0))
                        .rounded(px(Radius::MD))
                        .bg(pal.surface)
                        .border_1()
                        .border_color(pal.border_strong)
                        .child(
                            img(ImageSource::Render(image))
                                .w(px(disp_w))
                                .h(px(disp_h))
                                .object_fit(ObjectFit::Contain),
                        ),
                ),
        )
        .into_any_element()
}

fn render_code_lines_view(content: &str, lang: Lang, pal: Palette, cx: &App) -> AnyElement {
    let mono = cx.theme().mono_font_family.clone();
    let lines: Vec<&str> = if content.is_empty() {
        Vec::new()
    } else {
        content.lines().collect()
    };
    if lines.is_empty() {
        return div()
            .flex_1()
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .text_size(pal.fs(13.0))
            .text_color(pal.muted)
            .child(t(lang, "Tệp trống.", "File is empty."))
            .into_any_element();
    }

    let total_lines = lines.len();
    let max_lines = domain::MAX_TEXT_PREVIEW_LINES;
    let shown_lines = &lines[..total_lines.min(max_lines)];
    let truncated_lines = total_lines > max_lines;

    let gutter_w = if shown_lines.len() >= 1000 {
        50.0
    } else if shown_lines.len() >= 100 {
        40.0
    } else {
        32.0
    };

    let mut rows = div()
        .min_w_full()
        .flex()
        .flex_col()
        .font_family(mono)
        .text_size(pal.fs(12.0))
        .line_height(px(20.0));

    for (idx, line) in shown_lines.iter().enumerate() {
        rows = rows.child(
            div()
                .flex()
                .items_start()
                .w_full()
                .px(px(12.0))
                .py(px(1.0))
                .hover(move |s| s.bg(pal.hover_subtle))
                .child(
                    div()
                        .w(px(gutter_w))
                        .pr(px(10.0))
                        .flex_shrink_0()
                        .text_right()
                        .text_size(pal.fs(12.0))
                        .text_color(pal.faint)
                        .child(format!("{}", idx + 1)),
                )
                .child(div().flex_1().min_w(px(0.0)).text_color(pal.text).child(
                    if line.is_empty() {
                        " ".to_string()
                    } else {
                        (*line).to_string()
                    },
                )),
        );
    }

    if truncated_lines {
        rows = rows.child(
            div()
                .w_full()
                .px(px(12.0))
                .py(px(8.0))
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.amber)
                .child(if lang.is_en() {
                    format!(
                        "Display capped at {max_lines} of {total_lines} lines to keep UI responsive."
                    )
                } else {
                    format!(
                        "Đã giới hạn hiển thị {max_lines}/{total_lines} dòng để tránh đơ giao diện."
                    )
                }),
        );
    }

    div()
        .id("doc-prev-text-scroll")
        .flex_1()
        .w_full()
        .min_h(px(0.0))
        .overflow_scroll()
        .rounded_b(px(Radius::SHEET - 1.0))
        .bg(pal.bg2)
        .py(px(10.0))
        .child(rows)
        .into_any_element()
}

fn render_docx_runs(runs: &[domain::DocxRun], size_px: f32, pal: Palette) -> AnyElement {
    let mut full = String::new();
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();

    for run in runs {
        if run.text.is_empty() {
            continue;
        }
        let start = full.len();
        full.push_str(&run.text);
        let end = full.len();

        if run.bold || run.italic || run.underline {
            let mut hs = HighlightStyle::default();
            if run.bold {
                hs.font_weight = Some(FontWeight::BOLD);
            }
            if run.italic {
                hs.font_style = Some(FontStyle::Italic);
            }
            if run.underline {
                hs.underline = Some(UnderlineStyle {
                    thickness: px(1.0),
                    color: Some(pal.text),
                    wavy: false,
                });
            }
            highlights.push((start..end, hs));
        }
    }

    if full.is_empty() {
        return div().h(px((size_px * 0.6).round())).into_any_element();
    }

    div()
        .w_full()
        .min_w(px(0.0))
        .text_size(pal.fs(size_px))
        .line_height(px((f32::from(pal.fs(size_px)) * 1.55).round()))
        .text_color(pal.text)
        .child(StyledText::new(full).with_highlights(highlights))
        .into_any_element()
}

fn render_docx_view(blocks: &[domain::DocxBlock], lang: Lang, pal: Palette) -> AnyElement {
    if blocks.is_empty() {
        return div()
            .flex_1()
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .text_size(pal.fs(13.0))
            .text_color(pal.muted)
            .child(t(
                lang,
                "Tài liệu DOCX không có nội dung văn bản.",
                "This DOCX document has no extractable text.",
            ))
            .into_any_element();
    }

    let mut page = div()
        .w_full()
        .max_w(px(760.0))
        .mx_auto()
        .p(px(24.0))
        .rounded(px(Radius::LG))
        .bg(pal.surface)
        .border_1()
        .border_color(pal.border)
        .flex()
        .flex_col()
        .gap(px(10.0));

    for (bi, block) in blocks.iter().enumerate() {
        match block {
            domain::DocxBlock::Heading { level, text } => {
                let sz = match level {
                    1 => 20.0,
                    2 => 17.0,
                    3 => 15.0,
                    _ => 14.0,
                };
                page = page.child(
                    div()
                        .w_full()
                        .pt(px(if bi == 0 { 0.0 } else { 6.0 }))
                        .text_size(pal.fs(sz))
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text)
                        .child(text.clone()),
                );
            }
            domain::DocxBlock::Paragraph(runs) => {
                page = page.child(render_docx_runs(runs, TypeScale::BODY, pal));
            }
            domain::DocxBlock::ListItem {
                ordered,
                index,
                runs,
            } => {
                let marker = if *ordered {
                    format!("{index}.")
                } else {
                    "•".to_string()
                };
                page = page.child(
                    div()
                        .w_full()
                        .pl(px(8.0))
                        .flex()
                        .items_start()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w(px(22.0))
                                .flex_shrink_0()
                                .text_size(pal.fs(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.accent_fg)
                                .child(marker),
                        )
                        .child(div().flex_1().min_w(px(0.0)).child(render_docx_runs(
                            runs,
                            TypeScale::BODY,
                            pal,
                        ))),
                );
            }
            domain::DocxBlock::Table(rows) => {
                page = page.child(render_docx_table(bi, rows, lang, pal));
            }
        }
    }

    div()
        .id("doc-prev-docx-scroll")
        .flex_1()
        .w_full()
        .min_h(px(0.0))
        .overflow_y_scroll()
        .rounded_b(px(Radius::SHEET - 1.0))
        .bg(pal.bg2)
        .p(px(18.0))
        .child(page)
        .into_any_element()
}

const MAX_DOCX_TABLE_ROWS_UI: usize = 100;
const MAX_DOCX_TABLE_COLS_UI: usize = 30;
const MAX_DOCX_TABLE_CELLS_UI: usize = 1_500;

fn render_docx_table(idx: usize, rows: &[Vec<String>], lang: Lang, pal: Palette) -> AnyElement {
    let mut tbl = div()
        .w_full()
        .rounded(px(Radius::SM))
        .overflow_hidden()
        .border_1()
        .border_color(pal.border_strong)
        .flex()
        .flex_col();

    let mut rendered_cells = 0usize;
    let mut truncated = rows.len() > MAX_DOCX_TABLE_ROWS_UI;
    for (ri, row) in rows.iter().take(MAX_DOCX_TABLE_ROWS_UI).enumerate() {
        if row.len() > MAX_DOCX_TABLE_COLS_UI {
            truncated = true;
        }
        if rendered_cells >= MAX_DOCX_TABLE_CELLS_UI {
            truncated = true;
            break;
        }
        let mut tr = div()
            .w_full()
            .flex()
            .items_stretch()
            .bg(if ri == 0 {
                pal.surface2
            } else if ri % 2 == 1 {
                pal.surface
            } else {
                gpui::transparent_black()
            })
            .when(ri > 0, |el| el.border_t_1().border_color(pal.border));

        for (ci, cell) in row.iter().take(MAX_DOCX_TABLE_COLS_UI).enumerate() {
            if rendered_cells >= MAX_DOCX_TABLE_CELLS_UI {
                truncated = true;
                break;
            }
            rendered_cells += 1;
            tr = tr.child(
                div()
                    .flex_1()
                    .min_w(px(80.0))
                    .px(px(10.0))
                    .py(px(7.0))
                    .when(ci > 0, |el| el.border_l_1().border_color(pal.border))
                    .text_size(pal.fs(12.0))
                    .font_weight(if ri == 0 {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(pal.text)
                    .child(cell.clone()),
            );
        }
        tbl = tbl.child(tr);
    }

    if truncated {
        tbl = tbl.child(
            div()
                .w_full()
                .px(px(10.0))
                .py(px(6.0))
                .border_t_1()
                .border_color(pal.border)
                .bg(pal.surface2)
                .text_size(pal.fs(11.0))
                .text_color(pal.amber)
                .child(t(
                    lang,
                    "Bảng đã được rút gọn theo giới hạn hiển thị an toàn.",
                    "Table display truncated to safe rendering bounds.",
                )),
        );
    }

    div()
        .id(SharedString::from(format!("doc-docx-tbl-{idx}")))
        .w_full()
        .overflow_x_scroll()
        .child(tbl)
        .into_any_element()
}

fn col_alpha_label(mut idx: usize) -> String {
    let mut chars = Vec::new();
    loop {
        let rem = (idx % 26) as u8;
        chars.push((b'A' + rem) as char);
        if idx < 26 {
            break;
        }
        idx = (idx / 26) - 1;
    }
    chars.into_iter().rev().collect()
}

fn render_spreadsheet_view(
    sheets: &[domain::DocumentSheet],
    sheet_idx: usize,
    lang: Lang,
    pal: Palette,
) -> AnyElement {
    let Some(sheet) = sheets.get(sheet_idx).or_else(|| sheets.first()) else {
        return div()
            .flex_1()
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .text_size(pal.fs(13.0))
            .text_color(pal.muted)
            .child(t(
                lang,
                "Bảng tính không có trang tính nào.",
                "This spreadsheet has no worksheets.",
            ))
            .into_any_element();
    };

    if sheet.rows.is_empty() {
        return div()
            .flex_1()
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .text_size(pal.fs(13.0))
            .text_color(pal.muted)
            .child(t(lang, "Trang tính này trống.", "This worksheet is empty."))
            .into_any_element();
    }

    let col_count = sheet.rows.iter().map(Vec::len).max().unwrap_or(0).max(1);
    let cell_w = 132.0_f32;
    let gutter_w = 48.0_f32;

    let mut header_row = div()
        .flex()
        .items_stretch()
        .bg(pal.surface2)
        .border_b_1()
        .border_color(pal.border_strong)
        .child(
            div()
                .w(px(gutter_w))
                .flex_shrink_0()
                .px(px(8.0))
                .py(px(6.0))
                .text_center()
                .text_size(pal.fs(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.muted)
                .child("#"),
        );

    for ci in 0..col_count {
        header_row = header_row.child(
            div()
                .w(px(cell_w))
                .flex_shrink_0()
                .px(px(9.0))
                .py(px(6.0))
                .border_l_1()
                .border_color(pal.border)
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.text2)
                .child(col_alpha_label(ci)),
        );
    }

    let mut grid = div()
        .flex()
        .flex_col()
        .border_1()
        .border_color(pal.border_strong)
        .rounded(px(Radius::SM))
        .overflow_hidden()
        .bg(pal.surface)
        .child(header_row);

    for (ri, row) in sheet.rows.iter().enumerate() {
        let mut tr = div()
            .flex()
            .items_stretch()
            .border_t_1()
            .border_color(pal.line_soft)
            .bg(if ri == 0 {
                pal.accent_soft
            } else if ri % 2 == 1 {
                pal.surface
            } else {
                pal.surface2
            });

        tr = tr.child(
            div()
                .w(px(gutter_w))
                .flex_shrink_0()
                .px(px(8.0))
                .py(px(6.0))
                .text_center()
                .text_size(pal.fs(11.0))
                .text_color(pal.muted)
                .child(format!("{}", ri + 1)),
        );

        for ci in 0..col_count {
            let val = row.get(ci).map(String::as_str).unwrap_or("");
            tr = tr.child(
                div()
                    .w(px(cell_w))
                    .flex_shrink_0()
                    .px(px(9.0))
                    .py(px(6.0))
                    .border_l_1()
                    .border_color(pal.border)
                    .text_size(pal.fs(12.0))
                    .font_weight(if ri == 0 {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(pal.text)
                    .truncate()
                    .child(val.to_string()),
            );
        }
        grid = grid.child(tr);
    }

    div()
        .id("doc-prev-sheet-scroll")
        .flex_1()
        .w_full()
        .min_h(px(0.0))
        .overflow_scroll()
        .rounded_b(px(Radius::SHEET - 1.0))
        .bg(pal.bg2)
        .p(px(14.0))
        .child(grid)
        .into_any_element()
}
