//! Hotkey Studio tab: interactive shortcut recorder, internal duplicate detection, ShareX-style
//! one-shot OS availability indicator dots (green / red / yellow), and reset defaults.

use std::collections::{BTreeMap, HashMap};

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, KeyDownEvent, SharedString, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::capture::{
    HotkeyAvailability, default_screenshot_hide_hotkey, default_screenshot_hotkey,
};
use zalo_domain::model::settings::{ShellSettings, ShellSettingsPatch};
use zaly_state::{AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::badge::pill_badge;
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};
use crate::features::shell::shortcuts::format_hotkey_from_event;

use super::super::apply_shell_patch;
use super::super::modal::SettingsModalView;
use super::capture_ocr::availability_dot;
use super::section_title;

pub(super) struct HotkeySpec {
    pub id: &'static str,
    pub label_vi: &'static str,
    pub label_en: &'static str,
    pub desc_vi: &'static str,
    pub desc_en: &'static str,
    pub default_combo: &'static str,
}

pub(super) fn hotkey_specs() -> Vec<HotkeySpec> {
    let mod_key = if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    };
    let shot_def: &'static str = if cfg!(target_os = "macos") {
        "Cmd+Alt+S"
    } else {
        "Ctrl+Alt+S"
    };
    let shot_hide_def: &'static str = if cfg!(target_os = "macos") {
        "Cmd+Alt+A"
    } else {
        "Ctrl+Alt+A"
    };
    let search_chat: &'static str = if mod_key == "Cmd" { "Cmd+F" } else { "Ctrl+F" };
    let search_global: &'static str = if mod_key == "Cmd" {
        "Cmd+Shift+F"
    } else {
        "Ctrl+Shift+F"
    };
    let quick_search: &'static str = if mod_key == "Cmd" { "Cmd+K" } else { "Ctrl+K" };
    let toggle_sidebar: &'static str = if mod_key == "Cmd" { "Cmd+B" } else { "Ctrl+B" };
    let lock_app: &'static str = if mod_key == "Cmd" { "Cmd+L" } else { "Ctrl+L" };
    let anti_peek: &'static str = if mod_key == "Cmd" {
        "Cmd+Shift+H"
    } else {
        "Ctrl+Shift+H"
    };
    let settings: &'static str = if mod_key == "Cmd" { "Cmd+," } else { "Ctrl+," };

    vec![
        HotkeySpec {
            id: "screenshot_include",
            label_vi: "Chụp màn hình (kèm Zaly)",
            label_en: "Capture screenshot (with Zaly)",
            desc_vi: "Mở trình chụp & chú thích 1:1 ngay trên màn hình hiện tại",
            desc_en: "Open the 1:1 capture & annotation overlay on the active display",
            default_combo: shot_def,
        },
        HotkeySpec {
            id: "screenshot_hide",
            label_vi: "Ẩn Zaly rồi chụp màn hình",
            label_en: "Hide Zaly & capture screenshot",
            desc_vi: "Ẩn nhanh cửa sổ Zaly rồi chụp vùng phía sau",
            desc_en: "Temporarily hides Zaly before capturing the screen behind it",
            default_combo: shot_hide_def,
        },
        HotkeySpec {
            id: "search_chat",
            label_vi: "Tìm trong cuộc trò chuyện",
            label_en: "Search in current chat",
            desc_vi: "Mở thanh tìm nổi góc trên phải cuộc trò chuyện",
            desc_en: "Toggle the floating in-chat search bar",
            default_combo: search_chat,
        },
        HotkeySpec {
            id: "search_global",
            label_vi: "Tìm kiếm toàn cục",
            label_en: "Global search",
            desc_vi: "Tìm tin nhắn và cuộc trò chuyện trên toàn bộ Zaly",
            desc_en: "Search messages and conversations across Zaly",
            default_combo: search_global,
        },
        HotkeySpec {
            id: "quick_search",
            label_vi: "Chuyển nhanh cuộc trò chuyện",
            label_en: "Quick conversation switcher",
            desc_vi: "Mở nhanh ô tìm hội thoại ở thanh bên",
            desc_en: "Jump to the sidebar quick search box",
            default_combo: quick_search,
        },
        HotkeySpec {
            id: "toggle_sidebar",
            label_vi: "Ẩn / hiện thanh bên",
            label_en: "Toggle sidebar",
            desc_vi: "Thu gọn hoặc mở rộng danh sách hội thoại",
            desc_en: "Collapse or expand the conversation sidebar",
            default_combo: toggle_sidebar,
        },
        HotkeySpec {
            id: "lock_app",
            label_vi: "Khoá ứng dụng",
            label_en: "Lock Zaly",
            desc_vi: "Khoá màn hình Zaly ngay bằng mã PIN",
            desc_en: "Lock Zaly immediately behind your passcode",
            default_combo: lock_app,
        },
        HotkeySpec {
            id: "anti_peek",
            label_vi: "Bật / tắt chống nhìn trộm",
            label_en: "Toggle anti-peek mode",
            desc_vi: "Che nhanh tên, ảnh đại diện và nội dung tin nhắn",
            desc_en: "Instantly mask names, avatars, and message previews",
            default_combo: anti_peek,
        },
        HotkeySpec {
            id: "settings",
            label_vi: "Mở Cài đặt",
            label_en: "Open Settings",
            desc_vi: "Mở hoặc chuyển tiêu điểm sang cửa sổ Cài đặt",
            desc_en: "Open or focus the standalone Settings window",
            default_combo: settings,
        },
    ]
}

