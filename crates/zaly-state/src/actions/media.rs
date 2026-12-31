//! Media download, lightbox launch, clipboard copy, and file open actions.

use std::path::Path;
use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_content::text::bank_card::vietqr_safe_filename;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::DocumentPreviewError;
use zalo_domain::model::media::MediaFailureKind;
use zalo_domain::model::settings::ShellSettingsPatch;

use crate::AppRegistry;
use crate::actions::chat_helpers::{
    LightboxClickedTarget, build_lightbox_gallery_filtered, file_name_hint, msg_url,
};
use crate::actions::{lang_of, toast_async_if_guard};
use crate::media_decode::decode_clipboard_image_and_png;
use crate::runtime::{
    copy_image_to_clipboard, is_dangerous_executable_ext, open_external, open_local,
    reveal_in_folder, save_file_dialog_native, spawn_bg,
};
use crate::stores::types::{AppEvent, LightboxState};

pub use crate::actions::media_album::{
    album_save_key, hydrate_saved_albums, open_or_extract_received_folder, open_saved_album_folder,
    save_album_to_downloads, save_album_to_picked_folder, save_single_album_tile,
};
#[path = "media_batch.rs"]
pub(crate) mod media_batch;
pub use crate::actions::media_hydrate::{
    fetch_zinstant_payload, hydrate_media_rot_from_disk, resolve_bankcard, resolve_hydrated_rich,
    resolve_link_preview, set_media_rot,
};
pub use crate::actions::media_storage::{clear_account_storage, load_storage_summary};
pub use crate::actions::media_voice::{
    play_sound_preview, stop_sound_preview, stop_voice_playback, toggle_voice_playback,
};
pub use crate::actions::wallpaper::{
    clear_wallpaper, pick_and_set_wallpaper, set_custom_wallpaper_from_file,
    set_wallpaper_brightness, set_wallpaper_preset, set_wallpaper_style,
};
pub use media_batch::{
    DownloadBatchItem, MAX_AUTO_DOWNLOAD_BYTES, download_selected_msgs, extract_downloadable_items,
    has_downloadable_selected_msgs, maybe_auto_download_incoming_message,
};

/// Persist the last successful user-chosen download folder (`last_download_dir`).
pub fn record_last_download_dir(dir: &Path, cx: &mut App) {
    let trimmed = dir.to_string_lossy().trim().to_string();
    if trimmed.is_empty() || !dir.is_dir() {
        return;
    }
    if let Some(reg) = AppRegistry::try_get(cx).cloned() {
        reg.update_shell_settings(
            &ShellSettingsPatch {
                last_download_dir: Some(trimmed),
                ..Default::default()
            },
            cx,
        );
    }
}

/// Normalize HTTP 404/410 CDN expiry errors into a localized `vi`/`en` message.
pub fn map_media_download_error(err: String, lang: Lang) -> String {
    let lower = err.to_ascii_lowercase();
    if lower.contains("__zaly_media_expired__")
        || lower.contains("http 404")
        || lower.contains("http 410")
        || lower.contains("404 not found")
        || lower.contains("410 gone")
    {
        DocumentPreviewError::Expired.localized(lang)
    } else {
        err
    }
}

fn is_safe_external_media_ext(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.trim().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "jpg"
            | "jpeg"
            | "png"
            | "gif"
            | "webp"
            | "bmp"
            | "jxl"
            | "avif"
            | "ico"
            | "mp4"
            | "mov"
            | "webm"
            | "mkv"
            | "m4v"
            | "avi"
    )
}

