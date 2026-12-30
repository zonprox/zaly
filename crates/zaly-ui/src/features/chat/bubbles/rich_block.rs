//! Rich block, button, table, list, and inline span renderer for OA / ZInstant cards.

use gpui::prelude::*;
use gpui::{AnyElement, App, ElementId, FontWeight, Hsla, MouseButton, SharedString, div, px};
use zalo_content::rich::{RichBlock, RichInline, RichSpan, is_interactive_oa_query};
use zalo_content::text::{TextCodeSegment, parse_text_code_and_vouchers};
use zalo_domain::i18n::{Lang, t};
use zaly_state::{AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{AsyncImgProps, render_async_img, request_image};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::code_voucher::{render_inline_code_pill, render_voucher_pill, text_has_code_or_voucher};
use super::rich_card::open_rich_link;

pub(super) struct RichBlockStyle<'a> {
    pub seed: u64,
    pub full_primary: bool,
    pub full_width_cta: bool,
    pub thread_id: &'a str,
    pub msg_id: &'a str,
}

pub(super) fn render_rich_block(
    block: &RichBlock,
    pal: Palette,
    lang: Lang,
    style: RichBlockStyle<'_>,
    cx: &mut App,
) -> AnyElement {
    let RichBlockStyle {
        seed,
        full_primary,
        full_width_cta,
        thread_id,
        msg_id,
    } = style;
    match block {
        RichBlock::Heading(inl) => div()
            .text_size(pal.fs(14.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(pal.text)
            .child(render_rich_inline(inl, 14.0, pal.text, pal, seed, lang, cx))
            .into_any_element(),
        RichBlock::Paragraph(inl) => render_rich_inline(inl, 13.0, pal.text2, pal, seed, lang, cx),
        RichBlock::Image { url, .. } => {
            let img_h = request_image(url, 640, 0, cx)
                .map(|im| {
                    let sz = im.size(0);
                    let nw = (sz.width.0 as f32).max(1.0);
                    let nh = (sz.height.0 as f32).max(1.0);
                    ((306.0 * nh) / nw).clamp(110.0, 440.0).round()
                })
                .unwrap_or(156.0);
            render_async_img(
                AsyncImgProps {
                    src: url,
                    width_hint: 640,
                    rot: 0,
                    w: 306.0,
                    h: img_h,
                    radius: 10.0,
                    pal,
                },
                cx,
            )
        }
        RichBlock::Button {
            label,
            url,
            action,
            payload,
        } => {
            if !url.trim().is_empty() {
                let u = url.trim().to_string();
                let is_tel = u.to_ascii_lowercase().starts_with("tel:");
                let lbl = if label.trim().is_empty() {
                    if is_tel {
                        t(lang, "Liên hệ Tổng đài", "Call hotline").to_string()
                    } else {
                        t(lang, "Mở liên kết", "Open link").to_string()
                    }
                } else {
                    label.clone()
                };
                let lbl_hint = lbl.clone();
                let mut btn = div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "rich-btn-{seed:x}"
                    ))))
                    .px(px(12.0))
                    .py(px(if full_primary { 8.0 } else { 6.0 }))
                    .rounded(px(Radius::SM))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        open_rich_link(&u, &lbl_hint, cx);
                    });
                if full_primary {
                    btn = btn
                        .w_full()
                        .py(px(9.0))
                        .bg(pal.accent)
                        .text_color(pal.accent_ink)
                        .font_weight(FontWeight::SEMIBOLD)
                        .hover(move |s| s.opacity(0.92));
                } else if full_width_cta {
                    btn = btn
                        .w_full()
                        .py(px(9.0))
                        .bg(if pal.is_dark {
                            pal.surface3
                        } else {
                            pal.surface2
                        })
                        .border_1()
                        .border_color(pal.border)
                        .text_color(pal.text)
                        .font_weight(FontWeight::SEMIBOLD)
                        .hover(move |s| s.bg(pal.surface2));
                } else {
                    btn = btn
                        .bg(pal.accent_soft)
                        .border_1()
                        .border_color(pal.accent2)
                        .text_color(pal.accent_fg)
                        .hover(move |s| s.bg(pal.surface3));
                }
                if is_tel {
                    btn = btn.child(icon(
                        IconKind::Phone,
                        14.0,
                        if full_primary {
                            pal.accent_ink
                        } else if full_width_cta {
                            pal.text
                        } else {
                            pal.accent_fg
                        },
                    ));
                }
                btn.child(lbl).into_any_element()
            } else if action.contains("calendar")
                || action.contains("reminder")
                || action.contains("grouptopic")
            {
                let lbl = if label.is_empty() || label.starts_with("action.") {
                    if action.contains("create") {
                        t(lang, "Tạo nhắc hẹn", "Create reminder")
                    } else {
                        t(lang, "Xem nhắc hẹn", "View reminder")
                    }
                } else {
                    label.as_str()
                };
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "rich-rem-{seed:x}"
                    ))))
                    .px(px(12.0))
                    .py(px(6.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.accent_soft)
                    .border_1()
                    .border_color(pal.accent2)
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.accent_fg)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        AppRegistry::cloned(cx).info.update(cx, |i, cx| {
                            i.show_info = true;
                            i.info_tab = 2;
                            cx.notify();
                        });
                        actions::chat_search::load_info_now(cx);
                    })
                    .child(lbl.to_string())
                    .into_any_element()
            } else if is_interactive_oa_query(url, action, payload) {
                let lbl = if label.starts_with("action.") || label.trim().is_empty() {
                    t(lang, "Thực hiện", "Run action")
                } else {
                    label.as_str()
                };
                let consumed = actions::chat::is_oa_action_consumed(msg_id, action, payload, cx);
                let in_flight = actions::chat::is_oa_action_in_flight(msg_id, action, payload, cx);
                if consumed {
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "rich-oa-done-{seed:x}"
                        ))))
                        .px(px(12.0))
                        .py(px(if full_primary { 8.0 } else { 6.0 }))
                        .when(full_primary || full_width_cta, |el| el.w_full().py(px(9.0)))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(5.0))
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.muted)
                        .opacity(0.72)
                        .child(icon(IconKind::Check, 12.5, pal.muted))
                        .child(lbl.to_string())
                        .into_any_element()
                } else if in_flight {
                    let fg = if full_primary {
                        pal.accent_ink
                    } else {
                        pal.accent_fg
                    };
                    let mut btn = div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "rich-oa-busy-{seed:x}"
                        ))))
                        .px(px(12.0))
                        .py(px(if full_primary { 8.0 } else { 6.0 }))
                        .rounded(px(Radius::SM))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .opacity(0.75);
                    if full_primary || full_width_cta {
                        btn = btn
                            .w_full()
                            .py(px(9.0))
                            .bg(pal.accent)
                            .text_color(pal.accent_ink)
                            .font_weight(FontWeight::SEMIBOLD);
                    } else {
                        btn = btn
                            .bg(pal.accent_soft)
                            .border_1()
                            .border_color(pal.accent2)
                            .text_color(pal.accent_fg);
                    }
                    btn.child(icon(IconKind::Clock, 12.5, fg))
                        .child(t(lang, "Đang xử lý…", "Processing…"))
                        .into_any_element()
                } else {
                    let tid_act = thread_id.to_string();
                    let mid_act = msg_id.to_string();
                    let act_name = action.clone();
                    let act_payload = payload.clone();
                    let mut btn = div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "rich-oa-act-{seed:x}"
                        ))))
                        .px(px(12.0))
                        .py(px(if full_primary { 8.0 } else { 6.0 }))
                        .rounded(px(Radius::SM))
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            actions::chat::execute_oa_action(
                                tid_act.clone(),
                                mid_act.clone(),
                                act_name.clone(),
                                act_payload.clone(),
                                cx,
                            );
                        });
                    if full_primary {
                        btn = btn
                            .w_full()
                            .py(px(9.0))
                            .bg(pal.accent)
                            .text_color(pal.accent_ink)
                            .font_weight(FontWeight::SEMIBOLD)
                            .hover(move |s| s.opacity(0.92));
                    } else if full_width_cta {
                        btn = btn
                            .w_full()
                            .py(px(9.0))
                            .bg(pal.accent_soft)
                            .border_1()
                            .border_color(pal.accent2)
                            .text_color(pal.accent_fg)
                            .font_weight(FontWeight::SEMIBOLD)
                            .hover(move |s| s.bg(pal.surface3));
                    } else {
                        btn = btn
                            .bg(pal.accent_soft)
                            .border_1()
                            .border_color(pal.accent2)
                            .text_color(pal.accent_fg)
                            .hover(move |s| s.bg(pal.surface3));
                    }
                    btn.child(lbl.to_string()).into_any_element()
                }
            } else {
                let lbl = if label.starts_with("action.") || label.trim().is_empty() {
                    t(lang, "Xem chi tiết", "View details")
                } else {
                    label.as_str()
                };
                div()
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .text_size(pal.fs(12.0))
                    .text_color(pal.muted)
                    .child(lbl.to_string())
                    .into_any_element()
            }
        }
        RichBlock::Table(rows) => {
            let mut tbl = div().w_full().py(px(4.0)).flex().flex_col().gap(px(7.0));
            for (row_idx, (k, v)) in rows.iter().enumerate() {
                let val_el: AnyElement = if text_has_code_or_voucher(v) {
                    render_rich_text_with_codes(
                        v,
                        RichTextCodesProps {
                            font_px: 12.0,
                            fg: pal.text,
                            bold: true,
                            italic: false,
                            pal,
                            lang,
                            seed: seed ^ ((row_idx as u64 + 1) * 41),
                        },
                        cx,
                    )
                } else {
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(pal.fs(12.0))
                        .line_height(px(18.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text)
                        .child(v.clone())
                        .into_any_element()
                };
                tbl = tbl.child(
                    div()
                        .w_full()
                        .flex()
                        .items_start()
                        .gap(px(10.0))
                        .child(
                            div()
                                .w(px(106.0))
                                .flex_shrink_0()
                                .text_size(pal.fs(12.0))
                                .line_height(px(18.0))
                                .text_color(pal.muted)
                                .child(k.clone()),
                        )
                        .child(div().flex_1().min_w(px(0.0)).child(val_el)),
                );
            }
            tbl.into_any_element()
        }
        RichBlock::List(items) => {
            let mut list = div().flex().flex_col().gap(px(4.0));
            for (i, inl) in items.iter().enumerate() {
                list = list.child(
                    div()
                        .flex()
                        .items_start()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(pal.fs(13.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.accent_fg)
                                .child("•"),
                        )
                        .child(div().flex_1().min_w(px(0.0)).child(render_rich_inline(
                            inl,
                            13.0,
                            pal.text2,
                            pal,
                            seed ^ (i as u64 * 13),
                            lang,
                            cx,
                        ))),
                );
            }
            list.into_any_element()
        }
    }
}

