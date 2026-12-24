//! Group creation, membership, settings, invite link, avatar upload, and rename actions.

use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;

use crate::AppRegistry;
use crate::actions::chat::{load_info_now, open_direct_chat, refresh_threads_async, select_thread};
use crate::actions::{lang_of, toast_async_if_guard};
use crate::runtime::{pick_files_native, spawn_bg};
use crate::stores::types::ActiveModal;

pub fn create_group_now(name: String, members: Vec<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    if members.len() < 2 {
        let lang = reg.lang(cx);
        reg.show_toast(
            t(
                lang,
                "Chọn tối thiểu 2 thành viên để tạo nhóm",
                "Select at least 2 members to create a group",
            ),
            true,
            cx,
        );
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res =
            spawn_bg(async move { engine.social().create_group(&name, &members).await }).await;
        match res {
            Ok(Ok(gid)) => {
                let valid = cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return false;
                    }
                    let lang = reg.lang(cx);
                    reg.overlay.update(cx, |o, cx| {
                        if matches!(o.active_modal, Some(ActiveModal::CreateGroup)) {
                            o.close_modal();
                            cx.notify();
                        }
                    });
                    reg.show_toast(t(lang, "Đã tạo nhóm mới", "New group created"), false, cx);
                    true
                });
                if !valid {
                    return;
                }
                refresh_threads_async(&reg, &guard, cx).await;
                if !gid.is_empty() {
                    cx.update(|cx| {
                        if guard.is_valid(reg.session.read(cx)) {
                            open_direct_chat(gid, cx);
                        }
                    });
                }
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn invite_members_now(gid: String, members: Vec<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || gid.is_empty() || members.is_empty() {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res =
            spawn_bg(async move { engine.social().group_invite_members(&gid, &members).await })
                .await;
        match res {
            Ok(Ok(())) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    let lang = reg.lang(cx);
                    reg.overlay.update(cx, |o, cx| {
                        if matches!(o.active_modal, Some(ActiveModal::InviteGroup)) {
                            o.close_modal();
                            cx.notify();
                        }
                    });
                    reg.show_toast(
                        t(
                            lang,
                            "Đã thêm thành viên vào nhóm",
                            "Added members to group",
                        ),
                        false,
                        cx,
                    );
                    load_info_now(cx);
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn group_kick_member_now(gid: String, member_uid: String, member_name: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            engine
                .social()
                .group_remove_members(&gid, &[member_uid])
                .await
        })
        .await;
        match res {
            Ok(Ok(())) => {
                let lang = lang_of(&reg, cx);
                let msg = if lang.is_en() {
                    format!("Removed {member_name} from group")
                } else {
                    format!("Đã mời {member_name} ra khỏi nhóm")
                };
                toast_async_if_guard(&reg, &guard, msg, false, cx);
                cx.update(|cx| {
                    if guard.is_valid(reg.session.read(cx)) {
                        load_info_now(cx);
                    }
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn group_leave_now(gid: String, name: String, silent: bool, delete_after: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let gid_bg = gid.clone();
        let res = spawn_bg(async move {
            engine.social().group_leave(&gid_bg, silent).await?;
            if delete_after {
                let _ = engine
                    .messaging()
                    .delete_conversation_after_leave(&gid_bg)
                    .await;
            }
            Ok::<(), String>(())
        })
        .await;
        match res {
            Ok(Ok(())) => {
                let valid = cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return false;
                    }
                    let lang = reg.lang(cx);
                    if delete_after {
                        let was_active = reg.conversation.update(cx, |c, cx| {
                            c.threads.retain(|th| th.id != gid);
                            if c.active.as_deref() == Some(gid.as_str()) {
                                c.active = None;
                                cx.notify();
                                true
                            } else {
                                cx.notify();
                                false
                            }
                        });
                        if was_active {
                            reg.chat.update(cx, |c, cx| {
                                c.reset();
                                cx.notify();
                            });
                            let temps = reg.composer.update(cx, |c, cx| {
                                let temps = c.drain_tracked_paste_temps();
                                c.reset();
                                cx.notify();
                                temps
                            });
                            crate::runtime::cleanup_paste_temp_files_bg(temps);
                            reg.info.update(cx, |i, cx| {
                                i.reset();
                                cx.notify();
                            });
                        }
                    } else {
                        reg.info.update(cx, |i, cx| {
                            if i.group_info.id == gid {
                                i.show_info = false;
                            }
                            cx.notify();
                        });
                    }
                    let msg = if lang.is_en() {
                        format!("Left group {name}")
                    } else {
                        format!("Đã rời nhóm {name}")
                    };
                    reg.show_toast(msg, false, cx);
                    true
                });
                if valid {
                    refresh_threads_async(&reg, &guard, cx).await;
                }
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn group_disperse_now(gid: String, name: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let gid_bg = gid.clone();
        let res = spawn_bg(async move { engine.social().group_disperse(&gid_bg).await }).await;
        match res {
            Ok(Ok(())) => {
                let valid = cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return false;
                    }
                    let lang = reg.lang(cx);
                    reg.overlay.update(cx, |o, cx| {
                        if matches!(o.active_modal, Some(ActiveModal::GroupPopup { .. })) {
                            o.close_modal();
                            cx.notify();
                        }
                    });
                    let was_active = reg.conversation.update(cx, |c, cx| {
                        if c.active.as_deref() == Some(gid.as_str()) {
                            c.active = None;
                            cx.notify();
                            true
                        } else {
                            false
                        }
                    });
                    if was_active {
                        reg.info.update(cx, |i, cx| {
                            i.show_info = false;
                            cx.notify();
                        });
                    }
                    let msg = if lang.is_en() {
                        format!("Disbanded group {name}")
                    } else {
                        format!("Đã giải tán nhóm {name}")
                    };
                    reg.show_toast(msg, false, cx);
                    true
                });
                if valid {
                    refresh_threads_async(&reg, &guard, cx).await;
                }
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn update_group_settings_now(gid: String, next: domain::GroupSettings, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);
    let prev = reg.info.update(cx, |i, cx| {
        let p = i.group_info.settings.clone();
        i.group_info.settings = next.clone();
        cx.notify();
        p
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let gid_bg = gid.clone();
        let res =
            spawn_bg(async move { engine.social().update_group_settings(&gid_bg, &next).await })
                .await;
        match res {
            Ok(Ok(())) => {
                let lang = lang_of(&reg, cx);
                toast_async_if_guard(
                    &reg,
                    &guard,
                    t(lang, "Đã cập nhật cài đặt nhóm", "Group settings updated"),
                    false,
                    cx,
                );
            }
            Ok(Err(e)) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    reg.info.update(cx, |i, cx| {
                        if i.group_info.id == gid {
                            i.group_info.settings = prev;
                        }
                        cx.notify();
                    });
                    reg.show_toast(e, true, cx);
                });
            }
            Err(e) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    reg.info.update(cx, |i, cx| {
                        if i.group_info.id == gid {
                            i.group_info.settings = prev;
                        }
                        cx.notify();
                    });
                    reg.show_toast(e.to_string(), true, cx);
                });
            }
        }
    })
    .detach();
}

