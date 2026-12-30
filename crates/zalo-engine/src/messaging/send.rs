//! Outbound text, quote, mention, RTF styling, typing, forwarding, and cloud saving.

use serde_json::{Value, json};
use zalo_domain::model::media::SentMessageAck;
use zalo_domain::model::message::{MentionSpan, RtfStyleSpan, SendQuote};
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};
use zalo_storage::{CacheMessage, ConversationLastUpdate};

use super::helpers::embed_meta_in_content_typed;
use super::now_millis;
use super::pins::msg_type_num;
#[cfg(test)]
pub(crate) use super::send_forward::forward_message_raw;
pub(crate) use super::send_forward::{forward_many, save_media_to_cloud};
use crate::context::EngineContext;
use crate::wire_mappers::num_or_str;

pub(crate) fn check_zalo_ec(resp: &Value, op: &str) -> Result<(), String> {
    let ec = resp
        .get("error_code")
        .or_else(|| resp.pointer("/data/error_code"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if ec != 0 {
        let msg = resp
            .get("error_message")
            .or_else(|| resp.pointer("/data/error_message"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if msg.is_empty() {
            return Err(format!("{op} failed (error code {ec})"));
        }
        return Err(format!("{op} failed ({ec}): {msg}"));
    }
    Ok(())
}

pub(crate) fn quote_to_wire_value(q: &SendQuote) -> Value {
    let mut obj = json!({
        "fromUid": q.from_uid,
        "ownerId": q.from_uid,
        "owner": q.owner,
        "fromD": q.owner,
        "msgId": q.msg_id,
        "globalMsgId": q.msg_id,
        "cliMsgId": q.cli_id,
        "cliMsgType": q.msg_type,
        "msg": q.msg,
        "ts": q.ts,
    });
    if let Some(a) = q.attach.as_ref() {
        let href = if !a.href.is_empty() { &a.href } else { &a.url };
        let attach = json!({
            "title": a.title,
            "href": href,
            "thumb": a.thumb,
            "description": a.detail,
        })
        .to_string();
        obj["attach"] = Value::String(attach);
    }
    obj
}

pub(crate) fn mentions_to_wire_value(mentions: &[MentionSpan]) -> Option<Value> {
    if mentions.is_empty() {
        return None;
    }
    let arr: Vec<Value> = mentions
        .iter()
        .map(|m| {
            let kind = if m.uid == "-1" { 1 } else { 0 };
            json!({
                "uid": m.uid,
                "pos": m.pos,
                "len": m.len,
                "type": kind,
            })
        })
        .collect();
    Some(Value::Array(arr))
}

pub(crate) fn styles_to_wire_value(styles: &[RtfStyleSpan]) -> Option<Value> {
    if styles.is_empty() {
        return None;
    }
    let arr: Vec<Value> = styles
        .iter()
        .map(|s| {
            json!({
                "start": s.start,
                "len": s.len,
                "st": s.st,
            })
        })
        .collect();
    Some(Value::Array(arr))
}

pub(crate) fn sent_ids(v: &Value) -> (String, String) {
    let val_to_str = |x: &Value| -> String {
        match x {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        }
    };
    let cli = v.get("clientId").map(val_to_str).unwrap_or_default();
    let mid = v
        .get("msgId")
        .or_else(|| v.pointer("/msg/data/msgId"))
        .or_else(|| v.pointer("/msg/msgId"))
        .map(val_to_str)
        .unwrap_or_default();
    (cli, mid)
}

pub(crate) async fn send_text(
    ctx: &EngineContext,
    tid: &str,
    text: &str,
) -> Result<(String, String), String> {
    let v = send_text_with_styles_raw(ctx, tid, text, None, None, None).await?;
    ctx.msg_caches.invalidate_thread_msg_cache(tid);
    Ok(sent_ids(&v))
}

pub(crate) async fn send_text_quote(
    ctx: &EngineContext,
    tid: &str,
    text: &str,
    quote: &SendQuote,
) -> Result<(String, String), String> {
    let q_val = quote_to_wire_value(quote);
    let v = send_text_with_styles_raw(ctx, tid, text, Some(q_val), None, None).await?;
    ctx.msg_caches.invalidate_thread_msg_cache(tid);
    Ok(sent_ids(&v))
}

pub(crate) async fn send_text_styled(
    ctx: &EngineContext,
    tid: &str,
    text: &str,
    quote: Option<&SendQuote>,
    mentions: Option<&[MentionSpan]>,
    styles: &[RtfStyleSpan],
) -> Result<(String, String), String> {
    let q_val = quote.map(quote_to_wire_value);
    let m_val = mentions.and_then(mentions_to_wire_value);
    let s_val = styles_to_wire_value(styles);
    let v = send_text_with_styles_raw(ctx, tid, text, q_val, m_val, s_val).await?;
    ctx.msg_caches.invalidate_thread_msg_cache(tid);
    Ok(sent_ids(&v))
}

pub(crate) async fn send_text_with_styles_raw(
    ctx: &EngineContext,
    thread_id: &str,
    text: &str,
    quote: Option<Value>,
    mentions: Option<Value>,
    styles: Option<Value>,
) -> Result<Value, String> {
    let parts = ctx.session_parts()?;
    let guard = ctx.session_guard_for_uid(Some(parts.uid.clone()));
    let my_uid = parts.uid.clone();
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let secret = parts.secret;
    let cookies = parts.cookies;
    let imei = proto_ctx.imei.clone().unwrap_or_default();
    let is_group = ctx.is_group(thread_id);

    let client_id = now_millis();
    let ttl_ms = ctx.thread_ttl_ms(thread_id);
    let (host_keys, fallback_host, path, mut payload) = build_send_route(
        is_group,
        thread_id,
        text,
        client_id,
        &imei,
        quote.as_ref(),
        mentions.as_ref(),
    );
    if ttl_ms > 0 || payload.get("ttl").is_some() {
        payload["ttl"] = json!(ttl_ms.max(0));
    }
    let text_props_str = styles
        .as_ref()
        .filter(|s| s.as_array().is_some_and(|a| !a.is_empty()))
        .map(|s| json!({ "styles": s, "ver": 0 }).to_string());
    if let Some(tp) = text_props_str.as_ref() {
        payload["textProperties"] = Value::String(tp.clone());
    }
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), host_keys)
        .unwrap_or_else(|| fallback_host.to_string());
    let inner =
        zalo_protocol::http::pc_post(&proto_ctx, &secret, &host, path, &payload, Some(&cookies))
            .await
            .map_err(|e| e.to_string())?;

    let sent_msg_id = inner
        .get("data")
        .and_then(|d| d.get("msgId"))
        .or_else(|| inner.get("msgId"))
        .map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        })
        .unwrap_or_default();
    let server_ts = inner
        .pointer("/data/ts")
        .or_else(|| inner.get("ts"))
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
        })
        .filter(|&t| t > 1_600_000_000_000)
        .inspect(|&t| ctx.calibrate_server_clock(t))
        .unwrap_or_else(|| ctx.server_now_millis());
    let cli_str = client_id.to_string();
    let base_content_val = match (quote.as_ref(), text_props_str.as_ref()) {
        (Some(q), Some(tp)) => Some(json!({
            "action": "rtf",
            "title": text,
            "text": text,
            "params": tp,
            "quote": q
        })),
        (None, Some(tp)) => Some(json!({
            "action": "rtf",
            "title": text,
            "text": text,
            "params": tp
        })),
        (Some(q), None) => Some(json!({ "text": text, "quote": q })),
        (None, None) => None,
    };
    let content_json = match (base_content_val, mentions.as_ref()) {
        (Some(v), m) => embed_meta_in_content_typed("webchat", Some(&v), None, None, m),
        (None, Some(m)) => {
            let text_val = Value::String(text.to_string());
            let embedded =
                embed_meta_in_content_typed("webchat", Some(&text_val), None, None, Some(m));
            if embedded == text {
                String::new()
            } else {
                embedded
            }
        }
        (None, None) => String::new(),
    };
    if ctx.check_session_guard(&guard) {
        ctx.db.cache_message(&CacheMessage {
            thread_id,
            direction: "me",
            sender: "",
            sender_uid: &my_uid,
            text,
            ts: server_ts,
            msg_id: if sent_msg_id.is_empty() {
                None
            } else {
                Some(&sent_msg_id)
            },
            cli_msg_id: Some(&cli_str),
            msg_type: "webchat",
            content: &content_json,
        });
        let is_cloud = !is_group && ctx.is_cloud_thread(thread_id);
        ctx.db.update_conversation_last(ConversationLastUpdate {
            id: thread_id,
            conv_type: if is_group {
                "group"
            } else if is_cloud {
                "cloud"
            } else {
                "user"
            },
            text,
            msg_type: "webchat",
            ts: server_ts,
            msg_id: &sent_msg_id,
            cli_msg_id: &cli_str,
        });
        if !is_group && !is_cloud {
            let _ = ctx.db.mark_stranger_replied(thread_id);
        }
    }
    ctx.clear_typing(thread_id);
    Ok(json!({
        "ok": true,
        "msg": inner,
        "clientId": client_id,
        "msgId": sent_msg_id,
        "ts": server_ts,
    }))
}