pub(super) struct RichTextCodesProps {
    pub font_px: f32,
    pub fg: Hsla,
    pub bold: bool,
    pub italic: bool,
    pub pal: Palette,
    pub lang: Lang,
    pub seed: u64,
}

pub(super) fn render_rich_text_with_codes(
    text: &str,
    props: RichTextCodesProps,
    cx: &App,
) -> AnyElement {
    let RichTextCodesProps {
        font_px,
        fg,
        bold,
        italic,
        pal,
        lang,
        seed,
    } = props;
    let line_h = px((f32::from(pal.fs(font_px)) * 1.45).round());
    let mut row = div()
        .flex()
        .flex_wrap()
        .items_baseline()
        .w_full()
        .min_w(px(0.0))
        .max_w_full()
        .text_size(pal.fs(font_px))
        .line_height(line_h);
    for (si, seg) in parse_text_code_and_vouchers(text).into_iter().enumerate() {
        match seg {
            TextCodeSegment::Plain(p) => {
                for chunk in p.split_inclusive(' ') {
                    let mut el = div().max_w_full().min_w(px(0.0)).text_color(fg);
                    if bold {
                        el = el.font_weight(FontWeight::SEMIBOLD).text_color(pal.text);
                    }
                    if italic {
                        el = el.italic();
                    }
                    row = row.child(el.child(chunk.to_string()));
                }
            }
            TextCodeSegment::InlineCode(code) => {
                row = row.child(render_inline_code_pill(
                    seed, si, &code, font_px, pal, lang, cx,
                ));
            }
            TextCodeSegment::CodeBlock { code, .. } => {
                row = row.child(render_inline_code_pill(
                    seed, si, &code, font_px, pal, lang, cx,
                ));
            }
            TextCodeSegment::VoucherCode(code) => {
                row = row.child(render_voucher_pill(seed, si, &code, font_px, pal, lang, cx));
            }
        }
    }
    row.into_any_element()
}

