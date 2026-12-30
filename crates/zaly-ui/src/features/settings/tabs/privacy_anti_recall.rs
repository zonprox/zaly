//! Anti-Recall privacy settings card rendered inside the Privacy settings tab.

use gpui::prelude::*;
use gpui::{AnyElement, ElementId, FontWeight, SharedString, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::settings::{
    ANTI_RECALL_MAX_FILE_MB_PRESETS, ANTI_RECALL_QUOTA_MB_PRESETS, ShellSettings,
    ShellSettingsPatch,
};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::segmented::{SegmentItem, segmented_control};
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

use super::super::apply_shell_patch;
use super::{GroupedToggleRowProps, grouped_toggle_row};

fn format_quota_mb(mb: u32) -> String {
    if mb >= 1024 && mb.is_multiple_of(1024) {
        format!("{} GB", mb / 1024)
    } else {
        format!("{mb} MB")
    }
}

pub(super) fn render_anti_recall_settings_card(
    lang: Lang,
    cfg: &ShellSettings,
    pal: Palette,
) -> AnyElement {
    let enabled = cfg.anti_recall_enabled;
    let prefetch = enabled && cfg.anti_recall_prefetch_media;

    let max_file_items: Vec<SegmentItem> = ANTI_RECALL_MAX_FILE_MB_PRESETS
        .iter()
        .map(|&mb| SegmentItem {
            id: ElementId::Name(SharedString::from(format!("set-ar-max-{mb}"))),
            label: SharedString::from(format!("{mb} MB")),
            icon: None,
            badge: None,
            active: cfg.anti_recall_max_file_mb == mb,
            on_select: Box::new(move |window, cx| {
                apply_shell_patch(
                    ShellSettingsPatch {
                        anti_recall_max_file_mb: Some(mb),
                        ..Default::default()
                    },
                    Some(window),
                    cx,
                );
            }),
        })
        .collect();

    let quota_items: Vec<SegmentItem> = ANTI_RECALL_QUOTA_MB_PRESETS
        .iter()
        .map(|&mb| SegmentItem {
            id: ElementId::Name(SharedString::from(format!("set-ar-quota-{mb}"))),
            label: SharedString::from(format_quota_mb(mb)),
            icon: None,
            badge: None,
            active: cfg.anti_recall_quota_mb == mb,
            on_select: Box::new(move |window, cx| {
                apply_shell_patch(
                    ShellSettingsPatch {
                        anti_recall_quota_mb: Some(mb),
                        ..Default::default()
                    },
                    Some(window),
                    cx,
                );
            }),
        })
        .collect();

    let mut card = div()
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
                id: "set-ar-enabled",
                kind: IconKind::Refresh,
                title: t(lang, "Chống thu hồi tin nhắn", "Anti-Recall").into(),
                desc: t(
                    lang,
                    "Giữ lại nội dung gốc của tin nhắn, ảnh, sticker và tệp khi đối phương thu hồi",
                    "Preserve original text, photos, stickers, and files when messages are recalled",
                )
                .into(),
                checked: cfg.anti_recall_enabled,
                disabled: false,
                with_top_divider: false,
                pal,
            },
            move |v, window, cx| {
                apply_shell_patch(
                    ShellSettingsPatch {
                        anti_recall_enabled: Some(v),
                        ..Default::default()
                    },
                    Some(window),
                    cx,
                );
            },
        ))
        .child(grouped_toggle_row(
            GroupedToggleRowProps {
                id: "set-ar-inline",
                kind: IconKind::Eye,
                title: t(
                    lang,
                    "Hiển thị trực tiếp nội dung gốc",
                    "Show original content inline",
                )
                .into(),
                desc: t(
                    lang,
                    "Hiển thị thẳng nội dung gốc kèm nhãn Đã thu hồi; tắt để thu gọn sau nút Xem gốc",
                    "Display original content directly with a Recalled badge; turn off to collapse behind View original",
                )
                .into(),
                checked: cfg.anti_recall_show_inline,
                disabled: !enabled,
                with_top_divider: true,
                pal,
            },
            move |v, window, cx| {
                apply_shell_patch(
                    ShellSettingsPatch {
                        anti_recall_show_inline: Some(v),
                        ..Default::default()
                    },
                    Some(window),
                    cx,
                );
            },
        ))
        .child(grouped_toggle_row(
            GroupedToggleRowProps {
                id: "set-ar-prefetch",
                kind: IconKind::Download,
                title: t(
                    lang,
                    "Tự lưu ảnh, sticker, thoại & tệp khi nhận",
                    "Auto-cache media on receive",
                )
                .into(),
                desc: t(
                    lang,
                    "Lưu ngay bản sao cục bộ khi tin nhắn đến để xem lại ngay cả khi máy chủ xoá liên kết",
                    "Save a local copy immediately on receipt so media remains viewable even if CDN links expire",
                )
                .into(),
                checked: cfg.anti_recall_prefetch_media,
                disabled: !enabled,
                with_top_divider: true,
                pal,
            },
            move |v, window, cx| {
                apply_shell_patch(
                    ShellSettingsPatch {
                        anti_recall_prefetch_media: Some(v),
                        ..Default::default()
                    },
                    Some(window),
                    cx,
                );
            },
        ));

    if prefetch {
        card = card
            .child(
                div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(10.0))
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
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .size(px(28.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.surface2)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_shrink_0()
                                    .child(icon(IconKind::File, 14.5, pal.accent_fg)),
                            )
                            .child(
                                div()
                                    .text_size(pal.fs(TypeScale::HEADLINE))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .child(t(
                                        lang,
                                        "Giới hạn tệp/video tự lưu",
                                        "Max auto-saved file/video",
                                    )),
                            ),
                    )
                    .child(segmented_control(max_file_items, true, false, pal)),
            )
            .child(
                div()
                    .w_full()
                    .px(px(12.0))
                    .py(px(10.0))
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
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .size(px(28.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.surface2)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_shrink_0()
                                    .child(icon(IconKind::Folder, 14.5, pal.accent_fg)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .text_size(pal.fs(TypeScale::HEADLINE))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.text)
                                            .child(t(
                                                lang,
                                                "Dung lượng kho đệm",
                                                "Local cache quota",
                                            )),
                                    )
                                    .child(
                                        div().text_size(pal.fs(11.0)).text_color(pal.muted).child(
                                            t(
                                                lang,
                                                "Tệp đã bị thu hồi luôn được ghim bảo vệ",
                                                "Recalled media is always pinned",
                                            ),
                                        ),
                                    ),
                            ),
                    )
                    .child(segmented_control(quota_items, true, false, pal)),
            );
    }

    card.into_any_element()
}
