//! Conversation flags (pin/mute/hide), PIN protection, unread watermarks, previews, and stats.

use std::collections::{HashMap, HashSet};

use zalo_content::text::{decode_action_text, should_decode_text};
use zalo_domain::model::ThreadInteractionStat;

use crate::sqlite::Db;
use crate::sqlite::repos::users::user_names_from_conn;
use crate::sqlite::repos::{
    all_deleted_msg_ids_by_thread, content_mentions_uid, deleted_msg_ids_from_conn,
    is_deleted_in_thread, is_deletion_notice, looks_like_global_id, now_seconds,
};
use crate::vault;

fn latest_preview_from_conn_with_deleted(
    conn: &rusqlite::Connection,
    thread_id: &str,
    ram_deleted: &HashSet<String>,
    db_deleted: Option<&HashSet<String>>,
) -> Option<(String, String, i64, String, String)> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT msg_type, text, ts, content, msg_id, cli_msg_id, direction, sender FROM messages
             WHERE thread_id=?1 AND COALESCE(hidden,0)=0 AND COALESCE(trashed,0)=0
             ORDER BY ts DESC, id DESC LIMIT 25",
        )
        .ok()?;
    let rows = stmt
        .query_map(rusqlite::params![thread_id], |r| {
            Ok((
                r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                r.get::<_, Option<String>>(7)?.unwrap_or_default(),
            ))
        })
        .ok()?;
    for row in rows.flatten() {
        let (msg_type, mut text, ts, content, msg_id, cli_msg_id, direction, sender) = row;
        if msg_type == "chat.delete" {
            continue;
        }
        if is_deleted_in_thread(ram_deleted, thread_id, &msg_id, &cli_msg_id, ts)
            || db_deleted
                .is_some_and(|d| is_deleted_in_thread(d, thread_id, &msg_id, &cli_msg_id, ts))
        {
            continue;
        }
        if should_decode_text(&msg_type, &content, &text)
            && let Some(decoded) = decode_action_text(&msg_type, &content, &text)
            && !decoded.trim().is_empty()
        {
            text = decoded;
        }
        return Some((msg_type, text, ts, direction, sender));
    }
    None
}

fn latest_sender_meta_from_conn_with_deleted(
    conn: &rusqlite::Connection,
    thread_id: &str,
    names: &HashMap<String, String>,
    ram_deleted: &HashSet<String>,
    db_deleted: Option<&HashSet<String>>,
) -> Option<(bool, String)> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT direction, sender, COALESCE(sender_uid,''), msg_type, msg_id, cli_msg_id, COALESCE(ts,0)
             FROM messages
             WHERE thread_id=?1 AND COALESCE(hidden,0)=0 AND COALESCE(trashed,0)=0
             ORDER BY ts DESC, id DESC LIMIT 30",
        )
        .ok()?;
    let rows = stmt
        .query_map(rusqlite::params![thread_id], |r| {
            Ok((
                r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                r.get::<_, i64>(6)?,
            ))
        })
        .ok()?;
    for row in rows.flatten() {
        let (dir, sender, sender_uid, msg_type, msg_id, cli_msg_id, ts) = row;
        if msg_type == "chat.delete" {
            continue;
        }
        if is_deleted_in_thread(ram_deleted, thread_id, &msg_id, &cli_msg_id, ts)
            || db_deleted
                .is_some_and(|d| is_deleted_in_thread(d, thread_id, &msg_id, &cli_msg_id, ts))
        {
            continue;
        }
        let mine = dir == "me";
        let resolved = if mine {
            String::new()
        } else {
            let s = sender.trim();
            let suid = sender_uid.trim();
            let mapped = if !suid.is_empty() {
                names.get(suid).cloned().unwrap_or_else(|| s.to_string())
            } else {
                names.get(s).cloned().unwrap_or_else(|| s.to_string())
            };
            if looks_like_global_id(&mapped) {
                String::new()
            } else {
                mapped
            }
        };
        return Some((mine, resolved));
    }
    None
}

