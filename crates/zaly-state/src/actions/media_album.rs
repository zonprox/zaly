//! Album bulk-save, persisted `saved_albums` hydration, and received Zalo PC folder extraction.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;

use crate::AppRegistry;
use crate::actions::chat_helpers::{msg_key, msg_url};
use crate::actions::media::download_file_save_as;
use crate::actions::{lang_of, now_ms, toast_async_if_guard};
use crate::runtime::{open_or_create_local_dir, pick_folder_native, reveal_in_folder, spawn_bg};

/// Compute a deterministic, collision-resistant key for an album from `thread_id` and its item URLs.
pub fn album_save_key(thread_id: &str, urls: &[String]) -> String {
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0xaf63_bd4c_8601_b7df;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            h1 ^= b as u64;
            h1 = h1.wrapping_mul(0x0100_0000_01b3);
            h2 = h2.wrapping_mul(0x0100_0000_01b3) ^ (b as u64);
        }
        h1 ^= 0xff;
        h1 = h1.wrapping_mul(0x0100_0000_01b3);
    };
    feed(thread_id.trim().as_bytes());
    feed(&(urls.len() as u64).to_le_bytes());
    for u in urls {
        feed(u.trim().as_bytes());
    }
    format!("album:{h1:016x}{h2:016x}")
}

fn sanitize_subdir_name(raw: &str, fallback: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        .collect();
    let trimmed = clean.trim().trim_matches('.');
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        fallback.to_string()
    } else {
        trimmed.chars().take(80).collect()
    }
}

fn unique_dest_file_in_dir(
    dir: &Path,
    suggested_name: &str,
    used: &mut HashSet<String>,
) -> PathBuf {
    let clean = zalo_engine::media::sanitize_download_name(suggested_name, "");
    let base = if clean.is_empty() {
        "media.bin".to_string()
    } else {
        clean
    };
    let p = Path::new(&base);
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("media");
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");

    let mut candidate = base.clone();
    let mut idx = 2usize;
    while used.contains(&candidate.to_ascii_lowercase()) || dir.join(&candidate).exists() {
        candidate = if ext.is_empty() {
            format!("{stem} ({idx})")
        } else {
            format!("{stem} ({idx}).{ext}")
        };
        idx += 1;
    }
    used.insert(candidate.to_ascii_lowercase());
    dir.join(candidate)
}

fn unique_album_subfolder(base_downloads: &Path, album_title: &str) -> PathBuf {
    let label = sanitize_subdir_name(album_title, "Zaly Album");
    let first = base_downloads.join(&label);
    if !first.exists() {
        return first;
    }
    for n in 2..=999usize {
        let cand = base_downloads.join(format!("{label} ({n})"));
        if !cand.exists() {
            return cand;
        }
    }
    base_downloads.join(format!("{label}-{}", now_ms()))
}

/// Hydrate persisted `saved_albums`, `sent_folder_dirs`, and `extracted_folders` from SQLCipher off UI thread.
pub fn hydrate_saved_albums(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let rows = spawn_bg(async move {
            tokio::task::spawn_blocking(move || engine.messaging().list_saved_albums())
                .await
                .ok()
                .and_then(|r| r.ok())
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default();
        if rows.is_empty() {
            return;
        }
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            reg.chat.update(cx, |c, cx| {
                for row in rows {
                    if let Some(cli) = row.album_key.strip_prefix("folder-src:") {
                        c.sent_folder_dirs.insert(cli.to_string(), row.saved_dir);
                    } else if let Some(mkey) = row.album_key.strip_prefix("folder-ext:") {
                        c.extracted_folders.insert(mkey.to_string(), row.saved_dir);
                    } else {
                        c.saved_albums.insert(row.album_key, row.saved_dir);
                    }
                }
                cx.notify();
            });
        });
    })
    .detach();
}

enum AlbumSaveTarget {
    DownloadsSubfolder {
        base_dir: PathBuf,
        album_title: String,
    },
    PickedDir(PathBuf),
}

