//! Conversation pin/unpin (with tab tracking) and conversation deletion / post-leave cleanup.

use std::collections::HashMap;

use serde_json::{Value, json};
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};

use super::cache::AuxThreadSnapshot;
use super::now_millis;
use super::send::check_zalo_ec;
use crate::context::EngineContext;

pub(crate) fn strip_pin_prefix(raw: &str) -> &str {
    let t = raw.trim();
    t.strip_prefix('g')
        .or_else(|| t.strip_prefix('u'))
        .filter(|rest| !rest.is_empty())
        .unwrap_or(t)
}

/// Parse `/api/pinconvers/list` payload into ordered `pin_ids` and `pin_tab_by_id`
/// (`1` for `conversations`, `2` for `otherTabConvs`).
pub(crate) fn parse_pin_list_with_tabs(v: &Value) -> (Vec<String>, HashMap<String, u8>) {
    let mut out = Vec::new();
    let mut tab_map = HashMap::new();
    let tab1 = v
        .get("conversations")
        .or_else(|| v.pointer("/data/conversations"))
        .or_else(|| v.get("data"))
        .and_then(|x| x.as_array());
    let tab2 = v
        .get("otherTabConvs")
        .or_else(|| v.pointer("/data/otherTabConvs"))
        .and_then(|x| x.as_array());

    for (tab_num, list) in [(1u8, tab1), (2u8, tab2)] {
        let Some(items) = list else {
            continue;
        };
        for x in items {
            let Some(s) = x.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            if !out.iter().any(|p| p == s) {
                out.push(s.to_string());
            }
            tab_map.entry(s.to_string()).or_insert(tab_num);
            let bare = strip_pin_prefix(s);
            if !bare.is_empty() && bare != s {
                tab_map.entry(bare.to_string()).or_insert(tab_num);
            }
        }
    }
    (out, tab_map)
}

pub(crate) fn resolve_pin_target(
    aux: &AuxThreadSnapshot,
    thread_id: &str,
    fallback_is_group: bool,
) -> (String, u8, bool) {
    let tid = thread_id.trim();
    let g_pref = format!("g{tid}");
    let u_pref = format!("u{tid}");
    let prefixed = if aux.pin_ids.iter().any(|p| p == &g_pref) {
        g_pref.clone()
    } else if aux.pin_ids.iter().any(|p| p == &u_pref) {
        u_pref.clone()
    } else if fallback_is_group {
        g_pref
    } else {
        u_pref
    };

    let tab_opt = aux
        .pin_tab_by_id
        .get(&prefixed)
        .or_else(|| aux.pin_tab_by_id.get(tid))
        .copied();
    match tab_opt {
        Some(tab) => (prefixed, tab, true),
        None => (prefixed, 1, false),
    }
}

pub(crate) fn apply_pin_cache_update(
    aux: &mut AuxThreadSnapshot,
    me_uid: &str,
    thread_id: &str,
    prefixed: &str,
    tab: u8,
    pinned: bool,
) {
    let tid = thread_id.trim();
    aux.reset_for_uid(me_uid);
    let g_pref = format!("g{tid}");
    let u_pref = format!("u{tid}");
    aux.pin_ids
        .retain(|p| p != tid && p != &g_pref && p != &u_pref);
    aux.pin_tab_by_id.remove(tid);
    aux.pin_tab_by_id.remove(&g_pref);
    aux.pin_tab_by_id.remove(&u_pref);
    if pinned {
        aux.pin_ids.push(prefixed.to_string());
        aux.pin_tab_by_id.insert(prefixed.to_string(), tab);
        aux.pin_tab_by_id.insert(tid.to_string(), tab);
    }
}

pub(crate) fn remove_thread_from_aux_cache(aux: &mut AuxThreadSnapshot, thread_id: &str) {
    let tid = thread_id.trim();
    if tid.is_empty() {
        return;
    }
    let g_pref = format!("g{tid}");
    let u_pref = format!("u{tid}");
    let matches_tid = |p: &String| p == tid || p == &g_pref || p == &u_pref;
    aux.pin_ids.retain(|p| !matches_tid(p));
    aux.hidden_ids.retain(|p| !matches_tid(p));
    aux.archived_ids.retain(|p| !matches_tid(p));
    aux.pin_tab_by_id.remove(tid);
    aux.pin_tab_by_id.remove(&g_pref);
    aux.pin_tab_by_id.remove(&u_pref);
}

