//! General Settings tab (language, theme, font size, messaging, notifications, download folder).

use gpui::prelude::*;
use gpui::{AnyElement, AsyncApp, Context, FontWeight, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::settings::{ShellSettings, ShellSettingsPatch};
use zaly_state::{ActiveModal, AppRegistry, runtime};

use crate::design::icons::{IconKind, icon};
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

use super::super::apply_shell_patch;
use super::super::modal::SettingsModalView;
use super::{GroupedToggleRowProps, grouped_toggle_row, inline_seg_card, section_title, seg_btn};

impl SettingsModalView {
    pub(in crate::features::settings) fn render_general_tab(
        &self,
        lang: Lang,
        cfg: &ShellSettings,
        pal: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let cur_lang = lang.code();
        let cur_font = cfg.font_size.clone();
        let eff_dir = AppRegistry::get(cx).effective_download_dir();
        let eff_str = eff_dir.to_string_lossy().to_string();
        let is_custom = !cfg.download_dir.trim().is_empty();
        let title_pick = t(
            lang,
            "Chọn thư mục tải xuống mặc định",
            "Choose Default Download Folder",
        )
        .to_string();

        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(section_title(
                t(lang, "Ngôn ngữ & cỡ chữ", "Language & Text Size"),
                pal,
            ))
            .child(inline_seg_card(
                IconKind::Globe,
                t(lang, "Ngôn ngữ", "Language"),
                pal,
                vec![
                    seg_btn(
                        "set-lang-vi",
                        None,
                        "Tiếng Việt",
                        cur_lang == "vi",
                        pal,
                        move |window, cx| {
                            apply_shell_patch(
                                ShellSettingsPatch {
                                    lang: Some("vi".into()),
                                    ..Default::default()
                                },
                                Some(window),
                                cx,
                            );
                        },
                    ),
                    seg_btn(
                        "set-lang-en",
                        None,
                        "English",
                        cur_lang == "en",
                        pal,
                        move |window, cx| {
                            apply_shell_patch(
                                ShellSettingsPatch {
                                    lang: Some("en".into()),
                                    ..Default::default()
                                },
                                Some(window),
                                cx,
                            );
                        },
                    ),
                ],
            ))
            .child(inline_seg_card(
                IconKind::Sliders,
                t(lang, "Cỡ chữ tin nhắn", "Font size"),
                pal,
                vec![
                    seg_btn(
                        "set-font-sm",
                        None,
                        t(lang, "Nhỏ", "Small"),
                        cur_font == "sm" || cur_font == "small",
                        pal,
                        move |window, cx| {
                            apply_shell_patch(
                                ShellSettingsPatch {
                                    font_size: Some("sm".into()),
                                    ..Default::default()
                                },
                                Some(window),
                                cx,
                            );
                        },
                    ),
                    seg_btn(
                        "set-font-md",
                        None,
                        t(lang, "Vừa", "Medium"),
                        cur_font == "md" || cur_font == "medium" || cur_font.is_empty(),
                        pal,
                        move |window, cx| {
                            apply_shell_patch(
                                ShellSettingsPatch {
                                    font_size: Some("md".into()),
                                    ..Default::default()
                                },
                                Some(window),
                                cx,
                            );
                        },
                    ),
                    seg_btn(
                        "set-font-lg",
                        None,
                        t(lang, "Lớn", "Large"),
                        cur_font == "lg" || cur_font == "large",
                        pal,
                        move |window, cx| {
                            apply_shell_patch(
                                ShellSettingsPatch {
                                    font_size: Some("lg".into()),
                                    ..Default::default()
                                },
                                Some(window),
                                cx,
                            );
                        },
                    ),
                ],
            ))
            .child(div().mt(px(4.0)).child(section_title(
                t(lang, "Nhắn tin & thông báo", "Messaging & notifications"),
                pal,
            )))
            .child(
                div()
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
                            id: "set-send-enter",
                            kind: IconKind::Send,
                            title: t(lang, "Enter để gửi", "Press Enter to send").into(),
                            desc: if cfg.send_on_enter {
                                t(lang, "Shift+Enter xuống dòng", "Shift+Enter for new line")
                            } else {
                                t(
                                    lang,
                                    "Ctrl+Enter gửi · Enter xuống dòng",
                                    "Ctrl+Enter sends · Enter new line",
                                )
                            }
                            .into(),
                            checked: cfg.send_on_enter,
                            disabled: false,
                            with_top_divider: false,
                            pal,
                        },
                        move |v, window, cx| {
                            apply_shell_patch(
                                ShellSettingsPatch {
                                    send_on_enter: Some(v),
                                    ..Default::default()
                                },
                                Some(window),
                                cx,
                            );
                        },
                    ))
                    .child(grouped_toggle_row(
                        GroupedToggleRowProps {
                            id: "set-notifications",
                            kind: IconKind::Bell,
                            title: t(lang, "Thông báo hệ thống", "Desktop notifications").into(),
                            desc: "".into(),
                            checked: cfg.notifications,
                            disabled: false,
                            with_top_divider: true,
                            pal,
                        },
                        move |v, window, cx| {
                            apply_shell_patch(
                                ShellSettingsPatch {
                                    notifications: Some(v),
                                    ..Default::default()
                                },
                                Some(window),
                                cx,
                            );
                        },
                    ))
                    .child(grouped_toggle_row(
                        GroupedToggleRowProps {
                            id: "set-notify-hide",
                            kind: IconKind::EyeOff,
                            title: t(lang, "Ẩn nội dung thông báo", "Hide preview in alerts")
                                .into(),
                            desc: t(lang, "Chỉ hiện tên người gửi", "Show sender name only").into(),
                            checked: cfg.notify_hide_preview,
                            disabled: !cfg.notifications,
                            with_top_divider: true,
                            pal,
                        },
                        move |v, window, cx| {
                            apply_shell_patch(
                                ShellSettingsPatch {
                                    notify_hide_preview: Some(v),
                                    ..Default::default()
                                },
                                Some(window),
                                cx,
                            );
                        },
                    ))
                    .child(grouped_toggle_row(
                        GroupedToggleRowProps {
                            id: "set-notify-focus",
                            kind: IconKind::Chat,
                            title: t(lang, "Thông báo khi đang mở", "Notify while focused").into(),
                            desc: "".into(),
                            checked: cfg.notify_when_focused,
                            disabled: !cfg.notifications,
                            with_top_divider: true,
                            pal,
                        },
                        move |v, window, cx| {
                            apply_shell_patch(
                                ShellSettingsPatch {
                                    notify_when_focused: Some(v),
                                    ..Default::default()
                                },
                                Some(window),
                                cx,
                            );
                        },
                    )),
            )
            .child(
                div()
                    .mt(px(4.0))
                    .child(section_title(t(lang, "Lưu trữ", "Storage"), pal)),
            )
            .child(
                div()
                    .w_full()
                    .px(px(14.0))
                    .py(px(12.0))
                    .rounded(px(Radius::LG))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(icon(IconKind::Folder, 16.0, pal.accent_fg))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(pal.fs(TypeScale::BODY))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.text)
                                            .child(t(lang, "Thư mục tải xuống", "Download folder")),
                                    )
                                    .child(
                                        div()
                                            .text_size(pal.fs(TypeScale::CALLOUT))
                                            .text_color(pal.muted)
                                            .truncate()
                                            .child(eff_str),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .id("set-dl-pick")
                                    .px(px(9.0))
                                    .py(px(5.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border())
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent_fg)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.accent_hover()))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        let title = title_pick.clone();
                                        let init = eff_dir.clone();
                                        cx.spawn(async move |cx: &mut AsyncApp| {
                                            let picked = runtime::spawn_bg(async move {
                                                runtime::pick_folder_native(&title, Some(&init))
                                                    .await
                                            })
                                            .await
                                            .ok()
                                            .flatten();
                                            if let Some(dir) = picked {
                                                cx.update(|cx| {
                                                    apply_shell_patch(
                                                        ShellSettingsPatch {
                                                            download_dir: Some(dir),
                                                            ..Default::default()
                                                        },
                                                        None,
                                                        cx,
                                                    );
                                                });
                                            }
                                        })
                                        .detach();
                                    })
                                    .child(icon(IconKind::Folder, 12.5, pal.accent_fg))
                                    .child(t(lang, "Đổi", "Change")),
                            )
                            .when(is_custom, |el| {
                                el.child(
                                    div()
                                        .id("set-dl-reset")
                                        .px(px(8.0))
                                        .py(px(5.0))
                                        .rounded(px(Radius::SM))
                                        .bg(pal.surface)
                                        .border_1()
                                        .border_color(pal.border)
                                        .flex()
                                        .items_center()
                                        .gap(px(4.0))
                                        .text_size(pal.fs(12.0))
                                        .text_color(pal.muted)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(pal.surface3))
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            apply_shell_patch(
                                                ShellSettingsPatch {
                                                    download_dir: Some(String::new()),
                                                    ..Default::default()
                                                },
                                                Some(window),
                                                cx,
                                            );
                                        })
                                        .child(icon(IconKind::Refresh, 11.5, pal.muted))
                                        .child(t(lang, "Mặc định", "Reset")),
                                )
                            })
                            .child({
                                let pie_fg = pal.purple_fg();
                                div()
                                    .id("set-open-storage")
                                    .px(px(9.0))
                                    .py(px(5.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.purple_alpha(if pal.is_dark { 0.16 } else { 0.09 }))
                                    .border_1()
                                    .border_color(pal.purple_alpha(0.26))
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pie_fg)
                                    .cursor_pointer()
                                    .hover(move |s| {
                                        s.bg(pal.purple_alpha(if pal.is_dark {
                                            0.24
                                        } else {
                                            0.16
                                        }))
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                            o.open_modal(ActiveModal::Storage);
                                            cx.notify();
                                        });
                                    })
                                    .child(icon(IconKind::PieChart, 12.5, pie_fg))
                                    .child(t(lang, "Dung lượng", "Storage"))
                            }),
                    ),
            )
            .into_any_element()
    }
}
