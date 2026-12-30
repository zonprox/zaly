//! One-on-one ZRTC voice/video call and screen-sharing actions.

use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::ports::platform::SoundPort;

use crate::AppRegistry;
use crate::actions::{lang_of, now_ms, sleep_ms_bg, toast_async_if_guard};
use crate::runtime::spawn_bg;
use crate::stores::types::{AppEvent, CallUi};

fn emit_call_sync(reg: &AppRegistry, cx: &mut App) {
    let shell_settings = reg.settings.read(cx).shell_settings.clone();
    reg.call.update(cx, |c, cx| {
        cx.emit(AppEvent::SyncIncomingCallWindow(
            c.incoming_popup_state(&shell_settings),
        ));
        cx.emit(AppEvent::SyncActiveCallWindow(c.active_call_snapshot()));
        cx.notify();
    });
}

fn end_call_cleanup(reg: &AppRegistry, cid: u64, is_incoming: bool, cx: &mut App) {
    let still = reg.call.read(cx).call_state.as_ref().is_some_and(|c| {
        c.call_id == cid
            && if is_incoming {
                c.state == "incoming-ended"
            } else {
                c.state == "ended"
            }
    });
    if still {
        reg.call.update(cx, |c, cx| {
            c.call_state = None;
            cx.notify();
        });
        emit_call_sync(reg, cx);
        reg.engine.calls().clear_frames_prefix("call:");
    }
}

pub fn start_call(video: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(th) = reg.conversation.read(cx).active_thread().cloned() else {
        return;
    };
    if th.group {
        reg.overlay.update(cx, |o, cx| {
            o.open_modal(crate::stores::types::ActiveModal::GroupCallPick);
            cx.notify();
        });
        return;
    }
    if th.oa || th.cloud {
        let lang = reg.lang(cx);
        reg.show_toast(
            t(
                lang,
                "Không thể gọi tới hội thoại này",
                "Cannot call this conversation",
            ),
            true,
            cx,
        );
        return;
    }
    start_call_with_peer(th.id, th.name, th.avatar, video, cx);
}

pub fn start_call_with_peer(
    peer_uid: String,
    peer_name: String,
    peer_avatar: String,
    video: bool,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || peer_uid.trim().is_empty() {
        return;
    }
    {
        let c = reg.call.read(cx);
        if c.call_state.is_some() || c.group_call.is_some() {
            let lang = reg.lang(cx);
            reg.show_toast(
                t(lang, "Đang có cuộc gọi khác", "Another call is active"),
                true,
                cx,
            );
            return;
        }
    }

    let guard = reg.session_guard(cx);
    crate::actions::call_devices::stop_all_device_tests(cx);

    reg.call.update(cx, |c, cx| {
        c.call_state = Some(CallUi {
            call_id: 0,
            peer_uid: peer_uid.clone(),
            name: peer_name.clone(),
            avatar: peer_avatar.clone(),
            state: "calling".into(),
            video,
            cam_on: video,
            sharing_screen: false,
            peer_cam_on: false,
            peer_muted: false,
            muted: false,
            speaker_off: false,
            minimized: false,
            maximized: false,
            error: String::new(),
            started_ms: now_ms(),
            has_remote_video: false,
            video_w: 0,
            video_h: 0,
            is_portrait: false,
            portrait_streak: 0,
            has_local_video: false,
        });
        cx.notify();
    });
    emit_call_sync(&reg, cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let peer_bg = peer_uid.clone();
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                engine.calls().stop_audio_test();
                engine.calls().stop_camera_preview();
                engine.calls().invite(&peer_bg, video)
            })
            .await
            .map_err(|e| e.to_string())?
        })
        .await;
        match res {
            Ok(Ok(cid)) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    reg.call.update(cx, |c, cx| {
                        if let Some(ref mut cur) = c.call_state
                            && cur.call_id == 0
                            && cur.peer_uid == peer_uid
                        {
                            cur.call_id = cid;
                        }
                        cx.notify();
                    });
                    emit_call_sync(&reg, cx);
                });
            }
            Ok(Err(err)) => {
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        reg.call.update(cx, |c, cx| {
                            c.call_state = None;
                            cx.notify();
                        });
                        emit_call_sync(&reg, cx);
                        reg.show_toast(err, true, cx);
                    }
                });
            }
            Err(err) => {
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        reg.call.update(cx, |c, cx| {
                            c.call_state = None;
                            cx.notify();
                        });
                        emit_call_sync(&reg, cx);
                        reg.show_toast(err.to_string(), true, cx);
                    }
                });
            }
        }
    })
    .detach();
}

