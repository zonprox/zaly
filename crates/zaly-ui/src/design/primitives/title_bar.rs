//! Unified cross-platform frameless window chrome and native backdrop material helpers.
//!
//! Synchronizes Apple macOS minimal chrome across all three operating systems:
//! - **macOS**: Native transparent titlebar with inset traffic lights (`NSVisualEffectView` vibrancy)
//! - **Windows 11/10**: Frameless integrated header with native `WindowControlArea` (`Min`, `Max`
//!   preserving Windows 11 Snap Layouts flyout, `Close` preserving minimize-to-tray) and `MicaAltBackdrop`
//! - **Linux**: Client-side decorations with native-feeling minimal window controls and Wayland blur

use gpui::Role;
#[cfg(not(target_os = "macos"))]
use gpui::WindowButton;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, MouseButton, SharedString, TitlebarOptions, Window,
    WindowBackgroundAppearance, WindowControlArea, WindowDecorations, div, point, px,
};
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
#[cfg(target_os = "linux")]
use zaly_state::AppRegistry;

use crate::design::icons::{IconKind, icon_inherited};
use crate::design::theme::Palette;
use crate::design::tokens::{Elevation, Layout, Radius, TypeScale};

/// Select the native window backdrop material matching the user's translucency preference and OS.
#[inline]
pub fn recommended_window_background(translucent: bool) -> WindowBackgroundAppearance {
    if !translucent {
        return WindowBackgroundAppearance::Opaque;
    }
    #[cfg(target_os = "macos")]
    {
        WindowBackgroundAppearance::Blurred
    }
    #[cfg(target_os = "windows")]
    {
        WindowBackgroundAppearance::MicaAltBackdrop
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        WindowBackgroundAppearance::Blurred
    }
}

/// Build frameless [`TitlebarOptions`] for unified Apple macOS / Windows / Linux window chrome.
pub fn unified_titlebar_options(title: SharedString) -> TitlebarOptions {
    TitlebarOptions {
        title: Some(title),
        appears_transparent: true,
        traffic_light_position: Some(point(
            px(Layout::MAC_TRAFFIC_LIGHT_X),
            px(Layout::MAC_TRAFFIC_LIGHT_Y),
        )),
    }
}

/// Select optimal [`WindowDecorations`] per OS (`Client` on Linux for clean CSD, `Server` on
/// macOS/Windows where `appears_transparent: true` hides the system titlebar while preserving
/// native rounded corners, drop shadows, traffic lights, and Windows Snap Layouts).
#[inline]
pub const fn unified_window_decorations() -> WindowDecorations {
    #[cfg(target_os = "linux")]
    {
        WindowDecorations::Client
    }
    #[cfg(not(target_os = "linux"))]
    {
        WindowDecorations::Server
    }
}

/// Which edge of the unified header bar to render OS window caption controls for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ControlSide {
    Left,
    Right,
}

