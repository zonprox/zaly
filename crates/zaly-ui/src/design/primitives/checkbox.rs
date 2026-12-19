//! Unified Apple macOS checkbox and radio indicator primitives.

use gpui::prelude::*;
use gpui::{AnyElement, div, px};

use crate::design::icons::{IconKind, icon};
use crate::design::theme::Palette;
use crate::design::tokens::{Elevation, Radius};

/// Rounded square checkbox indicator (`18×18px`, concentric `6px` radius).
pub fn render_checkbox(checked: bool, enabled: bool, pal: Palette) -> AnyElement {
    let mut el = div()
        .size(px(18.0))
        .rounded(px(Radius::MENU_ITEM))
        .bg(if checked { pal.accent } else { pal.surface2 })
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
        .opacity(if enabled { 1.0 } else { 0.45 })
        .when(checked, |el| {
            el.child(icon(IconKind::Check, 12.0, pal.accent_ink))
        });
    if checked {
        el = el.shadow(Elevation::control(pal.is_dark));
    }
    el.into_any_element()
}

/// Circular radio button indicator, or delegates to [`render_checkbox`] when `multi == true`.
pub fn render_radio_box(checked: bool, multi: bool, pal: Palette) -> AnyElement {
    if multi {
        return render_checkbox(checked, true, pal);
    }
    let mut el = div()
        .size(px(18.0))
        .rounded_full()
        .bg(if checked { pal.accent } else { pal.surface2 })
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
            el.child(div().size(px(7.0)).rounded_full().bg(pal.accent_ink))
        });
    if checked {
        el = el.shadow(Elevation::control(pal.is_dark));
    }
    el.into_any_element()
}
