//! Chunked photo/file upload and local sent-media persistence.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

static LAST_UPLOAD_CLIENT_ID: AtomicI64 = AtomicI64::new(0);

/// Generate a strictly increasing millisecond-based `clientId` so rapid multi-file uploads
/// never collide within the same millisecond and get deduplicated by the Zalo server.
fn next_upload_client_id() -> i64 {
    let now = now_ms();
    let mut prev = LAST_UPLOAD_CLIENT_ID.load(Ordering::Relaxed);
    loop {
        let next = if now > prev {
            now
        } else {
            prev.saturating_add(1)
        };
        match LAST_UPLOAD_CLIENT_ID.compare_exchange_weak(
            prev,
            next,
            Ordering::SeqCst,
            Ordering::Relaxed,
        ) {
            Ok(_) => return next,
            Err(actual) => prev = actual,
        }
    }
}

use serde_json::{Value, json};
use zalo_domain::events::DomainEvent;
use zalo_domain::model::{LocalFileRow, SendPhotoGroupMeta, UploadKind, UploadPlan};
use zalo_storage::{CacheMessage, ConversationLastUpdate};

use super::{UPLOAD_CHUNK_BYTES, infer_media_kind, media_file_key, nonce, now_ms, pct_encode};
use crate::context::{EngineContext, SessionGuard, SessionParts};
use crate::messaging::helpers::media_label;

pub(crate) struct SentLocalFileLink<'a> {
    pub(crate) thread_id: &'a str,
    pub(crate) source_path: &'a Path,
    pub(crate) file_name: &'a str,
    pub(crate) file_size: u64,
    pub(crate) ext: &'a str,
    pub(crate) upload_kind: UploadKind,
    pub(crate) file_url: &'a str,
    pub(crate) cli_msg_id: &'a str,
    pub(crate) resp: &'a Value,
}

pub(crate) struct SentMediaCacheEntry<'a> {
    pub(crate) thread_id: &'a str,
    pub(crate) msg_type: &'a str,
    pub(crate) cli_msg_id: &'a str,
    pub(crate) content: Value,
    pub(crate) resp: &'a Value,
}

struct UploadSendArgs<'a> {
    thread_id: &'a str,
    source_path: &'a Path,
    plan: &'a UploadPlan,
    up: &'a Value,
    parts: &'a SessionParts,
    guard: &'a SessionGuard,
    caption: &'a str,
    photo_group: Option<&'a SendPhotoGroupMeta>,
    mentions: Option<&'a [zalo_domain::model::MentionSpan]>,
}

pub(crate) async fn send_file_with_options(
    ctx: &EngineContext,
    thread_id: &str,
    path: &str,
    caption: &str,
    photo_group: Option<&SendPhotoGroupMeta>,
    mentions: Option<&[zalo_domain::model::MentionSpan]>,
) -> Result<String, String> {
    let p = Path::new(path);
    let plan = super::plan_file_upload(p)?;
    let parts = ctx.session_parts()?;
    let guard = ctx.session_guard_for_uid(Some(parts.uid.clone()));
    let up = upload_chunks(ctx, thread_id, p, &plan, &parts).await?;
    let resp = send_uploaded_message(
        ctx,
        UploadSendArgs {
            thread_id,
            source_path: p,
            plan: &plan,
            up: &up,
            parts: &parts,
            guard: &guard,
            caption,
            photo_group,
            mentions,
        },
    )
    .await?;
    if ctx.check_session_guard(&guard) {
        ctx.msg_caches.invalidate_thread_msg_cache(thread_id);
    }
    Ok(extract_sent_msg_id(&resp))
}

