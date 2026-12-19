//! Message forwarding and cloud media saving helpers.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use zalo_content::document::{ZipExtractLimits, zip_extract_reader_safe, zip_extract_safe};
use zalo_domain::model::message::Message;
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};

use super::now_millis;
use super::send::check_zalo_ec;
use crate::context::EngineContext;
use crate::media::download::save_original_to_dir;
use crate::media::nonce;
use crate::media::upload::send_file_with_options;
use crate::wire_mappers::sanitize_wire_http_url;

pub(crate) fn message_to_forward_payload(m: &Message) -> (Value, String) {
    let mut obj = if !m.raw.trim().is_empty() {
        serde_json::from_str::<Value>(&m.raw).unwrap_or_else(|_| json!({ "text": m.text }))
    } else {
        json!({ "text": m.text })
    };
    if !obj.is_object() {
        obj = json!({ "text": m.text });
    }
    if let Some((sid, cid)) = m.sticker {
        obj["id"] = json!(sid);
        obj["catId"] = json!(cid);
        return (obj, "chat.sticker".to_string());
    }
    let params_val = obj
        .get("params")
        .and_then(|v| {
            v.as_str()
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .or_else(|| Some(v.clone()))
        })
        .unwrap_or(Value::Null);
    let is_contact = is_contact_card_payload(&m.kind, &obj, &params_val)
        || m.attachment
            .as_ref()
            .is_some_and(|a| a.kind.eq_ignore_ascii_case("contact"));
    if is_contact {
        obj["action"] = json!("recommened.user");
        if let Some(a) = m.attachment.as_ref() {
            if !a.title.trim().is_empty()
                && obj
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .is_empty()
            {
                obj["title"] = json!(a.title.trim());
            }
            if !a.thumb.trim().is_empty()
                && obj
                    .get("thumb")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .is_empty()
            {
                obj["thumb"] = json!(a.thumb.trim());
            }
        }
        return (obj, "chat.contact".to_string());
    }
    if let Some(a) = m.attachment.as_ref() {
        if !a.title.is_empty()
            && obj
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .is_empty()
        {
            obj["title"] = json!(a.title);
        }
        if !a.detail.is_empty()
            && obj
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .is_empty()
        {
            obj["description"] = json!(a.detail);
        }
        if !a.href.is_empty()
            && obj
                .get("href")
                .and_then(Value::as_str)
                .unwrap_or("")
                .is_empty()
        {
            obj["href"] = json!(a.href);
        }
        if !a.url.is_empty()
            && obj
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or("")
                .is_empty()
        {
            obj["url"] = json!(a.url);
        }
        if !a.thumb.is_empty()
            && obj
                .get("thumb")
                .and_then(Value::as_str)
                .unwrap_or("")
                .is_empty()
        {
            obj["thumb"] = json!(a.thumb);
        }
        if a.size > 0 && obj.get("fileSize").and_then(Value::as_i64).unwrap_or(0) == 0 {
            obj["fileSize"] = json!(a.size);
        }
    }
    let kind = if !m.kind.is_empty() {
        m.kind.clone()
    } else {
        match m.attachment.as_ref().map(|a| a.kind.as_str()) {
            Some("image") => "chat.photo".to_string(),
            Some("video") => "chat.video.msg".to_string(),
            Some("gif") => "chat.gif".to_string(),
            Some("voice") => "chat.voice".to_string(),
            Some("file") => "share.file".to_string(),
            Some("link") => "chat.link".to_string(),
            _ => "webchat".to_string(),
        }
    };
    (obj, kind)
}

pub(crate) async fn forward_many(
    ctx: &EngineContext,
    from: &str,
    targets: &[String],
    message: &Message,
) -> Result<(), String> {
    let guard = ctx.session_guard();
    if targets.is_empty() {
        return Err("select at least one conversation to forward".into());
    }
    let (payload, msg_type) = message_to_forward_payload(message);
    forward_message_raw(ctx, from, &payload, targets, &msg_type, None).await?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    for t in targets {
        if !ctx.is_group(t) && ctx.send2me_id().as_deref() != Some(t.as_str()) {
            let _ = ctx.db.mark_stranger_replied(t);
        }
        ctx.msg_caches.invalidate_thread_msg_cache(t);
    }
    Ok(())
}

