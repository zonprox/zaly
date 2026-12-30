//! Shared settings row primitives and tab sub-modules.

use gpui::prelude::*;
use gpui::{AnyElement, App, ElementId, FontWeight, SharedString, Window, div, px};
use zaly_state::runtime::open_external;

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::switch::studio_switch;
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

pub mod appearance;
mod appearance_media;
pub mod capture_ocr;
mod changelog;
pub mod data;
pub mod general;
pub mod hotkeys;
pub mod privacy;
mod privacy_anti_recall;
mod privacy_lock;
pub mod quick_reply;
pub mod sound;
mod sound_devices;
mod sound_video;
pub mod system;
mod system_diagnostics;

pub(super) struct ToggleRowProps {
    pub id: &'static str,
    pub kind: IconKind,
    pub title: SharedString,
    pub desc: SharedString,
    pub checked: bool,
    pub disabled: bool,
    pub pal: Palette,
}

pub(super) struct GroupedToggleRowProps {
    pub id: &'static str,
    pub kind: IconKind,
    pub title: SharedString,
    pub desc: SharedString,
    pub checked: bool,
    pub disabled: bool,
    pub with_top_divider: bool,
    pub pal: Palette,
}

pub(super) fn grouped_toggle_row(
    props: GroupedToggleRowProps,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let GroupedToggleRowProps {
        id,
        kind,
        title,
        desc,
        checked,
        disabled,
        with_top_divider,
        pal,
    } = props;
    let switch_id = format!("{id}-sw");
    let cb = std::rc::Rc::new(on_toggle);
    let cb_sw = cb.clone();
    let mut row = div()
        .id(id)
        .w_full()
        .px(px(12.0))
        .py(px(10.0))
        .when(with_top_divider, |d| {
            d.border_t_1().border_color(pal.line_soft)
        })
        .flex()
        .items_center()
        .gap(px(11.0))
        .when(disabled, |d| d.opacity(0.55))
        .when(!disabled, |d| {
            d.cursor_pointer().hover(move |s| s.bg(pal.surface2))
        })
        .child(
            div()
                .size(px(28.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface2)
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(icon(kind, 14.5, pal.accent_fg)),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(1.5))
                .child(
                    div()
                        .text_size(pal.fs(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text)
                        .whitespace_normal()
                        .child(title),
                )
                .when(!desc.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(pal.fs(12.0))
                            .text_color(pal.muted)
                            .whitespace_normal()
                            .child(desc),
                    )
                }),
        )
        .child(studio_switch(
            ElementId::Name(SharedString::from(switch_id)),
            checked,
            disabled,
            pal,
            move |next, window, cx| cb_sw(next, window, cx),
        ));
    if !disabled {
        row = row.on_click(move |_, window, cx| {
            cx.stop_propagation();
            cb(!checked, window, cx);
        });
    }
    row.into_any_element()
}

pub(super) fn toggle_row(
    props: ToggleRowProps,
    on_toggle: impl Fn(bool, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let ToggleRowProps {
        id,
        kind,
        title,
        desc,
        checked,
        disabled,
        pal,
    } = props;
    let switch_id = format!("{id}-sw");
    let cb = std::rc::Rc::new(on_toggle);
    let cb_sw = cb.clone();
    let mut row = div()
        .id(id)
        .w_full()
        .px(px(12.0))
        .py(px(10.0))
        .rounded(px(Radius::LG))
        .bg(pal.surface)
        .border_1()
        .border_color(pal.border)
        .flex()
        .items_center()
        .gap(px(11.0))
        .when(disabled, |d| d.opacity(0.55))
        .when(!disabled, |d| {
            d.cursor_pointer()
                .hover(move |s| s.border_color(pal.border_strong))
        })
        .child(
            div()
                .size(px(28.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface2)
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(icon(kind, 14.5, pal.accent_fg)),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(1.5))
                .child(
                    div()
                        .text_size(pal.fs(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text)
                        .whitespace_normal()
                        .child(title),
                )
                .when(!desc.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(pal.fs(12.0))
                            .text_color(pal.muted)
                            .whitespace_normal()
                            .child(desc),
                    )
                }),
        )
        .child(studio_switch(
            ElementId::Name(SharedString::from(switch_id)),
            checked,
            disabled,
            pal,
            move |next, window, cx| cb_sw(next, window, cx),
        ));
    if !disabled {
        row = row.on_click(move |_, window, cx| {
            cx.stop_propagation();
            cb(!checked, window, cx);
        });
    }
    row.into_any_element()
}

