//! Local multi-language OCR actions (Apple Vision on macOS, PP-OCRv5 on Linux/Windows),
//! on-demand SHA-256 verified language pack management, and Lightbox text auto-detection.

use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model::media::MediaFailureKind;
use zalo_domain::model::{OcrLanguagePack, OcrPackStatus, OcrResult};

use crate::AppRegistry;
use crate::actions::toast_async;
use crate::runtime::spawn_bg;

/// Return `true` when the OS provides built-in zero-download OCR (Apple Vision on macOS).
pub const fn has_native_os_ocr() -> bool {
    zaly_platform::ocr::has_native_os_ocr()
}

/// Refresh cached PP-OCRv5 pack installation statuses off the UI thread (once on Settings open
/// or after download/delete, avoiding per-frame filesystem checks).
pub fn refresh_ocr_pack_statuses(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let engine = Arc::clone(&reg.engine);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let statuses = spawn_bg(async move {
            tokio::task::spawn_blocking(move || engine.media().ocr_pack_statuses())
                .await
                .unwrap_or_default()
        })
        .await
        .unwrap_or_default();
        cx.update(|cx| {
            reg.settings.update(cx, |s, cx| {
                for (pack, st) in statuses {
                    if !matches!(
                        s.ocr_pack_statuses.get(&pack),
                        Some(OcrPackStatus::Downloading { .. })
                    ) {
                        s.ocr_pack_statuses.insert(pack, st);
                    }
                }
                s.ocr_pack_status_loaded = true;
                cx.notify();
            });
        });
    })
    .detach();
}

/// Download a PP-OCRv5 language pack (+ universal detector if missing) over HTTPS with SHA-256 check.
pub fn download_ocr_pack(pack: OcrLanguagePack, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if matches!(
        reg.settings.read(cx).ocr_pack_statuses.get(&pack),
        Some(OcrPackStatus::Downloading { .. })
    ) {
        return;
    }
    reg.settings.update(cx, |s, cx| {
        s.ocr_pack_statuses
            .insert(pack, OcrPackStatus::Downloading { pct: 1 });
        cx.notify();
    });

    let engine = Arc::clone(&reg.engine);
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<u8>();
    cx.spawn(async move |cx: &mut AsyncApp| {
        let eng_bg = Arc::clone(&engine);
        let handle = crate::runtime::spawn_bg(async move {
            eng_bg
                .media()
                .download_ocr_pack(pack, move |pct| {
                    let _ = tx.send(pct);
                })
                .await
        });
        while let Some(pct) = rx.recv().await {
            cx.update(|cx| {
                reg.settings.update(cx, |s, cx| {
                    s.ocr_pack_statuses
                        .insert(pack, OcrPackStatus::Downloading { pct });
                    cx.notify();
                });
            });
        }
        let res = handle.await;
        cx.update(|cx| {
            let lang = reg.lang(cx);
            match res {
                Ok(Ok(())) => {
                    reg.settings.update(cx, |s, cx| {
                        s.ocr_pack_statuses.insert(pack, OcrPackStatus::Installed);
                        cx.notify();
                    });
                    reg.show_toast(
                        if lang.is_en() {
                            format!("Downloaded OCR pack: {}", pack.label(lang))
                        } else {
                            format!("Đã tải gói OCR: {}", pack.label(lang))
                        },
                        false,
                        cx,
                    );
                }
                Ok(Err(err)) => {
                    reg.settings.update(cx, |s, cx| {
                        s.ocr_pack_statuses
                            .insert(pack, OcrPackStatus::Error(err.clone()));
                        cx.notify();
                    });
                    reg.show_toast(err, true, cx);
                }
                Err(err) => {
                    let msg = err.to_string();
                    reg.settings.update(cx, |s, cx| {
                        s.ocr_pack_statuses
                            .insert(pack, OcrPackStatus::Error(msg.clone()));
                        cx.notify();
                    });
                    reg.show_toast(msg, true, cx);
                }
            }
        });
    })
    .detach();
}

