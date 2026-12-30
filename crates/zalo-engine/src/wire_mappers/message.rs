//! Internal translators for chat messages, message events, previews, hidden/recalled items, and search hits.

use std::collections::{BTreeMap, HashMap};

use serde_json::Value;
use zalo_content::reaction::reaction_emoji;
use zalo_content::rich::rich_from_content;
use zalo_content::rtf::parse_rtf_with_fallback;
use zalo_content::text::{
    E2EE_PLACEHOLDER_VI, is_e2ee_message, looks_like_raw_json, parse_sticker_bracket_code,
};
use zalo_domain::events::DomainEvent;
use zalo_domain::model::message::{
    Attachment, HiddenMsgItem, Message, Reaction, RichBlock, RichMessage, RtfDocument,
};
use zalo_domain::ports::storage::{ModerationMessageRow, StoredHistoryRow, StoredSearchRow};

use super::message_content::{
    compact_raw_for_ram, decode_recalled_envelope, extract_captured_payload, extract_folder_meta,
    extract_mentions, parse_quote_meta,
};
#[cfg(test)]
pub(crate) use super::message_test_helpers::{message_from_row, parse_hidden_msg_item};
use super::sticker::extract_sticker_spec;
use super::{num_of, parse_json_str, sanitize_wire_http_url, sanitize_wire_zalo_https_url, str_of};

pub(super) struct DecodedKindPayload {
    pub(super) text: String,
    pub(super) attachment: Option<Attachment>,
    pub(super) sticker: Option<(i64, i64)>,
    pub(super) rich: Option<RichMessage>,
    pub(super) rtf: Option<RtfDocument>,
}

fn decode_media_attachment(kind: &str, c: &Value, content: &str, text: &str) -> Attachment {
    let thumb = sanitize_wire_http_url(&str_of(c, "thumb"));
    let is_photo = matches!(kind, "chat.photo" | "chat.doodle");
    let params_obj: Option<Value> = match c.get("params") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
        Some(v @ Value::Object(_)) => Some(v.clone()),
        _ => None,
    };
    let pick_http = |v: Option<&Value>, k: &str| -> String {
        v.and_then(|o| o.get(k))
            .and_then(|x| x.as_str())
            .map(sanitize_wire_http_url)
            .unwrap_or_default()
    };
    let mut href = if is_photo {
        let mut best = pick_http(Some(c), "hdUrl");
        for (src, key) in [
            (params_obj.as_ref(), "hd"),
            (params_obj.as_ref(), "hdUrl"),
            (Some(c), "oriUrl"),
            (params_obj.as_ref(), "oriUrl"),
            (Some(c), "rawUrl"),
            (params_obj.as_ref(), "rawUrl"),
        ] {
            if best.is_empty() {
                best = pick_http(src, key);
            }
        }
        if best.is_empty() {
            best = sanitize_wire_http_url(&str_of(c, "href"));
        }
        best
    } else {
        let mut h = sanitize_wire_http_url(&str_of(c, "href"));
        if h.is_empty() {
            h = sanitize_wire_http_url(&str_of(c, "hdUrl"));
        }
        if h.is_empty() {
            h = sanitize_wire_http_url(&str_of(c, "rawUrl"));
        }
        h
    };
    if href.is_empty() {
        href = sanitize_wire_http_url(content);
    }
    let is_gif = kind == "chat.gif";
    let url = if is_gif && href.to_ascii_lowercase().ends_with(".gif") {
        href.clone()
    } else if !thumb.is_empty() {
        thumb.clone()
    } else {
        href.clone()
    };
    let thumb = if is_gif && url.to_ascii_lowercase().ends_with(".gif") {
        url.clone()
    } else {
        thumb
    };
    let raw_title = str_of(c, "title");
    let raw_desc = {
        let d = str_of(c, "description");
        if looks_like_raw_json(&d) {
            String::new()
        } else {
            d
        }
    };
    let caption = [raw_title.as_str(), raw_desc.as_str(), text]
        .into_iter()
        .map(str::trim)
        .find(|s| {
            !s.is_empty()
                && !looks_like_raw_json(s)
                && !matches!(
                    *s,
                    "[Ảnh]" | "[Hình ảnh]" | "[Video]" | "[GIF]" | "[Hình vẽ]" | "[Tin nhắn]"
                )
        })
        .unwrap_or("")
        .to_string();
    Attachment {
        kind: if is_gif {
            "gif".into()
        } else if kind == "chat.video.msg" || kind == "chat.video" {
            "video".into()
        } else {
            "image".into()
        },
        url,
        href: href.clone(),
        thumb: if thumb.is_empty() { href } else { thumb },
        title: if kind == "chat.doodle" {
            String::new()
        } else if !caption.is_empty() {
            caption.clone()
        } else {
            text.to_string()
        },
        size: 0,
        detail: if !caption.is_empty() {
            caption
        } else {
            raw_desc
        },
    }
}

