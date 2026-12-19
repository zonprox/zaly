//! Apple macOS 26–27 capsule/pill segmented control primitive.

use std::rc::Rc;

use accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ElementId, FontWeight, KeyDownEvent, MouseButton, SharedString, Window, div,
    px,
};

use crate::design::icons::{IconKind, icon_inherited};
use crate::design::theme::Palette;
use crate::design::tokens::{Elevation, Radius, TypeScale};

/// Descriptor for a single segment inside [`segmented_control`].
pub struct SegmentItem {
    pub id: ElementId,
    pub label: SharedString,
    pub icon: Option<IconKind>,
    pub badge: Option<SharedString>,
    pub active: bool,
    pub on_select: Box<dyn Fn(&mut Window, &mut App) + 'static>,
}

/// Render an Apple macOS tactile segmented control with a recessed capsule/rounded track,
/// elevated active pill thumb, keyboard focus ring, and AccessKit `TabList`/`Tab` semantics.
pub fn segmented_control(
    items: Vec<SegmentItem>,
    compact: bool,
    full_width: bool,
    pal: Palette,
) -> AnyElement {
    let track_h = if compact { 30.0 } else { 34.0 };
    let text_px = if compact {
        TypeScale::CALLOUT
    } else {
        TypeScale::HEADLINE
    };
    let track_bg = if pal.is_dark {
        pal.white_alpha(0.06)
    } else {
        pal.black_alpha(0.05)
    };
    let thumb_bg = if pal.is_dark {
        pal.surface3
    } else {
        pal.white()
    };

    let mut track = div()
        .id("segmented-tablist")
        .role(Role::TabList)
        .min_h(px(track_h))
        .p(px(2.0))
        .rounded(px(Radius::MD))
        .bg(track_bg)
        .border_1()
        .border_color(pal.line_soft)
        .flex()
        .items_center()
        .gap(px(2.0));

    if full_width {
        track = track.w_full();
    }

    for item in items {
        let active = item.active;
        let fg = if active { pal.text } else { pal.muted };
        let on_select = Rc::new(item.on_select);
        let on_key_cb = Rc::clone(&on_select);
        let label_str = item.label;
        let mut seg = div()
            .id(item.id)
            .role(Role::Tab)
            .aria_label(label_str.clone())
            .aria_selected(active)
            .focusable()
            .tab_stop(true)
            .h_full()
            .min_h(px(track_h - 4.0))
            .px(px(if compact { 10.0 } else { 12.0 }))
            .rounded(px(Radius::SM))
            .flex()
            .items_center()
            .justify_center()
            .gap(px(5.0))
            .text_size(pal.fs(text_px))
            .font_weight(if active {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_color(fg)
            .whitespace_nowrap()
            .cursor_pointer()
            .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
            .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                let k = ev.keystroke.key.as_str();
                if (k == "enter" || k == "space")
                    && !ev.keystroke.modifiers.control
                    && !ev.keystroke.modifiers.platform
                    && !ev.keystroke.modifiers.alt
                {
                    cx.stop_propagation();
                    on_key_cb(window, cx);
                }
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                on_select(window, cx);
            });

        if full_width {
            seg = seg.flex_1().min_w_0();
        }
        if active {
            seg = seg.bg(thumb_bg).shadow(Elevation::control(pal.is_dark));
        } else {
            seg = seg
                .hover(move |s| s.text_color(pal.text))
                .active(move |s| s.bg(pal.active_subtle));
        }
        if let Some(ico) = item.icon {
            seg = seg.child(icon_inherited(ico, 13.0));
        }
        seg = seg.child(label_str);
        if let Some(badge) = item.badge {
            seg = seg.child(
                div()
                    .px(px(5.0))
                    .py(px(1.0))
                    .rounded_full()
                    .bg(if active { pal.accent } else { pal.hover_subtle })
                    .text_size(pal.fs(TypeScale::MICRO))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if active { pal.accent_ink } else { pal.muted })
                    .child(badge),
            );
        }
        track = track.child(seg);
    }

    track.into_any_element()
}
