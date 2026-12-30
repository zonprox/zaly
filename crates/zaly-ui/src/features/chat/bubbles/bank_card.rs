//! VietQR / bank account transfer card (`zinstant` / bank card syntax) rendering.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ElementId, FontWeight, MouseButton, SharedString, div, linear_color_stop,
    linear_gradient, px,
};
use gpui_component::tooltip::Tooltip;
use zalo_content::text::bank_card::{BankCardInfo, parse_bank_syntax};
use zalo_content::text::looks_like_raw_json;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::format::hash_text_seed;
use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{AsyncImgProps, render_async_img};
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, bank_card_colors};

#[derive(Clone)]
enum BankCardLoad {
    Loading,
    Ready(BankCardInfo),
    Failed,
}

fn resolve_bankcard_state(data_url: &str, cx: &mut App) -> BankCardLoad {
    let url = data_url.trim();
    if url.is_empty() {
        return BankCardLoad::Failed;
    }
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return BankCardLoad::Failed;
    }
    if let Some(entry) = reg.chat.read(cx).bankcards.get(url) {
        return match entry {
            Some(info) => BankCardLoad::Ready(info.clone()),
            None => BankCardLoad::Failed,
        };
    }
    if !reg.chat.read(cx).bankcards_inflight.contains(url) {
        actions::media::resolve_bankcard(url.to_string(), cx);
    }
    BankCardLoad::Loading
}