fn decode_file_attachment(kind: &str, c: &Value, text: &str) -> Attachment {
    let params = match c.get("params") {
        Some(Value::String(s)) => parse_json_str(s),
        Some(v @ Value::Object(_)) => v.clone(),
        _ => Value::Null,
    };
    let title = str_of(c, "title");
    let href = sanitize_wire_http_url(&str_of(c, "href"));
    let title = if super::message_content::is_placeholder_file_label(&title) {
        let from_text = text.trim();
        let from_text = if super::message_content::is_placeholder_file_label(from_text) {
            ""
        } else {
            from_text
        };
        let path = href.split(['?', '#']).next().unwrap_or("");
        let from_href = path
            .rsplit('/')
            .find(|s| !s.is_empty() && s.contains('.'))
            .unwrap_or("")
            .to_string();
        if !from_text.is_empty() {
            from_text.to_string()
        } else {
            from_href
        }
    } else {
        title
    };
    let file_desc = {
        let d = str_of(c, "description");
        if looks_like_raw_json(&d) {
            String::new()
        } else {
            d
        }
    };
    Attachment {
        kind: if kind == "chat.video" {
            "video".into()
        } else {
            "file".into()
        },
        url: href.clone(),
        thumb: sanitize_wire_http_url(&str_of(c, "thumb")),
        href,
        title,
        size: num_of(&params, "fileSize"),
        detail: file_desc,
    }
}

fn decode_location_attachment(c: &Value, text: &str) -> Attachment {
    let params = match c.get("params") {
        Some(Value::String(s)) => parse_json_str(s),
        Some(v @ Value::Object(_)) => v.clone(),
        _ => Value::Null,
    };
    let lat = params
        .get("latitude")
        .or_else(|| c.get("latitude"))
        .and_then(|x| x.as_f64().or_else(|| x.as_str()?.trim().parse().ok()));
    let lng = params
        .get("longitude")
        .or_else(|| c.get("longitude"))
        .and_then(|x| x.as_f64().or_else(|| x.as_str()?.trim().parse().ok()));
    let addr = [
        str_of(c, "address"),
        str_of(c, "description"),
        str_of(c, "title"),
        text.to_string(),
    ]
    .into_iter()
    .find(|s| !s.trim().is_empty() && s.trim() != "[Vị trí]" && !looks_like_raw_json(s))
    .unwrap_or_else(|| "Vị trí được chia sẻ".into());
    let (maps_url, coords) = match (lat, lng) {
        (Some(la), Some(lo)) if la.abs() <= 90.0 && lo.abs() <= 180.0 => (
            format!("https://www.google.com/maps/search/?api=1&query={la:.6},{lo:.6}"),
            format!("{la:.5}, {lo:.5}"),
        ),
        _ => (String::new(), String::new()),
    };
    Attachment {
        kind: "location".into(),
        url: maps_url,
        thumb: sanitize_wire_http_url(&str_of(c, "thumb")),
        href: coords.clone(),
        title: addr,
        size: 0,
        detail: coords,
    }
}

