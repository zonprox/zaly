//! Unified Apple macOS HIG button primitives with specular rim lighting, hover/active
//! tactile states, and concentric shapes.

use std::rc::Rc;

use accesskit::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, App, ElementId, FontWeight, KeyDownEvent, MouseButton, SharedString, Window, div,
    px,
};
use gpui_component::tooltip::Tooltip;

use crate::design::icons::{IconKind, icon_inherited};
use crate::design::theme::Palette;
use crate::design::tokens::{Elevation, Radius, TypeScale};

/// Semantic button visual style following Apple HIG button roles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    Secondary,
    Tinted,
    Ghost,
    Danger,
    DangerTinted,
}

/// Button vertical scale aligned to integer typography & 4pt grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonSize {
    Sm,
    Md,
    Lg,
}

/// Button outer corner geometry (concentric rounded rectangle vs Apple Tahoe/Golden Gate capsule).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonShape {
    Rounded,
    Capsule,
}

/// Visual configuration for [`apple_button`].
#[derive(Clone, Copy, Debug)]
pub struct ButtonStyle {
    pub variant: ButtonVariant,
    pub size: ButtonSize,
    pub shape: ButtonShape,
    pub leading_icon: Option<IconKind>,
    pub disabled: bool,
}

impl Default for ButtonStyle {
    fn default() -> Self {
        Self {
            variant: ButtonVariant::Secondary,
            size: ButtonSize::Md,
            shape: ButtonShape::Rounded,
            leading_icon: None,
            disabled: false,
        }
    }
}

/// Visual configuration for [`apple_icon_button`].
#[derive(Clone, Copy, Debug)]
pub struct IconButtonStyle {
    pub icon_size: f32,
    pub btn_size: f32,
    pub active: bool,
    pub capsule: bool,
    pub tooltip: Option<&'static str>,
}

/// Render a unified Apple HIG push button with optional leading icon, tactile press feedback,
/// and subtle top specular lighting.
pub fn apple_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    style: ButtonStyle,
    pal: Palette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let ButtonStyle {
        variant,
        size,
        shape,
        leading_icon,
        disabled,
    } = style;
    let (bg, hover_bg, active_bg, fg, border, elevated) = match variant {
        ButtonVariant::Primary => (
            pal.accent,
            pal.accent2,
            pal.accent_alpha(0.82),
            pal.accent_ink,
            pal.accent_alpha(0.20),
            true,
        ),
        ButtonVariant::Secondary => (
            pal.surface2,
            pal.surface3,
            pal.active_subtle,
            pal.text,
            pal.border,
            true,
        ),
        ButtonVariant::Tinted => (
            pal.accent_soft,
            pal.accent_hover(),
            pal.accent_alpha(if pal.is_dark { 0.28 } else { 0.20 }),
            pal.accent_fg,
            pal.accent_border(),
            false,
        ),
        ButtonVariant::Ghost => (
            gpui::transparent_black(),
            pal.hover_subtle,
            pal.active_subtle,
            pal.text2,
            gpui::transparent_black(),
            false,
        ),
        ButtonVariant::Danger => (
            pal.danger,
            pal.danger_alpha(0.88),
            pal.danger_alpha(0.76),
            pal.white(),
            pal.danger_alpha(0.20),
            true,
        ),
        ButtonVariant::DangerTinted => (
            pal.danger_alpha(if pal.is_dark { 0.14 } else { 0.10 }),
            pal.danger_alpha(if pal.is_dark { 0.22 } else { 0.16 }),
            pal.danger_alpha(if pal.is_dark { 0.30 } else { 0.22 }),
            pal.danger_fg,
            pal.danger_alpha(0.28),
            false,
        ),
    };

    let (h, px_pad, text_px, icon_px, radius) = match size {
        ButtonSize::Sm => (28.0, 10.0, TypeScale::CALLOUT, 14.0, Radius::SM),
        ButtonSize::Md => (34.0, 14.0, TypeScale::HEADLINE, 15.0, Radius::SM),
        ButtonSize::Lg => (40.0, 18.0, TypeScale::TITLE2, 16.0, Radius::MD),
    };
    let label_str: SharedString = label.into();

    let mut el = div()
        .id(id)
        .role(Role::Button)
        .aria_label(label_str.clone())
        .min_h(px(h))
        .px(px(px_pad))
        .py(px(4.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .text_size(pal.fs(text_px))
        .font_weight(FontWeight::MEDIUM)
        .text_color(fg)
        .whitespace_nowrap()
        .flex_shrink_0();

    el = match shape {
        ButtonShape::Capsule => el.rounded_full(),
        ButtonShape::Rounded => el.rounded(px(radius)),
    };

    if elevated && !disabled {
        el = el.shadow(Elevation::control(pal.is_dark));
    }

    if disabled {
        el = el.opacity(0.45);
    } else {
        let on_click = Rc::new(on_click);
        let on_key_cb = Rc::clone(&on_click);
        el = el
            .focusable()
            .tab_stop(true)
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
            });
    }

    if let Some(ico) = leading_icon {
        el = el.child(icon_inherited(ico, icon_px));
    }
    el.child(label_str).into_any_element()
}

/// Minimal Apple toolbar icon button with tactile press attenuation and optional tooltip.
pub fn apple_icon_button(
    id: impl Into<ElementId>,
    kind: IconKind,
    style: IconButtonStyle,
    pal: Palette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let IconButtonStyle {
        icon_size,
        btn_size,
        active,
        capsule,
        tooltip,
    } = style;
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
    let fg = if active { pal.accent_fg } else { pal.muted };
    let clamped_size = btn_size.max(28.0);
    let on_click = Rc::new(on_click);
    let on_key_cb = Rc::clone(&on_click);

    let mut d = div()
        .id(id)
        .role(Role::Button)
        .when_some(tooltip, |el, tip| el.aria_label(tip))
        .aria_selected(active)
        .focusable()
        .tab_stop(true)
        .size(px(clamped_size))
        .bg(bg)
        .text_color(fg)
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
        .child(icon_inherited(kind, icon_size));

    d = if capsule {
        d.rounded_full()
    } else {
        d.rounded(px(Radius::SM))
    };

    if let Some(tip) = tooltip {
        d = d.tooltip(move |w, cx| Tooltip::new(tip).build(w, cx));
    }
    d.into_any_element()
}
