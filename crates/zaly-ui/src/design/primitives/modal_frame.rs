//! Apple macOS modal sheet frame, header, action buttons, icon buttons, and floating capsule HUD toast.

use std::rc::Rc;

use accesskit::Role;
use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Div, ElementId, FontWeight, KeyDownEvent,
    MouseButton, SharedString, Window, div, ease_out_quint, px,
};

use crate::design::format::hash_text_seed;
use crate::design::icons::{IconKind, icon_inherited};
use crate::design::primitives::button::{
    ButtonShape, ButtonSize, ButtonStyle, ButtonVariant, apple_button,
};
use crate::design::theme::Palette;
use crate::design::tokens::{Elevation, Motion, Radius, TypeScale};

/// Full-window modal backdrop overlay; clicking outside invokes `on_close`.
pub fn modal_backdrop(
    id: impl Into<ElementId>,
    pal: Palette,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
    content: impl IntoElement,
) -> AnyElement {
    let id_el: ElementId = id.into();
    let anim_id = SharedString::from(format!("modal-enter-{id_el:?}"));
    let inner = div()
        .occlude()
        .max_h_full()
        .max_w_full()
        .flex()
        .items_center()
        .justify_center()
        .on_scroll(|_, _, cx| {
            cx.stop_propagation();
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_mouse_up(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .child(content);

    let panel: AnyElement = if pal.reduce_motion {
        inner.into_any_element()
    } else {
        inner
            .with_animation(
                anim_id,
                Animation::new(Motion::STANDARD).with_easing(ease_out_quint()),
                |el, delta| el.opacity(0.25 + 0.75 * delta).mt(px((1.0 - delta) * 8.0)),
            )
            .into_any_element()
    };

    div()
        .id(id_el)
        .role(Role::Dialog)
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .occlude()
        .bg(pal.overlay)
        .flex()
        .items_center()
        .justify_center()
        .p(px(20.0))
        .on_scroll(|_, _, cx| {
            cx.stop_propagation();
        })
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_close(window, cx);
        })
        .child(panel)
        .into_any_element()
}

/// Elevated Apple macOS sheet surface container (`rounded(16px)` + specular top rim + deep sheet shadow).
pub fn sheet_frame(width_px: f32, pal: Palette) -> Div {
    let bg = if pal.is_dark { pal.panel2 } else { pal.white() };
    div()
        .w(px(width_px))
        .max_w_full()
        .max_h_full()
        .rounded(px(Radius::SHEET))
        .bg(bg)
        .border_1()
        .border_color(pal.border_strong)
        .shadow(Elevation::sheet(pal.is_dark))
        .overflow_hidden()
        .flex()
        .flex_col()
}

/// Standard modal header bar: semibold title on the left + subtle circular close button on the right.
pub fn modal_header(
    title: impl Into<SharedString>,
    pal: Palette,
    on_close: impl Fn(&mut Window, &mut App) + 'static,
) -> Div {
    let title_str: SharedString = title.into();
    let close_id = ElementId::Name(SharedString::from(format!(
        "modal-close-{:x}",
        hash_text_seed(title_str.as_ref())
    )));
    div()
        .flex()
        .items_center()
        .justify_between()
        .w_full()
        .h(px(50.0))
        .px(px(18.0))
        .border_b_1()
        .border_color(pal.line_soft)
        .flex_shrink_0()
        .child(
            div()
                .text_size(pal.fs(TypeScale::TITLE2))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.text)
                .truncate()
                .child(title_str),
        )
        .child({
            let on_close = Rc::new(on_close);
            let on_key_cb = Rc::clone(&on_close);
            div()
                .id(close_id)
                .role(Role::Button)
                .aria_label("Close")
                .focusable()
                .tab_stop(true)
                .size(px(28.0))
                .rounded_full()
                .bg(pal.hover_subtle)
                .text_color(pal.muted)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3).text_color(pal.text))
                .active(move |s| s.bg(pal.active_subtle))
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
                    on_close(window, cx);
                })
                .child(icon_inherited(IconKind::Close, 14.0))
        })
}

