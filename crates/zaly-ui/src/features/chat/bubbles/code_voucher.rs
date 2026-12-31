//! Click-to-copy fenced code blocks, inline code pills, and voucher/promo code chips.

use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, AsyncApp, ClipboardItem, ElementId, FontWeight, Global, MouseButton,
    SharedString, Window, div, px,
};
use gpui_component::tooltip::Tooltip;
use zalo_content::text::{TextCodeSegment, parse_text_code_and_vouchers};
use zalo_domain::i18n::{Lang, t};
use zaly_state::AppRegistry;

use crate::design::icons::{IconKind, icon};
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

use super::text_select::{TrackedHtmlTextProps, render_tracked_html_text};

const COPIED_BADGE_TTL: Duration = Duration::from_millis(1600);

/// Scoped per-`App` GPUI global tracking the most recently copied code/voucher badge.
#[derive(Default)]
pub(super) struct CopiedBadgeGlobal {
    last_copied: Option<(String, Instant)>,
}

impl Global for CopiedBadgeGlobal {}

pub(super) fn is_recently_copied(copy_key: &str, cx: &App) -> bool {
    cx.try_global::<CopiedBadgeGlobal>()
        .and_then(|g| g.last_copied.as_ref())
        .is_some_and(|(k, at)| k == copy_key && at.elapsed() < COPIED_BADGE_TTL)
}

pub(super) fn trigger_click_copy(
    copy_key: String,
    payload: String,
    toast_msg: String,
    cx: &mut App,
) {
    if payload.trim().is_empty() {
        return;
    }
    cx.write_to_clipboard(ClipboardItem::new_string(payload));
    {
        let g = cx.default_global::<CopiedBadgeGlobal>();
        g.last_copied = Some((copy_key.clone(), Instant::now()));
    }
    if let Some(reg) = AppRegistry::try_get(cx).cloned() {
        reg.show_toast(toast_msg, false, cx);
        reg.chat.update(cx, |_, cx| cx.notify());
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        cx.background_executor().timer(COPIED_BADGE_TTL).await;
        cx.update(|cx| {
            let mut cleared = false;
            if cx.has_global::<CopiedBadgeGlobal>() {
                let g = cx.global_mut::<CopiedBadgeGlobal>();
                if g.last_copied
                    .as_ref()
                    .is_some_and(|(k, at)| k == &copy_key && at.elapsed() >= COPIED_BADGE_TTL)
                {
                    g.last_copied = None;
                    cleared = true;
                }
            }
            if cleared && let Some(reg) = AppRegistry::try_get(cx).cloned() {
                reg.chat.update(cx, |_, cx| cx.notify());
            }
        });
    })
    .detach();
}

/// Returns `true` when `text` contains at least one code block, inline code span, or voucher code.
pub fn text_has_code_or_voucher(text: &str) -> bool {
    parse_text_code_and_vouchers(text).iter().any(|seg| {
        matches!(
            seg,
            TextCodeSegment::InlineCode(_)
                | TextCodeSegment::CodeBlock { .. }
                | TextCodeSegment::VoucherCode(_)
        )
    })
}

fn escape_html_code(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\n' => out.push_str("<br/>"),
            _ => out.push(ch),
        }
    }
    out
}

pub(super) struct CodeBlockProps<'a> {
    pub seed: u64,
    pub seg_idx: usize,
    pub language: Option<&'a str>,
    pub code: &'a str,
    pub max_w: f32,
    pub pal: Palette,
    pub lang: Lang,
}

