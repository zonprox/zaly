//! Anti-Recall message bubble renderer.
//!
//! Displays a clear `"Recalled"` badge alongside the preserved original message content
//! (text, RTF, quotes, stickers, photos, GIFs, videos, voice notes, and files — backed by
//! local vault fallback when CDN links expire). Defaults to showing the original content
//! directly inline per user preference, with an optional privacy toggle to collapse it.

use std::path::Path;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ElementId, FontWeight, ImageSource, MouseButton, ObjectFit, SharedString,
    Window, div, img, px,
};
use zalo_content::preview::media_src;
use zalo_content::text::quote::QuoteInfo;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, LightboxItem, LightboxState, actions, runtime};

use crate::design::format::{
    fmt_size, fmt_time, hash_text_seed, is_placeholder_text, local_offset_for,
};
use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{render_sticker_img_interactive, request_image};
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale, file_ext_badge_color};

use super::meta::{mmss, recalled_orig_text};
use super::quote::render_quote_block;
use super::rich_card::render_rich_card;
use super::rtf::render_rtf_document;
use super::text::render_bubble_rich_text;

pub(super) struct RecalledBubbleProps<'a> {
    pub idx: usize,
    pub msg: &'a domain::Message,
    pub font_px: f32,
    pub max_inner_w: f32,
    pub pal: Palette,
    pub lang: Lang,
}

fn local_file_uri(local_path: &str) -> Option<String> {
    let trimmed = local_path.trim();
    if trimmed.is_empty() || !Path::new(trimmed).is_file() {
        return None;
    }
    Some(format!("file://{trimmed}"))
}