pub(super) fn effective_combo_for(spec: &HotkeySpec, cfg: &ShellSettings) -> String {
    match spec.id {
        "screenshot_include" => cfg.screenshot_hotkey.clone(),
        "screenshot_hide" => cfg.screenshot_hide_hotkey.clone(),
        other => cfg
            .custom_hotkeys
            .get(other)
            .cloned()
            .unwrap_or_else(|| spec.default_combo.to_string()),
    }
}

pub(in crate::features::settings) fn collect_all_configured_combos(
    cfg: &ShellSettings,
) -> Vec<String> {
    hotkey_specs()
        .iter()
        .map(|s| effective_combo_for(s, cfg))
        .filter(|c| !c.trim().is_empty())
        .collect()
}

impl SettingsModalView {
    /// Capture a pressed key combination while recording in Hotkey Studio.
    /// Returns `true` if the event was consumed (including `Escape` to cancel recording).
    pub fn handle_hotkey_record(&mut self, ev: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let Some(target_id) = self.recording_hotkey_id.clone() else {
            return false;
        };
        if ev.keystroke.key.eq_ignore_ascii_case("escape") {
            self.recording_hotkey_id = None;
            cx.notify();
            return true;
        }
        let Some(combo) = format_hotkey_from_event(ev) else {
            return true;
        };
        self.recording_hotkey_id = None;
        let patch = match target_id.as_str() {
            "screenshot_include" => ShellSettingsPatch {
                screenshot_hotkey: Some(combo.clone()),
                ..Default::default()
            },
            "screenshot_hide" => ShellSettingsPatch {
                screenshot_hide_hotkey: Some(combo.clone()),
                ..Default::default()
            },
            other => {
                let mut map = AppRegistry::get(cx)
                    .settings
                    .read(cx)
                    .shell_settings
                    .custom_hotkeys
                    .clone();
                map.insert(other.to_string(), combo.clone());
                ShellSettingsPatch {
                    custom_hotkeys: Some(map),
                    ..Default::default()
                }
            }
        };
        apply_shell_patch(patch, None, cx);
        actions::screenshot::probe_hotkeys_once(vec![combo], cx);
        cx.notify();
        true
    }

