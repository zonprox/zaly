//! Multi-select batch download and opt-in per-thread auto-download actions.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_content::text::bank_card::vietqr_safe_filename;
use zalo_domain::i18n::t;
use zalo_domain::model as domain;

use crate::AppRegistry;
use crate::actions::chat_helpers::{
    file_name_hint, is_media_kind, media_file_name, msg_is_recalled, original_media_url,
};
use crate::actions::media::{map_media_download_error, record_last_download_dir};
use crate::actions::{lang_of, toast_async_if_guard};
use crate::runtime::{pick_folder_native, reveal_in_folder, spawn_bg};

/// Maximum incoming attachment size (20 MiB) eligible for per-thread auto-download.
pub const MAX_AUTO_DOWNLOAD_BYTES: u64 = 20 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadBatchItem {
    pub url: String,
    pub suggested_name: String,
}

/// Extract downloadable media/file items (`image`, `gif`, `video`, `file`, `voice`) from messages.
pub fn extract_downloadable_items(msgs: &[domain::Message]) -> Vec<DownloadBatchItem> {
    let mut out = Vec::new();
    for m in msgs {
        if msg_is_recalled(m) || m.folder_meta.is_some() {
            continue;
        }
        let Some(att) = &m.attachment else {
            continue;
        };
        if !matches!(
            att.kind.as_str(),
            "image" | "gif" | "video" | "file" | "voice"
        ) {
            continue;
        }
        let url = if is_media_kind(&att.kind) {
            original_media_url(m)
        } else if !att.url.trim().is_empty() {
            att.url.trim().to_string()
        } else {
            att.href.trim().to_string()
        };
        if !(url.starts_with("https://") || url.starts_with("vietqr://")) {
            continue;
        }
        let suggested_name = if url.starts_with("vietqr://") {
            vietqr_safe_filename(&url).unwrap_or_else(|| "vietqr.png".to_string())
        } else if is_media_kind(&att.kind) {
            media_file_name(m)
        } else {
            file_name_hint(m)
        };
        out.push(DownloadBatchItem {
            url,
            suggested_name,
        });
    }
    out
}

/// Return `true` when at least one message in `msgs` contains a downloadable media/file attachment.
pub fn has_downloadable_selected_msgs(msgs: &[domain::Message]) -> bool {
    !extract_downloadable_items(msgs).is_empty()
}

/// Compute a collision-safe destination path inside `dir` using `(1)` numbering.
pub(crate) fn next_batch_dest_path(
    dir: &Path,
    desired_name: &str,
    used: &mut HashSet<String>,
) -> PathBuf {
    let safe = zalo_engine::media::sanitize_download_name(desired_name, "");
    let base_name = if safe.is_empty() {
        "download".to_string()
    } else {
        safe
    };
    let (stem, ext) = match base_name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() && e.len() <= 8 => (s, Some(e)),
        _ => (base_name.as_str(), None),
    };
    let mut candidate = base_name.clone();
    let mut n = 1u32;
    while used.contains(&candidate.to_ascii_lowercase()) || dir.join(&candidate).exists() {
        candidate = match ext {
            Some(e) => format!("{stem} ({n}).{e}"),
            None => format!("{stem} ({n})"),
        };
        n = n.saturating_add(1);
    }
    used.insert(candidate.to_ascii_lowercase());
    dir.join(candidate)
}

/// Atomically reserve a collision-free destination path (`name.ext`, `name (1).ext`, ...)
/// inside `dir` using `OpenOptions::create_new(true)` so concurrent tasks cannot collide.
pub(crate) fn reserve_unique_download_path(
    dir: &Path,
    desired_name: &str,
) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let safe = zalo_engine::media::sanitize_download_name(desired_name, "");
    let base_name = if safe.is_empty() {
        "download".to_string()
    } else {
        safe
    };
    let (stem, ext) = match base_name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() && e.len() <= 8 => (s, Some(e)),
        _ => (base_name.as_str(), None),
    };
    for n in 0..=9999u32 {
        let cand_name = if n == 0 {
            base_name.clone()
        } else {
            match ext {
                Some(e) => format!("{stem} ({n}).{e}"),
                None => format!("{stem} ({n})"),
            }
        };
        let cand = dir.join(&cand_name);
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&cand)
        {
            Ok(_placeholder) => return Ok(cand),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "too many filename collisions",
    ))
}

pub(crate) struct ThreadDownloadReq {
    pub(crate) tid: String,
    pub(crate) msg_id: String,
    pub(crate) kind: String,
    pub(crate) url: String,
    pub(crate) hint: String,
}