pub(crate) async fn send_text_styled_ack(
    ctx: &EngineContext,
    tid: &str,
    text: &str,
    quote: Option<&SendQuote>,
    mentions: Option<&[MentionSpan]>,
    styles: &[RtfStyleSpan],
) -> Result<SentMessageAck, String> {
    let q_val = quote.map(quote_to_wire_value);
    let m_val = mentions.and_then(mentions_to_wire_value);
    let s_val = styles_to_wire_value(styles);
    let resp = send_text_with_styles_raw(ctx, tid, text, q_val, m_val, s_val).await?;
    ctx.msg_caches.invalidate_thread_msg_cache(tid);
    let (cli_id, msg_id) = sent_ids(&resp);
    let ts_ms = resp
        .get("ts")
        .and_then(Value::as_i64)
        .filter(|&t| t > 0)
        .unwrap_or_else(|| ctx.server_now_millis());
    Ok(SentMessageAck {
        cli_id,
        msg_id,
        ts_ms,
    })
}

pub(crate) fn build_contact_card_request(
    is_group: bool,
    thread_id: &str,
    target_uid: &str,
    include_phone: bool,
    client_id: i64,
    imei: &str,
) -> (&'static [&'static str], &'static str, &'static str, Value) {
    let phone_req = i64::from(include_phone);
    if is_group {
        (
            &["group"],
            "https://tt-group-wpa.chat.zalo.me",
            "/api/group/sendfriend",
            json!({
                "grid": thread_id,
                "userId": target_uid,
                "phoneReq": phone_req,
                "clientId": client_id,
                "visibility": 0,
                "ttl": 0,
                "imei": imei,
            }),
        )
    } else {
        (
            &["chat", "chat4"],
            "https://tt-chat4-wpa.chat.zalo.me",
            "/api/message/sendfriend",
            json!({
                "toid": thread_id,
                "userId": target_uid,
                "phoneReq": phone_req,
                "clientId": client_id,
                "ttl": 0,
                "imei": imei,
            }),
        )
    }
}