pub fn download_file_save_as(url: String, suggested_name: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || url.trim().is_empty() {
        return;
    }
    let tid = reg.conversation.read(cx).active.clone().unwrap_or_default();
    if !tid.is_empty() && !reg.conversation.read(cx).is_thread_unlocked(&tid) {
        return;
    }
    let raw_suggested = if url.trim().starts_with("vietqr://") {
        vietqr_safe_filename(&url).unwrap_or_else(|| "vietqr.png".to_string())
    } else {
        suggested_name
    };
    let clean_suggested = zalo_engine::media::sanitize_download_name(&raw_suggested, "");
    let suggested_name = if clean_suggested.is_empty() {
        "download".to_string()
    } else {
        clean_suggested
    };
    let lang = reg.lang(cx);
    let guard = reg.session_guard(cx);
    let title = t(lang, "Lưu tệp", "Save file").to_string();
    let default_dir = reg.platform.effective_download_dir();

    cx.spawn(async move |cx: &mut AsyncApp| {
        let eng_probe = Arc::clone(&reg.engine);
        let url_probe = url.clone();
        let avail =
            spawn_bg(async move { eng_probe.media().check_media_available(&url_probe).await })
                .await;
        let lang_now = lang_of(&reg, cx);
        match avail {
            Ok(Ok(())) => {}
            Ok(Err(MediaFailureKind::Expired)) => {
                toast_async_if_guard(
                    &reg,
                    &guard,
                    t(
                        lang_now,
                        "Tệp hoặc ảnh đã hết hạn trên máy chủ (404/410)",
                        "Media or file has expired on server (404/410)",
                    ),
                    true,
                    cx,
                );
                return;
            }
            Ok(Err(MediaFailureKind::Transient)) | Err(_) => {
                toast_async_if_guard(
                    &reg,
                    &guard,
                    t(
                        lang_now,
                        "Không thể kiểm tra tệp — lỗi mạng tạm thời, vui lòng thử lại",
                        "Temporary network error checking file, please retry",
                    ),
                    true,
                    cx,
                );
                return;
            }
        }
        let still_ok_before_dlg = cx.update(|cx| {
            let s = reg.session.read(cx);
            guard.is_valid(s) && !s.app_locked
        });
        if !still_ok_before_dlg {
            return;
        }

        let picked = spawn_bg(async move {
            save_file_dialog_native(&title, default_dir.as_path(), &suggested_name).await
        })
        .await
        .ok()
        .flatten();
        let Some(dest_path) = picked else {
            return;
        };

        let still_valid = cx.update(|cx| {
            let s = reg.session.read(cx);
            guard.is_valid(s) && !s.app_locked
        });
        if !still_valid {
            return;
        }

        let engine = Arc::clone(&reg.engine);
        let url_bg = url.clone();
        let dest_bg = dest_path;
        let res = spawn_bg(async move {
            engine
                .media()
                .export_media_to_path(&tid, &url_bg, &dest_bg)
                .await
        })
        .await;

        let lang = lang_of(&reg, cx);
        match res {
            Ok(Ok(saved_path)) => {
                let saved_str = saved_path.to_string_lossy().to_string();
                cx.update(|cx| {
                    let s = reg.session.read(cx);
                    if !guard.is_valid(s) || s.app_locked {
                        return;
                    }
                    if let Some(parent) = saved_path.parent() {
                        record_last_download_dir(parent, cx);
                    }
                    reg.chat.update(cx, |c, cx| {
                        c.saved_files.insert(url, saved_str.clone());
                        cx.notify();
                    });
                    let fname = saved_path
                        .file_name()
                        .map(|n| n.to_string_lossy().to_string())
                        .unwrap_or(saved_str);
                    let msg = if lang.is_en() {
                        format!("Saved {fname}")
                    } else {
                        format!("Đã lưu {fname}")
                    };
                    reg.show_toast(msg, false, cx);
                });
            }
            Ok(Err(e)) => {
                toast_async_if_guard(&reg, &guard, map_media_download_error(e, lang), true, cx)
            }
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn open_or_download_file(idx: usize, reveal: bool, cx: &mut App) {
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
    let url = msg_url(&msg).to_string();
    if url.trim().is_empty() {
        return;
    }

    if let Some(existing) = reg.chat.read(cx).saved_files.get(&url).cloned()
        && std::path::Path::new(&existing).exists()
    {
        if reveal || is_dangerous_executable_ext(Path::new(&existing)) {
            reveal_in_folder(&existing);
        } else {
            open_local(&existing);
        }
        return;
    }

    let already_downloading = reg.chat.update(cx, |c, cx| {
        if c.downloading_files.contains(&url) {
            true
        } else {
            c.downloading_files.insert(url.clone());
            c.file_download_progress.insert(url.clone(), (0, None));
            cx.notify();
            false
        }
    });
    if already_downloading {
        return;
    }

    let hint = file_name_hint(&msg);
    let msg_id = msg.id.clone();
    let kind = msg
        .attachment
        .as_ref()
        .map(|a| a.kind.clone())
        .unwrap_or_else(|| "file".into());
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = media_batch::run_thread_download_with_progress(
            &reg,
            &guard,
            media_batch::ThreadDownloadReq {
                tid,
                msg_id,
                kind,
                url: url.clone(),
                hint,
            },
            cx,
        )
        .await;

        cx.update(|cx| {
            reg.chat.update(cx, |c, cx| {
                c.downloading_files.remove(&url);
                c.file_download_progress.remove(&url);
                cx.notify();
            });
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                return;
            }
            match res {
                Ok(Ok(saved_path)) => {
                    let saved_str = saved_path.to_string_lossy().to_string();
                    reg.chat.update(cx, |c, cx| {
                        c.saved_files.insert(url, saved_str.clone());
                        cx.notify();
                    });
                    if reveal || is_dangerous_executable_ext(&saved_path) {
                        reveal_in_folder(&saved_str);
                    } else {
                        open_local(&saved_str);
                    }
                }
                Ok(Err(e)) => {
                    let lang = reg.lang(cx);
                    reg.show_toast(map_media_download_error(e, lang), true, cx);
                }
                Err(e) => reg.show_toast(e.to_string(), true, cx),
            }
        });
    })
    .detach();
}

pub fn view_outside(url: String, is_video: bool, file_name: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || url.trim().is_empty() {
        return;
    }
    if url.starts_with("file://") {
        let local = url.trim_start_matches("file://");
        let p = Path::new(local);
        if is_dangerous_executable_ext(p) || !is_safe_external_media_ext(p) {
            reveal_in_folder(local);
        } else {
            open_local(local);
        }
        return;
    }
    if is_video {
        open_external(&url);
        return;
    }
    let guard = reg.session_guard(cx);
    let raw_hint = if url.trim().starts_with("vietqr://") {
        vietqr_safe_filename(&url).unwrap_or_else(|| "vietqr.png".to_string())
    } else if !file_name.trim().is_empty() {
        file_name
    } else {
        "zaly-media.jpg".to_string()
    };
    let clean_hint = zalo_engine::media::sanitize_download_name(&raw_hint, "");
    let hint = if clean_hint.is_empty() {
        "zaly-media.jpg".to_string()
    } else {
        clean_hint
    };
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move { engine.media().save_original(&url, &hint).await }).await;
        match res {
            Ok(Ok(path)) => {
                let valid = cx.update(|cx| {
                    let s = reg.session.read(cx);
                    guard.is_valid(s) && !s.app_locked
                });
                if valid {
                    if is_dangerous_executable_ext(&path) || !is_safe_external_media_ext(&path) {
                        reveal_in_folder(&path.to_string_lossy());
                    } else {
                        open_local(&path.to_string_lossy());
                    }
                }
            }
            Ok(Err(e)) => {
                let lang = lang_of(&reg, cx);
                toast_async_if_guard(&reg, &guard, map_media_download_error(e, lang), true, cx);
            }
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn download_msg_media(url: String, file_name: String, cx: &mut App) {
    download_file_save_as(url, file_name, cx);
}

pub fn copy_image_url_now(url: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || url.trim().is_empty() {
        return;
    }
    let guard = reg.session_guard(cx);
    let clipboard = reg.clipboard.clone();

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            let bytes = engine
                .media()
                .photo_thumb_bytes(&url, 0)
                .await
                .ok_or_else(|| "Failed to download image bytes".to_string())?;
            tokio::task::spawn_blocking(move || decode_clipboard_image_and_png(&bytes))
                .await
                .map_err(|e| e.to_string())?
        })
        .await;

        let allow = cx.update(|cx| {
            let s = reg.session.read(cx);
            guard.is_valid(s) && !s.app_locked
        });
        if !allow {
            return;
        }

        let lang = lang_of(&reg, cx);
        match res {
            Ok(Ok((png_bytes, w, h, rgba))) => {
                let ok = copy_image_to_clipboard(&png_bytes, w, h, rgba, Some(&clipboard));
                if ok {
                    toast_async_if_guard(
                        &reg,
                        &guard,
                        t(lang, "Đã sao chép ảnh", "Image copied"),
                        false,
                        cx,
                    );
                } else {
                    toast_async_if_guard(
                        &reg,
                        &guard,
                        t(lang, "Không thể sao chép ảnh", "Failed to copy image"),
                        true,
                        cx,
                    );
                }
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn save_url_to_cloud_now(url: String, file_name: String, is_video: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || url.trim().is_empty() {
        return;
    }
    let cached_cloud_id = reg.conversation.read(cx).resolve_cloud_id(&reg.engine);

    let already_inflight = reg.chat.update(cx, |c, _| {
        if c.in_flight_cloud.contains(&url) {
            true
        } else {
            c.in_flight_cloud.insert(url.clone());
            false
        }
    });
    if already_inflight {
        return;
    }

    let guard = reg.session_guard(cx);
    let hint = if url.trim().starts_with("vietqr://") {
        vietqr_safe_filename(&url).unwrap_or_else(|| "vietqr.png".to_string())
    } else if !file_name.trim().is_empty() {
        file_name
    } else if is_video {
        "zaly-cloud.mp4".to_string()
    } else {
        "zaly-cloud.jpg".to_string()
    };

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let url_bg = url.clone();
        let res = spawn_bg(async move {
            let cloud_id = match cached_cloud_id {
                Some(id) => id,
                None => engine.messaging().resolve_cloud_id_for_open().await?,
            };
            engine
                .media()
                .save_media_to_cloud(&cloud_id, &url_bg, &hint)
                .await
        })
        .await;

        let lang = lang_of(&reg, cx);
        cx.update(|cx| {
            reg.chat.update(cx, |c, _| {
                c.in_flight_cloud.remove(&url);
            });
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                return;
            }
            match res {
                Ok(Ok(_)) => reg.show_toast(
                    t(lang, "Đã lưu vào My Documents", "Saved to My Documents"),
                    false,
                    cx,
                ),
                Ok(Err(e)) => reg.show_toast(map_media_download_error(e, lang), true, cx),
                Err(e) => reg.show_toast(e.to_string(), true, cx),
            }
        });
    })
    .detach();
}

