//! Async image, sticker, and rich-text GPUI rendering helpers for `design::media_bridge`.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ElementId, FontWeight, Hsla, ImageSource, MouseButton, ObjectFit, RenderImage,
    SharedString, div, img, px,
};
use zalo_content::text::links::{TextLinkPart, split_urls};
use zalo_domain::model as domain;
use zaly_state::AppRegistry;
use zaly_state::media_cache::MediaCache;

use crate::design::format::hash_text_seed;
use crate::design::icons::{IconKind, icon};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::{
    StickerAnimatorGlobal, current_sticker_frame_idx, is_sticker_playing, request_emoji,
    request_image, request_local_image, request_sticker_frames, request_sticker_frames_by_url,
    request_sticker_frames_with_hint, start_sticker_loops, stop_sticker_loop,
    touch_visible_sticker,
};

#[derive(Clone, Copy)]
pub struct AsyncImgProps<'a> {
    pub src: &'a str,
    pub width_hint: u32,
    pub rot: u32,
    pub w: f32,
    pub h: f32,
    pub radius: f32,
    pub pal: Palette,
}

/// Render an async-loaded remote image via `MediaCache` with rounded corners and rotation.
pub fn render_async_img(props: AsyncImgProps<'_>, cx: &mut App) -> AnyElement {
    render_loaded_async_img(
        request_image(props.src, props.width_hint, props.rot, cx),
        props,
    )
}

/// Render an async-loaded user-selected local image file via `MediaCache`.
pub fn render_local_async_img(props: AsyncImgProps<'_>, cx: &mut App) -> AnyElement {
    render_loaded_async_img(
        request_local_image(props.src, props.width_hint, props.rot, cx),
        props,
    )
}

fn render_loaded_async_img(
    loaded: Option<Arc<RenderImage>>,
    props: AsyncImgProps<'_>,
) -> AnyElement {
    if let Some(arc_img) = loaded {
        div()
            .w(px(props.w))
            .h(px(props.h))
            .rounded(px(props.radius))
            .overflow_hidden()
            .bg(props.pal.surface2)
            .flex_shrink_0()
            .child(
                img(ImageSource::Render(arc_img))
                    .w(px(props.w))
                    .h(px(props.h))
                    .rounded(px(props.radius))
                    .object_fit(ObjectFit::Cover),
            )
            .into_any_element()
    } else {
        let ico_sz = (props.w.min(props.h) * 0.28).clamp(14.0, 28.0);
        div()
            .w(px(props.w))
            .h(px(props.h))
            .rounded(px(props.radius))
            .bg(props.pal.surface2)
            .border_1()
            .border_color(props.pal.border)
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .child(icon(IconKind::Image, ico_sz, props.pal.faint))
            .into_any_element()
    }
}

/// Render a full-width cover image (`w_full`, `h`) with rounded top corners directly on `img`.
pub fn render_async_cover_img(
    src: &str,
    width_hint: u32,
    h: f32,
    top_radius: f32,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    let loaded = request_image(src, width_hint, 0, cx);
    if let Some(arc_img) = loaded {
        div()
            .w_full()
            .h(px(h))
            .rounded_t(px(top_radius))
            .overflow_hidden()
            .bg(pal.surface2)
            .flex_shrink_0()
            .child(
                img(ImageSource::Render(arc_img))
                    .w_full()
                    .h(px(h))
                    .rounded_t(px(top_radius))
                    .object_fit(ObjectFit::Cover),
            )
            .into_any_element()
    } else {
        div()
            .w_full()
            .h(px(h))
            .rounded_t(px(top_radius))
            .bg(pal.surface2)
            .flex_shrink_0()
            .into_any_element()
    }
}

