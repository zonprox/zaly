//! Personal tasks / to-do items with SQLite fallback when `board-wpa` migrates to web (`-69`).

use std::collections::HashSet;
use std::sync::atomic::Ordering;

use serde_json::{Value, json};
use zalo_domain::model::productivity::TodoItem;
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};

use crate::context::EngineContext;
use crate::messaging::send::check_zalo_ec;
use crate::wire_mappers::{StrNonEmpty, bool_of, num_of, num_or_str_str, str_of};

pub(crate) async fn list(ctx: &EngineContext) -> Result<Vec<TodoItem>, String> {
    let guard = ctx.session_guard();
    let mut local = ctx.db.list_local_todos();
    let local_ids: HashSet<String> = local.iter().map(|x| x.id.clone()).collect();
    for rem in ctx.db.list_chat_reminder_todos() {
        if !rem.id.is_empty() && !local_ids.contains(&rem.id) {
            local.push(rem.into_todo_item());
        }
    }
    if ctx.board_migrated.load(Ordering::Relaxed) {
        return Ok(local);
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(
        &ctx.service_map_value(),
        &["boards", "board", "group_board"],
    )
    .unwrap_or_else(|| "https://board-wpa.chat.zalo.me".to_string());
    let v = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/board/personal/list",
        &json!({
            "scrollId": "",
            "offset": 0,
            "limit": 50,
            "queries": "{\"role\":\"all\"}",
            "type": 1,
        }),
        Some(&parts.cookies),
    )
    .await;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    match v {
        Ok(resp) if resp.get("error_code").and_then(Value::as_i64).unwrap_or(0) == 0 => {
            let remote = resp
                .pointer("/data/items")
                .or_else(|| resp.get("items"))
                .or_else(|| resp.get("data"))
                .and_then(Value::as_array)
                .map(|arr| parse_visible_remote_todo_items(ctx, arr))
                .unwrap_or_default();
            let mut combined = remote;
            combined.extend(local);
            Ok(combined)
        }
        _ => {
            ctx.board_migrated.store(true, Ordering::Relaxed);
            Ok(local)
        }
    }
}

fn todo_item_linked_thread_id(it: &Value) -> Option<String> {
    if let Some(tid) = str_of(it, "threadId")
        .non_empty()
        .or_else(|| str_of(it, "toUid").non_empty())
    {
        return Some(tid);
    }
    let extra_str = it.get("extra").and_then(Value::as_str)?;
    let extra_val = serde_json::from_str::<Value>(extra_str).ok()?;
    str_of(&extra_val, "toUid")
        .non_empty()
        .or_else(|| str_of(&extra_val, "threadId").non_empty())
}

fn is_thread_hidden_or_locked(ctx: &EngineContext, tid: &str) -> bool {
    ctx.db.is_conversation_hidden(tid).unwrap_or(false)
        || ctx
            .db
            .verify_conversation_pin_status(tid)
            .ok()
            .flatten()
            .is_some()
}

pub(crate) fn parse_visible_remote_todo_items(ctx: &EngineContext, arr: &[Value]) -> Vec<TodoItem> {
    let visible: Vec<Value> = arr
        .iter()
        .filter(|it| {
            todo_item_linked_thread_id(it).is_none_or(|tid| !is_thread_hidden_or_locked(ctx, &tid))
        })
        .cloned()
        .collect();
    parse_todo_items(&visible)
}

pub(crate) fn parse_todo_items(arr: &[Value]) -> Vec<TodoItem> {
    arr.iter()
        .filter_map(|it| {
            let id = num_or_str_str(it.get("id").or_else(|| it.get("taskId")));
            let content = str_of(it, "content")
                .non_empty()
                .or_else(|| str_of(it, "title").non_empty())
                .unwrap_or_default();
            if id.is_empty() && content.is_empty() {
                return None;
            }
            let status = num_of(it, "status");
            Some(TodoItem {
                id,
                content,
                done: status == 2 || bool_of(it, "done"),
                due_ms: num_of(it, "dueDate"),
                created_ms: num_of(it, "createdTime").max(num_of(it, "createTime")),
            })
        })
        .collect()
}

pub(crate) async fn create(
    ctx: &EngineContext,
    content: &str,
    assignees: &[String],
    due_ms: i64,
    thread_id: Option<&str>,
) -> Result<(), String> {
    let guard = ctx.session_guard();
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err("task content cannot be empty".to_string());
    }
    let tid_str = thread_id.unwrap_or("").trim();
    if !tid_str.is_empty() && is_thread_hidden_or_locked(ctx, tid_str) {
        return Err("cannot link task to a hidden or PIN-protected conversation".to_string());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(
        &ctx.service_map_value(),
        &["boards", "board", "group_board"],
    )
    .unwrap_or_else(|| "https://board-wpa.chat.zalo.me".to_string());
    let own_uid = proto_ctx.uid.clone().unwrap_or_default();
    let effective_assignees: Vec<String> = if assignees.is_empty() && !own_uid.is_empty() {
        vec![own_uid]
    } else {
        assignees.to_vec()
    };
    let extra = if !tid_str.is_empty() {
        json!({
            "toUid": tid_str,
            "isGroup": ctx.is_group(tid_str),
        })
        .to_string()
    } else {
        "{}".to_string()
    };
    let payload = json!({
        "content": trimmed,
        "description": "",
        "assignees": serde_json::to_string(&effective_assignees).unwrap_or_else(|_| "[]".into()),
        "watchers": "",
        "dueDate": if due_ms > 0 { due_ms } else { -1 },
        "dateDefaultType": 0,
        "status": 0,
        "src": -1,
        "extra": extra,
        "schedule": Value::Null,
        "imei": parts.imei,
    });
    let resp = zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/board/personal/todo/create",
        &payload,
        Some(&parts.cookies),
    )
    .await;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    match resp {
        Ok(resp) if resp.get("error_code").and_then(Value::as_i64).unwrap_or(0) == 0 => Ok(()),
        _ => ctx
            .db
            .insert_local_todo(trimmed, due_ms, tid_str)
            .map(|_| ()),
    }
}

pub(crate) async fn set_done(ctx: &EngineContext, id: &str, done: bool) -> Result<(), String> {
    let guard = ctx.session_guard();
    if id.starts_with("local-") {
        return ctx.db.todo_toggle_local(id, done);
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(
        &ctx.service_map_value(),
        &["boards", "board", "group_board"],
    )
    .unwrap_or_else(|| "https://board-wpa.chat.zalo.me".to_string());
    let resp = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/board/personal/todo/status",
        &json!({
            "id": id,
            "status": if done { 2 } else { 0 },
            "imei": parts.imei,
        }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    check_zalo_ec(&resp, "update todo status")?;
    Ok(())
}

pub(crate) async fn delete(ctx: &EngineContext, id: &str) -> Result<(), String> {
    let guard = ctx.session_guard();
    if id.starts_with("local-") {
        return ctx.db.todo_delete_local(id);
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(
        &ctx.service_map_value(),
        &["boards", "board", "group_board"],
    )
    .unwrap_or_else(|| "https://board-wpa.chat.zalo.me".to_string());
    let resp = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/board/personal/delete",
        &json!({ "id": id }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    check_zalo_ec(&resp, "delete todo")?;
    Ok(())
}