pub fn open_media_lightbox(
    clicked_url: String,
    clicked_thumb: String,
    clicked_video: bool,
    clicked_thread_id: String,
    clicked_msg_id: String,
    clicked_cli_id: String,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let thread_unlocked = {
        let conv = reg.conversation.read(cx);
        let check_tid = if !clicked_thread_id.trim().is_empty() {
            clicked_thread_id.as_str()
        } else {
            conv.active.as_deref().unwrap_or("")
        };
        check_tid.is_empty() || conv.is_thread_unlocked(check_tid)
    };
    if !thread_unlocked {
        return;
    }
    let reveal_hidden = reg.chat.read(cx).reveal_hidden_msgs;
    let msgs = reg.chat.read(cx).messages.clone();
    let target = LightboxClickedTarget {
        url: &clicked_url,
        thumb: &clicked_thumb,
        video: clicked_video,
        thread_id: &clicked_thread_id,
        msg_id: &clicked_msg_id,
        cli_id: &clicked_cli_id,
    };
    let lb: LightboxState = build_lightbox_gallery_filtered(&msgs, &target, reveal_hidden);
    reg.overlay.update(cx, |o, cx| {
        o.close_popovers();
        o.bump_lightbox_gen();
        o.lightbox = Some(lb);
        cx.emit(AppEvent::SyncMediaViewerWindow);
        cx.notify();
    });
}