pub fn toggle_group_link_now(gid: String, enabled: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);
    let prev = reg.info.update(cx, |i, cx| {
        let p = i.group_info.settings.enable_link;
        i.group_info.settings.enable_link = enabled;
        cx.notify();
        p
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let gid_bg = gid.clone();
        let res = spawn_bg(async move {
            engine
                .social()
                .set_group_link_enabled(&gid_bg, enabled)
                .await
        })
        .await;
        match res {
            Ok(Ok(())) => {
                let lang = lang_of(&reg, cx);
                let msg = if enabled {
                    t(
                        lang,
                        "Đã bật link tham gia nhóm",
                        "Group invite link enabled",
                    )
                } else {
                    t(
                        lang,
                        "Đã tắt link tham gia nhóm",
                        "Group invite link disabled",
                    )
                };
                toast_async_if_guard(&reg, &guard, msg, false, cx);
            }
            Ok(Err(e)) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    reg.info.update(cx, |i, cx| {
                        if i.group_info.id == gid {
                            i.group_info.settings.enable_link = prev;
                        }
                        cx.notify();
                    });
                    reg.show_toast(e, true, cx);
                });
            }
            Err(e) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    reg.info.update(cx, |i, cx| {
                        if i.group_info.id == gid {
                            i.group_info.settings.enable_link = prev;
                        }
                        cx.notify();
                    });
                    reg.show_toast(e.to_string(), true, cx);
                });
            }
        }
    })
    .detach();
}

