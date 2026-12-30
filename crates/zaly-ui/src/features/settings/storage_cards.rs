//! Header, storage overview bar, and download folder cards for [`StorageModalView`].

use gpui::prelude::*;
use gpui::{AnyElement, Context, ElementId, FontWeight, SharedString, div, px};
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::settings::ShellSettingsPatch;
use zalo_domain::model::{AccountStorageSummary, ThreadStorageRow};
use zaly_state::{AppRegistry, runtime};

use crate::design::format::fmt_size;
use crate::design::icons::{IconKind, icon};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::apply_shell_patch;
use super::storage_modal::StorageModalView;

pub(super) fn fmt_bytes_nonempty(bytes: u64) -> String {
    if bytes == 0 {
        return "0 B".to_string();
    }
    let s = fmt_size(bytes as i64);
    if s.is_empty() {
        format!("{bytes} B")
    } else {
        s
    }
}

pub(super) fn format_thread_breakdown(row: &ThreadStorageRow, scope: usize, lang: Lang) -> String {
    let mut parts: Vec<String> = Vec::new();
    if scope != 2 && row.image_count > 0 {
        let sz = fmt_bytes_nonempty(row.image_bytes);
        if lang.is_en() {
            parts.push(format!("{} media ({sz})", row.image_count));
        } else {
            parts.push(format!("{} ảnh/video ({sz})", row.image_count));
        }
    }
    if scope != 1 && row.file_count > 0 {
        let sz = fmt_bytes_nonempty(row.file_bytes);
        if lang.is_en() {
            parts.push(format!("{} files ({sz})", row.file_count));
        } else {
            parts.push(format!("{} tệp ({sz})", row.file_count));
        }
    }
    parts.join(" · ")
}

pub(super) fn format_samples(samples: &[String], total_count: usize) -> String {
    if samples.is_empty() {
        return String::new();
    }
    let joined = samples
        .iter()
        .map(|s| {
            let mut ch: String = s.chars().take(28).collect();
            if s.chars().count() > 28 {
                ch.push('…');
            }
            ch
        })
        .collect::<Vec<_>>()
        .join(", ");
    if total_count > samples.len() {
        format!("{joined} +{}", total_count - samples.len())
    } else {
        joined
    }
}

pub(super) fn checkbox_box(checked: bool, pal: Palette) -> AnyElement {
    div()
        .size(px(17.0))
        .rounded(px(Radius::MENU_ITEM))
        .bg(if checked {
            pal.accent
        } else {
            gpui::transparent_black()
        })
        .border_1()
        .border_color(if checked {
            pal.accent
        } else {
            pal.border_strong
        })
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .when(checked, |el| {
            el.child(icon(IconKind::Check, 11.5, pal.accent_ink))
        })
        .into_any_element()
}

pub(super) fn legend_dot(color: gpui::Hsla, label: String, pal: Palette) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(5.0))
        .child(div().size(px(8.0)).rounded_full().bg(color).flex_shrink_0())
        .child(
            div()
                .text_size(pal.fs(11.0))
                .text_color(pal.text2)
                .child(label),
        )
        .into_any_element()
}

pub(super) fn inspect_folder_btn(
    id: String,
    folder: String,
    lang: Lang,
    pal: Palette,
) -> AnyElement {
    let tip = t(
        lang,
        "Mở thư mục kiểm tra tệp",
        "Open folder to inspect files",
    );
    div()
        .id(ElementId::Name(SharedString::from(id)))
        .size(px(26.0))
        .rounded(px(Radius::SM))
        .bg(pal.surface)
        .border_1()
        .border_color(pal.border)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(move |s| s.bg(pal.surface3))
        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            runtime::open_local(&folder);
        })
        .child(icon(IconKind::Folder, 12.5, pal.muted))
        .into_any_element()
}