fn decode_recommended_attachment(
    kind: &str,
    c: &Value,
    text: &mut String,
    rich: &mut Option<RichMessage>,
) -> Option<Attachment> {
    let action = str_of(c, "action");
    let action_low = action.to_ascii_lowercase();
    let raw_title = str_of(c, "title");
    let params = match c.get("params") {
        Some(Value::String(s)) => parse_json_str(s),
        Some(v @ Value::Object(_)) => v.clone(),
        _ => Value::Null,
    };
    let is_call_msg = action_low.contains("call")
        || raw_title.eq_ignore_ascii_case("sendBubbleMessage")
        || raw_title.eq_ignore_ascii_case("sendGroupCallMessage")
        || (kind == "chat.recommended"
            && (params.get("calltype").is_some()
                || params.get("callType").is_some()
                || params.get("callId").is_some()
                || params.get("call_id").is_some()));
    if is_call_msg {
        let ct = params
            .get("calltype")
            .or_else(|| params.get("callType"))
            .or_else(|| params.get("type"))
            .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse().ok()))
            .unwrap_or(0);
        let is_group_action = action_low.contains("groupcall")
            || raw_title.eq_ignore_ascii_case("sendGroupCallMessage")
            || params.get("groupId").is_some();
        let is_video = matches!(ct, 1 | 3 | 6);
        let base_action = if !action.is_empty() {
            action
        } else if is_group_action {
            "recommened.groupcall".to_string()
        } else {
            "recommened.calltime".to_string()
        };
        let detail = if is_video {
            format!("{base_action}|video")
        } else {
            base_action
        };
        let title = if is_group_action {
            if is_video {
                "Cuộc gọi video nhóm".into()
            } else {
                "Cuộc gọi nhóm".into()
            }
        } else if text.is_empty()
            || text == "[Cuộc gọi]"
            || text == "sendBubbleMessage"
            || text == "sendGroupCallMessage"
        {
            "Cuộc gọi".into()
        } else {
            text.clone()
        };
        *rich = None;
        return Some(Attachment {
            kind: "call".into(),
            url: String::new(),
            thumb: String::new(),
            href: String::new(),
            title,
            size: num_of(&params, "duration"),
            detail,
        });
    }
    if action.eq_ignore_ascii_case("recommened.user")
        || action.eq_ignore_ascii_case("recommend.user")
        || kind == "chat.contact"
        || kind == "chat.vcard"
    {
        let desc_raw = str_of(c, "description");
        let desc_v = parse_json_str(&desc_raw);
        let phone = {
            let p = str_of(&desc_v, "phone");
            if !p.is_empty() {
                p
            } else {
                str_of(&params, "phone")
            }
        };
        let qr = {
            let q = str_of(&desc_v, "qrCodeUrl");
            if !q.is_empty() {
                q
            } else {
                str_of(&params, "qrCodeUrl")
            }
        };
        let caption = {
            let cap = str_of(&desc_v, "caption");
            if !cap.is_empty() {
                cap
            } else {
                str_of(&params, "caption")
            }
        };
        let mut uid = match c.get("params") {
            Some(Value::String(s)) if !looks_like_raw_json(s) => s.trim().to_string(),
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        };
        for cand in [
            str_of(&desc_v, "uid"),
            str_of(&desc_v, "gUid"),
            str_of(&params, "uid"),
            str_of(&params, "gUid"),
        ] {
            if uid.is_empty() || uid == "0" {
                uid = cand;
            }
        }
        let name = {
            let t = str_of(c, "title");
            if t.is_empty() || looks_like_raw_json(&t) {
                "Danh thiếp".into()
            } else {
                t
            }
        };
        if !caption.trim().is_empty() && !looks_like_raw_json(&caption) {
            *text = caption;
        } else if looks_like_raw_json(text)
            || text.trim().starts_with("[Danh thiếp]")
            || text.trim() == "Danh thiếp"
        {
            text.clear();
        }
        *rich = None;
        return Some(Attachment {
            kind: "contact".into(),
            url: sanitize_wire_http_url(&qr),
            thumb: sanitize_wire_http_url(&str_of(c, "thumb")),
            href: uid,
            title: name,
            size: 0,
            detail: phone,
        });
    }
    if action.eq_ignore_ascii_case("zinstant.bankcard") {
        let data_url = sanitize_wire_zalo_https_url(
            params
                .pointer("/pcItem/data_url")
                .or_else(|| params.pointer("/item/data_url"))
                .or_else(|| params.pointer("/bubbleItem/data_url"))
                .and_then(Value::as_str)
                .unwrap_or(""),
        );
        let custom_msg = params
            .pointer("/customMsg/msg")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        *rich = None;
        return Some(Attachment {
            kind: "bank".into(),
            url: data_url,
            thumb: String::new(),
            href: String::new(),
            title: "Tài khoản ngân hàng".into(),
            size: 0,
            detail: custom_msg,
        });
    }
    let thumb = sanitize_wire_http_url(&str_of(c, "thumb"));
    let href = sanitize_wire_http_url(&str_of(c, "href"));
    if href.is_empty() && thumb.is_empty() {
        return None;
    }
    let keep_structured_rich = rich.as_ref().is_some_and(|r| {
        r.blocks.iter().any(|b| matches!(b, RichBlock::Table(_))) || r.cards.len() > 1
    });
    if !keep_structured_rich && kind == "chat.recommended" {
        *rich = None;
    }
    let user_msg_title = str_of(c, "title");
    let media_title = str_of(&params, "mediaTitle");
    let desc = {
        let d = str_of(c, "description");
        if looks_like_raw_json(&d) {
            String::new()
        } else {
            d
        }
    };
    let src_host = str_of(&params, "src");
    if action.eq_ignore_ascii_case("recommened.link")
        && !user_msg_title.is_empty()
        && !looks_like_raw_json(&user_msg_title)
    {
        *text = user_msg_title.clone();
    } else if looks_like_raw_json(text) {
        text.clear();
    }
    let card_title = if !media_title.is_empty() {
        media_title
    } else if !user_msg_title.is_empty()
        && user_msg_title != *text
        && !looks_like_raw_json(&user_msg_title)
    {
        user_msg_title
    } else if !src_host.is_empty() {
        src_host
    } else if !text.is_empty() && !looks_like_raw_json(text) {
        text.clone()
    } else {
        href.clone()
    };
    Some(Attachment {
        kind: "link".into(),
        url: href,
        thumb,
        href: String::new(),
        title: card_title,
        size: 0,
        detail: desc,
    })
}

