//! Pure GPUI QR login screen (400×640).

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, FontWeight, ImageSource, ObjectFit, RenderImage, Window, div, img, px,
};
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::settings::ShellSettingsPatch;
use zaly_state::{AppRegistry, actions::auth};

use crate::design::brand::zaly_brand_mark;
use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::request_image;
use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::button::{
    ButtonShape, ButtonSize, ButtonStyle, ButtonVariant, apple_button,
};
use crate::design::theme::palette_from_app;
use crate::design::tokens::{Elevation, Radius, TypeScale};

fn decode_qr_image(raw: &str, cx: &mut App) -> Option<Arc<RenderImage>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let src = if trimmed.starts_with("data:image/") {
        trimmed.to_string()
    } else {
        format!("data:image/png;base64,{trimmed}")
    };
    request_image(&src, 0, 0, cx)
}

/// Render the full QR login screen (400×640, auto-centered when the window is larger).
pub fn render_login(_window: &mut Window, cx: &mut App) -> AnyElement {
    let reg = AppRegistry::get(cx);
    let lang = reg.settings.read(cx).lang();
    let (qr_raw, qr_busy, qr_name, qr_avatar, qr_msg, qr_err) = {
        let s = reg.session.read(cx);
        (
            s.qr_image.clone(),
            s.qr_busy,
            s.qr_name.clone(),
            s.qr_avatar.clone(),
            s.qr_msg.clone(),
            s.qr_err,
        )
    };
    let pal = palette_from_app(cx);
    let has_qr = qr_raw.is_some();
    let qr_render_img = qr_raw.as_deref().and_then(|raw| decode_qr_image(raw, cx));
    let logo_el = zaly_brand_mark(36.0, pal, cx);

    let next_lang = if lang == Lang::Vi { "en" } else { "vi" };
    let lang_btn_label = if lang == Lang::Vi {
        "English"
    } else {
        "Tiếng Việt"
    };
    let lang_tip = t(
        lang,
        "Chuyển ngôn ngữ sang tiếng Anh",
        "Switch language to Vietnamese",
    );
    let lang_toggle = div()
        .id("login-lang-toggle-wrap")
        .tooltip(move |window, cx| Tooltip::new(lang_tip).build(window, cx))
        .child(apple_button(
            "login-lang-toggle",
            lang_btn_label,
            ButtonStyle {
                variant: ButtonVariant::Secondary,
                size: ButtonSize::Sm,
                shape: ButtonShape::Capsule,
                leading_icon: Some(IconKind::Globe),
                disabled: false,
            },
            pal,
            move |_, cx| {
                let reg = AppRegistry::cloned(cx);
                let patch = ShellSettingsPatch {
                    lang: Some(next_lang.to_string()),
                    ..Default::default()
                };
                let _ = reg.update_shell_settings(&patch, cx);
            },
        ));

    let brand_header = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(11.0))
                .child(logo_el)
                .child(
                    div()
                        .text_size(pal.fs(19.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text)
                        .child("Zaly"),
                ),
        )
        .child(lang_toggle);

    let is_scanned = !qr_avatar.is_empty() || !qr_name.is_empty();
    let qr_inner: AnyElement = if is_scanned {
        let display_name = if qr_name.is_empty() {
            t(lang, "Đã quét mã QR", "QR scanned").to_string()
        } else {
            qr_name
        };
        div()
            .size(px(224.0))
            .rounded(px(Radius::SHEET))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.green_alpha(0.38))
            .p(px(18.0))
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .child(
                div()
                    .relative()
                    .child(render_avatar(
                        &qr_avatar,
                        &display_name,
                        60.0,
                        false,
                        pal,
                        cx,
                    ))
                    .child(
                        div()
                            .absolute()
                            .right(px(-2.0))
                            .bottom(px(-2.0))
                            .size(px(22.0))
                            .rounded_full()
                            .bg(pal.green)
                            .border_2()
                            .border_color(pal.surface)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(IconKind::Check, 12.0, pal.white())),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .max_w_full()
                            .text_size(pal.fs(TypeScale::TITLE2))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text)
                            .truncate()
                            .child(display_name),
                    )
                    .child(
                        div()
                            .text_size(pal.fs(TypeScale::CALLOUT))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.green_fg)
                            .text_center()
                            .child(t(lang, "Xác nhận trên điện thoại", "Confirm on your phone")),
                    ),
            )
            .into_any_element()
    } else if let Some(qr_img) = qr_render_img {
        let qr_plate_bg = if pal.is_dark {
            pal.qr_plate_bg()
        } else {
            pal.white()
        };
        div()
            .size(px(224.0))
            .rounded(px(Radius::SHEET))
            .bg(qr_plate_bg)
            .border_1()
            .border_color(pal.border_strong)
            .flex()
            .items_center()
            .justify_center()
            .p(px(12.0))
            .child(
                img(ImageSource::Render(qr_img))
                    .size(px(200.0))
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element()
    } else {
        let placeholder_text = if qr_busy {
            t(lang, "Đang tạo mã QR…", "Generating QR code…")
        } else {
            t(lang, "Mã QR sẽ hiện ở đây", "QR code will appear here")
        };
        div()
            .size(px(224.0))
            .rounded(px(Radius::SHEET))
            .bg(pal.surface2)
            .border_1()
            .border_color(pal.border_strong)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .px(px(18.0))
            .child(
                div()
                    .size(px(44.0))
                    .rounded_full()
                    .bg(pal.accent_soft)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(
                        if qr_busy {
                            IconKind::Sync
                        } else {
                            IconKind::Refresh
                        },
                        20.0,
                        pal.accent_fg,
                    )),
            )
            .child(
                div()
                    .text_size(pal.fs(TypeScale::CALLOUT))
                    .text_color(pal.muted)
                    .text_center()
                    .child(placeholder_text),
            )
            .into_any_element()
    };

    let status_text = if is_scanned && !qr_err {
        t(
            lang,
            "Nhấn \"Đăng nhập\" trên ứng dụng Zalo di động",
            "Tap \"Log in\" in your Zalo mobile app",
        )
        .to_string()
    } else if qr_msg.trim().is_empty() {
        if has_qr {
            t(
                lang,
                "Mở Zalo trên điện thoại và quét mã QR",
                "Open Zalo on your phone and scan this QR",
            )
            .to_string()
        } else {
            t(
                lang,
                "Nhấn Lấy mã QR để đăng nhập",
                "Click Get QR to sign in",
            )
            .to_string()
        }
    } else {
        qr_msg
    };

    let status_el = if qr_err {
        div()
            .w_full()
            .px(px(12.0))
            .py(px(8.0))
            .rounded(px(Radius::MD))
            .bg(pal.danger_alpha(if pal.is_dark { 0.14 } else { 0.10 }))
            .border_1()
            .border_color(pal.danger_alpha(0.32))
            .text_size(pal.fs(TypeScale::CALLOUT))
            .text_color(pal.danger_fg)
            .text_center()
            .child(status_text)
    } else {
        div()
            .w_full()
            .text_size(pal.fs(TypeScale::CALLOUT))
            .text_color(pal.muted)
            .text_center()
            .child(status_text)
    };

    let mut actions = div()
        .flex()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .w_full();

    if is_scanned {
        let cancel_btn = apple_button(
            "login-cancel-qr",
            t(lang, "Huỷ", "Cancel"),
            ButtonStyle {
                variant: ButtonVariant::Secondary,
                size: ButtonSize::Md,
                shape: ButtonShape::Capsule,
                leading_icon: None,
                disabled: qr_busy,
            },
            pal,
            move |_, cx| {
                auth::cancel_qr(cx);
            },
        );
        actions = actions.child(cancel_btn);
    }

    let refresh_label = if qr_busy {
        t(lang, "Đang tạo mã…", "Generating…")
    } else if is_scanned {
        t(lang, "Quét mã khác", "Scan Another QR")
    } else if has_qr {
        t(lang, "Lấy mã mới", "New QR Code")
    } else {
        t(lang, "Lấy mã QR", "Get QR Code")
    };
    let refresh_variant = if !has_qr || qr_err {
        ButtonVariant::Primary
    } else {
        ButtonVariant::Secondary
    };
    let refresh_btn = apple_button(
        "login-refresh-qr",
        refresh_label,
        ButtonStyle {
            variant: refresh_variant,
            size: ButtonSize::Md,
            shape: ButtonShape::Capsule,
            leading_icon: if qr_busy {
                Some(IconKind::Sync)
            } else if has_qr && !qr_err {
                Some(IconKind::Refresh)
            } else {
                None
            },
            disabled: qr_busy,
        },
        pal,
        move |_, cx| {
            auth::start_qr(cx);
        },
    );
    actions = actions.child(refresh_btn);

    div()
        .id("login-screen")
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .p(px(20.0))
        .child(
            div()
                .w_full()
                .max_w(px(360.0))
                .rounded(px(Radius::CARD))
                .bg(pal.bg2)
                .border_1()
                .border_color(pal.border_strong)
                .shadow(Elevation::sheet(pal.is_dark))
                .p(px(28.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(22.0))
                .child(brand_header)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(14.0))
                        .child(qr_inner)
                        .child(status_el)
                        .child(actions),
                ),
        )
        .into_any_element()
}
