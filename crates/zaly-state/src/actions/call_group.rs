//! Group Zavi SFU voice/video call and screen-sharing actions.

use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zalo_domain::ports::platform::SoundPort;
use zalo_engine::{GroupCallRejoinRequest, GroupCallStartRequest};

use crate::AppRegistry;
use crate::actions::{now_ms, sleep_ms_bg, toast_async_if_guard};
use crate::runtime::spawn_bg;
use crate::stores::types::{ActiveModal, AppEvent, GroupMemberUi, GroupUi};

#[derive(Clone, Debug)]
pub struct GroupCallRejoinInput {
    pub call_id: String,
    pub conv_id: String,
    pub host_id: String,
    pub name: String,
    pub avatar: String,
    pub video: bool,
    pub members: Vec<domain::GroupMember>,
}

fn emit_group_call_sync(reg: &AppRegistry, cx: &mut App) {
    let shell_settings = reg.settings.read(cx).shell_settings.clone();
    reg.call.update(cx, |c, cx| {
        cx.emit(AppEvent::SyncIncomingCallWindow(
            c.incoming_popup_state(&shell_settings),
        ));
        cx.emit(AppEvent::SyncActiveCallWindow(c.active_call_snapshot()));
        cx.notify();
    });
}

fn end_group_call_cleanup(reg: &AppRegistry, call_id: &str, is_incoming: bool, cx: &mut App) {
    let still = reg.call.read(cx).group_call.as_ref().is_some_and(|g| {
        g.call_id == call_id
            && if is_incoming {
                g.state == "incoming-ended"
            } else {
                g.state == "ended"
            }
    });
    if still {
        reg.call.update(cx, |c, cx| {
            c.group_call = None;
            c.roster_group_id.clear();
            c.roster_group_members.clear();
            c.roster_loading = false;
            cx.notify();
        });
        emit_group_call_sync(reg, cx);
        reg.engine.calls().clear_frames_prefix("gcall:");
    }
}

pub fn start_group_call_from_pick(
    conv_id: String,
    name: String,
    avatar: String,
    members: Vec<String>,
    video: bool,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    reg.overlay.update(cx, |o, cx| {
        if matches!(o.active_modal, Some(ActiveModal::GroupCallPick)) {
            o.active_modal = None;
            cx.notify();
        }
    });
    start_group_call(conv_id, name, avatar, members, video, cx);
}

pub fn start_group_call(
    conv_id: String,
    name: String,
    avatar: String,
    members: Vec<String>,
    video: bool,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || conv_id.trim().is_empty() {
        return;
    }
    if members.is_empty() {
        let lang = reg.lang(cx);
        reg.show_toast(
            t(
                lang,
                "Chọn ít nhất 1 thành viên để gọi nhóm",
                "Select at least 1 member for a group call",
            ),
            true,
            cx,
        );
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
    let my_uid = reg.session.read(cx).effective_uid().to_string();
    let me = reg.session.read(cx).me.clone();

    let mut ui_members = vec![GroupMemberUi {
        id: my_uid.clone(),
        name: if !me.name.is_empty() {
            me.name
        } else {
            reg.session.read(cx).account.clone()
        },
        avatar: me.avatar,
        muted: false,
        video,
        call_state: 3,
        me: true,
    }];
    let group_members = reg.info.read(cx).group_info.members.clone();
    let friends = reg.social.read(cx).friends.clone();
    for uid in &members {
        if uid == &my_uid {
            continue;
        }
        let gm = group_members.iter().find(|m| &m.uid == uid);
        let fr = friends.iter().find(|f| &f.uid == uid);
        let m_name = gm
            .map(|m| m.name.clone())
            .or_else(|| fr.map(|f| f.name.clone()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| uid.clone());
        let m_avatar = gm
            .map(|m| m.avatar.clone())
            .or_else(|| fr.map(|f| f.avatar.clone()))
            .unwrap_or_default();
        ui_members.push(GroupMemberUi {
            id: uid.clone(),
            name: m_name,
            avatar: m_avatar,
            muted: false,
            video: false,
            call_state: 1,
            me: false,
        });
    }

    let name_req = name.clone();
    let avatar_req = avatar.clone();
    let conv_req = conv_id.clone();

    reg.call.update(cx, |c, cx| {
        c.group_call = Some(GroupUi {
            call_id: String::new(),
            conv_id: conv_id.clone(),
            host_id: my_uid.clone(),
            name,
            avatar,
            state: "calling".into(),
            video,
            muted: false,
            speaker_off: false,
            cam_on: video,
            sharing_screen: false,
            started_ms: now_ms(),
            error: String::new(),
            count: members.len() as i64 + 1,
            members: ui_members,
            speaking: Vec::new(),
            has_media: false,
            minimized: false,
            maximized: false,
        });
        cx.notify();
    });
    emit_group_call_sync(&reg, cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            engine
                .calls()
                .group_start(GroupCallStartRequest {
                    conv_id: conv_req,
                    name: name_req,
                    avatar: avatar_req,
                    video,
                    member_ids: Some(members),
                })
                .await
        })
        .await;
        match res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        reg.call.update(cx, |c, cx| {
                            c.group_call = None;
                            cx.notify();
                        });
                        emit_group_call_sync(&reg, cx);
                        reg.show_toast(e, true, cx);
                    }
                });
            }
            Err(e) => {
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        reg.call.update(cx, |c, cx| {
                            c.group_call = None;
                            cx.notify();
                        });
                        emit_group_call_sync(&reg, cx);
                        reg.show_toast(e.to_string(), true, cx);
                    }
                });
            }
        }
    })
    .detach();
}

