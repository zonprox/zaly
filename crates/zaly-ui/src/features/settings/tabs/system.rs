//! System Settings tab (updates, autostart, tray behavior, keyboard shortcuts, and links).

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, SharedString, div, px, relative};
use gpui_component::scroll::Scrollbar;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::settings::{ShellSettings, ShellSettingsPatch, UpdatePhase, UpdateState};
use zaly_assets::changelog::CHANGELOG_MD;
use zaly_state::{AppEvent, AppRegistry, actions, runtime::open_external};

use crate::design::brand::zaly_brand_mark;
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::badge::pill_badge;
use crate::design::theme::Palette;
use crate::design::tokens::{Elevation, Radius, TypeScale};

use super::super::apply_shell_patch;
use super::super::modal::SettingsModalView;
use super::system_diagnostics::render_diagnostics_card;
use super::{GroupedToggleRowProps, footer_link, grouped_toggle_row, kbd_chip, section_title};

const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const GITHUB_URL: &str = "https://github.com/zonprox/zaly";
const RELEASES_URL: &str = "https://github.com/zonprox/zaly/releases";
const ISSUES_URL: &str = "https://github.com/zonprox/zaly/issues";

fn format_mb(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_048_576.0)
}

impl SettingsModalView {
    pub(in crate::features::settings) fn render_system_tab(
        &self,
        lang: Lang,
        cfg: &ShellSettings,
        upd: &UpdateState,
        pal: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let logo_el = zaly_brand_mark(38.0, pal, cx);

        let cur_ver = format!("v{CURRENT_VERSION}");
        let has_notice = upd.has_update_notice();
        let can_self_replace = upd.install_kind.can_self_replace();

        let (status_text, status_color, progress_ratio, notes_line, release_url_opt): (
            String,
            gpui::Hsla,
            Option<f32>,
            Option<String>,
            Option<String>,
        ) = match &upd.phase {
            UpdatePhase::Idle => (
                t(lang, "Sẵn sàng kiểm tra cập nhật", "Ready to check").to_string(),
                pal.muted,
                None,
                None,
                None,
            ),
            UpdatePhase::Checking => (
                t(lang, "Đang kiểm tra…", "Checking…").to_string(),
                pal.muted,
                None,
                None,
                None,
            ),
            UpdatePhase::UpToDate => {
                let text = match upd.last_checked_hm.as_deref().filter(|s| !s.is_empty()) {
                    Some(hm) => {
                        if lang.is_en() {
                            format!("Up to date · {hm}")
                        } else {
                            format!("Mới nhất · {hm}")
                        }
                    }
                    None => t(lang, "Phiên bản mới nhất", "Up to date").to_string(),
                };
                (text, pal.green, None, None, None)
            }
            UpdatePhase::Available(rel) => {
                let text = if !can_self_replace || rel.asset_url.is_none() {
                    if lang.is_en() {
                        format!("v{} available · Download manually", rel.version)
                    } else {
                        format!("Có bản v{} · Tải thủ công", rel.version)
                    }
                } else if lang.is_en() {
                    format!("v{} available", rel.version)
                } else {
                    format!("Có bản mới v{}", rel.version)
                };
                let notes = if rel.notes.trim().is_empty() {
                    None
                } else {
                    Some(rel.notes.clone())
                };
                (
                    text,
                    pal.accent_fg,
                    None,
                    notes,
                    Some(rel.release_url.clone()),
                )
            }
            UpdatePhase::Downloading {
                release,
                downloaded,
                total,
            } => {
                let (pct, ratio, meta) = if *total > 0 {
                    let r = (*downloaded as f64 / *total as f64).clamp(0.0, 1.0);
                    let p = (r * 100.0).round() as u32;
                    (
                        p,
                        r as f32,
                        format!("{} / {}", format_mb(*downloaded), format_mb(*total)),
                    )
                } else {
                    (0, 0.15, format_mb(*downloaded))
                };
                let text = if *total > 0 {
                    if lang.is_en() {
                        format!("Downloading v{}… {pct}% ({meta})", release.version)
                    } else {
                        format!("Đang tải v{}… {pct}% ({meta})", release.version)
                    }
                } else if lang.is_en() {
                    format!("Downloading v{}… {meta}", release.version)
                } else {
                    format!("Đang tải v{}… {meta}", release.version)
                };
                (text, pal.accent_fg, Some(ratio), None, None)
            }
            UpdatePhase::ReadyToRestart { release, .. } => {
                let text = if lang.is_en() {
                    format!("v{} ready — restart to update", release.version)
                } else {
                    format!("v{} sẵn sàng — khởi động lại", release.version)
                };
                (text, pal.green, Some(1.0), None, None)
            }
            UpdatePhase::Applying(release) => {
                let text = if lang.is_en() {
                    format!("Applying v{}…", release.version)
                } else {
                    format!("Đang áp dụng v{}…", release.version)
                };
                (text, pal.accent_fg, Some(1.0), None, None)
            }
            UpdatePhase::Error(err) => (err.clone(), pal.danger_fg, None, None, None),
        };

        let action_el: AnyElement = match &upd.phase {
            UpdatePhase::Checking => div()
                .px(px(11.0))
                .py(px(7.0))
                .rounded(px(8.0))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.muted)
                .whitespace_nowrap()
                .flex_shrink_0()
                .child(t(lang, "Đang kiểm tra…", "Checking…"))
                .into_any_element(),
            UpdatePhase::Downloading { .. } => div()
                .px(px(11.0))
                .py(px(7.0))
                .rounded(px(8.0))
                .bg(pal.accent_soft)
                .border_1()
                .border_color(pal.accent_border())
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.accent_fg)
                .whitespace_nowrap()
                .flex_shrink_0()
                .child(t(lang, "Đang tải…", "Downloading…"))
                .into_any_element(),
            UpdatePhase::Applying(_) => div()
                .px(px(11.0))
                .py(px(7.0))
                .rounded(px(8.0))
                .bg(pal.accent_soft)
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.accent_fg)
                .whitespace_nowrap()
                .flex_shrink_0()
                .child(t(lang, "Đang cài…", "Applying…"))
                .into_any_element(),
            UpdatePhase::Available(rel) => {
                let direct = can_self_replace && rel.asset_url.is_some();
                let btn_label = if direct {
                    t(lang, "Cập nhật", "Update")
                } else {
                    t(lang, "Tải về", "Download")
                };
                let btn_icon = if direct {
                    IconKind::Download
                } else {
                    IconKind::ExternalLink
                };
                div()
                    .id("set-sys-update-go")
                    .px(px(12.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .bg(pal.accent)
                    .text_color(pal.accent_ink)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .whitespace_nowrap()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.accent2))
                    .active(move |s| s.opacity(0.86))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::updater::start_download_update(cx);
                    })
                    .child(icon(btn_icon, 13.5, pal.accent_ink))
                    .child(btn_label)
                    .into_any_element()
            }
            UpdatePhase::ReadyToRestart { .. } => div()
                .id("set-sys-update-restart")
                .px(px(12.0))
                .py(px(7.0))
                .rounded(px(8.0))
                .bg(pal.green)
                .text_color(pal.white())
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .whitespace_nowrap()
                .flex_shrink_0()
                .cursor_pointer()
                .hover(move |s| s.opacity(0.92))
                .active(move |s| s.opacity(0.84))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    actions::updater::apply_staged_update_and_restart(cx);
                })
                .child(icon(IconKind::RotateCw, 13.5, pal.white()))
                .child(t(lang, "Khởi động lại", "Restart"))
                .into_any_element(),
            UpdatePhase::Idle | UpdatePhase::UpToDate | UpdatePhase::Error(_) => {
                let label = if matches!(upd.phase, UpdatePhase::Error(_)) {
                    t(lang, "Thử lại", "Retry")
                } else {
                    t(lang, "Kiểm tra", "Check")
                };
                div()
                    .id("set-sys-update-check")
                    .px(px(11.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border_strong)
                    .text_color(pal.text)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .active(move |s| s.opacity(0.84))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::updater::check_for_updates_now(true, cx);
                    })
                    .child(icon(IconKind::RotateCw, 13.0, pal.text2))
                    .child(label)
                    .into_any_element()
            }
        };

        let mut version_card = div()
            .w_full()
            .p(px(14.0))
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(if has_notice {
                pal.accent_alpha(if pal.is_dark { 0.42 } else { 0.36 })
            } else {
                pal.border
            })
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(logo_el)
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .flex()
                            .flex_col()
                            .gap(px(3.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(7.0))
                                    .child(
                                        div()
                                            .text_size(pal.fs(14.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(pal.text)
                                            .child("Zaly"),
                                    )
                                    .child(pill_badge(
                                        cur_ver,
                                        if has_notice {
                                            pal.accent_soft
                                        } else {
                                            pal.surface3
                                        },
                                        if has_notice { pal.accent_fg } else { pal.text2 },
                                    )),
                            )
                            .child(
                                div()
                                    .text_size(pal.fs(12.0))
                                    .text_color(status_color)
                                    .whitespace_normal()
                                    .child(status_text),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .flex_shrink_0()
                            .child({
                                let view_cl = cx.entity().clone();
                                div()
                                    .id("set-sys-view-changelog")
                                    .px(px(10.0))
                                    .py(px(7.0))
                                    .rounded(px(8.0))
                                    .bg(pal.surface2)
                                    .border_1()
                                    .border_color(pal.border)
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text2)
                                    .flex()
                                    .items_center()
                                    .gap(px(5.0))
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        view_cl.update(cx, |this, cx| {
                                            this.changelog_open = true;
                                            cx.notify();
                                        });
                                    })
                                    .child(icon(IconKind::File, 13.0, pal.muted))
                                    .child(t(lang, "Xem thay đổi phiên bản", "View Changelog"))
                            })
                            .child(action_el),
                    ),
            );

        if let Some(ratio) = progress_ratio {
            let fill_color = if matches!(upd.phase, UpdatePhase::ReadyToRestart { .. }) {
                pal.green
            } else {
                pal.accent
            };
            version_card = version_card.child(
                div()
                    .w_full()
                    .h(px(4.0))
                    .rounded_full()
                    .bg(pal.surface3)
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(relative(ratio.clamp(0.0, 1.0)))
                            .rounded_full()
                            .bg(fill_color),
                    ),
            );
        }

        if let Some(notes) = notes_line {
            let mut notes_row = div()
                .w_full()
                .pt(px(8.0))
                .border_t_1()
                .border_color(pal.line_soft)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.0))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(pal.fs(12.0))
                        .text_color(pal.muted)
                        .whitespace_normal()
                        .child(notes),
                );
            if let Some(rel_url) = release_url_opt {
                notes_row = notes_row.child(
                    div()
                        .id("set-sys-release-notes")
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.accent_fg)
                        .whitespace_nowrap()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .hover(move |s| s.underline())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            open_external(&rel_url);
                        })
                        .child(t(lang, "Chi tiết", "Details")),
                );
            }
            version_card = version_card.child(notes_row);
        }

        let system_group = div()
            .w_full()
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(grouped_toggle_row(
                GroupedToggleRowProps {
                    id: "set-sys-autostart",
                    kind: IconKind::Sparkles,
                    title: t(lang, "Khởi động cùng hệ thống", "Launch at login").into(),
                    desc: "".into(),
                    checked: cfg.autostart,
                    disabled: false,
                    with_top_divider: false,
                    pal,
                },
                move |v, window, cx| {
                    apply_shell_patch(
                        ShellSettingsPatch {
                            autostart: Some(v),
                            ..Default::default()
                        },
                        Some(window),
                        cx,
                    );
                },
            ))
            .child(grouped_toggle_row(
                GroupedToggleRowProps {
                    id: "set-sys-minimize-tray",
                    kind: IconKind::Bell,
                    title: t(lang, "Thu gọn xuống khay khi đóng", "Minimize to tray").into(),
                    desc: t(
                        lang,
                        "Tắt để thoát hẳn khi bấm đóng",
                        "Turn off to quit on close",
                    )
                    .into(),
                    checked: cfg.minimize_to_tray,
                    disabled: false,
                    with_top_divider: true,
                    pal,
                },
                move |v, window, cx| {
                    apply_shell_patch(
                        ShellSettingsPatch {
                            minimize_to_tray: Some(v),
                            ..Default::default()
                        },
                        Some(window),
                        cx,
                    );
                },
            ))
            .child(grouped_toggle_row(
                GroupedToggleRowProps {
                    id: "set-sys-start-minimized",
                    kind: IconKind::Minimize,
                    title: t(lang, "Khởi động thu gọn", "Start minimized").into(),
                    desc: t(
                        lang,
                        "Ẩn vào khay hệ thống khi vừa khởi chạy",
                        "Launch silently into the tray without opening the main window",
                    )
                    .into(),
                    checked: cfg.start_minimized,
                    disabled: false,
                    with_top_divider: true,
                    pal,
                },
                move |v, _, cx| {
                    actions::appearance::set_start_minimized(v, cx);
                },
            ))
            .child(grouped_toggle_row(
                GroupedToggleRowProps {
                    id: "set-sys-autocheck",
                    kind: IconKind::RotateCw,
                    title: t(lang, "Tự kiểm tra cập nhật", "Auto-check updates").into(),
                    desc: "".into(),
                    checked: cfg.auto_check_updates,
                    disabled: false,
                    with_top_divider: true,
                    pal,
                },
                move |v, window, cx| {
                    apply_shell_patch(
                        ShellSettingsPatch {
                            auto_check_updates: Some(v),
                            ..Default::default()
                        },
                        Some(window),
                        cx,
                    );
                },
            ));

        let shortcuts_card = div()
            .w_full()
            .px(px(12.0))
            .py(px(10.0))
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_x(px(14.0))
            .gap_y(px(8.0))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(14.0))
                    .gap_y(px(8.0))
                    .child(kbd_chip(
                        "Ctrl+Shift+P",
                        t(lang, "Cài đặt", "Settings"),
                        pal,
                    ))
                    .child(kbd_chip(
                        "Ctrl+K",
                        t(lang, "Tìm hội thoại", "Search chats"),
                        pal,
                    ))
                    .child(kbd_chip(
                        "Ctrl+V",
                        t(lang, "Dán ảnh / tệp", "Paste media"),
                        pal,
                    ))
                    .child(kbd_chip(
                        if cfg!(target_os = "macos") {
                            "⌘L"
                        } else {
                            "Ctrl+L"
                        },
                        t(lang, "Khoá màn hình", "Lock screen"),
                        pal,
                    ))
                    .child(kbd_chip(
                        "Ctrl+Q",
                        t(lang, "Thoát ứng dụng", "Quit app"),
                        pal,
                    )),
            )
            .child(
                div()
                    .id("set-sys-quit-btn")
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(11.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(pal.danger_alpha(if pal.is_dark { 0.14 } else { 0.10 }))
                    .border_1()
                    .border_color(pal.danger_alpha(0.35))
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.danger_fg)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.danger_alpha(if pal.is_dark { 0.24 } else { 0.18 })))
                    .on_click(move |_, _, cx| {
                        let reg = AppRegistry::cloned(cx);
                        reg.mark_quitting();
                        reg.overlay.update(cx, |_, cx| {
                            cx.emit(AppEvent::QuitApp);
                        });
                    })
                    .child(icon(IconKind::Logout, 13.0, pal.danger_fg))
                    .child(t(lang, "Thoát Zaly", "Quit Zaly")),
            );

        let footer = div()
            .w_full()
            .pt(px(12.0))
            .border_t_1()
            .border_color(pal.line_soft)
            .flex()
            .flex_col()
            .items_center()
            .gap(px(5.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(6.0))
                    .child(footer_link("set-sys-link-gh", "GitHub", GITHUB_URL, pal))
                    .child(
                        div()
                            .text_size(pal.fs(11.0))
                            .text_color(pal.faint)
                            .child("·"),
                    )
                    .child(footer_link(
                        "set-sys-link-rel",
                        t(lang, "Ghi chú phát hành", "Release notes"),
                        RELEASES_URL,
                        pal,
                    ))
                    .child(
                        div()
                            .text_size(pal.fs(11.0))
                            .text_color(pal.faint)
                            .child("·"),
                    )
                    .child(footer_link(
                        "set-sys-link-issues",
                        t(lang, "Báo lỗi", "Report issue"),
                        ISSUES_URL,
                        pal,
                    )),
            )
            .child(
                div()
                    .text_size(pal.fs(11.0))
                    .text_color(pal.faint)
                    .text_center()
                    .child(t(
                        lang,
                        "Zaly — Độc lập, không liên kết VNG / Zalo",
                        "Zaly — Independent client, not affiliated with VNG / Zalo",
                    )),
            );

        div()
            .w_full()
            .min_h(px(456.0))
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(version_card)
            .child(
                div()
                    .mt(px(2.0))
                    .child(section_title(t(lang, "Hệ thống", "System"), pal)),
            )
            .child(system_group)
            .child(
                div()
                    .mt(px(2.0))
                    .child(section_title(t(lang, "Phím tắt", "Shortcuts"), pal)),
            )
            .child(shortcuts_card)
            .child(div().mt(px(2.0)).child(section_title(
                t(lang, "Chẩn đoán & Nhật ký", "Diagnostics & Logs"),
                pal,
            )))
            .child(render_diagnostics_card(lang, pal, cx))
            .child(div().flex_1().min_h(px(16.0)))
            .child(footer)
            .into_any_element()
    }

    pub(in crate::features::settings) fn render_changelog_overlay(
        &self,
        lang: Lang,
        pal: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let view_close_bg = cx.entity().clone();
        let view_close_btn = cx.entity().clone();

        let mut body = div()
            .id("set-changelog-scroll")
            .w_full()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .track_scroll(&self.changelog_scroll)
            .px(px(18.0))
            .py(px(14.0))
            .flex()
            .flex_col()
            .gap(px(6.0));

        for raw_line in CHANGELOG_MD.lines() {
            let line = raw_line.trim_end();
            if line.is_empty() {
                body = body.child(div().h(px(4.0)));
                continue;
            }
            if let Some(h1) = line.strip_prefix("# ") {
                body = body.child(
                    div()
                        .pt(px(2.0))
                        .pb(px(4.0))
                        .text_size(pal.fs(16.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.text)
                        .whitespace_normal()
                        .child(SharedString::from(h1.to_string())),
                );
            } else if let Some(h2) = line.strip_prefix("## ") {
                body = body.child(
                    div()
                        .pt(px(8.0))
                        .pb(px(2.0))
                        .border_b_1()
                        .border_color(pal.line_soft)
                        .text_size(pal.fs(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.accent_fg)
                        .whitespace_normal()
                        .child(SharedString::from(h2.to_string())),
                );
            } else if let Some(h3) = line.strip_prefix("### ") {
                body = body.child(
                    div()
                        .pt(px(4.0))
                        .text_size(pal.fs(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .whitespace_normal()
                        .child(SharedString::from(h3.to_string())),
                );
            } else if let Some(bullet) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* "))
            {
                body = body.child(
                    div()
                        .w_full()
                        .pl(px(4.0))
                        .flex()
                        .items_start()
                        .gap(px(7.0))
                        .child(
                            div()
                                .mt(px(6.0))
                                .size(px(4.5))
                                .rounded_full()
                                .bg(pal.accent)
                                .flex_shrink_0(),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(pal.fs(13.0))
                                .line_height(px(18.0))
                                .text_color(pal.text2)
                                .whitespace_normal()
                                .child(SharedString::from(bullet.to_string())),
                        ),
                );
            } else {
                body = body.child(
                    div()
                        .text_size(pal.fs(13.0))
                        .line_height(px(18.0))
                        .text_color(pal.muted)
                        .whitespace_normal()
                        .child(SharedString::from(line.to_string())),
                );
            }
        }

        let header = div()
            .w_full()
            .h(px(48.0))
            .px(px(16.0))
            .border_b_1()
            .border_color(pal.line_soft)
            .flex()
            .items_center()
            .justify_between()
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(icon(IconKind::File, 15.0, pal.accent_fg))
                    .child(
                        div()
                            .text_size(pal.fs(TypeScale::BODY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text)
                            .child(t(lang, "Nhật ký thay đổi", "Changelog")),
                    )
                    .child(pill_badge(
                        format!("v{CURRENT_VERSION}"),
                        pal.accent_soft,
                        pal.accent_fg,
                    )),
            )
            .child(
                div()
                    .id("set-changelog-close")
                    .size(px(28.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        view_close_btn.update(cx, |this, cx| {
                            this.changelog_open = false;
                            cx.notify();
                        });
                    })
                    .child(icon(IconKind::Close, 14.0, pal.muted)),
            );

        let sb = Scrollbar::vertical(&self.changelog_scroll);

        let sheet = div()
            .id("set-changelog-sheet")
            .w(px(580.0))
            .max_w(relative(0.92))
            .h(px(480.0))
            .max_h(relative(0.88))
            .rounded(px(Radius::SHEET))
            .bg(pal.chat_bg)
            .border_1()
            .border_color(pal.border_strong)
            .shadow(Elevation::sheet(pal.is_dark))
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(header)
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .child(body)
                    .child(sb),
            );

        div()
            .id("set-changelog-backdrop")
            .absolute()
            .inset_0()
            .bg(pal.black_alpha(0.54))
            .flex()
            .items_center()
            .justify_center()
            .p(px(16.0))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                view_close_bg.update(cx, |this, cx| {
                    this.changelog_open = false;
                    cx.notify();
                });
            })
            .child(sheet)
            .into_any_element()
    }
}
