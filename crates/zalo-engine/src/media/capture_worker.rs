//! Bounded background media capture worker for Anti-Recall.
//!
//! Immediately persists received media (stickers, photos, GIFs, doodles, voice notes,
//! video posters, and videos/files within the user's size cap) into the account's
//! private `media_vault/` directory and indexes them in `local_files`.
//! When a recall event (`chat.undo`) arrives, matching entries are pinned
//! (`pinned_recall = 1`) so LRU disk quota pruning never evicts recalled evidence.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::{Semaphore, mpsc};
use zalo_domain::model::LocalFileRow;
use zalo_domain::model::settings::AntiRecallPolicy;
use zalo_protocol::crypto::{decrypt_media_e2ee, parse_media_e2ee_params};

use super::download::{read_bounded_response, sticker_sprite_raw};
use super::{
    MAX_DOWNLOAD_IMAGE_BYTES, is_zalo_cookie_host, media_file_key, nonce, now_ms,
    photo_host_allowed, sanitize_download_name, sanitize_thread_dir, short_key_hash,
};
use crate::context::{EngineContext, SessionGuard};

const CAPTURE_QUEUE_CAPACITY: usize = 256;
const CAPTURE_MAX_CONCURRENCY: usize = 3;
const PRUNE_MIN_INTERVAL: Duration = Duration::from_secs(30);
const MAX_CAPTURE_LIMIT_BYTES: usize = 50 * 1024 * 1024;

/// A single message scheduled for eager Anti-Recall media capture.
#[derive(Clone, Debug)]
pub(crate) struct CaptureJob {
    pub thread_id: String,
    pub msg_id: String,
    pub msg_type: String,
    pub content_json: String,
    pub pin_immediately: bool,
}

/// Per-`EngineContext` state owning the bounded worker channel and LRU prune timestamp.
#[derive(Default)]
pub(crate) struct CaptureWorkerState {
    tx: Option<mpsc::Sender<(SessionGuard, CaptureJob)>>,
    last_prune: Option<Instant>,
}

impl CaptureWorkerState {
    pub(crate) fn clear(&mut self) {
        self.tx = None;
        self.last_prune = None;
    }
}

/// Extracted media download targets from a single message payload.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CaptureTargets {
    pub sticker_id: Option<i64>,
    pub urls: Vec<CaptureUrlTarget>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CaptureUrlTarget {
    pub url: String,
    pub kind: &'static str,
    pub file_name: String,
    pub max_bytes: usize,
}

fn str_val(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn num_val(v: &Value, key: &str) -> i64 {
    match v.get(key) {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

fn parse_params(c: &Value) -> Value {
    match c.get("params") {
        Some(Value::String(s)) if s.trim().starts_with('{') => {
            serde_json::from_str::<Value>(s).unwrap_or(Value::Null)
        }
        Some(v) if v.is_object() => v.clone(),
        _ => Value::Null,
    }
}

fn first_https<'a>(cands: &[&'a str]) -> Option<&'a str> {
    for raw in cands {
        let u = raw.trim();
        if u.starts_with("https://")
            && let Ok(parsed) = url::Url::parse(u)
            && photo_host_allowed(parsed.host_str().unwrap_or(""))
        {
            return Some(u);
        }
    }
    None
}

fn is_capturable_msg_type(msg_type: &str) -> bool {
    matches!(
        msg_type,
        "chat.photo"
            | "chat.doodle"
            | "chat.gif"
            | "chat.video"
            | "chat.video.msg"
            | "chat.voice"
            | "chat.voice.msg"
            | "chat.sticker"
            | "9"
            | "36"
            | "share.file"
            | "chat.file"
    )
}

