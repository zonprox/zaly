//! Hidden-conversation PIN hashing, lockout verification, and server PIN sync.

use std::time::{SystemTime, UNIX_EPOCH};

use md5::Digest as _;
use serde_json::{Value, json};
use sha2::Sha256;
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};
use zalo_storage::vault::{encode_hex, hash_pin_argon2id, verify_pin_hash};

use super::send::check_zalo_ec;
use crate::context::EngineContext;

fn thread_requires_pin(ctx: &EngineContext, thread_id: &str) -> Result<bool, String> {
    if ctx.db.verify_conversation_pin_status(thread_id)?.is_some() {
        return Ok(true);
    }
    Ok(ctx.db.is_conversation_hidden(thread_id)? && server_hidden_pin_active(ctx))
}

pub(crate) fn server_hidden_pin_active(ctx: &EngineContext) -> bool {
    ctx.db
        .setting("server_hidden_pin_sha256")
        .is_some_and(|s| !s.trim().is_empty())
        && ctx
            .db
            .setting("server_hidden_pin_hash")
            .is_some_and(|s| !s.trim().is_empty())
}

pub(crate) fn clear_server_hidden_pin(ctx: &EngineContext) {
    ctx.db.set_setting("server_hidden_pin_sha256", "");
    ctx.db.set_setting("server_hidden_pin_hash", "");
    ctx.db.set_setting("hidden_pin_failed_attempts", "0");
    ctx.db.set_setting("hidden_pin_lockout_until", "0");
}

pub(crate) fn sync_server_hidden_pin_md5(ctx: &EngineContext, server_pin_md5: &str) {
    let md5_hex = server_pin_md5.trim().to_ascii_lowercase();
    if md5_hex.is_empty() {
        clear_server_hidden_pin(ctx);
        return;
    }
    if md5_hex.len() != 32 || !md5_hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return;
    }
    let uid = ctx
        .current_uid()
        .or_else(|| ctx.db.current_owner_uid())
        .unwrap_or_default();
    let tag = encode_hex(&Sha256::digest(format!("{uid}:{md5_hex}").as_bytes()));
    let prev_tag = ctx
        .db
        .setting("server_hidden_pin_sha256")
        .unwrap_or_default();
    if prev_tag == tag
        && ctx
            .db
            .setting("server_hidden_pin_hash")
            .is_some_and(|s| !s.is_empty())
    {
        return;
    }
    if let Ok((salt, hash)) = hash_pin_argon2id(&md5_hex) {
        ctx.db.set_setting("server_hidden_pin_sha256", &tag);
        ctx.db
            .set_setting("server_hidden_pin_hash", &format!("{salt}\n{hash}"));
        ctx.db.set_setting("hidden_pin_failed_attempts", "0");
        ctx.db.set_setting("hidden_pin_lockout_until", "0");
        if !prev_tag.is_empty() && prev_tag != tag {
            for tid in ctx.db.conversation_pin_ids() {
                if ctx.db.is_conversation_hidden(&tid).unwrap_or(false) {
                    let _ = ctx.db.try_set_conversation_pin(&tid, None);
                }
            }
        }
    }
}

pub(crate) async fn set_hidden(
    ctx: &EngineContext,
    thread_id: &str,
    hidden: bool,
) -> Result<(), String> {
    if !hidden && thread_requires_pin(ctx, thread_id).unwrap_or(true) {
        return Err("PIN verification required to unhide a protected conversation".into());
    }
    set_hidden_inner(ctx, thread_id, hidden).await
}

pub(crate) async fn set_hidden_verified(
    ctx: &EngineContext,
    thread_id: &str,
    hidden: bool,
    pin: Option<&str>,
) -> Result<(), String> {
    if !hidden && thread_requires_pin(ctx, thread_id).unwrap_or(true) {
        let ok = pin.is_some_and(|p| verify_thread_pin(ctx, thread_id, p));
        if !ok {
            return Err("invalid conversation PIN".into());
        }
    }
    set_hidden_inner(ctx, thread_id, hidden).await
}

async fn set_hidden_inner(
    ctx: &EngineContext,
    thread_id: &str,
    hidden: bool,
) -> Result<(), String> {
    let guard = ctx.session_guard();
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["conversation"])
        .unwrap_or_else(|| "https://tt-convers-wpa.chat.zalo.me".to_string());
    let is_group = if ctx.is_group(thread_id) { 1 } else { 0 };
    let list = json!([{ "thread_id": thread_id, "is_group": is_group }]).to_string();
    let payload = if hidden {
        json!({ "add_threads": list, "del_threads": "[]", "imei": parts.imei })
    } else {
        json!({ "add_threads": "[]", "del_threads": list, "imei": parts.imei })
    };
    let r = zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/hiddenconvers/add-remove",
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    check_zalo_ec(&r, "Hide conversation")?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    ctx.db
        .set_conversation_flags(thread_id, Some(hidden), None, None, None);
    Ok(())
}

pub(crate) async fn set_hidden_chat_pin(ctx: &EngineContext, new_pin: &str) -> Result<(), String> {
    let guard = ctx.session_guard();
    let pin = new_pin.trim();
    if pin.len() != 4 || !pin.chars().all(|c| c.is_ascii_digit()) {
        return Err("hidden conversation PIN must be exactly 4 digits".to_string());
    }
    let pin_md5 = encode_hex(&md5::Md5::digest(pin.as_bytes()));
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["conversation"])
        .unwrap_or_else(|| "https://tt-convers-wpa.chat.zalo.me".to_string());
    let resp = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/hiddenconvers/update-pin",
        &json!({ "new_pin": pin_md5, "imei": parts.imei }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    check_zalo_ec(&resp, "Set hidden conversation PIN")?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    sync_server_hidden_pin_md5(ctx, &pin_md5);
    Ok(())
}

