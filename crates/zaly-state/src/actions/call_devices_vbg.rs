//! Virtual background effects, on-demand selfie segmentation download, and device tests.

use std::path::Path;
use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model::call::{VideoEffectsConfig, VirtualBgMode};
use zalo_domain::model::settings::ShellSettingsPatch;

use crate::AppRegistry;
use crate::actions::call_devices::{
    emit_call_sync_from_devices, has_active_call, start_camera_preview, stop_camera_preview,
};
use crate::runtime::{pick_files_native, spawn_bg};

/// Apply updated [`VideoEffectsConfig`] to `ShellSettings`, live preview, and active calls.
/// Triggers on-demand selfie segmentation model download if virtual background is enabled and missing.
pub fn set_video_effects(cfg: VideoEffectsConfig, cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    let patch = ShellSettingsPatch {
        video_mirror: Some(cfg.mirror),
        video_filter: Some(cfg.filter),
        virtual_bg_mode: Some(cfg.virtual_bg),
        virtual_bg_custom_path: Some(cfg.custom_bg_path.clone().unwrap_or_default()),
        ..Default::default()
    };
    let _ = reg.update_shell_settings(&patch, cx);

    let need_model =
        cfg.virtual_bg != VirtualBgMode::None && !reg.settings.read(cx).vbg_model_installed;
    if need_model {
        ensure_selfie_seg_model(cx);
    }
}

/// Download and verify the MediaPipe selfie segmentation ONNX model on demand.
/// Pauses active webcam preview and active call camera feeds until download completes or fails.
pub fn ensure_selfie_seg_model(cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    if reg.settings.read(cx).vbg_model_downloading {
        return;
    }
    let paused_preview = reg.settings.read(cx).cam_preview_active;
    if paused_preview {
        stop_camera_preview(cx);
    }
    let (paused_1v1_call, paused_group_call) = reg.call.update(cx, |c, cx| {
        let p1 = c.call_state.as_mut().and_then(|cur| {
            if cur.cam_on {
                cur.cam_on = false;
                cur.has_local_video = false;
                Some(cur.call_id.to_string())
            } else {
                None
            }
        });
        let pg = c.group_call.as_mut().and_then(|g| {
            if g.cam_on {
                g.cam_on = false;
                Some(g.call_id.clone())
            } else {
                None
            }
        });
        if p1.is_some() || pg.is_some() {
            cx.notify();
        }
        (p1, pg)
    });
    if paused_1v1_call.is_some() || paused_group_call.is_some() {
        emit_call_sync_from_devices(&reg, cx);
        let eng_pause = Arc::clone(&reg.engine);
        let p1_bg = paused_1v1_call.clone();
        let pg_bg = paused_group_call.clone();
        spawn_bg(async move {
            if let Some(cid) = p1_bg {
                let eng1 = Arc::clone(&eng_pause);
                let _ = tokio::task::spawn_blocking(move || {
                    eng1.calls().set_camera_for_call(Some(&cid), false);
                })
                .await;
            }
            if let Some(gid) = pg_bg {
                let _ = eng_pause
                    .calls()
                    .group_set_camera_for_call(Some(&gid), false)
                    .await;
            }
        });
    }
    reg.settings.update(cx, |s, cx| {
        s.vbg_model_downloading = true;
        s.vbg_model_progress = 0;
        s.vbg_model_error.clear();
        cx.notify();
    });

    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);
    let (prog_tx, mut prog_rx) = tokio::sync::mpsc::unbounded_channel::<u8>();

    let reg_prog = reg.clone();
    let guard_prog = guard.clone();
    cx.spawn(async move |cx: &mut AsyncApp| {
        while let Some(pct) = prog_rx.recv().await {
            let keep = cx.update(|cx| {
                if !guard_prog.is_valid(reg_prog.session.read(cx)) {
                    return false;
                }
                reg_prog.settings.update(cx, |s, cx| {
                    s.vbg_model_progress = pct;
                    cx.notify();
                });
                true
            });
            if !keep {
                break;
            }
        }
    })
    .detach();

    cx.spawn(async move |cx: &mut AsyncApp| {
        let eng_dl = Arc::clone(&engine);
        let res = spawn_bg(async move {
            eng_dl
                .media()
                .ensure_selfie_seg_model(move |pct| {
                    let _ = prog_tx.send(pct);
                })
                .await
        })
        .await;

        cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s) {
                return;
            }
            let app_locked = s.app_locked;
            match res {
                Ok(Ok(_path)) => {
                    let vfx = reg.settings.update(cx, |s, cx| {
                        s.vbg_model_installed = true;
                        s.vbg_model_downloading = false;
                        s.vbg_model_progress = 100;
                        s.vbg_model_error.clear();
                        cx.notify();
                        s.shell_settings.video_effects_config()
                    });
                    let eng_fx = Arc::clone(&reg.engine);
                    spawn_bg(async move {
                        let _ = eng_fx.calls().set_call_video_effects(vfx).await;
                    });
                    let lang = reg.lang(cx);
                    reg.show_toast(
                        t(
                            lang,
                            "Đã tải mô hình xoá phông nền",
                            "Virtual background model ready",
                        ),
                        false,
                        cx,
                    );
                }
                Ok(Err(err)) => {
                    reg.settings.update(cx, |s, cx| {
                        s.vbg_model_downloading = false;
                        s.vbg_model_error = err.clone();
                        cx.notify();
                    });
                    reg.show_toast(err, true, cx);
                }
                Err(err) => {
                    let msg = err.to_string();
                    reg.settings.update(cx, |s, cx| {
                        s.vbg_model_downloading = false;
                        s.vbg_model_error = msg.clone();
                        cx.notify();
                    });
                    reg.show_toast(msg, true, cx);
                }
            }
            if !app_locked {
                let (resumed_1v1, resumed_group) = reg.call.update(cx, |c, cx| {
                    let r1 = paused_1v1_call.as_ref().and_then(|cid| {
                        let cur = c.call_state.as_mut()?;
                        if cur.call_id.to_string() == *cid && !cur.cam_on {
                            cur.cam_on = true;
                            Some(cid.clone())
                        } else {
                            None
                        }
                    });
                    let rg = paused_group_call.as_ref().and_then(|gid| {
                        let g = c.group_call.as_mut()?;
                        if g.call_id == *gid && !g.cam_on {
                            g.cam_on = true;
                            Some(gid.clone())
                        } else {
                            None
                        }
                    });
                    if r1.is_some() || rg.is_some() {
                        cx.notify();
                    }
                    (r1, rg)
                });
                if resumed_1v1.is_some() || resumed_group.is_some() {
                    emit_call_sync_from_devices(&reg, cx);
                    let eng_resume = Arc::clone(&reg.engine);
                    spawn_bg(async move {
                        if let Some(cid) = resumed_1v1 {
                            let eng1 = Arc::clone(&eng_resume);
                            let _ = tokio::task::spawn_blocking(move || {
                                eng1.calls().set_camera_for_call(Some(&cid), true);
                            })
                            .await;
                        }
                        if let Some(gid) = resumed_group {
                            let _ = eng_resume
                                .calls()
                                .group_set_camera_for_call(Some(&gid), true)
                                .await;
                        }
                    });
                } else if paused_preview && !has_active_call(&reg, cx) {
                    start_camera_preview(cx);
                }
            }
        });
    })
    .detach();
}

