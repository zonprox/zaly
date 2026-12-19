//! Hidden conversation PIN verification, hide/unhide, and PIN reset/clear actions.

use std::sync::Arc;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;

use crate::AppRegistry;
use crate::actions::chat::schedule_pin_search_verify;
use crate::actions::conv::conv_for_thread;
use crate::actions::toast_async_if_guard;
use crate::runtime::spawn_bg;

pub(super) fn purge_hidden_thread_caches(reg: &AppRegistry, tid: &str, cx: &mut App) {
    let cleared_notif = reg.social.update(cx, |s, cx| {
        let ch = s.purge_thread_notifications(tid);
        if ch {
            cx.notify();
        }
        ch
    });
    let cleared_active = reg.conversation.update(cx, |c, cx| {
        c.unlocked_hidden.remove(tid);
        c.pin_matched_tids.remove(tid);
        if c.active.as_deref() == Some(tid) {
            c.active = None;
            cx.notify();
            true
        } else {
            if cleared_notif {
                cx.notify();
            }
            false
        }
    });
    reg.info.update(cx, |i, cx| {
        i.person_cache.remove(tid);
        if cleared_active {
            i.reset();
        }
        cx.notify();
    });
    if cleared_active {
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
    }
}

fn has_server_hidden_pin(engine: &zalo_engine::ZaloEngine) -> bool {
    let db = &engine.context().db;
    db.setting("server_hidden_pin_sha256")
        .is_some_and(|s| !s.trim().is_empty())
        && db
            .setting("server_hidden_pin_hash")
            .is_some_and(|s| !s.trim().is_empty())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PinVerificationPlan {
    requires_current_pin: bool,
    verify_targets: Vec<String>,
    all_pin_tids: Vec<String>,
}

fn build_pin_verification_plan(
    threads: &[domain::Thread],
    db_pin_ids: &[String],
    server_pin_active: bool,
    exclude_tid: Option<&str>,
) -> PinVerificationPlan {
    let mut pin_protected_tids: Vec<String> = Vec::new();
    let push_unique = |vec: &mut Vec<String>, id: &str| {
        if !id.is_empty() && !vec.iter().any(|x| x == id) {
            vec.push(id.to_string());
        }
    };

    for th in threads {
        if th.pin_protected {
            push_unique(&mut pin_protected_tids, &th.id);
        }
    }
    for id in db_pin_ids {
        push_unique(&mut pin_protected_tids, id);
    }

    let mut hidden_only_tids: Vec<String> = Vec::new();
    for th in threads {
        if th.hidden && !pin_protected_tids.iter().any(|x| x == &th.id) {
            push_unique(&mut hidden_only_tids, &th.id);
        }
    }

    let mut all_pin_tids = pin_protected_tids.clone();
    for id in &hidden_only_tids {
        push_unique(&mut all_pin_tids, id);
    }

    // Prioritize explicitly pin-protected threads so a non-PIN hidden thread never masks
    // an enrolled PIN check; fall back to hidden-only threads only when server-PIN hashing is active.
    let mut verify_targets: Vec<String> = pin_protected_tids
        .iter()
        .filter(|id| exclude_tid != Some(id.as_str()))
        .cloned()
        .collect();
    if verify_targets.is_empty() && exclude_tid.is_some() {
        verify_targets = pin_protected_tids.clone();
    }
    if verify_targets.is_empty() && server_pin_active {
        verify_targets = hidden_only_tids
            .iter()
            .filter(|id| exclude_tid != Some(id.as_str()))
            .cloned()
            .collect();
        if verify_targets.is_empty() {
            verify_targets = hidden_only_tids;
        }
    }

    PinVerificationPlan {
        requires_current_pin: !pin_protected_tids.is_empty() || server_pin_active,
        verify_targets,
        all_pin_tids,
    }
}

async fn verify_existing_pin_before_mutation(
    engine: &zalo_engine::ZaloEngine,
    plan: &PinVerificationPlan,
    candidate_pin: &str,
) -> Result<(), String> {
    if !plan.requires_current_pin {
        return Ok(());
    }
    let pin = candidate_pin.trim();
    if pin.len() != 4 || !pin.bytes().all(|b| b.is_ascii_digit()) {
        return Err("invalid current hidden chat PIN".to_string());
    }
    if plan.verify_targets.is_empty() {
        return Err("cannot verify existing hidden chat PIN".to_string());
    }
    for tid in &plan.verify_targets {
        if engine
            .messaging()
            .verify_thread_pin_async(tid.clone(), pin.to_string())
            .await
        {
            return Ok(());
        }
    }
    Err("invalid current hidden chat PIN".to_string())
}

pub fn hide_conv_now(tid: String, pin: Option<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let want_pin = pin.as_deref().is_some_and(|p| !p.trim().is_empty());
    let (already_locked, other_locked_pin, threads_snap) = {
        let conv = reg.conversation.read(cx);
        let self_locked = conv
            .threads
            .iter()
            .any(|th| th.id == tid && th.pin_protected && !conv.unlocked_hidden.contains(&tid));
        let other_locked = want_pin
            && conv.threads.iter().any(|th| {
                th.id != tid
                    && th.hidden
                    && th.pin_protected
                    && !conv.unlocked_hidden.contains(&th.id)
            });
        (self_locked, other_locked, conv.threads.clone())
    };
    if already_locked || other_locked_pin {
        let lang = reg.lang(cx);
        reg.show_toast(
            t(
                lang,
                "Hãy mở khoá cuộc trò chuyện ẩn bằng mã PIN hiện tại trước",
                "Unlock the hidden conversation with its current PIN first",
            ),
            true,
            cx,
        );
        return;
    }
    let guard = reg.session_guard(cx);
    match pin.as_deref() {
        Some(p) if !p.trim().is_empty() => {
            let p = p.trim().to_string();
            cx.spawn(async move |cx: &mut AsyncApp| {
                let engine = Arc::clone(&reg.engine);
                let p_bg = p.clone();
                let tid_bg = tid.clone();
                let threads_bg = threads_snap;
                let res = spawn_bg(async move {
                    let eng_plan = Arc::clone(&engine);
                    let tid_plan = tid_bg.clone();
                    let (plan, tid_is_pin_protected) = tokio::task::spawn_blocking(move || {
                        let db_pin_ids = eng_plan.context().db.conversation_pin_ids();
                        let server_pin_active = has_server_hidden_pin(&eng_plan);
                        let plan = build_pin_verification_plan(
                            &threads_bg,
                            &db_pin_ids,
                            server_pin_active,
                            None,
                        );
                        let tid_prot = threads_bg
                            .iter()
                            .any(|th| th.id == tid_plan && th.pin_protected)
                            || db_pin_ids.iter().any(|id| id == &tid_plan);
                        (plan, tid_prot)
                    })
                    .await
                    .map_err(|e| e.to_string())?;

                    // Even when a protected thread was temporarily unlocked in memory, refuse to
                    // overwrite any existing thread/server PIN unless the supplied PIN matches it.
                    verify_existing_pin_before_mutation(&engine, &plan, &p_bg).await?;
                    engine.messaging().set_hidden_chat_pin(&p_bg).await?;
                    let eng_blk = Arc::clone(&engine);
                    tokio::task::spawn_blocking(move || {
                        if tid_is_pin_protected {
                            eng_blk
                                .messaging()
                                .set_thread_pin_verified(&tid_bg, &p_bg, Some(&p_bg))
                        } else {
                            eng_blk.messaging().set_thread_pin(&tid_bg, Some(&p_bg))
                        }
                    })
                    .await
                    .map_err(|e| e.to_string())??;
                    Ok::<(), String>(())
                })
                .await;
                match res {
                    Ok(Ok(())) => {
                        cx.update(|cx| {
                            if !guard.is_valid(reg.session.read(cx)) {
                                return;
                            }
                            let search_q = reg.conversation.update(cx, |c, _| {
                                if let Some(th) = c.threads.iter_mut().find(|x| x.id == tid) {
                                    th.pin_protected = true;
                                }
                                c.pin_check_query.clear();
                                c.pin_matched_tids.clear();
                                c.pin_check_gen = c.pin_check_gen.wrapping_add(1);
                                c.search.clone()
                            });
                            purge_hidden_thread_caches(&reg, &tid, cx);
                            conv_for_thread(tid, "hide", true, cx);
                            if search_q.trim().len() == 4 {
                                schedule_pin_search_verify(search_q, cx);
                            }
                        });
                    }
                    Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
                    Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
                }
            })
            .detach();
        }
        _ => {
            cx.spawn(async move |cx: &mut AsyncApp| {
                let engine = Arc::clone(&reg.engine);
                let tid_bg = tid.clone();
                let res = spawn_bg(async move {
                    tokio::task::spawn_blocking(move || {
                        engine.messaging().set_thread_pin(&tid_bg, None)
                    })
                    .await
                    .map_err(|e| e.to_string())?
                })
                .await;
                match res {
                    Ok(Ok(())) => {
                        cx.update(|cx| {
                            if guard.is_valid(reg.session.read(cx)) {
                                purge_hidden_thread_caches(&reg, &tid, cx);
                                conv_for_thread(tid, "hide", true, cx);
                            }
                        });
                    }
                    Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
                    Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
                }
            })
            .detach();
        }
    }
}

pub fn unhide_conv_now(tid: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let is_locked = {
        let conv = reg.conversation.read(cx);
        conv.threads.iter().any(|th| {
            th.id == tid && th.hidden && th.pin_protected && !conv.unlocked_hidden.contains(&tid)
        })
    };
    if is_locked {
        let lang = reg.lang(cx);
        reg.show_toast(
            t(
                lang,
                "Hãy mở khoá cuộc trò chuyện bằng mã PIN trước khi bỏ ẩn",
                "Unlock the conversation with its PIN before unhiding",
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
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || engine.messaging().set_thread_pin(&tid_bg, None))
                .await
                .map_err(|e| e.to_string())?
        })
        .await;
        match res {
            Ok(Ok(())) => {
                cx.update(|cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    reg.conversation.update(cx, |c, cx| {
                        c.unlocked_hidden.remove(&tid);
                        c.pin_matched_tids.remove(&tid);
                        if let Some(th) = c.threads.iter_mut().find(|x| x.id == tid) {
                            th.pin_protected = false;
                        }
                        cx.notify();
                    });
                    conv_for_thread(tid, "hide", false, cx);
                });
            }
            Ok(Err(e)) => toast_async_if_guard(&reg, &guard, e, true, cx),
            Err(e) => toast_async_if_guard(&reg, &guard, e.to_string(), true, cx),
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_engine(tag: &str) -> (std::path::PathBuf, zalo_engine::ZaloEngine) {
        let dir = std::env::temp_dir().join(format!(
            "zaly-conv-pin-{tag}-{}-{}",
            std::process::id(),
            crate::runtime::unix_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        let eng = zalo_engine::ZaloEngine::new_headless(dir.clone()).expect("headless engine");
        (dir, eng)
    }

    #[test]
    fn plan_prioritizes_pin_protected_threads_over_hidden_only_threads() {
        let threads = vec![
            domain::Thread {
                id: "hidden-no-pin".into(),
                hidden: true,
                pin_protected: false,
                ..Default::default()
            },
            domain::Thread {
                id: "pin-1".into(),
                hidden: true,
                pin_protected: true,
                ..Default::default()
            },
        ];
        let plan = build_pin_verification_plan(&threads, &[], false, None);
        assert!(plan.requires_current_pin);
        assert_eq!(plan.verify_targets, vec!["pin-1".to_string()]);
        assert_eq!(
            plan.all_pin_tids,
            vec!["pin-1".to_string(), "hidden-no-pin".to_string()]
        );
    }

    #[test]
    fn plan_enforces_pin_verification_when_only_server_hidden_pin_is_active() {
        let threads = vec![domain::Thread {
            id: "hidden-srv".into(),
            hidden: true,
            pin_protected: false,
            ..Default::default()
        }];
        let plan = build_pin_verification_plan(&threads, &[], true, None);
        assert!(plan.requires_current_pin);
        assert_eq!(plan.verify_targets, vec!["hidden-srv".to_string()]);

        // Even with no threads loaded yet, server_pin_active still requires verification (fails closed).
        let empty_plan = build_pin_verification_plan(&[], &[], true, None);
        assert!(empty_plan.requires_current_pin);
        assert!(empty_plan.verify_targets.is_empty());
    }

    #[test]
    fn verify_existing_pin_blocks_empty_wrong_and_missing_targets_before_mutation() {
        let (dir, engine) = temp_engine("verify-guard");
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        engine
            .messaging()
            .set_thread_pin("t-pin", Some("1234"))
            .expect("enroll pin");

        let threads = vec![
            domain::Thread {
                id: "t-hidden-only".into(),
                hidden: true,
                pin_protected: false,
                ..Default::default()
            },
            domain::Thread {
                id: "t-pin".into(),
                hidden: true,
                pin_protected: true,
                ..Default::default()
            },
        ];
        let plan = build_pin_verification_plan(&threads, &[], false, None);

        // Empty current PIN and wrong PIN must both fail verification (covers set/change/clear & hide overwrite).
        rt.block_on(async {
            assert!(
                verify_existing_pin_before_mutation(&engine, &plan, "")
                    .await
                    .is_err()
            );
            assert!(
                verify_existing_pin_before_mutation(&engine, &plan, "9999")
                    .await
                    .is_err()
            );
            assert!(
                verify_existing_pin_before_mutation(&engine, &plan, "1234")
                    .await
                    .is_ok()
            );

            // Server PIN active with zero enrolled verification targets must fail closed.
            let orphan_plan = build_pin_verification_plan(&[], &[], true, None);
            assert!(
                verify_existing_pin_before_mutation(&engine, &orphan_plan, "1234")
                    .await
                    .is_err()
            );
        });

        let _ = std::fs::remove_dir_all(&dir);
    }
}
