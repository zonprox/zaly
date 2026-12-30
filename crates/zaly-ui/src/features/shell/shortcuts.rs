//! Global keyboard shortcut handler (`Escape`, `Ctrl/Cmd+Q`, `Ctrl/Cmd+L`, `Ctrl/Cmd+B`, `Ctrl/Cmd+F`, `Ctrl/Cmd+K`, `Ctrl/Cmd+Shift+H`, `Ctrl/Cmd+,`).

#[cfg(target_os = "macos")]
use std::time::{Duration, Instant};

use gpui::{Context, KeyDownEvent, Window};
#[cfg(target_os = "macos")]
use zalo_domain::i18n::t;
use zalo_domain::model::CaptureMode;
use zalo_domain::model::settings::{ShellSettingsPatch, UI_SCALE_PRESETS};
#[cfg(not(target_os = "macos"))]
use zaly_state::ActiveModal;
use zaly_state::{AppEvent, AppRegistry, MainTab, actions};

use super::activity::record_user_activity_or_lock;
use super::root::RootShell;

#[cfg(target_os = "macos")]
const MACOS_QUIT_CONFIRM_WINDOW: Duration = Duration::from_millis(2500);

/// Match a GPUI `KeyDownEvent` against a user-configured combo string like `"Ctrl+Alt+S"`,
/// `"Cmd+Shift+F"`, or `"Alt+A"`.
pub fn matches_hotkey_combo(event: &KeyDownEvent, combo: &str) -> bool {
    let trimmed = combo.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut want_ctrl = false;
    let mut want_cmd = false;
    let mut want_alt = false;
    let mut want_shift = false;
    let mut want_key: Option<String> = None;
    for raw_part in trimmed.split('+') {
        let p = raw_part.trim();
        if p.is_empty() {
            continue;
        }
        match p.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => want_ctrl = true,
            "cmd" | "command" | "meta" | "super" | "win" => want_cmd = true,
            "alt" | "opt" | "option" => want_alt = true,
            "shift" => want_shift = true,
            other => {
                if want_key.is_some() {
                    return false;
                }
                want_key = Some(other.to_string());
            }
        }
    }
    let Some(target_key) = want_key else {
        return false;
    };
    let mods = &event.keystroke.modifiers;
    let mods_match = mods.control == want_ctrl
        && mods.platform == want_cmd
        && mods.alt == want_alt
        && mods.shift == want_shift;
    if !mods_match {
        return false;
    }
    let actual_key = event.keystroke.key.trim().to_ascii_lowercase();
    if actual_key == target_key {
        return true;
    }
    matches!(
        (target_key.as_str(), actual_key.as_str()),
        ("comma", ",")
            | (",", "comma")
            | ("plus" | "equal", "=" | "+")
            | ("=" | "+", "plus" | "equal")
            | ("minus", "-")
            | ("-", "minus")
            | ("space", " ")
            | (" ", "space")
    )
}

/// Format a GPUI `KeyDownEvent` into a canonical Hotkey Studio combo string (e.g. `"Ctrl+Alt+S"`).
/// Returns `None` if only modifier keys were pressed.
pub fn format_hotkey_from_event(event: &KeyDownEvent) -> Option<String> {
    let k = event.keystroke.key.trim();
    if k.is_empty()
        || matches!(
            k.to_ascii_lowercase().as_str(),
            "control" | "ctrl" | "shift" | "alt" | "meta" | "super" | "command" | "cmd" | "escape"
        )
    {
        return None;
    }
    let mods = &event.keystroke.modifiers;
    let mut parts: Vec<String> = Vec::new();
    if mods.control {
        parts.push("Ctrl".to_string());
    }
    if mods.platform {
        parts.push(if cfg!(target_os = "macos") {
            "Cmd".to_string()
        } else {
            "Super".to_string()
        });
    }
    if mods.alt {
        parts.push("Alt".to_string());
    }
    if mods.shift {
        parts.push("Shift".to_string());
    }
    if parts.is_empty() && !k.to_ascii_lowercase().starts_with('f') {
        return None;
    }
    let key_disp = if k.len() == 1 {
        k.to_ascii_uppercase()
    } else {
        k.to_string()
    };
    parts.push(key_disp);
    Some(parts.join("+"))
}

#[inline]
pub(crate) fn step_ui_scale_preset(cur: u16, key: &str) -> u16 {
    if key == "0" {
        100
    } else if key == "-" {
        UI_SCALE_PRESETS
            .iter()
            .rposition(|&p| p < cur)
            .map(|i| UI_SCALE_PRESETS[i])
            .unwrap_or(*UI_SCALE_PRESETS.first().unwrap_or(&80))
    } else {
        UI_SCALE_PRESETS
            .iter()
            .find(|&&p| p > cur)
            .copied()
            .unwrap_or(*UI_SCALE_PRESETS.last().unwrap_or(&200))
    }
}