/// Save main-window bounds `(x, y, width, height, scale, maximized)` (if logged in) and close cleanly on Linux CSD.
#[cfg(target_os = "linux")]
pub fn request_close_window(window: &mut Window, cx: &mut App) {
    if let Some(reg) = cx.try_global::<AppRegistry>().cloned()
        && reg.logged_in(cx)
    {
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
}

#[cfg(not(target_os = "macos"))]
fn render_caption_button(
    btn_kind: WindowButton,
    pal: Palette,
    is_max: bool,
    allow_maximize: bool,
) -> AnyElement {
    let fg = pal.muted;
    let hover_fg = pal.text;
    let hover_bg = pal.hover_subtle;
    let active_bg = pal.active_subtle;
    let close_hover = pal.window_close_hover();
    let close_active = pal.window_close_active();
    let white = pal.white();
    let is_windows = cfg!(target_os = "windows");
    let is_linux = cfg!(target_os = "linux");

    match btn_kind {
        WindowButton::Minimize => div()
            .id("zaly-win-min")
            .role(Role::Button)
            .aria_label("Minimize")
            .w(px(Layout::WIN_CAPTION_BTN_W))
            .h(px(Layout::WIN_CAPTION_BTN_H))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(Radius::SM))
            .text_color(fg)
            .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
            .active(move |s| s.bg(active_bg).text_color(hover_fg))
            .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
            .occlude()
            .when(is_windows, |d| {
                d.window_control_area(WindowControlArea::Min)
            })
            .when(is_linux, |d| {
                d.cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(|_, window, cx| {
                        cx.stop_propagation();
                        window.minimize_window();
                    })
            })
            .child(icon_inherited(IconKind::WinMinimize, 13.0))
            .into_any_element(),
        WindowButton::Maximize => {
            if !allow_maximize {
                return div().into_any_element();
            }
            let max_icon = if is_max {
                IconKind::WinRestore
            } else {
                IconKind::WinMaximize
            };
            div()
                .id("zaly-win-max")
                .role(Role::Button)
                .aria_label(if is_max { "Restore" } else { "Maximize" })
                .w(px(Layout::WIN_CAPTION_BTN_W))
                .h(px(Layout::WIN_CAPTION_BTN_H))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(Radius::SM))
                .text_color(fg)
                .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
                .active(move |s| s.bg(active_bg).text_color(hover_fg))
                .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
                .occlude()
                .when(is_windows, |d| {
                    d.window_control_area(WindowControlArea::Max)
                })
                .when(is_linux, |d| {
                    d.cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                        })
                        .on_click(|_, window, cx| {
                            cx.stop_propagation();
                            window.zoom_window();
                        })
                })
                .child(icon_inherited(max_icon, 13.0))
                .into_any_element()
        }
        WindowButton::Close => div()
            .id("zaly-win-close")
            .role(Role::Button)
            .aria_label("Close")
            .w(px(Layout::WIN_CAPTION_BTN_W))
            .h(px(Layout::WIN_CAPTION_BTN_H))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(Radius::SM))
            .text_color(fg)
            .hover(move |s| s.bg(close_hover).text_color(white))
            .active(move |s| s.bg(close_active).text_color(white))
            .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
            .occlude()
            .when(is_windows, |d| {
                d.window_control_area(WindowControlArea::Close)
            })
            .when(is_linux, |d| {
                d.cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, window, cx| {
                        window.prevent_default();
                        cx.stop_propagation();
                    })
                    .on_click(|_, window, cx| {
                        cx.stop_propagation();
                        #[cfg(target_os = "linux")]
                        request_close_window(window, cx);
                        #[cfg(not(target_os = "linux"))]
                        let _ = window;
                    })
            })
            .child(icon_inherited(IconKind::WinClose, 13.0))
            .into_any_element(),
    }
}

/// Render minimal integrated Windows / Linux window control buttons for a specific side (`Left` or
/// `Right`). On Linux, honors the desktop environment's `cx.button_layout()` (GNOME/KDE/elementaryOS);
/// on Windows, places Min/Max/Close on the right with native `WindowControlArea` Snap Layouts;
/// on macOS, returns empty because AppKit draws native Traffic Lights.
pub fn render_window_controls_side(
    pal: Palette,
    window: &Window,
    cx: &App,
    side: ControlSide,
    allow_maximize: bool,
) -> Option<AnyElement> {
    #[cfg(target_os = "macos")]
    {
        let _ = (pal, window, cx, side, allow_maximize);
        None
    }

    #[cfg(target_os = "windows")]
    {
        let _ = cx;
        if side != ControlSide::Right {
            return None;
        }
        let is_max = window.is_maximized();
        let mut row = div().flex().items_center().gap(px(2.0)).flex_shrink_0();
        for kind in [
            WindowButton::Minimize,
            WindowButton::Maximize,
            WindowButton::Close,
        ] {
            row = row.child(render_caption_button(kind, pal, is_max, allow_maximize));
        }
        Some(row.into_any_element())
    }

    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        let layout = cx
            .button_layout()
            .unwrap_or_else(gpui::WindowButtonLayout::linux_default);
        let slots = match side {
            ControlSide::Left => layout.left,
            ControlSide::Right => layout.right,
        };
        let buttons: Vec<WindowButton> = slots
            .into_iter()
            .flatten()
            .filter(|b| allow_maximize || *b != WindowButton::Maximize)
            .collect();
        if buttons.is_empty() {
            return None;
        }
        let is_max = window.is_maximized();
        let mut row = div().flex().items_center().gap(px(2.0)).flex_shrink_0();
        for kind in buttons {
            row = row.child(render_caption_button(kind, pal, is_max, allow_maximize));
        }
        Some(row.into_any_element())
    }
}