/// Render a fenced code block with optional language label, selectable body, and click-to-copy header button.
pub(super) fn render_code_block(
    props: CodeBlockProps<'_>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let CodeBlockProps {
        seed,
        seg_idx,
        language,
        code,
        max_w,
        pal,
        lang,
    } = props;
    let copy_key = format!("cb-{seed:x}-{seg_idx}");
    let copied = is_recently_copied(&copy_key, cx);
    let lang_badge = language
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_uppercase())
        .unwrap_or_else(|| "CODE".to_string());

    let code_owned = code.to_string();
    let ckey_click = copy_key.clone();
    let toast = t(lang, "Đã sao chép đoạn mã", "Copied code snippet").to_string();

    let hdr_bg = if pal.is_dark {
        pal.black_alpha(0.32)
    } else {
        pal.neutral_tint(0.06, 0.08)
    };
    let body_bg = if pal.is_dark {
        pal.black_alpha(0.22)
    } else {
        pal.surface
    };

    let code_id = ElementId::Name(SharedString::from(format!("codeblk-tv-{seed:x}-{seg_idx}")));
    let copy_btn_id = ElementId::Name(SharedString::from(format!("codeblk-cp-{seed:x}-{seg_idx}")));
    let code_html = format!("<code>{}</code>", escape_html_code(code));

    div()
        .w(px(max_w))
        .max_w_full()
        .min_w(px(0.0))
        .my(px(3.0))
        .rounded(px(Radius::MD))
        .overflow_hidden()
        .bg(body_bg)
        .border_1()
        .border_color(if copied { pal.green } else { pal.border_strong })
        .flex()
        .flex_col()
        .child(
            div()
                .w_full()
                .px(px(10.0))
                .py(px(5.0))
                .bg(hdr_bg)
                .border_b_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .text_size(pal.fs(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.muted)
                        .child(lang_badge),
                )
                .child(
                    div()
                        .id(copy_btn_id)
                        .px(px(7.0))
                        .py(px(2.0))
                        .rounded(px(Radius::MENU_ITEM))
                        .bg(if copied {
                            pal.green_alpha(0.18)
                        } else {
                            pal.surface2
                        })
                        .border_1()
                        .border_color(if copied { pal.green } else { pal.border })
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .text_size(pal.fs(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if copied { pal.green } else { pal.text2 })
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            trigger_click_copy(
                                ckey_click.clone(),
                                code_owned.clone(),
                                toast.clone(),
                                cx,
                            );
                        })
                        .child(icon(
                            if copied {
                                IconKind::Check
                            } else {
                                IconKind::Copy
                            },
                            11.5,
                            if copied { pal.green } else { pal.muted },
                        ))
                        .child(if copied {
                            t(lang, "Đã sao chép", "Copied")
                        } else {
                            t(lang, "Sao chép", "Copy")
                        }),
                ),
        )
        .child(
            div()
                .w_full()
                .min_w(px(0.0))
                .px(px(10.0))
                .py(px(7.0))
                .child(render_tracked_html_text(
                    TrackedHtmlTextProps {
                        msg_idx: None,
                        id: code_id,
                        html: &code_html,
                        font_px: 13.0,
                        line_h: px(18.0),
                        color: pal.text,
                        pal,
                    },
                    window,
                    cx,
                )),
        )
        .into_any_element()
}

/// Render an inline `` `code` `` pill that copies its contents on click.
pub(super) fn render_inline_code_pill(
    seed: u64,
    seg_idx: usize,
    code: &str,
    font_px: f32,
    pal: Palette,
    lang: Lang,
    cx: &App,
) -> AnyElement {
    let copy_key = format!("ic-{seed:x}-{seg_idx}");
    let copied = is_recently_copied(&copy_key, cx);
    let code_owned = code.to_string();
    let toast = if lang.is_en() {
        format!("Copied code: {code}")
    } else {
        format!("Đã sao chép mã: {code}")
    };
    let tip = if copied {
        t(lang, "Đã sao chép!", "Copied!")
    } else {
        t(lang, "Bấm để sao chép mã", "Click to copy code")
    };

    div()
        .id(ElementId::Name(SharedString::from(copy_key.clone())))
        .max_w_full()
        .min_w(px(0.0))
        .mx(px(1.5))
        .px(px(5.5))
        .py(px(1.0))
        .rounded(px(Radius::MENU_ITEM))
        .bg(if copied {
            pal.green_alpha(0.18)
        } else if pal.is_dark {
            pal.black_alpha(0.28)
        } else {
            pal.neutral_tint(0.06, 0.08)
        })
        .border_1()
        .border_color(if copied { pal.green } else { pal.border })
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(4.0))
        .cursor_pointer()
        .hover(move |s| s.border_color(pal.accent2))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            trigger_click_copy(copy_key.clone(), code_owned.clone(), toast.clone(), cx);
        })
        .child(
            div()
                .text_size(pal.fs((font_px - 1.0).round().max(TypeScale::CALLOUT)))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if copied { pal.green } else { pal.text })
                .child(code.to_string()),
        )
        .when(copied, |el| {
            el.child(icon(IconKind::Check, 11.0, pal.green))
        })
        .into_any_element()
}