pub fn close_media_lightbox(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.overlay.update(cx, |o, cx| {
        o.bump_lightbox_gen();
        o.lightbox = None;
        cx.emit(AppEvent::SyncMediaViewerWindow);
        cx.notify();
    });
    crate::media_cache::MediaCache::clear_lightbox_hd_on_app(cx);
}

pub fn lookup_saved_file(key: String, title: String, url: String, cx: &mut App) {
    if key.is_empty() {
        return;
    }
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let inserted = reg
        .chat
        .update(cx, |c, _| c.file_disk_checked.insert(key.clone()));
    if !inserted {
        return;
    }
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);

    cx.spawn(async move |cx: &mut AsyncApp| {
        if let Ok(Some(path)) = spawn_bg(async move {
            tokio::task::spawn_blocking(move || engine.media().saved_file(&title, &url))
                .await
                .ok()
                .flatten()
        })
        .await
            && !path.is_empty()
        {
            cx.update(|cx| {
                let s = reg.session.read(cx);
                if !guard.is_valid(s) || s.app_locked {
                    return;
                }
                reg.chat.update(cx, |c, cx| {
                    c.saved_files.insert(key, path);
                    cx.notify();
                });
            });
        }
    })
    .detach();
}

pub fn save_archive_file_for_thread(url: String, hint: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || url.trim().is_empty() {
        return;
    }
    let tid = reg.conversation.read(cx).active.clone().unwrap_or_default();
    if !tid.is_empty() && !reg.conversation.read(cx).is_thread_unlocked(&tid) {
        return;
    }
    let inserted = reg.chat.update(cx, |c, cx| {
        let ok = c.downloading_files.insert(url.clone());
        if ok {
            c.file_download_progress.insert(url.clone(), (0, None));
            cx.notify();
        }
        ok
    });
    if !inserted {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = media_batch::run_thread_download_with_progress(
            &reg,
            &guard,
            media_batch::ThreadDownloadReq {
                tid,
                msg_id: String::new(),
                kind: "file".into(),
                url: url.clone(),
                hint,
            },
            cx,
        )
        .await;

        cx.update(|cx| {
            reg.chat.update(cx, |c, cx| {
                c.downloading_files.remove(&url);
                c.file_download_progress.remove(&url);
                cx.notify();
            });
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                return;
            }
            match res {
                Ok(Ok(saved_path)) => {
                    let saved_str = saved_path.to_string_lossy().to_string();
                    reg.chat.update(cx, |c, cx| {
                        c.saved_files.insert(url, saved_str.clone());
                        cx.notify();
                    });
                    reveal_in_folder(&saved_str);
                }
                Ok(Err(e)) => {
                    let lang = reg.lang(cx);
                    reg.show_toast(map_media_download_error(e, lang), true, cx);
                }
                Err(e) => reg.show_toast(e.to_string(), true, cx),
            }
        });
    })
    .detach();
}