/// Authentic macOS-style Sidebar Collapse toggle button (`Cmd+B` / `Ctrl+B`).
pub fn render_sidebar_toggle_btn(
    collapsed: bool,
    pal: Palette,
    lang: Lang,
    on_toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let tip = if cfg!(target_os = "macos") {
        if collapsed {
            t(lang, "Hiện thanh bên (⌘B)", "Show Sidebar (⌘B)")
        } else {
            t(lang, "Ẩn thanh bên (⌘B)", "Hide Sidebar (⌘B)")
        }
    } else if collapsed {
        t(lang, "Hiện thanh bên (Ctrl+B)", "Show Sidebar (Ctrl+B)")
    } else {
        t(lang, "Ẩn thanh bên (Ctrl+B)", "Hide Sidebar (Ctrl+B)")
    };
    let fg = if collapsed { pal.accent_fg } else { pal.muted };
    let bg = if collapsed {
        pal.accent_soft
    } else {
        gpui::transparent_black()
    };

    div()
        .id("zaly-sidebar-toggle")
        .role(Role::Button)
        .aria_label(tip)
        .aria_expanded(!collapsed)
        .aria_keyshortcuts(if cfg!(target_os = "macos") {
            "Meta+B"
        } else {
            "Control+B"
        })
        .size(px(28.0))
        .rounded(px(Radius::SM))
        .bg(bg)
        .text_color(fg)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(move |s| {
            s.bg(if collapsed {
                pal.accent_hover()
            } else {
                pal.hover_subtle
            })
        })
        .active(move |s| s.bg(pal.active_subtle))
        .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
        .tooltip(move |w, cx| Tooltip::new(tip).build(w, cx))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_toggle(window, cx);
        })
        .child(icon_inherited(IconKind::SidebarLeft, 16.0))
        .into_any_element()
}

/// Window-scoped click callback used by unified chrome actions.
pub type ChromeAction = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// Configuration for [`render_window_chrome_bar`].
pub struct WindowChromeBarProps {
    pub id: SharedString,
    pub title: SharedString,
    pub show_sidebar_toggle: bool,
    pub sidebar_collapsed: bool,
    pub window_active: bool,
    pub allow_maximize: bool,
    pub pal: Palette,
    pub lang: Lang,
    pub on_toggle_sidebar: Option<ChromeAction>,
}