pub(crate) async fn forward_message_raw(
    ctx: &EngineContext,
    thread_id: &str,
    message: &Value,
    targets: &[String],
    msg_type: &str,
    reference: Option<&Value>,
) -> Result<Value, String> {
    if thread_id.is_empty() {
        return Err("missing thread_id parameter".to_string());
    }
    if targets.is_empty() {
        return Err("missing target conversation ids".to_string());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let imei = proto_ctx.imei.clone().unwrap_or_default();
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["file"])
        .unwrap_or_else(|| "https://tt-files-wpa.chat.zalo.me".to_string());

    let (fw_kind, single_type, mut msg_info) = build_forward_payload(msg_type, message);
    if let Some(r) = reference {
        msg_info["reference"] = json!({ "type": 3, "data": r.to_string() });
    }

    let mut group_targets = Vec::new();
    let mut user_targets = Vec::new();
    for t in targets {
        let clean = t.trim();
        if clean.is_empty() {
            continue;
        }
        if ctx.is_group(clean) {
            group_targets.push(clean.to_string());
        } else {
            user_targets.push(clean.to_string());
        }
    }

    let use_single_forward = matches!(single_type, 1..=6);
    let mut last_resp = json!({"ok": true});

    if use_single_forward {
        for t in &user_targets {
            let cid = now_millis();
            let payload = json!({
                "toId": t,
                "imei": imei,
                "clientId": cid,
                "ttl": 0,
                "msgType": single_type,
                "msgInfo": msg_info.to_string(),
            });
            let resp = zalo_protocol::http::pc_post(
                &proto_ctx,
                &parts.secret,
                &host,
                "/api/message/forward",
                &payload,
                Some(&parts.cookies),
            )
            .await
            .map_err(|e| e.to_string())?;
            check_zalo_ec(&resp, "Forward message")?;
            last_resp = resp;
        }
        for g in &group_targets {
            let cid = now_millis();
            let payload = json!({
                "grid": g,
                "clientId": cid,
                "ttl": 0,
                "visibility": 0,
                "msgType": single_type,
                "msgInfo": msg_info.to_string(),
            });
            let resp = zalo_protocol::http::pc_post(
                &proto_ctx,
                &parts.secret,
                &host,
                "/api/group/forward",
                &payload,
                Some(&parts.cookies),
            )
            .await
            .map_err(|e| e.to_string())?;
            check_zalo_ec(&resp, "Forward group message")?;
            last_resp = resp;
        }
        return Ok(last_resp);
    }

    let client_id = now_millis().to_string();
    let decor_log = match reference {
        Some(r) => {
            let ts = r.get("ts");
            let id = r.get("id").or_else(|| r.get("msgId"));
            json!({ "fw": {
                "pmsg": { "st": 1, "ts": ts, "id": id },
                "rmsg": { "st": 1, "ts": ts, "id": id },
                "fwLvl": r.get("fwLvl"),
            }})
        }
        None => Value::Null,
    };
    if !user_targets.is_empty() {
        let payload = json!({
            "toIds": user_targets.iter().map(|t| json!({"clientId": client_id, "toUid": t, "ttl": 0})).collect::<Vec<_>>(),
            "imei": imei,
            "ttl": 0,
            "msgType": fw_kind,
            "totalIds": user_targets.len(),
            "msgInfo": msg_info.to_string(),
            "decorLog": decor_log.to_string(),
        });
        last_resp = zalo_protocol::http::pc_post(
            &proto_ctx,
            &parts.secret,
            &host,
            "/api/message/mforward",
            &payload,
            Some(&parts.cookies),
        )
        .await
        .map_err(|e| e.to_string())?;
        check_zalo_ec(&last_resp, "Forward message")?;
    }
    if !group_targets.is_empty() {
        let payload = json!({
            "grids": group_targets.iter().map(|t| json!({"clientId": client_id, "grid": t, "ttl": 0})).collect::<Vec<_>>(),
            "ttl": 0,
            "msgType": fw_kind,
            "totalIds": group_targets.len(),
            "msgInfo": msg_info.to_string(),
            "decorLog": decor_log.to_string(),
        });
        last_resp = zalo_protocol::http::pc_post(
            &proto_ctx,
            &parts.secret,
            &host,
            "/api/group/mforward",
            &payload,
            Some(&parts.cookies),
        )
        .await
        .map_err(|e| e.to_string())?;
        check_zalo_ec(&last_resp, "Forward group message")?;
    }
    Ok(last_resp)
}

