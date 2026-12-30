//! Diagnostics & Logs card rendered inside Settings -> System so users can locate and
//! open `app.log`, `crash.log`, or the log directory in one click across Linux/Windows/macOS.

use std::rc::Rc;

use gpui::Role;
use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, KeyDownEvent, SharedString, div, px};
use zalo_domain::i18n::{Lang, t};
use zaly_state::{
    AppRegistry, actions,
    runtime::{is_regular_non_symlink_file, open_local, open_or_create_local_dir},
};

use crate::design::icons::{IconKind, icon};
use crate::design::theme::Palette;
use crate::design::tokens::{Elevation, Radius};

fn open_log_file_or_toast(path: std::path::PathBuf, file_label: &'static str, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let lang = reg.lang(cx);
    cx.spawn(async move |cx| {
        let path_bg = path.clone();
        let exists = cx
            .background_executor()
            .spawn(async move { is_regular_non_symlink_file(&path_bg) })
            .await;
        if exists {
            open_local(&path.to_string_lossy());
        } else {
            let msg = if lang.is_en() {
                format!("No {file_label} file recorded yet")
            } else {
                format!("Chưa có tệp {file_label} nào được ghi")
            };
            cx.update(|cx| {
                reg.show_toast(msg, false, cx);
            });
        }
    })
    .detach();
}

/// Render the Diagnostics & Logs card showing exact log paths and quick-open actions.
pub(super) fn render_diagnostics_card(lang: Lang, pal: Palette, cx: &App) -> AnyElement {
    let reg = AppRegistry::get(cx);
    let logs_dir = reg.logs_dir();
    let app_log = reg.app_log_path();
    let crash_log = reg.crash_log_path();
    let logs_dir_str = logs_dir.to_string_lossy().to_string();

    let dir_open = logs_dir_str.clone();
    let dir_copy = logs_dir_str.clone();
    let app_log_open = app_log.clone();
    let crash_log_open = crash_log.clone();

    let btn_style = |id: &'static str,
                     kind: IconKind,
                     label: &'static str,
                     accent_fg: gpui::Hsla,
                     on_activate: Rc<dyn Fn(&mut App) + 'static>| {
        let on_click = Rc::clone(&on_activate);
        let on_key = Rc::clone(&on_activate);
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(SharedString::from(label))
            .focusable()
            .tab_stop(true)
            .min_h(px(28.0))
            .px(px(10.0))
            .py(px(5.0))
            .rounded(px(Radius::SM))
            .bg(pal.surface2)
            .border_1()
            .border_color(pal.border)
            .text_size(pal.fs(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(pal.text)
            .flex()
            .items_center()
            .gap(px(5.0))
            .cursor_pointer()
            .hover(move |s| s.bg(pal.surface3))
            .active(move |s| s.opacity(0.84))
            .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
            .on_key_down(move |ev: &KeyDownEvent, _, cx| {
                let k = ev.keystroke.key.as_str();
                if (k == "enter" || k == "space")
                    && !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.platform
                    && !ev.keystroke.modifiers.alt
                {
                    cx.stop_propagation();
                    on_key(cx);
                }
            })
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                on_click(cx);
            })
            .child(icon(kind, 13.0, accent_fg))
            .child(label)
    };

    div()
        .w_full()
        .p(px(12.0))
        .rounded(px(Radius::LG))
        .bg(pal.surface)
        .border_1()
        .border_color(pal.border)
        .flex()
        .flex_col()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(pal.fs(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text)
                        .child(t(
                            lang,
                            "Nhật ký ứng dụng & báo cáo lỗi (app.log · crash.log)",
                            "Application & crash logs (app.log · crash.log)",
                        )),
                )
                .child(
                    div()
                        .text_size(pal.fs(11.0))
                        .text_color(pal.muted)
                        .truncate()
                        .child(SharedString::from(logs_dir_str)),
                ),
        )
        .child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.0))
                .child(btn_style(
                    "set-sys-open-logs-dir",
                    IconKind::Folder,
                    t(lang, "Mở thư mục log", "Open logs folder"),
                    pal.accent_fg,
                    Rc::new(move |_| {
                        open_or_create_local_dir(&dir_open);
                    }),
                ))
                .child(btn_style(
                    "set-sys-open-app-log",
                    IconKind::File,
                    "app.log",
                    pal.text2,
                    Rc::new(move |cx| {
                        open_log_file_or_toast(app_log_open.clone(), "app.log", cx);
                    }),
                ))
                .child(btn_style(
                    "set-sys-open-crash-log",
                    IconKind::AlertCircle,
                    "crash.log",
                    pal.danger_fg,
                    Rc::new(move |cx| {
                        open_log_file_or_toast(crash_log_open.clone(), "crash.log", cx);
                    }),
                ))
                .child(btn_style(
                    "set-sys-copy-logs-path",
                    IconKind::Copy,
                    t(lang, "Sao chép đường dẫn", "Copy path"),
                    pal.muted,
                    Rc::new(move |cx| {
                        actions::message_archive::copy_text(&dir_copy, cx);
                    }),
                )),
        )
        .into_any_element()
}
