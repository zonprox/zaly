//! Pre-call audio & camera device enumeration, speaker/mic/loopback testing, webcam preview,
//! video effects/virtual background settings, and deterministic teardown helpers.

use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model::call::AudioTestPhase;
use zalo_domain::model::settings::ShellSettingsPatch;

use crate::AppRegistry;
use crate::runtime::spawn_bg;

pub use super::call_devices_vbg::{
    ensure_selfie_seg_model, pick_and_import_vbg_image, set_video_effects,
};

pub(crate) fn has_active_call(reg: &AppRegistry, cx: &App) -> bool {
    let c = reg.call.read(cx);
    c.call_state.is_some() || c.group_call.is_some()
}

/// Pure helper resolving the selected device ID, always preserving non-empty saved preferences
/// even when that hardware device is temporarily unplugged from the enumerated list.
pub(crate) fn resolve_selected_device_id(
    shell_pref: &str,
    saved_pref: &str,
    fallback_default: &str,
) -> String {
    if !shell_pref.trim().is_empty() {
        shell_pref.to_string()
    } else if !saved_pref.trim().is_empty() {
        saved_pref.to_string()
    } else {
        fallback_default.to_string()
    }
}

/// Pure guard checking whether device probing/preview is allowed in the current session state.
pub(crate) fn can_probe_devices(logged_in: bool, app_locked: bool) -> bool {
    logged_in && !app_locked
}

pub(crate) fn emit_call_sync_from_devices(reg: &AppRegistry, cx: &mut App) {
    crate::event_pump::emit_call_windows(reg, cx);
}

fn active_call_conflict_toast(reg: &AppRegistry, cx: &mut App) {
    let lang = reg.lang(cx);
    reg.show_toast(
        t(
            lang,
            "Không thể kiểm tra thiết bị khi đang có cuộc gọi hoạt động",
            "Cannot test audio or camera while a call is active",
        ),
        true,
        cx,
    );
}

/// Stop all active pre-call audio tests and webcam previews and reset `SettingsStore` flags.
///
/// Safe to invoke idempotently from tab switches, Settings window close, App Lock,
/// `SessionExpired`, logout, and before starting or accepting any 1:1 or group call.
pub fn stop_all_device_tests(cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    reg.settings.update(cx, |s, cx| {
        s.reset_device_tests();
        cx.notify();
    });
    let engine = Arc::clone(&reg.engine);
    spawn_bg(async move {
        let _ = tokio::task::spawn_blocking(move || {
            let calls = engine.calls();
            calls.stop_audio_test();
            calls.stop_camera_preview();
        })
        .await;
    });
}

/// Synchronize `ShellSettings` call device prefs, noise suppression, and video effects into `CallsService`,
/// backfilling empty `ShellSettings` device fields from `zcall-devices.json` when available.
pub fn sync_call_settings_to_engine(cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    let cfg = reg.settings.read(cx).shell_settings.clone();
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let cfg_bg = cfg.clone();
        let eng_bg = Arc::clone(&engine);
        let res = spawn_bg(async move {
            let (backfill_in, backfill_out, backfill_cam, seg_installed) =
                tokio::task::spawn_blocking({
                    let eng = Arc::clone(&eng_bg);
                    let cfg_in = cfg_bg.clone();
                    move || {
                        let calls = eng.calls();
                        let saved = calls.read_device_prefs();
                        let need_in = cfg_in.call_input_device.is_empty() && !saved.mic.is_empty();
                        let need_out =
                            cfg_in.call_output_device.is_empty() && !saved.speaker.is_empty();
                        let need_cam =
                            cfg_in.call_camera_device.is_empty() && !saved.camera.is_empty();

                        let eff_in = if need_in {
                            saved.mic.clone()
                        } else {
                            cfg_in.call_input_device.clone()
                        };
                        let eff_out = if need_out {
                            saved.speaker.clone()
                        } else {
                            cfg_in.call_output_device.clone()
                        };
                        let eff_cam = if need_cam {
                            saved.camera.clone()
                        } else {
                            cfg_in.call_camera_device.clone()
                        };

                        calls.sync_device_prefs(&eff_in, &eff_out, &eff_cam);
                        calls.set_call_noise_suppression(cfg_in.call_noise_suppression);
                        let seg_ok = eng.media().is_selfie_seg_model_installed();
                        (
                            need_in.then_some(saved.mic),
                            need_out.then_some(saved.speaker),
                            need_cam.then_some(saved.camera),
                            seg_ok,
                        )
                    }
                })
                .await
                .map_err(|e| e.to_string())?;
            let _ = eng_bg
                .calls()
                .set_call_video_effects(cfg_bg.video_effects_config())
                .await;
            Ok::<_, String>((backfill_in, backfill_out, backfill_cam, seg_installed))
        })
        .await;

        let Ok(Ok((bf_in, bf_out, bf_cam, seg_installed))) = res else {
            return;
        };
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            reg.settings.update(cx, |s, cx| {
                s.vbg_model_installed = seg_installed;
                cx.notify();
            });
            if bf_in.is_some() || bf_out.is_some() || bf_cam.is_some() {
                let _ = reg.update_shell_settings(
                    &ShellSettingsPatch {
                        call_input_device: bf_in,
                        call_output_device: bf_out,
                        call_camera_device: bf_cam,
                        ..Default::default()
                    },
                    cx,
                );
            }
        });
    })
    .detach();
}

