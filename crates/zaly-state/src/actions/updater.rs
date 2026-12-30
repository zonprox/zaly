//! Background & manual auto-updater actions routed through `PlatformServices::updater()`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model::settings::{UpdatePhase, UpdateRelease};
use zalo_domain::ports::platform::UpdaterPort;

use crate::AppRegistry;
use crate::actions::sleep_ms_bg;
use crate::runtime::spawn_bg;

/// Delay slightly after startup so boot login/sync runs unimpeded.
pub fn start_background_update_check(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let platform = Arc::clone(&reg.platform);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let _ = spawn_bg(async move {
            platform.updater().cleanup_stale_files();
            sleep_ms_bg(4_500).await;
        })
        .await;

        let auto_enabled = cx.update(|cx| reg.settings.read(cx).shell_settings.auto_check_updates);
        if !auto_enabled {
            return;
        }

        cx.update(|cx| check_for_updates_now(false, cx));
    })
    .detach();
}

/// Check GitHub Releases for a newer version of Zaly.
pub fn check_for_updates_now(manual: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let current_phase = reg.settings.read(cx).update_state.phase.clone();
    if matches!(
        current_phase,
        UpdatePhase::Checking | UpdatePhase::Downloading { .. } | UpdatePhase::Applying(_)
    ) {
        return;
    }

    let install_kind = reg.platform.updater().install_kind();
    let lang = reg.lang(cx);
    reg.settings.update(cx, |s, cx| {
        s.update_state.phase = UpdatePhase::Checking;
        s.update_state.install_kind = install_kind;
        s.update_state.last_checked_hm = Some(zaly_platform::updater::now_hhmm());
        cx.notify();
    });

    let platform = Arc::clone(&reg.platform);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { platform.updater().check_for_updates_async().await }).await;
        cx.update(|cx| {
            let checked_at = Some(zaly_platform::updater::now_hhmm());
            match res {
                Ok(Ok(Some(release))) => {
                    let ver = release.version.clone();
                    let can_self_replace = reg.platform.updater().install_kind().can_self_replace();
                    reg.settings.update(cx, |s, cx| {
                        s.update_state.phase = UpdatePhase::Available(release);
                        s.update_state.last_checked_hm = checked_at;
                        cx.notify();
                    });
                    if !manual && can_self_replace {
                        start_download_update(cx);
                    } else if manual {
                        let msg = if lang.is_en() {
                            format!("New Zaly v{ver} is available")
                        } else {
                            format!("Đã có phiên bản mới Zaly v{ver}")
                        };
                        reg.show_toast(msg, false, cx);
                    }
                }
                Ok(Ok(None)) => {
                    reg.settings.update(cx, |s, cx| {
                        s.update_state.phase = UpdatePhase::UpToDate;
                        s.update_state.last_checked_hm = checked_at;
                        cx.notify();
                    });
                    if manual {
                        reg.show_toast(
                            t(
                                lang,
                                "Bạn đang dùng phiên bản Zaly mới nhất",
                                "You are running the latest version of Zaly",
                            ),
                            false,
                            cx,
                        );
                    }
                }
                Ok(Err(err)) => {
                    let message = err.to_string();
                    reg.settings.update(cx, |s, cx| {
                        s.update_state.phase = UpdatePhase::Error(message.clone());
                        s.update_state.last_checked_hm = checked_at;
                        cx.notify();
                    });
                    if manual {
                        let msg = if lang.is_en() {
                            format!("Update check failed: {message}")
                        } else {
                            format!("Kiểm tra cập nhật thất bại: {message}")
                        };
                        reg.show_toast(msg, true, cx);
                    }
                }
                Err(join_err) => {
                    let msg = format!("Background update check task failed: {join_err}");
                    reg.settings.update(cx, |s, cx| {
                        s.update_state.phase = UpdatePhase::Error(msg);
                        cx.notify();
                    });
                }
            }
        });
    })
    .detach();
}

