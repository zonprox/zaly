//! Group mutation actions: rename, create, invite/remove members, leave, disperse, links, settings, and avatar upload.

use std::path::PathBuf;
use std::time::Duration;

use serde_json::{Value, json};
use zalo_domain::model::group::{GroupLinkInfo, GroupSettings};
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};

use super::groups::{build_group_setting_params, group_info_raw, setting_flag};
use super::now_millis;
use super::profile::crop_avatar_jpeg;
use super::resolve::{clean_media_url, id_text};
use crate::context::EngineContext;
use crate::messaging::helpers::normalize_group_id;

pub(crate) async fn rename_group(
    ctx: &EngineContext,
    group_id: &str,
    name: &str,
) -> Result<(), String> {
    let guard = ctx.session_guard();
    let group_id = normalize_group_id(group_id);
    let name = name.trim();
    if group_id.is_empty() || name.is_empty() {
        return Err("missing group id or name".to_string());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group"])
        .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
    let payload = json!({ "grid": group_id, "gname": name, "imei": parts.imei });
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/group/updateinfo",
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    ctx.db.remember_group(&group_id, name, "", 0);
    Ok(())
}

pub(crate) async fn create_group(
    ctx: &EngineContext,
    name: &str,
    members: &[String],
) -> Result<String, String> {
    let guard = ctx.session_guard();
    let members: Vec<String> = members
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if members.len() < 2 {
        return Err("select at least 2 members to create a group".into());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group"])
        .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
    let gname = name.trim();
    let member_types: Vec<i64> = vec![-1; members.len()];
    let payload = json!({
        "clientId": now_millis(),
        "gname": gname,
        "gdesc": Value::Null,
        "members": members,
        "memberTypes": member_types,
        "nameChanged": if gname.is_empty() { 0 } else { 1 },
        "createLink": 1,
        "clientLang": "vi",
        "imei": parts.imei,
        "groupType": 1,
    });
    let raw = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/group/create/v2",
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let gid = id_text(raw.pointer("/data/groupId").or_else(|| raw.get("groupId")));
    if !gid.is_empty() {
        let gid = normalize_group_id(&gid);
        ctx.db.merge_group_ids(std::slice::from_ref(&gid));
        ctx.db
            .remember_group(&gid, gname, "", (members.len() + 1) as i64);
        return Ok(gid);
    }
    Ok(gid)
}

pub(crate) async fn group_invite_members(
    ctx: &EngineContext,
    group_id: &str,
    members: &[String],
) -> Result<(), String> {
    let grid = normalize_group_id(group_id);
    let members: Vec<String> = members
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if grid.is_empty() || members.is_empty() {
        return Err("missing group id or members to invite".into());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group"])
        .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
    let member_types: Vec<i64> = vec![-1; members.len()];
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/group/invite/v2",
        &json!({
            "grid": grid,
            "members": members,
            "memberTypes": member_types,
            "imei": parts.imei,
            "clientLang": "vi",
        }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) async fn group_remove_members(
    ctx: &EngineContext,
    group_id: &str,
    members: &[String],
) -> Result<(), String> {
    let grid = normalize_group_id(group_id);
    let members: Vec<String> = members
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if grid.is_empty() || members.is_empty() {
        return Err("missing group id or members".into());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group"])
        .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/group/kickout",
        &json!({
            "grid": grid,
            "members": members,
            "imei": parts.imei,
        }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) async fn group_leave(
    ctx: &EngineContext,
    group_id: &str,
    silent: bool,
) -> Result<(), String> {
    let grid = normalize_group_id(group_id);
    if grid.is_empty() {
        return Err("missing group id".into());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group"])
        .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/group/leave",
        &json!({
            "grids": [grid],
            "imei": parts.imei,
            "silent": if silent { 1 } else { 0 },
            "language": "vi",
        }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) async fn group_disperse(ctx: &EngineContext, group_id: &str) -> Result<(), String> {
    let grid = normalize_group_id(group_id);
    if grid.is_empty() {
        return Err("missing group id".into());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group"])
        .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/group/disperse",
        &json!({
            "grid": grid,
            "imei": parts.imei,
        }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) async fn group_link(
    ctx: &EngineContext,
    group_id: &str,
    action: &str,
) -> Result<String, String> {
    let grid = normalize_group_id(group_id);
    if grid.is_empty() {
        return Err("missing group id".into());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group"])
        .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
    let (path, payload) = match action {
        "new" | "enable" => (
            "/api/group/link/new",
            json!({"grid": grid, "imei": parts.imei}),
        ),
        "disable" => ("/api/group/link/disable", json!({"grid": grid})),
        _ => (
            "/api/group/link/detail",
            json!({"grid": grid, "imei": parts.imei}),
        ),
    };
    let raw = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        path,
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    let link = raw
        .pointer("/data/link")
        .or_else(|| raw.get("link"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Ok(link)
}

/// Fetch public preview metadata for a Zalo group invite link (`https://zalo.me/g/<code>`).
pub(crate) async fn group_link_info(
    ctx: &EngineContext,
    raw_link: &str,
) -> Result<GroupLinkInfo, String> {
    let link = zalo_content::text::extract_zalo_group_invite_link(raw_link)
        .ok_or_else(|| "invalid Zalo group invite link".to_string())?;
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group"])
        .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
    let payload = json!({
        "link": link,
        "avatar_size": 120,
        "member_avatar_size": 120,
        "mpage": 1,
    });
    let raw = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/group/link/ginfo",
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    let ec = raw.get("error_code").and_then(Value::as_i64).unwrap_or(0);
    if ec != 0 {
        let em = raw
            .get("error_message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        return Err(if em.is_empty() {
            format!("group invite link error ({ec})")
        } else {
            em.to_string()
        });
    }
    let data = raw.get("data").unwrap_or(&raw);
    let str_of = |keys: &[&str]| -> String {
        keys.iter()
            .find_map(|k| data.get(*k))
            .map(|v| match v {
                Value::String(s) => s.trim().to_string(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_default()
    };
    let group_id = normalize_group_id(&str_of(&["groupId", "grid", "id"]));
    let name = str_of(&["name", "groupName"]);
    let desc = str_of(&["desc", "description"]);
    let avatar = str_of(&["fullAvt", "avt", "avatar"]);
    let creator_id = str_of(&["creatorId"]);
    let total_member = data
        .get("totalMember")
        .or_else(|| data.get("total"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let require_approval = data
        .pointer("/setting/joinAppr")
        .or_else(|| data.get("joinAppr"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        != 0;
    let mut member_avatars = Vec::new();
    if let Some(arr) = data
        .get("currentMems")
        .or_else(|| data.get("memList"))
        .and_then(Value::as_array)
    {
        for m in arr.iter().take(4) {
            if let Some(av) = m
                .get("avatar")
                .or_else(|| m.get("avt"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                member_avatars.push(av.to_string());
            }
        }
    }
    let already_member = !group_id.is_empty() && ctx.is_group(&group_id);
    Ok(GroupLinkInfo {
        group_id,
        name,
        desc,
        avatar,
        total_member,
        creator_id,
        link,
        already_member,
        require_approval,
        member_avatars,
    })
}

/// Join a Zalo group directly via its canonical invite link (`https://zalo.me/g/<code>`).
pub(crate) async fn join_group_by_link(
    ctx: &EngineContext,
    raw_link: &str,
) -> Result<String, String> {
    let link = zalo_content::text::extract_zalo_group_invite_link(raw_link)
        .ok_or_else(|| "invalid Zalo group invite link".to_string())?;
    let guard = ctx.session_guard();
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group"])
        .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
    let payload = json!({
        "link": link,
        "clientLang": "vi",
    });
    let raw = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/group/link/join",
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    let ec = raw.get("error_code").and_then(Value::as_i64).unwrap_or(0);
    let data = raw.get("data").unwrap_or(&raw);
    let gid = ["groupId", "grid", "id"]
        .iter()
        .find_map(|k| data.get(*k))
        .map(|v| match v {
            Value::String(s) => s.trim().to_string(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        })
        .map(|s| normalize_group_id(&s))
        .unwrap_or_default();
    if ec != 0 && ec != 178 && ec != 240 {
        let em = raw
            .get("error_message")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        return Err(if em.is_empty() {
            format!("join group failed ({ec})")
        } else {
            em.to_string()
        });
    }
    if ctx.check_session_guard(&guard) && !gid.is_empty() {
        ctx.db.merge_group_ids(std::slice::from_ref(&gid));
    }
    Ok(gid)
}

pub(crate) fn group_settings_to_patch(s: &GroupSettings) -> Value {
    json!({
        "blockName": s.block_name,
        "signAdminMsg": s.sign_admin_msg,
        "setTopicOnly": s.set_topic_only,
        "enableMsgHistory": s.enable_msg_history,
        "lockCreatePost": s.lock_create_post,
        "lockCreatePoll": s.lock_create_poll,
        "lockSendMsg": s.lock_send_msg,
        "joinAppr": s.join_appr,
        "addMemberOnly": s.add_member_only,
    })
}

pub(crate) async fn update_group_settings_patch(
    ctx: &EngineContext,
    group_id: &str,
    patch: &Value,
) -> Result<(), String> {
    let grid = normalize_group_id(group_id);
    if grid.is_empty() {
        return Err("missing group id".into());
    }
    if patch.get("enableLink").is_some() {
        let on = setting_flag(patch, "enableLink");
        group_link(ctx, &grid, if on { "enable" } else { "disable" }).await?;
    }

    const SETTING_KEYS: &[&str] = &[
        "blockName",
        "signAdminMsg",
        "addMemberOnly",
        "setTopicOnly",
        "enableMsgHistory",
        "lockCreatePost",
        "lockCreatePoll",
        "joinAppr",
        "lockSendMsg",
        "bannFeature",
        "dirtyMedia",
        "banDuration",
    ];
    let has_setting_patch = SETTING_KEYS.iter().any(|k| patch.get(*k).is_some());
    if !has_setting_patch {
        return Ok(());
    }

    let has_all_keys = SETTING_KEYS.iter().all(|k| patch.get(*k).is_some());
    let current = if has_all_keys {
        Value::Null
    } else {
        let info = group_info_raw(ctx, &grid).await?;
        info.get("setting").cloned().unwrap_or(Value::Null)
    };
    let params = build_group_setting_params(&grid, &current, patch);

    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["group"])
        .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
    let raw = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/group/setting/update",
        &params,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    let ec = raw.get("error_code").and_then(Value::as_i64).unwrap_or(0);
    if ec != 0 {
        let msg = raw
            .get("error_message")
            .and_then(Value::as_str)
            .unwrap_or("unable to update group settings");
        return Err(format!("{msg} (code {ec})"));
    }
    Ok(())
}

pub(crate) async fn upload_group_avatar(
    ctx: &EngineContext,
    gid: &str,
    path: &str,
) -> Result<String, String> {
    let p = PathBuf::from(path);
    let (jpeg, w, _) = tokio::task::spawn_blocking(move || crop_avatar_jpeg(&p, 1.0, 0.0, 0.0))
        .await
        .map_err(|e| e.to_string())??;
    upload_group_avatar_bytes(ctx, gid, jpeg, w.clamp(120, 480)).await
}

async fn upload_group_avatar_bytes(
    ctx: &EngineContext,
    group_id: &str,
    jpeg_bytes: Vec<u8>,
    size: u32,
) -> Result<String, String> {
    let guard = ctx.session_guard();
    let grid = normalize_group_id(group_id);
    if grid.is_empty() {
        return Err("missing group id".into());
    }
    if jpeg_bytes.is_empty() {
        return Err("empty group avatar bytes".into());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let ts = now_millis();

    let params_json = json!({
        "grid": grid,
        "avatarSize": size.clamp(120, 480),
        "clientId": format!("g{grid}{ts}"),
        "imei": parts.imei,
    })
    .to_string();
    let enc = zalo_protocol::crypto::encode_aes_secret(&parts.secret, params_json.as_bytes())
        .map_err(|e| format!("failed to encrypt group upavatar params: {e}"))?;
    let enc_q: String = enc
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect();

    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["file"])
        .unwrap_or_else(|| "https://tt-files-wpa.chat.zalo.me".to_string());
    let url = format!(
        "{}/api/group/upavatar?zpw_ver={}&zpw_type={}&params={}",
        host.trim_end_matches('/'),
        proto_ctx.api_version,
        proto_ctx.api_type,
        enc_q
    );

    let boundary = format!("----ZalyGroupAvatar{}", ts);
    let mut body = Vec::with_capacity(jpeg_bytes.len() + 256);
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"fileContent\"; filename=\"avatar.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&jpeg_bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    if !zalo_protocol::http::endpoints::is_trusted_zalo_service_host(&url) {
        return Err("untrusted group upavatar host".into());
    }
    let client = ctx.api_http_client()?;
    let resp = client
        .post(&url)
        .timeout(Duration::from_secs(30))
        .header("origin", "https://chat.zalo.me")
        .header("referer", "https://chat.zalo.me/")
        .header("cookie", &parts.cookies)
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
        .send()
        .await
        .map_err(|e| format!("group upavatar request failed: {}", e.without_url()))?;
    let status = resp.status();
    let raw = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!(
            "unable to update group avatar (HTTP {})",
            status.as_u16()
        ));
    }
    let mut parsed: Value = serde_json::from_str(&raw)
        .map_err(|_| "invalid server response while updating group avatar".to_string())?;
    if let Some(enc_data) = parsed.get("data").and_then(Value::as_str)
        && let Ok(dec) = zalo_protocol::crypto::decode_aes_secret(&parts.secret, enc_data)
        && let Ok(dv) = serde_json::from_str::<Value>(&dec)
    {
        parsed["data"] = dv;
    }
    let ec = parsed
        .get("error_code")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if ec != 0 {
        let msg = parsed
            .get("error_message")
            .and_then(Value::as_str)
            .unwrap_or("unable to update group avatar");
        return Err(format!("{msg} (code {ec})"));
    }

    let mut av_url = clean_media_url(
        parsed
            .pointer("/data/fullAvt")
            .or_else(|| parsed.pointer("/data/avt"))
            .or_else(|| parsed.pointer("/data/avatar"))
            .or_else(|| parsed.pointer("/data/url"))
            .or_else(|| parsed.get("avatar"))
            .or_else(|| parsed.get("avt"))
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    if let Ok(info) = group_info_raw(ctx, &grid).await {
        let refreshed = clean_media_url(info.get("avatar").and_then(Value::as_str).unwrap_or(""));
        if !refreshed.is_empty() {
            av_url = refreshed;
        }
    } else if !av_url.is_empty() {
        if !ctx.check_session_guard(&guard) {
            return Err("session changed".into());
        }
        ctx.db.remember_group(&grid, "", &av_url, 0);
    }
    Ok(av_url)
}
