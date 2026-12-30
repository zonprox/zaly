//! Circular single-user avatars and stacked multi-member group avatars.

use gpui::prelude::*;
use gpui::{AnyElement, App, Div, FontWeight, Hsla, ImageSource, ObjectFit, div, img, px};

use crate::design::format::{avatar_bg, group_stack_count_label, initials};
use crate::design::media_bridge::request_image;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_avatar_el};
use crate::design::theme::Palette;
use crate::design::tokens::{
    TypeScale, avatar_fallback_colors, avatar_group_badge_colors, avatar_light_border, p,
};

/// Render a circular avatar using the unified `128px` GPU cache bucket.
pub fn render_avatar(
    url: &str,
    name: &str,
    size_px: f32,
    online: bool,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    let flags = AntiPeekFlags::from_app(cx);
    let raw = render_avatar_raw(url, name, size_px, online, pal, cx);
    mask_avatar_el(raw, false, size_px, flags.hide_avatars, None, pal)
}

/// Render a circular avatar masked under an enclosing `.group(hover_group)`.
pub fn render_avatar_in_group(
    url: &str,
    name: &str,
    size_px: f32,
    online: bool,
    hover_group: &str,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    let flags = AntiPeekFlags::from_app(cx);
    let raw = render_avatar_raw(url, name, size_px, online, pal, cx);
    mask_avatar_el(
        raw,
        false,
        size_px,
        flags.hide_avatars,
        Some(hover_group),
        pal,
    )
}

pub fn render_avatar_raw(
    url: &str,
    name: &str,
    size_px: f32,
    online: bool,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    let clean_url = url.trim();
    let usable_url = !clean_url.is_empty() && !clean_url.ends_with("/default");
    let loaded = if usable_url {
        request_image(clean_url, 128, 0, cx)
    } else {
        None
    };

    let letter = initials(name);
    let (bg, fg) = if usable_url {
        avatar_group_badge_colors(pal.is_dark)
    } else {
        (
            avatar_bg(if name.trim().is_empty() {
                clean_url
            } else {
                name
            }),
            pal.white(),
        )
    };
    let font_px = (size_px * 0.42).clamp(10.0, 26.0);
    let dot_sz = (size_px * 0.27).clamp(8.0, 14.0);

    let circle = if let Some(arc_img) = loaded {
        div()
            .size(px(size_px))
            .rounded_full()
            .overflow_hidden()
            .bg(bg)
            .child(
                img(ImageSource::Render(arc_img))
                    .size(px(size_px))
                    .rounded_full()
                    .object_fit(ObjectFit::Cover),
            )
    } else {
        div()
            .size(px(size_px))
            .rounded_full()
            .bg(bg)
            .flex()
            .items_center()
            .justify_center()
            .text_color(fg)
            .text_size(p(font_px))
            .font_weight(FontWeight::SEMIBOLD)
            .child(letter)
    };

    let mut wrap = div()
        .relative()
        .flex_shrink_0()
        .size(px(size_px))
        .child(circle);

    if online {
        wrap = wrap.child(
            div()
                .absolute()
                .bottom(px(-1.0))
                .right(px(-1.0))
                .size(px(dot_sz))
                .rounded(px(dot_sz * 0.5))
                .bg(pal.green)
                .border_2()
                .border_color(pal.bg2),
        );
    }

    wrap.into_any_element()
}

/// Parameters for [`render_group_avatar`].
#[derive(Clone, Copy)]
pub struct GroupAvatarProps<'a> {
    pub src: &'a str,
    pub name: &'a str,
    pub member_avatars: &'a [String],
    pub member_count: i64,
    pub size_px: f32,
    pub ring_color: Hsla,
    pub pal: Palette,
}

/// Stacked group avatar scaled automatically by member count (`stack-2`, `stack-3`, `stack-4`).
pub fn render_group_avatar(props: GroupAvatarProps<'_>, cx: &mut App) -> AnyElement {
    let flags = AntiPeekFlags::from_app(cx);
    let size_px = props.size_px;
    let pal = props.pal;
    let raw = render_group_avatar_raw(props, cx);
    mask_avatar_el(raw, true, size_px, flags.hide_avatars, None, pal)
}