pub fn call_accept(video: bool, cx: &mut App) {
    call_accept_opts(video, false, false, cx);
}

pub fn call_accept_opts(video: bool, start_muted: bool, start_cam_off: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let Some(call_id) = reg.call.read(cx).call_state.as_ref().map(|c| c.call_id) else {
        return;
    };
    reg.platform.sound_service().stop_ringtone_loop();
    reg.platform.close_incoming_call_notification();
    crate::actions::call_devices::stop_all_device_tests(cx);

    let effective_cam_off = !video || start_cam_off;
    let guard = reg.session_guard(cx);
    reg.call.update(cx, |c, cx| {
        if let Some(ref mut cur) = c.call_state {
            cur.state = "connecting".into();
            cur.video = video;
            cur.muted = start_muted;
            cur.cam_on = video && !effective_cam_off;
            cur.started_ms = now_ms();
        }
        cx.notify();
    });
    emit_call_sync(&reg, cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let cid_str = call_id.to_string();
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                engine.calls().stop_audio_test();
                engine.calls().stop_camera_preview();
                engine
                    .calls()
                    .accept_with_options(&cid_str, effective_cam_off)?;
                if start_muted {
                    let _ = engine.calls().mute(&cid_str, true);
                }
                Ok::<(), String>(())
            })
            .await
            .map_err(|e| e.to_string())?
        })
        .await;
        match res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        reg.call.update(cx, |c, cx| {
                            if c.call_state.as_ref().is_some_and(|s| s.call_id == call_id) {
                                c.call_state = None;
                            }
                            cx.notify();
                        });
                        emit_call_sync(&reg, cx);
                        reg.show_toast(e, true, cx);
                    }
                });
            }
            Err(e) => {
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        reg.call.update(cx, |c, cx| {
                            if c.call_state.as_ref().is_some_and(|s| s.call_id == call_id) {
                                c.call_state = None;
                            }
                            cx.notify();
                        });
                        emit_call_sync(&reg, cx);
                        reg.show_toast(e.to_string(), true, cx);
                    }
                });
            }
        }
    })
    .detach();
}

pub fn call_decline(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(call_id) = reg.call.read(cx).call_state.as_ref().map(|c| c.call_id) else {
        return;
    };
    reg.platform.sound_service().stop_ringtone_loop();
    reg.platform.close_incoming_call_notification();
    crate::actions::call_devices::stop_all_device_tests(cx);

    let guard = reg.session_guard(cx);
    reg.call.update(cx, |c, cx| {
        if let Some(ref mut cur) = c.call_state {
            cur.state = "incoming-ended".into();
        }
        cx.notify();
    });
    emit_call_sync(&reg, cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let cid_str = call_id.to_string();
        let _ = spawn_bg(async move {
            let _ = tokio::task::spawn_blocking(move || engine.calls().decline(&cid_str)).await;
        })
        .await;
        sleep_ms_bg(450).await;
        cx.update(|cx| {
            if guard.is_valid(reg.session.read(cx)) {
                end_call_cleanup(&reg, call_id, true, cx);
            }
        });
    })
    .detach();
}