pub fn pick_and_upload_group_avatar(gid: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);
    let lang = reg.lang(cx);
    let title = t(lang, "Chọn ảnh đại diện nhóm", "Choose group avatar").to_string();

    cx.spawn(async move |cx: &mut AsyncApp| {
        let picked = spawn_bg(async move {
            pick_files_native(&title, true, false)
                .await
                .into_iter()
                .next()
        })
        .await
        .ok()
        .flatten();
        let Some(path) = picked else {
            return;
        };
        if !cx.update(|cx| guard.is_valid(reg.session.read(cx))) {
            return;
        }
        toast_async_if_guard(
            &reg,
            &guard,
            t(lang, "Đang cập nhật ảnh nhóm…", "Updating group avatar…"),
            false,
            cx,
        );
        let engine = Arc::clone(&reg.engine);
        let gid_bg = gid.clone();
        let res =
            spawn_bg(async move { engine.social().upload_group_avatar(&gid_bg, &path).await })
                .await;
        match res {
            Ok(Ok(new_url)) => {
                let valid = cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return false;
                    }
                    let lang = reg.lang(cx);
                    if !new_url.is_empty() {
                        reg.info.update(cx, |i, cx| {
                            if i.group_info.id == gid {
                                i.group_info.avatar = new_url.clone();
                            }
                            if let Some(cached) = i.group_info_cache.get_mut(&gid) {
                                cached.avatar = new_url.clone();
                            }
                            cx.notify();
                        });
                        reg.conversation.update(cx, |c, cx| {
                            if let Some(th) = c.threads.iter_mut().find(|x| x.id == gid) {
                                th.avatar = new_url;
                            }
                            cx.notify();
                        });
                    }
                    reg.show_toast(
                        t(lang, "Đã đổi ảnh đại diện nhóm", "Group avatar updated"),
                        false,
                        cx,
                    );
                    load_info_now(cx);
                    true
                });
                if valid {
                    refresh_threads_async(&reg, &guard, cx).await;
                }
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn open_group_settings_popup(gid: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    select_thread(gid, cx);
    load_info_now(cx);
    reg.overlay.update(cx, |o, cx| {
        o.open_modal(ActiveModal::GroupPopup {
            settings: true,
            members: false,
        });
        cx.notify();
    });
}

pub fn add_user_to_group_now(uid: String, group_id: String, group_name: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let res = spawn_bg(async move {
            engine
                .social()
                .group_invite_members(&group_id, &[uid])
                .await
        })
        .await;
        match res {
            Ok(Ok(())) => {
                let lang = lang_of(&reg, cx);
                let msg = if lang.is_en() {
                    format!("Added to group {group_name}")
                } else {
                    format!("Đã thêm vào nhóm {group_name}")
                };
                toast_async_if_guard(&reg, &guard, msg, false, cx);
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn rename_group_now(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let name = reg.info.read(cx).group_name_draft.trim().to_string();
    if name.is_empty() {
        let lang = reg.lang(cx);
        reg.show_toast(
            t(
                lang,
                "Tên nhóm không được trống",
                "Group name cannot be empty",
            ),
            true,
            cx,
        );
        return;
    }
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let tid_bg = tid.clone();
        let name_bg = name.clone();
        let res =
            spawn_bg(async move { engine.social().rename_group(&tid_bg, &name_bg).await }).await;
        match res {
            Ok(Ok(_)) => {
                let valid = cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return false;
                    }
                    let lang = reg.lang(cx);
                    reg.info.update(cx, |i, cx| {
                        if i.group_info.id == tid {
                            i.group_info.name = name.clone();
                        }
                        if let Some(cached) = i.group_info_cache.get_mut(&tid) {
                            cached.name = name;
                        }
                        cx.notify();
                    });
                    reg.show_toast(t(lang, "Đã đổi tên nhóm", "Group renamed"), false, cx);
                    true
                });
                if valid {
                    refresh_threads_async(&reg, &guard, cx).await;
                }
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

pub fn run_group_link_action(
    gid: String,
    action: &'static str,
    on_done: impl FnOnce(Option<Result<String, String>>, &mut App) + 'static,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let res = spawn_bg(async move { engine.social().group_link(&gid, action).await })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        cx.update(|cx| {
            let out = guard.is_valid(reg.session.read(cx)).then_some(res);
            on_done(out, cx);
        });
    })
    .detach();
}