impl Db {
    /// Conversation state flags (hidden/muted/pinned/unread count). `None` preserves existing values.
    pub fn set_conversation_flags(
        &self,
        id: &str,
        hidden: Option<bool>,
        muted: Option<bool>,
        pinned: Option<bool>,
        unread: Option<i64>,
    ) {
        let id = id.trim();
        if id.is_empty() || id == "0" {
            return;
        }
        let Ok(mut conn) = self.lock() else { return };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return;
        };
        let now = now_seconds();
        let _ = tx.execute(
            "INSERT INTO conversations (id, updated_at) VALUES (?1, ?2)
             ON CONFLICT(id) DO NOTHING",
            rusqlite::params![id, now],
        );
        let _ = tx.execute(
            "UPDATE conversations SET
                hidden = COALESCE(?2, hidden),
                muted = COALESCE(?3, muted),
                pinned = COALESCE(?4, pinned),
                unread = COALESCE(?5, unread),
                updated_at = ?6
             WHERE id = ?1",
            rusqlite::params![
                id,
                hidden.map(i64::from),
                muted.map(i64::from),
                pinned.map(i64::from),
                unread,
                now
            ],
        );
        if let Some(m) = muted {
            let mut set: Vec<String> = tx
                .query_row(
                    "SELECT value FROM settings WHERE key = 'server_muted_ids'",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .ok()
                .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
                .unwrap_or_default();
            if m {
                if !set.iter().any(|x| x == id) {
                    set.push(id.to_string());
                }
            } else {
                set.retain(|x| x != id);
            }
            if let Ok(json_str) = serde_json::to_string(&set) {
                let _ = tx.execute(
                    "INSERT INTO settings (key, value) VALUES ('server_muted_ids', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    rusqlite::params![json_str],
                );
            }
        }
        let _ = tx.commit();
    }

    /// Sync the DB `pinned` flag with the official server pin list (`pinconvers/list`).
    pub fn sync_pinned_flags(&self, pinned_ids: &[String]) {
        let Ok(mut conn) = self.lock() else { return };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return;
        };
        let _ = tx.execute("UPDATE conversations SET pinned = 0 WHERE pinned != 0", []);
        if let Ok(mut stmt) =
            tx.prepare_cached("UPDATE conversations SET pinned = 1 WHERE id = ?1 OR id = ?2")
        {
            for raw in pinned_ids {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let stripped = trimmed
                    .strip_prefix('u')
                    .or_else(|| trimmed.strip_prefix('g'))
                    .filter(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
                    .unwrap_or(trimmed);
                let _ = stmt.execute(rusqlite::params![trimmed, stripped]);
            }
        }
        let _ = tx.commit();
    }

    /// Sync the DB `hidden` flag with the official server hidden list (`hiddenconvers/get-all`).
    pub fn sync_hidden_flags(&self, hidden_ids: &[String]) {
        let Ok(mut conn) = self.lock() else { return };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return;
        };
        let _ = tx.execute("UPDATE conversations SET hidden = 0 WHERE hidden != 0", []);
        if let Ok(mut stmt) =
            tx.prepare_cached("UPDATE conversations SET hidden = 1 WHERE id = ?1 OR id = ?2")
        {
            for raw in hidden_ids {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let stripped = trimmed
                    .strip_prefix('u')
                    .or_else(|| trimmed.strip_prefix('g'))
                    .filter(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
                    .unwrap_or(trimmed);
                let _ = stmt.execute(rusqlite::params![trimmed, stripped]);
            }
        }
        let _ = tx.commit();
    }

    /// Check whether a single conversation is marked muted via indexed primary-key lookup.
    pub fn is_conversation_muted(&self, id: &str) -> bool {
        let t = id.trim();
        if t.is_empty() {
            return false;
        }
        self.with_read(|conn| {
            conn.query_row(
                "SELECT muted FROM conversations WHERE id = ?1 LIMIT 1",
                rusqlite::params![t],
                |r| r.get::<_, i64>(0),
            )
            .map(|v| v != 0)
            .unwrap_or(false)
        })
        .unwrap_or(false)
    }