/// Stream a file attachment into the thread cache while forwarding throttled progress into `ChatStore`.
pub(crate) async fn run_thread_download_with_progress(
    reg: &AppRegistry,
    guard: &crate::runtime::SessionSnapshotGuard,
    req: ThreadDownloadReq,
    cx: &mut AsyncApp,
) -> Result<Result<PathBuf, String>, tokio::task::JoinError> {
    let ThreadDownloadReq {
        tid,
        msg_id,
        kind,
        url,
        hint,
    } = req;
    let engine = Arc::clone(&reg.engine);
    let url_bg = url.clone();
    let (prog_tx, mut prog_rx) = tokio::sync::mpsc::unbounded_channel::<(u64, Option<u64>)>();
    let handle = spawn_bg(async move {
        engine
            .media()
            .save_for_thread_with_progress(
                &tid,
                &msg_id,
                &kind,
                &url_bg,
                &hint,
                move |downloaded, total| {
                    let _ = prog_tx.send((downloaded, total));
                },
            )
            .await
    });
    while let Some((downloaded, total)) = prog_rx.recv().await {
        cx.update(|cx| {
            let s = reg.session.read(cx);
            if guard.is_valid(s) && !s.app_locked {
                reg.chat.update(cx, |c, cx| {
                    c.file_download_progress
                        .insert(url.clone(), (downloaded, total));
                    cx.notify();
                });
            }
        });
    }
    handle.await
}

/// Prompt for one destination folder and download all selected media/file messages into it.
pub fn download_selected_msgs(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let tid = reg.conversation.read(cx).active.clone().unwrap_or_default();
    if !tid.is_empty() && !reg.conversation.read(cx).is_thread_unlocked(&tid) {
        return;
    }
    let snapshot = reg.chat.read(cx).selected_messages_snapshot();
    let items = extract_downloadable_items(&snapshot);
    let lang = reg.lang(cx);
    if items.is_empty() {
        reg.show_toast(
            t(
                lang,
                "Không có ảnh/video/tệp nào để tải",
                "No media or files selected to download",
            ),
            false,
            cx,
        );
        return;
    }

    let guard = reg.session_guard(cx);
    let title = t(
        lang,
        "Chọn thư mục lưu tệp đã chọn",
        "Choose folder to save selected items",
    )
    .to_string();
    let default_dir = reg.platform.effective_download_dir();

    cx.spawn(async move |cx: &mut AsyncApp| {
        let picked =
            spawn_bg(async move { pick_folder_native(&title, Some(default_dir.as_path())).await })
                .await
                .ok()
                .flatten();
        let Some(folder_str) = picked else {
            return;
        };
        let picked_dir = PathBuf::from(&folder_str);
        let count = items.len();
        let proceed = cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                return false;
            }
            let l = reg.lang(cx);
            reg.show_toast(
                if l.is_en() {
                    format!("Downloading {count} items…")
                } else {
                    format!("Đang tải {count} mục…")
                },
                false,
                cx,
            );
            true
        });
        if !proceed {
            return;
        }

        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let dir_bg = picked_dir.clone();
        let res = spawn_bg(async move {
            tokio::fs::create_dir_all(&dir_bg)
                .await
                .map_err(|e| e.to_string())?;
            let mut used = HashSet::new();
            let mut saved_ok = 0usize;
            let mut last_err: Option<String> = None;
            for item in items {
                let dir_chk = dir_bg.clone();
                let name_chk = item.suggested_name.clone();
                let (dest_path, next_used) = tokio::task::spawn_blocking(move || {
                    let mut u = used;
                    let p = next_batch_dest_path(&dir_chk, &name_chk, &mut u);
                    (p, u)
                })
                .await
                .map_err(|e| e.to_string())?;
                used = next_used;
                match engine
                    .media()
                    .export_media_to_path(&tid_bg, &item.url, &dest_path)
                    .await
                {
                    Ok(_) => saved_ok += 1,
                    Err(e) => last_err = Some(e),
                }
            }
            if saved_ok == 0 {
                return Err(last_err.unwrap_or_else(|| "Failed to download items".to_string()));
            }
            Ok::<usize, String>(saved_ok)
        })
        .await;

        let lang = lang_of(&reg, cx);
        match res {
            Ok(Ok(saved_ok)) => {
                cx.update(|cx| {
                    let s = reg.session.read(cx);
                    if !guard.is_valid(s) || s.app_locked {
                        return;
                    }
                    record_last_download_dir(&picked_dir, cx);
                    crate::actions::message::exit_select_mode(cx);
                    let msg = if lang.is_en() {
                        format!("Downloaded {saved_ok} items")
                    } else {
                        format!("Đã tải {saved_ok} mục")
                    };
                    reg.show_toast(msg, false, cx);
                    reveal_in_folder(&folder_str);
                });
            }
            Ok(Err(err)) => {
                toast_async_if_guard(&reg, &guard, map_media_download_error(err, lang), true, cx);
            }
            Err(err) => {
                toast_async_if_guard(&reg, &guard, err.to_string(), true, cx);
            }
        }
    })
    .detach();
}

