//! Standalone auxiliary Settings window (`SettingsWindowView`) per Apple HIG (`settings.md`):
//! independent non-modal window with dimmed maximize, dynamic title per active pane,
//! and persisted last-viewed tab across sessions.

use gpui::prelude::*;
use gpui::{
    App, AsyncApp, Context, Entity, FocusHandle, Focusable, FontFallbacks, Global, KeyDownEvent,
    Render, SharedString, Subscription, Window, WindowBounds, WindowHandle, WindowKind,
    WindowOptions, div, px, size,
};
use gpui_component::Root;
use zalo_domain::i18n::Lang;
use zaly_state::{AppRegistry, SettingsTab, actions};

use crate::design::primitives::title_bar::{
    WindowChromeBarProps, recommended_window_background, render_window_chrome_bar,
    unified_titlebar_options, unified_window_decorations,
};
use crate::design::theme::palette_from_app;

use super::modal::{SettingsModalView, tab_label};

#[derive(Default)]
struct SettingsWindowSlot {
    handle: Option<WindowHandle<Root>>,
    opening: bool,
    pending_tab: Option<SettingsTab>,
}

impl Global for SettingsWindowSlot {}

impl SettingsWindowSlot {
    fn ensure_mut(cx: &mut App) -> &mut Self {
        if cx.try_global::<Self>().is_none() {
            cx.set_global(Self::default());
        }
        cx.global_mut::<Self>()
    }
}

/// Return `true` when the independent Settings auxiliary window is currently open.
pub fn is_settings_window_open(cx: &App) -> bool {
    cx.try_global::<SettingsWindowSlot>()
        .is_some_and(|s| s.handle.is_some())
}

/// Reset and close the Settings window state on logout or session teardown.
pub fn reset_settings_window_global(cx: &mut App) {
    close_settings_window(cx);
    if cx.try_global::<SettingsWindowSlot>().is_some() {
        *cx.global_mut::<SettingsWindowSlot>() = SettingsWindowSlot::default();
    }
}

/// Close the standalone Settings window if open and stop any active sound preview.
pub fn close_settings_window(cx: &mut App) {
    let taken = if cx.try_global::<SettingsWindowSlot>().is_some() {
        let slot = cx.global_mut::<SettingsWindowSlot>();
        slot.opening = false;
        slot.pending_tab = None;
        slot.handle.take()
    } else {
        None
    };
    actions::media::stop_sound_preview(cx);
    actions::call_devices::stop_all_device_tests(cx);
    if let Some(wh) = taken {
        let _ = wh.update(cx, |_, window, _| window.remove_window());
    }
    if let Some(reg) = AppRegistry::try_get(cx).cloned() {
        reg.overlay.update(cx, |_, cx| cx.notify());
    }
}

fn format_window_title(tab: SettingsTab, lang: Lang) -> String {
    tab_label(tab, lang).to_string()
}