/// Standard action button (`primary`, `danger`, or secondary variants) backed by [`apple_button`].
pub fn action_btn(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
    danger: bool,
    pal: Palette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let variant = if danger {
        if primary {
            ButtonVariant::Danger
        } else {
            ButtonVariant::DangerTinted
        }
    } else if primary {
        ButtonVariant::Primary
    } else {
        ButtonVariant::Secondary
    };
    apple_button(
        id,
        label,
        ButtonStyle {
            variant,
            size: ButtonSize::Md,
            shape: ButtonShape::Rounded,
            leading_icon: None,
            disabled: false,
        },
        pal,
        on_click,
    )
}

/// Concentric icon button with hover, active tactile press, and active selection states.
pub fn icon_btn(
    id: impl Into<ElementId>,
    kind: IconKind,
    size: f32,
    active: bool,
    pal: Palette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let btn_sz = (size + 14.0).max(30.0);
    let bg = if active {
        pal.accent_soft
    } else {
        gpui::transparent_black()
    };
    let hover_bg = if active {
        pal.accent_hover()
    } else {
        pal.hover_subtle
    };
    let active_bg = if active {
        pal.accent_alpha(0.28)
    } else {
        pal.active_subtle
    };
    let ico_color = if active { pal.accent_fg } else { pal.muted };

    let on_click = Rc::new(on_click);
    let on_key_cb = Rc::clone(&on_click);

    div()
        .id(id)
        .role(Role::Button)
        .aria_selected(active)
        .focusable()
        .tab_stop(true)
        .size(px(btn_sz))
        .rounded(px(Radius::SM))
        .bg(bg)
        .text_color(ico_color)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .active(move |s| s.bg(active_bg))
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
        })
        .child(icon_inherited(kind, size))
        .into_any_element()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CardBtnStyle {
    Primary,
    AccentSoft,
    Ghost,
    Danger,
}

/// Balanced icon + text action button for profile/group/sidebar cards.
pub fn card_icon_btn(
    id: impl Into<ElementId>,
    ico: IconKind,
    label: impl Into<SharedString>,
    style: CardBtnStyle,
    pal: Palette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let (bg, hover_bg, active_bg, fg, border, elevated) = match style {
        CardBtnStyle::Primary => (
            pal.accent,
            pal.accent2,
            pal.accent_alpha(0.84),
            pal.accent_ink,
            pal.accent_alpha(0.20),
            true,
        ),
        CardBtnStyle::AccentSoft => (
            pal.accent_soft,
            pal.accent_hover(),
            pal.accent_alpha(0.26),
            pal.accent_fg,
            pal.accent_border(),
            false,
        ),
        CardBtnStyle::Ghost => (
            pal.surface2,
            pal.surface3,
            pal.active_subtle,
            pal.text,
            pal.border,
            true,
        ),
        CardBtnStyle::Danger => (
            pal.danger_alpha(if pal.is_dark { 0.14 } else { 0.10 }),
            pal.danger_alpha(0.22),
            pal.danger_alpha(0.30),
            pal.danger_fg,
            pal.danger_alpha(0.28),
            false,
        ),
    };
    let label_str: SharedString = label.into();
    let on_click = Rc::new(on_click);
    let on_key_cb = Rc::clone(&on_click);
    let mut btn = div()
        .id(id)
        .role(Role::Button)
        .aria_label(label_str.clone())
        .focusable()
        .tab_stop(true)
        .flex_1()
        .min_w_0()
        .min_h(px(36.0))
        .px(px(12.0))
        .py(px(4.0))
        .rounded(px(Radius::MD))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .text_size(pal.fs(TypeScale::HEADLINE))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .active(move |s| s.bg(active_bg))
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
        })
        .child(icon_inherited(ico, 15.0))
        .child(label_str);
    if elevated {
        btn = btn.shadow(Elevation::control(pal.is_dark));
    }
    btn.into_any_element()
}