/// Stacked group avatar masked once at the outer wrapper under an enclosing `.group(hover_group)`.
pub fn render_group_avatar_in_group(
    props: GroupAvatarProps<'_>,
    hover_group: &str,
    cx: &mut App,
) -> AnyElement {
    let flags = AntiPeekFlags::from_app(cx);
    let size_px = props.size_px;
    let pal = props.pal;
    let raw = render_group_avatar_raw(props, cx);
    mask_avatar_el(
        raw,
        true,
        size_px,
        flags.hide_avatars,
        Some(hover_group),
        pal,
    )
}

pub fn render_group_avatar_raw(props: GroupAvatarProps<'_>, cx: &mut App) -> AnyElement {
    let pal = props.pal;
    let clean_src = props.src.trim();
    if !clean_src.is_empty() && !clean_src.ends_with("/default") {
        return render_avatar_raw(clean_src, props.name, props.size_px, false, pal, cx);
    }

    let avatars: Vec<&str> = props
        .member_avatars
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !s.ends_with("/default"))
        .collect();
    if avatars.is_empty() {
        return render_avatar_raw("", props.name, props.size_px, false, pal, cx);
    }

    let cell_bg = if pal.is_dark {
        pal.surface2
    } else {
        avatar_light_border()
    };
    let make_cell = |url_opt: Option<&str>, cell_sz: f32, cx: &mut App| -> Div {
        let inner = if let Some(u) = url_opt {
            render_avatar_raw(u, props.name, (cell_sz - 3.0).max(12.0), false, pal, cx)
        } else {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(p((cell_sz * 0.42)
                    .round()
                    .clamp(TypeScale::MICRO, TypeScale::BODY)))
                .font_weight(FontWeight::BOLD)
                .text_color(pal.muted)
                .child(initials(props.name))
                .into_any_element()
        };
        div()
            .absolute()
            .size(px(cell_sz))
            .rounded_full()
            .overflow_hidden()
            .bg(cell_bg)
            .border(px(1.5))
            .border_color(props.ring_color)
            .flex()
            .items_center()
            .justify_center()
            .child(inner)
    };

    let size_px = props.size_px;
    let mut wrap = div().relative().size(px(size_px)).flex_shrink_0();

    if props.member_count >= 4 || avatars.len() >= 4 {
        let cell_sz = (size_px * 0.55).round();
        let count_lbl = group_stack_count_label(props.member_count, avatars.len());
        let c3 = make_cell(avatars.get(2).copied(), cell_sz, cx)
            .bottom_0()
            .left_0();
        let c1 = make_cell(avatars.first().copied(), cell_sz, cx)
            .top_0()
            .left_0();
        let c2 = make_cell(avatars.get(1).copied(), cell_sz, cx)
            .top_0()
            .right_0();
        let (fb_bg, fb_fg) = avatar_fallback_colors(pal.is_dark);
        let c4 = div()
            .absolute()
            .bottom_0()
            .right_0()
            .size(px(cell_sz))
            .rounded_full()
            .bg(fb_bg)
            .border(px(1.5))
            .border_color(props.ring_color)
            .flex()
            .items_center()
            .justify_center()
            .text_size(p((size_px * 0.22)
                .round()
                .clamp(TypeScale::MICRO, TypeScale::CAPTION)))
            .font_weight(FontWeight::BOLD)
            .text_color(fb_fg)
            .child(count_lbl);
        wrap = wrap.child(c3).child(c1).child(c2).child(c4);
    } else if avatars.len() == 3 || props.member_count == 3 {
        let cell_sz = (size_px * 0.56).round();
        let top_left = (size_px * 0.22).round();
        let c2 = make_cell(avatars.get(1).copied(), cell_sz, cx)
            .bottom_0()
            .left_0();
        let c3 = make_cell(avatars.get(2).copied(), cell_sz, cx)
            .bottom_0()
            .right_0();
        let c1 = make_cell(avatars.first().copied(), cell_sz, cx)
            .top_0()
            .left(px(top_left));
        wrap = wrap.child(c2).child(c3).child(c1);
    } else {
        let cell_sz = (size_px * 0.62).round();
        let c1 = make_cell(avatars.first().copied(), cell_sz, cx)
            .top_0()
            .left_0();
        wrap = wrap.child(c1);
        if props.member_count >= 2 || avatars.len() >= 2 {
            let c2 = make_cell(avatars.get(1).copied(), cell_sz, cx)
                .bottom_0()
                .right_0();
            wrap = wrap.child(c2);
        }
    }

    wrap.into_any_element()
}
