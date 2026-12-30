//! User display name cache (`user_names` table) and sender UID/name resolution.

use std::collections::HashMap;

use super::looks_like_global_id;
use crate::sqlite::Db;

fn is_unresolved_uid_placeholder(uid: &str, name: &str) -> bool {
    let t = name.trim();
    if t.is_empty() || t == "?" || t == uid.trim() {
        return true;
    }
    if t.len() >= 6 && t.bytes().all(|b| b.is_ascii_digit()) {
        return true;
    }
    if let Some(prefix) = t.strip_suffix('…').or_else(|| t.strip_suffix("..."))
        && prefix.len() >= 4
        && prefix.bytes().all(|b| b.is_ascii_digit())
    {
        return true;
    }
    t.starts_with("UID ")
        && !t[4..].trim().is_empty()
        && t[4..].trim().bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn user_names_from_conn(conn: &rusqlite::Connection) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let Ok(mut stmt) = conn.prepare("SELECT uid, name FROM user_names") else {
        return out;
    };
    let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
    else {
        return out;
    };
    for (uid, name) in rows.flatten() {
        if !is_unresolved_uid_placeholder(&uid, &name) {
            out.insert(uid, name);
        }
    }
    out
}

impl Db {
    /// Cache a uid's display name (skipping empty or raw numeric UID placeholders). Overwrites older names.
    pub fn remember_user(&self, uid: &str, name: &str) {
        let uid = uid.trim();
        let name = name.trim();
        if uid.is_empty() || is_unresolved_uid_placeholder(uid, name) {
            return;
        }
        if let Ok(conn) = self.lock() {
            let _ = conn.execute(
                "INSERT INTO user_names (uid, name) VALUES (?1, ?2)
                 ON CONFLICT(uid) DO UPDATE SET name = excluded.name",
                rusqlite::params![uid, name],
            );
        }
    }

    /// All known `uid -> name` mappings.
    pub fn user_names(&self) -> HashMap<String, String> {
        self.with_read(user_names_from_conn).unwrap_or_default()
    }

    /// Reverse-lookup numeric `uid` from display name in `user_names`.
    pub fn find_uid_by_name(&self, display_name: &str) -> Option<String> {
        let trimmed = display_name.trim();
        if trimmed.is_empty() {
            return None;
        }
        self.with_read(|conn| {
            conn.prepare_cached(
                "SELECT uid FROM user_names
                 WHERE name = ?1 AND length(uid) >= 5 AND uid NOT GLOB '*[^0-9]*'
                 LIMIT 1",
            )
            .and_then(|mut st| st.query_row(rusqlite::params![trimmed], |r| r.get::<_, String>(0)))
            .ok()
        })
        .ok()
        .flatten()
    }

    /// Look up locally cached `(name, avatar)` for a UID from `conversations` + `user_names`.
    pub fn lookup_user_meta(&self, uid: &str) -> (String, String) {
        self.with_read(|conn| {
            let (mut name, avatar): (String, String) = conn
                .prepare_cached(
                    "SELECT COALESCE(name,''), COALESCE(avatar,'') FROM conversations WHERE id = ?1",
                )
                .and_then(|mut st| st.query_row(rusqlite::params![uid], |r| Ok((r.get(0)?, r.get(1)?))))
                .unwrap_or_default();
            if is_unresolved_uid_placeholder(uid, &name) {
                name.clear();
            }
            if name.is_empty()
                && let Ok(n) = conn
                    .prepare_cached("SELECT name FROM user_names WHERE uid = ?1")
                    .and_then(|mut st| st.query_row(rusqlite::params![uid], |r| r.get::<_, String>(0)))
                && !is_unresolved_uid_placeholder(uid, &n)
            {
                name = n;
            }
            (name, avatar)
        })
        .unwrap_or_default()
    }

