//! Apple macOS NSMenu & Floating Glass Popover primitives.

use std::rc::Rc;

use accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, Div, ElementId, FontWeight, KeyDownEvent, MouseButton, SharedString, Window,
    div, px,
};

use crate::design::format::hash_text_seed;
use crate::design::icons::{IconKind, icon_inherited};
use crate::design::theme::Palette;
use crate::design::tokens::{Elevation, Radius, TypeScale};

/// Base elevated glass container for context menus, dropdowns, and popovers.
pub fn popover_surface(width_px: f32, pal: Palette) -> Div {
    div()
        .w(px(width_px))
        .p(px(5.0))
        .rounded(px(Radius::PANEL))
        .bg(pal.popover_bg)
        .border_1()
        .border_color(pal.border_strong)
        .shadow(Elevation::popover(pal.is_dark))
        .flex()
        .flex_col()
        .gap(px(1.0))
}

/// Hairline horizontal separator inside a macOS-style menu.
pub fn menu_divider(pal: Palette) -> Div {
    div()
        .w_full()
        .px(px(8.0))
        .py(px(4.0))
        .child(div().w_full().h(px(1.0)).bg(pal.line_soft))
}

/// Optional visual accessories for a macOS `NSMenu` row.
#[derive(Clone, Copy, Debug, Default)]
pub struct MenuItemOpts {
    pub icon: Option<IconKind>,
    pub shortcut: Option<&'static str>,
    pub danger: bool,
    pub checked: bool,
}

/// Authentic macOS `NSMenu` row: `28px` min-height, `6px` concentric inner radius, accent-fill
/// hover state with synchronized group-hover icon/checkmark/shortcut ink, and AccessKit semantics.
pub fn menu_item(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    opts: MenuItemOpts,
    pal: Palette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let MenuItemOpts {
        icon: ico,
        shortcut,
        danger,
        checked,
    } = opts;
    let label_str: SharedString = label.into();
    let group_id = SharedString::from(format!("zaly-mi-{:x}", hash_text_seed(label_str.as_ref())));
    let fg = if danger { pal.danger_fg } else { pal.text };
    let hover_bg = if danger { pal.danger } else { pal.accent };
    let hover_fg = if danger { pal.white() } else { pal.accent_ink };

    let on_click = Rc::new(on_click);
    let on_key_cb = Rc::clone(&on_click);

    let mut row = div()
        .id(id)
        .group(group_id.clone())
        .role(if checked {
            Role::MenuItemCheckBox
        } else {
            Role::MenuItem
        })
        .aria_label(label_str.clone())
        .when_some(shortcut, |el, sc| el.aria_keyshortcuts(sc))
        .focusable()
        .tab_stop(true)
        .w_full()
        .min_h(px(28.0))
        .py(px(4.0))
        .px(px(8.0))
        .rounded(px(Radius::MENU_ITEM))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .text_size(pal.fs(TypeScale::BODY))
        .font_weight(FontWeight::NORMAL)
        .text_color(fg)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
        .active(move |s| s.bg(hover_bg).text_color(hover_fg).opacity(0.86))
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
            on_click(window, cx);
        });

    let mut left = div().flex_1().min_w_0().flex().items_center().gap(px(8.0));
    if let Some(k) = ico {
        left = left.child(icon_inherited(k, 14.0));
    }
    left = left.child(div().truncate().child(label_str));
    row = row.child(left);

    if checked {
        let check_grp = group_id.clone();
        row = row.child(
            div()
                .flex()
                .items_center()
                .text_color(pal.accent_fg)
                .group_hover(check_grp, move |s| s.text_color(hover_fg))
                .child(icon_inherited(IconKind::Check, 13.0)),
        );
    } else if let Some(sc) = shortcut {
        let sc_grp = group_id;
        row = row.child(
            div()
                .text_size(pal.fs(TypeScale::CAPTION))
                .text_color(pal.faint)
                .group_hover(sc_grp, move |s| s.text_color(hover_fg))
                .child(sc),
        );
    }

    row.into_any_element()
}