pub(crate) fn extract_folder_zip_bytes(
    zip_bytes: &[u8],
    dest_dir: &Path,
) -> Result<Vec<PathBuf>, String> {
    zip_extract_safe(zip_bytes, dest_dir, ZipExtractLimits::default())
}

pub(crate) fn extract_folder_zip_file(
    zip_path: &Path,
    dest_dir: &Path,
) -> Result<Vec<PathBuf>, String> {
    let file = std::fs::File::open(zip_path)
        .map_err(|e| format!("open folder archive {}: {e}", zip_path.display()))?;
    zip_extract_reader_safe(file, dest_dir, ZipExtractLimits::default())
}

pub(crate) fn folder_download_url_from_fdata(fdata_or_zip: &str) -> Option<String> {
    let trimmed = fdata_or_zip.trim();
    if trimmed.is_empty() || trimmed == "{}" || trimmed == "null" || trimmed == "[]" {
        return None;
    }
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        return Some(trimmed.to_string());
    }
    let val: Value = serde_json::from_str(trimmed).ok()?;
    for key in ["fileUrl", "url", "href"] {
        if let Some(s) = val.get(key).and_then(Value::as_str).map(str::trim)
            && !s.is_empty()
        {
            return Some(s.to_string());
        }
    }
    None
}

/// Safely extract a received Zalo PC folder attachment (`fType == 1`) given a local ZIP path,
/// HTTPS download URL, or `fdata` JSON containing the archive URL, enforcing anti-zip-bomb,
/// symlink, traversal, and Windows reserved-name bounds via [`zalo_content::document::zip_extract_reader_safe`].
pub(crate) async fn extract_received_folder(
    ctx: &EngineContext,
    fdata_or_zip: &str,
    dest_dir: &Path,
) -> Result<Vec<PathBuf>, String> {
    let trimmed = fdata_or_zip.trim();
    if trimmed.is_empty() {
        return Err("missing folder archive source".to_string());
    }
    let local_candidate = Path::new(trimmed);
    if local_candidate.is_file() {
        let src = local_candidate.to_path_buf();
        let dest = dest_dir.to_path_buf();
        return tokio::task::spawn_blocking(move || extract_folder_zip_file(&src, &dest))
            .await
            .map_err(|e| format!("folder extract join: {e}"))?;
    }

    let url = folder_download_url_from_fdata(trimmed)
        .ok_or_else(|| "folder archive source must be an existing zip file or URL".to_string())?;
    let guard = ctx.session_guard();
    let tmp_base = ctx.try_account_data_dir()?.join("tmp");
    let tmp_dir = tmp_base.join(format!("zaly-folder-dl-{}-{}", std::process::id(), nonce()));
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&tmp_dir)
            .map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(&tmp_dir).map_err(|e| e.to_string())?;
    }

    let downloaded = match save_original_to_dir(ctx, &url, "folder.zip", &tmp_dir).await {
        Ok(p) => p,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(e);
        }
    };
    if !ctx.check_session_guard(&guard) {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err("session changed".into());
    }
    let dest = dest_dir.to_path_buf();
    let extracted =
        tokio::task::spawn_blocking(move || extract_folder_zip_file(&downloaded, &dest))
            .await
            .map_err(|e| format!("folder extract join: {e}"));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    extracted?
}