    /// Find `messages.sender` / `messages.sender_uid` entries lacking a real name
    /// (32-char `globalId` or pure numeric `uid`) to resolve non-contact group member names.
    pub fn unresolved_sender_ids(&self, thread_id: Option<&str>, limit: usize) -> Vec<String> {
        self.with_read(|conn| {
            let names = user_names_from_conn(conn);
            let mut out = Vec::new();
            let mut push_if_unresolved = |s: String| -> bool {
                let t = s.trim();
                if t.is_empty() || t == "0" || names.contains_key(t) {
                    return false;
                }
                let is_gid = looks_like_global_id(t);
                let is_uid = t.len() >= 6 && t.bytes().all(|b| b.is_ascii_digit());
                if (is_gid || is_uid) && !out.iter().any(|x| x == t) {
                    out.push(t.to_string());
                }
                out.len() >= limit
            };
            if let Some(tid) = thread_id.filter(|s| !s.trim().is_empty()) {
                if let Ok(mut st) = conn.prepare_cached(
                    "SELECT DISTINCT cand FROM (
                         SELECT CASE WHEN sender_uid != '' THEN sender_uid ELSE COALESCE(sender, '') END AS cand
                         FROM messages
                         WHERE thread_id = ?1 AND direction = 'them'
                           AND ((sender IS NOT NULL AND sender != '') OR sender_uid != '')
                         ORDER BY ts DESC, id DESC LIMIT 300
                     )",
                ) && let Ok(iter) =
                    st.query_map(rusqlite::params![tid.trim()], |r| r.get::<_, String>(0))
                {
                    for s in iter.flatten() {
                        if push_if_unresolved(s) {
                            break;
                        }
                    }
                }
            } else if let Ok(mut st) = conn.prepare_cached(
                "SELECT DISTINCT CASE WHEN sender_uid != '' THEN sender_uid ELSE COALESCE(sender, '') END
                 FROM messages
                 WHERE direction = 'them'
                   AND ((sender IS NOT NULL AND sender != '') OR sender_uid != '')
                 ORDER BY ts DESC LIMIT 800",
            ) && let Ok(iter) = st.query_map([], |r| r.get::<_, String>(0))
            {
                for s in iter.flatten() {
                    if push_if_unresolved(s) {
                        break;
                    }
                }
            }
            out
        })
        .unwrap_or_default()
    }

    /// Update real names for sender `globalId` / `uid` values in both `user_names` and `messages.sender`
    /// within a single transaction, while preserving `messages.sender_uid` intact.
    pub fn resolve_sender_names(&self, mapping: &[(String, String)]) -> usize {
        if mapping.is_empty() {
            return 0;
        }
        let Ok(mut conn) = self.lock() else {
            return 0;
        };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return 0;
        };
        let mut updated = 0usize;
        {
            let Ok(mut ins_u) = tx.prepare_cached(
                "INSERT INTO user_names (uid, name) VALUES (?1, ?2)
                 ON CONFLICT(uid) DO UPDATE SET name = excluded.name",
            ) else {
                return 0;
            };
            let Ok(mut upd_by_sender) = tx.prepare_cached(
                "UPDATE messages
                 SET sender_uid = CASE WHEN sender_uid = '' THEN ?1 ELSE sender_uid END,
                     sender = ?2
                 WHERE sender = ?1 AND direction = 'them' AND (sender_uid = '' OR sender_uid = ?1)",
            ) else {
                return 0;
            };
            let Ok(mut upd_by_uid) = tx.prepare_cached(
                "UPDATE messages
                 SET sender = ?2
                 WHERE sender_uid = ?1 AND (sender IS NULL OR sender = '' OR sender = ?1)",
            ) else {
                return 0;
            };
            for (raw_id, real_name) in mapping {
                let k = raw_id.trim();
                let n = real_name.trim();
                if k.is_empty() || n.is_empty() || k == n {
                    continue;
                }
                let _ = ins_u.execute(rusqlite::params![k, n]);
                let mut touched_this_key = false;
                if let Ok(cnt) = upd_by_sender.execute(rusqlite::params![k, n])
                    && cnt > 0
                {
                    touched_this_key = true;
                }
                if let Ok(cnt2) = upd_by_uid.execute(rusqlite::params![k, n])
                    && cnt2 > 0
                {
                    touched_this_key = true;
                }
                if touched_this_key {
                    updated += 1;
                }
            }
        }
        let _ = tx.commit();
        updated
    }

    /// Backfill real names for any `messages.sender` currently holding a 32-char `globalId` or numeric `uid`
    /// if `user_names` already has a mapping.
    pub fn backfill_cached_sender_names(&self) -> usize {
        let start_gen = self.current_db_gen();
        let pending: Vec<(String, String)> = self
            .with_read(|conn| {
                let Ok(mut st) = conn.prepare_cached(
                    "SELECT u.uid, u.name
                     FROM user_names u
                     WHERE trim(u.name) != '' AND u.name != u.uid
                       AND (length(u.uid) = 32 OR (length(u.uid) >= 6 AND u.uid NOT GLOB '*[^0-9]*'))
                       AND (
                           EXISTS (
                               SELECT 1 FROM messages m
                               WHERE m.sender = u.uid AND m.direction = 'them'
                                 AND (m.sender_uid = '' OR m.sender_uid = u.uid)
                               LIMIT 1
                           )
                           OR EXISTS (
                               SELECT 1 FROM messages m
                               WHERE m.sender_uid = u.uid
                                 AND (m.sender IS NULL OR m.sender = '' OR m.sender = u.uid)
                                 AND m.direction = 'them'
                               LIMIT 1
                           )
                       )",
                ) else {
                    return Vec::new();
                };
                st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                    .ok()
                    .map(|rows| rows.flatten().collect())
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        if pending.is_empty() || self.current_db_gen() != start_gen {
            return 0;
        }
        let Ok(mut conn) = self.lock() else {
            return 0;
        };
        if self.current_db_gen() != start_gen {
            return 0;
        }
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return 0;
        };
        let mut total_rows = 0usize;
        {
            if let Ok(mut st_s) = tx.prepare_cached(
                "UPDATE messages
                 SET sender_uid = CASE WHEN sender_uid = '' THEN ?1 ELSE sender_uid END,
                     sender = ?2
                 WHERE sender = ?1 AND direction = 'them' AND (sender_uid = '' OR sender_uid = ?1)",
            ) {
                for (uid, name) in &pending {
                    total_rows += st_s.execute(rusqlite::params![uid, name]).unwrap_or(0);
                }
            }
            if let Ok(mut st_u) = tx.prepare_cached(
                "UPDATE messages
                 SET sender = ?2
                 WHERE sender_uid = ?1 AND (sender IS NULL OR sender = '' OR sender = ?1) AND direction = 'them'",
            ) {
                for (uid, name) in &pending {
                    total_rows += st_u.execute(rusqlite::params![uid, name]).unwrap_or(0);
                }
            }
        }
        let _ = tx.commit();
        total_rows
    }

    /// Return locally persisted blocked user IDs (deduplicated) as a fallback when the
    /// remote blocked-contacts endpoint is unavailable.
    pub fn get_blocked_user_ids(&self) -> Vec<String> {
        let raw = self
            .setting("blocked_user_ids")
            .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
            .unwrap_or_default();
        let mut out = Vec::with_capacity(raw.len());
        for entry in raw {
            let clean = entry.trim();
            if !clean.is_empty() && clean != "0" && !out.iter().any(|x| x == clean) {
                out.push(clean.to_string());
            }
        }
        out
    }

    /// Record or remove a UID in the local blocked-user registry inside a writer transaction.
    pub fn set_blocked_user_flag(&self, uid: &str, blocked: bool) {
        let clean_uid = uid.trim();
        if clean_uid.is_empty() || clean_uid == "0" {
            return;
        }
        let Ok(mut conn) = self.lock() else {
            return;
        };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return;
        };
        let raw: Vec<String> = tx
            .query_row(
                "SELECT value FROM settings WHERE key = 'blocked_user_ids'",
                [],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
            .unwrap_or_default();
        let mut ids: Vec<String> = Vec::with_capacity(raw.len() + 1);
        for entry in raw {
            let t = entry.trim();
            if !t.is_empty() && t != "0" && t != clean_uid && !ids.iter().any(|x| x == t) {
                ids.push(t.to_string());
            }
        }
        if blocked {
            ids.push(clean_uid.to_string());
        }
        if let Ok(json) = serde_json::to_string(&ids) {
            let _ = tx.execute(
                "INSERT INTO settings (key, value) VALUES ('blocked_user_ids', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                rusqlite::params![json],
            );
        }
        let _ = tx.commit();
    }

    /// Replace the local blocked-user registry with a deduplicated list of UIDs.
    pub fn replace_blocked_user_ids(&self, uids: &[String]) {
        let mut deduped = Vec::with_capacity(uids.len());
        for raw in uids {
            let id = raw.trim();
            if !id.is_empty() && id != "0" && !deduped.iter().any(|x| x == id) {
                deduped.push(id.to_string());
            }
        }
        if let Ok(json) = serde_json::to_string(&deduped) {
            self.set_setting("blocked_user_ids", &json);
        }
    }
}