fn render_recalled_attachment(
    idx: usize,
    msg: &domain::Message,
    orig: &domain::RecalledOriginal,
    att: &domain::Attachment,
    max_inner_w: f32,
    pal: Palette,
    lang: Lang,
    cx: &mut App,
) -> AnyElement {
    let seed = hash_text_seed(&format!("rec-att-{}-{}", msg.id, att.url));
    let local_uri = local_file_uri(&orig.local_path);

    match att.kind.as_str() {
        "image" | "gif" | "video" => {
            let ms = media_src(&att.kind, &att.thumb, &att.url, &att.href);
            let is_video = att.kind == "video" || ms.video;
            let is_gif = att.kind == "gif";
            let img_src = if let Some(ref luri) = local_uri {
                luri.clone()
            } else if is_video && !ms.poster.is_empty() {
                ms.poster.clone()
            } else if !ms.preview.is_empty() {
                ms.preview.clone()
            } else if !ms.full.is_empty() {
                ms.full.clone()
            } else if !att.thumb.is_empty() {
                att.thumb.clone()
            } else {
                att.url.clone()
            };
            let full_src = if is_video {
                local_uri
                    .clone()
                    .or_else(|| (!ms.full.is_empty()).then_some(ms.full.clone()))
                    .unwrap_or_else(|| img_src.clone())
            } else {
                local_uri
                    .clone()
                    .or_else(|| (!ms.full.is_empty()).then_some(ms.full.clone()))
                    .unwrap_or_else(|| img_src.clone())
            };
            let loaded = if img_src.starts_with("https://") || img_src.starts_with("file://") {
                request_image(&img_src, 560, 0, cx)
            } else {
                None
            };
            let box_w = max_inner_w.clamp(160.0, 260.0);
            let box_h = if let Some(ref im) = loaded {
                let sz = im.size(0);
                let nw = sz.width.0.max(1) as f32;
                let nh = sz.height.0.max(1) as f32;
                (box_w * nh / nw).clamp(110.0, 240.0).round()
            } else {
                160.0
            };

            let click_full = full_src.clone();
            let click_thumb = img_src.clone();
            let click_local = orig.local_path.clone();
            let active_tid = AppRegistry::get(cx)
                .conversation
                .read(cx)
                .active
                .clone()
                .unwrap_or_default();
            let msg_id = msg.id.clone();
            let cli_id = msg.cli_id.clone();
            let msg_sender = msg.sender.clone();
            let msg_sender_uid = msg.sender_uid.clone();
            let msg_mine = msg.mine;
            let msg_ts = msg.ts;
            let msg_caption = orig.text.clone();

            let mut frame = div()
                .id(ElementId::Name(SharedString::from(format!(
                    "rec-media-{idx}-{seed:x}"
                ))))
                .relative()
                .w(px(box_w))
                .h(px(box_h))
                .rounded(px(Radius::MD))
                .overflow_hidden()
                .bg(if is_video { pal.stage_bg } else { pal.surface2 })
                .border_1()
                .border_color(pal.border)
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    let target_url = if is_video
                        && !click_local.is_empty()
                        && runtime::is_openable_local(&click_local)
                    {
                        format!("file://{click_local}")
                    } else {
                        click_full.clone()
                    };
                    if !target_url.is_empty() {
                        let item = LightboxItem {
                            url: target_url,
                            thumb: click_thumb.clone(),
                            video: is_video,
                            thread_id: active_tid.clone(),
                            msg_id: msg_id.clone(),
                            cli_id: cli_id.clone(),
                            sender: msg_sender.clone(),
                            sender_uid: msg_sender_uid.clone(),
                            mine: msg_mine,
                            ts: msg_ts,
                            caption: msg_caption.clone(),
                        };
                        AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                            o.lightbox = Some(LightboxState {
                                items: vec![item],
                                index: 0,
                            });
                            cx.emit(zaly_state::AppEvent::SyncMediaViewerWindow);
                            cx.notify();
                        });
                    }
                });

            if let Some(arc_img) = loaded {
                frame = frame.child(
                    img(ImageSource::Render(arc_img))
                        .size_full()
                        .object_fit(ObjectFit::Cover),
                );
            } else {
                frame = frame.flex().items_center().justify_center().child(icon(
                    if is_video {
                        IconKind::Video
                    } else {
                        IconKind::Image
                    },
                    26.0,
                    if is_video { pal.stage_muted } else { pal.faint },
                ));
            }

            if is_video {
                frame = frame.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .size(px(40.0))
                                .rounded_full()
                                .bg(pal.black_alpha(0.62))
                                .border_1()
                                .border_color(pal.white_alpha(0.75))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon(IconKind::Play, 18.0, pal.white())),
                        ),
                );
            } else if is_gif {
                frame = frame.child(
                    div()
                        .absolute()
                        .top(px(6.0))
                        .left(px(6.0))
                        .px(px(6.0))
                        .py(px(1.5))
                        .rounded(px(Radius::MENU_ITEM))
                        .bg(pal.stage_glass)
                        .text_size(pal.fs(10.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.stage_text)
                        .child("GIF"),
                );
            }
            frame.into_any_element()
        }
        "voice" => {
            let dur_label = if att.size > 0 {
                mmss(att.size)
            } else {
                "0:00".to_string()
            };
            let local_open = orig.local_path.clone();
            let remote_url = if !att.href.is_empty() {
                att.href.clone()
            } else {
                att.url.clone()
            };
            let has_local = !local_open.is_empty() && runtime::is_openable_local(&local_open);
            let can_play = has_local || !remote_url.is_empty();
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "rec-voice-{idx}-{seed:x}"
                ))))
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(Radius::MD))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .gap(px(8.0))
                .when(can_play, |el| {
                    let lp = local_open.clone();
                    let ru = remote_url.clone();
                    let voice_dur = att.size;
                    el.cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            if !lp.is_empty() && runtime::is_openable_local(&lp) {
                                runtime::open_local(&lp);
                            } else if !ru.is_empty() {
                                actions::media::toggle_voice_playback(
                                    ru.clone(),
                                    String::new(),
                                    voice_dur,
                                    cx,
                                );
                            }
                        })
                })
                .child(
                    div()
                        .size(px(28.0))
                        .rounded_full()
                        .bg(pal.accent_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(IconKind::Play, 13.0, pal.accent_fg)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(pal.fs(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text)
                                .child(t(lang, "Tin nhắn thoại", "Voice message")),
                        )
                        .child(
                            div()
                                .text_size(pal.fs(11.0))
                                .text_color(pal.muted)
                                .child(dur_label),
                        ),
                )
                .into_any_element()
        }
        _ => {
            let fname = if !att.title.trim().is_empty() {
                att.title.trim().to_string()
            } else {
                t(lang, "Tệp đính kèm", "Attachment").to_string()
            };
            let ext = fname
                .rsplit_once('.')
                .map(|(_, e)| e.trim().to_ascii_uppercase())
                .filter(|e| !e.is_empty() && e.len() <= 6)
                .unwrap_or_else(|| "FILE".to_string());
            let badge_bg = file_ext_badge_color(&ext);
            let sz_lbl = fmt_size(att.size);
            let local_open = orig.local_path.clone();
            let remote_url = if !att.href.is_empty() {
                att.href.clone()
            } else {
                att.url.clone()
            };
            let has_local = !local_open.is_empty() && runtime::is_openable_local(&local_open);
            let dl_name = fname.clone();

            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "rec-file-{idx}-{seed:x}"
                ))))
                .w(px(max_inner_w.clamp(190.0, 270.0)))
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(Radius::MD))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .gap(px(9.0))
                .when(has_local || !remote_url.is_empty(), |el| {
                    el.cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            if !local_open.is_empty() && runtime::is_openable_local(&local_open) {
                                if runtime::is_dangerous_executable_ext(Path::new(&local_open)) {
                                    runtime::reveal_in_folder(&local_open);
                                } else {
                                    runtime::open_local(&local_open);
                                }
                            } else if !remote_url.is_empty() {
                                actions::media::download_file_save_as(
                                    remote_url.clone(),
                                    dl_name.clone(),
                                    cx,
                                );
                            }
                        })
                })
                .child(
                    div()
                        .px(px(6.0))
                        .py(px(4.0))
                        .rounded(px(Radius::MENU_ITEM))
                        .bg(badge_bg)
                        .text_size(pal.fs(10.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.white())
                        .flex_shrink_0()
                        .child(ext),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .text_size(pal.fs(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text)
                                .truncate()
                                .child(fname),
                        )
                        .child(
                            div()
                                .text_size(pal.fs(11.0))
                                .text_color(pal.muted)
                                .truncate()
                                .child(if has_local {
                                    if sz_lbl.is_empty() {
                                        t(
                                            lang,
                                            "Đã lưu cục bộ · Bấm để mở",
                                            "Saved locally · Click to open",
                                        )
                                        .to_string()
                                    } else {
                                        format!(
                                            "{sz_lbl} · {}",
                                            t(lang, "Đã lưu cục bộ", "Saved locally")
                                        )
                                    }
                                } else if !sz_lbl.is_empty() {
                                    sz_lbl
                                } else {
                                    t(lang, "Tệp đính kèm", "Attachment").to_string()
                                }),
                        ),
                )
                .into_any_element()
        }
    }
}

