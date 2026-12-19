//! Pinned conversation messages (group board & 1-on-1 friendboard).

use serde_json::{Value, json};
use zalo_domain::model::conversation::PinnedItem;
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};

use crate::context::EngineContext;
use crate::wire_mappers::{arr_of, num_of, num_or_str, num_or_str_str, str_of};

const FRIENDBOARD_TOPIC_COLOR: i64 = -14540254;

/// Numeric `CLI_MSG_TYPE_*` codes used by Zalo `qmsgType` and `topic.params`.
pub(crate) fn msg_type_num(msg_type: &str) -> i64 {
    let t = msg_type.trim().to_ascii_lowercase();
    if let Ok(n) = t.parse::<i64>() {
        return n;
    }
    match t.as_str() {
        "" | "text" | "webchat" => 1,
        "chat.voice" => 31,
        "chat.photo" => 32,
        "chat.sticker" => 36,
        "chat.doodle" => 37,
        "chat.recommended" => 38,
        "chat.link" => 40,
        "chat.location.new" | "chat.location" => 43,
        "chat.video.msg" => 44,
        "chat.undo" => 45,
        "share.file" => 46,
        "chat.gif" => 49,
        "chat.webcontent" => 52,
        "chat.webcontent.v2" => 61,
        _ => 1,
    }
}

pub(crate) struct PinRequest<'a> {
    pub thread_id: &'a str,
    pub msg_id: &'a str,
    pub cli_msg_id: &'a str,
    pub sender_uid: &'a str,
    pub sender_name: &'a str,
    pub title: &'a str,
    pub msg_type: &'a str,
    pub emoji: &'a str,
    pub topic_type: i64,
    pub src: i64,
}

fn normalize_topic(t: Value) -> Value {
    let params: Value = match t.get("params") {
        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
        Some(v @ Value::Object(_)) => v.clone(),
        _ => Value::Null,
    };
    json!({
        "topicId": t.get("id").cloned().unwrap_or(Value::Null),
        "topicType": t.get("type").cloned().unwrap_or(Value::Null),
        "msgId": params.get("global_msg_id").cloned().unwrap_or(Value::Null),
        "cliMsgId": params.get("client_msg_id").cloned().unwrap_or(Value::Null),
        "title": params.get("title").cloned().unwrap_or(Value::Null),
        "senderName": params.get("senderName").cloned().unwrap_or(Value::Null),
        "ts": t.get("editTime").or_else(|| t.get("createTime")).cloned().unwrap_or(Value::Null),
    })
}

pub(crate) async fn friendboard_version(
    ctx: &EngineContext,
    thread_id: &str,
) -> Result<i64, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let v = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        "https://friendboard-wpa.chat.zalo.me",
        "/api/friendboard/list",
        &json!({"conversationId": thread_id, "version": 0}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(v.pointer("/data/version")
        .and_then(Value::as_i64)
        .unwrap_or(0))
}

pub(crate) async fn get_pinned(ctx: &EngineContext, thread_id: &str) -> Vec<PinnedItem> {
    let Ok(parts) = ctx.session_parts() else {
        return Vec::new();
    };
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let raw = if ctx.is_group(thread_id) {
        let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group_board"])
            .unwrap_or_else(|| "https://groupboard-wpa.chat.zalo.me".to_string());
        let Ok(v) = zalo_protocol::http::pc_get_with_cookies(
            &proto_ctx,
            &parts.secret,
            &host,
            "/api/board/pin/list",
            &json!({"groupId": thread_id, "boardVersion": 0, "imei": parts.imei}),
            Some(&parts.cookies),
        )
        .await
        else {
            return Vec::new();
        };
        let items = v
            .pointer("/data/items")
            .and_then(|x| x.as_array())
            .cloned()
            .unwrap_or_default();
        json!({"items": items.into_iter().map(normalize_topic).collect::<Vec<_>>()})
    } else {
        let Ok(v) = zalo_protocol::http::pc_get_with_cookies(
            &proto_ctx,
            &parts.secret,
            "https://friendboard-wpa.chat.zalo.me",
            "/api/friendboard/list",
            &json!({"conversationId": thread_id, "version": 0}),
            Some(&parts.cookies),
        )
        .await
        else {
            return Vec::new();
        };
        let items = v
            .pointer("/data/data")
            .and_then(|x| x.as_array())
            .cloned()
            .unwrap_or_default();
        json!({"items": items.into_iter().map(normalize_topic).collect::<Vec<_>>()})
    };

    arr_of(&raw, "items")
        .iter()
        .map(|p| PinnedItem {
            id: {
                let id = num_or_str_str(p.get("topicId"));
                if id.is_empty() {
                    num_or_str_str(p.get("id"))
                } else {
                    id
                }
            },
            msg_id: num_or_str_str(p.get("msgId")),
            cli_id: num_or_str_str(p.get("cliMsgId")),
            title: str_of(p, "title"),
            sender: str_of(p, "senderName"),
            ts: num_of(p, "ts"),
        })
        .filter(|p| !p.title.is_empty() || !p.id.is_empty())
        .collect()
}