/// Returns `true` only when the Lightbox is still open and currently viewing `expected_src` as a video.
pub fn should_apply_lightbox_video_reload(
    overlay: &crate::stores::OverlayStore,
    expected_src: &str,
) -> bool {
    let trimmed = expected_src.trim();
    if trimmed.is_empty() {
        return false;
    }
    overlay
        .lightbox
        .as_ref()
        .and_then(|lb| lb.current())
        .is_some_and(|item| item.video && item.url.trim() == trimmed)
}

/// Returns `true` only when `lightbox_gen` still matches `expected_lb_gen` AND the Lightbox
/// is currently viewing `expected_src` as a video.
pub fn should_apply_lightbox_video_reload_gen(
    overlay: &crate::stores::OverlayStore,
    expected_src: &str,
    expected_lb_gen: u64,
) -> bool {
    overlay.lightbox_gen == expected_lb_gen
        && should_apply_lightbox_video_reload(overlay, expected_src)
}

async fn download_and_validate_video(
    engine: Arc<zalo_engine::ZaloEngine>,
    url: String,
    hint: String,
) -> Result<std::path::PathBuf, String> {
    let trimmed = url.trim().to_string();
    if !trimmed.starts_with("https://") {
        return Err("only https video links are allowed".to_string());
    }
    let path = engine.media().save_original(&trimmed, &hint).await?;
    let files_dir = engine.media().files_dir();
    let thumbs_dir = engine.media().thumbs_dir();
    let path_chk = path.clone();
    tokio::task::spawn_blocking(move || {
        crate::video_player::validate_playable_video(&path_chk, &files_dir, &thumbs_dir)
    })
    .await
    .map_err(|e| e.to_string())?
}