/// Save all `(url, suggested_filename)` items in an album into a named subfolder inside Downloads,
/// persist the saved state, and open the destination folder.
pub fn save_album_to_downloads(
    thread_id: String,
    album_key: String,
    album_title: String,
    items: Vec<(String, String)>,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || items.is_empty() {
        return;
    }
    let base_dir = reg.platform.effective_download_dir();
    let title = if album_title.trim().is_empty() {
        format!("Zaly Album {}", now_ms())
    } else {
        album_title
    };
    save_album_into_target(
        thread_id,
        album_key,
        items,
        AlbumSaveTarget::DownloadsSubfolder {
            base_dir,
            album_title: title,
        },
        cx,
    );
}

/// Prompt the user to choose a folder and export all album items into it, persisting `saved_albums`.
pub fn save_album_to_picked_folder(
    thread_id: String,
    album_key: String,
    items: Vec<(String, String)>,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || items.is_empty() {
        return;
    }
    let guard = reg.session_guard(cx);
    let lang = reg.lang(cx);
    let title = t(lang, "Chọn thư mục lưu album", "Choose folder for album").to_string();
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
        cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                return;
            }
            save_album_into_target(
                thread_id,
                album_key,
                items,
                AlbumSaveTarget::PickedDir(PathBuf::from(folder_str)),
                cx,
            );
        });
    })
    .detach();
}

fn save_album_into_target(
    thread_id: String,
    album_key: String,
    items: Vec<(String, String)>,
    target: AlbumSaveTarget,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    let guard = reg.session_guard(cx);
    let lang = reg.lang(cx);
    let count = items.len();
    let is_picked_dir = matches!(target, AlbumSaveTarget::PickedDir(_));
    reg.show_toast(
        if lang.is_en() {
            format!("Saving {count} items…")
        } else {
            format!("Đang lưu {count} ảnh/video…")
        },
        false,
        cx,
    );

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = thread_id.clone();
        let key_bg = album_key.clone();
        let sess_gen = guard.session_gen;
        let res = spawn_bg(async move {
            let dir_bg = match target {
                AlbumSaveTarget::DownloadsSubfolder {
                    base_dir,
                    album_title,
                } => tokio::task::spawn_blocking(move || {
                    unique_album_subfolder(&base_dir, &album_title)
                })
                .await
                .map_err(|e| e.to_string())?,
                AlbumSaveTarget::PickedDir(d) => d,
            };
            tokio::fs::create_dir_all(&dir_bg)
                .await
                .map_err(|e| e.to_string())?;
            let mut used = HashSet::new();
            let mut saved_ok = 0usize;
            let mut last_err: Option<String> = None;
            for (url, name) in items {
                let u = url.trim();
                if u.is_empty() {
                    continue;
                }
                let dir_item = dir_bg.clone();
                let name_item = name.clone();
                let (dest_file, used_next) = tokio::task::spawn_blocking(move || {
                    let mut u_set = used;
                    let df = unique_dest_file_in_dir(&dir_item, &name_item, &mut u_set);
                    (df, u_set)
                })
                .await
                .map_err(|e| e.to_string())?;
                used = used_next;
                match engine
                    .media()
                    .export_media_to_path(&tid_bg, u, &dest_file)
                    .await
                {
                    Ok(_) => saved_ok += 1,
                    Err(e) => last_err = Some(e),
                }
            }
            if saved_ok == 0 {
                return Err(last_err.unwrap_or_else(|| "Failed to save album items".to_string()));
            }
            let dir_str = dir_bg.to_string_lossy().to_string();
            if !key_bg.trim().is_empty() {
                let eng_db = Arc::clone(&engine);
                let k_db = key_bg.clone();
                let d_db = dir_str.clone();
                let _ = tokio::task::spawn_blocking(move || {
                    if eng_db.current_session_gen() == sess_gen {
                        let _ = eng_db
                            .messaging()
                            .upsert_saved_album(&k_db, &d_db, now_ms());
                    }
                })
                .await;
            }
            Ok((saved_ok, dir_str))
        })
        .await;

        let lang = lang_of(&reg, cx);
        match res {
            Ok(Ok((saved_ok, dir_str))) => {
                cx.update(|cx| {
                    let s = reg.session.read(cx);
                    if !guard.is_valid(s) || s.app_locked {
                        return;
                    }
                    if is_picked_dir {
                        crate::actions::media::record_last_download_dir(Path::new(&dir_str), cx);
                    }
                    if !album_key.trim().is_empty() {
                        reg.chat.update(cx, |c, cx| {
                            c.saved_albums.insert(album_key, dir_str.clone());
                            cx.notify();
                        });
                    }
                    let msg = if lang.is_en() {
                        format!("Saved {saved_ok} items")
                    } else {
                        format!("Đã lưu {saved_ok} mục")
                    };
                    reg.show_toast(msg, false, cx);
                    reveal_in_folder(&dir_str);
                });
            }
            Ok(Err(err)) => {
                toast_async_if_guard(
                    &reg,
                    &guard,
                    crate::actions::media::map_media_download_error(err, lang),
                    true,
                    cx,
                );
            }
            Err(err) => toast_async_if_guard(&reg, &guard, err.to_string(), true, cx),
        }
    })
    .detach();
}