/// Enumerate audio input/output devices, cameras, and segmentation model availability off-UI-thread.
pub fn refresh_audio_video_devices(cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    {
        let s = reg.session.read(cx);
        if !can_probe_devices(s.logged_in, s.app_locked) {
            return;
        }
    }
    let seq = {
        let cur = reg.settings.read(cx);
        if cur.audio_devices_loading {
            return;
        }
        reg.settings.update(cx, |s, cx| {
            s.audio_devices_loading = true;
            s.devices_req_seq = s.devices_req_seq.wrapping_add(1);
            cx.notify();
            s.devices_req_seq
        })
    };
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                let calls = engine.calls();
                let (inputs, outputs) = calls.list_audio_devices();
                let videos: Vec<(String, String, bool)> = calls
                    .list_video_devices()
                    .into_iter()
                    .map(|v| (v.path, v.label, v.is_ir))
                    .collect();
                let saved = calls.read_device_prefs();
                let (def_in, def_out) = calls.default_audio_devices();
                let def_vid = calls.default_video_device();
                let seg_installed = engine.media().is_selfie_seg_model_installed();
                (
                    inputs,
                    outputs,
                    videos,
                    saved,
                    def_in,
                    def_out,
                    def_vid,
                    seg_installed,
                )
            })
            .await
        })
        .await;

        cx.update(|cx| {
            let sess = reg.session.read(cx);
            if !guard.is_valid(sess) || sess.app_locked {
                reg.settings.update(cx, |s, cx| {
                    if s.audio_devices_loading {
                        s.audio_devices_loading = false;
                        cx.notify();
                    }
                });
                return;
            }
            reg.settings.update(cx, |s, cx| {
                if s.devices_req_seq != seq {
                    return;
                }
                s.audio_devices_loading = false;
                if let Ok(Ok((
                    ref inputs,
                    ref outputs,
                    ref videos,
                    ref saved,
                    ref def_in,
                    ref def_out,
                    ref def_vid,
                    seg_installed,
                ))) = res
                {
                    s.audio_input_devices = inputs.clone();
                    s.audio_output_devices = outputs.clone();
                    s.video_devices = videos.clone();
                    s.devices_loaded = true;
                    s.vbg_model_installed = seg_installed;

                    let sel_in = resolve_selected_device_id(
                        &s.shell_settings.call_input_device,
                        &saved.mic,
                        def_in,
                    );
                    let sel_out = resolve_selected_device_id(
                        &s.shell_settings.call_output_device,
                        &saved.speaker,
                        def_out,
                    );
                    let sel_cam = resolve_selected_device_id(
                        &s.shell_settings.call_camera_device,
                        &saved.camera,
                        def_vid,
                    );

                    reg.call.update(cx, |c, _| {
                        c.devices.loaded = true;
                        c.devices.loading = false;
                        c.devices.inputs = inputs.clone();
                        c.devices.outputs = outputs.clone();
                        c.devices.videos = videos.clone();
                        c.devices.selected_input = sel_in;
                        c.devices.selected_output = sel_out;
                        c.devices.selected_video = sel_cam;
                    });
                }
                cx.notify();
            });
        });
    })
    .detach();
}