    pub(in crate::features::settings) fn render_hotkeys_tab(
        &self,
        lang: Lang,
        cfg: &ShellSettings,
        pal: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let specs = hotkey_specs();
        let probes = AppRegistry::get(cx).settings.read(cx).hotkey_probes.clone();

        // Detect internal duplicates across Zaly's configured bindings.
        let mut counts: HashMap<String, usize> = HashMap::new();
        for s in &specs {
            let norm = effective_combo_for(s, cfg).to_ascii_lowercase();
            if !norm.is_empty() {
                *counts.entry(norm).or_insert(0) += 1;
            }
        }

        let combos_for_reprobe = collect_all_configured_combos(cfg);
        let top_bar = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                lang,
                "Nhấn vào ô phím tắt rồi gõ tổ hợp phím mới · Esc để huỷ",
                "Click a shortcut pill and press a new key combo · Esc to cancel",
            )))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .id("hk-reprobe")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(Radius::SM))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(5.0))
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                actions::screenshot::probe_hotkeys_once(
                                    combos_for_reprobe.clone(),
                                    cx,
                                );
                            })
                            .child(icon(IconKind::Refresh, 12.5, pal.muted))
                            .child(t(lang, "Kiểm tra xung đột", "Check conflicts")),
                    )
                    .child({
                        let view_rst = cx.entity().clone();
                        div()
                            .id("hk-reset-all")
                            .px(px(10.0))
                            .py(px(5.0))
                            .rounded(px(Radius::SM))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.muted)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3).text_color(pal.text))
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                view_rst.update(cx, |this, cx| {
                                    this.recording_hotkey_id = None;
                                    cx.notify();
                                });
                                let def_inc = default_screenshot_hotkey();
                                let def_hide = default_screenshot_hide_hotkey();
                                apply_shell_patch(
                                    ShellSettingsPatch {
                                        screenshot_hotkey: Some(def_inc.clone()),
                                        screenshot_hide_hotkey: Some(def_hide.clone()),
                                        custom_hotkeys: Some(BTreeMap::new()),
                                        ..Default::default()
                                    },
                                    Some(window),
                                    cx,
                                );
                                actions::screenshot::probe_hotkeys_once(
                                    vec![def_inc, def_hide],
                                    cx,
                                );
                            })
                            .child(t(lang, "Mặc định", "Reset defaults"))
                    }),
            );

        let mut list = div()
            .w_full()
            .rounded(px(Radius::LG))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .overflow_hidden()
            .flex()
            .flex_col();

        for (i, spec) in specs.into_iter().enumerate() {
            let combo = effective_combo_for(&spec, cfg);
            let is_recording = self.recording_hotkey_id.as_deref() == Some(spec.id);
            let is_dup = !combo.is_empty()
                && counts
                    .get(&combo.to_ascii_lowercase())
                    .copied()
                    .unwrap_or(0)
                    > 1;
            let avail = probes
                .get(&combo)
                .copied()
                .unwrap_or(HotkeyAvailability::Unknown);
            let spec_id = spec.id;
            let view_rec = cx.entity().clone();

            list = list.child(
                div()
                    .w_full()
                    .px(px(14.0))
                    .py(px(10.0))
                    .when(i > 0, |d| d.border_t_1().border_color(pal.line_soft))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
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
                                            .child(t(lang, spec.label_vi, spec.label_en)),
                                    )
                                    .when(is_dup, |el| {
                                        el.child(pill_badge(
                                            t(lang, "Trùng phím tắt", "Duplicate").to_string(),
                                            pal.danger_alpha(0.16),
                                            pal.danger_fg,
                                        ))
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(pal.fs(TypeScale::CALLOUT))
                                    .text_color(pal.muted)
                                    .child(t(lang, spec.desc_vi, spec.desc_en)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .flex_shrink_0()
                            .child(availability_dot(
                                SharedString::from(format!("hk-dot-{i}")),
                                avail,
                                lang,
                                pal,
                            ))
                            .child(
                                div()
                                    .id(SharedString::from(format!("hk-pill-{i}")))
                                    .min_w(px(116.0))
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(Radius::SM))
                                    .bg(if is_recording {
                                        pal.accent_soft
                                    } else {
                                        pal.surface2
                                    })
                                    .border_1()
                                    .border_color(if is_recording {
                                        pal.accent
                                    } else if is_dup {
                                        pal.danger_fg
                                    } else {
                                        pal.border_strong
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if is_recording {
                                        pal.accent_fg
                                    } else {
                                        pal.text
                                    })
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.accent_soft))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        view_rec.update(cx, |this, cx| {
                                            this.recording_hotkey_id = if is_recording {
                                                None
                                            } else {
                                                Some(spec_id.to_string())
                                            };
                                            cx.notify();
                                        });
                                    })
                                    .child(if is_recording {
                                        t(lang, "Nhấn tổ hợp phím…", "Press shortcut…").to_string()
                                    } else if combo.is_empty() {
                                        t(lang, "Chưa đặt", "Unset").to_string()
                                    } else {
                                        combo
                                    }),
                            ),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(section_title(
                t(lang, "Hotkey Studio — Phím tắt Zaly", "Hotkey Studio"),
                pal,
            ))
            .child(top_bar)
            .child(list)
            .into_any_element()
    }
}