pub(crate) async fn pin_message(ctx: &EngineContext, req: PinRequest<'_>) -> Result<(), String> {
    if req.thread_id.is_empty() {
        return Err("missing thread_id parameter".to_string());
    }
    if req.msg_id.is_empty() {
        return Err("missing msg_id parameter".to_string());
    }
    if req.cli_msg_id.is_empty() {
        return Err("missing cli_msg_id parameter".to_string());
    }
    if req.title.is_empty() {
        return Err("missing title parameter".to_string());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let imei = proto_ctx.imei.clone().unwrap_or_default();
    let own_uid = proto_ctx.uid.clone().unwrap_or_default();
    let sender = if req.sender_uid.is_empty() || req.sender_uid == "0" {
        own_uid
    } else {
        req.sender_uid.to_string()
    };
    let emo = if req.emoji.is_empty() {
        "📌"
    } else {
        req.emoji
    };
    let effective_type = if req.msg_type.is_empty() {
        "text"
    } else {
        req.msg_type
    };
    let params = serde_json::to_string(&json!({
        "client_msg_id": req.cli_msg_id,
        "global_msg_id": num_or_str(req.msg_id),
        "senderUid": sender,
        "senderName": req.sender_name,
        "title": req.title,
        "msg_type": msg_type_num(effective_type),
    }))
    .unwrap_or_default();

    if ctx.is_group(req.thread_id) {
        let payload = json!({
            "grid": req.thread_id,
            "type": req.topic_type,
            "color": FRIENDBOARD_TOPIC_COLOR,
            "emoji": emo,
            "startTime": -1,
            "duration": -1,
            "params": params,
            "repeat": 0,
            "src": req.src,
            "imei": imei,
            "pinAct": 1,
        });
        let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group_board"])
            .unwrap_or_else(|| "https://groupboard-wpa.chat.zalo.me".to_string());
        zalo_protocol::http::pc_post(
            &proto_ctx,
            &parts.secret,
            &host,
            "/api/board/topic/createv2",
            &payload,
            Some(&parts.cookies),
        )
        .await
        .map_err(|e| e.to_string())?;
        return Ok(());
    }

    let version = friendboard_version(ctx, req.thread_id).await.unwrap_or(0);
    let payload = json!({
        "conversationId": req.thread_id,
        "topic": {
            "color": FRIENDBOARD_TOPIC_COLOR,
            "duration": -1,
            "emoji": emo,
            "params": params,
            "repeat": 0,
            "startTime": -1,
            "type": req.topic_type,
            "src": req.src,
            "pinAct": 1,
        },
        "version": version,
        "lang": "vi",
    });
    zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        "https://friendboard-wpa.chat.zalo.me",
        "/api/friendboard/create",
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) async fn unpin_message(
    ctx: &EngineContext,
    thread_id: &str,
    topic_id: &str,
    topic_type: i64,
) -> Result<(), String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let ttype = if topic_type > 0 { topic_type } else { 2 };
    if ctx.is_group(thread_id) {
        let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group_board"])
            .unwrap_or_else(|| "https://groupboard-wpa.chat.zalo.me".to_string());
        zalo_protocol::http::pc_get_with_cookies(
            &proto_ctx,
            &parts.secret,
            &host,
            "/api/board/unpinv2",
            &json!({
                "grid": thread_id,
                "topic": { "topicId": topic_id, "topicType": ttype },
                "boardVersion": 0,
                "imei": parts.imei,
            }),
            Some(&parts.cookies),
        )
        .await
        .map_err(|e| e.to_string())?;
        return Ok(());
    }
    let version = friendboard_version(ctx, thread_id).await.unwrap_or(0);
    zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        "https://friendboard-wpa.chat.zalo.me",
        "/api/friendboard/multi_unpin",
        &json!({
            "conversationId": thread_id,
            "topics": [{ "topicId": topic_id, "topicType": ttype }],
            "version": version,
            "lang": "vi",
        }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}