fn render_animated_sticker_frames(
    instance_key: &str,
    sf: Arc<zaly_state::media_cache::StickerFrames>,
    size_px: f32,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    let frame_count = sf.frames.len();
    if frame_count > 1 {
        touch_visible_sticker(
            instance_key,
            frame_count,
            sf.delay_ms,
            pal.reduce_motion,
            cx,
        );
    }
    let frame_idx = if pal.reduce_motion {
        0
    } else {
        current_sticker_frame_idx(instance_key, frame_count, cx)
    };
    let frame_img = sf.frames[frame_idx.min(frame_count - 1)].clone();
    let hover_key = instance_key.to_string();
    let hover_delay = sf.delay_ms;
    let reduce_motion = pal.reduce_motion;

    div()
        .id(ElementId::Name(SharedString::from(format!(
            "stk-anim-{instance_key}"
        ))))
        .relative()
        .size(px(size_px))
        .overflow_hidden()
        .flex_shrink_0()
        .when(frame_count > 1 && !reduce_motion, |el| {
            el.on_hover(move |hovered, _window, cx| {
                if *hovered {
                    touch_visible_sticker(&hover_key, frame_count, hover_delay, false, cx);
                    if let Some(reg) = AppRegistry::try_get(cx).cloned() {
                        reg.overlay.update(cx, |o, cx| {
                            o.media_cache_rev = o.media_cache_rev.wrapping_add(1);
                            cx.notify();
                        });
                    }
                }
            })
        })
        .child(
            img(ImageSource::Render(frame_img))
                .absolute()
                .top(px(-2.0))
                .left(px(-2.0))
                .size(px(size_px + 4.0))
                .object_fit(ObjectFit::Contain),
        )
        .into_any_element()
}

fn render_sticker_placeholder(size_px: f32, pal: Palette) -> AnyElement {
    let ico_sz = (size_px * 0.28).clamp(18.0, 28.0);
    div()
        .size(px(size_px))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .child(icon(IconKind::Sticker, ico_sz, pal.faint))
        .into_any_element()
}

/// Render an interactive chat sticker (animated stickers loop smoothly while visible in the
/// active window, pausing automatically when scrolled offscreen or `reduce_motion` is enabled).
pub fn render_sticker_img_interactive(
    instance_key: &str,
    sticker_id: i64,
    size_px: f32,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    const STICKER_CDN_SIZE: u32 = 130;
    if let Some(sf) = request_sticker_frames(sticker_id, STICKER_CDN_SIZE, cx) {
        render_animated_sticker_frames(instance_key, sf, size_px, pal, cx)
    } else {
        render_sticker_placeholder(size_px, pal)
    }
}

/// Render an interactive direct-URL sticker (animated WebP, APNG, GIF, or static image).
pub fn render_sticker_url_interactive(
    instance_key: &str,
    url: &str,
    size_px: f32,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    const STICKER_CDN_SIZE: u32 = 130;
    if let Some(sf) = request_sticker_frames_by_url(url, STICKER_CDN_SIZE, cx) {
        render_animated_sticker_frames(instance_key, sf, size_px, pal, cx)
    } else {
        render_sticker_placeholder(size_px, pal)
    }
}

pub struct PickerStickerProps<'a> {
    pub instance_key: &'a str,
    pub sticker_id: i64,
    pub static_src: &'a str,
    pub hint: domain::StickerFetchHint,
    pub size_px: f32,
    pub pal: Palette,
}

/// Render a sticker inside the Sticker Picker / preview grids:
/// static by default, animating smoothly on hover and resetting to frame 0 on mouse leave.
pub fn render_picker_sticker_img(
    instance_key: &str,
    sticker_id: i64,
    static_src: &str,
    size_px: f32,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    render_picker_sticker_img_with_hint(
        PickerStickerProps {
            instance_key,
            sticker_id,
            static_src,
            hint: domain::StickerFetchHint::default(),
            size_px,
            pal,
        },
        cx,
    )
}