pub(crate) async fn send_contact_card(
    ctx: &EngineContext,
    thread_id: &str,
    target_uid: &str,
    include_phone: bool,
) -> Result<(String, String), String> {
    let tid = thread_id.trim();
    let target = target_uid.trim();
    if tid.is_empty() {
        return Err("missing target conversation id".to_string());
    }
    if target.is_empty() {
        return Err("missing contact uid".to_string());
    }
    let parts = ctx.session_parts()?;
    let guard = ctx.session_guard_for_uid(Some(parts.uid.clone()));
    let my_uid = parts.uid.clone();
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let secret = parts.secret;
    let cookies = parts.cookies;
    let imei = proto_ctx.imei.clone().unwrap_or_default();
    let is_group = ctx.is_group(tid);

    let profile_opt = crate::social::profile::user_profile(ctx, target).await.ok();
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let card_name = profile_opt
        .as_ref()
        .map(|p| p.name.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| ctx.alias_for_uid(target))
        .unwrap_or_else(|| target.to_string());
    let card_avatar = profile_opt
        .as_ref()
        .map(|p| p.avatar.trim().to_string())
        .unwrap_or_default();
    let card_phone = if include_phone {
        profile_opt
            .as_ref()
            .map(|p| p.phone.trim().to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };

    let client_id = now_millis();
    let (host_keys, fallback_host, path, payload) =
        build_contact_card_request(is_group, tid, target, include_phone, client_id, &imei);
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), host_keys)
        .unwrap_or_else(|| fallback_host.to_string());
    let inner =
        zalo_protocol::http::pc_post(&proto_ctx, &secret, &host, path, &payload, Some(&cookies))
            .await
            .map_err(|e| e.to_string())?;
    check_zalo_ec(&inner, "Send contact card")?;

    let sent_msg_id = inner
        .get("data")
        .and_then(|d| d.get("msgId"))
        .or_else(|| inner.get("msgId"))
        .map(|v| match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        })
        .unwrap_or_default();
    let server_ts = inner
        .pointer("/data/ts")
        .or_else(|| inner.get("ts"))
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
        })
        .filter(|&t| t > 1_600_000_000_000)
        .inspect(|&t| ctx.calibrate_server_clock(t))
        .unwrap_or_else(|| ctx.server_now_millis());
    let cli_str = client_id.to_string();
    let desc_json = if card_phone.is_empty() {
        json!({ "uid": target }).to_string()
    } else {
        json!({ "uid": target, "phone": card_phone }).to_string()
    };
    let content_json = json!({
        "action": "recommened.user",
        "title": card_name,
        "thumb": card_avatar,
        "params": target,
        "description": desc_json,
    })
    .to_string();
    let preview = format!("[Danh thiếp] {card_name}");

    if ctx.check_session_guard(&guard) {
        ctx.db.cache_message(&CacheMessage {
            thread_id: tid,
            direction: "me",
            sender: "",
            sender_uid: &my_uid,
            text: &preview,
            ts: server_ts,
            msg_id: (!sent_msg_id.is_empty()).then_some(sent_msg_id.as_str()),
            cli_msg_id: Some(&cli_str),
            msg_type: "chat.recommended",
            content: &content_json,
        });
        let is_cloud = !is_group && ctx.is_cloud_thread(tid);
        ctx.db.update_conversation_last(ConversationLastUpdate {
            id: tid,
            conv_type: if is_group {
                "group"
            } else if is_cloud {
                "cloud"
            } else {
                "user"
            },
            text: &preview,
            msg_type: "chat.recommended",
            ts: server_ts,
            msg_id: &sent_msg_id,
            cli_msg_id: &cli_str,
        });
        if !is_group && !is_cloud {
            let _ = ctx.db.mark_stranger_replied(tid);
        }
    }
    ctx.msg_caches.invalidate_thread_msg_cache(tid);
    Ok((cli_str, sent_msg_id))
}