/// Save a single tile from a photo/video album via native Save As dialog.
pub fn save_single_album_tile(url: String, suggested_name: String, cx: &mut App) {
    download_file_save_as(url, suggested_name, cx);
}

/// Open an already-saved album folder (checking RAM cache then SQLCipher).
pub fn open_saved_album_folder(album_key: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || album_key.trim().is_empty() {
        return;
    }
    if let Some(cached_dir) = reg.chat.read(cx).saved_albums.get(&album_key).cloned() {
        let guard = reg.session_guard(cx);
        cx.spawn(async move |cx: &mut AsyncApp| {
            let exists = spawn_bg(async move { Path::new(&cached_dir).is_dir() })
                .await
                .unwrap_or(false);
            if exists {
                let dir = cx
                    .update(|cx| reg.chat.read(cx).saved_albums.get(&album_key).cloned())
                    .unwrap_or_default();
                if !dir.is_empty() {
                    reveal_in_folder(&dir);
                }
            } else {
                let lang = lang_of(&reg, cx);
                toast_async_if_guard(
                    &reg,
                    &guard,
                    t(
                        lang,
                        "Thư mục album đã bị di chuyển hoặc xoá",
                        "Saved album folder no longer exists",
                    ),
                    true,
                    cx,
                );
            }
        })
        .detach();
        return;
    }

    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let key_bg = album_key.clone();
        let row_and_exists = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                let row = engine.messaging().get_saved_album(&key_bg).ok().flatten()?;
                let exists = Path::new(&row.saved_dir).is_dir();
                Some((row, exists))
            })
            .await
            .ok()
            .flatten()
        })
        .await
        .ok()
        .flatten();
        let Some((row, exists)) = row_and_exists else {
            return;
        };
        cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                return;
            }
            if exists {
                reg.chat.update(cx, |c, cx| {
                    c.saved_albums.insert(album_key, row.saved_dir.clone());
                    cx.notify();
                });
                reveal_in_folder(&row.saved_dir);
            } else {
                let lang = reg.lang(cx);
                reg.show_toast(
                    t(
                        lang,
                        "Thư mục album đã bị di chuyển hoặc xoá",
                        "Saved album folder no longer exists",
                    ),
                    true,
                    cx,
                );
            }
        });
    })
    .detach();
}

/// Download & safely extract a received Zalo PC folder (`fType == 1`) or open its remembered local source dir.
pub fn open_or_extract_received_folder(idx: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let tid = reg.conversation.read(cx).active.clone().unwrap_or_default();
    if !tid.is_empty() && !reg.conversation.read(cx).is_thread_unlocked(&tid) {
        return;
    }
    let Some(msg) = reg.chat.read(cx).messages.get(idx).cloned() else {
        return;
    };
    let mkey = msg_key(&msg);
    let known_local = {
        let chat = reg.chat.read(cx);
        msg.folder_meta
            .as_ref()
            .and_then(|fm| fm.local_source_dir.clone())
            .or_else(|| chat.sent_folder_dirs.get(&msg.cli_id).cloned())
            .or_else(|| chat.extracted_folders.get(&mkey).cloned())
    };
    if let Some(dir) = known_local.filter(|d| !d.trim().is_empty()) {
        let guard = reg.session_guard(cx);
        let msg_clone = msg.clone();
        let mkey_clone = mkey.clone();
        cx.spawn(async move |cx: &mut AsyncApp| {
            let dir_check = dir.clone();
            let exists = spawn_bg(async move { Path::new(&dir_check).is_dir() })
                .await
                .unwrap_or(false);
            if exists {
                reveal_in_folder(&dir);
                return;
            }
            cx.update(|cx| {
                if guard.is_valid(reg.session.read(cx)) {
                    extract_folder_from_msg(idx, mkey_clone, msg_clone, cx);
                }
            });
        })
        .detach();
        return;
    }

    extract_folder_from_msg(idx, mkey, msg, cx);
}