pub(super) fn render_zinstant_bank_bubble(
    msg: &domain::Message,
    att: &domain::Attachment,
    pal: Palette,
    lang: Lang,
    cx: &mut App,
) -> AnyElement {
    let fallback_parsed = parse_bank_syntax(&att.detail);
    match resolve_bankcard_state(&att.url, cx) {
        BankCardLoad::Ready(info) => render_bank_card(msg, &info, pal, lang, cx),
        BankCardLoad::Loading => {
            if let Some(info) = fallback_parsed {
                return render_bank_card(msg, &info, pal, lang, cx);
            }
            let (_, _, compact_bg) = bank_card_colors(pal.is_dark);
            div()
                .w(px(286.0))
                .max_w_full()
                .p(px(10.0))
                .rounded(px(Radius::LG))
                .bg(compact_bg)
                .border_1()
                .border_color(pal.accent_alpha(if pal.is_dark { 0.30 } else { 0.22 }))
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .size(px(34.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.accent_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .text_size(pal.fs(11.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.accent_fg)
                        .child("QR"),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(pal.fs(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .child(t(lang, "Tài khoản ngân hàng", "Bank account")),
                        )
                        .child(div().text_size(pal.fs(11.0)).text_color(pal.muted).child(t(
                            lang,
                            "Đang tải thông tin chuyển khoản…",
                            "Loading transfer details…",
                        ))),
                )
                .into_any_element()
        }
        BankCardLoad::Failed => {
            if let Some(info) = fallback_parsed {
                return render_bank_card(msg, &info, pal, lang, cx);
            }
            let detail_txt =
                if !att.detail.trim().is_empty() && !looks_like_raw_json(att.detail.trim()) {
                    att.detail.trim().to_string()
                } else {
                    t(
                        lang,
                        "Không tải được thẻ tài khoản (đã hết hạn hoặc lỗi mạng)",
                        "Could not load bank card details",
                    )
                    .to_string()
                };
            div()
                .w(px(286.0))
                .max_w_full()
                .p(px(10.0))
                .rounded(px(Radius::LG))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border_strong)
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .text_size(pal.fs(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .child(t(lang, "Tài khoản ngân hàng", "Bank account")),
                )
                .child(
                    div()
                        .text_size(pal.fs(12.0))
                        .text_color(pal.muted)
                        .child(detail_txt),
                )
                .into_any_element()
        }
    }
}

pub(super) fn render_bank_card(
    msg: &domain::Message,
    bank: &BankCardInfo,
    pal: Palette,
    lang: Lang,
    cx: &mut App,
) -> AnyElement {
    let qr_url = bank.vietqr_url();
    let seed = hash_text_seed(&format!("{}-{}-{}", bank.bin, bank.account_no, bank.holder));
    let acc_copy = bank.account_no.clone();
    let full_copy = if bank.holder.trim().is_empty() {
        format!("{} {}", bank.short_name, bank.account_no)
    } else {
        format!(
            "{} {} - {}",
            bank.short_name,
            bank.account_no,
            bank.holder.trim()
        )
    };
    let active_tid = AppRegistry::get(cx)
        .conversation
        .read(cx)
        .active
        .clone()
        .unwrap_or_default();

    let (grad_top, grad_bottom, _) = bank_card_colors(pal.is_dark);
    let card_bg = linear_gradient(
        150.0,
        linear_color_stop(grad_top, 0.0),
        linear_color_stop(grad_bottom, 1.0),
    );

    let head = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .child(
            div()
                .px(px(7.0))
                .py(px(3.0))
                .rounded(px(Radius::MENU_ITEM))
                .bg(pal.accent)
                .text_size(pal.fs(11.0))
                .font_weight(FontWeight::BOLD)
                .text_color(pal.accent_ink)
                .flex_shrink_0()
                .child(bank.short_name.clone()),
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
                        .text_size(pal.fs(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .truncate()
                        .child(bank.bank_name.clone()),
                )
                .child(div().text_size(pal.fs(11.0)).text_color(pal.muted).child(t(
                    lang,
                    "Chuyển khoản nhanh VietQR",
                    "VietQR Quick Transfer",
                ))),
        );

    let mut body = div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(2.5))
                .child(div().text_size(pal.fs(11.0)).text_color(pal.muted).child(t(
                    lang,
                    "Số tài khoản",
                    "Account number",
                )))
                .child(
                    div()
                        .text_size(pal.fs(15.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text)
                        .child(bank.account_no.clone()),
                )
                .when(!bank.holder.trim().is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text2)
                            .truncate()
                            .child(bank.holder.trim().to_string()),
                    )
                }),
        );

    if !qr_url.is_empty() {
        let q = qr_url.clone();
        let tid_lb = active_tid;
        let msg_id_lb = msg.id.clone();
        let cli_id_lb = msg.cli_id.clone();
        body = body.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "bnk-qr-{seed:x}"
                ))))
                .cursor_pointer()
                .rounded(px(Radius::SM))
                .overflow_hidden()
                .bg(pal.white())
                .p(px(4.0))
                .border_1()
                .border_color(pal.neutral_tint(0.08, 0.08))
                .flex_shrink_0()
                .tooltip(move |window, cx| {
                    Tooltip::new(t(
                        lang,
                        "Phóng to mã VietQR để quét",
                        "Enlarge VietQR to scan",
                    ))
                    .build(window, cx)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    actions::media::open_media_lightbox(
                        q.clone(),
                        q.clone(),
                        false,
                        tid_lb.clone(),
                        msg_id_lb.clone(),
                        cli_id_lb.clone(),
                        cx,
                    );
                })
                .child(render_async_img(
                    AsyncImgProps {
                        src: &qr_url,
                        width_hint: 180,
                        rot: 0,
                        w: 82.0,
                        h: 82.0,
                        radius: 5.0,
                        pal,
                    },
                    cx,
                )),
        );
    }

    let acts = div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .pt(px(7.0))
        .border_t_1()
        .border_color(pal.accent_alpha(if pal.is_dark { 0.22 } else { 0.16 }))
        .child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "bnk-cp-{seed:x}"
                ))))
                .flex_1()
                .py(px(5.5))
                .px(px(8.0))
                .rounded(px(Radius::SM))
                .bg(pal.accent)
                .flex()
                .items_center()
                .justify_center()
                .gap(px(5.0))
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.accent_ink)
                .cursor_pointer()
                .hover(move |s| s.bg(pal.accent2))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    actions::message_archive::copy_text(&acc_copy, cx);
                })
                .child(icon(IconKind::Copy, 11.5, pal.accent_ink))
                .child(t(lang, "Chép STK", "Copy account")),
        )
        .child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "bnk-cpa-{seed:x}"
                ))))
                .flex_1()
                .py(px(5.5))
                .px(px(8.0))
                .rounded(px(Radius::SM))
                .bg(pal.white_alpha(if pal.is_dark { 0.08 } else { 0.85 }))
                .border_1()
                .border_color(pal.accent_alpha(if pal.is_dark { 0.24 } else { 0.18 }))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(5.0))
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.text)
                .cursor_pointer()
                .hover(move |s| s.bg(pal.accent_soft))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    actions::message_archive::copy_text(&full_copy, cx);
                })
                .child(t(lang, "Chép tất cả", "Copy all")),
        );

    div()
        .w(px(300.0))
        .max_w_full()
        .mt(px(2.0))
        .p(px(11.0))
        .rounded(px(Radius::LG))
        .bg(card_bg)
        .border_1()
        .border_color(pal.accent_alpha(if pal.is_dark { 0.32 } else { 0.24 }))
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(head)
        .child(body)
        .child(acts)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use zalo_content::text::bank_card::parse_bankcard_html;
    use zalo_domain::i18n::Lang;

    #[test]
    fn parse_bankcard_html_extracts_bin_account_bank_and_holder() {
        let html = r#"<div class="bank_card"><span id="bank_bin">970436</span><div class="bank_info">Vietcombank</div><div class="number_text">0123456789</div><div class="account_name">NGUYEN VAN A</div></div>"#;
        let card = parse_bankcard_html(html, Lang::En).expect("bankcard parsed");
        assert_eq!(card.bin, "970436");
        assert_eq!(card.short_name, "VCB");
        assert_eq!(card.bank_name, "Vietcombank");
        assert_eq!(card.account_no, "0123456789");
        assert_eq!(card.holder, "NGUYEN VAN A");
        assert_eq!(card.vietqr_url(), "vietqr://970436/0123456789");
        assert!(!card.vietqr_url().starts_with("https://"));
    }

    #[test]
    fn parse_bankcard_html_falls_back_to_plain_text_bank_syntax() {
        let html = "<html><body><p>MB Bank</p><p>9988776655</p><p>TRAN VAN B</p></body></html>";
        let card = parse_bankcard_html(html, Lang::En).expect("fallback syntax parsed");
        assert_eq!(card.bin, "970422");
        assert_eq!(card.short_name, "MB");
        assert_eq!(card.account_no, "9988776655");
    }
}