pub fn group_accept(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let Some(call_id) = reg
        .call
        .read(cx)
        .group_call
        .as_ref()
        .map(|g| g.call_id.clone())
    else {
        return;
    };
    reg.platform.sound_service().stop_ringtone_loop();
    reg.platform.close_incoming_call_notification();

    let guard = reg.session_guard(cx);
    reg.call.update(cx, |c, cx| {
        if let Some(ref mut g) = c.group_call {
            g.state = "connecting".into();
            g.started_ms = now_ms();
        }
        cx.notify();
    });
    emit_group_call_sync(&reg, cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move { engine.calls().group_accept(&call_id).await }).await;
        match res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn group_decline(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(call_id) = reg
        .call
        .read(cx)
        .group_call
        .as_ref()
        .map(|g| g.call_id.clone())
    else {
        return;
    };
    reg.platform.sound_service().stop_ringtone_loop();
    reg.platform.close_incoming_call_notification();

    let guard = reg.session_guard(cx);
    reg.call.update(cx, |c, cx| {
        if let Some(ref mut g) = c.group_call {
            g.state = "incoming-ended".into();
        }
        cx.notify();
    });
    emit_group_call_sync(&reg, cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let cid_bg = call_id.clone();
        let _ = spawn_bg(async move { engine.calls().group_decline(&cid_bg).await }).await;
        sleep_ms_bg(450).await;
        cx.update(|cx| {
            if guard.is_valid(reg.session.read(cx)) {
                end_group_call_cleanup(&reg, &call_id, true, cx);
            }
        });
    })
    .detach();
}

pub fn group_hangup(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(call_id) = reg
        .call
        .read(cx)
        .group_call
        .as_ref()
        .map(|g| g.call_id.clone())
    else {
        return;
    };
    reg.platform.sound_service().stop_ringtone_loop();
    reg.platform.close_incoming_call_notification();

    let guard = reg.session_guard(cx);
    reg.call.update(cx, |c, cx| {
        if let Some(ref mut g) = c.group_call {
            g.state = "ended".into();
        }
        cx.notify();
    });
    emit_group_call_sync(&reg, cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let _ = spawn_bg(async move { engine.calls().group_hangup().await }).await;
        sleep_ms_bg(450).await;
        cx.update(|cx| {
            if guard.is_valid(reg.session.read(cx)) {
                end_group_call_cleanup(&reg, &call_id, false, cx);
            }
        });
    })
    .detach();
}

pub fn group_toggle_mute(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(next_muted) = reg.call.update(cx, |c, cx| {
        let g = c.group_call.as_mut()?;
        g.muted = !g.muted;
        let res = g.muted;
        cx.notify();
        Some(res)
    }) else {
        return;
    };
    emit_group_call_sync(&reg, cx);
    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        if let Ok(Err(e)) =
            spawn_bg(async move { engine.calls().group_mute(next_muted).await }).await
        {
            toast_async_if_guard(&reg, &guard, e, true, cx);
        }
    })
    .detach();
}

pub fn group_toggle_camera(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(next_on) = reg.call.update(cx, |c, cx| {
        let g = c.group_call.as_mut()?;
        g.cam_on = !g.cam_on;
        if g.cam_on {
            g.video = true;
            g.sharing_screen = false;
        }
        let res = g.cam_on;
        cx.notify();
        Some(res)
    }) else {
        return;
    };
    if !next_on {
        reg.engine.calls().clear_frame("gcall:local");
    }
    emit_group_call_sync(&reg, cx);
    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        if let Ok(Err(e)) =
            spawn_bg(async move { engine.calls().group_camera(next_on).await }).await
        {
            toast_async_if_guard(&reg, &guard, e, true, cx);
        }
    })
    .detach();
}