/// Select the preferred microphone, speaker, or camera device in `ShellSettings` and `CallsService`.
pub fn select_call_device_prefs(
    input: Option<String>,
    output: Option<String>,
    camera: Option<String>,
    cx: &mut App,
) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    {
        let s = reg.session.read(cx);
        if !can_probe_devices(s.logged_in, s.app_locked) {
            return;
        }
    }
    let patch = ShellSettingsPatch {
        call_input_device: input.clone(),
        call_output_device: output.clone(),
        call_camera_device: camera.clone(),
        ..Default::default()
    };
    let next = reg.update_shell_settings(&patch, cx);
    reg.call.update(cx, |c, cx| {
        if let Some(v) = input {
            c.devices.selected_input = v;
        }
        if let Some(v) = output {
            c.devices.selected_output = v;
        }
        if let Some(v) = camera.clone() {
            c.devices.selected_video = v;
        }
        cx.notify();
    });
    if camera.is_some()
        && reg.settings.read(cx).cam_preview_active
        && !reg.settings.read(cx).vbg_model_downloading
    {
        let test_gen = reg.settings.update(cx, |s, _| {
            s.device_test_gen = s.device_test_gen.wrapping_add(1);
            s.device_test_gen
        });
        let cam_dev = next.call_camera_device.clone();
        let vfx = next.video_effects_config();
        let engine = Arc::clone(&reg.engine);
        let guard = reg.session_guard(cx);
        cx.spawn(async move |cx: &mut AsyncApp| {
            let eng_stop = Arc::clone(&engine);
            let res = spawn_bg(async move {
                tokio::task::spawn_blocking(move || {
                    engine.calls().start_camera_preview(&cam_dev, vfx)
                })
                .await
                .map_err(|e| e.to_string())?
            })
            .await;
            cx.update(|cx| {
                let sess = reg.session.read(cx);
                let sett = reg.settings.read(cx);
                if !guard.is_valid(sess)
                    || sess.app_locked
                    || sett.vbg_model_downloading
                    || sett.device_test_gen != test_gen
                {
                    spawn_bg(async move {
                        let _ = tokio::task::spawn_blocking(move || {
                            eng_stop.calls().stop_camera_preview();
                        })
                        .await;
                    });
                    return;
                }
                if let Ok(Err(e)) = res {
                    reg.show_toast(e, true, cx);
                }
            });
        })
        .detach();
    }
}

/// Update microphone noise suppression in `ShellSettings` and active calls / audio test.
pub fn set_call_noise_suppression(enabled: bool, cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    let _ = reg.update_shell_settings(
        &ShellSettingsPatch {
            call_noise_suppression: Some(enabled),
            ..Default::default()
        },
        cx,
    );
    reg.settings.update(cx, |s, cx| {
        s.audio_loopback_ns = enabled;
        cx.notify();
    });
    let engine = Arc::clone(&reg.engine);
    spawn_bg(async move {
        let _ =
            tokio::task::spawn_blocking(move || engine.calls().set_call_noise_suppression(enabled))
                .await;
    });
}

/// Toggle noise suppression live on the active pre-call loopback monitor.
pub fn set_audio_test_noise_suppression(enabled: bool, cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    reg.settings.update(cx, |s, cx| {
        s.audio_loopback_ns = enabled;
        cx.notify();
    });
    let engine = Arc::clone(&reg.engine);
    spawn_bg(async move {
        let _ = tokio::task::spawn_blocking(move || {
            engine.calls().set_audio_test_noise_suppression(enabled)
        })
        .await;
    });
}

/// Play a synthesized chime through the selected speaker device.
pub fn test_speaker_chime(cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    if has_active_call(&reg, cx) {
        active_call_conflict_toast(&reg, cx);
        return;
    }
    let out_dev = reg
        .settings
        .read(cx)
        .shell_settings
        .call_output_device
        .clone();
    let test_gen = reg.settings.update(cx, |s, _| {
        s.device_test_gen = s.device_test_gen.wrapping_add(1);
        s.device_test_gen
    });
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let eng_stop = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || engine.calls().test_speaker_chime(&out_dev))
                .await
                .map_err(|e| e.to_string())?
        })
        .await;
        cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s)
                || s.app_locked
                || reg.settings.read(cx).device_test_gen != test_gen
            {
                spawn_bg(async move {
                    let _ = tokio::task::spawn_blocking(move || eng_stop.calls().stop_audio_test())
                        .await;
                });
                return;
            }
            if let Ok(Err(e)) = res {
                reg.show_toast(e, true, cx);
            }
        });
    })
    .detach();
}

