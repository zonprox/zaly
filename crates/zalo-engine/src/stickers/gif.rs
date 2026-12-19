//! GIF trending, search, and sending via Zalo Giphy proxy endpoints.

use serde_json::json;
use zalo_domain::model::sticker::GifItem;
use zalo_storage::CacheMessage;

use super::{STICKER_HOST, now_millis, sticker_session};
use crate::context::EngineContext;
use crate::wire_mappers::sticker::parse_gif_items;

pub(crate) async fn gif_trending(ctx: &EngineContext) -> Result<Vec<GifItem>, String> {
    let (proto_ctx, secret, cookies, imei) = sticker_session(ctx)?;
    let resp = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &secret,
        STICKER_HOST,
        "/api/message/giphy/trending",
        &json!({ "offset": 0, "limit": 36, "imei": imei }),
        Some(&cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    let data = resp.get("data").cloned().unwrap_or(resp);
    Ok(parse_gif_items(&data))
}

pub(crate) async fn gif_search(ctx: &EngineContext, query: &str) -> Result<Vec<GifItem>, String> {
    if query.trim().is_empty() {
        return gif_trending(ctx).await;
    }
    let (proto_ctx, secret, cookies, _imei) = sticker_session(ctx)?;
    let resp = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &secret,
        STICKER_HOST,
        "/api/message/giphy/search",
        &json!({
            "keyword": query.trim(),
            "offset": 0,
            "limit": 36,
        }),
        Some(&cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    let data = resp.get("data").cloned().unwrap_or(resp);
    Ok(parse_gif_items(&data))
}

pub(crate) async fn send_gif(
    ctx: &EngineContext,
    thread_id: &str,
    gif_url: &str,
    thumb_url: &str,
    width: i64,
    height: i64,
) -> Result<(), String> {
    let guard = ctx.session_guard();
    let (proto_ctx, secret, cookies, imei) = sticker_session(ctx)?;
    let client_id = now_millis();
    let is_group = ctx.is_group(thread_id);
    let w = if width > 0 { width } else { 240 };
    let h = if height > 0 { height } else { 180 };
    let thumb = if thumb_url.is_empty() {
        gif_url
    } else {
        thumb_url
    };
    let mut payload = json!({
        "thumb": thumb,
        "width": w,
        "height": h,
        "msg": "",
        "type": 0,
        "href": gif_url,
        "src": 0,
        "clientId": client_id.to_string(),
        "imei": imei,
    });
    let smap = ctx.service_map_value();
    let host = zalo_protocol::http::resolve_host(&smap, &["file"])
        .unwrap_or_else(|| "https://tt-files-wpa.chat.zalo.me".to_string());
    let path = if is_group {
        payload["grid"] = json!(thread_id);
        payload["visibility"] = json!(0);
        "/api/group/gif"
    } else {
        payload["toid"] = json!(thread_id);
        "/api/message/gif"
    };
    let resp = zalo_protocol::http::pc_post_query(
        &proto_ctx,
        &secret,
        &host,
        path,
        &payload,
        Some(&cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    let code = resp
        .get("error_code")
        .and_then(|v| v.as_i64())
        .unwrap_or(-1);
    if code != 0 {
        return Err(format!("send GIF failed (error {code})"));
    }
    record_sent_gif_if_same_session(
        ctx,
        &guard,
        SentGifRecord {
            thread_id,
            gif_url,
            thumb,
            w,
            h,
            client_id,
        },
    )
}

pub(crate) struct SentGifRecord<'a> {
    pub thread_id: &'a str,
    pub gif_url: &'a str,
    pub thumb: &'a str,
    pub w: i64,
    pub h: i64,
    pub client_id: i64,
}

pub(crate) fn record_sent_gif_if_same_session(
    ctx: &EngineContext,
    guard: &crate::context::SessionGuard,
    rec: SentGifRecord<'_>,
) -> Result<(), String> {
    if !ctx.check_session_guard(guard) {
        return Err("session changed".into());
    }
    let content = json!({
        "href": rec.gif_url,
        "thumb": rec.thumb,
        "params": json!({"width": rec.w, "height": rec.h}).to_string(),
    });
    let content_str = content.to_string();
    ctx.db.cache_message(&CacheMessage {
        thread_id: rec.thread_id,
        direction: "me",
        sender: "",
        sender_uid: "",
        text: "[GIF]",
        ts: rec.client_id,
        msg_id: None,
        cli_msg_id: None,
        msg_type: "chat.gif",
        content: &content_str,
    });
    if !ctx.is_group(rec.thread_id) && ctx.send2me_id().as_deref() != Some(rec.thread_id) {
        let _ = ctx.db.mark_stranger_replied(rec.thread_id);
    }
    ctx.msg_caches.invalidate_thread_msg_cache(rec.thread_id);
    Ok(())
}