/// Delete a downloaded PP-OCRv5 language pack from disk and update the in-memory status cache.
pub fn delete_ocr_pack(pack: OcrLanguagePack, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let engine = Arc::clone(&reg.engine);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || engine.media().delete_ocr_pack(pack))
                .await
                .map_err(|e| e.to_string())?
        })
        .await;
        match res {
            Ok(Ok(())) => {
                cx.update(|cx| {
                    reg.settings.update(cx, |s, cx| {
                        s.ocr_pack_statuses
                            .insert(pack, OcrPackStatus::NotInstalled);
                        cx.notify();
                    });
                });
            }
            Ok(Err(e)) => toast_async(&reg, e, true, cx),
            Err(e) => toast_async(&reg, e.to_string(), true, cx),
        }
    })
    .detach();
}

/// Immediately unload any cached local PP-OCRv5 model off the UI thread and purge allocator RAM.
pub fn unload_ocr_model_now(cx: &mut App) {
    if let Some(reg) = AppRegistry::try_get(cx).cloned() {
        reg.unload_ocr_model_now();
    }
}

/// Cancel any pending debounced OCR model unload timer (e.g., when reopening a media viewer).
pub fn cancel_scheduled_ocr_unload(cx: &mut App) {
    if let Some(reg) = AppRegistry::try_get(cx) {
        reg.cancel_scheduled_ocr_unload();
    }
}

/// Schedule an OCR model unload 30 seconds after closing Lightbox or standalone Media Viewer.
/// Re-opening a viewer or invoking OCR within 30s cancels the pending unload via `ocr_unload_gen`.
pub fn schedule_ocr_unload_after_viewer_close(cx: &mut App) {
    if let Some(reg) = AppRegistry::try_get(cx).cloned() {
        reg.schedule_ocr_unload_after_viewer_close(cx);
    }
}

/// Clear HD lightbox buffers, flush dropped GPU textures, shrink SQLite memory, purge allocator
/// pages, and arm the 30-second debounced OCR model unload when closing a media viewer.
pub fn trim_after_media_viewer_close(cx: &mut App) {
    if let Some(reg) = AppRegistry::try_get(cx).cloned() {
        reg.trim_after_media_viewer_close(cx);
    }
}

/// Compact media caches, unload any cached OCR model, shrink SQLite memory, and purge allocator
/// pages immediately when hiding the main window to the system tray.
pub fn trim_for_tray_hide(cx: &mut App) {
    if let Some(reg) = AppRegistry::try_get(cx).cloned() {
        reg.trim_for_tray_hide(cx);
    }
}

/// Core local OCR runner (runs on Tokio blocking thread): macOS Apple Vision -> PP-OCRv5.
pub async fn recognize_bytes_local(
    engine: Arc<zalo_engine::ZaloEngine>,
    pack: OcrLanguagePack,
    image_bytes: Vec<u8>,
) -> Result<OcrResult, String> {
    tokio::task::spawn_blocking(move || {
        if let Some(res) = zaly_platform::ocr::recognize_image_bytes_native(&image_bytes)? {
            return Ok(res);
        }
        engine.media().recognize_ppocr_bytes(pack, &image_bytes)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Crop `monitor` to `crop` and run local OCR off the UI thread, delivering the result back
/// via `on_done` on the GPUI app thread (used by the fullscreen screenshot annotation editor).
pub fn run_ocr_for_monitor_crop(
    monitor: Arc<zalo_domain::model::CapturedMonitor>,
    crop: zalo_domain::model::CropRect,
    on_done: impl FnOnce(Result<OcrResult, String>, &mut App) + 'static,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    reg.cancel_scheduled_ocr_unload();
    let pack = OcrLanguagePack::from_id(&reg.settings.read(cx).shell_settings.ocr_active_pack);
    let engine = Arc::clone(&reg.engine);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let eng1 = Arc::clone(&engine);
        let export = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                eng1.media().export_screenshot_annotated(
                    &monitor.rgba,
                    monitor.width_px,
                    monitor.height_px,
                    crop,
                    &[],
                )
            })
            .await
            .map_err(|e| e.to_string())?
        })
        .await;
        let png_bytes = match export {
            Ok(Ok(e)) => e.png_bytes,
            Ok(Err(err)) => {
                cx.update(|cx| on_done(Err(err), cx));
                return;
            }
            Err(err) => {
                cx.update(|cx| on_done(Err(err.to_string()), cx));
                return;
            }
        };
        let ocr_res = spawn_bg(recognize_bytes_local(engine, pack, png_bytes)).await;
        let final_res = match ocr_res {
            Ok(r) => r,
            Err(err) => Err(err.to_string()),
        };
        cx.update(|cx| on_done(final_res, cx));
    })
    .detach();
}

