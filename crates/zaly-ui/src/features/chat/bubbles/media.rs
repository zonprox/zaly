//! Single image, GIF, doodle, and video bubble rendering.

use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, AsyncApp, ElementId, FontWeight, Global, ImageSource, MouseButton, ObjectFit,
    SharedString, div, img, px,
};
use zalo_content::preview::{media_dims, media_src, rot_flipped};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zalo_domain::model::media::MediaFailureKind;
use zaly_state::{AppRegistry, actions};

use crate::design::format::{hash_text_seed, is_placeholder_text};
use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{
    clear_gif_hover_frames, failure_kind_of, request_gif_hover_frames, request_image,
    retry_failed_src,
};
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

use super::text::{MentionRichTextProps, render_mention_rich_text};

#[derive(Default)]
struct GifHoverPlaybackGlobal {
    active: Option<GifHoverSession>,
    ticker_running: bool,
}

struct GifHoverSession {
    instance_key: String,
    started_at: Instant,
    delay_ms: u32,
}

impl Global for GifHoverPlaybackGlobal {}

fn start_gif_hover_ticker(cx: &mut App) {
    let g = cx.default_global::<GifHoverPlaybackGlobal>();
    if g.ticker_running {
        return;
    }
    g.ticker_running = true;
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            let (keep_going, wait_ms) = cx.update(|cx| {
                let g = cx.default_global::<GifHoverPlaybackGlobal>();
                let Some(ref sess) = g.active else {
                    g.ticker_running = false;
                    return (false, 80u64);
                };
                // Safety bound so detached hover sessions never spin forever.
                if sess.started_at.elapsed() > Duration::from_secs(45) {
                    g.active = None;
                    g.ticker_running = false;
                    clear_gif_hover_frames(cx);
                    return (false, 80u64);
                }
                (true, (sess.delay_ms.clamp(40, 200)) as u64)
            });
            if !keep_going {
                break;
            }
            cx.background_executor()
                .timer(Duration::from_millis(wait_ms))
                .await;
            let still_active = cx.update(|cx| {
                let active = cx
                    .try_global::<GifHoverPlaybackGlobal>()
                    .is_some_and(|g| g.active.is_some());
                if active && let Some(reg) = AppRegistry::try_get(cx).cloned() {
                    reg.chat.update(cx, |_, cx| cx.notify());
                }
                active
            });
            if !still_active {
                break;
            }
        }
    })
    .detach();
}

fn compute_media_box(
    dims: Option<(u32, u32)>,
    rot: u32,
    has_caption: bool,
    max_bubble_w: f32,
) -> (f32, f32) {
    let (mut w, mut h) = match dims {
        Some((dw, dh)) if dw > 0 && dh > 0 => (dw as f32, dh as f32),
        _ => (340.0, 255.0),
    };
    if rot_flipped(rot) {
        std::mem::swap(&mut w, &mut h);
    }
    let max_w = 380.0f32.min(max_bubble_w).max(180.0);
    // Render portrait/tall images at natural height up to 560px instead of squashing.
    let max_h = if h > w * 1.25 { 560.0f32 } else { 440.0f32 };
    let min_w = (if has_caption { 240.0f32 } else { 140.0f32 }).min(max_w);
    let scale = (max_w / w).min(max_h / h);
    let mut sw = (w * scale).min(max_w);
    let mut sh = (h * scale).min(max_h);
    if sw < min_w {
        let up = min_w / sw.max(1.0);
        sw = min_w;
        sh = (sh * up).min(max_h);
    }
    (
        sw.clamp(min_w, max_w).round(),
        sh.clamp(100.0, max_h).round(),
    )
}

pub(crate) fn standalone_photo_width_hint(
    is_video: bool,
    raw_dims: Option<(u32, u32)>,
    box_w: f32,
    box_h: f32,
    scale_factor: f32,
) -> u32 {
    if is_video {
        return 480;
    }
    let phys_max = (box_w.max(box_h) * scale_factor.max(1.0)).ceil();
    if raw_dims.is_some() && phys_max <= 512.0 {
        512
    } else {
        960
    }
}

pub(super) struct MediaBubbleProps<'a> {
    pub msg: &'a domain::Message,
    pub att: &'a domain::Attachment,
    pub caption: &'a str,
    pub member_index: &'a domain::GroupMemberIndex,
    pub msg_idx: usize,
    pub bubble_max_w: f32,
    pub pal: Palette,
    pub lang: Lang,
    pub font_px: f32,
}