fn extract_folder_from_msg(
    idx: usize,
    mkey: String,
    msg: zalo_domain::model::Message,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    let fdata_or_url = msg
        .folder_meta
        .as_ref()
        .map(|fm| fm.fdata_json.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| msg_url(&msg).to_string());
    if fdata_or_url.trim().is_empty() {
        let lang = reg.lang(cx);
        reg.show_toast(
            t(
                lang,
                "Không tìm thấy dữ liệu thư mục để giải nén",
                "Missing folder archive source",
            ),
            true,
            cx,
        );
        return;
    }

    let folder_title = msg
        .attachment
        .as_ref()
        .map(|a| a.title.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Zalo Folder")
        .to_string();
    let base_dir = reg.platform.effective_download_dir();
    let guard = reg.session_guard(cx);
    let lang = reg.lang(cx);
    reg.show_toast(
        t(lang, "Đang giải nén thư mục…", "Extracting folder…"),
        false,
        cx,
    );

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let mkey_bg = mkey.clone();
        let sess_gen = guard.session_gen;
        let res = spawn_bg(async move {
            let dest_bg = tokio::task::spawn_blocking(move || {
                unique_album_subfolder(&base_dir, &folder_title)
            })
            .await
            .map_err(|e| e.to_string())?;
            let files = engine
                .messaging()
                .extract_received_folder(&fdata_or_url, &dest_bg)
                .await?;
            let dir_str = dest_bg.to_string_lossy().to_string();
            let eng_db = Arc::clone(&engine);
            let k_db = format!("folder-ext:{mkey_bg}");
            let d_db = dir_str.clone();
            let _ = tokio::task::spawn_blocking(move || {
                if eng_db.current_session_gen() == sess_gen {
                    let _ = eng_db
                        .messaging()
                        .upsert_saved_album(&k_db, &d_db, now_ms());
                }
            })
            .await;
            Ok::<(usize, String), String>((files.len(), dir_str))
        })
        .await;

        let lang = lang_of(&reg, cx);
        match res {
            Ok(Ok((count, dir_str))) => {
                cx.update(|cx| {
                    let s = reg.session.read(cx);
                    if !guard.is_valid(s) || s.app_locked {
                        return;
                    }
                    reg.chat.update(cx, |c, cx| {
                        c.extracted_folders.insert(mkey.clone(), dir_str.clone());
                        if let Some(m) = c.messages.get_mut(idx)
                            && let Some(ref mut fm) = m.folder_meta
                        {
                            fm.local_source_dir = Some(dir_str.clone());
                        }
                        cx.notify();
                    });
                    let msg = if lang.is_en() {
                        format!("Extracted {count} files")
                    } else {
                        format!("Đã giải nén {count} tệp")
                    };
                    reg.show_toast(msg, false, cx);
                    spawn_bg(async move {
                        let _ =
                            tokio::task::spawn_blocking(move || open_or_create_local_dir(&dir_str))
                                .await;
                    });
                });
            }
            Ok(Err(err)) => {
                toast_async_if_guard(
                    &reg,
                    &guard,
                    crate::actions::media::map_media_download_error(err, lang),
                    true,
                    cx,
                );
            }
            Err(err) => toast_async_if_guard(&reg, &guard, err.to_string(), true, cx),
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn album_save_key_is_deterministic_and_thread_scoped() {
        let urls = vec![
            "https://cdn.zdn.vn/a.jpg".to_string(),
            "https://cdn.zdn.vn/b.jpg".to_string(),
        ];
        let k1 = album_save_key("t1", &urls);
        let k2 = album_save_key("t1", &urls);
        let k3 = album_save_key("t2", &urls);
        assert_eq!(k1, k2);
        assert_ne!(k1, k3);
        assert!(k1.starts_with("album:"));
    }
}