pub(super) fn decode_kind_payload(
    kind: &str,
    c: &Value,
    content: &str,
    mut text: String,
) -> DecodedKindPayload {
    let rtf = parse_rtf_with_fallback(content, &text);
    let mut rich = if rtf.is_some() {
        None
    } else {
        match kind {
            "chat.webcontent" | "chat.webcontent.v2" | "webchat" | "chat.list.action"
            | "chat.list" | "msginfo.actionlist" | "chat.ecard" | "chat.recommended"
            | "chat.zinstant" | "chat.zns" | "chat.template" | "chat.transaction" | "15" | "24"
            | "52" | "53" | "61" => rich_from_content(kind, content),
            k if k.starts_with("chat.list.")
                || k.starts_with("chat.oa")
                || k.starts_with("oa.") =>
            {
                rich_from_content(kind, content)
            }
            _ if content.contains("zinstantData")
                || content.contains("zinstantMsg")
                || content.contains("bundle_data") =>
            {
                rich_from_content(kind, content)
            }
            _ => None,
        }
    };
    if let Some(r) = rich.as_mut() {
        let trimmed = text.trim();
        let usable = !trimmed.is_empty()
            && !matches!(
                trimmed,
                "[Tin nhắn]" | "[Ảnh]" | "[Hình ảnh]" | "[Tệp]" | "[Sticker]" | "[Video]" | "[GIF]"
            );
        if usable && (r.title.trim().is_empty() || r.title.trim() == "Thẻ Zalo") {
            r.title = trimmed.to_string();
        }
    }

    let mut attachment = None;
    let mut sticker = None;
    match kind {
        "chat.photo" | "chat.doodle" | "chat.gif" | "chat.video.msg" | "chat.video" => {
            attachment = Some(decode_media_attachment(kind, c, content, &text));
        }
        "share.file" | "chat.file" => {
            attachment = Some(decode_file_attachment(kind, c, &text));
        }
        "chat.sticker" | "9" | "36" => {
            let (stk, att) = extract_sticker_spec(c, content, &text);
            sticker = stk;
            if sticker.is_none() {
                attachment = att;
            }
        }
        "" | "webchat" => {
            let bracket =
                parse_sticker_bracket_code(content).or_else(|| parse_sticker_bracket_code(&text));
            if bracket.is_some()
                || ((text.trim().is_empty() || text.trim() == "[Sticker]")
                    && (c.get("catId").is_some()
                        || c.get("cateId").is_some()
                        || c.get("stickerId").is_some()))
            {
                let (stk, att) = extract_sticker_spec(c, content, &text);
                sticker = stk;
                if sticker.is_none() {
                    attachment = att;
                }
            }
        }
        "chat.voice" | "chat.voice.msg" => {
            let href = sanitize_wire_http_url(&str_of(c, "href"));
            attachment = Some(Attachment {
                kind: "voice".into(),
                url: href.clone(),
                thumb: String::new(),
                href,
                title: text.clone(),
                size: num_of(c, "duration").max(num_of(c, "length")),
                detail: String::new(),
            });
        }
        "chat.location" | "chat.location.new" => {
            attachment = Some(decode_location_attachment(c, &text));
        }
        "chat.recommended" | "chat.link" | "chat.webcontent" | "chat.contact" | "chat.vcard" => {
            attachment = decode_recommended_attachment(kind, c, &mut text, &mut rich);
        }
        "chat.undo" => {
            attachment = None;
            sticker = None;
            rich = None;
        }
        _ => {}
    }

    let is_e2ee = kind != "chat.undo"
        && sticker.is_none()
        && attachment.is_none()
        && is_e2ee_message(kind, &text, content);
    let text = if kind == "chat.undo" {
        "Tin nhắn đã được thu hồi".to_string()
    } else if is_e2ee {
        E2EE_PLACEHOLDER_VI.to_string()
    } else {
        text
    };
    let rtf = if kind == "chat.undo" || is_e2ee {
        None
    } else {
        rtf
    };
    DecodedKindPayload {
        text,
        attachment,
        sticker,
        rich,
        rtf,
    }
}