pub fn call_decline_with_reply(reply: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let peer_uid = reg
        .call
        .read(cx)
        .call_state
        .as_ref()
        .map(|c| c.peer_uid.clone())
        .unwrap_or_default();
    call_decline(cx);
    let text = reply.trim().to_string();
    if peer_uid.is_empty() || text.is_empty() {
        return;
    }
    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res =
            spawn_bg(async move { engine.messaging().send_text(&peer_uid, &text).await }).await;
        match res {
            Ok(Ok(_)) => {
                let lang = lang_of(&reg, cx);
                toast_async_if_guard(
                    &reg,
                    &guard,
                    t(lang, "Đã gửi tin nhắn trả lời nhanh", "Sent quick reply"),
                    false,
                    cx,
                );
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn call_hangup(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(call_id) = reg.call.read(cx).call_state.as_ref().map(|c| c.call_id) else {
        return;
    };
    reg.platform.sound_service().stop_ringtone_loop();
    reg.platform.close_incoming_call_notification();
    crate::actions::call_devices::stop_all_device_tests(cx);

    let guard = reg.session_guard(cx);
    reg.call.update(cx, |c, cx| {
        if let Some(ref mut cur) = c.call_state {
            cur.state = "ended".into();
        }
        cx.notify();
    });
    emit_call_sync(&reg, cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let cid_str = call_id.to_string();
        let _ = spawn_bg(async move {
            let _ = tokio::task::spawn_blocking(move || engine.calls().hangup(&cid_str)).await;
        })
        .await;
        sleep_ms_bg(450).await;
        cx.update(|cx| {
            if guard.is_valid(reg.session.read(cx)) {
                end_call_cleanup(&reg, call_id, false, cx);
            }
        });
    })
    .detach();
}

pub fn call_toggle_mute(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some((call_id, next_muted)) = reg.call.update(cx, |c, cx| {
        let cur = c.call_state.as_mut()?;
        cur.muted = !cur.muted;
        let res = (cur.call_id, cur.muted);
        cx.notify();
        Some(res)
    }) else {
        return;
    };
    emit_call_sync(&reg, cx);
    let engine = Arc::clone(&reg.engine);
    let cid_str = call_id.to_string();
    spawn_bg(async move {
        let _ =
            tokio::task::spawn_blocking(move || engine.calls().mute(&cid_str, next_muted)).await;
    });
}

pub fn call_toggle_speaker(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(next_off) = reg.call.update(cx, |c, cx| {
        let cur = c.call_state.as_mut()?;
        cur.speaker_off = !cur.speaker_off;
        let res = cur.speaker_off;
        cx.notify();
        Some(res)
    }) else {
        return;
    };
    emit_call_sync(&reg, cx);
    let engine = Arc::clone(&reg.engine);
    spawn_bg(async move {
        let _ = tokio::task::spawn_blocking(move || engine.calls().speaker_off(next_off)).await;
    });
}

pub fn call_toggle_camera(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(next_on) = reg.call.update(cx, |c, cx| {
        let cur = c.call_state.as_mut()?;
        cur.cam_on = !cur.cam_on;
        if cur.cam_on {
            cur.video = true;
            cur.sharing_screen = false;
        } else {
            cur.has_local_video = false;
        }
        let res = cur.cam_on;
        cx.notify();
        Some(res)
    }) else {
        return;
    };
    if !next_on {
        reg.engine.calls().clear_frame("call:local");
    }
    emit_call_sync(&reg, cx);
    let engine = Arc::clone(&reg.engine);
    spawn_bg(async move {
        let _ = tokio::task::spawn_blocking(move || engine.calls().camera(next_on)).await;
    });
}

pub fn call_toggle_screen_share(_source_id: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(next_on) = reg.call.update(cx, |c, cx| {
        let cur = c.call_state.as_mut()?;
        cur.sharing_screen = !cur.sharing_screen;
        if cur.sharing_screen {
            cur.video = true;
            cur.cam_on = false;
        } else {
            cur.has_local_video = false;
        }
        let res = cur.sharing_screen;
        cx.notify();
        Some(res)
    }) else {
        return;
    };
    if !next_on {
        reg.engine.calls().clear_frame("call:local");
    }
    emit_call_sync(&reg, cx);
    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        if let Ok(Err(e)) =
            spawn_bg(async move { engine.calls().screen_share(next_on).await }).await
        {
            toast_async_if_guard(&reg, &guard, e, true, cx);
        }
    })
    .detach();
}