fn trigger_guarded_quit(reg: &AppRegistry, cx: &mut gpui::App) {
    #[cfg(target_os = "macos")]
    {
        let now = Instant::now();
        let confirmed = reg.overlay.update(cx, |o, cx| {
            let within_window = o.macos_quit_armed_at.is_some_and(|armed| {
                now.saturating_duration_since(armed) <= MACOS_QUIT_CONFIRM_WINDOW
            });
            if within_window {
                o.macos_quit_armed_at = None;
                cx.emit(AppEvent::QuitApp);
                true
            } else {
                o.macos_quit_armed_at = Some(now);
                cx.notify();
                false
            }
        });
        if !confirmed {
            let lang = reg.lang(cx);
            reg.show_toast(
                t(
                    lang,
                    "Nhấn ⌘Q lần nữa để thoát Zaly",
                    "Press ⌘Q again to quit Zaly",
                ),
                false,
                cx,
            );
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        reg.overlay.update(cx, |o, cx| {
            if matches!(o.active_modal, Some(ActiveModal::QuitConfirm)) {
                o.close_modal();
                cx.emit(AppEvent::QuitApp);
            } else {
                o.close_popovers();
                o.open_modal(ActiveModal::QuitConfirm);
            }
            cx.notify();
        });
    }
}

impl RootShell {
    pub(super) fn on_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reg = AppRegistry::cloned(cx);
        let key = event.keystroke.key.as_str();
        let ctrl_or_cmd = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
        let shift = event.keystroke.modifiers.shift;

        if reg.session.read(cx).app_locked {
            if ctrl_or_cmd && !shift && key.eq_ignore_ascii_case("q") {
                reg.overlay.update(cx, |_, cx| {
                    cx.emit(AppEvent::QuitApp);
                });
                cx.stop_propagation();
            }
            return;
        }
        if !record_user_activity_or_lock(&reg, cx) && reg.session.read(cx).app_locked {
            return;
        }

        if key == "escape" {
            actions::media::stop_voice_playback(cx);
            let mut handled = false;

            if reg.settings.read(cx).ocr_overlay_open {
                actions::ocr::close_ocr_overlay(cx);
                cx.stop_propagation();
                return;
            }

            if super::rail_account_menu::close_account_menu(cx) {
                cx.stop_propagation();
                return;
            }

            let sticker_open = reg.picker.read(cx).sticker_open;
            let has_overlay = reg.overlay.read(cx).has_any_overlay();
            if sticker_open || has_overlay {
                if sticker_open {
                    reg.picker.update(cx, |p, cx| {
                        p.sticker_open = false;
                        cx.notify();
                    });
                }
                if has_overlay {
                    reg.overlay.update(cx, |o, cx| {
                        o.close_overlay_modals();
                        cx.notify();
                    });
                }
                handled = true;
            }

            if !handled {
                handled = reg.chat.update(cx, |c, cx| {
                    if c.select_mode {
                        c.select_mode = false;
                        c.selected_msgs.clear();
                        cx.notify();
                        return true;
                    }
                    if c.chat_search_open {
                        c.reset_chat_search();
                        cx.notify();
                        return true;
                    }
                    false
                });
            }

            if !handled {
                handled = reg.conversation.update(cx, |c, cx| {
                    if c.search_open {
                        c.search_open = false;
                        c.search.clear();
                        c.pin_check_query.clear();
                        c.pin_matched_tids.clear();
                        c.pin_check_gen = c.pin_check_gen.wrapping_add(1);
                        c.search_msg_filter = None;
                        c.global_msg_search_hits.clear();
                        cx.notify();
                        return true;
                    }
                    false
                });
            }

            if !handled {
                handled = reg.info.update(cx, |i, cx| {
                    if i.show_info {
                        i.show_info = false;
                        cx.notify();
                        return true;
                    }
                    false
                });
            }

            if !handled {
                handled = reg.overlay.update(cx, |o, cx| {
                    if o.compact_sidebar_open {
                        o.compact_sidebar_open = false;
                        cx.notify();
                        return true;
                    }
                    false
                });
            }

            if handled {
                cx.stop_propagation();
            }
            return;
        }

        // User-configured Screenshot & Hotkey Studio bindings take precedence when logged in.
        if reg.logged_in(cx) {
            let (hk_shot, hk_shot_hide, custom_hotkeys) = {
                let ss = &reg.settings.read(cx).shell_settings;
                (
                    ss.screenshot_hotkey.clone(),
                    ss.screenshot_hide_hotkey.clone(),
                    ss.custom_hotkeys.clone(),
                )
            };
            if matches_hotkey_combo(event, &hk_shot) {
                actions::screenshot::request_screenshot(CaptureMode::IncludeWindow, cx);
                cx.stop_propagation();
                return;
            }
            if matches_hotkey_combo(event, &hk_shot_hide) {
                actions::screenshot::request_screenshot(CaptureMode::HideWindow, cx);
                cx.stop_propagation();
                return;
            }
            for (action_id, combo) in &custom_hotkeys {
                if !matches_hotkey_combo(event, combo) {
                    continue;
                }
                match action_id.as_str() {
                    "search_global" | "quick_search" => {
                        open_quick_search(&reg, cx);
                        cx.stop_propagation();
                        return;
                    }
                    "search_chat" => {
                        let has_active = reg.conversation.read(cx).active.is_some();
                        if has_active {
                            reg.chat.update(cx, |c, cx| {
                                if c.chat_search_open {
                                    c.reset_chat_search();
                                } else {
                                    c.chat_search_open = true;
                                }
                                cx.notify();
                            });
                        } else {
                            open_quick_search(&reg, cx);
                        }
                        cx.stop_propagation();
                        return;
                    }
                    "toggle_sidebar" => {
                        let (is_compact, was_collapsed) = {
                            let o = reg.overlay.read(cx);
                            (o.compact_layout, o.sidebar_collapsed)
                        };
                        if is_compact {
                            reg.overlay.update(cx, |o, cx| {
                                o.compact_sidebar_open = !o.compact_sidebar_open;
                                if o.compact_sidebar_open {
                                    o.sidebar_drawer_gen = o.sidebar_drawer_gen.wrapping_add(1);
                                }
                                cx.notify();
                            });
                        } else {
                            actions::appearance::set_dock_collapsed(!was_collapsed, cx);
                        }
                        cx.stop_propagation();
                        return;
                    }
                    "lock_app" => {
                        actions::privacy::lock_app_now(cx);
                        cx.stop_propagation();
                        return;
                    }
                    "anti_peek" => {
                        actions::privacy::toggle_anti_peek_mode(cx);
                        cx.stop_propagation();
                        return;
                    }
                    "settings" => {
                        reg.overlay.update(cx, |o, cx| {
                            o.close_popovers();
                            cx.emit(AppEvent::OpenSettingsWindow(None));
                            cx.notify();
                        });
                        cx.stop_propagation();
                        return;
                    }
                    _ => {}
                }
            }
        }

        if ctrl_or_cmd && !shift && key.eq_ignore_ascii_case("q") {
            trigger_guarded_quit(&reg, cx);
            cx.stop_propagation();
            return;
        }

        if ctrl_or_cmd && !shift && key.eq_ignore_ascii_case("w") {
            if reg.logged_in(cx) {
                let wb = window.bounds();
                let vp = window.viewport_size();
                let scale = f64::from(window.scale_factor());
                reg.save_window_bounds(
                    f32::from(wb.origin.x) as f64,
                    f32::from(wb.origin.y) as f64,
                    f32::from(vp.width) as f64,
                    f32::from(vp.height) as f64,
                    scale,
                    window.is_maximized(),
                );
            }
            window.remove_window();
            cx.stop_propagation();
            return;
        }

        if ctrl_or_cmd && !shift && key.eq_ignore_ascii_case("m") {
            window.minimize_window();
            cx.stop_propagation();
            return;
        }

        if event.keystroke.modifiers.control
            && event.keystroke.modifiers.platform
            && key.eq_ignore_ascii_case("f")
        {
            window.toggle_fullscreen();
            cx.stop_propagation();
            return;
        }

        if ctrl_or_cmd && matches!(key, "=" | "+" | "-" | "0") {
            let cur = reg.settings.read(cx).shell_settings.ui_scale_pct;
            let next = step_ui_scale_preset(cur, key);
            if next != cur {
                let _ = reg.update_shell_settings(
                    &ShellSettingsPatch {
                        ui_scale_pct: Some(next),
                        ..Default::default()
                    },
                    cx,
                );
            }
            cx.stop_propagation();
            return;
        }

        if ctrl_or_cmd && !shift && key.eq_ignore_ascii_case("l") {
            if reg.logged_in(cx) {
                actions::privacy::lock_app_now(cx);
                cx.stop_propagation();
            }
            return;
        }

        if ctrl_or_cmd && !shift && key.eq_ignore_ascii_case("b") {
            if reg.logged_in(cx) {
                let (is_compact, was_collapsed) = {
                    let o = reg.overlay.read(cx);
                    (o.compact_layout, o.sidebar_collapsed)
                };
                if is_compact {
                    reg.overlay.update(cx, |o, cx| {
                        o.compact_sidebar_open = !o.compact_sidebar_open;
                        if o.compact_sidebar_open {
                            o.sidebar_drawer_gen = o.sidebar_drawer_gen.wrapping_add(1);
                        }
                        cx.notify();
                    });
                } else {
                    actions::appearance::set_dock_collapsed(!was_collapsed, cx);
                }
                cx.stop_propagation();
            }
            return;
        }

        if ctrl_or_cmd && shift && key.eq_ignore_ascii_case("f") {
            if reg.logged_in(cx) {
                open_quick_search(&reg, cx);
                cx.stop_propagation();
            }
            return;
        }

        if ctrl_or_cmd && !shift && key.eq_ignore_ascii_case("f") {
            let logged_in = reg.logged_in(cx);
            let has_active = reg.conversation.read(cx).active.is_some();
            let rail_tab = reg.overlay.read(cx).rail_tab;
            if logged_in {
                if has_active && rail_tab == MainTab::Messages {
                    reg.chat.update(cx, |c, cx| {
                        c.chat_search_open = !c.chat_search_open;
                        if !c.chat_search_open {
                            c.chat_search_q.clear();
                            c.chat_search_hits.clear();
                        }
                        cx.notify();
                    });
                } else {
                    open_quick_search(&reg, cx);
                }
                cx.stop_propagation();
            }
            return;
        }

        if ctrl_or_cmd && key.eq_ignore_ascii_case("k") {
            if reg.logged_in(cx) {
                open_quick_search(&reg, cx);
                cx.stop_propagation();
            }
            return;
        }

        if ctrl_or_cmd && shift && key.eq_ignore_ascii_case("h") {
            if reg.logged_in(cx) {
                actions::privacy::toggle_anti_peek_mode(cx);
                cx.stop_propagation();
            }
            return;
        }

        if (ctrl_or_cmd && key == ",") || (ctrl_or_cmd && shift && key.eq_ignore_ascii_case("p")) {
            if reg.logged_in(cx) {
                reg.overlay.update(cx, |o, cx| {
                    o.close_popovers();
                    cx.emit(zaly_state::AppEvent::OpenSettingsWindow(None));
                    cx.notify();
                });
                reg.picker.update(cx, |p, cx| {
                    if p.sticker_open {
                        p.sticker_open = false;
                        cx.notify();
                    }
                });
                cx.stop_propagation();
            }
            let _ = window;
        }
    }
}