/// Extract bounded, safe media targets from a message JSON payload according to `policy`.
pub(crate) fn extract_capture_targets(
    msg_type: &str,
    content_json: &str,
    policy: AntiRecallPolicy,
) -> CaptureTargets {
    let mut out = CaptureTargets::default();
    if !is_capturable_msg_type(msg_type) || content_json.trim().is_empty() {
        return out;
    }
    let Ok(c) = serde_json::from_str::<Value>(content_json) else {
        return out;
    };
    let params = parse_params(&c);
    let max_file_bytes = (usize::try_from(policy.max_file_mb).unwrap_or(20))
        .saturating_mul(1024 * 1024)
        .min(MAX_CAPTURE_LIMIT_BYTES);

    match msg_type {
        "chat.sticker" | "9" | "36" => {
            let sid = num_val(&c, "id")
                .max(num_val(&c, "stickerId"))
                .max(num_val(&params, "id"));
            if sid > 0 {
                out.sticker_id = Some(sid);
            } else {
                let href = str_val(&c, "href");
                let thumb = str_val(&c, "thumb");
                if let Some(u) = first_https(&[&href, &thumb]) {
                    out.urls.push(CaptureUrlTarget {
                        url: u.to_string(),
                        kind: "image",
                        file_name: "sticker.webp".to_string(),
                        max_bytes: MAX_DOWNLOAD_IMAGE_BYTES,
                    });
                }
            }
        }
        "chat.photo" | "chat.doodle" | "chat.gif" => {
            let hd = str_val(&params, "hd");
            let hd_url = str_val(&params, "hdUrl");
            let ori = str_val(&params, "oriUrl");
            let href = str_val(&c, "href");
            let thumb = str_val(&c, "thumb");
            let title = str_val(&c, "title");
            if let Some(u) = first_https(&[&hd, &hd_url, &ori, &href, &thumb]) {
                let default_name = if msg_type == "chat.gif" {
                    "animation.gif"
                } else {
                    "photo.jpg"
                };
                out.urls.push(CaptureUrlTarget {
                    url: u.to_string(),
                    kind: "image",
                    file_name: if title.is_empty() {
                        default_name.to_string()
                    } else {
                        title
                    },
                    max_bytes: MAX_DOWNLOAD_IMAGE_BYTES,
                });
            }
        }
        "chat.voice" | "chat.voice.msg" => {
            let href = str_val(&c, "href");
            if let Some(u) = first_https(&[&href]) {
                out.urls.push(CaptureUrlTarget {
                    url: u.to_string(),
                    kind: "voice",
                    file_name: "voice.m4a".to_string(),
                    max_bytes: 12 * 1024 * 1024,
                });
            }
        }
        "chat.video" | "chat.video.msg" => {
            let thumb = str_val(&c, "thumb");
            let href = str_val(&c, "href");
            let title = str_val(&c, "title");
            let declared_size = num_val(&params, "fileSize")
                .max(num_val(&c, "fileSize"))
                .max(0) as usize;
            if let Some(t_url) = first_https(&[&thumb]) {
                out.urls.push(CaptureUrlTarget {
                    url: t_url.to_string(),
                    kind: "image",
                    file_name: "video-poster.jpg".to_string(),
                    max_bytes: MAX_DOWNLOAD_IMAGE_BYTES,
                });
            }
            if max_file_bytes > 0
                && (declared_size == 0 || declared_size <= max_file_bytes)
                && let Some(v_url) = first_https(&[&href])
            {
                out.urls.push(CaptureUrlTarget {
                    url: v_url.to_string(),
                    kind: "video",
                    file_name: if title.is_empty() {
                        "video.mp4".to_string()
                    } else {
                        title
                    },
                    max_bytes: max_file_bytes,
                });
            }
        }
        "share.file" | "chat.file" => {
            let href = str_val(&c, "href");
            let title = str_val(&c, "title");
            let declared_size = num_val(&params, "fileSize")
                .max(num_val(&c, "fileSize"))
                .max(0) as usize;
            if max_file_bytes > 0
                && (declared_size == 0 || declared_size <= max_file_bytes)
                && let Some(f_url) = first_https(&[&href])
            {
                out.urls.push(CaptureUrlTarget {
                    url: f_url.to_string(),
                    kind: "file",
                    file_name: if title.is_empty() {
                        "attachment.bin".to_string()
                    } else {
                        title
                    },
                    max_bytes: max_file_bytes,
                });
            }
        }
        _ => {}
    }
    out
}