/// Open the standalone Settings window (restoring the last-viewed tab when `target_tab` is `None`),
/// or focus it and switch tabs if it is already open.
pub fn open_or_focus_settings_window(target_tab: Option<SettingsTab>, cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    {
        let s = reg.session.read(cx);
        if !s.logged_in || s.app_locked {
            return;
        }
    }

    let existing = cx.try_global::<SettingsWindowSlot>().and_then(|s| s.handle);
    if let Some(wh) = existing {
        let ok = wh.update(cx, |root, window, cx| {
            if let Some(tab) = target_tab
                && let Ok(view) = root.view().clone().downcast::<SettingsWindowView>()
            {
                view.update(cx, |v, cx| v.set_tab(tab, window, cx));
            }
            window.activate_window();
        });
        if ok.is_ok() {
            cx.activate(true);
            return;
        }
        let slot = SettingsWindowSlot::ensure_mut(cx);
        slot.handle = None;
    }

    {
        let slot = SettingsWindowSlot::ensure_mut(cx);
        if slot.opening {
            if target_tab.is_some() {
                slot.pending_tab = target_tab;
            }
            return;
        }
        slot.opening = true;
        slot.pending_tab = target_tab;
    }

    let (lang, initial_tab, translucent) = {
        let s = reg.settings.read(cx);
        let cfg = &s.shell_settings;
        let tab = target_tab.unwrap_or_else(|| SettingsTab::from_key(&cfg.last_settings_tab));
        let is_oled = cfg.theme.eq_ignore_ascii_case("oled");
        (
            s.lang(),
            tab,
            cfg.window_translucency && !cfg.high_contrast && !is_oled,
        )
    };
    let title = format_window_title(initial_tab, lang);
    let bounds = WindowBounds::centered(None, size(px(960.0), px(700.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(bounds),
        titlebar: Some(unified_titlebar_options(SharedString::from(title))),
        focus: true,
        show: true,
        kind: WindowKind::Normal,
        is_movable: true,
        is_resizable: true,
        is_minimizable: !cfg!(target_os = "macos"),
        app_owns_titlebar_drag: true,
        window_min_size: Some(size(px(760.0), px(540.0))),
        window_background: recommended_window_background(translucent),
        window_decorations: Some(unified_window_decorations()),
        app_id: Some("zaly-settings".to_string()),
        ..Default::default()
    };

    let open_task = cx.open_window(options, move |window, cx| {
        window.on_window_should_close(cx, move |_window, cx| {
            if cx.try_global::<SettingsWindowSlot>().is_some() {
                let slot = cx.global_mut::<SettingsWindowSlot>();
                slot.handle = None;
                slot.opening = false;
                slot.pending_tab = None;
            }
            actions::media::stop_sound_preview(cx);
            actions::call_devices::stop_all_device_tests(cx);
            if let Some(reg) = AppRegistry::try_get(cx).cloned() {
                reg.overlay.update(cx, |_, cx| cx.notify());
            }
            true
        });

        let view = cx.new(|cx| SettingsWindowView::new(initial_tab, window, cx));
        cx.new(|cx| Root::new(view, window, cx))
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = open_task.await;
        cx.update(|cx| {
            let pending = {
                let slot = SettingsWindowSlot::ensure_mut(cx);
                slot.opening = false;
                slot.pending_tab.take()
            };
            let Ok(wh) = res else {
                return;
            };
            let suppressed = AppRegistry::try_get(cx).is_none_or(|reg| {
                let s = reg.session.read(cx);
                !s.logged_in || s.app_locked
            });
            if suppressed {
                let _ = wh.update(cx, |_, window, _| window.remove_window());
                return;
            }
            let prev = {
                let slot = SettingsWindowSlot::ensure_mut(cx);
                slot.handle.replace(wh)
            };
            if let Some(old_wh) = prev {
                let _ = old_wh.update(cx, |_, window, _| window.remove_window());
            }
            if let Some(tab) = pending {
                let _ = wh.update(cx, |root, window, cx| {
                    if let Ok(view) = root.view().clone().downcast::<SettingsWindowView>() {
                        view.update(cx, |v, cx| v.set_tab(tab, window, cx));
                    }
                });
            }
            if let Some(reg) = AppRegistry::try_get(cx).cloned() {
                reg.overlay.update(cx, |_, cx| cx.notify());
            }
        });
    })
    .detach();
}

/// Root view inside the independent Settings auxiliary window.
pub struct SettingsWindowView {
    focus_handle: FocusHandle,
    modal: Entity<SettingsModalView>,
    last_title: String,
    last_translucent: bool,
    last_high_contrast: bool,
    last_oled: bool,
    _subs: Vec<Subscription>,
}

impl SettingsWindowView {
    pub fn new(initial_tab: SettingsTab, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let focus_handle = cx.focus_handle();
        let modal = cx.new(|cx| SettingsModalView::new_standalone(initial_tab, window, cx));
        let (lang, translucent, high_contrast, is_oled) = {
            let s = reg.settings.read(cx);
            (
                s.lang(),
                s.shell_settings.window_translucency,
                s.shell_settings.high_contrast,
                s.shell_settings.theme.eq_ignore_ascii_case("oled"),
            )
        };
        let last_title = format_window_title(initial_tab, lang);
        let subs = vec![
            cx.observe(&modal, |_, _, cx| cx.notify()),
            cx.observe(&reg.settings, |_, _, cx| cx.notify()),
            cx.observe(&reg.session, |_, sess, cx| {
                let s = sess.read(cx);
                if !s.logged_in || s.app_locked {
                    close_settings_window(cx);
                }
            }),
        ];
        Self {
            focus_handle,
            modal,
            last_title,
            last_translucent: translucent,
            last_high_contrast: high_contrast,
            last_oled: is_oled,
            _subs: subs,
        }
    }

    pub fn set_tab(&mut self, tab: SettingsTab, window: &mut Window, cx: &mut Context<Self>) {
        self.modal.update(cx, |m, cx| m.set_tab(tab, window, cx));
        cx.notify();
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .modal
            .update(cx, |m, cx| m.handle_hotkey_record(ev, cx))
        {
            cx.stop_propagation();
            return;
        }
        let ks = &ev.keystroke;
        let ctrl_or_cmd = if cfg!(target_os = "macos") {
            ks.modifiers.platform
        } else {
            ks.modifiers.control
        };
        if ks.key == "escape" {
            if self
                .modal
                .update(cx, |m, cx| m.dismiss_changelog_if_open(cx))
            {
                cx.stop_propagation();
                return;
            }
            cx.stop_propagation();
            window.remove_window();
            return;
        }
        if ctrl_or_cmd && ks.key.eq_ignore_ascii_case("w") {
            cx.stop_propagation();
            window.remove_window();
        }
    }
}

impl Focusable for SettingsWindowView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsWindowView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::get(cx);
        let (lang, translucent, high_contrast, is_oled) = {
            let s = reg.settings.read(cx);
            (
                s.lang(),
                s.shell_settings.window_translucency,
                s.shell_settings.high_contrast,
                s.shell_settings.theme.eq_ignore_ascii_case("oled"),
            )
        };
        if translucent != self.last_translucent
            || high_contrast != self.last_high_contrast
            || is_oled != self.last_oled
        {
            self.last_translucent = translucent;
            self.last_high_contrast = high_contrast;
            self.last_oled = is_oled;
            window.set_background_appearance(recommended_window_background(
                translucent && !high_contrast && !is_oled,
            ));
        }

        let active_tab = self.modal.read(cx).current_tab();
        let dyn_title = format_window_title(active_tab, lang);
        if dyn_title != self.last_title {
            self.last_title = dyn_title.clone();
            window.set_window_title(&dyn_title);
        }

        let pal = palette_from_app(cx);
        let win_active = window.is_window_active();
        let chrome_bar = render_window_chrome_bar(
            WindowChromeBarProps {
                id: "zaly-settings-chrome".into(),
                title: SharedString::from(dyn_title),
                show_sidebar_toggle: false,
                sidebar_collapsed: false,
                window_active: win_active,
                allow_maximize: false,
                pal,
                lang,
                on_toggle_sidebar: None,
            },
            window,
            cx,
        );

        let emoji_fallbacks = FontFallbacks::from_fonts(vec![
            "Zalo Emoji".into(),
            "Segoe UI Emoji".into(),
            "Twemoji".into(),
            "Twitter Color Emoji".into(),
            "Apple Color Emoji".into(),
            "Noto Emoji".into(),
        ]);
        let mut root = div()
            .id("zaly-settings-window")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::on_key_down))
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(if win_active { pal.bg } else { pal.bg_solid })
            .text_color(pal.text)
            .child(chrome_bar)
            .child(
                div()
                    .flex_1()
                    .min_h(px(0.0))
                    .w_full()
                    .overflow_hidden()
                    .child(self.modal.clone()),
            );
        root.text_style().font_fallbacks = Some(emoji_fallbacks);

        #[cfg(target_os = "linux")]
        {
            gpui_component::window_border()
                .child(root)
                .into_any_element()
        }
        #[cfg(not(target_os = "linux"))]
        {
            root.into_any_element()
        }
    }
}