pub(super) fn render_media_bubble(
    props: MediaBubbleProps<'_>,
    window: &mut gpui::Window,
    cx: &mut App,
) -> AnyElement {
    let msg = props.msg;
    let att = props.att;
    let pal = props.pal;
    let lang = props.lang;
    let ms = media_src(&att.kind, &att.thumb, &att.url, &att.href);
    let is_video = att.kind == "video" || ms.video;
    let is_gif = att.kind == "gif";
    let is_doodle = msg.kind == "chat.doodle";
    let thumb_url = if is_video && !ms.poster.is_empty() {
        ms.poster.clone()
    } else if !ms.preview.is_empty() {
        ms.preview.clone()
    } else if !ms.full.is_empty() {
        ms.full.clone()
    } else if !att.thumb.trim().is_empty() {
        att.thumb.trim().to_string()
    } else if !att.url.trim().is_empty() {
        att.url.trim().to_string()
    } else {
        att.href.trim().to_string()
    };
    let full_url = if !ms.full.is_empty() {
        ms.full.clone()
    } else {
        thumb_url.clone()
    };
    let (rot, active_tid) = {
        let reg = AppRegistry::get(cx);
        let ov = reg.overlay.read(cx);
        let mut deg = ov.media_rot_of(&full_url);
        if deg == 0 {
            deg = ov.media_rot_of(&thumb_url);
        }
        let tid = reg.conversation.read(cx).active.clone().unwrap_or_default();
        (deg, tid)
    };
    let has_caption = !props.caption.trim().is_empty() && !is_placeholder_text(props.caption);
    let raw_dims = media_dims(&msg.raw);
    let (box_w, box_h) = compute_media_box(raw_dims, rot, has_caption, props.bubble_max_w);
    let width_hint =
        standalone_photo_width_hint(is_video, raw_dims, box_w, box_h, window.scale_factor());
    let allow_img = thumb_url.starts_with("https://")
        || thumb_url.starts_with("file://")
        || (msg.mine && msg.pending);
    let loaded_img = if allow_img {
        request_image(&thumb_url, width_hint, rot, cx)
    } else {
        None
    };
    let failure_kind = if allow_img && loaded_img.is_none() {
        failure_kind_of(&thumb_url, width_hint, rot, cx)
    } else {
        None
    };
    let natural_dims = loaded_img
        .as_ref()
        .map(|im| {
            let sz = im.size(0);
            (sz.width.0.max(1) as u32, sz.height.0.max(1) as u32)
        })
        .or(raw_dims);
    let is_hd = !is_video
        && !is_gif
        && !is_doodle
        && raw_dims
            .or(natural_dims)
            .is_some_and(|(dw, dh)| dw >= 1200 || dh >= 1200);
    let (w, h) = compute_media_box(natural_dims, rot, has_caption, props.bubble_max_w);
    let seed = hash_text_seed(&format!("{}-{}", msg.id, full_url));
    let gif_instance_key = format!("gif-{seed:x}");
    let gif_src = if full_url.starts_with("https://") || full_url.starts_with("file://") {
        full_url.clone()
    } else {
        thumb_url.clone()
    };
    let is_gif_hovered = is_gif
        && allow_img
        && cx
            .try_global::<GifHoverPlaybackGlobal>()
            .and_then(|g| g.active.as_ref())
            .is_some_and(|s| s.instance_key == gif_instance_key);
    let hover_gif_frame = if is_gif_hovered {
        request_gif_hover_frames(&gif_src, width_hint, cx).and_then(|sf| {
            let count = sf.frames.len();
            if count == 0 {
                return None;
            }
            let delay = sf.delay_ms.max(40);
            let elapsed_ms = if cx.has_global::<GifHoverPlaybackGlobal>() {
                let g = cx.global_mut::<GifHoverPlaybackGlobal>();
                if let Some(ref mut sess) = g.active
                    && sess.instance_key == gif_instance_key
                {
                    sess.delay_ms = delay;
                    sess.started_at.elapsed().as_millis() as u64
                } else {
                    0
                }
            } else {
                0
            };
            let fidx = if count > 1 {
                ((elapsed_ms / delay as u64) as usize) % count
            } else {
                0
            };
            sf.frames.get(fidx).cloned()
        })
    } else {
        None
    };
    let display_img = hover_gif_frame.or(loaded_img);
    let click_full = full_url.clone();
    let click_thumb = thumb_url.clone();
    let click_msg_id = msg.id.clone();
    let click_cli_id = msg.cli_id.clone();

    let r_top = px(13.0);
    let r_bot = if has_caption { px(0.0) } else { px(13.0) };

    let img_body: AnyElement = if let Some(arc_img) = display_img {
        if is_doodle {
            div()
                .w(px(w))
                .h(px(h))
                .p(px(6.0))
                .rounded_tl(r_top)
                .rounded_tr(r_top)
                .rounded_bl(r_bot)
                .rounded_br(r_bot)
                .bg(pal.white())
                .flex()
                .items_center()
                .justify_center()
                .child(
                    img(ImageSource::Render(arc_img))
                        .w_full()
                        .h_full()
                        .object_fit(ObjectFit::Contain),
                )
                .into_any_element()
        } else {
            img(ImageSource::Render(arc_img))
                .w(px(w))
                .h(px(h))
                .rounded_tl(r_top)
                .rounded_tr(r_top)
                .rounded_bl(r_bot)
                .rounded_br(r_bot)
                .object_fit(ObjectFit::Cover)
                .into_any_element()
        }
    } else if failure_kind == Some(MediaFailureKind::Expired) {
        div()
            .w(px(w))
            .h(px(h))
            .rounded_tl(r_top)
            .rounded_tr(r_top)
            .rounded_bl(r_bot)
            .rounded_br(r_bot)
            .bg(pal.surface2)
            .border_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .child(icon(
                if is_video {
                    IconKind::Video
                } else {
                    IconKind::Image
                },
                24.0,
                pal.muted,
            ))
            .child(
                div()
                    .px(px(8.0))
                    .py(px(3.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.amber_alpha(0.16))
                    .border_1()
                    .border_color(pal.amber_alpha(0.32))
                    .text_size(pal.fs(TypeScale::CAPTION))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.amber_fg)
                    .child(t(lang, "Đã hết hạn", "Expired")),
            )
            .into_any_element()
    } else if failure_kind == Some(MediaFailureKind::Transient) {
        let retry_url = thumb_url.clone();
        div()
            .w(px(w))
            .h(px(h))
            .rounded_tl(r_top)
            .rounded_tr(r_top)
            .rounded_bl(r_bot)
            .rounded_br(r_bot)
            .bg(if is_video { pal.stage_bg } else { pal.surface2 })
            .border_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.0))
            .child(icon(
                if is_video {
                    IconKind::Video
                } else {
                    IconKind::Image
                },
                24.0,
                if is_video { pal.stage_muted } else { pal.muted },
            ))
            .child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "media-retry-{seed:x}"
                    ))))
                    .px(px(10.0))
                    .py(px(4.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface3)
                    .border_1()
                    .border_color(pal.border_strong)
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_size(pal.fs(TypeScale::CAPTION))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.text)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.accent_soft))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        retry_failed_src(&retry_url, cx);
                        window.refresh();
                    })
                    .child(icon(IconKind::RotateCw, 12.0, pal.accent_fg))
                    .child(t(lang, "Tải lại", "Retry")),
            )
            .into_any_element()
    } else if is_video {
        div()
            .w(px(w))
            .h(px(h))
            .rounded_tl(r_top)
            .rounded_tr(r_top)
            .rounded_bl(r_bot)
            .rounded_br(r_bot)
            .bg(pal.stage_bg)
            .into_any_element()
    } else {
        div()
            .w(px(w))
            .h(px(h))
            .rounded_tl(r_top)
            .rounded_tr(r_top)
            .rounded_bl(r_bot)
            .rounded_br(r_bot)
            .bg(if is_doodle { pal.white() } else { pal.surface2 })
            .flex()
            .items_center()
            .justify_center()
            .child(icon(IconKind::Image, 24.0, pal.faint))
            .into_any_element()
    };

    let mut stage = div()
        .id(ElementId::Name(SharedString::from(format!(
            "media-{seed:x}"
        ))))
        .relative()
        .w(px(w))
        .h(px(h))
        .rounded_tl(r_top)
        .rounded_tr(r_top)
        .rounded_bl(r_bot)
        .rounded_br(r_bot)
        .overflow_hidden()
        .cursor_pointer()
        .when(is_gif && allow_img, |el| {
            let g_key = gif_instance_key.clone();
            let g_src = gif_src.clone();
            el.on_hover(move |hovered, _, cx| {
                if *hovered {
                    {
                        let g = cx.default_global::<GifHoverPlaybackGlobal>();
                        g.active = Some(GifHoverSession {
                            instance_key: g_key.clone(),
                            started_at: Instant::now(),
                            delay_ms: 80,
                        });
                    }
                    let _ = request_gif_hover_frames(&g_src, width_hint, cx);
                    start_gif_hover_ticker(cx);
                    if let Some(reg) = AppRegistry::try_get(cx).cloned() {
                        reg.chat.update(cx, |_, cx| cx.notify());
                    }
                } else {
                    let mut cleared = false;
                    if cx.has_global::<GifHoverPlaybackGlobal>() {
                        let g = cx.global_mut::<GifHoverPlaybackGlobal>();
                        if g.active.as_ref().is_some_and(|s| s.instance_key == g_key) {
                            g.active = None;
                            cleared = true;
                        }
                    }
                    if cleared {
                        clear_gif_hover_frames(cx);
                        if let Some(reg) = AppRegistry::try_get(cx).cloned() {
                            reg.chat.update(cx, |_, cx| cx.notify());
                        }
                    }
                }
            })
        })
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            actions::media::open_media_lightbox(
                click_full.clone(),
                click_thumb.clone(),
                is_video,
                active_tid.clone(),
                click_msg_id.clone(),
                click_cli_id.clone(),
                cx,
            );
        })
        .child(img_body);

    if is_video {
        if failure_kind.is_none() {
            stage = stage.child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .rounded_tl(r_top)
                    .rounded_tr(r_top)
                    .rounded_bl(r_bot)
                    .rounded_br(r_bot)
                    .bg(pal.black_alpha(0.24))
                    .hover(move |s| s.bg(pal.black_alpha(0.38)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(px(46.0))
                            .rounded_full()
                            .bg(pal.media_badge_bg())
                            .border_1()
                            .border_color(pal.white_alpha(0.38))
                            .shadow_md()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(IconKind::Play, 20.0, pal.white())),
                    ),
            );
        }
        stage = stage.child(
            div()
                .absolute()
                .top(px(8.0))
                .left(px(8.0))
                .px(px(6.0))
                .py(px(2.0))
                .rounded(px(Radius::MENU_ITEM))
                .bg(pal.media_badge_bg())
                .text_size(pal.fs(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.white())
                .child("VIDEO"),
        );
    } else {
        stage = stage.child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom_0()
                .rounded_tl(r_top)
                .rounded_tr(r_top)
                .rounded_bl(r_bot)
                .rounded_br(r_bot)
                .bg(gpui::transparent_black())
                .hover(move |s| s.bg(pal.black_alpha(0.12))),
        );
        if is_gif || is_hd || is_doodle {
            stage = stage.child(
                div()
                    .absolute()
                    .top(px(8.0))
                    .left(px(8.0))
                    .px(px(6.0))
                    .py(px(1.5))
                    .rounded(px(Radius::MENU_ITEM))
                    .bg(pal.media_badge_bg())
                    .text_size(pal.fs(10.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.white())
                    .child(if is_gif {
                        "GIF"
                    } else if is_doodle {
                        t(lang, "Vẽ tay", "Doodle")
                    } else {
                        "HD"
                    }),
            );
        }
    }

    let mut col = div().w(px(w)).flex().flex_col().child(stage);
    if has_caption {
        col = col.child(div().w(px(w)).px(px(12.0)).pt(px(9.0)).pb(px(2.0)).child(
            render_mention_rich_text(
                MentionRichTextProps {
                    text: props.caption,
                    mentions: &msg.mentions,
                    member_index: props.member_index,
                    font_px: props.font_px,
                    max_inner_w: (w - 24.0).max(140.0),
                    color: pal.text,
                    pal,
                    msg_idx: props.msg_idx,
                },
                window,
                cx,
            ),
        ));
    }
    col.into_any_element()
}