impl StorageModalView {
    pub(super) fn render_storage_header(
        &self,
        col_thumbs: gpui::Hsla,
        lang: Lang,
        pal: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let view_close_hdr = cx.entity().clone();
        div()
            .w_full()
            .px(px(16.0))
            .py(px(12.0))
            .rounded_t(px(Radius::SHEET - 1.0))
            .bg(pal.surface)
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.0))
                    .child(
                        div()
                            .size(px(30.0))
                            .rounded(px(Radius::SM))
                            .bg(pal.purple_alpha(if pal.is_dark { 0.18 } else { 0.11 }))
                            .border_1()
                            .border_color(pal.purple_alpha(0.28))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(IconKind::PieChart, 15.5, col_thumbs)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(pal.fs(15.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(pal.text)
                                    .child(t(
                                        lang,
                                        "Quản lý dữ liệu & dung lượng",
                                        "Storage & Data Manager",
                                    )),
                            )
                            .when(self.loading, |d| {
                                d.child(
                                    div()
                                        .px(px(7.0))
                                        .py(px(2.0))
                                        .rounded_full()
                                        .bg(pal.accent_soft)
                                        .text_size(pal.fs(11.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.accent_fg)
                                        .child(t(lang, "Đang quét cache…", "Scanning cache…")),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .id("storage-hdr-close")
                    .size(px(28.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        view_close_hdr.update(cx, |this, cx| this.close(cx));
                    })
                    .child(icon(IconKind::Close, 14.0, pal.text2)),
            )
            .into_any_element()
    }

    pub(super) fn render_overview_card(
        &self,
        sum: &AccountStorageSummary,
        me_name: &str,
        col_thumbs: gpui::Hsla,
        lang: Lang,
        pal: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let app_used = sum
            .files_bytes
            .saturating_add(sum.thumbs_bytes)
            .saturating_add(sum.db_bytes)
            .saturating_add(sum.legacy_bytes);
        let bar_total = app_used.max(1) as f64;
        let files_pct = (sum.files_bytes as f64 / bar_total * 100.0) as f32;
        let thumbs_pct = (sum.thumbs_bytes as f64 / bar_total * 100.0) as f32;
        let db_pct = (sum.db_bytes as f64 / bar_total * 100.0) as f32;
        let legacy_pct = (sum.legacy_bytes as f64 / bar_total * 100.0) as f32;

        let disk_used = sum.disk_total_bytes.saturating_sub(sum.disk_free_bytes);
        let disk_used_pct = if sum.disk_total_bytes > 0 {
            ((disk_used as f64 / sum.disk_total_bytes as f64) * 100.0).clamp(0.0, 100.0) as f32
        } else {
            0.0
        };

        let col_files = pal.accent;
        let col_db = pal.storage_db_slate();
        let col_legacy = pal.storage_legacy_amber();
        let view_refresh = cx.entity().clone();

        div()
            .w_full()
            .p(px(14.0))
            .rounded(px(Radius::LG))
            .bg(pal.surface2)
            .border_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(
                                if me_name.trim().is_empty() {
                                    t(lang, "Tài khoản đang sử dụng", "Account storage usage")
                                        .to_string()
                                } else if lang.is_en() {
                                    format!("Account ({me_name}) using")
                                } else {
                                    format!("Tài khoản ({me_name}) đang dùng")
                                },
                            ))
                            .child(
                                div()
                                    .text_size(pal.fs(21.0))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(pal.text)
                                    .child(if self.loading && self.summary.is_none() {
                                        t(lang, "Đang quét cache…", "Scanning cache…").to_string()
                                    } else {
                                        fmt_bytes_nonempty(app_used)
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .items_end()
                                    .gap(px(2.0))
                                    .child(
                                        div()
                                            .text_size(pal.fs(12.0))
                                            .text_color(pal.muted)
                                            .child(t(lang, "Trống trên ổ đĩa", "Disk free")),
                                    )
                                    .child(
                                        div()
                                            .text_size(pal.fs(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.green)
                                            .child(if sum.disk_total_bytes > 0 {
                                                format!(
                                                    "{} / {}",
                                                    fmt_bytes_nonempty(sum.disk_free_bytes),
                                                    fmt_bytes_nonempty(sum.disk_total_bytes)
                                                )
                                            } else {
                                                "—".to_string()
                                            }),
                                    ),
                            )
                            .child(
                                div()
                                    .id("storage-refresh-btn")
                                    .size(px(30.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.accent_soft)
                                    .border_1()
                                    .border_color(pal.accent_border())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.accent_hover()))
                                    .tooltip(move |window, cx| {
                                        Tooltip::new(t(
                                            lang,
                                            "Quét lại dung lượng",
                                            "Rescan storage",
                                        ))
                                        .build(window, cx)
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        view_refresh.update(cx, |this, cx| this.reload_summary(cx));
                                    })
                                    .child(icon(IconKind::Refresh, 13.5, pal.accent_fg)),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(10.0))
                    .rounded_full()
                    .bg(pal.surface3)
                    .overflow_hidden()
                    .flex()
                    .when(sum.files_bytes > 0, |el| {
                        el.child(
                            div()
                                .h_full()
                                .w(gpui::relative((files_pct / 100.0).max(0.02)))
                                .bg(col_files),
                        )
                    })
                    .when(sum.thumbs_bytes > 0, |el| {
                        el.child(
                            div()
                                .h_full()
                                .w(gpui::relative((thumbs_pct / 100.0).max(0.02)))
                                .bg(col_thumbs),
                        )
                    })
                    .when(sum.legacy_bytes > 0, |el| {
                        el.child(
                            div()
                                .h_full()
                                .w(gpui::relative((legacy_pct / 100.0).max(0.02)))
                                .bg(col_legacy),
                        )
                    })
                    .when(sum.db_bytes > 0, |el| {
                        el.child(
                            div()
                                .h_full()
                                .w(gpui::relative((db_pct / 100.0).max(0.02)))
                                .bg(col_db),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(12.0))
                    .gap_y(px(4.0))
                    .child(legend_dot(
                        col_files,
                        format!(
                            "{}: {}",
                            t(lang, "Tệp & Media hội thoại", "Chat files & media"),
                            fmt_bytes_nonempty(sum.files_bytes)
                        ),
                        pal,
                    ))
                    .child(legend_dot(
                        col_thumbs,
                        format!(
                            "{}: {}",
                            t(lang, "Cache ảnh xem trước", "Preview image cache"),
                            fmt_bytes_nonempty(sum.thumbs_bytes)
                        ),
                        pal,
                    ))
                    .when(sum.legacy_bytes > 0, |el| {
                        el.child(legend_dot(
                            col_legacy,
                            format!(
                                "{}: {}",
                                t(lang, "Tệp cũ chưa gán", "Uncategorized old files"),
                                fmt_bytes_nonempty(sum.legacy_bytes)
                            ),
                            pal,
                        ))
                    })
                    .child(legend_dot(
                        col_db,
                        format!(
                            "{}: {}",
                            t(lang, "Tin nhắn DB (giữ nguyên)", "Messages DB (kept)"),
                            fmt_bytes_nonempty(sum.db_bytes)
                        ),
                        pal,
                    )),
            )
            .when(sum.disk_total_bytes > 0, |el| {
                el.child(
                    div()
                        .pt(px(2.0))
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .text_size(pal.fs(11.0))
                                .text_color(pal.faint)
                                .child(t(lang, "Tình trạng ổ đĩa hệ thống", "System drive usage"))
                                .child(format!("{:.0}%", disk_used_pct)),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(5.0))
                                .rounded_full()
                                .bg(pal.surface3)
                                .overflow_hidden()
                                .child(div().h_full().w(gpui::relative(disk_used_pct / 100.0)).bg(
                                    if disk_used_pct > 90.0 {
                                        pal.danger
                                    } else if disk_used_pct > 75.0 {
                                        pal.amber
                                    } else {
                                        pal.green
                                    },
                                )),
                        ),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_download_dir_card(
        &self,
        effective_dl_str: &str,
        is_custom_dl: bool,
        lang: Lang,
        pal: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let view_pick_dl = cx.entity().clone();
        let dl_open_path = effective_dl_str.to_string();
        let dl_tip = effective_dl_str.to_string();

        div()
            .w_full()
            .px(px(12.0))
            .py(px(10.0))
            .rounded(px(Radius::LG))
            .bg(pal.surface2)
            .border_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .gap(px(10.0))
            .child(
                div()
                    .size(px(30.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.accent_soft)
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .child(icon(IconKind::Download, 15.0, pal.accent_fg)),
            )
            .child(
                div()
                    .id("storage-dl-path")
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .tooltip(move |window, cx| Tooltip::new(dl_tip.clone()).build(window, cx))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .child(t(
                                        lang,
                                        "Thư mục tải xuống mặc định",
                                        "Default download folder",
                                    )),
                            )
                            .child(
                                div()
                                    .px(px(6.0))
                                    .py(px(1.0))
                                    .rounded_full()
                                    .bg(pal.accent_soft)
                                    .text_size(pal.fs(10.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.accent_fg)
                                    .child(if is_custom_dl {
                                        t(lang, "Tuỳ chỉnh", "Custom")
                                    } else {
                                        t(lang, "Mặc định OS", "OS Default")
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .text_size(pal.fs(11.0))
                            .text_color(pal.muted)
                            .truncate()
                            .child(effective_dl_str.to_string()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .id("storage-dl-change")
                            .px(px(9.0))
                            .py(px(5.5))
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
                                view_pick_dl.update(cx, |this, cx| this.pick_download_folder(cx));
                            })
                            .child(icon(IconKind::Folder, 12.5, pal.accent_fg))
                            .child(t(lang, "Đổi", "Change")),
                    )
                    .child(
                        div()
                            .id("storage-dl-open")
                            .px(px(9.0))
                            .py(px(5.5))
                            .rounded(px(Radius::SM))
                            .bg(pal.surface)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text2)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                let p = dl_open_path.clone();
                                cx.background_executor()
                                    .spawn(async move {
                                        runtime::open_or_create_local_dir(&p);
                                    })
                                    .detach();
                            })
                            .child(icon(IconKind::ExternalLink, 12.0, pal.text2))
                            .child(t(lang, "Mở", "Open")),
                    )
                    .when(is_custom_dl, |el| {
                        el.child(
                            div()
                                .id("storage-dl-reset")
                                .px(px(8.0))
                                .py(px(5.5))
                                .rounded(px(Radius::SM))
                                .bg(pal.surface)
                                .border_1()
                                .border_color(pal.border)
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .text_size(pal.fs(11.0))
                                .text_color(pal.muted)
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.surface3))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    apply_shell_patch(
                                        ShellSettingsPatch {
                                            download_dir: Some(String::new()),
                                            ..Default::default()
                                        },
                                        None,
                                        cx,
                                    );
                                    let reg = AppRegistry::cloned(cx);
                                    let l = reg.lang(cx);
                                    reg.show_toast(
                                        t(
                                            l,
                                            "Đã khôi phục thư mục Downloads mặc định",
                                            "Restored default Downloads folder",
                                        ),
                                        false,
                                        cx,
                                    );
                                })
                                .child(icon(IconKind::Refresh, 11.5, pal.muted))
                                .child(t(lang, "Mặc định", "Reset")),
                        )
                    }),
            )
            .into_any_element()
    }
}
