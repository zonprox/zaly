//! Message reactions and local message starring.

use serde_json::{Value, json};
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};

use super::now_millis;
use crate::context::EngineContext;
use crate::wire_mappers::num_or_str;

/// Send a reaction (`reaction.chat.zalo.me`) and invalidate the cached thread messages.
pub(crate) async fn react(
    ctx: &EngineContext,
    thread_id: &str,
    msg_id: &str,
    cli_msg_id: &str,
    emoji: &str,
) -> Result<(), String> {
    let guard = ctx.session_guard();
    send_reaction(ctx, thread_id, msg_id, cli_msg_id, emoji).await?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    ctx.msg_caches.invalidate_thread_msg_cache(thread_id);
    Ok(())
}

pub(crate) async fn send_reaction(
    ctx: &EngineContext,
    thread_id: &str,
    msg_id: &str,
    cli_msg_id: &str,
    emoji: &str,
) -> Result<Value, String> {
    if thread_id.is_empty() {
        return Err("missing thread_id parameter".to_string());
    }
    if msg_id.is_empty() {
        return Err("missing msg_id parameter".to_string());
    }
    if cli_msg_id.is_empty() {
        return Err("missing cli_msg_id parameter".to_string());
    }
    let (r_icon, r_type) = reaction_code(emoji);
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let imei = proto_ctx.imei.clone().unwrap_or_default();
    let inner_msg = json!({
        "rMsg": [{ "gMsgID": num_or_str(msg_id), "cMsgID": num_or_str(cli_msg_id), "msgType": 1 }],
        "rIcon": r_icon,
        "rType": r_type,
        "source": 6,
    });
    let react_list = vec![json!({
        "message": inner_msg.to_string(),
        "clientId": now_millis(),
    })];
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["reaction"])
        .unwrap_or_else(|| "https://reaction.chat.zalo.me".to_string());
    let (path, payload) = if ctx.is_group(thread_id) {
        (
            "/api/group/reaction",
            json!({"react_list": react_list, "grid": thread_id, "imei": imei}),
        )
    } else {
        (
            "/api/message/reaction",
            json!({"react_list": react_list, "toid": thread_id}),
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
    .map_err(|e| e.to_string())
}

/// Toggle local message star state in SQLite.
pub(crate) fn toggle_star(
    ctx: &EngineContext,
    thread_id: &str,
    ts: i64,
    text: &str,
) -> Result<bool, String> {
    if thread_id.is_empty() {
        return Err("missing thread_id parameter".to_string());
    }
    if text.is_empty() {
        return Err("missing text parameter".to_string());
    }
    ctx.db
        .toggle_starred(thread_id, ts, text)
        .ok_or_else(|| "message not found in local database".to_string())
}

/// Map UI emoji, Zalo emoticon shortcode, or arbitrary Unicode emoji to `(rIcon, rType)`.
pub(crate) fn reaction_code(emoji: &str) -> (&str, i64) {
    let trimmed = emoji.trim();
    if trimmed.is_empty() {
        return ("", 0);
    }
    if let Some((code, r_type)) = zalo_content::reaction::official_reaction_code(trimmed) {
        return (code, r_type);
    }
    match trimmed {
        "❤" | "️❤" | "❤️" => return ("/-heart", 5),
        "👍" => return ("/-strong", 3),
        "👎" => return ("/-weak", 4),
        "😂" => return (":')", 7),
        "😮" => return (":o", 32),
        "😢" | ":-(" | ":- ((" | ":-(((" => return (":-((", 2),
        "😡" => return (":-h", 20),
        "😆" => return (":>", 0),
        "😘" => return (":-*", 8),
        _ => {}
    }
    if trimmed.eq_ignore_ascii_case("/-beer") {
        return ("/-beer", 99);
    }
    if trimmed.eq_ignore_ascii_case("/-coffee") {
        return ("/-coffee", 98);
    }
    if trimmed.eq_ignore_ascii_case("/-cake") {
        return ("/-bd", 126);
    }
    if trimmed.eq_ignore_ascii_case("/-clap") {
        return (":handclap", 46);
    }
    if trimmed.eq_ignore_ascii_case("/-dig") {
        return (":-dig", 42);
    }
    (trimmed, zalo_content::reaction::djb2_like_i32_hash(trimmed))
}
