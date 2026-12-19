//! Local tasks (`local_todos`), chat reminder extraction, and recent activity aggregation.

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use zalo_content::rich::text_looks_birthday;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::productivity::TodoItem;
use zalo_domain::model::social::NotificationItem;
use zalo_domain::ports::storage::StoredTodoRow;

use super::search::fold_vi_diacritics;
use super::{content_mentions_uid, deleted_msg_ids_from_conn, is_deleted_in_thread};
use crate::sqlite::Db;

impl Db {
    /// List locally persisted tasks as strongly-typed [`StoredTodoRow`] items,
    /// strictly excluding tasks belonging to hidden or PIN-protected conversations.
    pub fn list_local_todo_rows(&self) -> Vec<StoredTodoRow> {
        self.with_read(|conn| {
            let Ok(mut stmt) = conn.prepare_cached(
                "SELECT t.id, t.content, t.done, t.thread_id, t.due_ms, t.created_at
                 FROM local_todos t
                 LEFT JOIN conversations c ON c.id = t.thread_id
                 WHERE t.thread_id = ''
                    OR (COALESCE(c.hidden, 0) = 0 AND COALESCE(c.pin_hash, '') = '')
                 ORDER BY t.done ASC, t.created_at DESC LIMIT 100",
            ) else {
                return Vec::new();
            };
            let Ok(rows) = stmt.query_map([], |r| {
                Ok(StoredTodoRow {
                    id: r.get(0)?,
                    content: r.get(1)?,
                    done: r.get::<_, i64>(2)? != 0,
                    thread_id: r.get(3)?,
                    due_ms: r.get(4)?,
                    created_ms: r.get(5)?,
                    is_reminder: false,
                })
            }) else {
                return Vec::new();
            };
            rows.flatten().collect()
        })
        .unwrap_or_default()
    }

    /// List locally persisted tasks as domain [`TodoItem`] values.
    pub fn list_local_todos(&self) -> Vec<TodoItem> {
        self.list_local_todo_rows()
            .into_iter()
            .map(StoredTodoRow::into_todo_item)
            .collect()
    }