/// Record 4 seconds of microphone PCM from the selected input device for A/B comparison.
pub fn start_mic_record_4s(cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    if has_active_call(&reg, cx) {
        active_call_conflict_toast(&reg, cx);
        return;
    }
    let in_dev = reg
        .settings
        .read(cx)
        .shell_settings
        .call_input_device
        .clone();
    let test_gen = reg.settings.update(cx, |s, cx| {
        s.device_test_gen = s.device_test_gen.wrapping_add(1);
        s.audio_record_ready = false;
        s.audio_test_phase = AudioTestPhase::RecordingMic;
        cx.notify();
        s.device_test_gen
    });
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let eng_stop = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || engine.calls().start_mic_record_4s(&in_dev))
                .await
                .map_err(|e| e.to_string())?
        })
        .await;
        cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s)
                || s.app_locked
                || reg.settings.read(cx).device_test_gen != test_gen
            {
                spawn_bg(async move {
                    let _ = tokio::task::spawn_blocking(move || eng_stop.calls().stop_audio_test())
                        .await;
                });
                return;
            }
            if let Ok(Err(e)) = res {
                reg.settings.update(cx, |s, cx| {
                    s.audio_test_phase = AudioTestPhase::Idle;
                    cx.notify();
                });
                reg.show_toast(e, true, cx);
            }
        });
    })
    .detach();
}

/// Play back the recorded 4-second mic clip (`denoised == false` original vs `denoised == true` filtered).
pub fn play_recorded_compare(denoised: bool, cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    if has_active_call(&reg, cx) {
        active_call_conflict_toast(&reg, cx);
        return;
    }
    let out_dev = reg
        .settings
        .read(cx)
        .shell_settings
        .call_output_device
        .clone();
    let test_gen = reg.settings.update(cx, |s, _| {
        s.device_test_gen = s.device_test_gen.wrapping_add(1);
        s.device_test_gen
    });
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let eng_stop = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                engine.calls().play_recorded_compare(denoised, &out_dev)
            })
            .await
            .map_err(|e| e.to_string())?
        })
        .await;
        cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s)
                || s.app_locked
                || reg.settings.read(cx).device_test_gen != test_gen
            {
                spawn_bg(async move {
                    let _ = tokio::task::spawn_blocking(move || eng_stop.calls().stop_audio_test())
                        .await;
                });
                return;
            }
            if let Ok(Err(e)) = res {
                reg.show_toast(e, true, cx);
            }
        });
    })
    .detach();
}

/// Start real-time microphone -> denoiser -> speaker loopback monitoring.
pub fn start_audio_loopback(cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    if has_active_call(&reg, cx) {
        active_call_conflict_toast(&reg, cx);
        return;
    }
    let (in_dev, out_dev, ns) = {
        let s = reg.settings.read(cx);
        (
            s.shell_settings.call_input_device.clone(),
            s.shell_settings.call_output_device.clone(),
            s.audio_loopback_ns,
        )
    };
    let test_gen = reg.settings.update(cx, |s, _| {
        s.device_test_gen = s.device_test_gen.wrapping_add(1);
        s.device_test_gen
    });
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let eng_stop = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                engine.calls().start_audio_loopback(&in_dev, &out_dev, ns)
            })
            .await
            .map_err(|e| e.to_string())?
        })
        .await;
        cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s)
                || s.app_locked
                || reg.settings.read(cx).device_test_gen != test_gen
            {
                spawn_bg(async move {
                    let _ = tokio::task::spawn_blocking(move || eng_stop.calls().stop_audio_test())
                        .await;
                });
                return;
            }
            if let Ok(Err(e)) = res {
                reg.show_toast(e, true, cx);
            }
        });
    })
    .detach();
}

/// Stop any active speaker test, mic recording, playback comparison, or loopback monitor.
pub fn stop_audio_test(cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    reg.settings.update(cx, |s, cx| {
        s.audio_test_phase = AudioTestPhase::Idle;
        s.audio_test_level = 0.0;
        cx.notify();
    });
    let engine = Arc::clone(&reg.engine);
    spawn_bg(async move {
        let _ = tokio::task::spawn_blocking(move || engine.calls().stop_audio_test()).await;
    });
}

