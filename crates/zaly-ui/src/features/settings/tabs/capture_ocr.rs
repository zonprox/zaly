//! Capture & OCR Settings tab: screenshot capture shortcuts with ShareX-style OS availability
//! status, quick test capture triggers, and local OCR engine + PP-OCRv5 pack manager.

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, SharedString, div, px, relative};
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::capture::{
    CaptureMode, HotkeyAvailability, OcrLanguagePack, OcrPackStatus,
};
use zalo_domain::model::settings::{ShellSettings, ShellSettingsPatch};
use zaly_state::{AppRegistry, SettingsTab, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::badge::pill_badge;
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

use super::super::apply_shell_patch;
use super::super::modal::SettingsModalView;
use super::{GroupedToggleRowProps, grouped_toggle_row, section_title};

pub(super) fn availability_dot(
    id: impl Into<gpui::ElementId>,
    avail: HotkeyAvailability,
    lang: Lang,
    pal: Palette,
) -> AnyElement {
    let color = match avail {
        HotkeyAvailability::Available => pal.green,
        HotkeyAvailability::Conflict => pal.danger_fg,
        HotkeyAvailability::Unknown => pal.amber,
    };
    let tip = SharedString::from(avail.label(lang));
    div()
        .id(id)
        .size(px(9.0))
        .rounded_full()
        .bg(color)
        .flex_shrink_0()
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .into_any_element()
}

impl SettingsModalView {
    pub(in crate::features::settings) fn render_capture_ocr_tab(
        &self,
        lang: Lang,
        cfg: &ShellSettings,
        pal: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let (pack_statuses, probes) = {
            let s = AppRegistry::get(cx).settings.read(cx);
            (s.ocr_pack_statuses.clone(), s.hotkey_probes.clone())
        };
        let avail_inc = probes
            .get(&cfg.screenshot_hotkey)
            .copied()
            .unwrap_or(HotkeyAvailability::Unknown);
        let avail_hide = probes
            .get(&cfg.screenshot_hide_hotkey)
            .copied()
            .unwrap_or(HotkeyAvailability::Unknown);
        let view_hk = cx.entity().clone();

        let capture_card = div()
            .w_full()
            .rounded(px(Radius::LG))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .px(px(14.0))
                    .py(px(11.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .min_w_0()
                            .child(icon(IconKind::Monitor, 16.0, pal.accent_fg))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(pal.fs(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.text)
                                            .child(t(
                                                lang,
                                                "Chụp màn hình (kèm Zaly)",
                                                "Screenshot (with Zaly visible)",
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(pal.fs(TypeScale::CALLOUT))
                                            .text_color(pal.muted)
                                            .child(t(
                                                lang,
                                                "Chụp màn hình hiện tại 1:1 kèm công cụ vẽ & đọc chữ",
                                                "1:1 active display capture with annotation & OCR",
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .flex_shrink_0()
                            .child(availability_dot("cap-dot-inc", avail_inc, lang, pal))
                            .child(pill_badge(
                                if cfg.screenshot_hotkey.is_empty() {
                                    t(lang, "Chưa đặt", "Unset").to_string()
                                } else {
                                    cfg.screenshot_hotkey.clone()
                                },
                                pal.surface2,
                                pal.text,
                            ))
                            .child(
                                div()
                                    .id("cap-test-inc")
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border())
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent_fg)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.accent_hover()))
                                    .on_click(|_, _, cx| {
                                        cx.stop_propagation();
                                        actions::screenshot::request_screenshot(
                                            CaptureMode::IncludeWindow,
                                            cx,
                                        );
                                    })
                                    .child(t(lang, "Chụp ngay", "Capture")),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .px(px(14.0))
                    .py(px(11.0))
                    .border_t_1()
                    .border_color(pal.line_soft)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .min_w_0()
                            .child(icon(IconKind::EyeOff, 16.0, pal.accent_fg))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(pal.fs(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.text)
                                            .child(t(
                                                lang,
                                                "Ẩn Zaly rồi chụp màn hình",
                                                "Hide Zaly & capture screenshot",
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(pal.fs(TypeScale::CALLOUT))
                                            .text_color(pal.muted)
                                            .child(t(
                                                lang,
                                                "Tạm ẩn cửa sổ Zaly rồi bật trình chỉnh sửa ngay phía trước",
                                                "Temporarily hides Zaly and brings the editor to the front",
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .flex_shrink_0()
                            .child(availability_dot("cap-dot-hide", avail_hide, lang, pal))
                            .child(pill_badge(
                                if cfg.screenshot_hide_hotkey.is_empty() {
                                    t(lang, "Chưa đặt", "Unset").to_string()
                                } else {
                                    cfg.screenshot_hide_hotkey.clone()
                                },
                                pal.surface2,
                                pal.text,
                            ))
                            .child(
                                div()
                                    .id("cap-test-hide")
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.surface2)
                                    .border_1()
                                    .border_color(pal.border)
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .on_click(|_, _, cx| {
                                        cx.stop_propagation();
                                        actions::screenshot::request_screenshot(
                                            CaptureMode::HideWindow,
                                            cx,
                                        );
                                    })
                                    .child(t(lang, "Chụp ẩn", "Hide & capture")),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .px(px(14.0))
                    .py(px(9.0))
                    .border_t_1()
                    .border_color(pal.line_soft)
                    .bg(pal.surface2)
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(pal.fs(TypeScale::CALLOUT))
                            .text_color(pal.muted)
                            .child(t(
                                lang,
                                "Xanh: khả dụng · Đỏ: trùng ứng dụng khác · Vàng: không thể thăm dò",
                                "Green: available · Red: claimed by another app · Yellow: cannot probe",
                            )),
                    )
                    .child(
                        div()
                            .id("cap-goto-hotkeys")
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(Radius::SM))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border)
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.accent_fg)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.accent_soft))
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                view_hk.update(cx, |this, cx| {
                                    this.set_tab(SettingsTab::Hotkeys, window, cx);
                                });
                            })
                            .child(t(lang, "Đổi phím tắt…", "Customize hotkeys…")),
                    ),
            );

        let ocr_toggles = div()
            .w_full()
            .rounded(px(Radius::LG))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(grouped_toggle_row(
                GroupedToggleRowProps {
                    id: "set-ocr-enabled",
                    kind: IconKind::Sparkles,
                    title: t(lang, "Bật nhận diện chữ cục bộ (OCR)", "Enable local OCR").into(),
                    desc: t(
                        lang,
                        "Đọc chữ ngay trên máy trong trình chụp ảnh, trình xem ảnh và menu chuột phải",
                        "Recognize text 100% locally in screenshots, image viewer, and message menus",
                    )
                    .into(),
                    checked: cfg.ocr_enabled,
                    disabled: false,
                    with_top_divider: false,
                    pal,
                },
                move |v, window, cx| {
                    apply_shell_patch(
                        ShellSettingsPatch {
                            ocr_enabled: Some(v),
                            ..Default::default()
                        },
                        Some(window),
                        cx,
                    );
                },
            ))
            .child(grouped_toggle_row(
                GroupedToggleRowProps {
                    id: "set-ocr-auto-lb",
                    kind: IconKind::Eye,
                    title: t(
                        lang,
                        "Tự phát hiện ảnh có chữ khi xem",
                        "Auto-detect text in image viewer",
                    )
                    .into(),
                    desc: t(
                        lang,
                        "Làm nổi bật nút Đọc chữ khi ảnh mở trong Lightbox có chứa văn bản",
                        "Highlights the Read Text button automatically when an opened photo has text",
                    )
                    .into(),
                    checked: cfg.ocr_auto_detect_lightbox,
                    disabled: !cfg.ocr_enabled,
                    with_top_divider: true,
                    pal,
                },
                move |v, window, cx| {
                    apply_shell_patch(
                        ShellSettingsPatch {
                            ocr_auto_detect_lightbox: Some(v),
                            ..Default::default()
                        },
                        Some(window),
                        cx,
                    );
                },
            ));

        let engine_card: AnyElement = if actions::ocr::has_native_os_ocr() {
            div()
                .w_full()
                .p(px(14.0))
                .rounded(px(Radius::LG))
                .bg(pal.surface)
                .border_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .gap(px(12.0))
                .child(icon(IconKind::CheckCircle, 20.0, pal.green))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(pal.fs(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .child(t(
                                    lang,
                                    "Apple Vision OCR (Tích hợp sẵn · 0 MB)",
                                    "Apple Vision OCR (Built-in · 0 MB)",
                                )),
                        )
                        .child(
                            div()
                                .text_size(pal.fs(12.0))
                                .text_color(pal.muted)
                                .child(t(
                                    lang,
                                    "macOS tự động nhận diện tiếng Việt, tiếng Anh và đa ngôn ngữ hoàn toàn ngoại tuyến mà không cần tải mô hình.",
                                    "macOS automatically recognizes Vietnamese, English, and multi-language text offline with zero extra downloads.",
                                )),
                        ),
                )
                .into_any_element()
        } else {
            let active_pack = OcrLanguagePack::from_id(&cfg.ocr_active_pack);
            let mut packs_col = div()
                .w_full()
                .rounded(px(Radius::LG))
                .bg(pal.surface)
                .border_1()
                .border_color(pal.border)
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(
                    div()
                        .w_full()
                        .px(px(14.0))
                        .py(px(10.0))
                        .bg(pal.surface2)
                        .border_b_1()
                        .border_color(pal.line_soft)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(pal.fs(TypeScale::BODY))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .child(t(
                                    lang,
                                    "PP-OCRv5 Mobile ONNX (Thuần Rust · Xác thực SHA-256)",
                                    "PP-OCRv5 Mobile ONNX (Pure Rust · SHA-256 Verified)",
                                )),
                        )
                        .child(
                            div()
                                .text_size(pal.fs(TypeScale::CALLOUT))
                                .text_color(pal.muted)
                                .child(t(
                                    lang,
                                    "Tải theo nhu cầu · Lưu cục bộ",
                                    "On-demand · Stored locally",
                                )),
                        ),
                );

            for (i, pack) in OcrLanguagePack::ALL.into_iter().enumerate() {
                let status = pack_statuses
                    .get(&pack)
                    .cloned()
                    .unwrap_or(OcrPackStatus::NotInstalled);
                let is_active = active_pack == pack;

                let action_area: AnyElement = match &status {
                    OcrPackStatus::Downloading { pct } => {
                        let ratio = (*pct as f32 / 100.0).clamp(0.05, 1.0);
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .w(px(90.0))
                                    .h(px(6.0))
                                    .rounded_full()
                                    .bg(pal.surface3)
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(ratio))
                                            .rounded_full()
                                            .bg(pal.accent),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(pal.fs(TypeScale::CALLOUT))
                                    .text_color(pal.accent_fg)
                                    .child(format!("{pct}%")),
                            )
                            .into_any_element()
                    }
                    OcrPackStatus::Installed => div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(if is_active {
                            pill_badge(
                                t(lang, "Đang dùng", "Active").to_string(),
                                pal.green_alpha(if pal.is_dark { 0.16 } else { 0.12 }),
                                pal.green_fg,
                            )
                            .into_any_element()
                        } else {
                            div()
                                .id(("ocr-use", i))
                                .px(px(10.0))
                                .py(px(4.0))
                                .rounded(px(Radius::SM))
                                .bg(pal.accent_soft)
                                .text_size(pal.fs(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.accent_fg)
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.accent_hover()))
                                .on_click(move |_, window, cx| {
                                    cx.stop_propagation();
                                    apply_shell_patch(
                                        ShellSettingsPatch {
                                            ocr_active_pack: Some(pack.id().to_string()),
                                            ..Default::default()
                                        },
                                        Some(window),
                                        cx,
                                    );
                                })
                                .child(t(lang, "Chọn", "Use"))
                                .into_any_element()
                        })
                        .child(
                            div()
                                .id(("ocr-del", i))
                                .size(px(26.0))
                                .rounded(px(Radius::SM))
                                .bg(pal.surface2)
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.danger_alpha(0.16)))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    actions::ocr::delete_ocr_pack(pack, cx);
                                })
                                .child(icon(IconKind::Trash, 13.0, pal.danger_fg)),
                        )
                        .into_any_element(),
                    OcrPackStatus::NotInstalled | OcrPackStatus::Error(_) => div()
                        .id(("ocr-dl", i))
                        .px(px(11.0))
                        .py(px(5.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.accent)
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.accent_ink)
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.accent2))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            actions::ocr::download_ocr_pack(pack, cx);
                        })
                        .child(icon(IconKind::Download, 12.5, pal.accent_ink))
                        .child(t(lang, "Tải về", "Download"))
                        .into_any_element(),
                };

                let err_msg = match &status {
                    OcrPackStatus::Error(e) => Some(e.clone()),
                    _ => None,
                };

                packs_col = packs_col.child(
                    div()
                        .w_full()
                        .px(px(14.0))
                        .py(px(10.0))
                        .when(i > 0, |d| d.border_t_1().border_color(pal.line_soft))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .child(
                                            div()
                                                .text_size(pal.fs(13.0))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(pal.text)
                                                .child(pack.label(lang)),
                                        )
                                        .child(
                                            div()
                                                .text_size(pal.fs(11.0))
                                                .text_color(pal.muted)
                                                .child(format!("~{:.1} MB", pack.approx_mb())),
                                        ),
                                )
                                .when_some(err_msg, |el, msg| {
                                    el.child(
                                        div()
                                            .text_size(pal.fs(11.0))
                                            .text_color(pal.danger_fg)
                                            .truncate()
                                            .child(msg),
                                    )
                                }),
                        )
                        .child(action_area),
                );
            }

            packs_col.into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(section_title(
                t(lang, "Chụp màn hình", "Screenshot Capture"),
                pal,
            ))
            .child(capture_card)
            .child(div().mt(px(4.0)).child(section_title(
                t(lang, "Nhận diện chữ cục bộ (OCR)", "Local OCR Recognition"),
                pal,
            )))
            .child(ocr_toggles)
            .child(engine_card)
            .into_any_element()
    }
}