pub fn download_lightbox_video(
    url: String,
    hint: String,
    on_done: impl FnOnce(Result<std::path::PathBuf, String>, &mut App) + 'static,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let guard = reg.session_guard(cx);
    let lb_gen = reg.overlay.read(cx).lightbox_gen;
    let engine = Arc::clone(&reg.engine);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let url_bg = url.clone();
        let local_res = spawn_bg(download_and_validate_video(engine, url_bg, hint))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                return;
            }
            if !should_apply_lightbox_video_reload_gen(reg.overlay.read(cx), &url, lb_gen) {
                return;
            }
            if local_res.is_err() {
                reg.chat.update(cx, |c, _| {
                    c.file_disk_checked.remove(&url);
                    c.saved_files.remove(&url);
                });
            }
            on_done(local_res, cx);
        });
    })
    .detach();
}

/// Purge any corrupt cached local copy of `src`, re-download it off the UI thread,
/// and invoke `on_done` ONLY if `lightbox_gen` is unchanged and Lightbox is still open on `src`.
pub fn reload_lightbox_video(
    src: String,
    hint: String,
    on_done: impl FnOnce(Result<std::path::PathBuf, String>, &mut App) + 'static,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let lb_gen = reg.overlay.read(cx).lightbox_gen;
    if !should_apply_lightbox_video_reload_gen(reg.overlay.read(cx), &src, lb_gen) {
        return;
    }
    let cached_local = reg.chat.update(cx, |c, _| {
        c.file_disk_checked.remove(&src);
        c.saved_files.remove(&src)
    });
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let src_bg = src.clone();
        let hint_bg = hint.clone();
        let local_res = spawn_bg(async move {
            let eng_purge = Arc::clone(&engine);
            let s_purge = src_bg.clone();
            let h_purge = hint_bg.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let files_dir = eng_purge.media().files_dir();
                let thumbs_dir = eng_purge.media().thumbs_dir();
                if let Some(ref lp) = cached_local {
                    let _ = crate::video_player::purge_corrupt_cached_video_if_managed(
                        Path::new(lp),
                        &files_dir,
                        &thumbs_dir,
                    );
                }
                if let Some(disk_path) = eng_purge.media().saved_file(&h_purge, &s_purge) {
                    let _ = crate::video_player::purge_corrupt_cached_video_if_managed(
                        Path::new(&disk_path),
                        &files_dir,
                        &thumbs_dir,
                    );
                }
            })
            .await;

            download_and_validate_video(engine, src_bg, hint_bg).await
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));

        cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                return;
            }
            if !should_apply_lightbox_video_reload_gen(reg.overlay.read(cx), &src, lb_gen) {
                return;
            }
            if let Ok(ref p) = local_res {
                let p_str = p.to_string_lossy().to_string();
                reg.chat.update(cx, |c, _| {
                    c.saved_files.insert(src.clone(), p_str);
                });
            }
            on_done(local_res, cx);
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stores::OverlayStore;
    use crate::stores::types::LightboxItem;

    #[test]
    fn reload_lightbox_video_guard_rejects_closed_photo_or_mismatched_slide() {
        let mut ov = OverlayStore::new();
        assert!(!should_apply_lightbox_video_reload(
            &ov,
            "https://cdn.zdn.vn/v1.mp4"
        ));

        ov.lightbox = Some(LightboxState {
            items: vec![
                LightboxItem::media(
                    "https://cdn.zdn.vn/p1.jpg".into(),
                    "https://cdn.zdn.vn/p1.jpg".into(),
                    false,
                ),
                LightboxItem::media(
                    "https://cdn.zdn.vn/v1.mp4".into(),
                    "https://cdn.zdn.vn/v1.jpg".into(),
                    true,
                ),
            ],
            index: 0,
        });
        assert!(!should_apply_lightbox_video_reload(
            &ov,
            "https://cdn.zdn.vn/v1.mp4"
        ));

        ov.lightbox.as_mut().unwrap().index = 1;
        let gen1 = ov.bump_lightbox_gen();
        assert!(should_apply_lightbox_video_reload(
            &ov,
            "https://cdn.zdn.vn/v1.mp4"
        ));
        assert!(should_apply_lightbox_video_reload_gen(
            &ov,
            "https://cdn.zdn.vn/v1.mp4",
            gen1
        ));
        assert!(!should_apply_lightbox_video_reload(
            &ov,
            "https://cdn.zdn.vn/other.mp4"
        ));

        // Re-opening or bumping `lightbox_gen` invalidates in-flight reload for even the same URL.
        ov.bump_lightbox_gen();
        assert!(!should_apply_lightbox_video_reload_gen(
            &ov,
            "https://cdn.zdn.vn/v1.mp4",
            gen1
        ));

        ov.lightbox = None;
        assert!(!should_apply_lightbox_video_reload(
            &ov,
            "https://cdn.zdn.vn/v1.mp4"
        ));
    }

    #[test]
    fn validate_playable_video_purges_corrupt_managed_cache_file() {
        let root = zaly_platform::process::create_private_temp_dir("zaly-validate-vid")
            .expect("private dir");
        let files_dir = root.join("files");
        let thumbs_dir = root.join("thumbs");
        std::fs::create_dir_all(&files_dir).unwrap();
        std::fs::create_dir_all(&thumbs_dir).unwrap();

        let bad_mp4 = files_dir.join("cached-broken.mp4");
        std::fs::write(
            &bad_mp4,
            b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42corrupt",
        )
        .unwrap();
        let err = crate::video_player::validate_playable_video(&bad_mp4, &files_dir, &thumbs_dir)
            .expect_err("corrupt managed mp4 must fail validation");
        assert_eq!(err, crate::video_player::VIDEO_CORRUPT_OR_EMPTY_ERR);
        assert!(
            !bad_mp4.exists(),
            "corrupt managed video must be purged so reopening re-downloads cleanly"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn map_media_download_error_localizes_404_and_410_expiry() {
        let vi = map_media_download_error("file download failed: HTTP 404".into(), Lang::Vi);
        assert!(vi.contains("404/410"));
        assert!(vi.contains("hết hạn"));

        let en = map_media_download_error("file download failed: HTTP 410".into(), Lang::En);
        assert!(en.contains("404/410"));
        assert!(en.contains("expired"));

        let other = map_media_download_error("network timeout".into(), Lang::En);
        assert_eq!(other, "network timeout");
    }
}
