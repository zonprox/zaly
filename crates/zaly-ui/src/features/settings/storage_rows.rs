//! Scope filter controls, selectable storage rows, and cleanup footer for [`StorageModalView`].

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{AnyElement, Context, ElementId, FontWeight, MouseButton, SharedString, div, px};
use gpui_component::input::Input;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zalo_domain::model::{AccountStorageSummary, ThreadStorageRow};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::storage_cards::{
    checkbox_box, fmt_bytes_nonempty, format_samples, format_thread_breakdown, inspect_folder_btn,
};
use super::storage_modal::StorageModalView;

impl StorageModalView {
    pub(super) fn render_controls_row(
        &self,
        hidden_ids: &HashSet<String>,
        col_thumbs: gpui::Hsla,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected_cnt = self.selected_item_count(hidden_ids);
        let all_checked = self.all_selected(hidden_ids);
        let view_all = cx.entity().clone();

        let scope_chip =
            |id: &'static str, idx_s: usize, ico: IconKind, label: &'static str, active: bool| {
                let v = cx.entity().clone();
                let (bg, border, fg) = if active {
                    match idx_s {
                        1 => (
                            pal.purple_alpha(if pal.is_dark { 0.20 } else { 0.11 }),
                            pal.purple_alpha(0.45),
                            col_thumbs,
                        ),
                        2 => (
                            pal.stage_info_alpha(if pal.is_dark { 0.20 } else { 0.11 }),
                            pal.stage_info_alpha(0.45),
                            if pal.is_dark {
                                pal.stage_info()
                            } else {
                                pal.teal_fg
                            },
                        ),
                        _ => (pal.accent_soft, pal.accent, pal.accent_fg),
                    }
                } else {
                    (pal.surface2, pal.border, pal.text2)
                };
                div()
                    .id(id)
                    .px(px(10.0))
                    .py(px(5.0))
                    .rounded_full()
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_size(pal.fs(12.0))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(fg)
                    .cursor_pointer()
                    .hover(move |s| if active { s } else { s.bg(pal.surface3) })
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        v.update(cx, |this, cx| {
                            this.scope = idx_s;
                            cx.notify();
                        });
                    })
                    .child(icon(ico, 12.0, fg))
                    .child(label)
            };

        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(scope_chip(
                        "st-scope-all",
                        0,
                        IconKind::PieChart,
                        t(lang, "Tất cả", "All"),
                        self.scope == 0,
                    ))
                    .child(scope_chip(
                        "st-scope-img",
                        1,
                        IconKind::Image,
                        t(lang, "Ảnh & Video", "Photos & Video"),
                        self.scope == 1,
                    ))
                    .child(scope_chip(
                        "st-scope-file",
                        2,
                        IconKind::File,
                        t(lang, "Tệp đính kèm", "Files"),
                        self.scope == 2,
                    )),
            )
            .child(
                div()
                    .id("st-select-all")
                    .px(px(9.0))
                    .py(px(5.0))
                    .rounded(px(Radius::SM))
                    .bg(if all_checked {
                        pal.accent_soft
                    } else {
                        pal.surface2
                    })
                    .border_1()
                    .border_color(if all_checked { pal.accent } else { pal.border })
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        view_all.update(cx, |this, cx| this.toggle_select_all(cx));
                    })
                    .child(checkbox_box(all_checked, pal))
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if all_checked { pal.accent_fg } else { pal.text })
                            .child(if selected_cnt > 0 {
                                if lang.is_en() {
                                    format!("All ({selected_cnt})")
                                } else {
                                    format!("Chọn tất cả ({selected_cnt})")
                                }
                            } else {
                                t(lang, "Chọn tất cả", "Select all").to_string()
                            }),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_storage_list(
        &self,
        sum: &AccountStorageSummary,
        threads: &[domain::Thread],
        hidden_ids: &HashSet<String>,
        col_thumbs: gpui::Hsla,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let col_legacy = pal.storage_legacy_amber();
        let mut list_col = div().w_full().flex().flex_col().gap(px(6.0));
        let mut any_row = false;

        if sum.thumbs_bytes > 0 {
            any_row = true;
            let v_th = cx.entity().clone();
            let checked = self.select_thumbs;
            list_col = list_col.child(
                div()
                    .id("st-row-thumbs")
                    .w_full()
                    .px(px(10.0))
                    .py(px(8.5))
                    .rounded(px(Radius::MD))
                    .bg(if checked {
                        pal.purple_alpha( if pal.is_dark { 0.16 } else { 0.09 })
                    } else {
                        pal.surface2
                    })
                    .border_1()
                    .border_color(if checked { col_thumbs } else { pal.border })
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        v_th.update(cx, |this, cx| {
                            this.select_thumbs = !this.select_thumbs;
                            cx.notify();
                        });
                    })
                    .child(checkbox_box(checked, pal))
                    .child(
                        div()
                            .size(px(34.0))
                            .rounded_full()
                            .bg(pal.purple_alpha( 0.16))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .child(icon(IconKind::Image, 15.5, col_thumbs)),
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
                                                "Cache ảnh xem trước",
                                                "Image preview cache",
                                            )),
                                    )
                                    .child(
                                        div()
                                            .px(px(6.0))
                                            .py(px(1.0))
                                            .rounded_full()
                                            .bg(pal.green_alpha( 0.14))
                                            .text_size(pal.fs(10.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.green)
                                            .child(t(lang, "An toàn xoá", "Safe to clear")),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(pal.fs(11.0))
                                    .text_color(pal.muted)
                                    .truncate()
                                    .child(if lang.is_en() {
                                        format!(
                                            "{} cached thumbnails · auto-reloads from Zalo when viewed",
                                            sum.thumbs_count
                                        )
                                    } else {
                                        format!(
                                            "{} ảnh thu nhỏ/đệm · tự tải lại từ Zalo khi mở xem",
                                            sum.thumbs_count
                                        )
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text)
                            .flex_shrink_0()
                            .child(fmt_bytes_nonempty(sum.thumbs_bytes)),
                    ),
            );
        }

        let query_raw = self.search_input.read(cx).value().trim().to_string();
        let query_low = query_raw.to_lowercase();
        let total_threads_in_scope = sum
            .threads
            .iter()
            .filter(|r| !hidden_ids.contains(&r.thread_id) && self.thread_bytes_for_scope(r) > 0)
            .count();

        let visible_threads: Vec<(usize, &ThreadStorageRow)> = sum
            .threads
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                if hidden_ids.contains(&r.thread_id) || self.thread_bytes_for_scope(r) == 0 {
                    return false;
                }
                if query_low.is_empty() {
                    return true;
                }
                let th_name = threads
                    .iter()
                    .find(|th| th.id == r.thread_id)
                    .map(|th| th.name.as_str())
                    .unwrap_or("");
                th_name.to_lowercase().contains(&query_low)
                    || r.thread_id.to_lowercase().contains(&query_low)
                    || r.sample_files
                        .iter()
                        .any(|f| f.to_lowercase().contains(&query_low))
            })
            .collect();

        if total_threads_in_scope > 0 {
            let inp_clear = self.search_input.clone();
            let has_q = !query_raw.is_empty();
            list_col = list_col.child(
                div()
                    .pt(px(4.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .child(
                        div()
                            .px(px(2.0))
                            .text_size(pal.fs(11.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.muted)
                            .child(if has_q {
                                if lang.is_en() {
                                    format!(
                                        "Conversations ({}/{})",
                                        visible_threads.len(),
                                        total_threads_in_scope
                                    )
                                } else {
                                    format!(
                                        "Hội thoại ({}/{})",
                                        visible_threads.len(),
                                        total_threads_in_scope
                                    )
                                }
                            } else if lang.is_en() {
                                format!(
                                    "Conversations with downloaded files ({total_threads_in_scope})"
                                )
                            } else {
                                format!(
                                    "Tệp & ảnh đã tải theo từng hội thoại ({total_threads_in_scope})"
                                )
                            }),
                    )
                    .child(
                        div()
                            .w(px(220.0))
                            .h(px(28.0))
                            .px(px(8.0))
                            .rounded(px(Radius::SM))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(if has_q { pal.accent } else { pal.border })
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(icon(IconKind::Search, 12.5, pal.muted))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .child(Input::new(&self.search_input).appearance(false)),
                            )
                            .when(has_q, |el| {
                                el.child(
                                    div()
                                        .id("st-search-clear")
                                        .role(gpui::Role::Button)
                                        .aria_label("Clear Search")
                                        .size(px(22.0))
                                        .rounded_full()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(pal.surface3))
                                        .on_click(move |_, window, cx| {
                                            cx.stop_propagation();
                                            inp_clear.update(cx, |inp, cx| {
                                                inp.set_value("", window, cx);
                                            });
                                        })
                                        .child(icon(IconKind::Close, 12.0, pal.muted)),
                                )
                            }),
                    ),
            );
            if has_q && visible_threads.is_empty() {
                list_col = list_col.child(
                    div()
                        .w_full()
                        .py(px(16.0))
                        .rounded(px(Radius::MD))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(pal.fs(12.0))
                        .text_color(pal.muted)
                        .child(t(
                            lang,
                            "Không tìm thấy hội thoại hoặc tệp khớp từ khoá",
                            "No matching conversation or file found",
                        )),
                );
            }
        }

        for (i, row) in visible_threads {
            let shown_bytes = self.thread_bytes_for_scope(row);
            any_row = true;
            let th_opt = threads.iter().find(|th| th.id == row.thread_id);
            let title = if row.thread_id == "_general" {
                t(
                    lang,
                    "Tệp chung / chưa phân hội thoại",
                    "General / uncategorized",
                )
                .to_string()
            } else {
                th_opt
                    .map(|th| th.name.clone())
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| row.thread_id.clone())
            };
            let avatar = th_opt.map(|th| th.avatar.clone()).unwrap_or_default();
            let checked = self.selected_threads.contains(&row.thread_id);
            let tid_toggle = row.thread_id.clone();
            let v_row = cx.entity().clone();
            let breakdown = format_thread_breakdown(row, self.scope, lang);
            let sample_line = format_samples(&row.sample_files, row.image_count + row.file_count);
            let folder_path = row.folder_path.clone();
            let av_el = render_avatar(&avatar, &title, 34.0, false, pal, cx);

            list_col = list_col.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!("st-th-{i}"))))
                    .w_full()
                    .px(px(10.0))
                    .py(px(8.5))
                    .rounded(px(Radius::MD))
                    .bg(if checked {
                        pal.accent_soft
                    } else {
                        pal.surface2
                    })
                    .border_1()
                    .border_color(if checked { pal.accent } else { pal.border })
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        v_row.update(cx, |this, cx| {
                            if !this.selected_threads.remove(&tid_toggle) {
                                this.selected_threads.insert(tid_toggle.clone());
                            }
                            cx.notify();
                        });
                    })
                    .child(checkbox_box(checked, pal))
                    .child(av_el)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(1.5))
                            .child(
                                div()
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(pal.fs(11.0))
                                    .text_color(pal.text2)
                                    .truncate()
                                    .child(breakdown),
                            )
                            .when(!sample_line.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(pal.fs(11.0))
                                        .text_color(pal.faint)
                                        .truncate()
                                        .child(sample_line),
                                )
                            }),
                    )
                    .when(!folder_path.is_empty(), |el| {
                        el.child(inspect_folder_btn(
                            format!("st-th-dir-{i}"),
                            folder_path,
                            lang,
                            pal,
                        ))
                    })
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text)
                            .flex_shrink_0()
                            .child(fmt_bytes_nonempty(shown_bytes)),
                    ),
            );
        }

        if sum.legacy_bytes > 0 {
            any_row = true;
            let v_lg = cx.entity().clone();
            let checked = self.select_legacy;
            let leg_samples = format_samples(&sum.legacy_samples, sum.legacy_count);
            let leg_dir = sum.legacy_dir.clone();
            list_col = list_col.child(
                div()
                    .id("st-row-legacy")
                    .w_full()
                    .px(px(10.0))
                    .py(px(8.5))
                    .rounded(px(Radius::MD))
                    .bg(if checked {
                        pal.amber_alpha(if pal.is_dark { 0.16 } else { 0.10 })
                    } else {
                        pal.surface2
                    })
                    .border_1()
                    .border_color(if checked { col_legacy } else { pal.border })
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        v_lg.update(cx, |this, cx| {
                            this.select_legacy = !this.select_legacy;
                            cx.notify();
                        });
                    })
                    .child(checkbox_box(checked, pal))
                    .child(
                        div()
                            .size(px(34.0))
                            .rounded_full()
                            .bg(pal.amber_alpha(0.16))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .child(icon(IconKind::Folder, 15.5, col_legacy)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(1.5))
                            .child(
                                div()
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .child(t(
                                        lang,
                                        "Tệp tải cũ chưa gán hội thoại",
                                        "Uncategorized legacy downloads",
                                    )),
                            )
                            .child(div().text_size(pal.fs(11.0)).text_color(pal.text2).child(
                                if lang.is_en() {
                                    format!(
                                        "{} files (click folder icon to inspect)",
                                        sum.legacy_count
                                    )
                                } else {
                                    format!(
                                        "{} tệp · bấm biểu tượng thư mục để kiểm tra trước",
                                        sum.legacy_count
                                    )
                                },
                            ))
                            .when(!leg_samples.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(pal.fs(11.0))
                                        .text_color(pal.faint)
                                        .truncate()
                                        .child(leg_samples),
                                )
                            }),
                    )
                    .when(!leg_dir.is_empty(), |el| {
                        el.child(inspect_folder_btn(
                            "st-legacy-dir".to_string(),
                            leg_dir,
                            lang,
                            pal,
                        ))
                    })
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text)
                            .flex_shrink_0()
                            .child(fmt_bytes_nonempty(sum.legacy_bytes)),
                    ),
            );
        }

        if !any_row {
            list_col = list_col.child(
                div()
                    .w_full()
                    .py(px(28.0))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .child(icon(IconKind::PieChart, 24.0, pal.faint))
                    .child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(
                        if self.loading {
                            t(lang, "Đang quét cache…", "Scanning cache…")
                        } else {
                            t(
                                lang,
                                "Chưa có tệp hoặc ảnh cục bộ nào để dọn",
                                "No local files or cached images to clear",
                            )
                        },
                    )),
            );
        }

        list_col.into_any_element()
    }

    pub(super) fn render_storage_footer(
        &self,
        selected_bytes: u64,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let view_clear = cx.entity().clone();
        let can_clear = selected_bytes > 0 && !self.cleaning && !self.loading;
        let clear_label = if self.cleaning {
            t(lang, "Đang dọn…", "Clearing…").to_string()
        } else if selected_bytes > 0 {
            if lang.is_en() {
                format!("Clear selected ({})", fmt_bytes_nonempty(selected_bytes))
            } else {
                format!("Dọn đã chọn ({})", fmt_bytes_nonempty(selected_bytes))
            }
        } else {
            t(lang, "Dọn dữ liệu đã chọn", "Clear selected").to_string()
        };

        div()
            .w_full()
            .px(px(16.0))
            .py(px(11.0))
            .rounded_b(px(Radius::SHEET - 1.0))
            .border_t_1()
            .border_color(pal.border)
            .bg(pal.surface)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(icon(IconKind::Shield, 13.5, pal.green))
                    .child(
                        div()
                            .flex_1()
                            .text_size(pal.fs(11.0))
                            .text_color(pal.muted)
                            .child(t(
                                lang,
                                "Chỉ xoá bộ nhớ đệm cục bộ. Tin nhắn và Downloads được giữ nguyên.",
                                "Clears local cache only. Messages and Downloads remain intact.",
                            )),
                    ),
            )
            .child(
                div()
                    .id("st-clear-selected")
                    .px(px(13.0))
                    .py(px(7.5))
                    .rounded(px(Radius::SM))
                    .bg(if can_clear { pal.danger } else { pal.surface2 })
                    .border_1()
                    .border_color(if can_clear { pal.danger } else { pal.border })
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .flex_shrink_0()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if can_clear { pal.white() } else { pal.faint })
                    .when(can_clear, |el| {
                        el.cursor_pointer()
                            .hover(|s| s.opacity(0.9))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                view_clear.update(cx, |this, cx| this.clear_selected(cx));
                            })
                    })
                    .child(icon(
                        IconKind::Trash,
                        13.5,
                        if can_clear { pal.white() } else { pal.faint },
                    ))
                    .child(clear_label),
            )
            .into_any_element()
    }
}
