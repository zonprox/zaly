//! Zalo RTF / ZStyle rich formatted message document rendering with selectable rich text.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ElementId, FontWeight, Hsla, MouseButton, SharedString, Window, div, px,
};
use zalo_content::color::sanitize_hex_color;
use zalo_content::rtf::{
    MAX_LIST_LEVEL, RtfDocument, RtfListKind, RtfRun, format_ordered_marker,
    format_unordered_marker,
};
use zalo_content::text::links::{TextLinkPart, split_url_wrap_chunks, split_urls};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::AppRegistry;

use crate::design::media_bridge::{is_hovered_link, set_hovered_link};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::meta::{extract_card_bg_gradient, parse_hex_color};
use super::text::{measure_wrapped_text_width, render_async_emoji_sprite};
use super::text_select::{TrackedHtmlTextProps, render_tracked_html_text};

struct RtfRunStyle {
    fsz: f32,
    fg: Hsla,
    pal: Palette,
    seed: u64,
    line_idx: usize,
}

const MAX_RTF_INLINE_ELEMENTS: usize = 512;

fn collapse_consecutive_spaces(plain: &str) -> String {
    let mut out = String::with_capacity(plain.len());
    let mut prev_sp = false;
    for ch in plain.chars() {
        if ch == ' ' {
            if !prev_sp {
                out.push(' ');
                prev_sp = true;
            }
        } else {
            out.push(ch);
            prev_sp = false;
        }
    }
    out
}

fn escape_html_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

/// Convert one RTF text fragment + run attributes into sanitized HTML tags for `TextView::html`.
pub(crate) fn rtf_fragment_to_html(text: &str, run: &RtfRun) -> String {
    let mut html = escape_html_text(text);
    if run.bold {
        html = format!("<b>{html}</b>");
    }
    if run.italic {
        html = format!("<i>{html}</i>");
    }
    if run.underline {
        html = format!("<u>{html}</u>");
    }
    if run.strike {
        html = format!("<s>{html}</s>");
    }
    if let Some(bg_hex) = run.bg_color.as_deref().and_then(sanitize_hex_color) {
        html = format!("<mark style=\"background-color: {bg_hex}\">{html}</mark>");
    }
    html
}

/// Build combined selectable HTML for a uniform-color/size RTF line without emojis or URLs.
pub(crate) fn build_selectable_rtf_html(runs: &[RtfRun]) -> String {
    let mut out = String::new();
    for run in runs {
        let collapsed = collapse_consecutive_spaces(&run.text);
        if !collapsed.is_empty() {
            out.push_str(&rtf_fragment_to_html(&collapsed, run));
        }
    }
    out
}

fn estimate_rtf_text_px(text: &str, font_px: f32, max_inner_w: f32, pad_px: f32) -> f32 {
    let mut units = 0.0f32;
    for ch in text.chars() {
        units += match ch {
            ' ' | 'i' | 'l' | 'I' | 'j' | 't' | 'f' | 'r' | '.' | ',' | ':' | ';' | '!' | '\'' => {
                0.36
            }
            'm' | 'w' | 'M' | 'W' => 0.90,
            c if c.is_uppercase() => 0.74,
            c if !c.is_ascii() && (c as u32) > 0x2000 => 1.05,
            _ => 0.59,
        };
    }
    let cap = max_inner_w.clamp(120.0, 514.0);
    (units * font_px + pad_px).clamp(14.0, cap)
}