/// Open the in-app Group Invite Link preview modal and fetch group metadata off the UI thread.
pub fn open_group_invite_link(url: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let Some(clean_url) = zalo_content::text::links::extract_zalo_group_invite_link(&url) else {
        return;
    };
    let guard = reg.session_guard(cx);
    let seq = reg.overlay.update(cx, |o, cx| {
        o.close_popovers();
        o.open_modal(ActiveModal::GroupInvitePreview);
        let next_seq = o.group_invite_preview.seq.wrapping_add(1);
        o.group_invite_preview = crate::stores::types::GroupInvitePreviewState {
            url: clean_url.clone(),
            loading: true,
            joining: false,
            info: None,
            error: None,
            seq: next_seq,
        };
        cx.notify();
        next_seq
    });

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let url_bg = clean_url.clone();
        let res = spawn_bg(async move { engine.social().group_link_info(&url_bg).await })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        cx.update(|cx| {
            let s = reg.session.read(cx);
            if !guard.is_valid(s) || s.app_locked {
                return;
            }
            reg.overlay.update(cx, |o, cx| {
                if o.group_invite_preview.seq != seq {
                    return;
                }
                o.group_invite_preview.loading = false;
                match res {
                    Ok(info) => {
                        o.group_invite_preview.info = Some(info);
                        o.group_invite_preview.error = None;
                    }
                    Err(err) => {
                        o.group_invite_preview.error = Some(err);
                    }
                }
                cx.notify();
            });
        });
    })
    .detach();
}

/// Join a Zalo group via invite link, refresh threads, and navigate into the joined conversation.
pub fn join_group_invite_link(url: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let Some(clean_url) = zalo_content::text::links::extract_zalo_group_invite_link(&url) else {
        return;
    };
    let guard = reg.session_guard(cx);
    let seq = reg.overlay.update(cx, |o, cx| {
        if o.group_invite_preview.joining {
            return None;
        }
        o.group_invite_preview.joining = true;
        o.group_invite_preview.error = None;
        cx.notify();
        Some(o.group_invite_preview.seq)
    });
    let Some(seq) = seq else {
        return;
    };

    cx.spawn(async move |cx: &mut AsyncApp| {
        let engine = Arc::clone(&reg.engine);
        let url_bg = clean_url.clone();
        let res = spawn_bg(async move { engine.social().join_group_by_link(&url_bg).await })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        match res {
            Ok(gid) => {
                let valid = cx.update(|cx| {
                    let s = reg.session.read(cx);
                    if !guard.is_valid(s) || s.app_locked {
                        return false;
                    }
                    let lang = reg.lang(cx);
                    let fallback_gid = reg
                        .overlay
                        .read(cx)
                        .group_invite_preview
                        .info
                        .as_ref()
                        .map(|i| i.group_id.clone())
                        .unwrap_or_default();
                    reg.overlay.update(cx, |o, cx| {
                        if matches!(o.active_modal, Some(ActiveModal::GroupInvitePreview)) {
                            o.close_modal();
                            cx.notify();
                        }
                    });
                    reg.show_toast(t(lang, "Đã tham gia nhóm", "Joined group"), false, cx);
                    let target_gid = if !gid.is_empty() { gid } else { fallback_gid };
                    if !target_gid.is_empty() {
                        open_direct_chat(target_gid, cx);
                    }
                    true
                });
                if valid {
                    refresh_threads_async(&reg, &guard, cx).await;
                }
            }
            Err(err) => {
                cx.update(|cx| {
                    let s = reg.session.read(cx);
                    if !guard.is_valid(s) || s.app_locked {
                        return;
                    }
                    reg.overlay.update(cx, |o, cx| {
                        if o.group_invite_preview.seq == seq {
                            o.group_invite_preview.joining = false;
                            o.group_invite_preview.error = Some(err.clone());
                            cx.notify();
                        }
                    });
                    reg.show_toast(err, true, cx);
                });
            }
        }
    })
    .detach();
}