fn render_rich_inline(
    inl: &RichInline,
    font_px: f32,
    default_fg: Hsla,
    pal: Palette,
    seed: u64,
    lang: Lang,
    cx: &App,
) -> AnyElement {
    let line_h = px((f32::from(pal.fs(font_px)) * 1.45).round());

    let non_empty: Vec<&RichSpan> = inl.0.iter().filter(|s| !s.text.is_empty()).collect();
    if non_empty.len() == 1 && non_empty[0].href.as_deref().unwrap_or("").is_empty() {
        let sp = non_empty[0];
        if text_has_code_or_voucher(&sp.text) {
            return render_rich_text_with_codes(
                &sp.text,
                RichTextCodesProps {
                    font_px,
                    fg: default_fg,
                    bold: sp.bold,
                    italic: sp.italic,
                    pal,
                    lang,
                    seed,
                },
                cx,
            );
        }
        let mut el = div()
            .w_full()
            .min_w(px(0.0))
            .text_size(pal.fs(font_px))
            .line_height(line_h)
            .text_color(default_fg);
        if sp.bold {
            el = el.font_weight(FontWeight::SEMIBOLD).text_color(pal.text);
        }
        if sp.italic {
            el = el.italic();
        }
        return el.child(sp.text.clone()).into_any_element();
    }

    let mut row = div()
        .flex()
        .flex_wrap()
        .items_baseline()
        .w_full()
        .min_w(px(0.0))
        .max_w_full()
        .text_size(pal.fs(font_px))
        .line_height(line_h);

    for (i, span) in inl.0.iter().enumerate() {
        if span.text.is_empty() {
            continue;
        }
        if let Some(href) = span.href.as_ref().filter(|h| !h.is_empty()) {
            for (wi, chunk) in span.text.split_inclusive(' ').enumerate() {
                let u = href.clone();
                let ch_hint = chunk.trim().to_string();
                let mut el = div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "rich-inl-{seed:x}-{i}-{wi}"
                    ))))
                    .max_w_full()
                    .min_w(px(0.0))
                    .text_color(pal.accent_fg)
                    .underline()
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        open_rich_link(&u, &ch_hint, cx);
                    });
                if span.bold {
                    el = el.font_weight(FontWeight::SEMIBOLD);
                }
                if span.italic {
                    el = el.italic();
                }
                row = row.child(el.child(chunk.to_string()));
            }
        } else if text_has_code_or_voucher(&span.text) {
            let fg = if span.bold { pal.text } else { default_fg };
            for (si, seg) in parse_text_code_and_vouchers(&span.text)
                .into_iter()
                .enumerate()
            {
                let sub_seed = seed ^ ((i as u64 + 1) * 53);
                match seg {
                    TextCodeSegment::Plain(p) => {
                        for chunk in p.split_inclusive(' ') {
                            let mut el = div().max_w_full().min_w(px(0.0)).text_color(fg);
                            if span.bold {
                                el = el.font_weight(FontWeight::SEMIBOLD);
                            }
                            if span.italic {
                                el = el.italic();
                            }
                            row = row.child(el.child(chunk.to_string()));
                        }
                    }
                    TextCodeSegment::InlineCode(code) | TextCodeSegment::CodeBlock { code, .. } => {
                        row = row.child(render_inline_code_pill(
                            sub_seed, si, &code, font_px, pal, lang, cx,
                        ));
                    }
                    TextCodeSegment::VoucherCode(code) => {
                        row = row.child(render_voucher_pill(
                            sub_seed, si, &code, font_px, pal, lang, cx,
                        ));
                    }
                }
            }
        } else {
            for chunk in span.text.split_inclusive(' ') {
                let mut el = div().max_w_full().min_w(px(0.0)).text_color(default_fg);
                if span.bold {
                    el = el.font_weight(FontWeight::SEMIBOLD).text_color(pal.text);
                }
                if span.italic {
                    el = el.italic();
                }
                row = row.child(el.child(chunk.to_string()));
            }
        }
    }

    row.into_any_element()
}