pub fn call_set_audio_device(input: Option<String>, output: Option<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.call.update(cx, |c, cx| {
        if let Some(ref inp) = input {
            c.devices.selected_input = inp.clone();
        }
        if let Some(ref out) = output {
            c.devices.selected_output = out.clone();
        }
        cx.notify();
    });
    let engine = Arc::clone(&reg.engine);
    spawn_bg(async move {
        let _ = tokio::task::spawn_blocking(move || engine.calls().set_audio_device(input, output))
            .await;
    });
}

pub fn call_set_video_device(path: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.call.update(cx, |c, cx| {
        c.devices.selected_video = path.clone();
        cx.notify();
    });
    let engine = Arc::clone(&reg.engine);
    spawn_bg(async move {
        let _ = tokio::task::spawn_blocking(move || engine.calls().set_video_device(&path)).await;
    });
}

pub(crate) fn can_start_load_call_devices(
    logged_in: bool,
    app_locked: bool,
    already_loading: bool,
) -> bool {
    crate::actions::call_devices::can_probe_devices(logged_in, app_locked) && !already_loading
}

pub(crate) fn should_commit_call_devices(
    guard_valid: bool,
    app_locked: bool,
    cur_seq: u64,
    expected_seq: u64,
) -> bool {
    guard_valid && !app_locked && cur_seq == expected_seq
}

pub fn load_call_devices(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let seq = {
        let s = reg.session.read(cx);
        let cur = reg.call.read(cx);
        if !can_start_load_call_devices(s.logged_in, s.app_locked, cur.devices.loading) {
            return;
        }
        reg.call.update(cx, |c, cx| {
            c.devices_req_seq = c.devices_req_seq.wrapping_add(1);
            c.devices.loading = true;
            cx.notify();
            c.devices_req_seq
        })
    };
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                let calls = engine.calls();
                let (inputs, outputs) = calls.list_audio_devices();
                let (saved_in, saved_out) = calls.saved_audio_device_prefs();
                let (def_in, def_out) = calls.default_audio_devices();
                let videos: Vec<(String, String, bool)> = calls
                    .list_video_devices()
                    .into_iter()
                    .map(|v| (v.path, v.label, v.is_ir))
                    .collect();
                let saved_vid = calls.saved_video_device_pref();
                let def_vid = calls.default_video_device();
                crate::stores::CallDevicesSnapshot {
                    loaded: true,
                    loading: false,
                    inputs,
                    outputs,
                    videos,
                    selected_input: if saved_in.is_empty() {
                        def_in
                    } else {
                        saved_in
                    },
                    selected_output: if saved_out.is_empty() {
                        def_out
                    } else {
                        saved_out
                    },
                    selected_video: if saved_vid.is_empty() {
                        def_vid
                    } else {
                        saved_vid
                    },
                }
            })
            .await
        })
        .await;

        cx.update(|cx| {
            let sess = reg.session.read(cx);
            let guard_valid = guard.is_valid(sess);
            let app_locked = sess.app_locked;
            reg.call.update(cx, |c, cx| {
                if !should_commit_call_devices(guard_valid, app_locked, c.devices_req_seq, seq) {
                    if c.devices.loading && (app_locked || !guard_valid) {
                        c.devices.loading = false;
                        cx.notify();
                    }
                    return;
                }
                c.devices.loading = false;
                if let Ok(Ok(snap)) = res {
                    c.devices = snap;
                }
                cx.notify();
            });
        });
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_call_devices_blocks_when_logged_out_or_app_locked() {
        assert!(!can_start_load_call_devices(false, false, false));
        assert!(!can_start_load_call_devices(true, true, false));
        assert!(!can_start_load_call_devices(true, false, true));
        assert!(can_start_load_call_devices(true, false, false));

        assert!(!should_commit_call_devices(true, true, 5, 5));
        assert!(!should_commit_call_devices(false, false, 5, 5));
        assert!(!should_commit_call_devices(true, false, 6, 5));
        assert!(should_commit_call_devices(true, false, 5, 5));
    }
}