/// Returns `Some(kind)` when `MediaCache` indicates HD original fetch failed (preview-only fallback).
pub fn is_hd_ocr_blocked(
    cache: &crate::media_cache::MediaCache,
    url: &str,
    rot: u32,
) -> Option<MediaFailureKind> {
    let trimmed = url.trim();
    if trimmed.is_empty() || cache.get_cached(trimmed, 0, rot).is_some() {
        return None;
    }
    cache.failure_kind_of(trimmed, 0, rot).or_else(|| {
        if rot % 360 != 0 && cache.get_cached(trimmed, 0, 0).is_none() {
            cache.failure_kind_of(trimmed, 0, 0)
        } else {
            None
        }
    })
}

/// Run local OCR on an image URL (from Lightbox, Media Viewer, or message context menu) and
/// populate the in-app selectable OCR overlay in `SettingsStore`.
pub fn run_ocr_for_url(url: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if url.trim().is_empty() || !reg.settings.read(cx).shell_settings.ocr_enabled {
        return;
    }
    let rot = reg.overlay.read(cx).media_rot_of(&url);
    if let Some(mc) = cx.try_global::<crate::media_cache::MediaCache>()
        && let Some(kind) = is_hd_ocr_blocked(mc, &url, rot)
    {
        let lang = reg.lang(cx);
        let msg = match kind {
            MediaFailureKind::Expired => t(
                lang,
                "Không thể nhận dạng chữ: ảnh gốc đã hết hạn (chỉ xem trước)",
                "Cannot run OCR: original photo expired (preview only)",
            ),
            MediaFailureKind::Transient => t(
                lang,
                "Không thể nhận dạng chữ: chưa tải được bản gốc HD",
                "Cannot run OCR: HD original unavailable (preview only)",
            ),
        };
        reg.show_toast(msg, true, cx);
        return;
    }
    reg.cancel_scheduled_ocr_unload();
    let pack = OcrLanguagePack::from_id(&reg.settings.read(cx).shell_settings.ocr_active_pack);
    let guard = reg.session_guard(cx);

    reg.settings.update(cx, |s, cx| {
        s.ocr_overlay_open = true;
        s.ocr_overlay_busy = true;
        s.ocr_overlay_text.clear();
        s.ocr_overlay_error.clear();
        cx.notify();
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let url_bg = url.clone();
        let bytes_res = spawn_bg(async move {
            if let Some(local) = url_bg.strip_prefix("file://") {
                let p = std::path::PathBuf::from(local);
                tokio::task::spawn_blocking(move || engine.media().read_bounded_image_for_ocr(&p))
                    .await
                    .map_err(|e| e.to_string())?
            } else {
                engine.media().photo_raw(&url_bg).await
            }
        })
        .await;

        let image_bytes = match bytes_res {
            Ok(Ok(b)) if !b.is_empty() => b,
            Ok(Ok(_)) => {
                set_ocr_overlay_error(&reg, &guard, "Image data is empty".into(), cx);
                return;
            }
            Ok(Err(e)) => {
                set_ocr_overlay_error(&reg, &guard, e, cx);
                return;
            }
            Err(e) => {
                set_ocr_overlay_error(&reg, &guard, e.to_string(), cx);
                return;
            }
        };

        let engine2 = Arc::clone(&reg.engine);
        let ocr_res = spawn_bg(recognize_bytes_local(engine2, pack, image_bytes)).await;
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            let lang = reg.lang(cx);
            reg.settings.update(cx, |s, cx| {
                s.ocr_overlay_busy = false;
                match ocr_res {
                    Ok(Ok(res)) => {
                        s.ocr_overlay_engine = res.engine_label;
                        if res.text.trim().is_empty() {
                            s.ocr_overlay_text.clear();
                            s.ocr_overlay_error = t(
                                lang,
                                "Không tìm thấy chữ trong ảnh này.",
                                "No readable text found in this image.",
                            )
                            .to_string();
                        } else {
                            s.ocr_overlay_text = res.text;
                            s.ocr_overlay_error.clear();
                        }
                    }
                    Ok(Err(err)) => {
                        s.ocr_overlay_error = err;
                    }
                    Err(err) => {
                        s.ocr_overlay_error = err.to_string();
                    }
                }
                cx.notify();
            });
        });
    })
    .detach();
}