/// Callback invoked when the user explicitly dismisses a floating toast HUD.
pub type ToastDismissCallback = Box<dyn Fn(&mut Window, &mut App) + 'static>;

/// Floating Apple Capsule HUD toast notification centered at the bottom edge.
pub fn toast_banner(text: &str, error: bool, pal: Palette) -> AnyElement {
    toast_banner_with_dismiss(text, error, pal, None)
}

/// Floating Apple Capsule HUD toast with optional explicit dismiss action (recommended for error
/// notices so people using assistive tech or needing more reading time can dismiss intentionally).
pub fn toast_banner_with_dismiss(
    text: &str,
    error: bool,
    pal: Palette,
    on_dismiss: Option<ToastDismissCallback>,
) -> AnyElement {
    if text.trim().is_empty() {
        return div().into_any_element();
    }
    let border = if error {
        pal.danger_alpha(0.48)
    } else {
        pal.border_strong
    };
    let indicator = if error { pal.danger_fg } else { pal.green_fg };
    let status_icon = if error {
        IconKind::AlertCircle
    } else {
        IconKind::CheckCircle
    };
    let anim_id = SharedString::from(format!("toast-in-{:x}", hash_text_seed(text)));

    let mut pill = div()
        .id("zaly-toast-hud")
        .role(if error { Role::Alert } else { Role::Status })
        .aria_label(text.to_string())
        .flex()
        .items_center()
        .gap(px(10.0))
        .px(px(14.0))
        .py(px(10.0))
        .rounded(px(Radius::LG))
        .overflow_hidden()
        .bg(pal.popover_bg)
        .border_1()
        .border_color(border)
        .shadow(Elevation::popover(pal.is_dark))
        .max_w(px(440.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .text_color(indicator)
                .flex_shrink_0()
                .child(icon_inherited(status_icon, 16.0)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(pal.fs(TypeScale::HEADLINE))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.text)
                .whitespace_normal()
                .child(text.to_string()),
        );

    if let Some(dismiss_cb) = on_dismiss {
        let dismiss_cb = Rc::new(dismiss_cb);
        let dismiss_key = Rc::clone(&dismiss_cb);
        pill = pill.child(
            div()
                .id("zaly-toast-dismiss")
                .role(Role::Button)
                .aria_label("Dismiss")
                .focusable()
                .tab_stop(true)
                .size(px(28.0))
                .rounded_full()
                .text_color(pal.muted)
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .cursor_pointer()
                .hover(move |s| s.bg(pal.hover_subtle).text_color(pal.text))
                .active(move |s| s.bg(pal.active_subtle))
                .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
                .on_key_down(move |ev: &KeyDownEvent, window, cx| {
                    let k = ev.keystroke.key.as_str();
                    if (k == "enter" || k == "space")
                        && !ev.keystroke.modifiers.control
                        && !ev.keystroke.modifiers.platform
                        && !ev.keystroke.modifiers.alt
                    {
                        cx.stop_propagation();
                        dismiss_key(window, cx);
                    }
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    dismiss_cb(window, cx);
                })
                .child(icon_inherited(IconKind::Close, 13.0)),
        );
    }

    let animated_pill: AnyElement = if pal.reduce_motion {
        pill.into_any_element()
    } else {
        pill.with_animation(
            anim_id,
            Animation::new(Motion::STANDARD).with_easing(ease_out_quint()),
            |el, delta| el.opacity(0.15 + 0.85 * delta).mb(px(-(1.0 - delta) * 8.0)),
        )
        .into_any_element()
    };

    div()
        .absolute()
        .bottom(px(22.0))
        .left_0()
        .right_0()
        .flex()
        .justify_center()
        .child(animated_pill)
        .into_any_element()
}