pub(crate) async fn save_media_to_cloud(
    ctx: &EngineContext,
    cloud_id: &str,
    url: &str,
    filename: &str,
) -> Result<(), String> {
    let guard = ctx.session_guard();
    let target = cloud_id.trim();
    if target.is_empty() {
        return Err("missing My Documents conversation id".to_string());
    }
    let clean_name: String = filename
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        .collect();
    let fname = if clean_name.is_empty() {
        format!("zaly-cloud-{}.jpg", now_millis())
    } else {
        clean_name
    };
    let tmp_base = ctx.try_account_data_dir()?.join("tmp");
    let tmp_dir = tmp_base.join(format!(
        "zaly-cloud-upload-{}-{}",
        std::process::id(),
        nonce()
    ));
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&tmp_dir)
            .map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(&tmp_dir).map_err(|e| e.to_string())?;
    }
    let saved = match save_original_to_dir(ctx, url, &fname, &tmp_dir).await {
        Ok(p) => p,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&tmp_dir);
            return Err(e);
        }
    };
    if !ctx.check_session_guard(&guard) {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err("session changed".into());
    }
    let res = send_file_with_options(ctx, target, &saved.to_string_lossy(), "", None, None).await;
    let _ = std::fs::remove_file(&saved);
    let _ = std::fs::remove_dir_all(&tmp_dir);
    res?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    ctx.msg_caches.invalidate_thread_msg_cache(target);
    Ok(())
}

fn extract_contact_card_uid(message: &Value, params: &Value) -> String {
    let val_to_uid = |v: &Value| -> Option<String> {
        match v {
            Value::String(s) => {
                let t = s.trim();
                if !t.is_empty() && t != "0" && t.chars().all(|c| c.is_ascii_digit()) {
                    Some(t.to_string())
                } else {
                    None
                }
            }
            Value::Number(n) => {
                let s = n.to_string();
                if s != "0" { Some(s) } else { None }
            }
            _ => None,
        }
    };
    let from_obj = |obj: &Value| -> Option<String> {
        for k in ["uid", "userId", "contactUid", "toUid"] {
            if let Some(u) = obj.get(k).and_then(val_to_uid) {
                return Some(u);
            }
        }
        None
    };

    if let Some(u) = from_obj(message).or_else(|| from_obj(params)) {
        return u;
    }
    for key in ["description", "params"] {
        if let Some(raw) = message.get(key) {
            if let Some(u) = val_to_uid(raw) {
                return u;
            }
            if let Some(s) = raw.as_str() {
                if let Ok(parsed) = serde_json::from_str::<Value>(s) {
                    if let Some(u) = from_obj(&parsed) {
                        return u;
                    }
                    if let Some(u) = val_to_uid(&parsed) {
                        return u;
                    }
                }
            } else if let Some(u) = from_obj(raw) {
                return u;
            }
        }
    }
    String::new()
}

fn is_contact_card_payload(kind: &str, message: &Value, params: &Value) -> bool {
    if matches!(kind, "chat.contact" | "chat.vcard" | "6") {
        return true;
    }
    let action = message
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if action == "recommened.user" || action == "recommended.user" {
        return true;
    }
    if kind == "chat.recommended" {
        let has_href = message
            .get("href")
            .or_else(|| message.get("link"))
            .or_else(|| message.get("url"))
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if !has_href && !extract_contact_card_uid(message, params).is_empty() {
            return true;
        }
    }
    false
}