pub(super) fn render_recalled_bubble(
    props: RecalledBubbleProps<'_>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let RecalledBubbleProps {
        idx,
        msg,
        font_px,
        max_inner_w,
        pal,
        lang,
    } = props;

    let (anti_recall_enabled, show_inline_default, toggled) = {
        let reg = AppRegistry::get(cx);
        let cfg = &reg.settings.read(cx).shell_settings;
        let key = actions::chat_helpers::msg_key(msg);
        let tog = reg.chat.read(cx).recalled_expanded.contains(&key);
        (cfg.anti_recall_enabled, cfg.anti_recall_show_inline, tog)
    };

    if !anti_recall_enabled {
        return div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .text_size(pal.fs((font_px - 1.0).round().max(12.0)))
            .italic()
            .text_color(pal.muted)
            .child(icon(IconKind::Refresh, 12.5, pal.faint))
            .child(t(lang, "Tin nhắn đã được thu hồi", "Message recalled"))
            .into_any_element();
    }

    let orig_struct = msg.recalled_original.as_deref();
    let fallback_txt = if orig_struct.is_none() {
        recalled_orig_text(msg, lang)
    } else {
        None
    };
    let has_original = orig_struct.is_some() || fallback_txt.is_some();

    // Default (`anti_recall_show_inline = true`): display original directly inline;
    // clicking the pill toggles collapsed/expanded state.
    let show_content = if show_inline_default {
        !toggled
    } else {
        toggled
    };

    let offset = local_offset_for(Some(cx));
    let recalled_badge_text = if msg.recalled_at > 0 {
        let rt = fmt_time(msg.recalled_at, offset);
        if rt.is_empty() {
            t(lang, "Đã thu hồi", "Recalled").to_string()
        } else {
            format!("{} · {rt}", t(lang, "Đã thu hồi", "Recalled"))
        }
    } else {
        t(lang, "Đã thu hồi", "Recalled").to_string()
    };

    let key = actions::chat_helpers::msg_key(msg);
    let seed = hash_text_seed(&key);

    let mut header = div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(4.5))
                .px(px(6.5))
                .py(px(1.5))
                .rounded_full()
                .bg(pal.amber_alpha(if pal.is_dark { 0.18 } else { 0.14 }))
                .border_1()
                .border_color(pal.amber_alpha(0.32))
                .text_size(pal.fs(TypeScale::MICRO))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.amber_fg)
                .child(icon(IconKind::Refresh, 10.5, pal.amber_fg))
                .child(recalled_badge_text),
        );

    if has_original {
        let k = key.clone();
        header = header.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "rec-tog-{seed:x}"
                ))))
                .px(px(6.0))
                .py(px(1.5))
                .rounded(px(Radius::MENU_ITEM))
                .text_size(pal.fs(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.muted)
                .cursor_pointer()
                .hover(move |s| s.bg(pal.hover_subtle).text_color(pal.text))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    AppRegistry::cloned(cx).chat.update(cx, |c, cx| {
                        if !c.recalled_expanded.remove(&k) {
                            c.recalled_expanded.insert(k.clone());
                        }
                        cx.notify();
                    });
                })
                .child(if show_content {
                    t(lang, "Ẩn", "Hide")
                } else {
                    t(lang, "Xem gốc", "View original")
                }),
        );
    }

    let mut wrap = div().flex().flex_col().gap(px(6.0)).child(header);

    if !has_original {
        wrap = wrap.child(
            div()
                .text_size(pal.fs((font_px - 1.0).round().max(12.0)))
                .italic()
                .text_color(pal.muted)
                .child(t(
                    lang,
                    "Tin nhắn đã được thu hồi trước khi đồng bộ về máy",
                    "Message was recalled before syncing to this device",
                )),
        );
        return wrap.into_any_element();
    }

    if !show_content {
        return wrap.into_any_element();
    }

    if let Some(orig) = orig_struct {
        if let Some(q) = orig.quote.as_ref() {
            let qi = QuoteInfo {
                owner: q.owner.clone(),
                owner_id: q.owner_id.clone(),
                msg: q.msg.clone(),
                msg_id: q.msg_id.clone(),
                cli_id: q.cli_id.clone(),
                cli_msg_type: 0,
                ts: q.ts,
            };
            wrap = wrap.child(render_quote_block(qi, msg, max_inner_w, pal, lang, cx));
        }

        if let Some((sid, cat)) = orig.sticker {
            let inst_key = format!("rec-stk-{idx}-{sid}");
            wrap = wrap.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "rec-stk-box-{idx}-{sid}"
                    ))))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        if cat > 0 {
                            actions::picker::open_sticker_pack_preview(cat, cx);
                        }
                    })
                    .child(render_sticker_img_interactive(
                        &inst_key, sid, 116.0, pal, cx,
                    )),
            );
        }

        if let Some(att) = orig.attachment.as_ref() {
            wrap = wrap.child(render_recalled_attachment(
                idx,
                msg,
                orig,
                att,
                max_inner_w,
                pal,
                lang,
                cx,
            ));
        }

        if let Some(rich) = orig.rich.as_ref().filter(|r| r.renderable()) {
            wrap = wrap.child(render_rich_card(msg, rich, pal, window, cx));
        } else if let Some(rtf) = orig.rtf.as_ref().filter(|r| r.is_renderable()) {
            wrap = wrap.child(render_rtf_document(
                rtf,
                font_px,
                max_inner_w,
                pal,
                lang,
                window,
                cx,
            ));
        } else {
            let clean_txt = orig.text.trim();
            let suppress_placeholder = (orig.attachment.is_some() || orig.sticker.is_some())
                && is_placeholder_text(clean_txt);
            if !clean_txt.is_empty() && !suppress_placeholder {
                wrap = wrap.child(render_bubble_rich_text(
                    clean_txt,
                    font_px,
                    max_inner_w.max(140.0),
                    pal.text,
                    pal,
                    window,
                    cx,
                ));
            }
        }
    } else if let Some(orig_txt) = fallback_txt {
        wrap = wrap.child(render_bubble_rich_text(
            &orig_txt,
            font_px,
            max_inner_w.max(140.0),
            pal.text,
            pal,
            window,
            cx,
        ));
    }

    wrap.into_any_element()
}
