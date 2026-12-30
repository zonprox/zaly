//! Multi-monitor screenshot capture dispatch, annotated export actions (copy / save / attach /
//! send with strict `session_gen` validation), and one-shot ShareX-style hotkey probing.

use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model::{AnnotationItem, CaptureMode, CapturedMonitor, CropRect};
use zaly_platform::screenshot::MonitorHint;

use crate::AppRegistry;
use crate::actions::toast_async_if_guard;
use crate::runtime::{
    copy_image_to_clipboard_with_cx, save_file_dialog_native, spawn_bg, write_private_paste_image,
};
use crate::stores::types::AppEvent;

/// Trigger a screenshot capture in either `IncludeWindow` or `HideWindow` mode.
/// `bootstrap` listens for `AppEvent::StartScreenshotCapture` so it can hide the main window
/// cleanly in `HideWindow` mode before calling [`capture_monitor_and_open_editor`].
pub fn request_screenshot(mode: CaptureMode, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    reg.overlay.update(cx, |o, cx| {
        o.close_popovers();
        cx.emit(AppEvent::StartScreenshotCapture(mode));
        cx.notify();
    });
}

/// Capture the active display off-UI-thread (with an optional compositor settle delay when hiding
/// Zaly first) and emit `AppEvent::OpenScreenshotEditor` with the captured single-monitor buffer.
pub fn capture_monitor_and_open_editor(
    hint: Option<MonitorHint>,
    hide_was_active: bool,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        if hide_was_active {
            crate::actions::sleep_ms_bg(240).await;
        }
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                zaly_platform::screenshot::capture_active_monitor(hint)
            })
            .await
            .map_err(|e| e.to_string())?
        })
        .await;

        cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                if hide_was_active {
                    reg.overlay.update(cx, |_, cx| {
                        cx.emit(AppEvent::RestoreAfterScreenshot);
                    });
                }
                return;
            }
            match res {
                Ok(Ok(monitor)) => {
                    reg.overlay.update(cx, |_, cx| {
                        cx.emit(AppEvent::OpenScreenshotEditor {
                            monitor: Arc::new(monitor),
                            hide_was_active,
                        });
                    });
                }
                Ok(Err(err)) => {
                    if hide_was_active {
                        reg.overlay.update(cx, |_, cx| {
                            cx.emit(AppEvent::RestoreAfterScreenshot);
                        });
                    }
                    reg.show_toast(err, true, cx);
                }
                Err(err) => {
                    if hide_was_active {
                        reg.overlay.update(cx, |_, cx| {
                            cx.emit(AppEvent::RestoreAfterScreenshot);
                        });
                    }
                    reg.show_toast(err.to_string(), true, cx);
                }
            }
        });
    })
    .detach();
}

/// Destination action for a finalized annotated screenshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenshotFinishAction {
    CopyClipboard,
    SavePng,
    AttachToComposer,
    SendImmediately,
}

