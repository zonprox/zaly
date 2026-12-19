//! Apple macOS System Settings / Inspector inset grouped section primitives.

use gpui::prelude::*;
use gpui::{AnyElement, FontWeight, SharedString, div, px};

use crate::design::icons::{IconKind, icon};
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

/// Render an Apple System Settings inset grouped card with optional header title,
/// optional footer note, and automatic `1px` inset hairline dividers between rows.
pub fn inset_grouped_section(
    title: Option<SharedString>,
    footer: Option<SharedString>,
    rows: Vec<AnyElement>,
    pal: Palette,
) -> AnyElement {
    let mut wrap = div().w_full().flex().flex_col().gap(px(6.0));

    if let Some(t) = title {
        wrap = wrap.child(
            div()
                .px(px(12.0))
                .text_size(pal.fs(TypeScale::CAPTION))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.muted)
                .child(t),
        );
    }

    let card_bg = if pal.is_dark {
        pal.surface
    } else {
        pal.white()
    };
    let mut card = div()
        .w_full()
        .rounded(px(Radius::LG))
        .bg(card_bg)
        .border_1()
        .border_color(pal.border)
        .overflow_hidden()
        .flex()
        .flex_col();

    let count = rows.len();
    for (idx, row) in rows.into_iter().enumerate() {
        card = card.child(row);
        if idx + 1 < count {
            card = card.child(
                div()
                    .w_full()
                    .pl(px(16.0))
                    .child(div().h(px(1.0)).bg(pal.line_soft)),
            );
        }
    }

    wrap = wrap.child(card);

    if let Some(f) = footer {
        wrap = wrap.child(
            div()
                .px(px(12.0))
                .text_size(pal.fs(TypeScale::CAPTION))
                .text_color(pal.faint)
                .child(f),
        );
    }

    wrap.into_any_element()
}

/// Standard row inside [`inset_grouped_section`] with optional leading icon, title, subtitle,
/// and right-aligned control slot (switch, value, chevron, or button).
pub fn grouped_row(
    leading: Option<(IconKind, gpui::Hsla)>,
    title: impl Into<SharedString>,
    subtitle: Option<SharedString>,
    trailing: AnyElement,
    pal: Palette,
) -> AnyElement {
    let mut left = div().flex_1().min_w_0().flex().items_center().gap(px(10.0));

    if let Some((ico, color)) = leading {
        left = left.child(
            div()
                .size(px(28.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface2)
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(icon(ico, 15.0, color)),
        );
    }

    let mut text_col = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .text_size(pal.fs(TypeScale::HEADLINE))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.text)
                .child(title.into()),
        );
    if let Some(sub) = subtitle {
        text_col = text_col.child(
            div()
                .text_size(pal.fs(TypeScale::CALLOUT))
                .text_color(pal.muted)
                .child(sub),
        );
    }
    left = left.child(text_col);

    div()
        .w_full()
        .px(px(14.0))
        .py(px(11.0))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(left)
        .child(div().flex_shrink_0().child(trailing))
        .into_any_element()
}