pub(crate) fn build_forward_payload(msg_type: &str, message: &Value) -> (&'static str, i64, Value) {
    let kind = msg_type.trim().to_ascii_lowercase();
    let clean_url = |u: &str| -> String {
        let s = u.trim().trim_start_matches("jxl://");
        let https = if let Some(rest) = s.strip_prefix("http://") {
            format!("https://{rest}")
        } else {
            s.to_string()
        };
        sanitize_wire_http_url(&https)
    };
    let sfield = |keys: &[&str]| -> String {
        for k in keys {
            if let Some(v) = message.get(*k).and_then(Value::as_str)
                && !v.trim().is_empty()
            {
                return v.trim().to_string();
            }
        }
        String::new()
    };
    let params: Value = match message.get("params") {
        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
        Some(v @ Value::Object(_)) => v.clone(),
        _ => Value::Null,
    };
    let pnum = |k: &str| -> i64 {
        params
            .get(k)
            .or_else(|| message.get(k))
            .and_then(|x| x.as_i64().or_else(|| x.as_str()?.parse().ok()))
            .unwrap_or(0)
    };
    let pstr = |k: &str| -> String {
        params
            .get(k)
            .or_else(|| message.get(k))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string()
    };

    if is_contact_card_payload(&kind, message, &params) {
        let uid = extract_contact_card_uid(message, &params);
        if !uid.is_empty() {
            let desc_obj: Value = message
                .get("description")
                .and_then(Value::as_str)
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or(Value::Null);
            let phone = desc_obj
                .get("phone")
                .or_else(|| params.get("phone"))
                .or_else(|| message.get("phone"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let title = sfield(&["title", "displayName", "name"]);
            let thumb = clean_url(&sfield(&["thumb", "avatar"]));
            let qr = clean_url(
                desc_obj
                    .get("qrCodeUrl")
                    .or_else(|| params.get("qrCodeUrl"))
                    .or_else(|| message.get("qrCodeUrl"))
                    .and_then(Value::as_str)
                    .unwrap_or(""),
            );
            let mut desc_map = serde_json::Map::new();
            desc_map.insert("uid".into(), json!(uid));
            if !phone.is_empty() {
                desc_map.insert("phone".into(), json!(phone));
            }
            if !qr.is_empty() {
                desc_map.insert("qrCodeUrl".into(), json!(qr));
            }
            let info = json!({
                "action": "recommened.user",
                "uid": uid,
                "contactUid": uid,
                "params": uid,
                "title": title,
                "displayName": title,
                "thumb": thumb,
                "avatar": thumb,
                "phone": phone,
                "description": Value::Object(desc_map).to_string(),
            });
            return ("1", 6, info);
        }
    }

    match kind.as_str() {
        "chat.photo" | "chat.doodle" | "2" => {
            let ori = clean_url(&sfield(&[
                "href", "oriUrl", "hdUrl", "rawUrl", "url", "thumb",
            ]));
            let thumb = clean_url(&sfield(&["thumb", "thumbUrl", "href", "url"]));
            let hd = clean_url(&sfield(&["hdUrl", "href", "oriUrl", "url"]));
            let info = json!({
                "title": sfield(&["title", "description"]),
                "oriUrl": ori,
                "thumbUrl": thumb,
                "hdUrl": if hd.is_empty() { ori } else { hd },
                "width": pnum("width").max(1),
                "height": pnum("height").max(1),
                "fileSize": pnum("fileSize"),
                "hdSize": pnum("hdSize"),
                "thumbSize": pnum("thumbSize"),
            });
            ("1", 2, info)
        }
        "share.file" | "1" if !sfield(&["href", "url"]).is_empty() && kind == "share.file" => {
            let title = sfield(&["title", "fileName"]);
            let ext = title.rsplit('.').next().unwrap_or("").to_string();
            let file_count = pnum("fileCount").max(0);
            let raw_fdata = match params.get("fdata").or_else(|| message.get("fdata")) {
                Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_string(),
                Some(v @ (Value::Object(_) | Value::Array(_))) => v.to_string(),
                _ => "{}".to_string(),
            };
            let info = json!({
                "url": clean_url(&sfield(&["href", "url"])),
                "fileName": title,
                "extension": if pstr("fileExt").is_empty() { ext } else { pstr("fileExt") },
                "checksum": pstr("checksum"),
                "size": pnum("fileSize").max(pnum("size")),
                "fType": 1,
                "fileCount": file_count,
                "fdata": raw_fdata,
            });
            ("1", 1, info)
        }
        "chat.video.msg" | "5" => {
            let info = json!({
                "videoUrl": clean_url(&sfield(&["href", "videoUrl", "url"])),
                "thumbUrl": clean_url(&sfield(&["thumb", "thumbUrl"])),
                "duration": pnum("duration"),
                "width": pnum("video_width").max(pnum("width")),
                "height": pnum("video_height").max(pnum("height")),
                "fileSize": pnum("fileSize"),
                "title": sfield(&["title", "description"]),
            });
            ("1", 5, info)
        }
        "chat.gif" | "4" => {
            let info = json!({
                "gifUrl": clean_url(&sfield(&["href", "gifUrl", "url"])),
                "thumbUrl": clean_url(&sfield(&["thumb", "thumbUrl", "href"])),
                "width": pnum("width"),
                "height": pnum("height"),
                "fileSize": pnum("fileSize"),
            });
            ("1", 4, info)
        }
        "chat.voice" | "chat.voice.msg" | "3" => {
            let info = json!({
                "voiceUrl": clean_url(&sfield(&["href", "voiceUrl", "url"])),
                "duration": pnum("duration").max(pnum("length")),
            });
            ("1", 3, info)
        }
        "chat.sticker" | "9" => {
            let info = json!({
                "emoId": pnum("id").max(pnum("emoId")),
                "catId": pnum("catId").max(pnum("cateId")),
                "type": pnum("type").max(7),
                "extInfo": "",
            });
            ("2", 9, info)
        }
        "chat.link" | "chat.recommended" | "10" if !sfield(&["href", "link", "url"]).is_empty() => {
            let link = sanitize_wire_http_url(&sfield(&["href", "link", "url"]));
            let title = sfield(&["title"]);
            let info = json!({
                "link": link,
                "linkTitle": if title.is_empty() { link.clone() } else { title.clone() },
                "linkDesc": sfield(&["description", "linkDesc"]),
                "linkThumb": clean_url(&sfield(&["thumb", "linkThumb"])),
                "linkType": 0,
                "extData": message.get("params").cloned().unwrap_or(Value::String(String::new())),
                "message": if title.is_empty() { link } else { title },
            });
            ("3", 10, info)
        }
        _ => {
            let plain = match message {
                Value::String(s) => s.clone(),
                Value::Object(_) => sfield(&["text", "message", "title", "description"]),
                other => other.to_string(),
            };
            ("1", 8, json!({ "message": plain }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_card_forward_uses_msg_type_6_for_string_and_numeric_uids() {
        let str_uid_card = json!({
            "msgType": "chat.recommended",
            "action": "recommened.user",
            "title": "Minh Nguyen",
            "thumb": "https://s120-ava-talk.zadn.vn/avatar.jpg",
            "href": "https://zalo.me/84901234567",
            "params": "1234567890",
            "description": "{\"phone\":\"0901234567\"}"
        });
        let (fw_kind, single_type, info) = build_forward_payload("chat.recommended", &str_uid_card);
        assert_eq!(fw_kind, "1");
        assert_eq!(single_type, 6);
        assert_eq!(
            info.get("action").and_then(Value::as_str),
            Some("recommened.user")
        );
        assert_eq!(info.get("uid").and_then(Value::as_str), Some("1234567890"));
        assert_eq!(
            info.get("title").and_then(Value::as_str),
            Some("Minh Nguyen")
        );

        let num_uid_card = json!({
            "msgType": "chat.recommended",
            "action": "recommened.user",
            "title": "Lan Tran",
            "description": { "uid": 9876543210_i64, "phone": "0912345678" }
        });
        let (fw_kind2, single_type2, info2) =
            build_forward_payload("chat.recommended", &num_uid_card);
        assert_eq!(fw_kind2, "1");
        assert_eq!(single_type2, 6);
        assert_eq!(info2.get("uid").and_then(Value::as_str), Some("9876543210"));
    }
}
