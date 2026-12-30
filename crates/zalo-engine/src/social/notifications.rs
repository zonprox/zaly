//! Notification Center feed aggregation and persisted read-state tracking.

use std::collections::HashSet;
use std::time::Duration;

use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::conversation::Thread;
use zalo_domain::model::social::{FriendRequest, NotificationItem};

use crate::context::EngineContext;
use crate::messaging::moderation::recent_activity_events;
use crate::messaging::threads::is_thread_muted_in_db;
use crate::productivity::reminders::list as reminders;

pub(crate) fn load_notif_read_state(ctx: &EngineContext) -> (i64, HashSet<String>) {
    let seen_ts = ctx
        .db
        .setting("notifs_seen_ts")
        .and_then(|s| s.trim().parse::<i64>().ok())
        .unwrap_or(0);
    let read_ids: HashSet<String> = ctx
        .db
        .setting("notifs_read_ids")
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .unwrap_or_default()
        .into_iter()
        .collect();
    (seen_ts, read_ids)
}

pub(crate) fn save_notif_read_state(ctx: &EngineContext, seen_ts: i64, read_ids: &HashSet<String>) {
    ctx.db.set_setting("notifs_seen_ts", &seen_ts.to_string());
    let mut vec: Vec<&String> = read_ids.iter().collect();
    vec.sort();
    if vec.len() > 240 {
        vec.drain(0..vec.len() - 240);
    }
    if let Ok(json) = serde_json::to_string(&vec) {
        ctx.db.set_setting("notifs_read_ids", &json);
    }
}