/// Full-width frameless window chrome strip (`38px`) used on standalone views (Login, Lock Screen,
/// auxiliary Settings window, locked Active Call). Honors macOS Traffic Light safe area and Linux
/// `cx.button_layout()` left/right button placement.
pub fn render_window_chrome_bar(
    props: WindowChromeBarProps,
    window: &Window,
    cx: &App,
) -> AnyElement {
    let WindowChromeBarProps {
        id,
        title,
        show_sidebar_toggle,
        sidebar_collapsed,
        window_active,
        allow_maximize,
        pal,
        lang,
        on_toggle_sidebar,
    } = props;
    let is_macos = cfg!(target_os = "macos");
    let left_controls =
        render_window_controls_side(pal, window, cx, ControlSide::Left, allow_maximize);
    let right_controls =
        render_window_controls_side(pal, window, cx, ControlSide::Right, allow_maximize);
    let left_pad = if is_macos && !window.is_fullscreen() {
        Layout::MAC_TRAFFIC_LIGHT_SAFE_W
    } else if left_controls.is_some() {
        4.0
    } else {
        12.0
    };
    let title_color = if window_active { pal.muted } else { pal.faint };
    let bar_id = id;

    let mut left = div()
        .flex()
        .items_center()
        .gap(px(8.0))
        .pl(px(left_pad))
        .flex_shrink_0();

    if let Some(lc) = left_controls {
        left = left.child(lc);
    }

    if show_sidebar_toggle && let Some(toggle_cb) = on_toggle_sidebar {
        left = left.child(render_sidebar_toggle_btn(
            sidebar_collapsed,
            pal,
            lang,
            toggle_cb,
        ));
    }

    let has_title = !title.is_empty();
    let drag_region = attach_header_drag_with_maximize(
        div()
            .id(SharedString::from(format!("{bar_id}-drag")))
            .flex_1()
            .h_full()
            .min_w(px(24.0)),
        allow_maximize,
    );

    let mut bar = div()
        .id(bar_id.clone())
        .relative()
        .w_full()
        .h(px(38.0))
        .flex()
        .items_center()
        .justify_between()
        .pr(px(if right_controls.is_some() { 4.0 } else { 12.0 }))
        .flex_shrink_0()
        .child(left)
        .child(drag_region)
        .when_some(right_controls, |d, rc| d.child(rc));

    if has_title {
        let centered_title = attach_header_drag_with_maximize(
            div()
                .id(SharedString::from(format!("{bar_id}-center-title")))
                .absolute()
                .top_0()
                .bottom_0()
                .left(px(144.0))
                .right(px(144.0))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .text_size(pal.fs(TypeScale::CALLOUT))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(title_color)
                        .truncate()
                        .child(title),
                ),
            allow_maximize,
        );
        bar = bar.child(centered_title);
    }

    bar.into_any_element()
}

/// Attach native window-drag (`WindowControlArea::Drag`, double-click zoom, macOS move) to a
/// dedicated non-interactive drag container.
///
/// IMPORTANT: Never attach this to a parent container that wraps [`WindowControlArea::Min`],
/// [`WindowControlArea::Max`], [`WindowControlArea::Close`], or clickable header controls.
/// GPUI inserts a parent's window-control hitbox before its children and scans
/// `window_control_hitboxes` front-to-back, so a parent `Drag` area shadows child caption buttons
/// on Windows (`HTCAPTION` instead of `HTMINBUTTON` / `HTMAXBUTTON` / `HTCLOSE`).
pub fn attach_header_drag_with_maximize(
    el: gpui::Stateful<gpui::Div>,
    allow_maximize: bool,
) -> gpui::Stateful<gpui::Div> {
    el.window_control_area(WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, move |ev, window, cx| {
            if ev.click_count == 2 {
                if cfg!(target_os = "macos") && allow_maximize {
                    cx.stop_propagation();
                    window.titlebar_double_click();
                } else if cfg!(target_os = "linux") && allow_maximize {
                    cx.stop_propagation();
                    window.zoom_window();
                } else if cfg!(target_os = "windows") && !allow_maximize {
                    // On Windows, let double-clicks on `HTCAPTION` fall through to `DefWindowProcW`
                    // to toggle maximize/restore natively when allowed, and swallow them otherwise.
                    cx.stop_propagation();
                }
            } else if cfg!(target_os = "macos") {
                window.start_window_move();
            }
        })
}

/// Attach native window-drag (`WindowControlArea::Drag`, double-click zoom, macOS move) to a
/// dedicated non-interactive drag region inside a `48px` pane header.
pub fn attach_header_drag(el: gpui::Stateful<gpui::Div>) -> gpui::Stateful<gpui::Div> {
    attach_header_drag_with_maximize(el, true)
}
