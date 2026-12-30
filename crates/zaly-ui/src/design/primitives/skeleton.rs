//! Loading skeleton rows primitive.

use gpui::prelude::*;
use gpui::{AnyElement, div, px};

use crate::design::theme::Palette;
use crate::design::tokens::Radius;

/// Render placeholder skeleton rows for loading states.
pub fn render_skeleton_rows(count: usize, pal: Palette) -> AnyElement {
    let mut col = div().w_full().flex().flex_col().p(px(10.0)).gap(px(10.0));
    for _ in 0..count {
        col = col.child(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    div()
                        .size(px(42.0))
                        .rounded_full()
                        .bg(pal.surface2)
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .flex_1()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .w(px(130.0))
                                .h(px(11.0))
                                .rounded(px(Radius::MENU_ITEM))
                                .bg(pal.surface2),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(px(9.0))
                                .rounded(px(Radius::MENU_ITEM))
                                .bg(pal.surface),
                        ),
                ),
        );
    }
    col.into_any_element()
}