pub fn group_toggle_speaker(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(next_off) = reg.call.update(cx, |c, cx| {
        let g = c.group_call.as_mut()?;
        g.speaker_off = !g.speaker_off;
        let res = g.speaker_off;
        cx.notify();
        Some(res)
    }) else {
        return;
    };
    emit_group_call_sync(&reg, cx);
    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        if let Ok(Err(e)) =
            spawn_bg(async move { engine.calls().group_speaker_off(next_off).await }).await
        {
            toast_async_if_guard(&reg, &guard, e, true, cx);
        }
    })
    .detach();
}

pub fn group_set_audio_device(input: Option<String>, output: Option<String>, cx: &mut App) {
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
    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        if let Ok(Err(e)) =
            spawn_bg(async move { engine.calls().group_set_audio_device(input, output).await })
                .await
        {
            toast_async_if_guard(&reg, &guard, e, true, cx);
        }
    })
    .detach();
}

pub fn group_set_video_device(path: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.call.update(cx, |c, cx| {
        c.devices.selected_video = path.clone();
        cx.notify();
    });
    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        if let Ok(Err(e)) =
            spawn_bg(async move { engine.calls().group_set_video_device(&path).await }).await
        {
            toast_async_if_guard(&reg, &guard, e, true, cx);
        }
    })
    .detach();
}

pub fn group_toggle_screen_share(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let Some(next_on) = reg.call.update(cx, |c, cx| {
        let g = c.group_call.as_mut()?;
        g.sharing_screen = !g.sharing_screen;
        if g.sharing_screen {
            g.video = true;
            g.cam_on = false;
        }
        let res = g.sharing_screen;
        cx.notify();
        Some(res)
    }) else {
        return;
    };
    if !next_on {
        reg.engine.calls().clear_frame("gcall:local");
    }
    emit_group_call_sync(&reg, cx);
    let guard = reg.session_guard(cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        if let Ok(Err(e)) =
            spawn_bg(async move { engine.calls().group_screen_share(next_on).await }).await
        {
            toast_async_if_guard(&reg, &guard, e, true, cx);
        }
    })
    .detach();
}

pub fn group_invite_call_members(members: Vec<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if reg.call.read(cx).group_call.is_none() || members.is_empty() {
        return;
    }
    let guard = reg.session_guard(cx);
    reg.overlay.update(cx, |o, cx| {
        if matches!(o.active_modal, Some(ActiveModal::GroupCallInvite)) {
            o.active_modal = None;
            cx.notify();
        }
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move { engine.calls().group_invite(&members).await }).await;
        match res {
            Ok(Ok(())) => {
                let lang = crate::actions::lang_of(&reg, cx);
                toast_async_if_guard(
                    &reg,
                    &guard,
                    t(lang, "Đã mời tham gia cuộc gọi", "Invited to call"),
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

pub fn group_rejoin_call(input: GroupCallRejoinInput, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || input.call_id.trim().is_empty() {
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
    let my_uid = reg.session.read(cx).effective_uid().to_string();
    let mut ui_members: Vec<GroupMemberUi> = input
        .members
        .iter()
        .map(|m| GroupMemberUi {
            id: m.uid.clone(),
            name: m.name.clone(),
            avatar: m.avatar.clone(),
            muted: false,
            video: false,
            call_state: 3,
            me: m.uid == my_uid,
        })
        .collect();
    if !ui_members.iter().any(|m| m.me) {
        let me = &reg.session.read(cx).me;
        ui_members.insert(
            0,
            GroupMemberUi {
                id: my_uid,
                name: me.name.clone(),
                avatar: me.avatar.clone(),
                muted: false,
                video: input.video,
                call_state: 3,
                me: true,
            },
        );
    }

    let req = GroupCallRejoinRequest {
        call_id: input.call_id.clone(),
        group_id: input.conv_id.clone(),
        host_id: input.host_id.clone(),
        name: input.name.clone(),
        avatar: input.avatar.clone(),
        video: input.video,
    };
    let video = input.video;

    reg.call.update(cx, |c, cx| {
        c.group_call = Some(GroupUi {
            call_id: input.call_id,
            conv_id: input.conv_id,
            host_id: input.host_id,
            name: input.name,
            avatar: input.avatar,
            state: "connecting".into(),
            video,
            muted: false,
            speaker_off: false,
            cam_on: video,
            sharing_screen: false,
            started_ms: now_ms(),
            error: String::new(),
            count: ui_members.len() as i64,
            members: ui_members,
            speaking: Vec::new(),
            has_media: false,
            minimized: false,
            maximized: false,
        });
        cx.notify();
    });
    emit_group_call_sync(&reg, cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move { engine.calls().group_rejoin(req).await }).await;
        match res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        reg.call.update(cx, |c, cx| {
                            c.group_call = None;
                            cx.notify();
                        });
                        emit_group_call_sync(&reg, cx);
                        reg.show_toast(e, true, cx);
                    }
                });
            }
            Err(e) => {
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        reg.call.update(cx, |c, cx| {
                            c.group_call = None;
                            cx.notify();
                        });
                        emit_group_call_sync(&reg, cx);
                        reg.show_toast(e.to_string(), true, cx);
                    }
                });
            }
        }
    })
    .detach();
}