/// Export the cropped & annotated screenshot off-UI-thread and perform `action`, strictly checking
/// `SessionSnapshotGuard` before touching clipboard, composer, or sending to Zalo!
pub fn finish_annotated_screenshot(
    monitor: Arc<CapturedMonitor>,
    crop: CropRect,
    annotations: Vec<AnnotationItem>,
    action: ScreenshotFinishAction,
    restore_main: bool,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let export_res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                engine.media().export_screenshot_annotated(
                    &monitor.rgba,
                    monitor.width_px,
                    monitor.height_px,
                    crop,
                    &annotations,
                )
            })
            .await
            .map_err(|e| e.to_string())?
        })
        .await;

        let exported = match export_res {
            Ok(Ok(exp)) => exp,
            Ok(Err(e)) => {
                toast_async_if_guard(&reg, &guard, e, true, cx);
                return;
            }
            Err(e) => {
                toast_async_if_guard(&reg, &guard, e.to_string(), true, cx);
                return;
            }
        };

        match action {
            ScreenshotFinishAction::CopyClipboard => {
                cx.update(|cx| {
                    let s = reg.session.read(cx);
                    if !guard.is_valid(s) || s.app_locked {
                        return;
                    }
                    let lang = reg.lang(cx);
                    let ok = copy_image_to_clipboard_with_cx(
                        &exported.png_bytes,
                        exported.width as usize,
                        exported.height as usize,
                        exported.rgba,
                        Some(&reg.clipboard),
                        cx,
                    );
                    if restore_main {
                        reg.overlay.update(cx, |_, cx| {
                            cx.emit(AppEvent::RestoreAfterScreenshot);
                        });
                    }
                    if ok {
                        reg.show_toast(
                            t(lang, "Đã sao chép ảnh chụp màn hình", "Screenshot copied"),
                            false,
                            cx,
                        );
                    } else {
                        reg.show_toast(
                            t(
                                lang,
                                "Không thể sao chép ảnh vào clipboard",
                                "Failed to copy screenshot to clipboard",
                            ),
                            true,
                            cx,
                        );
                    }
                });
            }
            ScreenshotFinishAction::SavePng => {
                let lang = reg.lang_async(cx);
                let title = t(lang, "Lưu ảnh chụp màn hình", "Save screenshot").to_string();
                let ts = crate::actions::now_ms();
                let fname = format!("zaly-screenshot-{ts}.png");
                let dl_dir = reg.effective_download_dir();
                let picked =
                    spawn_bg(async move { save_file_dialog_native(&title, &dl_dir, &fname).await })
                        .await
                        .ok()
                        .flatten();
                if let Some(dest) = picked {
                    let png = exported.png_bytes;
                    let write_res =
                        spawn_bg(async move { tokio::fs::write(&dest, &png).await }).await;
                    match write_res {
                        Ok(Ok(())) => toast_async_if_guard(
                            &reg,
                            &guard,
                            t(lang, "Đã lưu ảnh chụp màn hình", "Screenshot saved").to_string(),
                            false,
                            cx,
                        ),
                        Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
                        Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
                    }
                }
                if restore_main {
                    cx.update(|cx| {
                        reg.overlay.update(cx, |_, cx| {
                            cx.emit(AppEvent::RestoreAfterScreenshot);
                        });
                    });
                }
            }
            ScreenshotFinishAction::AttachToComposer | ScreenshotFinishAction::SendImmediately => {
                let png = exported.png_bytes;
                let tmp = spawn_bg(async move {
                    tokio::task::spawn_blocking(move || write_private_paste_image(&png, "png"))
                        .await
                        .ok()
                        .flatten()
                })
                .await
                .ok()
                .flatten();
                let Some(path) = tmp else {
                    toast_async_if_guard(
                        &reg,
                        &guard,
                        "Failed to stage screenshot file".to_string(),
                        true,
                        cx,
                    );
                    return;
                };
                let path_str = path.to_string_lossy().into_owned();
                cx.update(|cx| {
                    let s = reg.session.read(cx);
                    if !guard.is_valid(s) || s.app_locked {
                        crate::runtime::cleanup_paste_temp_files_bg(vec![path]);
                        return;
                    }
                    if restore_main {
                        reg.overlay.update(cx, |_, cx| {
                            cx.emit(AppEvent::RestoreAfterScreenshot);
                        });
                    }
                    if action == ScreenshotFinishAction::SendImmediately {
                        crate::actions::chat_send::send_files_now(vec![path_str], cx);
                    } else {
                        crate::actions::chat_send::queue_pending_files(vec![path_str], cx);
                    }
                });
            }
        }
    })
    .detach();
}

/// Run lightweight one-shot ShareX-style availability probes for a list of hotkey combos off the
/// UI thread (zero background daemons!) and cache results in `SettingsStore.hotkey_probes`.
pub fn probe_hotkeys_once(combos: Vec<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let unique: Vec<String> = {
        let mut out = Vec::new();
        for c in combos {
            let trimmed = c.trim().to_string();
            if !trimmed.is_empty() && !out.contains(&trimmed) {
                out.push(trimmed);
            }
        }
        out
    };
    if unique.is_empty() {
        return;
    }
    cx.spawn(async move |cx: &mut AsyncApp| {
        let results = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                unique
                    .into_iter()
                    .map(|combo| {
                        let avail = zaly_platform::hotkey_probe::probe_hotkey_availability(&combo);
                        (combo, avail)
                    })
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_default()
        })
        .await
        .unwrap_or_default();

        cx.update(|cx| {
            reg.settings.update(cx, |s, cx| {
                for (combo, avail) in results {
                    s.hotkey_probes.insert(combo, avail);
                }
                cx.notify();
            });
        });
    })
    .detach();
}
