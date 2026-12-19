//! Folder zip packaging (private 0700/0600 temp file + RAII Drop cleanup) and contact card sending.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;

use crate::AppRegistry;
use crate::actions::{lang_of, now_ms, toast_async_if_guard};
use crate::runtime::{pick_folder_native, spawn_bg};
use crate::stores::types::AppEvent;

const MAX_FOLDER_ZIP_FILES: usize = 2_000;
const MAX_FOLDER_ZIP_BYTES: u64 = 95 * 1024 * 1024;

pub(crate) struct TempFileCleanupGuard(Option<PathBuf>);

impl TempFileCleanupGuard {
    pub(crate) fn new(path: PathBuf) -> Self {
        Self(Some(path))
    }

    pub(crate) fn path(&self) -> Option<&Path> {
        self.0.as_deref()
    }
}

impl Drop for TempFileCleanupGuard {
    fn drop(&mut self) {
        if let Some(p) = self.0.take() {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Pick a local folder via native OS picker, package it cleanly into a bounded private `.zip`
/// archive (skipping symlinks, sanitizing reserved Windows names, capping file count & bytes),
/// upload it via the standard file send pipeline, and delete the temporary archive afterward.
pub fn pick_folder(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.conversation.read(cx).active.is_none() {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    if !crate::actions::chat_send::ensure_can_send_in_thread(&reg, &tid, cx) {
        return;
    }
    let guard = reg.session_guard(cx);
    let lang = reg.lang(cx);
    let title = t(lang, "Chọn thư mục để gửi", "Choose folder to send").to_string();

    cx.spawn(async move |cx: &mut AsyncApp| {
        let picked = spawn_bg(async move { pick_folder_native(&title, None).await })
            .await
            .ok()
            .flatten();
        let Some(folder_path) = picked else {
            return;
        };
        cx.update(|cx| {
            let s = reg.session.read(cx);
            if guard.is_valid(s) && !s.app_locked {
                send_folders_now(vec![folder_path], cx);
            }
        });
    })
    .detach();
}

/// Package one or more local folders into bounded private `.zip` archives and send each via the
/// standard file send pipeline (used by both the folder picker and chat drag-and-drop).
pub fn send_folders_now(folder_paths: Vec<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || folder_paths.is_empty() {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    if !crate::actions::chat_send::ensure_can_send_in_thread(&reg, &tid, cx) {
        return;
    }
    let guard = reg.session_guard(cx);
    let lang = reg.lang(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        for folder_path in folder_paths {
            let valid = cx.update(|cx| {
                let s = reg.session.read(cx);
                guard.is_valid(s) && !s.app_locked
            });
            if !valid {
                return;
            }
            let folder_name = Path::new(&folder_path)
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| folder_path.clone());
            toast_async_if_guard(
                &reg,
                &guard,
                if lang.is_en() {
                    format!("Packaging folder \"{folder_name}\" to send…")
                } else {
                    format!("Đang nén thư mục \"{folder_name}\" để gửi…")
                },
                false,
                cx,
            );

            let folder_bg = folder_path.clone();
            let packed = spawn_bg(async move {
                tokio::task::spawn_blocking(move || pack_folder_safe_zip(Path::new(&folder_bg)))
                    .await
                    .map_err(|e| e.to_string())?
            })
            .await;

            let zip_guard = match packed {
                Ok(Ok(p)) => TempFileCleanupGuard::new(p),
                Ok(Err(err)) => {
                    toast_async_if_guard(&reg, &guard, err, true, cx);
                    continue;
                }
                Err(err) => {
                    toast_async_if_guard(&reg, &guard, err.to_string(), true, cx);
                    continue;
                }
            };

            let engine = Arc::clone(&reg.engine);
            let tid_bg = tid.clone();
            let send_path = zip_guard
                .path()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            let send_res =
                spawn_bg(async move { engine.media().send_file(&tid_bg, &send_path).await }).await;
            drop(zip_guard);

            match send_res {
                Ok(Ok(cli_id)) => {
                    if !cli_id.trim().is_empty() {
                        let eng_persist = Arc::clone(&reg.engine);
                        let cli_persist = cli_id.clone();
                        let src_persist = folder_path.clone();
                        let sess_gen = guard.session_gen;
                        spawn_bg(async move {
                            let _ = tokio::task::spawn_blocking(move || {
                                if eng_persist.current_session_gen() == sess_gen {
                                    let key = format!("folder-src:{cli_persist}");
                                    let _ = eng_persist.messaging().upsert_saved_album(
                                        &key,
                                        &src_persist,
                                        now_ms(),
                                    );
                                }
                            })
                            .await;
                        });
                    }
                    cx.update(|cx| {
                        if guard.is_valid(reg.session.read(cx)) {
                            if !cli_id.trim().is_empty() {
                                reg.chat.update(cx, |c, _| {
                                    c.sent_folder_dirs
                                        .insert(cli_id.clone(), folder_path.clone());
                                    for m in &mut c.messages {
                                        if m.cli_id == cli_id
                                            && let Some(ref mut fm) = m.folder_meta
                                        {
                                            fm.local_source_dir = Some(folder_path.clone());
                                        }
                                    }
                                });
                            }
                            if reg.conversation.read(cx).active.as_deref() == Some(tid.as_str()) {
                                crate::actions::chat::reload_chat_keep_scroll(tid.clone(), cx);
                                reg.chat.update(cx, |_, cx| {
                                    cx.emit(AppEvent::ScrollChatBottom);
                                });
                            }
                        }
                    });
                }
                Ok(Err(err)) => {
                    toast_async_if_guard(&reg, &guard, err, true, cx);
                }
                Err(err) => {
                    toast_async_if_guard(&reg, &guard, err.to_string(), true, cx);
                }
            }
        }
    })
    .detach();
}

/// Send a Zalo contact business card (`chat.recommended`) into `thread_id`.
pub fn send_contact_card(thread_id: String, uid: String, include_phone: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx)
        || reg.session.read(cx).app_locked
        || thread_id.trim().is_empty()
        || uid.trim().is_empty()
    {
        return;
    }
    if !crate::actions::chat_send::ensure_can_send_in_thread(&reg, &thread_id, cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = thread_id.clone();
        let uid_bg = uid.clone();
        let res = spawn_bg(async move {
            engine
                .messaging()
                .send_contact_card(&tid_bg, &uid_bg, include_phone)
                .await
        })
        .await;
        let lang = lang_of(&reg, cx);
        match res {
            Ok(Ok(_)) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    if reg.conversation.read(cx).active.as_deref() == Some(thread_id.as_str()) {
                        crate::actions::chat::reload_chat_keep_scroll(thread_id.clone(), cx);
                        reg.chat.update(cx, |_, cx| {
                            cx.emit(AppEvent::ScrollChatBottom);
                        });
                    }
                    reg.show_toast(
                        t(lang, "Đã gửi danh thiếp", "Business card sent"),
                        false,
                        cx,
                    );
                });
                crate::actions::chat::refresh_threads_async(&reg, &guard, cx).await;
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub(crate) fn sanitize_zip_segment(raw: &str) -> Option<String> {
    let clean: String = raw
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        .collect();
    let trimmed = clean.trim().trim_end_matches('.');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return None;
    }
    let stem_upper = trimmed
        .split('.')
        .next()
        .unwrap_or(trimmed)
        .to_ascii_uppercase();
    let is_win_reserved = matches!(
        stem_upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if is_win_reserved {
        Some(format!("_{trimmed}"))
    } else {
        Some(trimmed.to_string())
    }
}

pub(crate) fn pack_folder_safe_zip(folder: &Path) -> Result<PathBuf, String> {
    use std::io::Write as _;
    let folder_name = folder
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(sanitize_zip_segment)
        .unwrap_or_else(|| "folder".to_string());
    let (out_path, file) = zaly_platform::process::create_private_temp_file("zaly-folder", "zip")?;
    let cleanup = TempFileCleanupGuard::new(out_path.clone());
    let mut zw = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);

    let mut file_count = 0usize;
    let mut total_bytes = 0u64;
    let mut stack = vec![(folder.to_path_buf(), folder_name)];

    while let Some((dir, prefix)) = stack.pop() {
        let entries = std::fs::read_dir(&dir).map_err(|e| e.to_string())?;
        for entry in entries.flatten() {
            let p = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&p) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            let Some(seg) = p
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(sanitize_zip_segment)
            else {
                continue;
            };
            let rel = format!("{prefix}/{seg}");
            if meta.is_dir() {
                stack.push((p, rel));
            } else if meta.is_file() {
                file_count += 1;
                if file_count > MAX_FOLDER_ZIP_FILES {
                    return Err(format!("Folder exceeds {MAX_FOLDER_ZIP_FILES} files limit"));
                }
                total_bytes = total_bytes.saturating_add(meta.len());
                if total_bytes > MAX_FOLDER_ZIP_BYTES {
                    return Err("Folder exceeds 95 MiB transfer limit".to_string());
                }
                zw.start_file(rel, opts).map_err(|e| e.to_string())?;
                let mut src = std::fs::File::open(&p).map_err(|e| e.to_string())?;
                std::io::copy(&mut src, &mut zw).map_err(|e| e.to_string())?;
            }
        }
    }
    if file_count == 0 {
        return Err("Folder is empty".to_string());
    }
    zw.flush().map_err(|e| e.to_string())?;
    zw.finish().map_err(|e| e.to_string())?;
    std::mem::forget(cleanup);
    Ok(out_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_zip_segment_rejects_traversal_and_prefixes_win_reserved() {
        assert_eq!(sanitize_zip_segment(".."), None);
        assert_eq!(sanitize_zip_segment("."), None);
        assert_eq!(sanitize_zip_segment("   "), None);
        assert_eq!(
            sanitize_zip_segment("CON.txt"),
            Some("_CON.txt".to_string())
        );
        assert_eq!(sanitize_zip_segment("nul"), Some("_nul".to_string()));
        assert_eq!(
            sanitize_zip_segment("a/b:c*d?.pdf"),
            Some("abcd.pdf".to_string())
        );
    }

    #[test]
    fn pack_folder_safe_zip_packs_files_and_skips_symlinks() {
        let base = zaly_platform::process::create_private_temp_dir("zaly-folder-zip-test")
            .expect("private test dir");
        let sub = base.join("nested");
        std::fs::create_dir_all(&sub).expect("create temp dirs");
        std::fs::write(base.join("hello.txt"), b"hello zaly").expect("write hello.txt");
        std::fs::write(sub.join("CON.md"), b"reserved name").expect("write CON.md");

        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(base.join("hello.txt"), base.join("escape_link"));
        }

        let zip_path = pack_folder_safe_zip(&base).expect("pack folder");
        let file = std::fs::File::open(&zip_path).expect("open zip");
        let mut archive = zip::ZipArchive::new(file).expect("parse zip archive");
        let mut names = Vec::new();
        for i in 0..archive.len() {
            names.push(
                archive
                    .by_index(i)
                    .expect("entry")
                    .name()
                    .expect("utf8 entry name")
                    .into_owned(),
            );
        }
        names.sort();

        assert!(names.iter().any(|n| n.ends_with("/hello.txt")));
        assert!(names.iter().any(|n| n.ends_with("/nested/_CON.md")));
        assert!(
            !names.iter().any(|n| n.contains("escape_link")),
            "symlinks must never be packed into archive"
        );

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let dir_mode = std::fs::metadata(zip_path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
            let file_mode = std::fs::metadata(&zip_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600);
        }

        let guard = TempFileCleanupGuard::new(zip_path.clone());
        assert!(zip_path.exists());
        drop(guard);
        assert!(!zip_path.exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
