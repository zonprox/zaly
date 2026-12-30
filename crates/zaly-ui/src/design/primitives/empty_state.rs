//! Empty state and centered notice primitives.

use gpui::prelude::*;
use gpui::{AnyElement, FontWeight, SharedString, div, px};

use crate::design::icons::{IconKind, icon};
use crate::design::theme::Palette;
use crate::design::tokens::TypeScale;

/// Centered subtle status/empty label.
pub fn centered_note(label: impl Into<SharedString>, pal: Palette) -> AnyElement {
    div()
        .w_full()
        .px(px(16.0))
        .py(px(28.0))
        .text_size(pal.fs(TypeScale::CALLOUT))
        .text_color(pal.muted)
        .text_center()
        .child(label.into())
        .into_any_element()
}

/// Centered icon + title + subtitle empty state block.
pub fn render_icon_empty_state(
    kind: IconKind,
    title: impl Into<SharedString>,
    sub: impl Into<SharedString>,
    pal: Palette,
) -> AnyElement {
    render_icon_empty_state_with_cta(kind, title, sub, None, pal)
}

/// Centered icon + title + subtitle empty state block with an optional primary CTA action.
pub fn render_icon_empty_state_with_cta(
    kind: IconKind,
    title: impl Into<SharedString>,
    sub: impl Into<SharedString>,
    cta: Option<AnyElement>,
    pal: Palette,
) -> AnyElement {
    let mut wrap = div()
        .w_full()
        .px(px(24.0))
        .py(px(44.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.0))
        .child(
            div()
                .size(px(48.0))
                .rounded_full()
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.line_soft)
                .flex()
                .items_center()
                .justify_center()
                .child(icon(kind, 22.0, pal.muted)),
        )
        .child(
            div()
                .text_size(pal.fs(TypeScale::HEADLINE))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.text)
                .text_center()
                .child(title.into()),
        )
        .child(
            div()
                .text_size(pal.fs(TypeScale::CALLOUT))
                .text_color(pal.muted)
                .text_center()
                .child(sub.into()),
        );
    if let Some(action) = cta {
        wrap = wrap.child(div().pt(px(6.0)).child(action));
    }
    wrap.into_any_element()
}