pub(crate) async fn get_pin_conversations(ctx: &EngineContext) -> Result<Value, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["conversation"])
        .unwrap_or_else(|| "https://tt-convers-wpa.chat.zalo.me".to_string());
    let v = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/pinconvers/list",
        &json!({"imei": parts.imei}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(v.get("data").cloned().unwrap_or(v))
}

pub(crate) async fn set_pin_conversation(
    ctx: &EngineContext,
    thread_id: &str,
    pinned: bool,
) -> Result<(), String> {
    let tid = thread_id.trim();
    if tid.is_empty() || tid == "0" {
        return Err("missing thread id".into());
    }
    let _pin_guard = ctx.pin_lock.lock().await;
    let guard = ctx.session_guard();
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;

    let fallback_is_group = ctx.is_group(tid);
    let (mut effective_prefixed, mut effective_tab, tab_known) = ctx
        .msg_caches
        .aux_thread_cache
        .lock()
        .map(|aux| resolve_pin_target(&aux, tid, fallback_is_group))
        .unwrap_or_else(|_| {
            let p = if fallback_is_group {
                format!("g{tid}")
            } else {
                format!("u{tid}")
            };
            (p, 1, false)
        });

    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["conversation"])
        .unwrap_or_else(|| "https://tt-convers-wpa.chat.zalo.me".to_string());
    let resp = zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/pinconvers/updatev2",
        &json!({
            "actionType": if pinned { 1 } else { 2 },
            "conversations": [effective_prefixed],
            "tab": effective_tab,
        }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    check_zalo_ec(
        &resp,
        if pinned {
            "Pin conversation"
        } else {
            "Unpin conversation"
        },
    )?;

    if !pinned
        && !tab_known
        && let Ok(list_val) = get_pin_conversations(ctx).await
    {
        let (server_pins, server_tabs) = parse_pin_list_with_tabs(&list_val);
        let g_pref = format!("g{tid}");
        let u_pref = format!("u{tid}");
        let still_listed = server_pins
            .iter()
            .find(|p| p.as_str() == g_pref || p.as_str() == u_pref || p.as_str() == tid)
            .cloned();
        if let Some(found_entry) = still_listed {
            let retry_pref = if found_entry == tid {
                effective_prefixed.clone()
            } else {
                found_entry
            };
            let retry_tab = server_tabs
                .get(&retry_pref)
                .or_else(|| server_tabs.get(tid))
                .copied()
                .unwrap_or(2);
            let final_tab = if retry_tab == effective_tab && retry_pref == effective_prefixed {
                2
            } else {
                retry_tab
            };
            let resp2 = zalo_protocol::http::pc_post(
                &proto_ctx,
                &parts.secret,
                &host,
                "/api/pinconvers/updatev2",
                &json!({
                    "actionType": 2,
                    "conversations": [retry_pref],
                    "tab": final_tab,
                }),
                Some(&parts.cookies),
            )
            .await
            .map_err(|e| e.to_string())?;
            check_zalo_ec(&resp2, "Unpin conversation")?;
            effective_prefixed = retry_pref;
            effective_tab = final_tab;
        }
    }

    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let me_uid = ctx.current_uid().unwrap_or_default();
    ctx.msg_caches.bump_pin_mutation_gen();
    if let Ok(mut aux) = ctx.msg_caches.aux_thread_cache.lock() {
        apply_pin_cache_update(
            &mut aux,
            &me_uid,
            tid,
            &effective_prefixed,
            effective_tab,
            pinned,
        );
    }
    ctx.db
        .set_conversation_flags(tid, None, None, Some(pinned), None);
    Ok(())
}

