//! Voice message playback and notification sound preview actions.

use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::ports::platform::SoundPort;

use crate::AppRegistry;
use crate::actions::toast_async_if_guard;
use crate::runtime::spawn_bg;

pub fn play_sound_preview(file_name: &str, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.platform.sound_service().play_preview(file_name);
}

pub fn stop_sound_preview(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.platform.sound_service().stop_preview();
}

pub fn stop_voice_playback(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.platform.sound_service().stop_preview();
    let old_tmp = reg.chat.update(cx, |c, cx| {
        let changed = c.playing_voice_url.is_some() || c.voice_elapsed_secs > 0.0;
        c.playing_voice_url = None;
        c.voice_elapsed_secs = 0.0;
        c.voice_duration_secs = 0.0;
        c.voice_playback_gen = c.voice_playback_gen.wrapping_add(1);
        let tmp = c.voice_temp_path.take();
        if changed {
            cx.notify();
        }
        tmp
    });
    if let Some(path) = old_tmp {
        let engine = Arc::clone(&reg.engine);
        spawn_bg(async move {
            let _ = tokio::task::spawn_blocking(move || {
                engine.media().cleanup_voice_temp(&path);
            })
            .await;
        });
    }
}

pub fn toggle_voice_playback(
    url: String,
    raw_msg: String,
    fallback_duration_secs: i64,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || url.trim().is_empty() {
        return;
    }
    let was_playing = reg.chat.read(cx).playing_voice_url.as_deref() == Some(url.as_str());
    stop_voice_playback(cx);
    if was_playing {
        return;
    }
    let fallback_dur = fallback_duration_secs.max(0) as f32;
    let play_gen = reg.chat.update(cx, |c, cx| {
        c.voice_playback_gen = c.voice_playback_gen.wrapping_add(1);
        c.playing_voice_url = Some(url.clone());
        c.voice_elapsed_secs = 0.0;
        c.voice_duration_secs = fallback_dur;
        cx.notify();
        c.voice_playback_gen
    });
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let url_bg = url.clone();
        let raw_bg = raw_msg;
        let res =
            spawn_bg(async move { engine.media().prepare_voice_audio(&url_bg, &raw_bg).await })
                .await;

        match res {
            Ok(Ok(prepared)) => {
                let mut should_play = false;
                let mut effective_dur = fallback_dur;
                cx.update(|cx| {
                    let s = reg.session.read(cx);
                    if !guard.is_valid(s) || s.app_locked {
                        return;
                    }
                    reg.chat.update(cx, |c, cx| {
                        if c.voice_playback_gen != play_gen
                            || c.playing_voice_url.as_deref() != Some(url.as_str())
                        {
                            return;
                        }
                        if let Some(d) = prepared.duration_secs
                            && d > 0.0
                        {
                            effective_dur = d as f32;
                            c.voice_duration_secs = effective_dur;
                        }
                        if prepared.is_temp {
                            c.voice_temp_path = Some(prepared.path.clone());
                        }
                        should_play = true;
                        cx.notify();
                    });
                });

                if !should_play {
                    if prepared.is_temp {
                        let engine_rm = Arc::clone(&reg.engine);
                        let p_rm = prepared.path;
                        let _ = spawn_bg(async move {
                            let _ = tokio::task::spawn_blocking(move || {
                                engine_rm.media().cleanup_voice_temp(&p_rm);
                            })
                            .await;
                        })
                        .await;
                    }
                    return;
                }

                reg.platform
                    .sound_service()
                    .play_preview_path(&prepared.path);
                let started = std::time::Instant::now();
                let mut observed_playing = false;

                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(150))
                        .await;

                    let elapsed = started.elapsed().as_secs_f32();
                    let still_playing_os = reg.platform.sound_service().is_preview_playing();
                    if still_playing_os {
                        observed_playing = true;
                    }
                    let done_by_os = (observed_playing && !still_playing_os)
                        || (!still_playing_os && elapsed >= 0.45);
                    let done_by_dur = effective_dur > 0.0 && elapsed >= effective_dur + 0.4;
                    let done_by_cap = elapsed >= 360.0;

                    let mut keep_going = false;
                    let mut cleanup_path: Option<std::path::PathBuf> = None;
                    cx.update(|cx| {
                        let s = reg.session.read(cx);
                        if !guard.is_valid(s) || s.app_locked {
                            return;
                        }
                        reg.chat.update(cx, |c, cx| {
                            if c.voice_playback_gen != play_gen
                                || c.playing_voice_url.as_deref() != Some(url.as_str())
                            {
                                return;
                            }
                            if done_by_os || done_by_dur || done_by_cap {
                                c.playing_voice_url = None;
                                c.voice_elapsed_secs = 0.0;
                                c.voice_duration_secs = 0.0;
                                cleanup_path = c.voice_temp_path.take();
                                cx.notify();
                            } else {
                                c.voice_elapsed_secs = if effective_dur > 0.0 {
                                    elapsed.min(effective_dur)
                                } else {
                                    elapsed
                                };
                                keep_going = true;
                                cx.notify();
                            }
                        });
                    });

                    if !keep_going {
                        if let Some(p_rm) = cleanup_path {
                            let engine_rm = Arc::clone(&reg.engine);
                            let _ = spawn_bg(async move {
                                let _ = tokio::task::spawn_blocking(move || {
                                    engine_rm.media().cleanup_voice_temp(&p_rm);
                                })
                                .await;
                            })
                            .await;
                        }
                        break;
                    }
                }
            }
            Ok(Err(e)) => {
                cx.update(|cx| {
                    reg.chat.update(cx, |c, cx| {
                        if c.voice_playback_gen == play_gen
                            && c.playing_voice_url.as_deref() == Some(url.as_str())
                        {
                            c.playing_voice_url = None;
                            c.voice_elapsed_secs = 0.0;
                            c.voice_duration_secs = 0.0;
                            cx.notify();
                        }
                    });
                });
                toast_async_if_guard(&reg, &guard, e, true, cx);
            }
            Err(e) => {
                cx.update(|cx| {
                    reg.chat.update(cx, |c, cx| {
                        if c.voice_playback_gen == play_gen
                            && c.playing_voice_url.as_deref() == Some(url.as_str())
                        {
                            c.playing_voice_url = None;
                            c.voice_elapsed_secs = 0.0;
                            c.voice_duration_secs = 0.0;
                            cx.notify();
                        }
                    });
                });
                toast_async_if_guard(&reg, &guard, e.to_string(), true, cx);
            }
        }
    })
    .detach();
}
