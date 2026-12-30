//! Group & 1-on-1 conversation reminders.

use serde_json::{Value, json};
use zalo_domain::model::productivity::Reminder;
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};

use super::now_millis;
use crate::context::EngineContext;
use crate::wire_mappers::{num_of, num_or_str_str, parse_json_str, str_of};

pub(crate) fn parse_reminders_response(v: &Value) -> Vec<Reminder> {
    let list = v
        .get("data")
        .map(|d| {
            if let Some(a) = d.as_array() {
                a.clone()
            } else {
                d.get("items")
                    .or_else(|| d.get("reminders"))
                    .or_else(|| d.get("data"))
                    .and_then(|x| x.as_array())
                    .cloned()
                    .unwrap_or_default()
            }
        })
        .unwrap_or_default();
    list.iter()
        .map(|r| {
            let params = match r.get("params") {
                Some(Value::String(s)) => parse_json_str(s),
                Some(v @ Value::Object(_)) => v.clone(),
                _ => Value::Null,
            };
            let title = {
                let t = str_of(&params, "title");
                if t.is_empty() {
                    let t2 = str_of(r, "title");
                    if t2.is_empty() {
                        str_of(r, "description")
                    } else {
                        t2
                    }
                } else {
                    t
                }
            };
            Reminder {
                id: {
                    let id = num_or_str_str(r.get("reminderId"));
                    if id.is_empty() {
                        let id = num_or_str_str(r.get("topicId"));
                        if id.is_empty() {
                            num_or_str_str(r.get("id"))
                        } else {
                            id
                        }
                    } else {
                        id
                    }
                },
                title,
                emoji: {
                    let e = str_of(r, "emoji");
                    if e.is_empty() { "⏰".into() } else { e }
                },
                ts: {
                    let t = num_of(r, "startTime");
                    if t > 0 { t } else { num_of(r, "createTime") }
                },
            }
        })
        .filter(|r| !r.id.is_empty() || !r.title.is_empty())
        .collect()
}

pub(crate) async fn list(ctx: &EngineContext, thread_id: &str) -> Vec<Reminder> {
    let Ok(v) = list_raw(ctx, thread_id).await else {
        return Vec::new();
    };
    parse_reminders_response(&v)
}

async fn list_raw(ctx: &EngineContext, thread_id: &str) -> Result<Value, String> {
    if thread_id.is_empty() {
        return Err("missing thread_id parameter".to_string());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let imei = proto_ctx.imei.clone().unwrap_or_default();
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group_board"])
        .unwrap_or_else(|| "https://groupboard-wpa.chat.zalo.me".to_string());
    let (path, payload) = if ctx.is_group(thread_id) {
        (
            "/api/board/listReminder",
            json!({
                "objectData": serde_json::to_string(&json!({
                    "group_id": thread_id, "board_type": 1, "page": 1,
                    "count": 20, "last_id": 0, "last_type": 0,
                }))
                .unwrap_or_default(),
                "imei": imei,
            }),
        )
    } else {
        (
            "/api/board/oneone/list",
            json!({
                "objectData": serde_json::to_string(&json!({
                    "uid": thread_id, "board_type": 1, "page": 1,
                    "count": 20, "last_id": 0, "last_type": 0,
                }))
                .unwrap_or_default(),
            }),
        )
    };
    let resp = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        path,
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    // Group with no reminders yet: Zalo returns `{"error_code":-1,"data":"[]"}`.
    if resp.get("error_code").and_then(Value::as_i64) == Some(-1)
        && resp
            .get("data")
            .map(|d| d.as_str() == Some("[]") || d.as_array().is_some_and(Vec::is_empty))
            .unwrap_or(false)
    {
        return Ok(json!({ "error_code": 0, "data": [] }));
    }
    Ok(resp)
}

pub(crate) async fn create(
    ctx: &EngineContext,
    thread_id: &str,
    title: &str,
    start_ms: i64,
    emoji: &str,
) -> Result<(), String> {
    if thread_id.is_empty() {
        return Err("missing thread_id parameter".to_string());
    }
    if title.is_empty() {
        return Err("missing title parameter".to_string());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let imei = proto_ctx.imei.clone().unwrap_or_default();
    let uid = proto_ctx.uid.clone().unwrap_or_default();
    let start = if start_ms > 0 { start_ms } else { now_millis() };
    let emo = if emoji.is_empty() { "⏰" } else { emoji };
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group_board"])
        .unwrap_or_else(|| "https://groupboard-wpa.chat.zalo.me".to_string());
    let (path, payload) = if ctx.is_group(thread_id) {
        (
            "/api/board/topic/createv2",
            json!({
                "grid": thread_id, "type": 0, "color": -16245706, "emoji": emo,
                "startTime": start, "duration": -1,
                "params": serde_json::to_string(&json!({"title": title})).unwrap_or_default(),
                "repeat": 0, "src": 1, "imei": imei, "pinAct": 0,
            }),
        )
    } else {
        (
            "/api/board/oneone/create",
            json!({
                "objectData": serde_json::to_string(&json!({
                    "toUid": thread_id, "type": 0, "color": -16245706, "emoji": emo,
                    "startTime": start, "duration": -1,
                    "params": { "title": title }, "needPin": false, "repeat": 0,
                    "creatorUid": uid, "src": 1,
                }))
                .unwrap_or_default(),
                "imei": imei,
            }),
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
    .map(|_| ())
    .map_err(|e| e.to_string())
}

pub(crate) async fn remove(
    ctx: &EngineContext,
    thread_id: &str,
    reminder_id: &str,
) -> Result<(), String> {
    if thread_id.is_empty() {
        return Err("missing thread_id parameter".to_string());
    }
    if reminder_id.is_empty() {
        return Err("missing reminder_id parameter".to_string());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let imei = proto_ctx.imei.clone().unwrap_or_default();
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group_board"])
        .unwrap_or_else(|| "https://groupboard-wpa.chat.zalo.me".to_string());
    let (path, payload) = if ctx.is_group(thread_id) {
        (
            "/api/board/topic/remove",
            json!({"grid": thread_id, "topicId": reminder_id, "imei": imei}),
        )
    } else {
        (
            "/api/board/oneone/remove",
            json!({"uid": thread_id, "reminderId": reminder_id}),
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
    .map(|_| ())
    .map_err(|e| e.to_string())
}