/// Non-blocking enqueue of an incoming message for background Anti-Recall media caching.
pub(crate) fn enqueue_anti_recall_capture(ctx: &EngineContext, job: CaptureJob) {
    let policy = ctx.anti_recall_policy();
    if !policy.enabled || (!policy.prefetch_media && !job.pin_immediately) {
        return;
    }
    if job.thread_id.trim().is_empty() || !is_capturable_msg_type(&job.msg_type) {
        return;
    }
    let Ok(rt_handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let guard = ctx.session_guard();
    let tx = {
        let Ok(mut state) = ctx.capture_worker.lock() else {
            return;
        };
        if let Some(ref existing) = state.tx
            && !existing.is_closed()
        {
            existing.clone()
        } else {
            let (tx, rx) = mpsc::channel::<(SessionGuard, CaptureJob)>(CAPTURE_QUEUE_CAPACITY);
            state.tx = Some(tx.clone());
            let ctx_bg = ctx.clone();
            rt_handle.spawn(run_capture_worker(ctx_bg, rx));
            tx
        }
    };
    let _ = tx.try_send((guard, job));
}

async fn run_capture_worker(
    ctx: EngineContext,
    mut rx: mpsc::Receiver<(SessionGuard, CaptureJob)>,
) {
    let sem = Arc::new(Semaphore::new(CAPTURE_MAX_CONCURRENCY));
    while let Some((guard, job)) = rx.recv().await {
        if !ctx.check_session_guard(&guard) {
            continue;
        }
        let Ok(permit) = Arc::clone(&sem).acquire_owned().await else {
            break;
        };
        let ctx_job = ctx.clone();
        tokio::spawn(async move {
            let _permit = permit;
            process_capture_job(&ctx_job, &guard, job).await;
        });
    }
}

async fn process_capture_job(ctx: &EngineContext, guard: &SessionGuard, job: CaptureJob) {
    if !ctx.check_session_guard(guard) {
        return;
    }
    let policy = ctx.anti_recall_policy();
    if !policy.enabled || (!policy.prefetch_media && !job.pin_immediately) {
        return;
    }
    let targets = extract_capture_targets(&job.msg_type, &job.content_json, policy);
    if let Some(sid) = targets.sticker_id {
        let _ = sticker_sprite_raw(ctx, sid).await;
    }
    if targets.urls.is_empty() {
        return;
    }
    let Ok(acct_dir) = ctx.try_account_data_dir() else {
        return;
    };
    let vault_root = acct_dir.join("media_vault");
    let e2ee_params = parse_media_e2ee_params(&job.content_json);
    let mut wrote_any = false;

    for target in targets.urls {
        if !ctx.check_session_guard(guard) {
            return;
        }
        let fk = media_file_key(&target.url);
        if ctx.db.lookup_local_file(&fk).is_some() {
            if job.pin_immediately {
                ctx.db.mark_local_file_pinned(&fk);
            }
            continue;
        }
        if let Ok((dest_path, size_bytes, fname)) = download_to_vault(
            ctx,
            &vault_root,
            &job.thread_id,
            &fk,
            &target,
            e2ee_params.as_ref(),
        )
        .await
        {
            if !ctx.check_session_guard(guard) {
                let _ = tokio::fs::remove_file(&dest_path).await;
                return;
            }
            let now = now_ms();
            ctx.db.upsert_local_file(&LocalFileRow {
                file_key: fk.clone(),
                thread_id: job.thread_id.trim().to_string(),
                msg_id: job.msg_id.trim().to_string(),
                kind: target.kind.to_string(),
                file_name: fname,
                local_path: dest_path.to_string_lossy().to_string(),
                size_bytes,
                downloaded_at: now,
                last_accessed_at: now,
            });
            if job.pin_immediately {
                ctx.db.mark_local_file_pinned(&fk);
            }
            wrote_any = true;
        }
    }

    if wrote_any && ctx.check_session_guard(guard) {
        maybe_prune_vault(ctx, &vault_root, policy).await;
    }
}

async fn download_to_vault(
    ctx: &EngineContext,
    vault_root: &Path,
    thread_id: &str,
    file_key: &str,
    target: &CaptureUrlTarget,
    e2ee_params: Option<&zalo_protocol::crypto::MediaE2eeParams>,
) -> Result<(PathBuf, u64, String), String> {
    let parsed = url::Url::parse(&target.url).map_err(|e| e.to_string())?;
    if parsed.scheme() != "https" || !photo_host_allowed(parsed.host_str().unwrap_or("")) {
        return Err("capture blocked by HTTPS / host allowlist".into());
    }
    let send_cookies = is_zalo_cookie_host(parsed.host_str().unwrap_or(""));
    let cookie_hdr = if send_cookies {
        ctx.session_parts()
            .ok()
            .map(|p| p.cookies.trim().to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };
    let client = ctx.http_pool.media_download()?;
    let mut req = client
        .get(parsed.clone())
        .header("Referer", "https://chat.zalo.me/");
    if !cookie_hdr.is_empty() {
        req = req.header("Cookie", cookie_hdr);
    }
    let resp = tokio::time::timeout(Duration::from_secs(30), req.send())
        .await
        .map_err(|_| "capture request timed out".to_string())?
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("capture HTTP {}", resp.status()));
    }
    if resp.url().scheme() != "https" || !photo_host_allowed(resp.url().host_str().unwrap_or("")) {
        return Err("capture redirect violated allowlist".into());
    }
    let raw = read_bounded_response(resp, target.max_bytes).await?;
    if raw.is_empty() {
        return Err("empty capture payload".into());
    }
    let bytes = if let Some(params) = e2ee_params {
        decrypt_media_e2ee(&raw, params).unwrap_or(raw)
    } else {
        raw
    };

    let clean_name = sanitize_download_name(&target.file_name, parsed.path());
    let file_name = if clean_name.is_empty() {
        "media.bin".to_string()
    } else {
        clean_name
    };
    let thread_seg = sanitize_thread_dir(thread_id);
    let key_seg = short_key_hash(file_key);
    let dest_dir = vault_root.join(&thread_seg).join(&key_seg);
    let dest_path = dest_dir.join(&file_name);
    let len = write_private_atomic(&dest_dir, &dest_path, &bytes).await?;
    Ok((dest_path, len, file_name))
}