    /// Scan reminder cards in `messages` (`chat.ecard` / `webchat`) via `read_conn`
    /// and partial index `idx_messages_reminders_ts` (excluding PIN-hidden and deleted threads/messages).
    pub fn list_chat_reminder_todos(&self) -> Vec<StoredTodoRow> {
        let ram_deleted = self
            .deleted_ids
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        let raw_rows: Vec<(String, String, String, i64)> = self
            .with_read(|conn| {
                let Ok(mut stmt) = conn.prepare_cached(
                    "SELECT m.thread_id, m.text, m.content, m.ts,
                            COALESCE(m.msg_id, ''), COALESCE(m.cli_msg_id, '')
                     FROM messages m
                     LEFT JOIN conversations c ON c.id = m.thread_id
                     WHERE m.msg_type IN ('chat.ecard', 'webchat')
                       AND COALESCE(m.hidden, 0) = 0
                       AND COALESCE(m.trashed, 0) = 0
                       AND COALESCE(c.hidden, 0) = 0
                       AND COALESCE(c.pin_hash, '') = ''
                       AND ((m.msg_type = 'chat.ecard' AND m.content LIKE '%action.open.reminder%')
                         OR (m.msg_type = 'webchat' AND m.content LIKE '%create_reminder%'))
                     ORDER BY m.ts DESC
                     LIMIT 50",
                ) else {
                    return Vec::new();
                };
                let Ok(rows) = stmt.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, i64>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                }) else {
                    return Vec::new();
                };
                let mut del_cache: HashMap<String, HashSet<String>> = HashMap::new();
                rows.flatten()
                    .filter(|(tid, _, _, ts, mid, cid)| {
                        if is_deleted_in_thread(&ram_deleted, tid, mid, cid, *ts) {
                            return false;
                        }
                        let db_del = del_cache
                            .entry(tid.clone())
                            .or_insert_with(|| deleted_msg_ids_from_conn(conn, tid));
                        !is_deleted_in_thread(db_del, tid, mid, cid, *ts)
                    })
                    .map(|(tid, txt, cnt, ts, _, _)| (tid, txt, cnt, ts))
                    .collect()
            })
            .unwrap_or_default();
        let mut seen = HashSet::<String>::new();
        let mut out = Vec::new();
        for (tid, text, content, ts) in raw_rows {
            let root = serde_json::from_str::<Value>(&content).unwrap_or(Value::Null);
            let mut title = root
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let mut due_ms = 0i64;
            let mut rem_id = String::new();
            if let Some(params_raw) = root.get("params") {
                let p_val = match params_raw {
                    Value::String(s) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
                    other => other.clone(),
                };
                if let Some(acts) = p_val.get("actions").and_then(Value::as_array) {
                    for a in acts {
                        if let Some(d_str) = a.get("data").and_then(Value::as_str)
                            && let Ok(d_obj) = serde_json::from_str::<Value>(d_str)
                        {
                            let inner = match d_obj.get("data") {
                                Some(Value::String(s)) => {
                                    serde_json::from_str::<Value>(s).unwrap_or(Value::Null)
                                }
                                Some(v) => v.clone(),
                                None => d_obj,
                            };
                            if let Some(rid) = inner.get("reminderId").and_then(|x| {
                                x.as_str()
                                    .map(str::to_string)
                                    .or_else(|| x.as_i64().map(|n| n.to_string()))
                            }) && !rid.is_empty()
                            {
                                rem_id = rid;
                            }
                            if let Some(st) = inner.get("startTime").and_then(Value::as_i64) {
                                due_ms = st;
                            }
                            if title.is_empty()
                                && let Some(t) =
                                    inner.pointer("/params/title").and_then(Value::as_str)
                            {
                                title = t.trim().to_string();
                            }
                        }
                    }
                }
            }
            if title.is_empty() {
                title = text.trim().to_string();
            }
            if title.is_empty() {
                continue;
            }
            let id = if !rem_id.is_empty() {
                format!("rem-{rem_id}")
            } else {
                format!("rem-{ts}")
            };
            if !seen.insert(id.clone()) {
                continue;
            }
            out.push(StoredTodoRow {
                id,
                content: title,
                done: false,
                thread_id: tid,
                due_ms,
                created_ms: ts,
                is_reminder: true,
            });
        }
        out
    }

    /// Insert a local task and return the strongly-typed [`TodoItem`].
    pub fn insert_local_todo(
        &self,
        content: &str,
        due_ms: i64,
        thread_id: &str,
    ) -> Result<TodoItem, String> {
        let conn = self.lock()?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let id = format!("local-{now}");
        let trimmed = content.trim().to_string();
        conn.execute(
            "INSERT INTO local_todos (id, content, done, thread_id, due_ms, created_at)
             VALUES (?1, ?2, 0, ?3, ?4, ?5)",
            rusqlite::params![id, trimmed, thread_id, due_ms, now],
        )
        .map_err(|e| e.to_string())?;
        Ok(TodoItem {
            id,
            content: trimmed,
            done: false,
            due_ms,
            created_ms: now,
        })
    }

    pub fn todo_toggle_local(&self, id: &str, done: bool) -> Result<(), String> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE local_todos SET done = ?1 WHERE id = ?2",
            rusqlite::params![i64::from(done), id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn todo_delete_local(&self, id: &str) -> Result<(), String> {
        let conn = self.lock()?;
        conn.execute(
            "DELETE FROM local_todos WHERE id = ?1",
            rusqlite::params![id],
        )
        .map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Aggregate localized events from local message history for the Notifications view.
    pub fn recent_activity_events_with_lang(
        &self,
        my_name: &str,
        limit: usize,
        lang: Lang,
    ) -> Vec<NotificationItem> {
        let mut out: Vec<NotificationItem> = Vec::new();
        let mut seen = HashSet::<String>::new();
        let owner_uid_opt = self.current_owner_uid();
        let ram_deleted = self
            .deleted_ids
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        let hidden_tids: HashSet<String> = self
            .with_read(|conn| {
                conn.prepare_cached(
                    "SELECT id FROM conversations
                     WHERE COALESCE(hidden, 0) != 0 OR COALESCE(pin_hash, '') != ''",
                )
                .ok()
                .and_then(|mut st| {
                    st.query_map([], |r| r.get::<_, String>(0))
                        .ok()
                        .map(|rows| rows.flatten().collect())
                })
                .unwrap_or_default()
            })
            .unwrap_or_default();

        // 1) Local reminders & chat reminders (excluding PIN-locked conversations).
        for rem in self
            .list_local_todo_rows()
            .into_iter()
            .chain(self.list_chat_reminder_todos())
        {
            if !rem.thread_id.is_empty() && hidden_tids.contains(&rem.thread_id) {
                continue;
            }
            let title = rem.content.trim().to_string();
            if rem.id.is_empty() || title.is_empty() || !seen.insert(format!("rem:{}", rem.id)) {
                continue;
            }
            let ts = rem.created_ms.max(rem.due_ms);
            out.push(NotificationItem {
                id: rem.id,
                kind: "reminder".into(),
                thread_id: rem.thread_id,
                thread_name: String::new(),
                avatar: String::new(),
                title,
                body: if rem.due_ms > 0 {
                    t(lang, "Nhắc hẹn", "Reminder").into()
                } else {
                    t(lang, "Ghi chú nhắc việc", "Task note").into()
                },
                ts,
                due_ts: rem.due_ms,
                msg_id: String::new(),
                cli_id: String::new(),
                missed: false,
                done: rem.done,
                action_uid: String::new(),
            });
        }

        // 2) Fast scan on `read_conn` (filtering `COALESCE(c.hidden, 0) = 0 AND COALESCE(c.pin_hash, '') = ''` + deleted tombstones).
        let _ = self.with_read(|conn| {
            let mut del_cache: HashMap<String, HashSet<String>> = HashMap::new();
            let my_uid = owner_uid_opt.clone().unwrap_or_else(|| {
                conn.prepare_cached("SELECT value FROM settings WHERE key = 'account_uid'")
                    .and_then(|mut st| st.query_row([], |r| r.get::<_, String>(0)))
                    .unwrap_or_default()
            });
            let me_low = my_name.trim().to_lowercase();
            let me_folded = fold_vi_diacritics(&me_low);
            if let Ok(mut stmt) = conn.prepare_cached(
                "SELECT m.thread_id, COALESCE(m.msg_id, ''), COALESCE(m.cli_msg_id, ''),
                        COALESCE(m.sender, ''), COALESCE(m.text, ''), m.ts, m.direction,
                        COALESCE(m.content, '')
                 FROM messages m
                 LEFT JOIN conversations c ON c.id = m.thread_id
                 WHERE instr(m.text, '@') > 0
                   AND COALESCE(m.trashed, 0) = 0
                   AND COALESCE(m.hidden, 0) = 0
                   AND COALESCE(c.hidden, 0) = 0
                   AND COALESCE(c.pin_hash, '') = ''
                 ORDER BY m.ts DESC
                 LIMIT 300",
            ) && let Ok(rows) = stmt.query_map([], |r| {
                let dir: String = r.get::<_, String>(6).unwrap_or_default();
                let is_self = matches!(dir.as_str(), "me" | "out" | "self");
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, i64>(5)?,
                    is_self,
                    r.get::<_, String>(7)?,
                ))
            }) {
                for (tid, mid, cid, sender, text, ts, is_self, content) in rows.flatten() {
                    if is_self || is_deleted_in_thread(&ram_deleted, &tid, &mid, &cid, ts) {
                        continue;
                    }
                    let db_del = del_cache
                        .entry(tid.clone())
                        .or_insert_with(|| deleted_msg_ids_from_conn(conn, &tid));
                    if is_deleted_in_thread(db_del, &tid, &mid, &cid, ts) {
                        continue;
                    }
                    let low = text.to_lowercase();
                    let folded = fold_vi_diacritics(&low);
                    let mentioned = low.contains("@all")
                        || folded.contains("@tat ca")
                        || content_mentions_uid(&content, &my_uid)
                        || (!me_low.is_empty()
                            && (low.contains(&format!("@{me_low}"))
                                || folded.contains(&format!("@{me_folded}"))));
                    if mentioned {
                        let key = format!("mention:{tid}:{ts}");
                        if !seen.insert(key.clone()) {
                            continue;
                        }
                        out.push(NotificationItem {
                            id: key,
                            kind: "activity".into(),
                            thread_id: tid,
                            thread_name: sender.clone(),
                            avatar: String::new(),
                            title: t(lang, "Đã nhắc đến bạn", "Mentioned you").into(),
                            body: text.trim().chars().take(120).collect(),
                            ts,
                            due_ts: 0,
                            msg_id: mid,
                            cli_id: cid,
                            missed: false,
                            done: false,
                            action_uid: sender,
                        });
                    }
                }
            }

            if let Ok(mut stmt) = conn.prepare_cached(
                "SELECT m.thread_id, COALESCE(m.msg_id, ''), COALESCE(m.cli_msg_id, ''),
                        COALESCE(m.sender, ''), COALESCE(m.text, ''), COALESCE(m.msg_type, ''),
                        COALESCE(m.content, ''), m.ts, m.direction
                 FROM (
                     SELECT thread_id, msg_id, cli_msg_id, sender, text, msg_type, content, ts, direction, trashed, hidden
                     FROM messages
                     ORDER BY ts DESC
                     LIMIT 2500
                 ) m
                 LEFT JOIN conversations c ON c.id = m.thread_id
                 WHERE COALESCE(m.trashed, 0) = 0
                   AND COALESCE(m.hidden, 0) = 0
                   AND COALESCE(c.hidden, 0) = 0
                   AND COALESCE(c.pin_hash, '') = ''
                   AND m.msg_type IN ('chat.recommended', 'group.poll', 'chat.webcontent')",
            ) && let Ok(rows) = stmt.query_map([], |r| {
                let dir: String = r.get::<_, String>(8).unwrap_or_default();
                let is_self = matches!(dir.as_str(), "me" | "out" | "self");
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                    r.get::<_, i64>(7)?,
                    is_self,
                ))
            }) {
                for (tid, mid, cid, sender, text, mtype, content, ts, is_self) in rows.flatten() {
                    if is_deleted_in_thread(&ram_deleted, &tid, &mid, &cid, ts) {
                        continue;
                    }
                    let db_del = del_cache
                        .entry(tid.clone())
                        .or_insert_with(|| deleted_msg_ids_from_conn(conn, &tid));
                    if is_deleted_in_thread(db_del, &tid, &mid, &cid, ts) {
                        continue;
                    }
                    let low_c = content.to_ascii_lowercase();
                    let is_call_rec = mtype == "chat.recommended"
                        && (low_c.contains("recommened.calltime")
                            || low_c.contains("recommened.groupcall")
                            || low_c.contains("recommened.misscall")
                            || low_c.contains("recommened.calling")
                            || low_c.contains("recommened.receivecall"));
                    if is_call_rec {
                        let root = serde_json::from_str::<Value>(&content).unwrap_or(Value::Null);
                        let p = match root.get("params") {
                            Some(Value::String(s)) => serde_json::from_str::<Value>(s).unwrap_or(Value::Null),
                            Some(v) => v.clone(),
                            None => Value::Null,
                        };
                        let dur = p
                            .get("duration")
                            .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                            .unwrap_or(0);
                        let ctype = p
                            .get("callType")
                            .or_else(|| p.get("calltype"))
                            .or_else(|| p.get("type"))
                            .and_then(|v| v.as_i64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
                            .unwrap_or(0);
                        let is_group_call = low_c.contains("recommened.groupcall") || low_c.contains("group");
                        let is_video = matches!(ctype, 1 | 2 | 3 | 4 | 6) || low_c.contains("video");
                        let missed = low_c.contains("recommened.misscall")
                            || (dur <= 0 && !is_self && !is_group_call);
                        if !missed {
                            continue;
                        }
                        let key = format!("call:{tid}:{ts}");
                        if !seen.insert(key.clone()) {
                            continue;
                        }
                        let title = if is_video {
                            t(lang, "Cuộc gọi video nhỡ", "Missed video call")
                        } else {
                            t(lang, "Cuộc gọi thoại nhỡ", "Missed voice call")
                        };
                        let body = if dur > 0 {
                            let m = dur / 60;
                            let s = dur % 60;
                            match lang {
                                Lang::Vi if m > 0 => format!("Thời lượng {m}p {s:02}s"),
                                Lang::Vi => format!("Thời lượng {s}s"),
                                Lang::En if m > 0 => format!("Duration {m}m {s:02}s"),
                                Lang::En => format!("Duration {s}s"),
                            }
                        } else if is_self {
                            t(lang, "Đã huỷ / Không trả lời", "Cancelled / No answer").to_string()
                        } else {
                            t(lang, "Nhấn để mở hội thoại", "Tap to open chat").to_string()
                        };
                        out.push(NotificationItem {
                            id: key,
                            kind: "call".into(),
                            thread_id: tid,
                            thread_name: sender.clone(),
                            avatar: String::new(),
                            title: title.into(),
                            body,
                            ts,
                            due_ts: 0,
                            msg_id: mid,
                            cli_id: cid,
                            missed,
                            done: false,
                            action_uid: sender,
                        });
                    } else if mtype == "group.poll" {
                        let root = serde_json::from_str::<Value>(&content).unwrap_or(Value::Null);
                        let q = root
                            .get("question")
                            .or_else(|| root.pointer("/data/question"))
                            .and_then(Value::as_str)
                            .unwrap_or(text.trim())
                            .trim()
                            .to_string();
                        let pid = root
                            .get("poll_id")
                            .or_else(|| root.get("pollId"))
                            .and_then(|x| x.as_i64().map(|n| n.to_string()).or_else(|| x.as_str().map(str::to_string)))
                            .unwrap_or_else(|| ts.to_string());
                        let key = format!("poll:{tid}:{pid}");
                        if q.is_empty() || !seen.insert(key.clone()) {
                            continue;
                        }
                        out.push(NotificationItem {
                            id: key,
                            kind: "activity".into(),
                            thread_id: tid,
                            thread_name: sender.clone(),
                            avatar: String::new(),
                            title: t(lang, "Bình chọn nhóm", "Group poll").into(),
                            body: q,
                            ts,
                            due_ts: 0,
                            msg_id: mid,
                            cli_id: cid,
                            missed: false,
                            done: false,
                            action_uid: sender,
                        });
                    } else if mtype == "chat.webcontent"
                        && (content.contains("templateId=16321")
                            || (content.contains("friend_uid")
                                && !text_looks_birthday(&text)
                                && !text_looks_birthday(&content)))
                    {
                        let key = format!("nf:{tid}:{ts}");
                        if !seen.insert(key.clone()) {
                            continue;
                        }
                        let body = if text.trim().is_empty() {
                            t(lang, "Hai bạn đã trở thành bạn bè", "You are now friends").to_string()
                        } else {
                            text.trim().to_string()
                        };
                        out.push(NotificationItem {
                            id: key,
                            kind: "friend".into(),
                            thread_id: tid,
                            thread_name: sender.clone(),
                            avatar: String::new(),
                            title: t(lang, "Kết bạn mới", "New friend").into(),
                            body,
                            ts,
                            due_ts: 0,
                            msg_id: mid,
                            cli_id: cid,
                            missed: false,
                            done: false,
                            action_uid: sender,
                        });
                    }
                }
            }
        });

        out.sort_by_key(|a| std::cmp::Reverse(a.ts));
        out.truncate(limit);
        out
    }
}
