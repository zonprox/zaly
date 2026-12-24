//! Conversation registry CRUD, OA/group/user promotion, and preview updates.

use std::collections::HashSet;

use zalo_domain::error::{DomainError, DomainResult};
use zalo_domain::model::ConversationRow;

use super::ConversationLastUpdate;
use crate::sqlite::Db;
use crate::sqlite::migrations::prune_empty_synced_conversations_in_conn;
use crate::sqlite::repos::{looks_like_global_id, now_seconds, refresh_conversation_last_in_conn};

impl Db {
    /// Find the most recent sender name (`sender` not a raw uid/globalId) in a thread's message history.
    pub fn latest_sender_name(&self, thread_id: &str) -> Option<String> {
        self.with_read(|conn| {
            let mut stmt = conn
                .prepare_cached(
                    "SELECT sender FROM messages
                     WHERE thread_id = ?1 AND direction = 'them'
                       AND length(trim(COALESCE(sender, ''))) > 0
                     ORDER BY ts DESC LIMIT 20",
                )
                .ok()?;
            let rows = stmt
                .query_map(rusqlite::params![thread_id], |r| r.get::<_, String>(0))
                .ok()?;
            for s in rows.flatten() {
                let t = s.trim();
                if t.is_empty() || t == thread_id || t.chars().all(|c| c.is_ascii_digit()) {
                    continue;
                }
                if t.len() == 32
                    && t.chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                {
                    continue;
                }
                return Some(t.to_string());
            }
            None
        })
        .ok()
        .flatten()
    }

    /// Upsert conversation identity (id/name/avatar/type).
    pub fn remember_conversation(&self, id: &str, name: &str, avatar: &str, conv_type: &str) {
        let id = id.trim();
        if id.is_empty() || id == "0" {
            return;
        }
        let conv_type = conv_type.trim();
        let conv_type = if conv_type.is_empty() {
            "unknown"
        } else {
            conv_type
        };
        let avatar_clean = {
            let a = avatar.trim();
            if a.ends_with("/default") { "" } else { a }
        };
        let Ok(conn) = self.lock() else { return };
        let now = now_seconds();
        let _ = conn.execute(
            "INSERT INTO conversations (id, name, avatar, conv_type, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
                name = CASE WHEN trim(excluded.name) = '' THEN conversations.name ELSE excluded.name END,
                avatar = CASE WHEN trim(excluded.avatar) = '' THEN conversations.avatar ELSE excluded.avatar END,
                conv_type = CASE
                    WHEN excluded.conv_type = 'unknown' THEN conversations.conv_type
                    WHEN excluded.conv_type = 'cloud' AND conversations.conv_type IN ('unknown', 'user', 'stranger') THEN 'cloud'
                    WHEN excluded.conv_type = 'oa' AND conversations.conv_type IN ('unknown', 'user', 'stranger') THEN 'oa'
                    WHEN excluded.conv_type = 'group' AND conversations.conv_type IN ('unknown', 'user', 'stranger') THEN 'group'
                    WHEN conversations.conv_type IN ('unknown', 'stranger') OR excluded.conv_type = conversations.conv_type THEN excluded.conv_type
                    ELSE conversations.conv_type END,
                updated_at = excluded.updated_at",
            rusqlite::params![id, name.trim(), avatar_clean, conv_type, now],
        );
    }

    /// Only update name/avatar/type `'user'` if the conversation ALREADY exists in `conversations`.
    pub fn update_existing_user_conversation(&self, id: &str, name: &str, avatar: &str) {
        let id = id.trim();
        if id.is_empty() || id == "0" {
            return;
        }
        let avatar_clean = {
            let a = avatar.trim();
            if a.ends_with("/default") { "" } else { a }
        };
        let Ok(conn) = self.lock() else { return };
        let now = now_seconds();
        let _ = conn.execute(
            "UPDATE conversations SET
                name = CASE WHEN trim(?2) = '' THEN name ELSE ?2 END,
                avatar = CASE WHEN trim(?3) = '' THEN avatar ELSE ?3 END,
                conv_type = CASE WHEN conv_type IN ('unknown', 'oa', 'stranger') THEN 'user' ELSE conv_type END,
                updated_at = ?4
             WHERE id = ?1 AND conv_type NOT IN ('group', 'cloud')",
            rusqlite::params![id, name.trim(), avatar_clean, now],
        );
    }

