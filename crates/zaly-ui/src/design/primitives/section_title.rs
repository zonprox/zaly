//! Unified Apple macOS section title primitive.

use gpui::prelude::*;
use gpui::{AnyElement, FontWeight, SharedString, div, px};

use crate::design::theme::Palette;
use crate::design::tokens::TypeScale;

/// Subtle semibold section title shared across sidebar, settings, and info panels.
pub fn section_title(label: impl Into<SharedString>, pal: Palette) -> AnyElement {
    div()
        .px(px(4.0))
        .text_size(pal.fs(TypeScale::CAPTION))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(pal.muted)
        .child(label.into())
        .into_any_element()
}
