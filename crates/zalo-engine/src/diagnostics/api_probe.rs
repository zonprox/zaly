//! Live API health probe (`probe_all_apis`), hidden-host probe, and dev-only raw inspection.

use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};

use crate::context::EngineContext;
use crate::messaging::{moderation, pins, receipts, rich, threads};
use crate::productivity::{labels, reminders, todos};
use crate::session::SessionService;
use crate::social::{friends, group_actions, groups, profile};
use crate::stickers::{gif, packs};

pub(crate) async fn probe_hidden_hosts(ctx: &EngineContext) -> String {
    let parts = match ctx.session_parts() {
        Ok(p) => p,
        Err(e) => return format!("session error: {e}"),
    };
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let hosts = [
        zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["conversation"])
            .unwrap_or_else(|| "https://tt-convers-wpa.chat.zalo.me".to_string()),
        "https://dev-wpa.chat.zalo.me".to_string(),
    ];
    let mut out = String::new();
    for host in hosts {
        let t0 = Instant::now();
        let payload = json!({ "add_threads": "[]", "del_threads": "[]", "imei": parts.imei });
        let fut = zalo_protocol::http::pc_post(
            &proto_ctx,
            &parts.secret,
            &host,
            "/api/hiddenconvers/add-remove",
            &payload,
            Some(&parts.cookies),
        );
        let res = match tokio::time::timeout(Duration::from_secs(8), fut).await {
            Err(_) => "TIMEOUT after 8s".to_string(),
            Ok(Err(e)) => format!("ERROR: {e}"),
            Ok(Ok(v)) => format!("resp={v}"),
        };
        out.push_str(&format!(
            "[hidden-probe] {host} ({}ms): {res}\n",
            t0.elapsed().as_millis()
        ));
    }
    out
}

pub(crate) async fn debug_raw(
    ctx: &EngineContext,
    host_key: &str,
    path: &str,
    method: &str,
    payload: &Value,
) -> Result<Value, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let keys: Vec<&str> = host_key.split(',').collect();
    let host = if host_key == "login" {
        "https://wpa.chat.zalo.me".to_string()
    } else if host_key.starts_with("http") {
        host_key.to_string()
    } else {
        zalo_protocol::http::resolve_host(&ctx.service_map_value(), &keys)
            .ok_or_else(|| format!("no host configured for key {host_key}"))?
    };
    if method == "GET" {
        zalo_protocol::http::pc_get_with_cookies(
            &proto_ctx,
            &parts.secret,
            &host,
            path,
            payload,
            Some(&parts.cookies),
        )
        .await
        .map_err(|e| e.to_string())
    } else {
        zalo_protocol::http::pc_post(
            &proto_ctx,
            &parts.secret,
            &host,
            path,
            payload,
            Some(&parts.cookies),
        )
        .await
        .map_err(|e| e.to_string())
    }
}

pub(crate) fn debug_decode(ctx: &EngineContext, data: &str) -> Result<Value, String> {
    let parts = ctx.session_parts()?;
    let plain =
        zalo_protocol::crypto::decode_aes_secret(&parts.secret, data).map_err(|e| e.to_string())?;
    match serde_json::from_str::<Value>(&plain) {
        Ok(v) => Ok(v),
        Err(_) => Ok(json!({ "plain": plain })),
    }
}