/// Download & verify SHA-256 (plus Ed25519 signature when configured) for an available update.
pub fn start_download_update(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let release: Option<UpdateRelease> = match &reg.settings.read(cx).update_state.phase {
        UpdatePhase::Available(r) => Some(r.clone()),
        _ => None,
    };
    let Some(rel) = release else {
        return;
    };

    let lang = reg.lang(cx);
    let initial_total = rel.size_bytes.unwrap_or(0);
    reg.settings.update(cx, |s, cx| {
        s.update_state.phase = UpdatePhase::Downloading {
            release: rel.clone(),
            downloaded: 0,
            total: initial_total,
        };
        cx.notify();
    });

    let done_bytes = Arc::new(AtomicU64::new(0));
    let total_bytes = Arc::new(AtomicU64::new(initial_total));
    let done_poll = Arc::clone(&done_bytes);
    let total_poll = Arc::clone(&total_bytes);

    let reg_poll = reg.clone();
    let poll_task = cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(120))
                .await;
            let keep_going = cx.update(|cx| {
                let d = done_poll.load(Ordering::Relaxed);
                let tot = total_poll.load(Ordering::Relaxed);
                reg_poll.settings.update(cx, |s, cx| {
                    if let UpdatePhase::Downloading {
                        downloaded, total, ..
                    } = &mut s.update_state.phase
                    {
                        *downloaded = d;
                        if tot > 0 {
                            *total = tot;
                        }
                        cx.notify();
                        true
                    } else {
                        false
                    }
                })
            });
            if !keep_going {
                break;
            }
        }
    });

    let platform = Arc::clone(&reg.platform);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let rel_dl = rel.clone();
        let res = spawn_bg(async move {
            platform
                .updater()
                .download_and_verify_async(&rel_dl, move |d, t| {
                    done_bytes.store(d, Ordering::Relaxed);
                    if t > 0 {
                        total_bytes.store(t, Ordering::Relaxed);
                    }
                })
                .await
        })
        .await;

        drop(poll_task);

        cx.update(|cx| match res {
            Ok(Ok(staged_path)) => {
                let ver = rel.version.clone();
                reg.settings.update(cx, |s, cx| {
                    s.update_state.phase = UpdatePhase::ReadyToRestart {
                        release: rel,
                        staged_path,
                    };
                    cx.notify();
                });
                let msg = if lang.is_en() {
                    format!("Zaly v{ver} downloaded and ready to install")
                } else {
                    format!("Đã tải xong Zaly v{ver} — sẵn sàng cài đặt")
                };
                reg.show_toast(msg, false, cx);
            }
            Ok(Err(err)) => {
                let message = err.to_string();
                reg.settings.update(cx, |s, cx| {
                    s.update_state.phase = UpdatePhase::Error(message.clone());
                    cx.notify();
                });
                let msg = if lang.is_en() {
                    format!("Update download failed: {message}")
                } else {
                    format!("Tải cập nhật thất bại: {message}")
                };
                reg.show_toast(msg, true, cx);
            }
            Err(join_err) => {
                reg.settings.update(cx, |s, cx| {
                    s.update_state.phase =
                        UpdatePhase::Error(format!("Download task panicked: {join_err}"));
                    cx.notify();
                });
            }
        });
    })
    .detach();
}

/// Atomically replace the user-writable executable with the verified staged binary and restart.
pub fn apply_staged_update_and_restart(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let ready: Option<(UpdateRelease, PathBuf)> = match &reg.settings.read(cx).update_state.phase {
        UpdatePhase::ReadyToRestart {
            release,
            staged_path,
        } => Some((release.clone(), staged_path.clone())),
        _ => None,
    };
    let Some((rel, staged_path)) = ready else {
        return;
    };

    let lang = reg.lang(cx);
    reg.settings.update(cx, |s, cx| {
        s.update_state.phase = UpdatePhase::Applying(rel.clone());
        cx.notify();
    });

    let platform = Arc::clone(&reg.platform);
    let platform_quit = Arc::clone(&reg.platform);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                platform.updater().apply_and_restart(&rel, &staged_path)
            })
            .await
            .map_err(|e| format!("Failed to join updater thread: {e}"))?
            .map_err(|e| e.to_string())
        })
        .await;

        match res {
            Ok(Ok(())) => {
                platform_quit.mark_quitting();
                cx.update(|cx| cx.quit());
            }
            Ok(Err(message)) => {
                cx.update(|cx| {
                    reg.settings.update(cx, |s, cx| {
                        s.update_state.phase = UpdatePhase::Error(message.clone());
                        cx.notify();
                    });
                    let msg = if lang.is_en() {
                        format!("Failed to install update: {message}")
                    } else {
                        format!("Cài cập nhật thất bại: {message}")
                    };
                    reg.show_toast(msg, true, cx);
                });
            }
            Err(join_err) => {
                cx.update(|cx| {
                    reg.settings.update(cx, |s, cx| {
                        s.update_state.phase =
                            UpdatePhase::Error(format!("Update apply task failed: {join_err}"));
                        cx.notify();
                    });
                });
            }
        }
    })
    .detach();
}
