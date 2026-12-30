//! Bubble body dispatcher routing each message type to its dedicated renderer.

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, Window, div, px};
use zalo_content::text::bank_card::parse_bank_syntax;
use zalo_content::text::links::extract_first_url;
use zalo_content::text::{is_e2ee_message, looks_like_raw_json};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::AppRegistry;

use crate::design::format::is_placeholder_text;
use crate::design::media_bridge::render_sticker_url_interactive;
use crate::design::theme::Palette;

use super::bank_card::{render_bank_card, render_zinstant_bank_bubble};
use super::call::render_call_bubble;
use super::file::render_file_bubble;
use super::link_preview::{LinkPreviewProps, render_link_preview_card};
use super::media::{MediaBubbleProps, render_media_bubble};
use super::media_album::{PhotoAlbumProps, render_photo_album};
use super::meta::{
    decor_class_of, kind_fallback_text, photo_caption_of_msg, poll_of, sender_avatar_for_msg,
    sticker_url_hint,
};
use super::poll::render_poll_bubble;
use super::recalled::{RecalledBubbleProps, render_recalled_bubble};
use super::rich_card::render_rich_card;
use super::rtf::render_rtf_document;
use super::special::{
    render_contact_bubble, render_e2ee_bubble, render_location_bubble,
    render_unavailable_sticker_bubble,
};
use super::sticker::render_sticker_cluster;
use super::text::{MentionRichTextProps, render_mention_rich_text};
use super::voice::render_voice_bubble;
use crate::features::chat::rows_pairing::split_phone_contact_pair;

pub(super) struct BubbleBodyProps<'a> {
    pub idx: usize,
    pub run: &'a [usize],
    pub msg: &'a domain::Message,
    pub is_group: bool,
    pub font_px: f32,
    pub bubble_max_w: f32,
    pub inner_text_max_w: f32,
    pub thread_av: &'a str,
    pub thread_name: &'a str,
    pub member_index: &'a domain::GroupMemberIndex,
    pub pal: Palette,
    pub lang: Lang,
}