pub(crate) async fn get_hidden_conversations(ctx: &EngineContext) -> Result<Value, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["conversation"])
        .unwrap_or_else(|| "https://tt-convers-wpa.chat.zalo.me".to_string());
    let v = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/hiddenconvers/get-all",
        &json!({"imei": parts.imei}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(v.get("data").cloned().unwrap_or(v))
}

pub(crate) fn set_thread_pin(
    ctx: &EngineContext,
    thread_id: &str,
    pin: Option<&str>,
) -> Result<(), String> {
    if thread_requires_pin(ctx, thread_id)? {
        return Err(
            "current PIN verification required to change or remove conversation PIN".into(),
        );
    }
    if let Some(p) = pin.map(str::trim).filter(|p| !p.is_empty())
        && (p.len() != 4 || !p.chars().all(|c| c.is_ascii_digit()))
    {
        return Err("conversation PIN must be exactly 4 digits".to_string());
    }
    ctx.db.try_set_conversation_pin(thread_id, pin)
}

pub(crate) fn set_thread_pin_verified(
    ctx: &EngineContext,
    thread_id: &str,
    current_pin: &str,
    new_pin: Option<&str>,
) -> Result<(), String> {
    if thread_requires_pin(ctx, thread_id)? && !verify_thread_pin(ctx, thread_id, current_pin) {
        return Err("invalid current conversation PIN".to_string());
    }
    if let Some(p) = new_pin.map(str::trim).filter(|p| !p.is_empty())
        && (p.len() != 4 || !p.chars().all(|c| c.is_ascii_digit()))
    {
        return Err("conversation PIN must be exactly 4 digits".to_string());
    }
    ctx.db.try_set_conversation_pin(thread_id, new_pin)
}

pub(crate) fn thread_pin_ids(ctx: &EngineContext) -> Vec<String> {
    ctx.db.conversation_pin_ids()
}

pub(crate) fn verify_thread_pin(ctx: &EngineContext, thread_id: &str, pin: &str) -> bool {
    let guard = ctx.session_guard();
    if thread_id.trim().is_empty() || pin.len() != 4 || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let now_secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let lockout_until = ctx
        .db
        .setting("hidden_pin_lockout_until")
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(0);
    if lockout_until > now_secs {
        return false;
    }

    let (matched, needs_upgrade, has_local_pin) =
        match ctx.db.verify_conversation_pin_status(thread_id) {
            Ok(Some((salt, hash))) => {
                let (m, up) = verify_pin_hash(&salt, &hash, pin);
                (m, up, true)
            }
            Ok(None) => {
                if ctx.db.is_conversation_hidden(thread_id).unwrap_or(false)
                    && let Some(stored) = ctx.db.setting("server_hidden_pin_hash")
                    && let Some((salt, hash)) = stored.split_once('\n')
                {
                    let pin_md5 = encode_hex(&md5::Md5::digest(pin.as_bytes()));
                    let (m, _) = verify_pin_hash(salt, hash, &pin_md5);
                    (m, false, false)
                } else {
                    return false;
                }
            }
            Err(_) => return false,
        };

    if !ctx.check_session_guard(&guard) {
        return false;
    }
    if matched {
        if has_local_pin && needs_upgrade && ctx.db.current_owner_uid().is_some() {
            let _ = ctx.db.try_set_conversation_pin(thread_id, Some(pin));
        }
        ctx.db.set_setting("hidden_pin_failed_attempts", "0");
        ctx.db.set_setting("hidden_pin_lockout_until", "0");
        true
    } else {
        let attempts = ctx
            .db
            .setting("hidden_pin_failed_attempts")
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0)
            .saturating_add(1);
        ctx.db
            .set_setting("hidden_pin_failed_attempts", &attempts.to_string());
        if attempts >= 5 {
            let shift = (attempts - 5).min(4);
            let backoff = (30i64 * (1i64 << shift)).min(300);
            ctx.db.set_setting(
                "hidden_pin_lockout_until",
                &(now_secs + backoff).to_string(),
            );
        }
        false
    }
}

pub(crate) async fn verify_thread_pin_async(ctx: &EngineContext, tid: String, pin: String) -> bool {
    let pin_trimmed = pin.trim();
    if tid.trim().is_empty()
        || pin_trimmed.len() != 4
        || !pin_trimmed.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let guard = ctx.session_guard();
    // Ensure we have the latest server PIN hash before checking hidden conversations so
    // server-side PIN changes or newly hidden mobile threads never fall through unverified.
    let need_server_pin_sync = {
        let ctx_chk = ctx.clone();
        let tid_chk = tid.clone();
        tokio::task::spawn_blocking(move || {
            ctx_chk.db.is_conversation_hidden(&tid_chk).unwrap_or(false)
                && !server_hidden_pin_active(&ctx_chk)
                && ctx_chk
                    .db
                    .verify_conversation_pin_status(&tid_chk)
                    .ok()
                    .flatten()
                    .is_none()
        })
        .await
        .unwrap_or(false)
    };
    if need_server_pin_sync
        && let Ok(v) = get_hidden_conversations(ctx).await
        && ctx.check_session_guard(&guard)
        && let Some(server_pin) = v
            .get("pin")
            .or_else(|| v.pointer("/data/pin"))
            .and_then(Value::as_str)
    {
        sync_server_hidden_pin_md5(ctx, server_pin);
    }
    if !ctx.check_session_guard(&guard) {
        return false;
    }
    let ctx_bg = ctx.clone();
    tokio::task::spawn_blocking(move || verify_thread_pin(&ctx_bg, &tid, &pin))
        .await
        .unwrap_or(false)
}