/// Open a native image picker and import a custom virtual background image into account storage.
pub fn pick_and_import_vbg_image(cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let guard = reg.session_guard(cx);
    let lang = reg.lang(cx);
    let title = t(
        lang,
        "Chọn ảnh nền ảo (.png, .jpg, .webp)",
        "Choose Virtual Background Image (.png, .jpg, .webp)",
    )
    .to_string();

    cx.spawn(async move |cx: &mut AsyncApp| {
        let picked = spawn_bg(async move { pick_files_native(&title, true, false).await })
            .await
            .ok()
            .and_then(|v| v.into_iter().next());
        let Some(src) = picked else {
            return;
        };
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                engine
                    .media()
                    .validate_and_import_vbg_image(Path::new(&src))
            })
            .await
            .map_err(|e| e.to_string())?
        })
        .await;

        cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                return;
            }
            match res {
                Ok(Ok(dest_path)) => {
                    let mut cfg = reg.settings.read(cx).shell_settings.video_effects_config();
                    cfg.virtual_bg = VirtualBgMode::Custom;
                    cfg.custom_bg_path = Some(dest_path.to_string_lossy().to_string());
                    set_video_effects(cfg, cx);
                    let lang = reg.lang(cx);
                    reg.show_toast(
                        t(
                            lang,
                            "Đã cập nhật ảnh nền ảo",
                            "Custom virtual background set",
                        ),
                        false,
                        cx,
                    );
                }
                Ok(Err(err)) => reg.show_toast(err, true, cx),
                Err(err) => reg.show_toast(err.to_string(), true, cx),
            }
        });
    })
    .detach();
}