/// Render a detected voucher/promo code badge that copies the code on click with visual confirmation.
pub(super) fn render_voucher_pill(
    seed: u64,
    seg_idx: usize,
    code: &str,
    font_px: f32,
    pal: Palette,
    lang: Lang,
    cx: &App,
) -> AnyElement {
    let copy_key = format!("vc-{seed:x}-{seg_idx}");
    let copied = is_recently_copied(&copy_key, cx);
    let code_owned = code.to_string();
    let toast = if lang.is_en() {
        format!("Copied voucher code: {code}")
    } else {
        format!("Đã sao chép mã ưu đãi: {code}")
    };
    let tip = if copied {
        t(lang, "Đã sao chép mã!", "Code copied!")
    } else {
        t(lang, "Bấm để sao chép mã", "Click to copy code")
    };

    div()
        .id(ElementId::Name(SharedString::from(copy_key.clone())))
        .max_w_full()
        .min_w(px(0.0))
        .mx(px(1.5))
        .px(px(6.5))
        .py(px(1.0))
        .rounded(px(Radius::MENU_ITEM))
        .bg(if copied {
            pal.green_alpha(0.18)
        } else {
            pal.accent_soft
        })
        .border_1()
        .border_color(if copied { pal.green } else { pal.accent2 })
        .flex()
        .flex_shrink_0()
        .items_center()
        .gap(px(4.0))
        .cursor_pointer()
        .hover(move |s| s.bg(pal.surface3))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            trigger_click_copy(copy_key.clone(), code_owned.clone(), toast.clone(), cx);
        })
        .child(icon(
            if copied {
                IconKind::Check
            } else {
                IconKind::Copy
            },
            11.0,
            if copied { pal.green } else { pal.accent_fg },
        ))
        .child(
            div()
                .text_size(pal.fs((font_px - 1.0).round().max(TypeScale::CALLOUT)))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if copied { pal.green } else { pal.accent_fg })
                .child(if copied {
                    format!("{code} · {}", t(lang, "Đã chép", "Copied"))
                } else {
                    code.to_string()
                }),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::text_has_code_or_voucher;
    use zalo_content::text::{
        TextCodeSegment, extract_voucher_codes, parse_text_code_and_vouchers,
    };

    #[test]
    fn code_blocks_inline_code_and_vouchers_detect_and_parse_cleanly() {
        let sample = "Mã giảm giá: ZALO50K, dùng `cargo test` hoặc:\n```rust\nlet x = 1;\n```";
        assert!(text_has_code_or_voucher(sample));
        assert!(!text_has_code_or_voucher("Xin chào mọi người"));

        let spans = parse_text_code_and_vouchers(sample);
        assert!(spans.iter().any(|s| matches!(
            s,
            TextCodeSegment::VoucherCode(v) if v == "ZALO50K"
        )));
        assert!(spans.iter().any(|s| matches!(
            s,
            TextCodeSegment::InlineCode(c) if c == "cargo test"
        )));
        assert!(spans.iter().any(|s| matches!(
            s,
            TextCodeSegment::CodeBlock { language, code }
                if language.as_deref() == Some("rust") && code.contains("let x = 1;")
        )));

        let vouchers = extract_voucher_codes("Nhập mã SALE2026 hoặc OTP 123456 ngay");
        assert!(vouchers.iter().any(|v| v == "SALE2026"));
    }
}