pub fn group_toggle_minimize(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.call.update(cx, |c, cx| {
        if let Some(ref mut g) = c.group_call {
            g.minimized = !g.minimized;
            if g.minimized {
                g.maximized = false;
            }
        }
        cx.notify();
    });
    emit_group_call_sync(&reg, cx);
}

pub fn group_toggle_maximize(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.call.update(cx, |c, cx| {
        if let Some(ref mut g) = c.group_call {
            g.maximized = !g.maximized;
            if g.maximized {
                g.minimized = false;
            }
        }
        cx.notify();
    });
    emit_group_call_sync(&reg, cx);
}

pub fn load_call_group_roster(conv_id: &str, force: bool, cx: &mut App) {
    let gid = conv_id.trim();
    if gid.is_empty() {
        return;
    }
    let reg = AppRegistry::cloned(cx);
    if !force {
        let c = reg.call.read(cx);
        if c.roster_group_id == gid && (!c.roster_group_members.is_empty() || c.roster_loading) {
            return;
        }
    }

    let cached: Vec<domain::GroupMember> = if force {
        Vec::new()
    } else {
        let inf = reg.info.read(cx);
        if inf.group_info.id == gid && !inf.group_info.members.is_empty() {
            inf.group_info.members.clone()
        } else if let Some(gi) = inf
            .group_info_cache
            .get(gid)
            .filter(|g| !g.members.is_empty())
        {
            gi.members.clone()
        } else {
            Vec::new()
        }
    };
    if !cached.is_empty() {
        reg.call.update(cx, |c, cx| {
            c.roster_req_seq = c.roster_req_seq.wrapping_add(1);
            c.roster_group_id = gid.to_string();
            c.roster_group_members = cached;
            c.roster_loading = false;
            cx.notify();
        });
        return;
    }

    let req_seq = reg.call.update(cx, |c, cx| {
        c.roster_req_seq = c.roster_req_seq.wrapping_add(1);
        if force || c.roster_group_id != gid {
            c.roster_group_members.clear();
        }
        c.roster_group_id = gid.to_string();
        c.roster_loading = true;
        cx.notify();
        c.roster_req_seq
    });

    let guard = reg.session_guard(cx);
    let gid_bg = gid.to_string();
    let engine = Arc::clone(&reg.engine);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let gid_fetch = gid_bg.clone();
        let gi_res = spawn_bg(async move { engine.social().group_info(&gid_fetch).await }).await;

        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) {
                return;
            }
            if let Ok(gi) = gi_res {
                let members = gi.members.clone();
                let active_tid = reg.conversation.read(cx).active.clone();
                let active_matches = active_tid.as_deref() == Some(gid_bg.as_str());
                reg.info.update(cx, |inf, cx| {
                    if !gi.id.is_empty() {
                        inf.cache_group_info(gi.id.clone(), gi.clone(), active_tid.as_deref());
                    }
                    if active_matches {
                        inf.set_group_info(gi);
                    }
                    cx.notify();
                });
                reg.call.update(cx, |c, cx| {
                    if c.roster_req_seq == req_seq && c.roster_group_id == gid_bg {
                        c.roster_group_members = members;
                        c.roster_loading = false;
                        cx.notify();
                    }
                });
            } else {
                reg.call.update(cx, |c, cx| {
                    if c.roster_req_seq == req_seq && c.roster_group_id == gid_bg {
                        c.roster_loading = false;
                        cx.notify();
                    }
                });
            }
        });
    })
    .detach();
}
