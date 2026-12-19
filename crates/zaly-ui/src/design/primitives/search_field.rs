//! Apple macOS capsule search field chrome and trigger button primitive.

use accesskit::Role;
use gpui::prelude::*;
use gpui::{AnyElement, App, ElementId, MouseButton, SharedString, Window, div, px};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::kbd::kbd_chip;
use crate::design::theme::Palette;
use crate::design::tokens::{Elevation, TypeScale};

/// Render a recessed Apple macOS capsule search trigger button (used in sidebar & workspace headers)
/// with leading magnifying glass, muted placeholder, AccessKit `SearchBox` role, and shortcut hint.
pub fn search_trigger_pill(
    id: impl Into<ElementId>,
    placeholder: impl Into<SharedString>,
    shortcut_key: Option<&'static str>,
    pal: Palette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let placeholder_str: SharedString = placeholder.into();
    let bg = if pal.is_dark {
        pal.white_alpha(0.06)
    } else {
        pal.black_alpha(0.05)
    };
    let hover_bg = if pal.is_dark {
        pal.white_alpha(0.09)
    } else {
        pal.black_alpha(0.08)
    };

    let mut pill = div()
        .id(id)
        .role(Role::Search)
        .aria_label(placeholder_str.clone())
        .when_some(shortcut_key, |el, k| el.aria_keyshortcuts(k))
        .flex_1()
        .min_w_0()
        .h(px(32.0))
        .px(px(10.0))
        .rounded_full()
        .bg(bg)
        .border_1()
        .border_color(pal.line_soft)
        .flex()
        .items_center()
        .gap(px(7.0))
        .cursor_text()
        .hover(move |s| s.bg(hover_bg))
        .active(move |s| s.bg(pal.active_subtle))
        .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
        .child(icon(IconKind::Search, 14.0, pal.muted))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(pal.fs(TypeScale::CALLOUT))
                .text_color(pal.muted)
                .truncate()
                .child(placeholder_str),
        );

    if let Some(key) = shortcut_key {
        pill = pill.child(kbd_chip(key, pal));
    }

    pill.into_any_element()
}