/// Sanitize a thread display name (or thread ID fallback) into a safe single directory component.
pub fn sanitize_thread_subdir(thread_name: &str, thread_id: &str) -> String {
    let clean = |raw: &str| -> String {
        raw.trim()
            .chars()
            .filter(|c| !c.is_control())
            .map(|c| match c {
                '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
                other => other,
            })
            .collect::<String>()
            .trim()
            .trim_matches('.')
            .replace("..", "__")
            .chars()
            .take(80)
            .collect()
    };
    let primary = clean(thread_name);
    if !primary.is_empty() && primary != "." && primary != ".." {
        return primary;
    }
    let fallback = clean(thread_id);
    if !fallback.is_empty() && fallback != "." && fallback != ".." {
        return fallback;
    }
    "thread".to_string()
}

/// Check whether an incoming message qualifies for per-thread opt-in auto-download (`<= 20 MB`).
pub fn is_auto_download_eligible(
    msg: &domain::Message,
    from_me: bool,
    is_replay: bool,
    app_locked: bool,
    auto_download_threads: &BTreeSet<String>,
    thread_id: &str,
) -> Option<DownloadBatchItem> {
    if from_me
        || is_replay
        || app_locked
        || thread_id.trim().is_empty()
        || !auto_download_threads.contains(thread_id)
        || msg_is_recalled(msg)
        || msg.folder_meta.is_some()
    {
        return None;
    }
    let att = msg.attachment.as_ref()?;
    if !matches!(att.kind.as_str(), "image" | "gif" | "video" | "file") {
        return None;
    }
    if att.size > 0 && (att.size as u64) > MAX_AUTO_DOWNLOAD_BYTES {
        return None;
    }
    let url = if is_media_kind(&att.kind) {
        original_media_url(msg)
    } else if !att.url.trim().is_empty() {
        att.url.trim().to_string()
    } else {
        att.href.trim().to_string()
    };
    if !url.starts_with("https://") {
        return None;
    }
    let suggested_name = if is_media_kind(&att.kind) {
        media_file_name(msg)
    } else {
        file_name_hint(msg)
    };
    Some(DownloadBatchItem {
        url,
        suggested_name,
    })
}