/// Render a hover-animated picker sticker carrying full Zalo [`domain::StickerFetchHint`] metadata.
pub fn render_picker_sticker_img_with_hint(
    props: PickerStickerProps<'_>,
    cx: &mut App,
) -> AnyElement {
    const STICKER_CDN_SIZE: u32 = 130;
    let instance_key = props.instance_key;
    let sticker_id = props.sticker_id;
    let static_src = props.static_src;
    let size_px = props.size_px;
    let pal = props.pal;
    let hint = props.hint;

    let is_hovered = !pal.reduce_motion
        && cx
            .try_global::<StickerAnimatorGlobal>()
            .and_then(|g| g.picker_hovered.as_deref())
            .is_some_and(|k| k == instance_key);

    let cached_sf = if is_hovered {
        request_sticker_frames_with_hint(sticker_id, STICKER_CDN_SIZE, hint.clone(), cx)
    } else {
        cx.try_global::<MediaCache>()
            .and_then(|c| c.get_cached_sticker_frames(sticker_id, STICKER_CDN_SIZE))
    };

    let (rendered_img, pad_px): (Option<Arc<RenderImage>>, f32) = if let Some(sf) = cached_sf {
        let frame_count = sf.frames.len();
        if is_hovered && frame_count > 1 && !is_sticker_playing(instance_key, cx) {
            start_sticker_loops(instance_key.to_string(), frame_count, sf.delay_ms, 12, cx);
        }
        let frame_idx = if is_hovered {
            current_sticker_frame_idx(instance_key, frame_count, cx)
        } else {
            0
        };
        (Some(sf.frames[frame_idx.min(frame_count - 1)].clone()), 2.0)
    } else {
        (request_image(static_src, STICKER_CDN_SIZE, 0, cx), 1.0)
    };

    let hover_key = instance_key.to_string();
    let reduce_motion = pal.reduce_motion;
    let base = div()
        .id(ElementId::Name(SharedString::from(format!(
            "stk-pick-{instance_key}"
        ))))
        .relative()
        .size(px(size_px))
        .overflow_hidden()
        .flex_shrink_0()
        .on_hover(move |hovered, _window, cx| {
            if reduce_motion {
                return;
            }
            if *hovered {
                cx.default_global::<StickerAnimatorGlobal>().picker_hovered =
                    Some(hover_key.clone());
                if let Some(sf) =
                    request_sticker_frames_with_hint(sticker_id, STICKER_CDN_SIZE, hint.clone(), cx)
                    && sf.frames.len() > 1
                {
                    start_sticker_loops(hover_key.clone(), sf.frames.len(), sf.delay_ms, 12, cx);
                }
                if let Some(reg) = AppRegistry::try_get(cx).cloned() {
                    reg.overlay.update(cx, |o, cx| {
                        o.media_cache_rev = o.media_cache_rev.wrapping_add(1);
                        cx.notify();
                    });
                }
            } else {
                let mut cleared = false;
                if cx.has_global::<StickerAnimatorGlobal>() {
                    let g = cx.global_mut::<StickerAnimatorGlobal>();
                    if g.picker_hovered.as_deref() == Some(hover_key.as_str()) {
                        g.picker_hovered = None;
                        cleared = true;
                    }
                }
                stop_sticker_loop(&hover_key, cx);
                if cleared && let Some(reg) = AppRegistry::try_get(cx).cloned() {
                    reg.overlay.update(cx, |o, cx| {
                        o.media_cache_rev = o.media_cache_rev.wrapping_add(1);
                        cx.notify();
                    });
                }
            }
        });

    if let Some(arc_img) = rendered_img {
        base.child(
            img(ImageSource::Render(arc_img))
                .absolute()
                .top(px(-pad_px))
                .left(px(-pad_px))
                .size(px(size_px + pad_px * 2.0))
                .object_fit(ObjectFit::Contain),
        )
        .into_any_element()
    } else {
        let ico_sz = (size_px * 0.34).clamp(14.0, 26.0);
        base.flex()
            .items_center()
            .justify_center()
            .rounded(px(Radius::MD))
            .bg(pal.surface2)
            .child(icon(IconKind::Sticker, ico_sz, pal.faint))
            .into_any_element()
    }
}

/// Render a sticker by ID (used for previews and sticker suggestions).
pub fn render_sticker_img(sticker_id: i64, size_px: f32, pal: Palette, cx: &mut App) -> AnyElement {
    let key = format!("generic-{sticker_id}");
    render_sticker_img_interactive(&key, sticker_id, size_px, pal, cx)
}