/// Commit a pin snapshot fetched by `threads()` into `aux_thread_cache` and SQLite only if
/// `pin_mutation_gen` has not changed since before the network fetch.
pub(crate) fn commit_threads_aux_snapshot(
    ctx: &EngineContext,
    me_uid: &str,
    pin_gen_before: u64,
    pins_ok: bool,
    parsed_pins: Option<(Vec<String>, HashMap<String, u8>)>,
    parsed_hidden: Option<Vec<String>>,
    parsed_archived: Option<Vec<String>>,
) -> (Vec<String>, Vec<String>, Vec<String>) {
    let mut should_sync_db_pins = false;
    let (pin_ids, hidden_ids, archived_ids) =
        if let Ok(mut g) = ctx.msg_caches.aux_thread_cache.lock() {
            g.reset_for_uid(me_uid);
            let pin_fresh = ctx.msg_caches.current_pin_mutation_gen() == pin_gen_before;
            if pin_fresh && let Some((v, tab_map)) = parsed_pins {
                g.pin_ids = v;
                g.pin_tab_by_id = tab_map;
                should_sync_db_pins = pins_ok;
            }
            if let Some(v) = parsed_hidden {
                g.hidden_ids = v;
            }
            if let Some(v) = parsed_archived {
                g.archived_ids = v;
            }
            (
                g.pin_ids.clone(),
                g.hidden_ids.clone(),
                g.archived_ids.clone(),
            )
        } else {
            let pin_fresh = ctx.msg_caches.current_pin_mutation_gen() == pin_gen_before;
            should_sync_db_pins = pins_ok && pin_fresh;
            (
                if pin_fresh {
                    parsed_pins.map(|(v, _)| v).unwrap_or_default()
                } else {
                    Vec::new()
                },
                parsed_hidden.unwrap_or_default(),
                parsed_archived.unwrap_or_default(),
            )
        };
    if should_sync_db_pins && ctx.msg_caches.current_pin_mutation_gen() == pin_gen_before {
        ctx.sync_pinned_flags(&pin_ids);
    }
    (pin_ids, hidden_ids, archived_ids)
}