async fn write_private_atomic(dir: &Path, dest: &Path, bytes: &[u8]) -> Result<u64, String> {
    let dir_owned = dir.to_path_buf();
    let dest_owned = dest.to_path_buf();
    let payload = bytes.to_vec();
    tokio::task::spawn_blocking(move || -> Result<u64, String> {
        use std::io::Write as _;
        std::fs::create_dir_all(&dir_owned).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&dir_owned, std::fs::Permissions::from_mode(0o700));
        }
        let tmp = dir_owned.join(format!(".{}.part", nonce()));
        let mut opts = std::fs::OpenOptions::new();
        opts.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp).map_err(|e| e.to_string())?;
        if let Err(e) = f.write_all(&payload) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.to_string());
        }
        drop(f);
        if let Err(e) = std::fs::rename(&tmp, &dest_owned) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e.to_string());
        }
        Ok(payload.len() as u64)
    })
    .await
    .map_err(|e| e.to_string())?
}

async fn maybe_prune_vault(ctx: &EngineContext, vault_root: &Path, policy: AntiRecallPolicy) {
    let should_prune = ctx
        .capture_worker
        .lock()
        .map(|mut s| {
            let due = s
                .last_prune
                .is_none_or(|t| t.elapsed() >= PRUNE_MIN_INTERVAL);
            if due {
                s.last_prune = Some(Instant::now());
            }
            due
        })
        .unwrap_or(false);
    if !should_prune {
        return;
    }
    let quota_bytes = u64::from(policy.quota_mb.max(64)).saturating_mul(1024 * 1024);
    let db = ctx.db.clone();
    let root = vault_root.to_path_buf();
    let _ = tokio::task::spawn_blocking(move || {
        let evicted = match db.try_prune_unpinned_vault_files(&root, quota_bytes) {
            Ok(paths) => paths,
            Err(e) => {
                tracing::warn!("[capture] failed pruning unpinned vault files: {e}");
                return;
            }
        };
        for path in evicted {
            let p = PathBuf::from(path);
            if p.starts_with(&root) {
                let _ = std::fs::remove_file(&p);
            }
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_capture_targets_covers_photo_sticker_voice_video_and_file_limits() {
        let policy = AntiRecallPolicy {
            enabled: true,
            prefetch_media: true,
            max_file_mb: 10,
            quota_mb: 512,
        };

        let stk = extract_capture_targets("chat.sticker", r#"{"id":4242,"catId":12}"#, policy);
        assert_eq!(stk.sticker_id, Some(4242));
        assert!(stk.urls.is_empty());

        let photo = extract_capture_targets(
            "chat.photo",
            r#"{"href":"https://f10-zpg-r.zdn.vn/a.jpg","thumb":"https://t.zdn.vn/t.jpg"}"#,
            policy,
        );
        assert_eq!(photo.urls.len(), 1);
        assert_eq!(photo.urls[0].kind, "image");

        let huge_file = extract_capture_targets(
            "share.file",
            r#"{"href":"https://f1.dlfl.vn/big.zip","title":"big.zip","params":"{\"fileSize\":52428800}"}"#,
            policy,
        );
        assert!(huge_file.urls.is_empty());

        let small_video = extract_capture_targets(
            "chat.video.msg",
            r#"{"href":"https://v1.zdn.vn/clip.mp4","thumb":"https://t1.zdn.vn/poster.jpg","params":"{\"fileSize\":2097152}"}"#,
            policy,
        );
        assert_eq!(small_video.urls.len(), 2);
        assert_eq!(small_video.urls[0].kind, "image");
        assert_eq!(small_video.urls[1].kind, "video");
    }
}