    /// Sync mute status from the Zalo server (`/api/social/profile/getmute`).
    pub fn sync_muted_flags(&self, muted_ids: &[String]) {
        let mut clean: Vec<String> = Vec::with_capacity(muted_ids.len());
        let mut seen = HashSet::new();
        for raw in muted_ids {
            let id = raw.trim();
            if !id.is_empty() && id != "0" && seen.insert(id.to_string()) {
                clean.push(id.to_string());
            }
        }
        let Ok(mut conn) = self.lock() else { return };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return;
        };
        let _ = tx.execute("UPDATE conversations SET muted = 0 WHERE muted != 0", []);
        if !clean.is_empty()
            && let Ok(mut stmt) = tx.prepare("UPDATE conversations SET muted = 1 WHERE id = ?1")
        {
            for id in &clean {
                let _ = stmt.execute(rusqlite::params![id]);
            }
        }
        if let Ok(json_str) = serde_json::to_string(&clean) {
            let _ = tx.execute(
                "INSERT INTO settings (key, value) VALUES ('server_muted_ids', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                rusqlite::params![json_str],
            );
        }
        let _ = tx.commit();
    }

    /// Set of thread IDs currently muted according to `settings["server_muted_ids"]`.
    pub fn server_muted_ids(&self) -> HashSet<String> {
        let Some(raw) = self.setting("server_muted_ids") else {
            return HashSet::new();
        };
        serde_json::from_str::<Vec<String>>(&raw)
            .unwrap_or_default()
            .into_iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty() && s != "0")
            .collect()
    }

    /// Set/clear hidden-conversation PIN (Argon2id + 16B CSPRNG salt), propagating lock, KDF, and SQLite errors.
    pub fn try_set_conversation_pin(&self, id: &str, pin: Option<&str>) -> Result<(), String> {
        let id = id.trim();
        if id.is_empty() || id == "0" {
            return Err("invalid conversation id".to_string());
        }
        let pin = pin.map(str::trim).filter(|p| !p.is_empty());
        let (salt, hash) = match pin {
            Some(p) => vault::hash_pin_argon2id(p)?,
            None => (String::new(), String::new()),
        };
        let mut conn = self.lock()?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let now = now_seconds();
        tx.execute(
            "INSERT INTO conversations (id, updated_at) VALUES (?1, ?2)
             ON CONFLICT(id) DO NOTHING",
            rusqlite::params![id, now],
        )
        .map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE conversations SET pin_salt = ?2, pin_hash = ?3, updated_at = ?4 WHERE id = ?1",
            rusqlite::params![id, salt, hash, now],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Set/clear hidden-conversation PIN (legacy non-Result wrapper for `ConversationRepository`).
    pub fn set_conversation_pin(&self, id: &str, pin: Option<&str>) {
        let _ = self.try_set_conversation_pin(id, pin);
    }

    /// `(salt, hash)` of the conversation PIN — `None` if unset.
    pub fn conversation_pin(&self, id: &str) -> Option<(String, String)> {
        self.verify_conversation_pin_status(id).ok().flatten()
    }

    /// Fail-closed lookup of a conversation's PIN state.
    pub fn verify_conversation_pin_status(
        &self,
        id: &str,
    ) -> Result<Option<(String, String)>, String> {
        let id = id.trim();
        if id.is_empty() {
            return Ok(None);
        }
        self.with_read(|conn| {
            let mut stmt = conn
                .prepare_cached(
                    "SELECT COALESCE(pin_salt, ''), COALESCE(pin_hash, '') FROM conversations WHERE id = ?1",
                )
                .map_err(|e| format!("prepare conversation_pin: {e}"))?;
            match stmt.query_row(rusqlite::params![id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            }) {
                Ok((salt, hash)) => {
                    if !salt.trim().is_empty() && !hash.trim().is_empty() {
                        Ok(Some((salt, hash)))
                    } else {
                        Ok(None)
                    }
                }
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                Err(e) => Err(format!("query conversation_pin: {e}")),
            }
        })?
    }

    /// Fail-closed check whether the conversation is hidden (`COALESCE(hidden, 0) != 0`).
    pub fn is_conversation_hidden(&self, id: &str) -> Result<bool, String> {
        let id = id.trim();
        if id.is_empty() {
            return Ok(false);
        }
        self.with_read(|conn| {
            let mut stmt = conn
                .prepare_cached("SELECT COALESCE(hidden, 0) != 0 FROM conversations WHERE id = ?1")
                .map_err(|e| format!("prepare is_conversation_hidden: {e}"))?;
            match stmt.query_row(rusqlite::params![id], |r| r.get::<_, bool>(0)) {
                Ok(hidden) => Ok(hidden),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(false),
                Err(e) => Err(format!("query is_conversation_hidden: {e}")),
            }
        })?
    }

    /// List of conversation IDs with a PIN set.
    pub fn conversation_pin_ids(&self) -> Vec<String> {
        self.with_read(|conn| {
            let Ok(mut stmt) =
                conn.prepare_cached("SELECT id FROM conversations WHERE pin_hash != ''")
            else {
                return Vec::new();
            };
            stmt.query_map([], |r| r.get::<_, String>(0))
                .map(|rows| rows.filter_map(Result::ok).collect())
                .unwrap_or_default()
        })
        .unwrap_or_default()
    }

    /// Mark thread read and advance `last_seen_ts`/`last_seen_msg_id`.
    pub fn mark_thread_read(&self, id: &str) {
        let id = id.trim();
        if id.is_empty() || id == "0" {
            return;
        }
        let Ok(conn) = self.lock() else { return };
        let now = now_seconds();
        let now_ms = now * 1000;
        let _ = conn.execute(
            "INSERT INTO conversations (id, updated_at) VALUES (?1, ?2)
             ON CONFLICT(id) DO NOTHING",
            rusqlite::params![id, now],
        );
        let _ = conn.execute(
            "UPDATE conversations SET
                unread = 0,
                last_seen_ts = MAX(COALESCE(last_seen_ts, 0), CASE WHEN last_ts > 0 THEN last_ts ELSE ?3 END),
                last_seen_msg_id = CASE WHEN trim(last_msg_id) != ''
                                        THEN last_msg_id ELSE last_seen_msg_id END,
                updated_at = ?2
             WHERE id = ?1",
            rusqlite::params![id, now, now_ms],
        );
    }

    /// Prefer newest `them` message with `msg_id`, falling back to any newest message,
    /// then `conversations.last_msg_id`.
    pub fn latest_seen_info(
        &self,
        thread_id: &str,
    ) -> Option<(String, String, String, String, i64)> {
        self.with_read(|conn| {
            let row = conn
                .prepare_cached(
                    "SELECT COALESCE(msg_id,''), COALESCE(cli_msg_id,''),
                            CASE WHEN COALESCE(sender_uid,'') != '' THEN sender_uid ELSE COALESCE(sender,'') END,
                            COALESCE(msg_type,'webchat'), ts
                     FROM messages
                     WHERE thread_id = ?1 AND direction = 'them' AND trim(COALESCE(msg_id,'')) != ''
                     ORDER BY ts DESC, id DESC LIMIT 1",
                )
                .and_then(|mut st| {
                    st.query_row(rusqlite::params![thread_id], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, i64>(4)?,
                        ))
                    })
                })
                .ok();
            if row.is_some() {
                return row;
            }
            let any_row = conn
                .prepare_cached(
                    "SELECT COALESCE(msg_id,''), COALESCE(cli_msg_id,''),
                            CASE WHEN COALESCE(sender_uid,'') != '' THEN sender_uid ELSE COALESCE(sender,'') END,
                            COALESCE(msg_type,'webchat'), ts
                     FROM messages
                     WHERE thread_id = ?1 AND trim(COALESCE(msg_id,'')) != ''
                     ORDER BY ts DESC, id DESC LIMIT 1",
                )
                .and_then(|mut st| {
                    st.query_row(rusqlite::params![thread_id], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, i64>(4)?,
                        ))
                    })
                })
                .ok();
            if any_row.is_some() {
                return any_row;
            }
            conn.prepare_cached(
                "SELECT COALESCE(last_msg_id,''), COALESCE(last_cli_msg_id,''), '', COALESCE(last_msg_type,'webchat'), last_ts
                 FROM conversations
                 WHERE id = ?1 AND trim(COALESCE(last_msg_id,'')) != ''",
            )
            .and_then(|mut st| {
                st.query_row(rusqlite::params![thread_id], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                    ))
                })
            })
            .ok()
        })
        .ok()
        .flatten()
    }

    /// Increment local unread count when `ts > last_seen_ts`, or when `ts == last_seen_ts`
    /// with a strictly newer numeric `msg_id`.
    pub fn bump_unread(&self, id: &str, ts: i64) -> bool {
        self.bump_unread_with_msg_id(id, ts, None)
    }

    /// Increment local unread count with an optional `msg_id` tie-breaker for identical-ms messages.
    pub fn bump_unread_with_msg_id(&self, id: &str, ts: i64, msg_id: Option<&str>) -> bool {
        let id = id.trim();
        if id.is_empty() || id == "0" || ts <= 0 {
            return false;
        }
        let incoming_mid_num: i64 = msg_id
            .map(str::trim)
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        let Ok(conn) = self.lock() else { return false };
        let now = now_seconds();
        let _ = conn.execute(
            "INSERT INTO conversations (id, updated_at) VALUES (?1, ?2)
             ON CONFLICT(id) DO NOTHING",
            rusqlite::params![id, now],
        );
        let (last_seen_ts, last_seen_mid): (i64, String) = conn
            .query_row(
                "SELECT COALESCE(last_seen_ts, 0), COALESCE(last_seen_msg_id, '')
                 FROM conversations WHERE id = ?1",
                rusqlite::params![id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap_or((0, String::new()));
        let seen_mid_num = last_seen_mid.trim().parse::<i64>().unwrap_or(0);
        let is_newer = ts > last_seen_ts
            || (ts == last_seen_ts && incoming_mid_num > 0 && incoming_mid_num > seen_mid_num);
        if !is_newer {
            return false;
        }
        conn.execute(
            "UPDATE conversations SET unread = unread + 1, updated_at = ?2 WHERE id = ?1",
            rusqlite::params![id, now],
        )
        .map(|n| n > 0)
        .unwrap_or(false)
    }

    /// Timestamp of a message by `msg_id` in a thread.
    pub fn msg_ts_by_id(&self, thread_id: &str, msg_id: &str) -> Option<i64> {
        if thread_id.is_empty() || msg_id.is_empty() {
            return None;
        }
        self.with_read(|conn| {
            conn.prepare_cached("SELECT ts FROM messages WHERE msg_id=?1 AND thread_id=?2 LIMIT 1")
                .and_then(|mut st| {
                    st.query_row(rusqlite::params![msg_id, thread_id], |r| r.get::<_, i64>(0))
                })
                .ok()
        })
        .ok()
        .flatten()
    }

    /// Thread unread count from local cache (`them` messages with `ts > since_ts`, capped at 500).
    pub fn count_unread_after(&self, thread_id: &str, since_ts: i64) -> i64 {
        self.count_unread_after_with_watermark(thread_id, since_ts, None)
    }

    /// Thread unread count from local cache, including same-millisecond messages whose numeric
    /// `msg_id` exceeds `seen_msg_id` (capped at 500).
    pub fn count_unread_after_with_watermark(
        &self,
        thread_id: &str,
        since_ts: i64,
        seen_msg_id: Option<&str>,
    ) -> i64 {
        if thread_id.is_empty() {
            return 0;
        }
        let seen_mid_num = seen_msg_id
            .map(str::trim)
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        let ram_deleted = self
            .deleted_ids
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        self.with_read(|conn| {
            let mut deleted = deleted_msg_ids_from_conn(conn, thread_id);
            for k in ram_deleted {
                deleted.insert(k);
            }
            let Ok(mut stmt) = conn.prepare_cached(
                "SELECT msg_type, msg_id, cli_msg_id, ts FROM messages
                 WHERE thread_id=?1 AND direction='them' AND ts >= ?2
                 ORDER BY ts DESC LIMIT 500",
            ) else {
                return 0;
            };
            let Ok(rows) = stmt.query_map(rusqlite::params![thread_id, since_ts], |r| {
                Ok((
                    r.get::<_, Option<String>>(0)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    r.get::<_, i64>(3)?,
                ))
            }) else {
                return 0;
            };
            rows.flatten()
                .filter(|(mt, mid, cid, ts)| {
                    let after_watermark = if *ts > since_ts {
                        true
                    } else if *ts == since_ts && seen_mid_num > 0 {
                        mid.trim().parse::<i64>().unwrap_or(0) > seen_mid_num
                    } else {
                        false
                    };
                    after_watermark
                        && !is_deletion_notice(mt)
                        && !is_deleted_in_thread(&deleted, thread_id, mid, cid, *ts)
                })
                .count() as i64
        })
        .unwrap_or(0)
    }

    pub fn latest_preview(&self, thread_id: &str) -> Option<(String, String, i64)> {
        self.latest_preview_with_who(thread_id)
            .map(|(mt, text, ts, _, _)| (mt, text, ts))
    }

    pub fn latest_preview_with_who(
        &self,
        thread_id: &str,
    ) -> Option<(String, String, i64, String, String)> {
        let ram_deleted = self
            .deleted_ids
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        self.with_read(|conn| {
            let db_del = deleted_msg_ids_from_conn(conn, thread_id);
            latest_preview_from_conn_with_deleted(conn, thread_id, &ram_deleted, Some(&db_del))
        })
        .ok()
        .flatten()
    }

    pub fn latest_previews_batch(
        &self,
        thread_ids: &[String],
    ) -> HashMap<String, (String, String, i64, String, String)> {
        if thread_ids.is_empty() {
            return HashMap::new();
        }
        let ram_deleted = self
            .deleted_ids
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        self.with_read(|conn| {
            let db_deleted_by_tid = all_deleted_msg_ids_by_thread(conn);
            let mut out = HashMap::with_capacity(thread_ids.len());
            for tid in thread_ids {
                if let Some(p) = latest_preview_from_conn_with_deleted(
                    conn,
                    tid,
                    &ram_deleted,
                    db_deleted_by_tid.get(tid),
                ) {
                    out.insert(tid.clone(), p);
                }
            }
            out
        })
        .unwrap_or_default()
    }

    pub fn latest_sender_meta(&self, thread_id: &str) -> Option<(bool, String)> {
        let ram_deleted = self
            .deleted_ids
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        self.with_read(|conn| {
            let names = user_names_from_conn(conn);
            let db_del = deleted_msg_ids_from_conn(conn, thread_id);
            latest_sender_meta_from_conn_with_deleted(
                conn,
                thread_id,
                &names,
                &ram_deleted,
                Some(&db_del),
            )
        })
        .ok()
        .flatten()
    }

    pub fn latest_sender_meta_batch(
        &self,
        thread_ids: &[String],
        names: &HashMap<String, String>,
    ) -> HashMap<String, (bool, String)> {
        if thread_ids.is_empty() {
            return HashMap::new();
        }
        let ram_deleted = self
            .deleted_ids
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        self.with_read(|conn| {
            let db_deleted_by_tid = all_deleted_msg_ids_by_thread(conn);
            let mut out = HashMap::with_capacity(thread_ids.len());
            for tid in thread_ids {
                if let Some(meta) = latest_sender_meta_from_conn_with_deleted(
                    conn,
                    tid,
                    names,
                    &ram_deleted,
                    db_deleted_by_tid.get(tid),
                ) {
                    out.insert(tid.clone(), meta);
                }
            }
            out
        })
        .unwrap_or_default()
    }

    /// Per-conversation interaction history stats (runs on `read_conn`),
    /// strictly excluding hidden/PIN-protected conversations and hidden/trashed messages.
    pub fn thread_interaction_stats(&self) -> Vec<ThreadInteractionStat> {
        self.with_read(|conn| {
            let Ok(mut stmt) = conn.prepare_cached(
                "SELECT m.thread_id,
                        COUNT(*) AS total_msgs,
                        SUM(CASE WHEN m.direction = 'me' THEN 1 ELSE 0 END) AS my_msgs,
                        MAX(m.ts) AS last_ts,
                        MIN(m.ts) AS first_ts,
                        COALESCE(MAX(CASE WHEN m.direction = 'me' THEN m.ts END), 0) AS last_my_ts
                 FROM messages m
                 LEFT JOIN conversations c ON c.id = m.thread_id
                 WHERE COALESCE(m.trashed, 0) = 0
                   AND COALESCE(m.hidden, 0) = 0
                   AND COALESCE(c.hidden, 0) = 0
                   AND COALESCE(c.pin_hash, '') = ''
                 GROUP BY m.thread_id",
            ) else {
                return Vec::new();
            };
            let Ok(rows) = stmt.query_map([], |r| {
                let total: i64 = r.get(1)?;
                let my: i64 = r.get(2)?;
                Ok(ThreadInteractionStat {
                    thread_id: r.get(0)?,
                    total_msgs: total,
                    my_msgs: my,
                    other_msgs: (total - my).max(0),
                    last_ts: r.get(3)?,
                    first_ts: r.get(4)?,
                    last_my_ts: r.get(5)?,
                })
            }) else {
                return Vec::new();
            };
            rows.flatten().collect()
        })
        .unwrap_or_default()
    }

    /// Identify unread conversations containing an incoming `@me` or `@All` mention
    /// strictly newer than `conversations.last_seen_ts`.
    pub fn unread_mention_thread_ids(
        &self,
        me_uid: &str,
        unread_ids: &[String],
    ) -> HashSet<String> {
        let uid = me_uid.trim();
        let target_set: HashSet<&str> = unread_ids
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty() && *s != "0")
            .collect();
        if target_set.is_empty() {
            return HashSet::new();
        }
        self.with_read(|conn| {
            let mut out = HashSet::new();
            let Ok(mut stmt) = conn.prepare_cached(
                "SELECT m.text, COALESCE(m.content, ''), COALESCE(m.msg_id, ''),
                        COALESCE(m.cli_msg_id, ''), COALESCE(m.ts, 0),
                        COALESCE((SELECT last_seen_ts FROM conversations c WHERE c.id = m.thread_id), 0)
                 FROM messages m
                 WHERE m.thread_id = ?1
                   AND m.direction = 'them'
                   AND COALESCE(m.hidden, 0) = 0
                   AND COALESCE(m.trashed, 0) = 0
                   AND COALESCE(m.msg_type, '') NOT IN ('chat.delete', 'chat.undo', 'recall')
                   AND (instr(COALESCE(m.content, ''), 'mentions') > 0 OR instr(COALESCE(m.text, ''), '@') > 0)
                 ORDER BY m.ts DESC, m.id DESC
                 LIMIT 25",
            ) else {
                return out;
            };
            let ram_deleted = self
                .deleted_ids
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default();
            for tid in target_set {
                let Ok(rows) = stmt.query_map(rusqlite::params![tid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                }) else {
                    continue;
                };
                for (text, content, mid, cid, ts, last_seen_ts) in rows.flatten() {
                    if last_seen_ts > 0 && ts <= last_seen_ts {
                        break;
                    }
                    if is_deleted_in_thread(&ram_deleted, tid, &mid, &cid, ts) {
                        continue;
                    }
                    let has_at_all = text.to_ascii_lowercase().contains("@all");
                    if has_at_all || content_mentions_uid(&content, uid) {
                        out.insert(tid.to_string());
                        break;
                    }
                }
            }
            out
        })
        .unwrap_or_default()
    }
}
