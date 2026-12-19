//! Unified Apple macOS pill toggle switch primitives.

use std::rc::Rc;

use accesskit::{Role, Toggled};
use gpui::prelude::*;
use gpui::{
    AnyElement, App, BoxShadow, ElementId, KeyDownEvent, MouseButton, Window, div, point, px,
};

use crate::design::theme::{Palette, hex};
use crate::design::tokens::Elevation;

fn thumb_shadow(pal: Palette) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: pal.black_alpha(0.24),
        offset: point(px(0.0), px(1.0)),
        blur_radius: px(2.5),
        spread_radius: px(0.0),
        inset: false,
    }]
}

fn off_track_inset(pal: Palette) -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: pal.black_alpha(if pal.is_dark { 0.26 } else { 0.08 }),
        offset: point(px(0.0), px(1.0)),
        blur_radius: px(2.0),
        spread_radius: px(0.0),
        inset: true,
    }]
}

/// Non-interactive Apple macOS pill toggle switch visual (used inside larger clickable rows).
pub fn render_toggle_switch(on: bool, enabled: bool, pal: Palette) -> AnyElement {
    let track_bg = if on {
        pal.accent
    } else if pal.is_dark {
        pal.white_alpha(0.16)
    } else {
        pal.black_alpha(0.14)
    };
    let mut track = div()
        .w(px(36.0))
        .h(px(20.0))
        .p(px(2.0))
        .rounded_full()
        .bg(track_bg)
        .when(pal.high_contrast, |el| {
            el.border_1().border_color(pal.border_strong)
        })
        .flex()
        .items_center()
        .when(on, |el| el.justify_end())
        .when(!on, |el| el.justify_start())
        .opacity(if enabled { 1.0 } else { 0.42 })
        .flex_shrink_0();
    if !on {
        track = track.shadow(off_track_inset(pal));
    }
    let bright_accent_on = on && pal.accent_ink == hex(0x111113);
    track
        .child(
            div()
                .size(px(16.0))
                .rounded_full()
                .bg(pal.white())
                .when(bright_accent_on, |el| {
                    el.border_1().border_color(pal.black_alpha(0.24))
                })
                .shadow(thumb_shadow(pal)),
        )
        .into_any_element()
}

/// Interactive Apple macOS pill toggle switch with AccessKit `Switch` role, focus ring, and click toggle.
pub fn studio_switch(
    id: impl Into<ElementId>,
    checked: bool,
    disabled: bool,
    pal: Palette,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let track_bg = if checked {
        pal.accent
    } else if pal.is_dark {
        pal.white_alpha(0.16)
    } else {
        pal.black_alpha(0.14)
    };
    let hover_bg = if checked {
        pal.accent2
    } else if pal.is_dark {
        pal.white_alpha(0.22)
    } else {
        pal.black_alpha(0.19)
    };

    let bright_accent_on = checked && pal.accent_ink == hex(0x111113);
    let mut track = div()
        .id(id)
        .role(Role::Switch)
        .aria_toggled(if checked {
            Toggled::True
        } else {
            Toggled::False
        })
        .w(px(38.0))
        .h(px(22.0))
        .p(px(2.0))
        .rounded_full()
        .bg(track_bg)
        .when(pal.high_contrast, |el| {
            el.border_1().border_color(pal.border_strong)
        })
        .flex()
        .items_center()
        .flex_shrink_0()
        .when(checked, |d| d.justify_end())
        .when(!checked, |d| d.justify_start())
        .when(disabled, |d| d.opacity(0.42))
        .child(
            div()
                .size(px(18.0))
                .rounded_full()
                .bg(pal.white())
                .when(bright_accent_on, |el| {
                    el.border_1().border_color(pal.black_alpha(0.24))
                })
                .shadow(thumb_shadow(pal)),
        );

    if !checked {
        track = track.shadow(off_track_inset(pal));
    }

    if !disabled {
        let on_toggle = Rc::new(on_toggle);
        let on_key_cb = Rc::clone(&on_toggle);
        track = track
            .focusable()
            .tab_stop(true)
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .active(move |s| s.opacity(0.86))
            .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
            .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                let k = ev.keystroke.key.as_str();
                if (k == "enter" || k == "space")
                    && !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.platform
                    && !ev.keystroke.modifiers.alt
                {
                    cx.stop_propagation();
                    on_key_cb(!checked, window, cx);
                }
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                on_toggle(!checked, window, cx);
            });
    }

    track.into_any_element()
}