async fn upload_chunks(
    ctx: &EngineContext,
    thread_id: &str,
    path: &Path,
    plan: &UploadPlan,
    parts: &SessionParts,
) -> Result<Value, String> {
    use tokio::io::AsyncReadExt as _;

    let mut file = tokio::fs::File::open(path)
        .await
        .map_err(|e| format!("failed to open file: {e}"))?;
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("file")
        .to_string();
    let is_group = ctx.is_group(thread_id);
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["file"])
        .unwrap_or_else(|| "https://tt-files-wpa.chat.zalo.me".to_string());
    let base = if is_group {
        "/api/group"
    } else {
        "/api/message"
    };
    let up_path = if plan.kind == UploadKind::Image {
        format!("{base}/photo_original/upload")
    } else {
        format!("{base}/asyncfile/upload")
    };
    let type_param = if is_group { "11" } else { "2" };
    let up_id = upload_id(thread_id);
    let client_id = next_upload_client_id();
    let client = ctx.http_pool.media_upload()?;
    let mut last = json!({});
    let mut chunk_buf = vec![0u8; UPLOAD_CHUNK_BYTES];
    let mut chunk_idx: usize = 0;
    loop {
        let mut filled = 0usize;
        while filled < UPLOAD_CHUNK_BYTES {
            let n = file
                .read(&mut chunk_buf[filled..])
                .await
                .map_err(|e| format!("failed to read file: {e}"))?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        if filled == 0 {
            break;
        }
        let chunk = &chunk_buf[..filled];
        let mut params = json!({
            "totalChunk": plan.chunks,
            "fileName": file_name,
            "clientId": client_id,
            "totalSize": plan.size,
            "imei": parts.imei,
            "isE2EE": 0,
            "jxl": 0,
            "chunkId": (chunk_idx + 1) as u64,
        });
        if is_group {
            params["grid"] = json!(thread_id);
        } else {
            params["toid"] = json!(thread_id);
        }
        let enc =
            zalo_protocol::crypto::encode_aes_secret(&parts.secret, params.to_string().as_bytes())
                .map_err(|e| e.to_string())?;
        let url = format!(
            "{host}{up_path}?type={type_param}&zpw_ver={}&zpw_type={}&params={}",
            parts.ctx.api_version,
            parts.ctx.api_type,
            pct_encode(&enc)
        );
        let boundary = format!("----ZaloLiteBoundary{}", nonce());
        let body = multipart_chunk(&boundary, "chunkContent", &file_name, chunk);
        let resp = client
            .post(&url)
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
            .map_err(|e| format!("upload chunk: {e}"))?;
        let v: Value = resp
            .json()
            .await
            .map_err(|e| format!("upload chunk json: {e}"))?;
        let decoded = zalo_protocol::http::pc_decode_envelope(&parts.secret, &v)
            .map_err(|e| e.to_string())?;
        last = decoded.get("data").cloned().unwrap_or(decoded);
        chunk_idx += 1;
        ctx.emit(DomainEvent::UploadProgress {
            file_id: up_id.clone(),
            uploaded: chunk_idx as i64,
            total: plan.chunks as i64,
        });
    }
    if ctx.core_config.sidecar_debug {
        tracing::debug!("[upload] chunk result: {last}");
    }
    ctx.emit(DomainEvent::UploadCompleted {
        file_id: up_id,
        url: last
            .get("fileUrl")
            .or_else(|| last.get("normalUrl"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
    });
    Ok(last)
}

async fn send_uploaded_message(
    ctx: &EngineContext,
    args: UploadSendArgs<'_>,
) -> Result<Value, String> {
    let UploadSendArgs {
        thread_id,
        source_path,
        plan,
        up,
        parts,
        guard,
        caption,
        photo_group,
        mentions,
    } = args;
    let is_group = ctx.is_group(thread_id);
    let base = if is_group {
        "/api/group"
    } else {
        "/api/message"
    };
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["file"])
        .unwrap_or_else(|| "https://tt-files-wpa.chat.zalo.me".to_string());
    let mut proto_ctx = parts.ctx.clone();
    proto_ctx.api_type = zalo_protocol::context::PC_API_TYPE;
    proto_ctx.api_version = zalo_protocol::context::PC_API_VERSION;

    match plan.kind {
        UploadKind::Image => {
            let width = plan
                .width
                .ok_or_else(|| "failed to read image dimensions".to_string())?;
            let height = plan
                .height
                .ok_or_else(|| "failed to read image dimensions".to_string())?;
            let desc = caption.trim();
            let ttl_ms = ctx.thread_ttl_ms(thread_id);
            let mut p = json!({
                "photoId": up.get("photoId").cloned().unwrap_or(Value::Null),
                "clientId": next_upload_client_id().to_string(),
                "desc": desc,
                "width": width,
                "height": height,
                "rawUrl": up.get("normalUrl").cloned().unwrap_or(Value::Null),
                "hdUrl": up.get("hdUrl").cloned().unwrap_or(Value::Null),
                "thumbUrl": up.get("thumbUrl").cloned().unwrap_or(Value::Null),
                "hdSize": plan.size.to_string(),
                "imei": parts.imei,
                "zsource": -1,
                "ttl": ttl_ms.max(0),
                "jcp": "{\"convertible\":\"jxl\"}",
            });
            let mentions_val = mentions.and_then(crate::messaging::send::mentions_to_wire_value);
            if is_group && let Some(ref mv) = mentions_val {
                p["mentionInfo"] = json!(mv.to_string());
            }
            if let Some(pg) =
                photo_group.filter(|g| g.total_item_in_group > 1 && !g.group_layout_id.is_empty())
            {
                p["groupLayoutId"] = json!(pg.group_layout_id);
                p["idInGroup"] = json!(pg.id_in_group);
                p["isGroupLayout"] = json!(1);
                p["totalItemInGroup"] = json!(pg.total_item_in_group);
                p["extMsgProp"] = json!(
                    json!({"groupMediaMsg": {"groupLayoutId": pg.group_layout_id}}).to_string()
                );
            }
            if is_group {
                p["grid"] = json!(thread_id);
                p["oriUrl"] = up.get("normalUrl").cloned().unwrap_or(Value::Null);
            } else {
                p["toid"] = json!(thread_id);
                p["normalUrl"] = up.get("normalUrl").cloned().unwrap_or(Value::Null);
            }
            let path = format!("{base}/photo_original/send");
            let resp = zalo_protocol::http::pc_post(
                &proto_ctx,
                &parts.secret,
                &host,
                &path,
                &p,
                Some(&parts.cookies),
            )
            .await
            .map_err(|e| e.to_string())?;
            let cli = p
                .get("clientId")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string();
            let mut params_meta = json!({
                "width": width,
                "height": height,
                "hd": up.get("hdUrl").cloned().unwrap_or(Value::Null),
                "rawUrl": up.get("normalUrl").cloned().unwrap_or(Value::Null),
                "hdSize": plan.size,
            });
            if let Some(pg) =
                photo_group.filter(|g| g.total_item_in_group > 1 && !g.group_layout_id.is_empty())
            {
                params_meta["is_group_layout"] = json!(1);
                params_meta["group_layout_id"] = json!(pg.group_layout_id);
                params_meta["id_in_group"] = json!(pg.id_in_group);
                params_meta["total_item_in_group"] = json!(pg.total_item_in_group);
            }
            if ctx.check_session_guard(guard) {
                let mut cached_content = json!({
                    "title": desc,
                    "description": desc,
                    "href": up.get("normalUrl").cloned().unwrap_or(Value::Null),
                    "thumb": up.get("thumbUrl").cloned().unwrap_or(Value::Null),
                    "normalUrl": up.get("normalUrl").cloned().unwrap_or(Value::Null),
                    "hdUrl": up.get("hdUrl").cloned().unwrap_or(Value::Null),
                    "thumbUrl": up.get("thumbUrl").cloned().unwrap_or(Value::Null),
                    "params": params_meta.to_string(),
                });
                if let Some(mv) = mentions_val {
                    cached_content["mentions"] = mv;
                }
                cache_sent_media(
                    ctx,
                    SentMediaCacheEntry {
                        thread_id,
                        msg_type: "chat.photo",
                        cli_msg_id: &cli,
                        content: cached_content,
                        resp: &resp,
                    },
                );
            }
            Ok(resp)
        }
        _ => {
            let file_name = source_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("file")
                .to_string();
            let ext = source_path
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let file_id = up
                .get("fileId")
                .map(|x| match x {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default();
            let file_url = match up.get("fileUrl").and_then(|x| x.as_str()) {
                Some(u) => Some(u.to_string()),
                None => wait_file_done(ctx, &file_id).await,
            };
            let ttl_ms = ctx.thread_ttl_ms(thread_id);
            let mut p = json!({
                "fileId": up.get("fileId").cloned().unwrap_or(Value::Null),
                "checksum": plan.md5,
                "checksumSha": "",
                "extention": ext,
                "totalSize": plan.size,
                "fileName": file_name,
                "clientId": up
                    .get("clientFileId")
                    .cloned()
                    .unwrap_or_else(|| json!(next_upload_client_id())),
                "fType": 1,
                "fileCount": 0,
                "fdata": "{}",
                "fileUrl": file_url.clone().map(Value::String).unwrap_or(Value::Null),
                "zsource": -1,
                "ttl": ttl_ms.max(0),
            });
            if is_group {
                p["grid"] = json!(thread_id);
            } else {
                p["toid"] = json!(thread_id);
            }
            let api_path = format!("{base}/asyncfile/msg");
            let resp = zalo_protocol::http::pc_post(
                &proto_ctx,
                &parts.secret,
                &host,
                &api_path,
                &p,
                Some(&parts.cookies),
            )
            .await
            .map_err(|e| e.to_string())?;
            let cli = p
                .get("clientId")
                .map(|x| match x {
                    Value::String(s) => s.clone(),
                    other => other.to_string(),
                })
                .unwrap_or_default();
            if ctx.check_session_guard(guard) {
                if let Some(ref url_str) = file_url {
                    link_sent_local_file(
                        ctx,
                        SentLocalFileLink {
                            thread_id,
                            source_path,
                            file_name: &file_name,
                            file_size: plan.size,
                            ext: &ext,
                            upload_kind: plan.kind,
                            file_url: url_str,
                            cli_msg_id: &cli,
                            resp: &resp,
                        },
                    );
                }
                cache_sent_media(
                    ctx,
                    SentMediaCacheEntry {
                        thread_id,
                        msg_type: if plan.kind == UploadKind::Video {
                            "chat.video.msg"
                        } else {
                            "share.file"
                        },
                        cli_msg_id: &cli,
                        content: json!({
                            "href": p.get("fileUrl").cloned().unwrap_or(Value::Null),
                            "title": p.get("fileName").cloned().unwrap_or(Value::Null),
                            "params": p.to_string(),
                        }),
                        resp: &resp,
                    },
                );
            }
            Ok(resp)
        }
    }
}

pub(crate) fn link_sent_local_file(ctx: &EngineContext, args: SentLocalFileLink<'_>) {
    if let Some(ec) = args.resp.get("error_code").and_then(Value::as_i64)
        && ec != 0
    {
        return;
    }
    let fk = media_file_key(args.file_url);
    if fk.is_empty() || !args.source_path.is_file() {
        return;
    }
    let msg_id = extract_sent_msg_id(args.resp);
    let eff_msg_id = if !msg_id.is_empty() {
        msg_id
    } else {
        args.cli_msg_id.trim().to_string()
    };
    let abs_src =
        std::fs::canonicalize(args.source_path).unwrap_or_else(|_| args.source_path.to_path_buf());
    let resolved_kind = if args.upload_kind == UploadKind::Video {
        "video"
    } else if !args.ext.is_empty() {
        infer_media_kind(&format!("x.{}", args.ext), args.file_url)
    } else {
        infer_media_kind(args.file_name, args.file_url)
    };
    let now = now_ms();
    ctx.db.upsert_local_file(&LocalFileRow {
        file_key: fk,
        thread_id: args.thread_id.trim().to_string(),
        msg_id: eff_msg_id,
        kind: resolved_kind.to_string(),
        file_name: args.file_name.to_string(),
        local_path: abs_src.to_string_lossy().to_string(),
        size_bytes: args.file_size,
        downloaded_at: now,
        last_accessed_at: now,
    });
}

pub(crate) fn cache_sent_media(ctx: &EngineContext, entry: SentMediaCacheEntry<'_>) {
    if let Some(ec) = entry.resp.get("error_code").and_then(Value::as_i64)
        && ec != 0
    {
        return;
    }
    let msg_id = extract_sent_msg_id(entry.resp);
    let cli = if entry.cli_msg_id.trim().is_empty() {
        None
    } else {
        Some(entry.cli_msg_id.trim())
    };
    let ts = entry
        .resp
        .pointer("/data/ts")
        .or_else(|| entry.resp.get("ts"))
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
        })
        .filter(|&t| t > 1_600_000_000_000)
        .inspect(|&t| ctx.calibrate_server_clock(t))
        .unwrap_or_else(|| ctx.server_now_millis());
    let fallback_label = media_label(entry.msg_type);
    let display_text: String = match entry.msg_type {
        "share.file" | "chat.file" => entry
            .content
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_label)
            .to_string(),
        "chat.photo" => entry
            .content
            .get("description")
            .or_else(|| entry.content.get("title"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_label)
            .to_string(),
        _ => fallback_label.to_string(),
    };
    let me_uid = ctx.current_uid().unwrap_or_default();
    let content_str = entry.content.to_string();
    let _ = ctx.db.cache_message(&CacheMessage {
        thread_id: entry.thread_id,
        direction: "me",
        sender: &me_uid,
        sender_uid: &me_uid,
        text: &display_text,
        ts,
        msg_id: if msg_id.is_empty() {
            None
        } else {
            Some(msg_id.as_str())
        },
        cli_msg_id: cli,
        msg_type: entry.msg_type,
        content: &content_str,
    });
    let ctype = if ctx.is_group(entry.thread_id) {
        "group"
    } else if ctx.send2me_id().as_deref() == Some(entry.thread_id) {
        "cloud"
    } else {
        "user"
    };
    let preview_label: String = display_text.chars().take(120).collect();
    ctx.db.update_conversation_last(ConversationLastUpdate {
        id: entry.thread_id,
        conv_type: ctype,
        text: &preview_label,
        msg_type: entry.msg_type,
        ts,
        msg_id: &msg_id,
        cli_msg_id: cli.unwrap_or(""),
    });
    if ctype == "user" {
        let _ = ctx.db.mark_stranger_replied(entry.thread_id);
    }
}

async fn wait_file_done(ctx: &EngineContext, file_id: &str) -> Option<String> {
    wait_file_done_with_timeout(ctx, file_id, Duration::from_secs(30)).await
}

pub(crate) async fn wait_file_done_with_timeout(
    ctx: &EngineContext,
    file_id: &str,
    timeout: Duration,
) -> Option<String> {
    struct UploadWaiterGuard {
        waiters: Arc<Mutex<HashMap<String, tokio::sync::oneshot::Sender<String>>>>,
        key: String,
    }
    impl Drop for UploadWaiterGuard {
        fn drop(&mut self) {
            if let Ok(mut map) = EngineContext::lock(&self.waiters) {
                map.remove(&self.key);
            }
        }
    }

    if file_id.is_empty() {
        return None;
    }
    let (tx, rx) = tokio::sync::oneshot::channel();
    if let Ok(mut map) = EngineContext::lock(&ctx.upload_waiters) {
        map.insert(file_id.to_string(), tx);
    } else {
        return None;
    }
    let _guard = UploadWaiterGuard {
        waiters: ctx.upload_waiters.clone(),
        key: file_id.to_string(),
    };
    tokio::time::timeout(timeout, rx)
        .await
        .ok()
        .and_then(|r| r.ok())
}

pub(crate) fn upload_id(thread_id: &str) -> String {
    format!("{thread_id}-{}", now_ms())
}

fn extract_sent_msg_id(resp: &Value) -> String {
    resp.pointer("/data/msgId")
        .or_else(|| resp.pointer("/data/msg_id"))
        .or_else(|| resp.get("msgId"))
        .map(|x| match x {
            Value::String(s) => s.trim().to_string(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        })
        .filter(|s| !s.is_empty() && s != "0")
        .unwrap_or_default()
}

fn sanitize_quoted_header_param(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        if c == '\r' || c == '\n' || c == '\0' || (c as u32) < 0x20 || c == '\u{007F}' {
            continue;
        }
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(c),
        }
    }
    if out.is_empty() {
        "file".to_string()
    } else {
        out
    }
}

pub(crate) fn multipart_chunk(
    boundary: &str,
    field: &str,
    filename: &str,
    bytes: &[u8],
) -> Vec<u8> {
    let safe_field = sanitize_quoted_header_param(field);
    let safe_filename = sanitize_quoted_header_param(filename);
    let mut body = Vec::with_capacity(bytes.len() + 256);
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{safe_field}\"; filename=\"{safe_filename}\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    body
}
