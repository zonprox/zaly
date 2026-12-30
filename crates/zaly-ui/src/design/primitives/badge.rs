//! Apple macOS pill and circular count badges.

use gpui::prelude::*;
use gpui::{Div, FontWeight, Hsla, SharedString, div, px};

use crate::design::tokens::{Elevation, TypeScale, p};

/// Compact pill badge (text labels, statuses, category tags).
pub fn pill_badge(label: impl Into<SharedString>, bg: Hsla, fg: Hsla) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .px(px(8.0))
        .py(px(2.0))
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .text_size(p(TypeScale::CAPTION))
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap()
        .child(label.into())
}

/// Circular count badge (`18×18px` circle for 1 digit, capsule pill for 2+ digits).
pub fn count_badge(label: impl Into<SharedString>, bg: Hsla, fg: Hsla, glow: bool) -> Div {
    let text: SharedString = label.into();
    let is_single = text.chars().count() <= 1;
    let mut d = div()
        .flex_shrink_0()
        .h(px(18.0))
        .min_w(px(18.0))
        .rounded_full()
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .text_color(fg)
        .text_size(p(TypeScale::MICRO))
        .line_height(px(10.0))
        .font_weight(FontWeight::BOLD)
        .whitespace_nowrap();
    if is_single {
        d = d.w(px(18.0));
    } else {
        d = d.px(px(5.0));
    }
    if glow {
        let mut glow_col = bg;
        glow_col.a = 0.30;
        d = d.shadow(Elevation::drop_glow(glow_col, 1.5, 4.0));
    }
    d.child(text)
}