pub(super) fn render_bubble_body(
    props: BubbleBodyProps<'_>,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let idx = props.idx;
    let run = props.run;
    let msg = props.msg;
    let pal = props.pal;
    let lang = props.lang;
    let font_px = props.font_px;
    let bubble_max_w = props.bubble_max_w;
    let inner_text_max_w = props.inner_text_max_w;

    // 1. Recalled message (Anti-Recall inline display)
    if msg.recalled || msg.kind == "recall" || msg.kind == "chat.undo" {
        return render_recalled_bubble(
            RecalledBubbleProps {
                idx,
                msg,
                font_px,
                max_inner_w: inner_text_max_w,
                pal,
                lang,
            },
            window,
            cx,
        );
    }

    // 1b. End-to-end encrypted message (Signal Protocol v3 ciphertext unavailable on this device)
    if msg.sticker.is_none()
        && msg.attachment.is_none()
        && is_e2ee_message(&msg.kind, &msg.text, &msg.raw)
    {
        return render_e2ee_bubble(msg.kind == "chat.sticker", pal, lang, font_px);
    }

    // 2. Sticker / Sticker pack
    if msg.sticker.is_some() {
        return render_sticker_cluster(run, pal, cx);
    }
    if let Some(att) = msg.attachment.as_ref()
        && let Some(surl) = sticker_url_hint(att)
    {
        let tid = AppRegistry::get(cx)
            .conversation
            .read(cx)
            .active
            .clone()
            .unwrap_or_default();
        let mk = if !msg.id.is_empty() {
            msg.id.as_str()
        } else if !msg.cli_id.is_empty() {
            msg.cli_id.as_str()
        } else {
            ""
        };
        let inst_key = format!("chat-url-{tid}-{mk}-{}", msg.ts);
        return render_sticker_url_interactive(&inst_key, &surl, 124.0, pal, cx);
    }
    if (msg.kind == "chat.sticker"
        || (msg.text.trim() == "[Sticker]"
            && msg.attachment.is_none()
            && msg.rich.is_none()
            && msg.rtf.is_none()))
        && msg.sticker.is_none()
    {
        return render_unavailable_sticker_bubble(pal, lang, font_px);
    }

    // 3. Group poll
    if let Some(poll) = poll_of(msg) {
        return render_poll_bubble(poll, msg, bubble_max_w, pal, lang, cx);
    }

    // 4. Rich OA / ZInstant / Webcontent
    if let Some(rich) = msg.rich.as_ref().filter(|r| r.renderable()) {
        return render_rich_card(msg, rich, pal, window, cx);
    }

    // 5. Paired [phone text] + [contact card] or album image cluster
    if run.len() == 2 {
        let pair_msgs = {
            let c = AppRegistry::get(cx).chat.read(cx);
            c.messages
                .get(run[0])
                .cloned()
                .zip(c.messages.get(run[1]).cloned())
        };
        if let Some((ref m0, ref m1)) = pair_msgs
            && let Some((text_msg, contact_msg, contact_att)) = split_phone_contact_pair(m0, m1)
        {
            let text_idx = if std::ptr::eq(text_msg, m0) {
                run[0]
            } else {
                run[1]
            };
            return div()
                .max_w(px(inner_text_max_w))
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(8.0))
                .child(render_mention_rich_text(
                    MentionRichTextProps {
                        text: &text_msg.text,
                        mentions: &text_msg.mentions,
                        member_index: props.member_index,
                        font_px,
                        max_inner_w: inner_text_max_w,
                        color: pal.text,
                        pal,
                        msg_idx: text_idx,
                    },
                    window,
                    cx,
                ))
                .child(div().w_full().h(px(1.0)).bg(pal.border))
                .child(render_contact_bubble(
                    contact_msg,
                    contact_att,
                    pal,
                    lang,
                    cx,
                ))
                .into_any_element();
        }
    }

    if run.len() > 1 {
        let photos: Vec<domain::Message> = {
            let c = AppRegistry::get(cx).chat.read(cx);
            run.iter()
                .filter_map(|&k| c.messages.get(k).cloned())
                .collect()
        };
        if photos.len() > 1 {
            return render_photo_album(
                PhotoAlbumProps {
                    photos: &photos,
                    run,
                    member_index: props.member_index,
                    msg_idx: idx,
                    bubble_max_w,
                    pal,
                    font_px,
                },
                window,
                cx,
            );
        }
    }

    // 6. Attachment
    if let Some(att) = msg.attachment.as_ref() {
        match att.kind.as_str() {
            "image" | "gif" | "video" => {
                let caption = photo_caption_of_msg(msg);
                return render_media_bubble(
                    MediaBubbleProps {
                        msg,
                        att,
                        caption: &caption,
                        member_index: props.member_index,
                        msg_idx: idx,
                        bubble_max_w,
                        pal,
                        lang,
                        font_px,
                    },
                    window,
                    cx,
                );
            }
            "file" => {
                return render_file_bubble(idx, msg, att, inner_text_max_w, pal, lang, cx);
            }
            "voice" => {
                return render_voice_bubble(idx, msg, att, pal, lang, cx);
            }
            "location" => {
                let reg = AppRegistry::get(cx);
                let (sav, sname, _) = sender_avatar_for_msg(
                    reg,
                    msg,
                    props.is_group,
                    props.thread_av,
                    props.thread_name,
                    props.member_index,
                    cx,
                );
                return render_location_bubble(att, &sav, &sname, pal, lang, cx);
            }
            "link" => {
                let target_url = if !att.href.trim().is_empty() {
                    att.href.trim()
                } else {
                    att.url.trim()
                };
                if !target_url.is_empty() {
                    let link_w = 340.0f32.min(inner_text_max_w);
                    let mut col = div()
                        .w(px(link_w))
                        .max_w_full()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .flex()
                        .flex_col()
                        .gap(px(4.0));
                    if !msg.text.trim().is_empty()
                        && !is_placeholder_text(&msg.text)
                        && !looks_like_raw_json(&msg.text)
                    {
                        col = col.child(render_mention_rich_text(
                            MentionRichTextProps {
                                text: &msg.text,
                                mentions: &msg.mentions,
                                member_index: props.member_index,
                                font_px,
                                max_inner_w: link_w,
                                color: pal.text,
                                pal,
                                msg_idx: idx,
                            },
                            window,
                            cx,
                        ));
                    }
                    col = col.child(render_link_preview_card(
                        LinkPreviewProps {
                            url: target_url,
                            fallback_title: Some(&att.title),
                            fallback_desc: Some(&att.detail),
                            fallback_thumb: Some(&att.thumb),
                            pal,
                        },
                        cx,
                    ));
                    return col.into_any_element();
                }
            }
            "contact" => {
                return render_contact_bubble(msg, att, pal, lang, cx);
            }
            "bank" => {
                return render_zinstant_bank_bubble(msg, att, pal, lang, cx);
            }
            "call" => {
                return render_call_bubble(msg, att, props.is_group, pal, lang);
            }
            _ => {}
        }
    }

    // 7. ZStyle / RTF Document
    if let Some(doc) = msg.rtf.as_ref().filter(|d| d.is_renderable()) {
        return render_rtf_document(doc, font_px, inner_text_max_w, pal, lang, window, cx);
    }

    // 8. Plain text + @mentions + Zalo emoji sprites + clickable links + link preview + bank card
    let text = if msg.text.trim().is_empty()
        || (!msg.kind.is_empty() && msg.kind != "webchat" && looks_like_raw_json(&msg.text))
    {
        if msg.kind.is_empty() {
            t(lang, "[Tin nhắn]", "[Message]").to_string()
        } else {
            kind_fallback_text(&msg.kind, lang)
        }
    } else {
        msg.text.clone()
    };

    let decor_active = decor_class_of(&msg.raw).is_some();
    let eff_font_px = if decor_active {
        (font_px + 2.5).min(20.0)
    } else {
        font_px
    };
    let mut col = div()
        .max_w(px(inner_text_max_w))
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(4.0))
        .when(decor_active, |el| el.font_weight(FontWeight::SEMIBOLD));
    col = col.child(render_mention_rich_text(
        MentionRichTextProps {
            text: &text,
            mentions: &msg.mentions,
            member_index: props.member_index,
            font_px: eff_font_px,
            max_inner_w: inner_text_max_w,
            color: pal.text,
            pal,
            msg_idx: idx,
        },
        window,
        cx,
    ));

    if let Some(bank) = parse_bank_syntax(&text) {
        col = col.child(render_bank_card(msg, &bank, pal, lang, cx));
    } else if let Some(first_url) = extract_first_url(&text) {
        col = col.child(render_link_preview_card(
            LinkPreviewProps {
                url: &first_url,
                fallback_title: None,
                fallback_desc: None,
                fallback_thumb: None,
                pal,
            },
            cx,
        ));
    }

    col.into_any_element()
}