fn set_ocr_overlay_error(
    reg: &AppRegistry,
    guard: &crate::runtime::SessionSnapshotGuard,
    err: String,
    cx: &mut AsyncApp,
) {
    cx.update(|cx| {
        if !guard.is_valid(reg.session.read(cx)) {
            return;
        }
        reg.settings.update(cx, |s, cx| {
            s.ocr_overlay_busy = false;
            s.ocr_overlay_error = err;
            cx.notify();
        });
    });
}

/// Close the OCR text overlay in Lightbox / Media Viewer.
pub fn close_ocr_overlay(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.settings.update(cx, |s, cx| {
        s.ocr_overlay_open = false;
        s.ocr_overlay_busy = false;
        s.ocr_overlay_text.clear();
        s.ocr_overlay_error.clear();
        cx.notify();
    });
}

/// Lightweight off-UI-thread check whether the active Lightbox/Media Viewer image likely contains
/// text (cached per URL in `SettingsStore`, strictly guarded by `ocr_enabled && ocr_auto_detect_lightbox`).
pub fn probe_lightbox_text_hint(url: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    {
        let s = reg.settings.read(cx);
        if !s.shell_settings.ocr_enabled
            || !s.shell_settings.ocr_auto_detect_lightbox
            || url.trim().is_empty()
            || s.lightbox_text_hints.contains_key(&url)
        {
            return;
        }
    }
    // Insert provisional false so concurrent renders don't spawn duplicate probes.
    reg.settings.update(cx, |s, _| {
        if s.lightbox_text_hints.len() > 256 {
            s.lightbox_text_hints.clear();
        }
        s.lightbox_text_hints.insert(url.clone(), false);
    });
    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let u = url.clone();
        let has_text = spawn_bg(async move {
            let bytes = if let Some(local) = u.strip_prefix("file://") {
                let p = std::path::PathBuf::from(local);
                let eng = Arc::clone(&engine);
                tokio::task::spawn_blocking(move || eng.media().read_bounded_image_for_ocr(&p))
                    .await
                    .ok()
                    .and_then(Result::ok)?
            } else {
                engine.media().photo_thumb_bytes(&u, 560).await?
            };
            tokio::task::spawn_blocking(move || engine.media().detect_likely_text_in_image(&bytes))
                .await
                .ok()
        })
        .await
        .ok()
        .flatten()
        .unwrap_or(false);

        if has_text {
            cx.update(|cx| {
                if !guard.is_valid(reg.session.read(cx)) {
                    return;
                }
                reg.settings.update(cx, |s, cx| {
                    s.lightbox_text_hints.insert(url, true);
                    cx.notify();
                });
            });
        }
    })
    .detach();
}