/// Trigger bounded background auto-download for an incoming message when opted in for `thread_id`.
pub fn maybe_auto_download_incoming_message(
    reg: &AppRegistry,
    thread_id: &str,
    thread_name: &str,
    msg: &domain::Message,
    from_me: bool,
    is_replay: bool,
    cx: &mut App,
) {
    let s = reg.session.read(cx);
    if !s.logged_in || s.app_locked {
        return;
    }
    let sett = &reg.settings.read(cx).shell_settings;
    let Some(item) = is_auto_download_eligible(
        msg,
        from_me,
        is_replay,
        s.app_locked,
        &sett.auto_download_threads,
        thread_id,
    ) else {
        return;
    };
    let guard = reg.session_guard(cx);
    let base_dir = reg.platform.effective_download_dir();
    let subdir = sanitize_thread_subdir(thread_name, thread_id);
    let sem = Arc::clone(&reg.auto_download_sem);
    let reg = reg.clone();

    cx.spawn(async move |cx: &mut AsyncApp| {
        let Ok(permit) = spawn_bg(async move { sem.acquire_owned().await }).await else {
            return;
        };
        let Ok(_permit) = permit else {
            return;
        };
        let still_unlocked = cx.update(|cx| {
            let s = reg.session.read(cx);
            guard.is_valid(s) && !s.app_locked
        });
        if !still_unlocked {
            return;
        }

        let engine = Arc::clone(&reg.engine);
        let url_bg = item.url.clone();
        let name_bg = item.suggested_name.clone();
        let sub_dir = base_dir.join(subdir);
        let res = spawn_bg(async move {
            let sub_chk = sub_dir.clone();
            let dest_path = tokio::task::spawn_blocking(move || {
                reserve_unique_download_path(&sub_chk, &name_bg)
            })
            .await
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
            match engine
                .media()
                .export_media_to_path_bounded(&url_bg, &dest_path, MAX_AUTO_DOWNLOAD_BYTES)
                .await
            {
                Ok(_) => Ok::<PathBuf, String>(dest_path),
                Err(err) => {
                    let _ = tokio::fs::remove_file(&dest_path).await;
                    Err(err)
                }
            }
        })
        .await;

        let Ok(Ok(saved_path)) = res else {
            return;
        };
        let keep = cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                return false;
            }
            let saved_str = saved_path.to_string_lossy().to_string();
            reg.chat.update(cx, |c, cx| {
                c.saved_files.insert(item.url, saved_str);
                cx.notify();
            });
            true
        });
        if !keep {
            let _ = spawn_bg(async move {
                let _ = tokio::fs::remove_file(&saved_path).await;
            })
            .await;
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn next_batch_dest_path_uses_one_based_collision_numbering() {
        let dir =
            zaly_platform::process::create_private_temp_dir("zaly-batch-dl").expect("private dir");
        std::fs::write(dir.join("photo.jpg"), b"existing").unwrap();
        let mut used = HashSet::new();

        let p1 = next_batch_dest_path(&dir, "photo.jpg", &mut used);
        assert_eq!(p1.file_name().unwrap().to_str().unwrap(), "photo (1).jpg");

        let p2 = next_batch_dest_path(&dir, "photo.jpg", &mut used);
        assert_eq!(p2.file_name().unwrap().to_str().unwrap(), "photo (2).jpg");

        let p3 = next_batch_dest_path(&dir, "notes.txt", &mut used);
        assert_eq!(p3.file_name().unwrap().to_str().unwrap(), "notes.txt");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn auto_download_eligibility_enforces_opt_in_size_origin_replay_and_lock() {
        let mut opted_in = BTreeSet::new();
        opted_in.insert("t-1".to_string());

        let ok_msg = domain::Message {
            id: "m1".into(),
            attachment: Some(domain::Attachment {
                kind: "file".into(),
                url: "https://cdn.zdn.vn/doc.pdf".into(),
                title: "doc.pdf".into(),
                size: 5 * 1024 * 1024,
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(
            is_auto_download_eligible(&ok_msg, false, false, false, &opted_in, "t-1").is_some()
        );
        // Suppressed for non-opted-in threads, self messages, replays, and locked app.
        assert!(
            is_auto_download_eligible(&ok_msg, false, false, false, &opted_in, "t-other").is_none()
        );
        assert!(is_auto_download_eligible(&ok_msg, true, false, false, &opted_in, "t-1").is_none());
        assert!(is_auto_download_eligible(&ok_msg, false, true, false, &opted_in, "t-1").is_none());
        assert!(is_auto_download_eligible(&ok_msg, false, false, true, &opted_in, "t-1").is_none());

        // Exceeds 20 MB cap -> rejected.
        let mut too_big = ok_msg.clone();
        too_big.attachment.as_mut().unwrap().size = (MAX_AUTO_DOWNLOAD_BYTES + 1) as i64;
        assert!(
            is_auto_download_eligible(&too_big, false, false, false, &opted_in, "t-1").is_none()
        );

        // Non-HTTPS URL -> rejected.
        let mut http_msg = ok_msg;
        http_msg.attachment.as_mut().unwrap().url = "http://cdn.zdn.vn/doc.pdf".into();
        assert!(
            is_auto_download_eligible(&http_msg, false, false, false, &opted_in, "t-1").is_none()
        );
    }

    #[test]
    fn sanitize_thread_subdir_blocks_traversal_and_falls_back_cleanly() {
        assert_eq!(sanitize_thread_subdir("Team / A:B", "t1"), "Team _ A_B");
        assert_eq!(sanitize_thread_subdir("..", "t-42"), "t-42");
        assert_eq!(sanitize_thread_subdir("   ", "t-42"), "t-42");
    }

    #[test]
    fn reserve_unique_download_path_is_collision_free_under_concurrency() {
        let dir = zaly_platform::process::create_private_temp_dir("zaly-reserve-dl").expect("dir");
        let results: Vec<PathBuf> = std::thread::scope(|s| {
            let handles: Vec<_> = (0..4)
                .map(|_| s.spawn(|| reserve_unique_download_path(&dir, "dup.png").unwrap()))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let names: HashSet<String> = results
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 4);
        assert!(names.contains("dup.png"));
        assert!(names.contains("dup (1).png"));
        assert!(names.contains("dup (2).png"));
        assert!(names.contains("dup (3).png"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