fn push_rtf_run_into_row(
    mut row: gpui::Div,
    run: &RtfRun,
    style: &RtfRunStyle,
    max_inner_w: f32,
    tok_idx: &mut usize,
    elem_budget: &mut usize,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Div {
    if *elem_budget == 0 {
        return row;
    }
    let fsz = style.fsz;
    let pal = style.pal;
    let line_h = px((fsz * 1.38).round());
    let emoji_px = (fsz * 1.24).round().clamp(16.0, 26.0);
    let emoji_parts = AppRegistry::get(cx).tokenize_emoji(&run.text);
    for part in emoji_parts {
        if *elem_budget == 0 {
            break;
        }
        match part {
            domain::EmojiPart::Emoji { pos } => {
                row = row.child(render_async_emoji_sprite(&pos, emoji_px, pal, cx));
                *elem_budget = elem_budget.saturating_sub(1);
                *tok_idx += 1;
            }
            domain::EmojiPart::Text(seg) => {
                for piece in split_urls(&seg) {
                    if *elem_budget == 0 {
                        break;
                    }
                    match piece {
                        TextLinkPart::Plain(plain) => {
                            if plain.is_empty() {
                                continue;
                            }
                            let collapsed = collapse_consecutive_spaces(plain);
                            if collapsed.is_empty() {
                                continue;
                            }
                            *elem_budget = elem_budget.saturating_sub(1);
                            let html = rtf_fragment_to_html(&collapsed, run);
                            let fit_w = estimate_rtf_text_px(
                                &collapsed,
                                f32::from(pal.fs(fsz)),
                                max_inner_w,
                                8.0,
                            );
                            let seg_id = ElementId::Name(SharedString::from(format!(
                                "rtf-sel-{:x}-{}-{}",
                                style.seed, style.line_idx, *tok_idx
                            )));
                            row = row.child(div().w(px(fit_w)).max_w_full().min_w(px(0.0)).child(
                                render_tracked_html_text(
                                    TrackedHtmlTextProps {
                                        msg_idx: None,
                                        id: seg_id,
                                        html: &html,
                                        font_px: fsz,
                                        line_h,
                                        color: style.fg,
                                        pal,
                                    },
                                    window,
                                    cx,
                                ),
                            ));
                        }
                        TextLinkPart::Url(url) => {
                            let link_key =
                                format!("rtf-lnk-{:x}-{}-{}", style.seed, style.line_idx, *tok_idx);
                            let is_link_hovered = is_hovered_link(cx, &link_key);
                            let link_fg = if is_link_hovered {
                                pal.link_fg()
                            } else {
                                pal.accent_fg
                            };
                            let link_hover_bg = pal.accent_soft;
                            for (ci, uchunk) in split_url_wrap_chunks(url).into_iter().enumerate() {
                                if *elem_budget == 0 {
                                    break;
                                }
                                *elem_budget = elem_budget.saturating_sub(1);
                                let url_owned = url.to_string();
                                let lkey_hov = link_key.clone();
                                let link_id = ElementId::Name(SharedString::from(format!(
                                    "rtf-lnk-{:x}-{}-{}-{ci}",
                                    style.seed, style.line_idx, *tok_idx
                                )));
                                let mut el = div()
                                    .id(link_id)
                                    .max_w_full()
                                    .min_w(px(0.0))
                                    .rounded(px(Radius::XS))
                                    .when(is_link_hovered, move |s| s.bg(link_hover_bg))
                                    .text_color(link_fg)
                                    .text_size(pal.fs(fsz))
                                    .line_height(line_h)
                                    .underline()
                                    .cursor_pointer()
                                    .on_hover(move |hovered, _window, cx| {
                                        if set_hovered_link(cx, &lkey_hov, ci, *hovered) {
                                            AppRegistry::cloned(cx)
                                                .chat
                                                .update(cx, |_, cx| cx.notify());
                                        }
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        crate::features::open_url_or_group_invite(&url_owned, cx);
                                    });
                                if run.bold {
                                    el = el.font_weight(FontWeight::BOLD);
                                }
                                if run.italic {
                                    el = el.italic();
                                }
                                if run.strike {
                                    el = el.line_through();
                                }
                                row = row.child(el.child(uchunk.to_string()));
                            }
                        }
                    }
                    *tok_idx += 1;
                }
            }
        }
    }
    row
}

fn line_has_uniform_style(
    runs: &[RtfRun],
    default_fg: Hsla,
    base_font_px: f32,
) -> Option<(Hsla, f32)> {
    let first = runs.iter().find(|r| !r.text.is_empty())?;
    let fg0 = first
        .color
        .as_deref()
        .and_then(parse_hex_color)
        .unwrap_or(default_fg);
    let fsz0 = first.font_size.map(|s| s as f32).unwrap_or(base_font_px);
    for r in runs {
        if r.text.is_empty() {
            continue;
        }
        let fg = r
            .color
            .as_deref()
            .and_then(parse_hex_color)
            .unwrap_or(default_fg);
        let fsz = r.font_size.map(|s| s as f32).unwrap_or(base_font_px);
        if fg != fg0 || (fsz - fsz0).abs() > 0.01 {
            return None;
        }
    }
    Some((fg0, fsz0))
}

pub(super) fn render_rtf_document(
    doc: &RtfDocument,
    base_font_px: f32,
    inner_text_max_w: f32,
    pal: Palette,
    lang: Lang,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let card_bg = doc.card_bg.as_deref().and_then(extract_card_bg_gradient);
    let default_fg = doc
        .card_fg
        .as_deref()
        .and_then(parse_hex_color)
        .unwrap_or_else(|| {
            if card_bg.is_some() {
                pal.white()
            } else {
                pal.text
            }
        });

    let mut wrap = div()
        .max_w(px(inner_text_max_w))
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(3.5));
    if let Some(bg) = card_bg {
        wrap = wrap.p(px(11.0)).rounded(px(Radius::LG)).bg(bg);
    }

    if doc.urgency > 0 {
        let (lbl, badge_bg) = if doc.urgency >= 2 {
            (t(lang, "Khẩn cấp", "Urgent"), pal.danger)
        } else {
            (t(lang, "Quan trọng", "Important"), pal.amber)
        };
        wrap = wrap.child(
            div().flex().items_center().child(
                div()
                    .px(px(7.0))
                    .py(px(1.5))
                    .rounded_full()
                    .bg(badge_bg)
                    .text_size(pal.fs(11.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.white())
                    .child(lbl),
            ),
        );
    }

    let seed = {
        let mut h = DefaultHasher::new();
        doc.lines.len().hash(&mut h);
        for l in &doc.lines {
            for r in &l.runs {
                r.text.hash(&mut h);
            }
        }
        h.finish()
    };

    let mut ord_counters = [0usize; (MAX_LIST_LEVEL as usize) + 1];
    let mut elem_budget = MAX_RTF_INLINE_ELEMENTS;
    for (line_idx, line) in doc.lines.iter().enumerate() {
        if elem_budget == 0 {
            break;
        }
        let level = ((line.indent / 16).min(MAX_LIST_LEVEL as u16)) as u8;
        let lvl_idx = level as usize;
        if line.list == RtfListKind::Ordered {
            for slot in &mut ord_counters[lvl_idx + 1..] {
                *slot = 0;
            }
            ord_counters[lvl_idx] += 1;
        } else {
            ord_counters.fill(0);
        }

        if line.runs.is_empty() {
            wrap = wrap.child(div().h(px(8.0)));
            continue;
        }

        let indent_px = line.indent as f32;
        let line_max_w = (inner_text_max_w - indent_px - 20.0).max(100.0);
        let mut row = div()
            .flex()
            .flex_wrap()
            .items_baseline()
            .max_w_full()
            .min_w(px(0.0))
            .pl(px(indent_px));

        match line.list {
            RtfListKind::Unordered => {
                row = row.child(
                    div()
                        .pr(px(6.0))
                        .text_size(pal.fs(base_font_px))
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.accent_fg)
                        .child(format_unordered_marker(level)),
                );
            }
            RtfListKind::Ordered => {
                let marker = format_ordered_marker(level, ord_counters[lvl_idx]);
                row = row.child(
                    div()
                        .pr(px(6.0))
                        .text_size(pal.fs(base_font_px))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.accent_fg)
                        .child(marker),
                );
            }
            RtfListKind::None => {}
        }

        let has_emoji_or_url = line.runs.iter().any(|r| {
            r.text.contains("http://")
                || r.text.contains("https://")
                || AppRegistry::get(cx)
                    .tokenize_emoji(&r.text)
                    .iter()
                    .any(|p| matches!(p, domain::EmojiPart::Emoji { .. }))
        });

        if !has_emoji_or_url
            && let Some((line_fg, line_fsz)) =
                line_has_uniform_style(&line.runs, default_fg, base_font_px)
        {
            let plain_joined: String = line.runs.iter().map(|r| r.text.as_str()).collect();
            let html = build_selectable_rtf_html(&line.runs);
            let scaled_line_fsz = f32::from(pal.fs(line_fsz));
            let fit_w =
                measure_wrapped_text_width(&plain_joined, scaled_line_fsz, line_max_w, window);
            let line_h = px((scaled_line_fsz * 1.38).round());
            let line_id =
                ElementId::Name(SharedString::from(format!("rtf-line-{seed:x}-{line_idx}")));
            elem_budget = elem_budget.saturating_sub(1);
            row = row.child(div().w(px(fit_w)).max_w_full().min_w(px(0.0)).child(
                render_tracked_html_text(
                    TrackedHtmlTextProps {
                        msg_idx: None,
                        id: line_id,
                        html: &html,
                        font_px: line_fsz,
                        line_h,
                        color: line_fg,
                        pal,
                    },
                    window,
                    cx,
                ),
            ));
            wrap = wrap.child(row);
            continue;
        }

        let mut tok_idx = 0usize;
        for run in &line.runs {
            let fg = run
                .color
                .as_deref()
                .and_then(parse_hex_color)
                .unwrap_or(default_fg);
            let fsz = run.font_size.map(|s| s as f32).unwrap_or(base_font_px);
            let style = RtfRunStyle {
                fsz,
                fg,
                pal,
                seed,
                line_idx,
            };
            row = push_rtf_run_into_row(
                row,
                run,
                &style,
                line_max_w,
                &mut tok_idx,
                &mut elem_budget,
                window,
                cx,
            );
        }

        wrap = wrap.child(row);
    }

    wrap.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtf_html_builder_escapes_markup_and_emits_selectable_tags() {
        let runs = vec![
            RtfRun {
                text: "Hello <world> & ".into(),
                bold: true,
                italic: false,
                underline: false,
                strike: false,
                color: None,
                bg_color: None,
                font_size: None,
            },
            RtfRun {
                text: "rich".into(),
                bold: false,
                italic: true,
                underline: true,
                strike: true,
                color: None,
                bg_color: Some("#ffe066".into()),
                font_size: None,
            },
        ];
        let html = build_selectable_rtf_html(&runs);
        assert!(html.contains("<b>Hello &lt;world&gt; &amp; </b>"));
        assert!(html.contains(
            "<mark style=\"background-color: #ffe066\"><s><u><i>rich</i></u></s></mark>"
        ));
    }
}