pub(crate) fn open_quick_search(reg: &AppRegistry, cx: &mut gpui::App) {
    reg.conversation.update(cx, |c, cx| {
        c.search_open = true;
        cx.notify();
    });
    if reg.overlay.read(cx).sidebar_collapsed {
        actions::appearance::set_dock_collapsed(false, cx);
    }
    reg.overlay.update(cx, |o, cx| {
        o.rail_tab = MainTab::Messages;
        o.sidebar_collapsed = false;
        o.dock_peek_open = false;
        if o.compact_layout {
            o.compact_sidebar_open = true;
            o.sidebar_drawer_gen = o.sidebar_drawer_gen.wrapping_add(1);
        }
        cx.notify();
    });
    reg.info.update(cx, |i, cx| {
        if i.show_info {
            i.show_info = false;
            cx.notify();
        }
    });
}

#[cfg(test)]
mod tests {
    use gpui::{KeyDownEvent, Keystroke, Modifiers};

    use super::{format_hotkey_from_event, matches_hotkey_combo, step_ui_scale_preset};

    fn make_key_event(key: &str, mods: Modifiers) -> KeyDownEvent {
        KeyDownEvent {
            keystroke: Keystroke {
                modifiers: mods,
                key: key.to_string(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        }
    }

    #[test]
    fn matches_and_formats_hotkey_combos() {
        let ev = make_key_event(
            "s",
            Modifiers {
                control: true,
                alt: true,
                ..Default::default()
            },
        );
        assert!(matches_hotkey_combo(&ev, "Ctrl+Alt+S"));
        assert!(!matches_hotkey_combo(&ev, "Ctrl+Shift+S"));
        assert_eq!(format_hotkey_from_event(&ev).as_deref(), Some("Ctrl+Alt+S"));

        let esc = make_key_event("escape", Modifiers::default());
        assert!(format_hotkey_from_event(&esc).is_none());
    }

    #[test]
    fn zoom_step_down_from_manual_scale_below_90_steps_to_80_instead_of_jumping_up() {
        assert_eq!(step_ui_scale_preset(85, "-"), 80);
        assert_eq!(step_ui_scale_preset(80, "-"), 80);
        assert_eq!(step_ui_scale_preset(75, "-"), 80);
        assert_eq!(step_ui_scale_preset(90, "-"), 80);
        assert_eq!(step_ui_scale_preset(100, "-"), 90);
        assert_eq!(step_ui_scale_preset(125, "-"), 110);
        assert_eq!(step_ui_scale_preset(80, "+"), 90);
        assert_eq!(step_ui_scale_preset(100, "="), 110);
        assert_eq!(step_ui_scale_preset(200, "+"), 200);
        assert_eq!(step_ui_scale_preset(80, "0"), 100);
    }
}