/// Start Settings live webcam preview into `FrameHub` slot `"settings-cam-preview"`.
pub fn start_camera_preview(cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    {
        let s = reg.session.read(cx);
        if !can_probe_devices(s.logged_in, s.app_locked) {
            return;
        }
    }
    if reg.settings.read(cx).vbg_model_downloading {
        let lang = reg.lang(cx);
        reg.show_toast(
            t(
                lang,
                "Đang tải mô hình nền ảo — camera tạm thời tắt",
                "Downloading virtual background model — camera paused",
            ),
            false,
            cx,
        );
        return;
    }
    if has_active_call(&reg, cx) {
        active_call_conflict_toast(&reg, cx);
        return;
    }
    let (cam_dev, vfx) = {
        let s = reg.settings.read(cx);
        (
            s.shell_settings.call_camera_device.clone(),
            s.shell_settings.video_effects_config(),
        )
    };
    let test_gen = reg.settings.update(cx, |s, cx| {
        s.device_test_gen = s.device_test_gen.wrapping_add(1);
        s.cam_preview_active = true;
        cx.notify();
        s.device_test_gen
    });
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let eng_stop = Arc::clone(&engine);
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || engine.calls().start_camera_preview(&cam_dev, vfx))
                .await
                .map_err(|e| e.to_string())?
        })
        .await;
        cx.update(|cx| {
            let sess = reg.session.read(cx);
            let sett = reg.settings.read(cx);
            if !guard.is_valid(sess)
                || sess.app_locked
                || sett.vbg_model_downloading
                || sett.device_test_gen != test_gen
            {
                reg.settings.update(cx, |s, cx| {
                    s.cam_preview_active = false;
                    cx.notify();
                });
                spawn_bg(async move {
                    let _ =
                        tokio::task::spawn_blocking(move || eng_stop.calls().stop_camera_preview())
                            .await;
                });
                return;
            }
            match res {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    reg.settings.update(cx, |s, cx| {
                        s.cam_preview_active = false;
                        cx.notify();
                    });
                    reg.show_toast(e, true, cx);
                }
                Err(e) => {
                    reg.settings.update(cx, |s, cx| {
                        s.cam_preview_active = false;
                        cx.notify();
                    });
                    reg.show_toast(e.to_string(), true, cx);
                }
            }
        });
    })
    .detach();
}

/// Stop Settings live webcam preview and clear its frame buffer.
pub fn stop_camera_preview(cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    reg.settings.update(cx, |s, cx| {
        s.cam_preview_active = false;
        s.cam_preview_seq = 0;
        s.cam_preview_width = 0;
        s.cam_preview_height = 0;
        cx.notify();
    });
    let engine = Arc::clone(&reg.engine);
    spawn_bg(async move {
        let _ = tokio::task::spawn_blocking(move || engine.calls().stop_camera_preview()).await;
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stores::SettingsStore;
    use zalo_domain::model::settings::{ShellSettings, UpdateState};

    #[test]
    fn reset_device_tests_clears_transient_audio_and_camera_preview_state() {
        let mut store = SettingsStore::new(ShellSettings::default(), UpdateState::default());
        store.audio_test_phase = AudioTestPhase::Loopback;
        store.audio_test_level = 0.75;
        store.audio_record_ready = true;
        store.cam_preview_active = true;
        store.cam_preview_seq = 42;
        store.cam_preview_width = 640;
        store.cam_preview_height = 480;
        store.vbg_model_error = "network error".into();
        let prev_gen = store.device_test_gen;

        store.reset_device_tests();

        assert_eq!(store.device_test_gen, prev_gen + 1);
        assert_eq!(store.audio_test_phase, AudioTestPhase::Idle);
        assert_eq!(store.audio_test_level, 0.0);
        assert!(!store.audio_record_ready);
        assert!(!store.cam_preview_active);
        assert_eq!(store.cam_preview_seq, 0);
        assert_eq!(store.cam_preview_width, 0);
        assert_eq!(store.cam_preview_height, 0);
        assert!(store.vbg_model_error.is_empty());
    }

    #[test]
    fn device_probing_is_blocked_when_logged_out_or_app_locked() {
        assert!(!can_probe_devices(false, false));
        assert!(!can_probe_devices(false, true));
        assert!(!can_probe_devices(true, true));
        assert!(can_probe_devices(true, false));
    }

    #[test]
    fn unplugged_saved_device_id_is_preserved_without_fallback_overwrite() {
        assert_eq!(
            resolve_selected_device_id("alsa_input.usb_headset_42", "", "default"),
            "alsa_input.usb_headset_42"
        );
        assert_eq!(
            resolve_selected_device_id("", "/dev/video99", "/dev/video0"),
            "/dev/video99"
        );
        assert_eq!(resolve_selected_device_id("", "", "default"), "default");
    }
}