fn parse_reactions_from_map(
    map: &BTreeMap<String, Vec<String>>,
    users: &BTreeMap<String, String>,
) -> Vec<Reaction> {
    let mut reactions = Vec::new();
    for (icon, list) in map {
        let group_uids: Vec<String> = list.iter().filter(|uid| !uid.is_empty()).cloned().collect();
        if group_uids.is_empty() {
            continue;
        }
        let mut per_uid: Vec<(String, usize)> = Vec::new();
        for uid in &group_uids {
            if let Some((_, cnt)) = per_uid.iter_mut().find(|(u, _)| u == uid) {
                *cnt += 1;
            } else {
                per_uid.push((uid.clone(), 1));
            }
        }
        let names: Vec<String> = per_uid
            .iter()
            .map(|(uid, cnt)| {
                let base = users
                    .get(uid)
                    .map(String::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Someone");
                if *cnt > 1 {
                    format!("{base} ×{cnt}")
                } else {
                    base.to_string()
                }
            })
            .collect();
        reactions.push(Reaction {
            icon: icon.clone(),
            emoji: reaction_emoji(icon).to_string(),
            count: group_uids.len(),
            users: names.join(", "),
            uids: group_uids,
        });
    }
    reactions.sort_by_key(|r| std::cmp::Reverse(r.count));
    reactions
}

pub(crate) fn message_from_history_row(row: &StoredHistoryRow) -> Message {
    let kind = row.msg_type.clone();
    let content = row.content.clone();
    let c = parse_json_str(&content);
    let decoded = decode_kind_payload(&kind, &c, &content, row.text.clone());

    let reaction_users: HashMap<String, String> = row
        .reaction_users
        .iter()
        .filter_map(|(uid, name)| {
            let trimmed = name.trim().to_string();
            (!trimmed.is_empty()).then_some((uid.clone(), trimmed))
        })
        .collect();
    let reactions = parse_reactions_from_map(&row.reactions, &row.reaction_users);

    let is_recalled = kind == "chat.undo" || kind == "recall";
    let (recalled_at, recalled_original) = if is_recalled {
        decode_recalled_envelope(&c)
    } else {
        (0, None)
    };
    let mentions = if is_recalled {
        Vec::new()
    } else {
        extract_mentions(&Value::Null, &c)
    };
    let quote = if is_recalled {
        None
    } else {
        parse_quote_meta(&c)
    };
    let folder_meta = if is_recalled {
        None
    } else {
        extract_folder_meta(&kind, &c)
    };
    let raw = compact_raw_for_ram(content, decoded.rich.is_some());

    Message {
        id: if row.msg_id.is_empty() {
            row.cli_msg_id.clone()
        } else {
            row.msg_id.clone()
        },
        cli_id: row.cli_msg_id.clone(),
        text: decoded.text,
        ts: row.ts,
        mine: row.from == "me",
        sender: row.sender.clone(),
        sender_uid: row.sender_uid.clone(),
        kind,
        raw,
        attachment: decoded.attachment,
        quote,
        sticker: decoded.sticker,
        starred: row.starred,
        reactions,
        reaction_users,
        mentions,
        pending: false,
        failed: false,
        rich: decoded.rich,
        rtf: decoded.rtf,
        delivered: row.delivered.unwrap_or(false),
        seen: row.seen.unwrap_or(false),
        hidden: row.hidden,
        recalled: is_recalled,
        recalled_at,
        recalled_original,
        folder_meta,
        ..Default::default()
    }
}

pub(crate) fn parse_reactions_json_value(v: &Value) -> BTreeMap<String, Vec<String>> {
    v.as_object()
        .map(|obj| {
            obj.iter()
                .filter_map(|(icon, list)| {
                    let uids: Vec<String> = list
                        .as_array()?
                        .iter()
                        .filter_map(|u| u.as_str())
                        .filter(|uid| !uid.is_empty())
                        .map(str::to_string)
                        .collect();
                    Some((icon.clone(), uids))
                })
                .collect()
        })
        .unwrap_or_default()
}

pub(crate) fn message_from_event(ev: &DomainEvent) -> Option<Message> {
    let DomainEvent::MessageReceived {
        from_me,
        sender,
        sender_uid,
        text,
        ts,
        msg_type,
        content_raw,
        msg_id,
        cli_msg_id,
        ..
    } = ev
    else {
        return None;
    };
    let row = StoredHistoryRow {
        from: if *from_me { "me".into() } else { "them".into() },
        text: text.clone(),
        sender: sender.clone(),
        sender_uid: sender_uid.clone(),
        ts: *ts,
        msg_type: msg_type.clone(),
        content: content_raw.clone(),
        msg_id: msg_id.clone(),
        cli_msg_id: cli_msg_id.clone(),
        ..Default::default()
    };
    Some(message_from_history_row(&row))
}

fn collapse_preview(s: &str) -> String {
    let t = s.trim();
    if t.chars().count() > 120 {
        t.chars().take(120).collect()
    } else {
        t.to_string()
    }
}

pub(crate) fn preview_text(m: &Message) -> String {
    if m.kind == "chat.undo" || m.kind == "recall" {
        return "Tin nhắn đã được thu hồi".to_string();
    }
    if is_e2ee_message(&m.kind, &m.text, &m.raw) {
        return E2EE_PLACEHOLDER_VI.to_string();
    }
    let t_clean = m.text.trim();
    let label: String = match m.kind.as_str() {
        "chat.undo" => "Tin nhắn đã được thu hồi".to_string(),
        "chat.photo" => {
            if !t_clean.is_empty() && !matches!(t_clean, "[Ảnh]" | "[Hình ảnh]" | "[Tin nhắn]")
            {
                t_clean.chars().take(120).collect()
            } else {
                "[Ảnh]".to_string()
            }
        }
        "chat.gif" => "[GIF]".to_string(),
        "chat.video" | "chat.video.msg" => "[Video]".to_string(),
        "chat.sticker" => "[Sticker]".to_string(),
        "share.file" | "chat.file" => {
            if !t_clean.is_empty() && !matches!(t_clean, "[Tệp]" | "[Tập tin]" | "[Tin nhắn]")
            {
                t_clean.chars().take(120).collect()
            } else if let Some(title) = m
                .attachment
                .as_ref()
                .map(|a| a.title.trim())
                .filter(|s| !s.is_empty())
            {
                title.chars().take(120).collect()
            } else {
                "[Tệp]".to_string()
            }
        }
        "chat.voice" | "chat.voice.msg" => "[Tin nhắn thoại]".to_string(),
        "chat.location" | "chat.location.new" => "[Vị trí]".to_string(),
        "chat.contact" | "chat.vcard" => {
            if let Some(name) = m
                .attachment
                .as_ref()
                .map(|a| a.title.trim())
                .filter(|s| !s.is_empty() && *s != "Danh thiếp" && *s != "[Danh thiếp]")
            {
                format!("[Danh thiếp] {name}")
            } else {
                "[Danh thiếp]".to_string()
            }
        }
        "chat.recommended" => {
            if let Some(a) = m.attachment.as_ref().filter(|a| a.kind == "contact") {
                let name = a.title.trim();
                if !name.is_empty() && name != "Danh thiếp" && name != "[Danh thiếp]" {
                    format!("[Danh thiếp] {name}")
                } else {
                    "[Danh thiếp]".to_string()
                }
            } else if m.raw.contains("recommened.user") || m.raw.contains("recommend.user") {
                "[Danh thiếp]".to_string()
            } else if let Some(a) = m.attachment.as_ref().filter(|a| a.kind == "bank") {
                let d = a.detail.trim();
                if !d.is_empty() && !looks_like_raw_json(d) {
                    format!("[Ngân hàng] {}", d.chars().take(80).collect::<String>())
                } else {
                    "[Tài khoản ngân hàng]".to_string()
                }
            } else if m.raw.contains("zinstant.bankcard") {
                "[Tài khoản ngân hàng]".to_string()
            } else if m.raw.contains("recommened.link")
                || m.attachment.as_ref().is_some_and(|a| a.kind == "link")
            {
                "[Liên kết]".to_string()
            } else if let Some(a) = m.attachment.as_ref().filter(|a| a.kind == "call") {
                let dl = a.detail.to_lowercase();
                let is_video = dl.contains("|video");
                let is_group = dl.contains("groupcall");
                if dl.contains("misscall") {
                    if is_video {
                        "Cuộc gọi video nhỡ".to_string()
                    } else {
                        "Cuộc gọi nhỡ".to_string()
                    }
                } else if is_group {
                    if is_video {
                        "Cuộc gọi video nhóm".to_string()
                    } else {
                        "Cuộc gọi nhóm".to_string()
                    }
                } else if is_video {
                    "Cuộc gọi video".to_string()
                } else {
                    "Cuộc gọi thoại".to_string()
                }
            } else {
                "[Cuộc gọi]".to_string()
            }
        }
        _ => String::new(),
    };
    if !label.is_empty() {
        return label;
    }
    let t = m.text.trim();
    let is_plain_text_kind = m.kind.is_empty() || m.kind == "webchat";
    if !t.is_empty() && t != "[Tin nhắn]" && (is_plain_text_kind || !looks_like_raw_json(t)) {
        return t.chars().take(120).collect();
    }
    if let Some(rich) = &m.rich {
        if !rich.title.trim().is_empty() {
            return collapse_preview(&rich.title);
        }
        if !rich.subtitle.trim().is_empty() {
            return collapse_preview(&rich.subtitle);
        }
        for block in &rich.blocks {
            let t = match block {
                RichBlock::Paragraph(i) | RichBlock::Heading(i) => i.plain(),
                _ => continue,
            };
            if !t.trim().is_empty() {
                return collapse_preview(&t);
            }
        }
    }
    "[Tin nhắn]".to_string()
}

pub(crate) fn format_msg_preview(is_group: bool, m: &Message) -> String {
    let base = preview_text(m);
    let body = base.trim();
    if body.is_empty() {
        return String::new();
    }
    if m.mine {
        if body.starts_with("Bạn:") || body.starts_with("You:") {
            body.to_string()
        } else {
            format!("Bạn: {body}")
        }
    } else if is_group {
        let s = m.sender.trim();
        let is_raw_gid = s.len() == 32
            && s.bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
        let is_raw_uid = s.len() >= 6 && s.bytes().all(|b| b.is_ascii_digit());
        if !s.is_empty() && !is_raw_gid && !is_raw_uid && !body.starts_with(&format!("{s}:")) {
            format!("{s}: {body}")
        } else {
            body.to_string()
        }
    } else {
        body.to_string()
    }
}

pub(crate) fn message_from_search_row(row: StoredSearchRow) -> Message {
    let decoded = decode_kind_payload(&row.msg_type, &Value::Null, "", row.text);
    let reactions_map = parse_reactions_json_value(&parse_json_str(&row.reactions_json));
    let reactions = parse_reactions_from_map(&reactions_map, &BTreeMap::new());
    let id = if row.msg_id.is_empty() {
        row.cli_msg_id.clone()
    } else {
        row.msg_id
    };
    let is_recalled = matches!(row.msg_type.as_str(), "chat.undo" | "recall");
    Message {
        id,
        cli_id: row.cli_msg_id,
        text: decoded.text,
        ts: row.ts,
        mine: row.direction == "me",
        sender: row.sender,
        sender_uid: String::new(),
        kind: row.msg_type,
        raw: String::new(),
        attachment: decoded.attachment,
        quote: None,
        sticker: decoded.sticker,
        starred: false,
        reactions,
        reaction_users: HashMap::new(),
        mentions: Vec::new(),
        pending: false,
        failed: false,
        rich: decoded.rich,
        rtf: decoded.rtf,
        delivered: false,
        seen: false,
        hidden: false,
        recalled: is_recalled,
        recalled_at: 0,
        recalled_original: None,
        ..Default::default()
    }
}

pub(crate) fn hidden_msg_item_from_row(row: ModerationMessageRow) -> Option<HiddenMsgItem> {
    let recalled = row.recalled || row.msg_type == "chat.undo" || row.msg_type == "recall";
    let cap = extract_captured_payload(&row.msg_type, &row.text, &row.content);

    if recalled
        && !row.trashed
        && !row.hidden
        && cap.text.is_empty()
        && cap.file_url.is_empty()
        && cap.media_url.is_empty()
        && cap.orig_type.is_empty()
    {
        return None;
    }

    Some(HiddenMsgItem {
        thread_id: row.thread_id,
        thread_name: row.thread_name,
        msg_id: row.msg_id,
        cli_id: row.cli_msg_id,
        sender: row.sender,
        text: cap.text,
        ts: row.ts,
        mine: row.mine,
        hidden: row.hidden,
        trashed: row.trashed,
        recalled,
        msg_type: row.msg_type,
        orig_type: cap.orig_type,
        file_title: cap.file_title,
        file_url: cap.file_url,
        file_size: cap.file_size,
        media_url: cap.media_url,
        media_thumb: cap.media_thumb,
        media_is_video: cap.media_is_video,
    })
}