fn build_delete_conver_request(
    ctx: &EngineContext,
    thread_id: &str,
    is_group: bool,
    uid: Option<&str>,
    imei: &str,
) -> (String, &'static str, Value, i64) {
    let latest = ctx
        .db
        .history(thread_id, None, None, 1)
        .ok()
        .and_then(|mut v| v.pop());
    let last_msg_id = latest
        .as_ref()
        .map(|m| m.msg_id.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("0")
        .to_string();
    let last_cli_id = latest
        .as_ref()
        .map(|m| m.cli_msg_id.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("0")
        .to_string();
    let last_ts = latest.as_ref().map(|m| m.ts).unwrap_or(0);
    let conv_last_ts = ctx
        .db
        .conversations()
        .into_iter()
        .find(|c| c.id == thread_id)
        .map(|c| c.last_ts)
        .unwrap_or(0);
    let cutoff_ts = last_ts.max(conv_last_ts).max(now_millis());
    let owner_id = latest
        .as_ref()
        .map(|m| m.sender_uid.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let from_me = latest.as_ref().is_some_and(|m| m.from == "me");
            if from_me {
                uid.unwrap_or("0").to_string()
            } else {
                thread_id.to_string()
            }
        });
    let conver = json!({
        "ownerId": owner_id,
        "cliMsgId": last_cli_id,
        "globalMsgId": last_msg_id,
        "ts": last_ts,
    });
    let smap = ctx.service_map_value();
    if is_group {
        let host = zalo_protocol::http::resolve_host(&smap, &["group"])
            .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
        (
            host,
            "/api/group/deleteconver",
            json!({
                "grid": thread_id,
                "cliMsgId": last_cli_id,
                "conver": conver,
                "onlyMe": 1,
                "imei": imei,
            }),
            cutoff_ts,
        )
    } else {
        let host = zalo_protocol::http::resolve_host(&smap, &["chat", "chat4"])
            .unwrap_or_else(|| "https://tt-chat4-wpa.chat.zalo.me".to_string());
        (
            host,
            "/api/message/deleteconver",
            json!({
                "toid": thread_id,
                "cliMsgId": last_cli_id,
                "conver": conver,
                "onlyMe": 1,
                "imei": imei,
            }),
            cutoff_ts,
        )
    }
}

pub(crate) async fn delete_conversation(
    ctx: &EngineContext,
    thread_id: &str,
) -> Result<(), String> {
    let guard = ctx.session_guard();
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let is_group = ctx.is_group(thread_id);
    let (host, path, payload, cutoff_ts) = build_delete_conver_request(
        ctx,
        thread_id,
        is_group,
        proto_ctx.uid.as_deref(),
        &parts.imei,
    );
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        path,
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    finalize_delete_conversation_local(ctx, thread_id, cutoff_ts)
}

/// Delete a group conversation locally right after leaving a group: attempts server
/// `deleteconver` best-effort and **always** cleans local DB messages, `group_ids`, and
/// `aux_thread_cache` even when `deleteconver` fails transiently post-leave.
pub(crate) async fn delete_conversation_after_leave(
    ctx: &EngineContext,
    gid: &str,
) -> Result<(), String> {
    let gid = gid.trim();
    if gid.is_empty() || gid == "0" {
        return Err("missing group id".into());
    }
    let guard = ctx.session_guard();
    let cutoff_ts = if let Ok(parts) = ctx.session_parts() {
        let mut proto_ctx: Context = parts.ctx;
        proto_ctx.api_type = PC_API_TYPE;
        proto_ctx.api_version = PC_API_VERSION;
        let (host, path, payload, cutoff_ts) =
            build_delete_conver_request(ctx, gid, true, proto_ctx.uid.as_deref(), &parts.imei);
        if let Err(err) = zalo_protocol::http::pc_post(
            &proto_ctx,
            &parts.secret,
            &host,
            path,
            &payload,
            Some(&parts.cookies),
        )
        .await
        {
            tracing::warn!(
                group_id = gid,
                error = %err,
                "post-leave deleteconver failed transiently; proceeding with local cleanup"
            );
        }
        cutoff_ts
    } else {
        now_millis()
    };

    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    finalize_delete_conversation_local(ctx, gid, cutoff_ts)?;
    ctx.db.remove_group_id(gid);
    if let Ok(mut aux) = ctx.msg_caches.aux_thread_cache.lock() {
        remove_thread_from_aux_cache(&mut aux, gid);
    }
    Ok(())
}

pub(crate) fn finalize_delete_conversation_local(
    ctx: &EngineContext,
    thread_id: &str,
    cutoff_ts: i64,
) -> Result<(), String> {
    ctx.db
        .delete_thread_local_before(thread_id, cutoff_ts)
        .map_err(|e| e.to_string())?;
    ctx.msg_caches.invalidate_thread_msg_cache(thread_id);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_ctx(tag: &str) -> (EngineContext, std::path::PathBuf) {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "zalo-engine-mod-thread-{tag}-{}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let ctx = EngineContext::new_headless(dir.clone()).expect("EngineContext::new_headless");
        (ctx, dir)
    }

    #[test]
    fn parse_pin_list_with_tabs_tracks_tab1_and_tab2_and_resolves_target() {
        let val = json!({
            "conversations": ["g111", "u222"],
            "otherTabConvs": ["g333", "444"]
        });
        let (pins, tabs) = parse_pin_list_with_tabs(&val);
        assert_eq!(pins, vec!["g111", "u222", "g333", "444"]);
        assert_eq!(tabs.get("g111"), Some(&1));
        assert_eq!(tabs.get("111"), Some(&1));
        assert_eq!(tabs.get("u222"), Some(&1));
        assert_eq!(tabs.get("222"), Some(&1));
        assert_eq!(tabs.get("g333"), Some(&2));
        assert_eq!(tabs.get("333"), Some(&2));
        assert_eq!(tabs.get("444"), Some(&2));

        let aux = AuxThreadSnapshot {
            me_uid: "me".into(),
            pin_ids: pins,
            hidden_ids: Vec::new(),
            archived_ids: Vec::new(),
            pin_tab_by_id: tabs,
        };
        assert_eq!(
            resolve_pin_target(&aux, "333", false),
            ("g333".to_string(), 2, true)
        );
        assert_eq!(
            resolve_pin_target(&aux, "222", true),
            ("u222".to_string(), 1, true)
        );
        assert_eq!(
            resolve_pin_target(&aux, "999", true),
            ("g999".to_string(), 1, false)
        );
    }

    #[test]
    fn apply_pin_cache_update_and_remove_thread_keep_aux_cache_consistent() {
        let mut aux = AuxThreadSnapshot::default();
        apply_pin_cache_update(&mut aux, "u_me", "555", "g555", 2, true);
        assert_eq!(aux.pin_ids, vec!["g555"]);
        assert_eq!(aux.pin_tab_by_id.get("g555"), Some(&2));
        assert_eq!(aux.pin_tab_by_id.get("555"), Some(&2));

        apply_pin_cache_update(&mut aux, "u_me", "555", "g555", 2, false);
        assert!(aux.pin_ids.is_empty());
        assert!(!aux.pin_tab_by_id.contains_key("g555"));
        assert!(!aux.pin_tab_by_id.contains_key("555"));

        aux.pin_ids = vec!["g777".into(), "u888".into()];
        aux.hidden_ids = vec!["777".into()];
        aux.archived_ids = vec!["g777".into()];
        aux.pin_tab_by_id.insert("g777".into(), 1);
        aux.pin_tab_by_id.insert("777".into(), 1);
        remove_thread_from_aux_cache(&mut aux, "777");
        assert_eq!(aux.pin_ids, vec!["u888"]);
        assert!(aux.hidden_ids.is_empty());
        assert!(aux.archived_ids.is_empty());
        assert!(!aux.pin_tab_by_id.contains_key("g777"));
        assert!(!aux.pin_tab_by_id.contains_key("777"));
    }

    #[tokio::test]
    async fn delete_conversation_after_leave_always_cleans_local_state_without_session() {
        let (ctx, dir) = test_ctx("leave-cleanup");
        let gid = "9876543210";
        ctx.db.merge_group_ids(&[gid.into(), "111222".into()]);
        ctx.db
            .remember_conversation(gid, "Project Group", "", "group");
        ctx.db.insert_sent(gid, "bye", 10_000);
        {
            let mut aux = ctx.msg_caches.aux_thread_cache.lock().unwrap();
            aux.pin_ids.push(format!("g{gid}"));
            aux.pin_tab_by_id.insert(format!("g{gid}"), 2);
            aux.hidden_ids.push(gid.into());
        }

        // Even with no active session (so server deleteconver cannot run / fails transiently),
        // delete_conversation_after_leave cleans DB messages, group_ids, and aux_thread_cache.
        delete_conversation_after_leave(&ctx, gid)
            .await
            .expect("local cleanup after leave must succeed");

        assert!(ctx.db.history(gid, None, None, 10).unwrap().is_empty());
        assert!(!ctx.db.is_conversation_group(gid));
        assert!(ctx.db.is_conversation_group("111222"));
        let aux = ctx.msg_caches.aux_thread_cache.lock().unwrap();
        assert!(aux.pin_ids.is_empty());
        assert!(aux.hidden_ids.is_empty());
        assert!(aux.pin_tab_by_id.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn commit_threads_aux_snapshot_ignores_stale_pins_when_mutation_gen_advances() {
        let (ctx, dir) = test_ctx("pin-gen-race");
        ctx.db.remember_conversation("555", "Team", "", "group");

        // Simulate `threads()` capturing generation before an in-flight pin fetch.
        let gen_before = ctx.msg_caches.current_pin_mutation_gen();

        // Meanwhile `set_pin_conversation` completes and unpins "555" while bumping generation.
        ctx.msg_caches.bump_pin_mutation_gen();
        if let Ok(mut aux) = ctx.msg_caches.aux_thread_cache.lock() {
            apply_pin_cache_update(&mut aux, "", "555", "g555", 1, false);
        }
        ctx.db
            .set_conversation_flags("555", None, None, Some(false), None);

        // Stale `threads()` snapshot arrives with old `g555` pin.
        let mut stale_tabs = HashMap::new();
        stale_tabs.insert("g555".to_string(), 1u8);
        let (pins, _, _) = commit_threads_aux_snapshot(
            &ctx,
            "",
            gen_before,
            true,
            Some((vec!["g555".to_string()], stale_tabs)),
            None,
            None,
        );

        // Stale snapshot must NOT resurrect "g555" in RAM cache or SQLite.
        assert!(pins.is_empty(), "stale pin must be ignored, got {pins:?}");
        assert!(
            ctx.msg_caches
                .aux_thread_cache
                .lock()
                .unwrap()
                .pin_ids
                .is_empty()
        );
        let conv = ctx
            .db
            .conversations()
            .into_iter()
            .find(|c| c.id == "555")
            .unwrap();
        assert!(!conv.pinned);

        // A fresh snapshot captured at the new generation applies normally.
        let gen_fresh = ctx.msg_caches.current_pin_mutation_gen();
        let mut fresh_tabs = HashMap::new();
        fresh_tabs.insert("u999".to_string(), 2u8);
        let (pins2, _, _) = commit_threads_aux_snapshot(
            &ctx,
            "",
            gen_fresh,
            true,
            Some((vec!["u999".to_string()], fresh_tabs)),
            None,
            None,
        );
        assert_eq!(pins2, vec!["u999"]);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
