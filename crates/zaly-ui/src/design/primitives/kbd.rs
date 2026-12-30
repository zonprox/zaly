//! OS-aware keyboard shortcut keycap badge (`⌘` on macOS, `Ctrl` on Windows/Linux).

use gpui::prelude::*;
use gpui::{AnyElement, FontWeight, SharedString, div, px};

use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

/// Format a primary modifier shortcut for the active operating system (`⌘K` vs `Ctrl+K`).
pub fn format_primary_shortcut(key: &str) -> SharedString {
    if cfg!(target_os = "macos") {
        SharedString::from(format!("⌘{key}"))
    } else {
        SharedString::from(format!("Ctrl+{key}"))
    }
}

/// Render a crisp minimal keyboard shortcut hint chip (e.g., `⌘K` / `Ctrl+K`).
pub fn kbd_chip(key: &str, pal: Palette) -> AnyElement {
    let label = format_primary_shortcut(key);
    div()
        .h(px(19.0))
        .px(px(6.0))
        .rounded(px(Radius::MENU_ITEM))
        .bg(pal.hover_subtle)
        .border_1()
        .border_color(pal.line_soft)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .text_size(pal.fs(TypeScale::MICRO))
        .font_weight(FontWeight::MEDIUM)
        .text_color(pal.muted)
        .child(label)
        .into_any_element()
}
