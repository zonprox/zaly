//! Conversation label tags (`convlabel/get`, `convlabel/update`) backed by instance cache.

use serde_json::{Value, json};
use zalo_domain::model::conversation::{ConvLabel, LabelState};
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};

use crate::context::EngineContext;
use crate::wire_mappers::thread::{default_label_palette, parse_labels_value};

pub(crate) fn cached(ctx: &EngineContext) -> LabelState {
    let Some(uid) = ctx.current_uid().or_else(|| ctx.db.current_owner_uid()) else {
        return LabelState::default();
    };
    ctx.msg_caches
        .labels_for_uid(&uid)
        .unwrap_or_else(|| LabelState {
            version: 0,
            labels: default_label_palette(),
        })
}

pub(crate) async fn refresh(ctx: &EngineContext) -> Result<LabelState, String> {
    let guard = ctx.session_guard();
    let uid = ctx
        .current_uid()
        .ok_or_else(|| "not logged in".to_string())?;
    let raw = get_conversation_labels_raw(ctx).await?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let state = parse_labels_value(&raw);
    ctx.msg_caches.set_labels_for_uid(&uid, state.clone());
    Ok(state)
}

pub(crate) async fn get_conversation_labels_raw(ctx: &EngineContext) -> Result<Value, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["label"])
        .unwrap_or_else(|| "https://tt-label-wpa.chat.zalo.me".to_string());
    let v = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/convlabel/get",
        &json!({"imei": parts.imei}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(v.get("data").cloned().unwrap_or(v))
}

async fn update_raw(ctx: &EngineContext, label_data: &str, version: i64) -> Result<Value, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["label"])
        .unwrap_or_else(|| "https://tt-label-wpa.chat.zalo.me".to_string());
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/convlabel/update",
        &json!({
            "labelData": label_data,
            "version": version,
            "imei": parts.imei,
        }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())
}

pub(crate) async fn toggle_thread_label(
    ctx: &EngineContext,
    tid: &str,
    is_group: bool,
    label_id: i64,
) -> Result<LabelState, String> {
    let guard = ctx.session_guard();
    let mut state = cached(ctx);
    if state.labels.is_empty() {
        state.labels = default_label_palette();
    }
    let prefix = if is_group { "g" } else { "u" };
    let key = format!("{prefix}{tid}");
    let push_key = if is_group {
        format!("g{tid}")
    } else {
        tid.to_string()
    };
    for lb in state.labels.iter_mut() {
        if lb.id == label_id {
            if let Some(pos) = lb.conversations.iter().position(|c| c == tid || c == &key) {
                lb.conversations.remove(pos);
            } else {
                lb.conversations.push(push_key.clone());
            }
        }
    }
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    save(ctx, state.labels).await
}

pub(crate) async fn save(
    ctx: &EngineContext,
    labels: Vec<ConvLabel>,
) -> Result<LabelState, String> {
    let guard = ctx.session_guard();
    let uid = ctx
        .current_uid()
        .ok_or_else(|| "not logged in".to_string())?;
    let mut state = cached(ctx);
    state.labels = labels;
    let arr: Vec<Value> = state
        .labels
        .iter()
        .enumerate()
        .map(|(offset, lb)| {
            json!({
                "id": lb.id,
                "text": lb.text,
                "color": lb.color,
                "offset": offset,
                "conversations": lb.conversations,
            })
        })
        .collect();
    let payload = serde_json::to_string(&arr).unwrap_or_else(|_| "[]".into());
    update_raw(ctx, &payload, state.version).await?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    state.version += 1;
    ctx.msg_caches.set_labels_for_uid(&uid, state.clone());
    Ok(state)
}