pub(crate) async fn load_notifications(
    ctx: &EngineContext,
    my_name: &str,
    threads: &[Thread],
    incoming_reqs: &[FriendRequest],
) -> Vec<NotificationItem> {
    let mut out: Vec<NotificationItem> = Vec::new();
    let mut seen = HashSet::<String>::new();

    let lookup_thread = |tid: &str| -> (String, String) {
        threads
            .iter()
            .find(|t| t.id == tid)
            .map(|t| (t.name.clone(), t.avatar.clone()))
            .unwrap_or_default()
    };

    let lang = ctx.lang();

    for r in incoming_reqs.iter().filter(|r| r.incoming) {
        let key = format!("freq:{}", r.uid);
        if seen.insert(key.clone()) {
            out.push(NotificationItem {
                id: key,
                kind: "friend_req".into(),
                thread_id: r.uid.clone(),
                thread_name: r.name.clone(),
                avatar: r.avatar.clone(),
                title: match lang {
                    Lang::Vi => format!("{} muốn kết bạn", r.name),
                    Lang::En => format!("{} wants to connect", r.name),
                },
                body: if r.msg.trim().is_empty() {
                    t(
                        lang,
                        "Gửi lời mời kết bạn đến bạn",
                        "Sent you a friend request",
                    )
                    .into()
                } else {
                    r.msg.trim().to_string()
                },
                ts: r.ts,
                action_uid: r.uid.clone(),
                ..Default::default()
            });
        }
    }

    for thread in threads
        .iter()
        .filter(|t| t.unread > 0 && !t.muted && !t.hidden)
    {
        let key = format!("unread:{}", thread.id);
        if seen.insert(key.clone()) {
            out.push(NotificationItem {
                id: key,
                kind: "unread".into(),
                thread_id: thread.id.clone(),
                thread_name: thread.name.clone(),
                avatar: thread.avatar.clone(),
                title: match lang {
                    Lang::Vi => format!("{} ({} tin chưa đọc)", thread.name, thread.unread),
                    Lang::En => format!("{} ({} unread)", thread.name, thread.unread),
                },
                body: if thread.last.trim().is_empty() {
                    t(lang, "Tin nhắn mới", "New message").into()
                } else {
                    thread.last.trim().to_string()
                },
                ts: thread.last_ts,
                ..Default::default()
            });
        }
    }

    let rem_targets: Vec<(String, String, String)> = threads
        .iter()
        .filter(|t| !t.oa && !t.cloud && !t.hidden)
        .take(3)
        .map(|t| (t.id.clone(), t.name.clone(), t.avatar.clone()))
        .collect();
    let mut rem_set = tokio::task::JoinSet::new();
    for (tid, tname, tav) in rem_targets {
        let ctx_c = ctx.clone();
        rem_set.spawn(async move {
            let items = tokio::time::timeout(Duration::from_millis(1200), reminders(&ctx_c, &tid))
                .await
                .unwrap_or_default();
            (tid, tname, tav, items)
        });
    }
    let ctx_act = ctx.clone();
    let my_name_owned = my_name.to_string();
    let activity_fut =
        tokio::task::spawn_blocking(move || recent_activity_events(&ctx_act, &my_name_owned, 60));
    let rem_all_fut = async move {
        let mut results = Vec::new();
        while let Some(res) = rem_set.join_next().await {
            if let Ok(item) = res {
                results.push(item);
            }
        }
        results
    };
    let (rem_results, activity_res) = tokio::join!(rem_all_fut, activity_fut);

    for (tid, tname, tav, items) in rem_results {
        for r in items {
            let key = format!("rem-api:{}", r.id);
            if r.title.trim().is_empty() || !seen.insert(key.clone()) {
                continue;
            }
            seen.insert(format!("rem:rem-{}", r.id));
            out.push(NotificationItem {
                id: key,
                kind: "reminder".into(),
                thread_id: tid.clone(),
                thread_name: tname.clone(),
                avatar: tav.clone(),
                title: r.title,
                body: if tname.is_empty() {
                    t(lang, "Nhắc hẹn", "Reminder").into()
                } else {
                    match lang {
                        Lang::Vi => format!("Nhắc hẹn · {tname}"),
                        Lang::En => format!("Reminder · {tname}"),
                    }
                },
                ts: r.ts,
                due_ts: r.ts,
                ..Default::default()
            });
        }
    }

    for mut ev in activity_res.unwrap_or_default() {
        let dedup = if ev.kind == "reminder" {
            format!("rem:{}", ev.id)
        } else {
            ev.id.clone()
        };
        if ev.id.is_empty() || !seen.insert(dedup) {
            continue;
        }
        let suppressed = threads
            .iter()
            .find(|t| t.id == ev.thread_id)
            .map(|t| t.hidden || (t.muted && ev.kind != "reminder"))
            .unwrap_or_else(|| ev.kind != "reminder" && is_thread_muted_in_db(ctx, &ev.thread_id));
        if suppressed {
            continue;
        }
        let (tname, tav) = lookup_thread(&ev.thread_id);
        if !tname.is_empty() {
            ev.thread_name = tname;
        }
        ev.avatar = tav;
        ev.action_uid.clear();
        out.push(ev);
    }

    out.sort_by(|a, b| {
        let pa = if a.kind == "friend_req" {
            0
        } else if a.missed {
            1
        } else {
            2
        };
        let pb = if b.kind == "friend_req" {
            0
        } else if b.missed {
            1
        } else {
            2
        };
        pa.cmp(&pb).then_with(|| b.ts.cmp(&a.ts))
    });
    out.truncate(80);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn load_notifications_localizes_titles_and_bodies_for_en_and_vi() {
        let dir = std::env::temp_dir().join(format!(
            "zalo-engine-notif-lang-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let ctx = EngineContext::new_headless(dir.clone()).expect("ctx");
        let threads = vec![Thread {
            id: "u_unread".into(),
            name: "Alice".into(),
            unread: 3,
            last: String::new(),
            last_ts: 2_000,
            oa: true,
            ..Default::default()
        }];
        let reqs = vec![FriendRequest {
            uid: "u_req".into(),
            name: "Bob".into(),
            msg: String::new(),
            ts: 3_000,
            incoming: true,
            ..Default::default()
        }];

        ctx.set_lang(Lang::En);
        let en_items = load_notifications(&ctx, "Me", &threads, &reqs).await;
        let en_req = en_items.iter().find(|n| n.kind == "friend_req").unwrap();
        assert_eq!(en_req.title, "Bob wants to connect");
        assert_eq!(en_req.body, "Sent you a friend request");
        let en_unread = en_items.iter().find(|n| n.kind == "unread").unwrap();
        assert_eq!(en_unread.title, "Alice (3 unread)");
        assert_eq!(en_unread.body, "New message");

        ctx.set_lang(Lang::Vi);
        let vi_items = load_notifications(&ctx, "Me", &threads, &reqs).await;
        let vi_req = vi_items.iter().find(|n| n.kind == "friend_req").unwrap();
        assert_eq!(vi_req.title, "Bob muốn kết bạn");
        assert_eq!(vi_req.body, "Gửi lời mời kết bạn đến bạn");
        let vi_unread = vi_items.iter().find(|n| n.kind == "unread").unwrap();
        assert_eq!(vi_unread.title, "Alice (3 tin chưa đọc)");
        assert_eq!(vi_unread.body, "Tin nhắn mới");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