/// Render message text with embedded Zalo emoji sprites and clickable URL detection.
pub fn render_rich_text(
    text: &str,
    font_px: f32,
    color: Hsla,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    let seed = hash_text_seed(text);
    let scaled_px = f32::from(pal.fs(font_px));
    let emoji_px = (scaled_px * 1.28).round().clamp(16.0, 26.0);
    let line_h = px((scaled_px * 1.46).round());

    let mut col = div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .text_size(pal.fs(font_px))
        .line_height(line_h)
        .text_color(color);

    for (line_idx, line) in text.split('\n').enumerate() {
        if line.is_empty() {
            col = col.child(div().h(px((scaled_px * 0.75).round())));
            continue;
        }

        let emoji_parts = AppRegistry::get(cx).tokenize_emoji(line);
        let has_emoji = emoji_parts
            .iter()
            .any(|p| matches!(p, domain::EmojiPart::Emoji { .. }));
        let has_url = line.contains("http://") || line.contains("https://");

        if !has_emoji && !has_url {
            col = col.child(
                div()
                    .w_full()
                    .text_size(pal.fs(font_px))
                    .line_height(line_h)
                    .text_color(color)
                    .child(line.to_string()),
            );
            continue;
        }

        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .w_full()
            .text_size(pal.fs(font_px))
            .line_height(line_h);

        let mut tok_idx = 0usize;
        for part in emoji_parts {
            match part {
                domain::EmojiPart::Emoji { pos } => {
                    if let Some(cell) = request_emoji(&pos, cx) {
                        row = row.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .mx(px(1.0))
                                .size(px(emoji_px))
                                .flex_shrink_0()
                                .child(
                                    img(ImageSource::Render(cell))
                                        .size(px(emoji_px))
                                        .object_fit(ObjectFit::Contain),
                                ),
                        );
                    }
                    tok_idx += 1;
                }
                domain::EmojiPart::Text(seg) => {
                    for piece in split_urls(&seg) {
                        match piece {
                            TextLinkPart::Plain(plain) => {
                                if !plain.is_empty() {
                                    for chunk in plain.split_inclusive(' ') {
                                        row = row.child(
                                            div()
                                                .text_color(color)
                                                .text_size(pal.fs(font_px))
                                                .line_height(line_h)
                                                .child(chunk.to_string()),
                                        );
                                    }
                                }
                            }
                            TextLinkPart::Url(url) => {
                                let url_owned = url.to_string();
                                let link_id = ElementId::Name(SharedString::from(format!(
                                    "rich-link-{seed:x}-{line_idx}-{tok_idx}"
                                )));
                                let link_fg = pal.accent_fg;
                                let link_hover_bg = pal.accent_soft;
                                row = row.child(
                                    div()
                                        .id(link_id)
                                        .px(px(2.0))
                                        .rounded(px(Radius::XS))
                                        .text_color(link_fg)
                                        .text_size(pal.fs(font_px))
                                        .line_height(line_h)
                                        .underline()
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(link_hover_bg))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            crate::features::open_url_or_group_invite(
                                                &url_owned, cx,
                                            );
                                        })
                                        .child(url.to_string()),
                                );
                            }
                        }
                        tok_idx += 1;
                    }
                }
            }
        }

        col = col.child(row);
    }

    col.into_any_element()
}

/// Render single-line preview text (sidebar, pin bar, reply quote) with Zalo emoji sprites.
pub fn render_inline_preview_text(
    text: &str,
    font_px: f32,
    color: Hsla,
    weight: FontWeight,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    let flat: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return div().flex_1().min_w(px(0.0)).into_any_element();
    }
    let parts = AppRegistry::get(cx).tokenize_emoji(&flat);
    let has_emoji = parts
        .iter()
        .any(|p| matches!(p, domain::EmojiPart::Emoji { .. }));
    if !has_emoji {
        return div()
            .flex_1()
            .min_w(px(0.0))
            .text_size(pal.fs(font_px))
            .font_weight(weight)
            .text_color(color)
            .truncate()
            .child(flat)
            .into_any_element();
    }

    let scaled_px = f32::from(pal.fs(font_px));
    let emo_px = (scaled_px + 2.0).round().clamp(14.0, 20.0);
    let mut row = div()
        .flex_1()
        .min_w(px(0.0))
        .overflow_hidden()
        .flex()
        .items_center()
        .whitespace_nowrap()
        .text_size(pal.fs(font_px))
        .font_weight(weight)
        .text_color(color);

    for part in parts {
        match part {
            domain::EmojiPart::Emoji { pos } => {
                if let Some(cell) = request_emoji(&pos, cx) {
                    row = row.child(
                        div()
                            .size(px(emo_px))
                            .mx(px(1.0))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                img(ImageSource::Render(cell))
                                    .size(px(emo_px))
                                    .object_fit(ObjectFit::Contain),
                            ),
                    );
                }
            }
            domain::EmojiPart::Text(seg) => {
                if !seg.is_empty() {
                    row = row.child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_size(pal.fs(font_px))
                            .font_weight(weight)
                            .text_color(color)
                            .child(seg),
                    );
                }
            }
        }
    }

    row.into_any_element()
}