pub(crate) async fn probe_all_apis(ctx: &EngineContext) -> Value {
    let mut checks: Vec<Value> = Vec::new();
    let mut push_check = |name: &str, ms: u128, res: Result<String, String>| {
        let (ok, detail) = match res {
            Ok(d) => (true, d),
            Err(e) => (false, e),
        };
        checks.push(json!({
            "name": name,
            "ok": ok,
            "ms": ms as u64,
            "detail": detail,
        }));
    };

    macro_rules! probe {
        ($name:expr, $expr:expr, |$v:ident| $fmt:expr) => {{
            let t0 = Instant::now();
            let r = ($expr).await.map(|$v| $fmt);
            push_check($name, t0.elapsed().as_millis(), r);
        }};
    }

    let sess = SessionService::new(Arc::new(ctx.clone()))
        .session_status()
        .await;
    push_check(
        "session_status",
        0,
        if sess.logged_in {
            Ok("logged_in=true".into())
        } else {
            Err("not_logged_in".into())
        },
    );
    if !sess.logged_in {
        return json!({
            "ok": false,
            "passed": 0,
            "failed": 1,
            "total": 1,
            "checks": checks,
        });
    }

    probe!("own_profile", profile::own_profile(ctx), |v| {
        format!("name={}", v.name)
    });

    let t0 = Instant::now();
    let threads_res = threads::threads(ctx).await;
    let threads_list = threads_res.clone().unwrap_or_default();
    push_check(
        "threads",
        t0.elapsed().as_millis(),
        threads_res.map(|v| format!("count={}", v.len())),
    );

    probe!("friends_list", friends::friends_list(ctx), |v| {
        format!("count={}", v.len())
    });
    probe!(
        "friend_requests_incoming",
        friends::friend_requests_incoming(ctx),
        |v| {
            let inc = v.iter().filter(|x| x.incoming).count();
            format!("total={} incoming={inc}", v.len())
        }
    );
    probe!(
        "friend_requests_sent",
        friends::friend_requests_sent(ctx),
        |v| format!("count={}", v.len())
    );
    probe!("get_aliases", moderation::get_aliases(ctx), |v| format!(
        "count={}",
        v.len()
    ));
    probe!(
        "get_pin_conversations",
        moderation::get_pin_conversations(ctx),
        |v| {
            let n = v
                .get("conversations")
                .and_then(Value::as_array)
                .map(|a| a.len())
                .unwrap_or(0);
            format!("pins={n}")
        }
    );
    probe!("get_mute", moderation::get_mute(ctx), |v| {
        let n = v
            .get("chatEntries")
            .and_then(Value::as_array)
            .map(|a| a.len())
            .unwrap_or(0);
        format!("muted={n}")
    });
    probe!(
        "get_hidden_conversations",
        moderation::get_hidden_conversations(ctx),
        |v| {
            let n = v
                .get("threads")
                .and_then(Value::as_array)
                .map(|a| a.len())
                .unwrap_or(0);
            format!("hidden={n}")
        }
    );
    probe!(
        "get_archived_conversations",
        moderation::get_archived_conversations(ctx),
        |v| {
            let n = v
                .get("items")
                .and_then(Value::as_array)
                .map(|a| a.len())
                .unwrap_or(0);
            format!("archived={n}")
        }
    );
    probe!("get_conversation_labels", labels::refresh(ctx), |v| {
        format!("labels={}", v.labels.len())
    });
    probe!(
        "get_unread_marks",
        moderation::get_unread_marks(ctx),
        |v| format!("count={}", v.len())
    );
    probe!(
        "get_auto_delete_convers",
        moderation::get_auto_delete_convers(ctx),
        |v| format!("count={}", v.len())
    );
    probe!(
        "parse_link",
        rich::parse_link(ctx, "https://zalo.me"),
        |v| { format!("title={}", v.title.chars().take(40).collect::<String>()) }
    );

    {
        let t0 = Instant::now();
        let stickers = packs::greeting_stickers(ctx).await;
        push_check(
            "greeting_stickers",
            t0.elapsed().as_millis(),
            Ok(format!("stickers={}", stickers.len())),
        );
    }
    {
        let t0 = Instant::now();
        let store = packs::sticker_store(ctx).await;
        push_check(
            "sticker_store",
            t0.elapsed().as_millis(),
            Ok(format!("packs={}", store.len())),
        );
    }
    {
        let t0 = Instant::now();
        let mine = packs::my_sticker_packs(ctx).await;
        push_check(
            "my_sticker_packs",
            t0.elapsed().as_millis(),
            Ok(format!("packs={}", mine.len())),
        );
    }

    probe!("gif_trending", gif::gif_trending(ctx), |v| {
        format!("items={}", v.len())
    });
    probe!("gif_search", gif::gif_search(ctx, "hello"), |v| {
        format!("items={}", v.len())
    });
    probe!("todo_list", todos::list(ctx), |v| {
        format!("items={}", v.len())
    });

    let friend_tid = threads_list
        .iter()
        .find(|t| !t.group && !t.oa && !t.cloud)
        .map(|t| t.id.clone());
    let group_tid = threads_list.iter().find(|t| t.group).map(|t| t.id.clone());

    if let Some(ref fid) = friend_tid {
        probe!("user_profile", profile::user_profile(ctx, fid), |v| {
            format!("name={}", v.name)
        });
        probe!("profile_extra", profile::profile_extra(ctx, fid), |v| {
            format!("keys={}", v.as_object().map(|o| o.len()).unwrap_or(0))
        });
        probe!("related_groups", friends::related_groups(ctx, fid), |v| {
            format!("groups={}", v.len())
        });
        probe!(
            "get_last_online",
            profile::get_last_online(ctx, fid),
            |v| format!("lastOnline={}", v["lastOnline"])
        );
        {
            let t0 = Instant::now();
            let items = pins::get_pinned(ctx, fid).await;
            push_check(
                "get_pinned_1on1",
                t0.elapsed().as_millis(),
                Ok(format!("items={}", items.len())),
            );
        }
        {
            let t0 = Instant::now();
            let list = reminders::list(ctx, fid).await;
            push_check(
                "reminder_list_1on1",
                t0.elapsed().as_millis(),
                Ok(format!("count={}", list.len())),
            );
        }
        probe!(
            "get_msg_status_1on1",
            receipts::get_msg_status(ctx, fid, &[]),
            |v| format!("entries={}", v.len())
        );
    }

    if let Some(ref gid) = group_tid {
        {
            let t0 = Instant::now();
            let info = groups::group_info(ctx, gid).await;
            push_check(
                "group_info",
                t0.elapsed().as_millis(),
                Ok(format!("members={}", info.members.len())),
            );
        }
        probe!(
            "group_link_detail",
            group_actions::group_link(ctx, gid, "detail"),
            |v| format!("has_link={}", !v.is_empty())
        );
        {
            let t0 = Instant::now();
            let items = pins::get_pinned(ctx, gid).await;
            push_check(
                "get_pinned_group",
                t0.elapsed().as_millis(),
                Ok(format!("items={}", items.len())),
            );
        }
        {
            let t0 = Instant::now();
            let list = reminders::list(ctx, gid).await;
            push_check(
                "reminder_list_group",
                t0.elapsed().as_millis(),
                Ok(format!("count={}", list.len())),
            );
        }
        probe!(
            "get_msg_status_group",
            receipts::get_msg_status(ctx, gid, &[]),
            |v| format!("entries={}", v.len())
        );
    }

    let gids: Vec<String> = group_tid.into_iter().collect();
    let fids: Vec<String> = friend_tid.into_iter().collect();
    probe!(
        "get_last_seen_bulk",
        receipts::get_last_seen_bulk(ctx, &fids, &gids),
        |v| format!("entries={}", v.len())
    );

    let passed = checks
        .iter()
        .filter(|c| c["ok"].as_bool() == Some(true))
        .count();
    let failed = checks.len().saturating_sub(passed);
    let last_ws_close = ctx.last_ws_close().map(|d| {
        json!({
            "code": d.code,
            "reason": d.reason,
            "at_ms": d.at_ms,
        })
    });
    json!({
        "ok": failed == 0,
        "passed": passed,
        "failed": failed,
        "total": checks.len(),
        "last_ws_close": last_ws_close,
        "checks": checks,
    })
}