    /// Confirm genuine personal conversations from `/api/social/friend/getfriends` (`type == 0`, non-OA).
    pub fn confirm_user_conversation(&self, id: &str, name: &str, avatar: &str) {
        let id = id.trim();
        if id.is_empty() || id == "0" {
            return;
        }
        let avatar_clean = {
            let a = avatar.trim();
            if a.ends_with("/default") { "" } else { a }
        };
        let Ok(conn) = self.lock() else { return };
        let now = now_seconds();
        let _ = conn.execute(
            "INSERT INTO conversations (id, name, avatar, conv_type, updated_at)
             VALUES (?1, ?2, ?3, 'user', ?4)
             ON CONFLICT(id) DO UPDATE SET
                name = CASE WHEN conversations.conv_type IN ('group', 'cloud') OR trim(excluded.name) = '' THEN conversations.name ELSE excluded.name END,
                avatar = CASE WHEN conversations.conv_type IN ('group', 'cloud') OR trim(excluded.avatar) = '' THEN conversations.avatar ELSE excluded.avatar END,
                conv_type = CASE
                    WHEN conversations.conv_type IN ('unknown', 'oa', 'stranger') THEN 'user'
                    ELSE conversations.conv_type END,
                updated_at = excluded.updated_at",
            rusqlite::params![id, name.trim(), avatar_clean, now],
        );
    }

    /// Only promote to `'oa'` when the conversation is `unknown`.
    pub fn hint_oa_if_unknown(&self, id: &str) {
        let id = id.trim();
        if id.is_empty() || id == "0" {
            return;
        }
        let Ok(conn) = self.lock() else { return };
        let now = now_seconds();
        let _ = conn.execute(
            "INSERT INTO conversations (id, name, avatar, conv_type, updated_at)
             VALUES (?1, '', '', 'oa', ?2)
             ON CONFLICT(id) DO UPDATE SET
                conv_type = CASE WHEN conversations.conv_type = 'unknown' THEN 'oa' ELSE conversations.conv_type END,
                updated_at = excluded.updated_at",
            rusqlite::params![id, now],
        );
    }