pub(super) fn seg_btn(
    id: impl Into<ElementId>,
    opt_icon: Option<IconKind>,
    label: &'static str,
    active: bool,
    pal: Palette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let (bg, fg, border) = if active {
        (
            if pal.is_dark {
                pal.accent_soft
            } else {
                pal.surface
            },
            if pal.is_dark {
                pal.white()
            } else {
                pal.accent_fg
            },
            if pal.is_dark {
                pal.accent_alpha(0.36)
            } else {
                pal.border_strong
            },
        )
    } else {
        (
            gpui::transparent_black(),
            pal.muted,
            gpui::transparent_black(),
        )
    };
    let mut btn = div()
        .id(id)
        .flex_1()
        .min_w_0()
        .h(px(30.0))
        .px(px(8.0))
        .rounded(px(Radius::SM))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .text_size(pal.fs(12.0))
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(fg)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| {
            if active {
                s
            } else {
                s.bg(pal.surface3).text_color(pal.text)
            }
        })
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        });
    if let Some(ico) = opt_icon {
        btn = btn.child(icon(ico, 13.0, fg));
    }
    btn.child(label).into_any_element()
}

pub(super) fn inline_seg_card(
    kind: IconKind,
    title: &'static str,
    pal: Palette,
    options: Vec<AnyElement>,
) -> AnyElement {
    let pill_bg = if pal.is_dark {
        pal.stage_bg_alpha(0.55)
    } else {
        pal.surface2
    };
    let mut seg_wrap = div()
        .w(px(282.0))
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(3.0))
        .p(px(3.0))
        .rounded(px(Radius::SM))
        .bg(pill_bg)
        .border_1()
        .border_color(pal.border);
    for opt in options {
        seg_wrap = seg_wrap.child(opt);
    }

    div()
        .w_full()
        .px(px(12.0))
        .py(px(8.0))
        .rounded(px(Radius::LG))
        .bg(pal.surface)
        .border_1()
        .border_color(pal.border)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .min_w_0()
                .child(
                    div()
                        .size(px(30.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.accent_soft)
                        .border_1()
                        .border_color(pal.accent_border())
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .child(icon(kind, 15.0, pal.accent_fg)),
                )
                .child(
                    div()
                        .text_size(pal.fs(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .child(title),
                ),
        )
        .child(seg_wrap)
        .into_any_element()
}

pub(super) fn kbd_chip(keys: &'static str, label: &'static str, pal: Palette) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(7.0))
        .child(
            div()
                .px(px(6.5))
                .py(px(2.5))
                .rounded(px(Radius::MENU_ITEM))
                .bg(pal.surface3)
                .border_1()
                .border_color(pal.border_strong)
                .text_size(pal.fs(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.text2)
                .whitespace_nowrap()
                .child(keys),
        )
        .child(
            div()
                .text_size(pal.fs(12.0))
                .text_color(pal.muted)
                .whitespace_nowrap()
                .child(label),
        )
        .into_any_element()
}

pub(super) fn footer_link(
    id: &'static str,
    label: &'static str,
    url: &'static str,
    pal: Palette,
) -> AnyElement {
    div()
        .id(id)
        .px(px(4.0))
        .py(px(2.0))
        .rounded(px(Radius::MENU_ITEM))
        .text_size(pal.fs(12.0))
        .font_weight(FontWeight::MEDIUM)
        .text_color(pal.muted)
        .cursor_pointer()
        .hover(move |s| s.text_color(pal.text))
        .active(move |s| s.opacity(0.75))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            open_external(url);
        })
        .child(label)
        .into_any_element()
}

pub(super) fn section_title(label: impl Into<SharedString>, pal: Palette) -> AnyElement {
    div()
        .px(px(2.0))
        .text_size(pal.fs(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(pal.muted)
        .child(label.into())
        .into_any_element()
}