pub(crate) async fn typing_start(
    ctx: &EngineContext,
    thread_id: &str,
    hide_typing: bool,
) -> Result<(), String> {
    if hide_typing || ctx.typing_throttled(thread_id) {
        return Ok(());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let imei = proto_ctx.imei.clone().unwrap_or_default();
    let smap = ctx.service_map_value();
    let (host, path, payload) = if ctx.is_group(thread_id) {
        let host = zalo_protocol::http::resolve_host(&smap, &["group"])
            .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
        (
            host,
            "/api/group/typing",
            json!({"grid": thread_id, "imei": imei}),
        )
    } else {
        let host = zalo_protocol::http::resolve_host(&smap, &["chat", "chat4"])
            .unwrap_or_else(|| "https://tt-chat4-wpa.chat.zalo.me".to_string());
        (
            host,
            "/api/message/typing",
            json!({"toid": thread_id, "destType": 3, "imei": imei}),
        )
    };
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        path,
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) async fn typing_stop(
    ctx: &EngineContext,
    thread_id: &str,
    hide_typing: bool,
) -> Result<(), String> {
    if hide_typing {
        return Ok(());
    }
    let _ = ctx.session_parts()?;
    ctx.clear_typing(thread_id);
    Ok(())
}

pub(crate) fn build_send_route(
    is_group: bool,
    thread_id: &str,
    text: &str,
    client_id: i64,
    imei: &str,
    quote: Option<&Value>,
    mentions: Option<&Value>,
) -> (&'static [&'static str], &'static str, &'static str, Value) {
    let valid_quote = quote.filter(|q| !q.is_null());
    let valid_mentions =
        mentions.filter(|m| !m.is_null() && m.as_array().map(|a| !a.is_empty()).unwrap_or(true));

    if let Some(q) = valid_quote {
        let q_owner = q
            .get("fromUid")
            .or_else(|| q.get("qmsgOwner"))
            .or_else(|| q.get("ownerId"))
            .or_else(|| q.get("owner"))
            .and_then(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            })
            .unwrap_or_default();
        let q_msg_id = q
            .get("msgId")
            .or_else(|| q.get("qmsgId"))
            .and_then(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            })
            .unwrap_or_default();
        let q_cli_id = q
            .get("cliMsgId")
            .or_else(|| q.get("qmsgCliId"))
            .and_then(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            })
            .unwrap_or_default();
        let q_ts = q
            .get("ts")
            .or_else(|| q.get("qmsgTs"))
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(0);
        let q_msg = q
            .get("msg")
            .or_else(|| q.get("qmsg"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let q_type = q
            .get("cliMsgType")
            .or_else(|| q.get("qmsgType"))
            .map(|v| {
                v.as_i64()
                    .unwrap_or_else(|| msg_type_num(v.as_str().unwrap_or("webchat")))
            })
            .unwrap_or(1);

        let q_attach = q
            .get("attach")
            .or_else(|| q.get("qmsgAttach"))
            .and_then(|v| {
                v.as_str()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| v.is_object().then(|| v.to_string()))
            });

        if is_group {
            let mut payload = json!({
                "grid": thread_id,
                "message": text,
                "clientId": client_id,
                "language": "vi",
                "qmsgOwner": num_or_str(&q_owner),
                "qmsgId": num_or_str(&q_msg_id),
                "qmsgCliId": num_or_str(&q_cli_id),
                "qmsgType": q_type,
                "qmsgTs": q_ts,
                "qmsg": q_msg,
                "visibility": 0,
                "imei": imei,
            });
            if let Some(att) = q_attach {
                payload["qmsgAttach"] = Value::String(att);
            }
            if let Some(m) = valid_mentions {
                payload["mentionInfo"] = json!(m.to_string());
            }
            return (
                &["group"],
                "https://tt-group-wpa.chat.zalo.me",
                "/api/group/quote",
                payload,
            );
        }
        let q_id_1v1 = if q_msg_id.is_empty() {
            "1"
        } else {
            q_msg_id.as_str()
        };
        let mut payload = json!({
            "toid": thread_id,
            "message": text,
            "clientId": client_id,
            "qmsgOwner": num_or_str(&q_owner),
            "qmsgId": num_or_str(q_id_1v1),
            "qmsgCliId": num_or_str(&q_cli_id),
            "qmsgType": q_type,
            "qmsgTs": q_ts,
            "qmsg": q_msg,
            "imei": imei,
            "ttl": 0,
        });
        if let Some(att) = q_attach {
            payload["qmsgAttach"] = Value::String(att);
        }
        return (
            &["chat", "chat4"],
            "https://tt-chat4-wpa.chat.zalo.me",
            "/api/message/quote",
            payload,
        );
    }

    if is_group {
        if let Some(m) = valid_mentions {
            return (
                &["group"],
                "https://tt-group-wpa.chat.zalo.me",
                "/api/group/mention",
                json!({
                    "grid": thread_id,
                    "message": text,
                    "clientId": client_id,
                    "mentionInfo": m.to_string(),
                    "language": "vi",
                    "visibility": 0,
                    "imei": imei,
                }),
            );
        }
        return (
            &["group"],
            "https://tt-group-wpa.chat.zalo.me",
            "/api/group/sendmsg",
            json!({
                "grid": thread_id,
                "message": text,
                "clientId": client_id,
                "visibility": 0,
                "imei": imei,
            }),
        );
    }

    (
        &["chat", "chat4"],
        "https://tt-chat4-wpa.chat.zalo.me",
        "/api/message/sms",
        build_send_payload(thread_id, text, client_id, imei, None, None),
    )
}

pub(crate) fn build_send_payload(
    thread_id: &str,
    text: &str,
    client_id: i64,
    imei: &str,
    quote: Option<&Value>,
    mentions: Option<&Value>,
) -> Value {
    let mut payload = json!({
        "message": text,
        "clientId": client_id,
        "imei": imei,
        "ttl": 0,
        "toid": thread_id,
    });
    if let Some(q) = quote
        && !q.is_null()
    {
        payload["quote"] = q.clone();
    }
    if let Some(m) = mentions
        && !m.is_null()
    {
        payload["mentions"] = m.clone();
    }
    payload
}