    /// Promote non-friend conversations with dedicated OA structured messages (`chat.list.action`)
    /// from `user`/`unknown` to `oa`, without matching untrusted free-text substrings in `messages.content`.
    pub fn upgrade_oa_conversations_from_messages(&self, friend_ids: &HashSet<String>) -> usize {
        let Ok(mut conn) = self.lock() else {
            return 0;
        };
        let mut candidates: Vec<String> = Vec::new();
        if let Ok(mut st) = conn.prepare(
            "SELECT c.id FROM conversations c
             WHERE c.conv_type IN ('unknown', 'user')
               AND (
                   c.last_msg_type = 'chat.list.action'
                   OR EXISTS (
                       SELECT 1 FROM messages m
                       WHERE m.thread_id = c.id
                         AND m.msg_type = 'chat.list.action'
                   )
               )",
        ) && let Ok(iter) = st.query_map([], |r| r.get::<_, String>(0))
        {
            for id in iter.flatten() {
                if !id.is_empty() && !friend_ids.contains(&id) {
                    candidates.push(id);
                }
            }
        }
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return 0;
        };
        let _ = tx.execute(
            "UPDATE conversations SET conv_type = 'user'
             WHERE conv_type = 'oa'
               AND last_msg_type != 'chat.list.action'
               AND EXISTS (
                   SELECT 1 FROM messages m
                   WHERE m.thread_id = conversations.id AND m.content LIKE '%zinstant.bankcard%'
               )
               AND NOT EXISTS (
                   SELECT 1 FROM messages m
                   WHERE m.thread_id = conversations.id
                     AND m.msg_type = 'chat.list.action'
               )",
            [],
        );
        let mut updated = 0usize;
        if !candidates.is_empty()
            && let Ok(mut st_upd) = tx.prepare_cached(
                "UPDATE conversations SET conv_type = 'oa' WHERE id = ?1 AND conv_type IN ('unknown', 'user')",
            )
        {
            for id in candidates {
                if let Ok(n) = st_upd.execute(rusqlite::params![id]) {
                    updated += n;
                }
            }
        }
        let _ = tx.commit();
        updated
    }

    /// Upsert GROUP identity and member count.
    pub fn remember_group(&self, id: &str, name: &str, avatar: &str, total: i64) {
        let id = id.trim();
        if id.is_empty() || id == "0" {
            return;
        }
        self.remember_conversation(id, name, avatar, "group");
        if total > 0
            && let Ok(conn) = self.lock()
        {
            let _ = conn.execute(
                "UPDATE conversations SET member_count = MAX(member_count, ?2) WHERE id = ?1",
                rusqlite::params![id, total],
            );
        }
    }

    /// Store up to 4 member avatar URLs (JSON array) for a group in `conversations.member_avatars`.
    pub fn set_group_avatars(&self, id: &str, avatars: &[String]) {
        let id = id.trim();
        if id.is_empty() || id == "0" {
            return;
        }
        let mut cleaned: Vec<String> = Vec::new();
        for raw in avatars {
            let u = raw.trim();
            if u.is_empty() || u.ends_with("/default") {
                continue;
            }
            if !cleaned.iter().any(|x| x == u) {
                cleaned.push(u.to_string());
                if cleaned.len() >= 4 {
                    break;
                }
            }
        }
        if cleaned.is_empty() {
            return;
        }
        let Ok(encoded) = serde_json::to_string(&cleaned) else {
            return;
        };
        if let Ok(conn) = self.lock() {
            let _ = conn.execute(
                "UPDATE conversations SET member_avatars = ?2 WHERE id = ?1",
                rusqlite::params![id, encoded],
            );
        }
    }

    /// Return `true` when `id` is known to be a group via `group_ids` or `conversations.conv_type = 'group'`.
    pub fn is_conversation_group(&self, id: &str) -> bool {
        let tid = id.trim();
        if tid.is_empty() || tid == "0" {
            return false;
        }
        if self.group_ids().contains(tid) {
            return true;
        }
        self.with_read(|conn| {
            conn.prepare_cached("SELECT conv_type FROM conversations WHERE id = ?1")
                .and_then(|mut st| st.query_row(rusqlite::params![tid], |r| r.get::<_, String>(0)))
                .ok()
        })
        .ok()
        .flatten()
        .is_some_and(|t| t == "group")
    }

    /// Prune empty `conversations` rows left over from legacy sync.
    pub fn prune_empty_synced_conversations(&self) -> usize {
        let Ok(conn) = self.lock() else {
            return 0;
        };
        prune_empty_synced_conversations_in_conn(&conn)
    }

    /// Update the latest message preview in the `conversations` registry (monotonic `ts >= last_ts`).
    pub fn update_conversation_last(&self, u: ConversationLastUpdate<'_>) {
        let id = u.id.trim();
        if id.is_empty() || id == "0" {
            return;
        }
        let ctype = {
            let t = u.conv_type.trim();
            if t.is_empty() { "unknown" } else { t }
        };
        let Ok(conn) = self.lock() else { return };
        let now = now_seconds();
        let _ = conn.execute(
            "INSERT INTO conversations (id, conv_type, last_text, last_msg_type, last_ts, last_msg_id, last_cli_msg_id, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
             ON CONFLICT(id) DO UPDATE SET
                last_text = CASE WHEN excluded.last_ts >= conversations.last_ts AND trim(excluded.last_text) != ''
                                 THEN excluded.last_text ELSE conversations.last_text END,
                last_msg_type = CASE WHEN excluded.last_ts >= conversations.last_ts
                                 THEN excluded.last_msg_type ELSE conversations.last_msg_type END,
                last_ts = CASE WHEN excluded.last_ts >= conversations.last_ts THEN excluded.last_ts ELSE conversations.last_ts END,
                last_msg_id = CASE WHEN excluded.last_ts >= conversations.last_ts AND trim(excluded.last_msg_id) != ''
                                 THEN excluded.last_msg_id ELSE conversations.last_msg_id END,
                last_cli_msg_id = CASE WHEN excluded.last_ts >= conversations.last_ts AND trim(excluded.last_cli_msg_id) != ''
                                 THEN excluded.last_cli_msg_id ELSE conversations.last_cli_msg_id END,
                conv_type = CASE
                    WHEN excluded.conv_type = 'unknown' THEN conversations.conv_type
                    WHEN excluded.conv_type = 'oa' AND conversations.conv_type = 'user' THEN 'oa'
                    WHEN conversations.conv_type IN ('unknown', 'stranger') OR excluded.conv_type = conversations.conv_type THEN excluded.conv_type
                    ELSE conversations.conv_type END,
                updated_at = excluded.updated_at",
            rusqlite::params![
                id,
                ctype,
                u.text.trim(),
                u.msg_type.trim(),
                u.ts,
                u.msg_id.trim(),
                u.cli_msg_id.trim(),
                now
            ],
        );
    }

    /// Resync `conversations.last_*` from the latest remaining message in `messages`.
    pub fn refresh_conversation_last(&self, thread_id: &str) {
        let tid = thread_id.trim();
        if tid.is_empty() || tid == "0" {
            return;
        }
        if let Ok(conn) = self.lock() {
            refresh_conversation_last_in_conn(&conn, tid);
        }
    }

    /// Promote a 1-on-1 stranger conversation to an active user conversation upon outbound reply.
    pub fn mark_stranger_replied(&self, thread_id: &str) -> DomainResult<()> {
        let tid = thread_id.trim();
        if tid.is_empty() || tid == "0" {
            return Ok(());
        }
        let conn = self.lock().map_err(DomainError::Storage)?;
        let now = now_seconds();
        conn.execute(
            "INSERT INTO conversations (id, conv_type, replied, updated_at)
             VALUES (?1, 'user', 1, ?2)
             ON CONFLICT(id) DO UPDATE SET
                 conv_type = CASE
                     WHEN conversations.conv_type IN ('unknown', 'stranger') THEN 'user'
                     ELSE conversations.conv_type
                 END,
                 replied = 1,
                 updated_at = excluded.updated_at",
            rusqlite::params![tid, now],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    /// Return thread IDs where the current account has replied (or `mark_stranger_replied` ran).
    pub fn replied_thread_ids(&self) -> HashSet<String> {
        self.with_read(|conn| {
            let mut out = HashSet::new();
            if let Ok(mut st) =
                conn.prepare_cached("SELECT id FROM conversations WHERE COALESCE(replied, 0) != 0")
                && let Ok(rows) = st.query_map([], |r| r.get::<_, String>(0))
            {
                for id in rows.flatten() {
                    if !id.is_empty() {
                        out.insert(id);
                    }
                }
            }
            out
        })
        .unwrap_or_default()
    }

    /// Delete a local conversation and dependent rows created at or before `cutoff_ts` (epoch ms),
    /// recording the deletion cutoff in `deleted_threads` and preserving any newer messages (`ts > cutoff_ts`).
    pub fn delete_thread_local_before(&self, thread_id: &str, cutoff_ts: i64) -> DomainResult<()> {
        let tid = thread_id.trim();
        if tid.is_empty() {
            return Ok(());
        }
        let acct_dir_opt = self.current_path.lock().ok().and_then(|g| {
            g.as_ref()
                .and_then(|p| p.parent().map(std::path::Path::to_path_buf))
        });
        let mut local_paths: Vec<String> = Vec::new();
        let mut conn = self.lock().map_err(DomainError::Storage)?;
        {
            let tx = conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                .map_err(|e| DomainError::Storage(e.to_string()))?;

            tx.execute(
                "DELETE FROM messages WHERE thread_id = ?1 AND ts <= ?2",
                rusqlite::params![tid, cutoff_ts],
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;

            tx.execute(
                "INSERT INTO deleted_threads (thread_id, deleted_at_ms)
                 VALUES (?1, ?2)
                 ON CONFLICT(thread_id) DO UPDATE SET
                     deleted_at_ms = MAX(deleted_threads.deleted_at_ms, excluded.deleted_at_ms)",
                rusqlite::params![tid, cutoff_ts],
            )
            .map_err(|e| DomainError::Storage(e.to_string()))?;

            let has_newer: bool = tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM messages WHERE thread_id = ?1 AND ts > ?2)",
                    rusqlite::params![tid, cutoff_ts],
                    |r| r.get::<_, i64>(0),
                )
                .map_err(|e| DomainError::Storage(e.to_string()))?
                != 0;

            if !has_newer {
                {
                    let mut st = tx
                        .prepare_cached("SELECT local_path FROM local_files WHERE thread_id = ?1")
                        .map_err(|e| DomainError::Storage(e.to_string()))?;
                    let rows = st
                        .query_map(rusqlite::params![tid], |r| r.get::<_, String>(0))
                        .map_err(|e| DomainError::Storage(e.to_string()))?;
                    for row in rows {
                        local_paths.push(row.map_err(|e| DomainError::Storage(e.to_string()))?);
                    }
                }
                for sql in [
                    "DELETE FROM local_todos WHERE thread_id = ?1",
                    "DELETE FROM conv_msg_status WHERE thread_id = ?1",
                    "DELETE FROM sync_watermarks WHERE thread_id = ?1",
                    "DELETE FROM local_files WHERE thread_id = ?1",
                    "DELETE FROM thread_drafts WHERE thread_id = ?1",
                    "DELETE FROM conversations WHERE id = ?1",
                ] {
                    tx.execute(sql, rusqlite::params![tid])
                        .map_err(|e| DomainError::Storage(e.to_string()))?;
                }
            } else {
                let mut file_keys_to_del: Vec<String> = Vec::new();
                {
                    let mut st = tx
                        .prepare_cached(
                            "SELECT file_key, local_path FROM local_files
                             WHERE thread_id = ?1
                               AND downloaded_at <= ?2
                               AND (
                                   msg_id = ''
                                   OR NOT EXISTS (
                                       SELECT 1 FROM messages m
                                       WHERE m.thread_id = local_files.thread_id
                                         AND m.msg_id = local_files.msg_id
                                         AND m.ts > ?2
                                   )
                               )",
                        )
                        .map_err(|e| DomainError::Storage(e.to_string()))?;
                    let rows = st
                        .query_map(rusqlite::params![tid, cutoff_ts], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                        })
                        .map_err(|e| DomainError::Storage(e.to_string()))?;
                    for row in rows {
                        let (fk, lp) = row.map_err(|e| DomainError::Storage(e.to_string()))?;
                        file_keys_to_del.push(fk);
                        local_paths.push(lp);
                    }
                }
                if !file_keys_to_del.is_empty() {
                    let mut st_del = tx
                        .prepare_cached("DELETE FROM local_files WHERE file_key = ?1")
                        .map_err(|e| DomainError::Storage(e.to_string()))?;
                    for fk in file_keys_to_del {
                        st_del
                            .execute(rusqlite::params![fk])
                            .map_err(|e| DomainError::Storage(e.to_string()))?;
                    }
                }
                refresh_conversation_last_in_conn(&tx, tid);
            }

            tx.commit()
                .map_err(|e| DomainError::Storage(e.to_string()))?;
        }

        if let Ok(mut tg) = self.trashed_or_hidden_ids.lock() {
            *tg = crate::sqlite::repos::load_trashed_or_hidden_from_conn(&conn);
        }
        if let Some(acct_dir) = acct_dir_opt {
            let files_root = acct_dir.join("files");
            let thumbs_root = acct_dir.join("thumbs");
            for raw_path in local_paths {
                let p = std::path::Path::new(&raw_path);
                if (p.starts_with(&files_root) || p.starts_with(&thumbs_root))
                    && std::fs::symlink_metadata(p)
                        .map(|m| m.file_type().is_file())
                        .unwrap_or(false)
                {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
        Ok(())
    }

    /// Delete a local conversation and all dependent thread-scoped rows and cached files
    /// (`messages`, `conversations`, `local_todos`, `conv_msg_status`, `sync_watermarks`, `local_files`).
    pub fn delete_thread_local(&self, thread_id: &str) {
        if let Err(err) = self.delete_thread_local_before(thread_id, i64::MAX) {
            eprintln!("[registry] delete_thread_local({thread_id}) failed: {err}");
        }
    }

    /// Display name stored in `conversations.name` for `thread_id`, skipping empty strings or raw IDs.
    pub fn conversation_name(&self, thread_id: &str) -> Option<String> {
        let tid = thread_id.trim();
        if tid.is_empty() || tid == "0" {
            return None;
        }
        self.with_read(|conn| {
            let raw: String = conn
                .prepare_cached(
                    "SELECT COALESCE(name, '') FROM conversations WHERE id = ?1 LIMIT 1",
                )
                .and_then(|mut st| st.query_row(rusqlite::params![tid], |r| r.get(0)))
                .ok()?;
            let name = raw.trim();
            if name.is_empty()
                || name == tid
                || (name.len() >= 6 && name.bytes().all(|b| b.is_ascii_digit()))
                || looks_like_global_id(name)
            {
                return None;
            }
            Some(name.to_string())
        })
        .ok()
        .flatten()
    }

    /// Entire stored conversation registry (read via `read_conn`).
    pub fn conversations(&self) -> Vec<ConversationRow> {
        self.with_read(|conn| {
            let Ok(mut stmt) = conn.prepare_cached(
                "SELECT id, name, avatar, conv_type, hidden, muted, pinned, unread,
                        last_ts, last_msg_id, last_cli_msg_id, last_text, last_msg_type, updated_at,
                        COALESCE(last_seen_ts, 0), COALESCE(last_seen_msg_id, ''),
                        COALESCE(member_count, 0), COALESCE(member_avatars, '')
                 FROM conversations ORDER BY last_ts DESC, id ASC",
            ) else {
                return Vec::new();
            };
            let Ok(rows) = stmt.query_map([], |r| {
                let member_avatars_raw: String = r.get(17)?;
                let member_avatars: Vec<String> =
                    serde_json::from_str::<Vec<String>>(&member_avatars_raw)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|s| s.trim().to_string())
                        .filter(|s| !s.is_empty() && !s.ends_with("/default"))
                        .take(4)
                        .collect();
                Ok(ConversationRow {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    avatar: r.get(2)?,
                    conv_type: r.get(3)?,
                    hidden: r.get::<_, i64>(4)? != 0,
                    muted: r.get::<_, i64>(5)? != 0,
                    pinned: r.get::<_, i64>(6)? != 0,
                    unread: r.get(7)?,
                    last_ts: r.get(8)?,
                    last_msg_id: r.get(9)?,
                    last_cli_msg_id: r.get(10)?,
                    last_text: r.get(11)?,
                    last_msg_type: r.get(12)?,
                    updated_at: r.get(13)?,
                    last_seen_ts: r.get(14)?,
                    last_seen_msg_id: r.get(15)?,
                    member_count: r.get(16)?,
                    member_avatars,
                })
            }) else {
                return Vec::new();
            };
            rows.flatten().collect()
        })
        .unwrap_or_default()
    }
}
