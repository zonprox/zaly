//! Message deletion tombstones, anti-recall persistence, and hidden/trashed moderation.

use std::collections::HashSet;

use zalo_domain::ports::storage::ModerationMessageRow;

use crate::sqlite::Db;
use crate::sqlite::repos::files::pin_local_files_for_recall_conn;
use crate::sqlite::repos::{
    MAX_DELETED_TOMBSTONES, MAX_IDS_PER_NOTICE, build_recalled_content_with_meta,
    deleted_msg_ids_from_conn, find_message_rowids_by_ids, find_message_rowids_in_thread_by_ids,
    find_message_rowids_in_thread_exact, is_deleted_in_thread, load_deleted_ids_from_conn,
    load_trashed_or_hidden_from_conn, record_deleted_tombstones_scoped_in_conn,
    refresh_conversation_last_in_conn, thread_cli_tombstone_key, thread_msg_tombstone_key,
    thread_tombstone_key, ts_tombstone_key, valid_msg_id,
};

fn unix_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn is_global_id_shape(s: &str) -> bool {
    s.len() == 32
        && s.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

fn is_numeric_uid_shape(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

pub(crate) fn recall_messages_in_thread_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    ids: &[String],
    expected_sender_uid: Option<&str>,
    expected_direction: Option<&str>,
) -> usize {
    let tid = thread_id.trim();
    if tid.is_empty() || tid == "0" || ids.is_empty() {
        return 0;
    }
    let exp_uid = expected_sender_uid
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "0");
    let exp_dir = expected_direction.map(str::trim).filter(|s| !s.is_empty());
    let row_ids = find_message_rowids_in_thread_by_ids(conn, tid, ids);
    let recalled_at = unix_now_ms();
    let mut updated = 0usize;
    let mut pin_ids: Vec<String> = ids.to_vec();
    for row_id in row_ids {
        let Ok((orig_type, orig_text, orig_content, row_dir, row_suid, row_mid, row_cid)) = conn
            .prepare_cached(
                "SELECT COALESCE(msg_type, ''), COALESCE(text, ''), COALESCE(content, ''),
                        COALESCE(direction, ''), COALESCE(sender_uid, ''),
                        COALESCE(msg_id, ''), COALESCE(cli_msg_id, '')
                 FROM messages
                 WHERE id = ?1 AND thread_id = ?2 AND COALESCE(msg_type, '') != 'chat.delete'",
            )
            .and_then(|mut st| {
                st.query_row(rusqlite::params![row_id, tid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                })
            })
        else {
            continue;
        };
        if let Some(ed) = exp_dir
            && !row_dir.is_empty()
            && row_dir != ed
        {
            continue;
        }
        if let Some(eu) = exp_uid
            && !row_suid.is_empty()
            && row_suid != eu
        {
            // Allow matching when one ID is a 32-char Sync-v2 globalId and the other is a
            // numeric Zalo UID (different ID spaces for the same user in the same thread).
            let cross_id_space = (is_global_id_shape(&row_suid) && is_numeric_uid_shape(eu))
                || (is_numeric_uid_shape(&row_suid) && is_global_id_shape(eu));
            if !cross_id_space {
                continue;
            }
        }
        let recalled_by = exp_uid.unwrap_or(&row_suid);
        let preserved = build_recalled_content_with_meta(
            &orig_type,
            &orig_text,
            &orig_content,
            recalled_at,
            recalled_by,
        );
        if let Ok(mut st_upd) = conn.prepare_cached(
            "UPDATE messages
             SET msg_type = 'chat.undo',
                 text = 'Tin nhắn đã được thu hồi',
                 content = ?1,
                 reactions = NULL
             WHERE id = ?2 AND thread_id = ?3",
        ) && let Ok(n) = st_upd.execute(rusqlite::params![preserved, row_id, tid])
        {
            updated += n;
            if !row_mid.is_empty() {
                pin_ids.push(row_mid);
            }
            if !row_cid.is_empty() {
                pin_ids.push(row_cid);
            }
        }
    }
    if updated > 0 {
        let _ = pin_local_files_for_recall_conn(conn, tid, &pin_ids);
        refresh_conversation_last_in_conn(conn, tid);
    }
    updated
}

pub(crate) fn delete_messages_in_thread_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    ids: &[String],
    is_remote: bool,
) -> (usize, Vec<String>, bool) {
    let tid = thread_id.trim();
    if tid.is_empty() || tid == "0" || ids.is_empty() {
        return (0, Vec::new(), false);
    }
    let mut tombstones: Vec<String> = Vec::new();
    let mut removed = 0usize;
    let capped_ids: Vec<String> = ids
        .iter()
        .filter_map(|id| valid_msg_id(Some(id)).map(str::to_string))
        .take(MAX_IDS_PER_NOTICE)
        .collect();
    if capped_ids.is_empty() {
        return (0, Vec::new(), false);
    }
    for clean_id in &capped_ids {
        if let Some(tk) = thread_tombstone_key(tid, clean_id) {
            tombstones.push(tk);
        }
    }
    let matched_rowids = find_message_rowids_in_thread_by_ids(conn, tid, &capped_ids);
    {
        let mut st_meta = conn
            .prepare_cached(
                "SELECT COALESCE(msg_id, ''), COALESCE(cli_msg_id, ''), COALESCE(ts, 0)
                 FROM messages WHERE id = ?1 AND thread_id = ?2",
            )
            .ok();
        let mut st_del = conn
            .prepare_cached("DELETE FROM messages WHERE id = ?1 AND thread_id = ?2")
            .ok();
        for row_id in matched_rowids {
            if let Some(ref mut sm) = st_meta
                && let Ok((mid, cid, ts)) = sm.query_row(rusqlite::params![row_id, tid], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                })
            {
                let has_mid = valid_msg_id(Some(&mid)).is_some();
                let has_cid = valid_msg_id(Some(&cid)).is_some();
                if !has_mid
                    && !has_cid
                    && let Some(tsk) = ts_tombstone_key(tid, ts)
                {
                    tombstones.push(tsk);
                }
                if let Some(tk) = thread_tombstone_key(tid, &mid) {
                    tombstones.push(tk);
                }
                if let Some(tk) = thread_tombstone_key(tid, &cid) {
                    tombstones.push(tk);
                }
            }
            if let Some(ref mut sd) = st_del
                && let Ok(n) = sd.execute(rusqlite::params![row_id, tid])
            {
                removed += n;
            }
        }
    }
    let pruned = record_deleted_tombstones_scoped_in_conn(conn, tid, &tombstones, is_remote);
    if removed > 0 {
        refresh_conversation_last_in_conn(conn, tid);
    }
    (removed, tombstones, pruned)
}

pub(crate) fn recall_messages_in_conn(conn: &rusqlite::Connection, ids: &[String]) -> usize {
    let mut touched_threads = HashSet::new();
    let mut updated = 0usize;
    for id in ids {
        let id = id.trim();
        if id.is_empty() || id == "0" {
            continue;
        }
        let row_ids = find_message_rowids_by_ids(conn, id, id);
        for row_id in row_ids {
            let Ok((tid, orig_type, orig_text, orig_content)) = conn
                .prepare_cached(
                    "SELECT thread_id, COALESCE(msg_type, ''), COALESCE(text, ''), COALESCE(content, '')
                     FROM messages
                     WHERE id = ?1 AND COALESCE(msg_type, '') != 'chat.delete'",
                )
                .and_then(|mut st| {
                    st.query_row(rusqlite::params![row_id], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                        ))
                    })
                })
            else {
                continue;
            };
            touched_threads.insert(tid);
            let preserved = build_recalled_content_with_meta(
                &orig_type,
                &orig_text,
                &orig_content,
                unix_now_ms(),
                "",
            );
            if let Ok(mut st_upd) = conn.prepare_cached(
                "UPDATE messages
                 SET msg_type = 'chat.undo',
                     text = 'Tin nhắn đã được thu hồi',
                     content = ?1,
                     reactions = NULL
                 WHERE id = ?2",
            ) && let Ok(n) = st_upd.execute(rusqlite::params![preserved, row_id])
            {
                updated += n;
            }
        }
    }
    for tid in touched_threads {
        refresh_conversation_last_in_conn(conn, &tid);
    }
    updated
}

impl Db {
    /// Check on the WAL read connection whether `(thread_id, msg_id / cli_msg_id)` in SQLite
    /// already has recalled status (`chat.undo` / `recall`), using two single-key B-Tree lookups.
    pub fn is_message_recalled(
        &self,
        thread_id: &str,
        msg_id: Option<&str>,
        cli_msg_id: Option<&str>,
    ) -> bool {
        let mid = valid_msg_id(msg_id);
        let cid = valid_msg_id(cli_msg_id);
        if mid.is_none() && cid.is_none() {
            return false;
        }
        self.with_read(|conn| {
            if let Some(m) = mid {
                let mt: Option<String> = conn
                    .query_row(
                        "SELECT COALESCE(msg_type,'') FROM messages WHERE thread_id = ?1 AND msg_id = ?2 LIMIT 1",
                        rusqlite::params![thread_id, m],
                        |r| r.get(0),
                    )
                    .ok();
                if matches!(mt.as_deref(), Some("chat.undo" | "recall")) {
                    return true;
                }
            }
            if let Some(c) = cid {
                let mt: Option<String> = conn
                    .query_row(
                        "SELECT COALESCE(msg_type,'') FROM messages WHERE thread_id = ?1 AND cli_msg_id = ?2 LIMIT 1",
                        rusqlite::params![thread_id, c],
                        |r| r.get(0),
                    )
                    .ok();
                if matches!(mt.as_deref(), Some("chat.undo" | "recall")) {
                    return true;
                }
            }
            false
        })
        .unwrap_or(false)
    }

    /// IDs of messages deleted by `chat.delete` notices in the thread.
    pub fn deleted_msg_ids(&self, thread_id: &str) -> HashSet<String> {
        self.with_read(|conn| deleted_msg_ids_from_conn(conn, thread_id))
            .unwrap_or_default()
    }

    /// Fast O(1) in-RAM check for whether a message is in the delete tombstone set.
    pub fn is_message_deleted(
        &self,
        thread_id: &str,
        msg_id: Option<&str>,
        cli_msg_id: Option<&str>,
        ts: i64,
    ) -> bool {
        let Ok(dg) = self.deleted_ids.lock() else {
            return false;
        };
        is_deleted_in_thread(
            &dg,
            thread_id,
            msg_id.unwrap_or(""),
            cli_msg_id.unwrap_or(""),
            ts,
        )
    }

    /// O(1) in-RAM check for whether a message is locally trashed or hidden.
    pub fn is_message_trashed_or_hidden(
        &self,
        thread_id: &str,
        msg_id: Option<&str>,
        cli_msg_id: Option<&str>,
        ts: i64,
    ) -> bool {
        let Ok(tg) = self.trashed_or_hidden_ids.lock() else {
            return false;
        };
        is_deleted_in_thread(
            &tg,
            thread_id,
            msg_id.unwrap_or(""),
            cli_msg_id.unwrap_or(""),
            ts,
        )
    }

    /// Thread-scoped message deletion (for remote `chat.delete` notices):
    /// deletes only rows inside `thread_id`, caps notice IDs, and isolates tombstones per thread.
    pub fn delete_messages_in_thread(&self, thread_id: &str, ids: &[String]) -> usize {
        let tid = thread_id.trim();
        if tid.is_empty() || tid == "0" || ids.is_empty() {
            return 0;
        }
        let Ok(mut conn) = self.lock() else {
            return 0;
        };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return 0;
        };
        let (removed, tombstones, pruned) = delete_messages_in_thread_conn(&tx, tid, ids, true);
        if tx.commit().is_ok()
            && !tombstones.is_empty()
            && let Ok(mut dg) = self.deleted_ids.lock()
        {
            if pruned || dg.len() + tombstones.len() > MAX_DELETED_TOMBSTONES * 2 {
                *dg = load_deleted_ids_from_conn(&conn);
            } else {
                for tk in tombstones {
                    dg.insert(tk);
                }
            }
        }
        removed
    }

    /// Thread-scoped exact-column local message deletion (for user `delete_for_me`):
    /// matches `msg_id` against `msg_id` only and `cli_msg_id` against `cli_msg_id` only.
    pub fn delete_message_exact_in_thread(
        &self,
        thread_id: &str,
        msg_id: Option<&str>,
        cli_msg_id: Option<&str>,
    ) -> usize {
        let tid = thread_id.trim();
        let mid = valid_msg_id(msg_id);
        let cid = valid_msg_id(cli_msg_id);
        if tid.is_empty() || tid == "0" || (mid.is_none() && cid.is_none()) {
            return 0;
        }
        let Ok(mut conn) = self.lock() else {
            return 0;
        };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return 0;
        };
        let mut tombstones = Vec::new();
        if let Some(m) = mid
            && let Some(tk) = thread_msg_tombstone_key(tid, m)
        {
            tombstones.push(tk);
        }
        if let Some(c) = cid
            && let Some(tk) = thread_cli_tombstone_key(tid, c)
        {
            tombstones.push(tk);
        }
        let row_ids = find_message_rowids_in_thread_exact(&tx, tid, mid, cid);
        let mut removed = 0usize;
        {
            let mut st_meta = tx
                .prepare_cached(
                    "SELECT COALESCE(msg_id, ''), COALESCE(cli_msg_id, ''), COALESCE(ts, 0)
                     FROM messages WHERE id = ?1 AND thread_id = ?2",
                )
                .ok();
            let mut st_del = tx
                .prepare_cached("DELETE FROM messages WHERE id = ?1 AND thread_id = ?2")
                .ok();
            for row_id in row_ids {
                if let Some(ref mut sm) = st_meta
                    && let Ok((rmid, rcid, ts)) =
                        sm.query_row(rusqlite::params![row_id, tid], |r| {
                            Ok((
                                r.get::<_, String>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, i64>(2)?,
                            ))
                        })
                {
                    let has_mid = valid_msg_id(Some(&rmid)).is_some();
                    let has_cid = valid_msg_id(Some(&rcid)).is_some();
                    if !has_mid
                        && !has_cid
                        && let Some(tsk) = ts_tombstone_key(tid, ts)
                    {
                        tombstones.push(tsk);
                    }
                    if let Some(tk) = thread_msg_tombstone_key(tid, &rmid) {
                        tombstones.push(tk);
                    }
                    if let Some(tk) = thread_cli_tombstone_key(tid, &rcid) {
                        tombstones.push(tk);
                    }
                }
                if let Some(ref mut sd) = st_del
                    && let Ok(n) = sd.execute(rusqlite::params![row_id, tid])
                {
                    removed += n;
                }
            }
        }
        let pruned = record_deleted_tombstones_scoped_in_conn(&tx, tid, &tombstones, false);
        if removed > 0 {
            refresh_conversation_last_in_conn(&tx, tid);
        }
        if tx.commit().is_ok()
            && !tombstones.is_empty()
            && let Ok(mut dg) = self.deleted_ids.lock()
        {
            if pruned || dg.len() + tombstones.len() > MAX_DELETED_TOMBSTONES * 2 {
                *dg = load_deleted_ids_from_conn(&conn);
            } else {
                for tk in tombstones {
                    dg.insert(tk);
                }
            }
        }
        removed
    }

    /// Delete messages by `msg_id` or `cli_msg_id` (legacy trait implementation).
    /// Records thread-namespaced tombstones only for matched rows so unmatched IDs never poison other threads.
    pub fn delete_messages_by_ids(&self, ids: &[String]) -> usize {
        if ids.is_empty() {
            return 0;
        }
        let Ok(mut conn) = self.lock() else {
            return 0;
        };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return 0;
        };
        let mut by_thread: std::collections::HashMap<String, Vec<String>> =
            std::collections::HashMap::new();
        let mut all_tombstones: Vec<String> = Vec::new();
        let mut removed = 0usize;
        {
            let mut st_meta = tx
                .prepare_cached(
                    "SELECT thread_id, COALESCE(msg_id, ''), COALESCE(cli_msg_id, ''), COALESCE(ts, 0)
                     FROM messages WHERE id = ?1",
                )
                .ok();
            let mut st_del = tx.prepare_cached("DELETE FROM messages WHERE id = ?1").ok();

            for id in ids.iter().take(MAX_IDS_PER_NOTICE * 16) {
                let id = id.trim();
                if id.is_empty() || id == "0" {
                    continue;
                }
                let matched_rowids = find_message_rowids_by_ids(&tx, id, id);
                for row_id in matched_rowids {
                    if let Some(ref mut sm) = st_meta
                        && let Ok((tid, mid, cid, ts)) =
                            sm.query_row(rusqlite::params![row_id], |r| {
                                Ok((
                                    r.get::<_, String>(0)?,
                                    r.get::<_, String>(1)?,
                                    r.get::<_, String>(2)?,
                                    r.get::<_, i64>(3)?,
                                ))
                            })
                    {
                        let has_mid = valid_msg_id(Some(&mid)).is_some();
                        let has_cid = valid_msg_id(Some(&cid)).is_some();
                        let list = by_thread.entry(tid.clone()).or_default();
                        if let Some(tk) = thread_tombstone_key(&tid, id) {
                            list.push(tk.clone());
                            all_tombstones.push(tk);
                        }
                        if !has_mid
                            && !has_cid
                            && let Some(tsk) = ts_tombstone_key(&tid, ts)
                        {
                            list.push(tsk.clone());
                            all_tombstones.push(tsk);
                        }
                        if let Some(tk) = thread_tombstone_key(&tid, &mid) {
                            list.push(tk.clone());
                            all_tombstones.push(tk);
                        }
                        if let Some(tk) = thread_tombstone_key(&tid, &cid) {
                            list.push(tk.clone());
                            all_tombstones.push(tk);
                        }
                    }
                    if let Some(ref mut sd) = st_del
                        && let Ok(n) = sd.execute(rusqlite::params![row_id])
                    {
                        removed += n;
                    }
                }
            }
        }
        let mut pruned = false;
        for (tid, keys) in &by_thread {
            if record_deleted_tombstones_scoped_in_conn(&tx, tid, keys, false) {
                pruned = true;
            }
            refresh_conversation_last_in_conn(&tx, tid);
        }
        if tx.commit().is_ok()
            && !all_tombstones.is_empty()
            && let Ok(mut dg) = self.deleted_ids.lock()
        {
            if pruned || dg.len() + all_tombstones.len() > MAX_DELETED_TOMBSTONES * 2 {
                *dg = load_deleted_ids_from_conn(&conn);
            } else {
                for tk in all_tombstones {
                    dg.insert(tk);
                }
            }
        }
        removed
    }

    /// Thread-scoped recall with optional sender UID and direction verification.
    pub fn recall_messages_in_thread(
        &self,
        thread_id: &str,
        ids: &[String],
        expected_sender_uid: Option<&str>,
        expected_direction: Option<&str>,
    ) -> usize {
        let tid = thread_id.trim();
        if tid.is_empty() || tid == "0" || ids.is_empty() {
            return 0;
        }
        let Ok(mut conn) = self.lock() else {
            return 0;
        };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return 0;
        };
        let updated =
            recall_messages_in_thread_conn(&tx, tid, ids, expected_sender_uid, expected_direction);
        let _ = tx.commit();
        updated
    }

    /// Mark original messages as recalled (`chat.undo`) by `msg_id` or `cli_msg_id`,
    /// preserving original content for Anti-Recall and refreshing conversation previews.
    pub fn recall_messages_by_ids(&self, ids: &[String]) -> usize {
        if ids.is_empty() {
            return 0;
        }
        let Ok(mut conn) = self.lock() else {
            return 0;
        };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return 0;
        };
        let updated = recall_messages_in_conn(&tx, ids);
        let _ = tx.commit();
        updated
    }

    pub fn set_message_hidden(
        &self,
        thread_id: &str,
        msg_id: &str,
        cli_msg_id: &str,
        ts: i64,
        hidden: bool,
    ) -> Result<usize, String> {
        let conn = self.lock()?;
        let flag = i64::from(hidden);
        let mid = valid_msg_id(Some(msg_id));
        let cid = valid_msg_id(Some(cli_msg_id));
        let updated = if mid.is_some() || cid.is_some() {
            let row_ids = find_message_rowids_in_thread_exact(&conn, thread_id, mid, cid);
            let mut cnt = 0usize;
            for rid in row_ids {
                cnt += conn
                    .execute(
                        "UPDATE messages SET hidden = ?1 WHERE id = ?2 AND thread_id = ?3",
                        rusqlite::params![flag, rid, thread_id],
                    )
                    .map_err(|e| e.to_string())?;
            }
            cnt
        } else {
            conn.execute(
                "UPDATE messages SET hidden = ?1 WHERE thread_id = ?2 AND ts = ?3",
                rusqlite::params![flag, thread_id, ts],
            )
            .map_err(|e| e.to_string())?
        };
        if updated > 0 {
            refresh_conversation_last_in_conn(&conn, thread_id);
            if let Ok(mut tg) = self.trashed_or_hidden_ids.lock() {
                *tg = load_trashed_or_hidden_from_conn(&conn);
            }
        }
        Ok(updated)
    }

    pub fn set_message_trashed(
        &self,
        thread_id: &str,
        msg_id: &str,
        cli_msg_id: &str,
        ts: i64,
        trashed: bool,
    ) -> Result<usize, String> {
        let conn = self.lock()?;
        let flag = i64::from(trashed);
        let mid = valid_msg_id(Some(msg_id));
        let cid = valid_msg_id(Some(cli_msg_id));
        let updated = if mid.is_some() || cid.is_some() {
            let row_ids = find_message_rowids_in_thread_exact(&conn, thread_id, mid, cid);
            let mut cnt = 0usize;
            for rid in row_ids {
                cnt += conn
                    .execute(
                        "UPDATE messages SET trashed = ?1 WHERE id = ?2 AND thread_id = ?3",
                        rusqlite::params![flag, rid, thread_id],
                    )
                    .map_err(|e| e.to_string())?;
            }
            cnt
        } else {
            conn.execute(
                "UPDATE messages SET trashed = ?1 WHERE thread_id = ?2 AND ts = ?3",
                rusqlite::params![flag, thread_id, ts],
            )
            .map_err(|e| e.to_string())?
        };
        if updated > 0 {
            refresh_conversation_last_in_conn(&conn, thread_id);
            if let Ok(mut tg) = self.trashed_or_hidden_ids.lock() {
                *tg = load_trashed_or_hidden_from_conn(&conn);
            }
        }
        Ok(updated)
    }

    /// List hidden or trashed messages across the app (strictly excluding PIN-locked conversations).
    pub fn list_hidden_or_trashed_rows(&self, limit: usize) -> Vec<ModerationMessageRow> {
        let lim = limit.max(1) as i64;
        self.with_read(|conn| -> Vec<ModerationMessageRow> {
            let Ok(mut stmt) = conn.prepare_cached(
                "SELECT m.thread_id, COALESCE(c.name, m.thread_id), m.direction, COALESCE(m.sender,''),
                        m.text, m.ts, COALESCE(m.msg_id,''), COALESCE(m.cli_msg_id,''),
                        COALESCE(m.hidden,0), COALESCE(m.trashed,0),
                        COALESCE(m.msg_type,'webchat'), COALESCE(m.content,'')
                 FROM (
                     SELECT id FROM (
                         SELECT m1.id AS id FROM messages m1
                         LEFT JOIN conversations c1 ON c1.id = m1.thread_id
                         WHERE m1.hidden = 1
                           AND COALESCE(c1.hidden, 0) = 0
                           AND COALESCE(c1.pin_hash, '') = ''
                         ORDER BY m1.ts DESC LIMIT ?1
                     )
                     UNION
                     SELECT id FROM (
                         SELECT m2.id AS id FROM messages m2
                         LEFT JOIN conversations c2 ON c2.id = m2.thread_id
                         WHERE m2.trashed = 1
                           AND COALESCE(c2.hidden, 0) = 0
                           AND COALESCE(c2.pin_hash, '') = ''
                         ORDER BY m2.ts DESC LIMIT ?1
                     )
                 ) pick
                 JOIN messages m ON m.id = pick.id
                 LEFT JOIN conversations c ON c.id = m.thread_id
                 WHERE COALESCE(c.hidden, 0) = 0
                   AND COALESCE(c.pin_hash, '') = ''
                 ORDER BY m.ts DESC LIMIT ?1",
            ) else {
                return Vec::new();
            };
            let Ok(rows) = stmt.query_map(rusqlite::params![lim], |r| {
                let msg_type: String = r.get(10)?;
                let recalled = msg_type == "chat.undo" || msg_type == "recall";
                Ok(ModerationMessageRow {
                    thread_id: r.get(0)?,
                    thread_name: r.get(1)?,
                    mine: r.get::<_, String>(2)? == "me",
                    sender: r.get(3)?,
                    text: r.get(4)?,
                    ts: r.get(5)?,
                    msg_id: r.get(6)?,
                    cli_msg_id: r.get(7)?,
                    hidden: r.get::<_, i64>(8)? != 0,
                    trashed: r.get::<_, i64>(9)? != 0,
                    recalled,
                    msg_type,
                    content: r.get(11)?,
                })
            }) else {
                return Vec::new();
            };
            rows.flatten().collect()
        })
        .unwrap_or_default()
    }

    /// Paginated lazy-load of recalled messages whose content was saved prior to removal
    /// (strictly excluding PIN-locked conversations).
    pub fn list_recalled_message_rows_page(
        &self,
        before_ts: Option<i64>,
        limit: usize,
    ) -> (Vec<ModerationMessageRow>, usize) {
        let lim = limit.max(1) as i64;
        self.with_read(|conn| -> (Vec<ModerationMessageRow>, usize) {
            const CAPTURED_RECALL_WHERE: &str = "m.msg_type IN ('chat.undo', 'recall')
                       AND COALESCE(m.trashed,0) = 0
                       AND COALESCE(m.hidden,0) = 0
                       AND COALESCE(c.hidden,0) = 0
                       AND COALESCE(c.pin_hash,'') = ''
                       AND (
                           COALESCE(m.content,'') LIKE '%\"orig_text\"%'
                           OR COALESCE(m.content,'') LIKE '%\"orig_content\"%'
                           OR COALESCE(m.content,'') LIKE '%\"orig_type\"%'
                           OR (TRIM(COALESCE(m.text,'')) != '' AND TRIM(m.text) != 'Tin nhắn đã được thu hồi')
                       )";
            let count_sql = format!(
                "SELECT COUNT(*) FROM messages m
                 LEFT JOIN conversations c ON c.id = m.thread_id
                 WHERE {CAPTURED_RECALL_WHERE}"
            );
            let total: usize = conn
                .query_row(&count_sql, [], |r| r.get::<_, i64>(0))
                .unwrap_or(0)
                .max(0) as usize;

            let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<ModerationMessageRow> {
                Ok(ModerationMessageRow {
                    thread_id: r.get(0)?,
                    thread_name: r.get(1)?,
                    mine: r.get::<_, String>(2)? == "me",
                    sender: r.get(3)?,
                    text: r.get(4)?,
                    ts: r.get(5)?,
                    msg_id: r.get(6)?,
                    cli_msg_id: r.get(7)?,
                    hidden: r.get::<_, i64>(8)? != 0,
                    trashed: r.get::<_, i64>(9)? != 0,
                    recalled: true,
                    msg_type: r.get(10)?,
                    content: r.get(11)?,
                })
            };

            let items = if let Some(bts) = before_ts {
                let sql = format!(
                    "SELECT m.thread_id, COALESCE(c.name, m.thread_id), m.direction, COALESCE(m.sender,''),
                            m.text, m.ts, COALESCE(m.msg_id,''), COALESCE(m.cli_msg_id,''),
                            COALESCE(m.hidden,0), COALESCE(m.trashed,0),
                            COALESCE(m.msg_type,'chat.undo'), COALESCE(m.content,'')
                     FROM messages m
                     LEFT JOIN conversations c ON c.id = m.thread_id
                     WHERE {CAPTURED_RECALL_WHERE}
                       AND m.ts < ?1
                     ORDER BY m.ts DESC LIMIT ?2"
                );
                let Ok(mut stmt) = conn.prepare_cached(&sql) else {
                    return (Vec::new(), total);
                };
                let Ok(rows) = stmt.query_map(rusqlite::params![bts, lim], map_row) else {
                    return (Vec::new(), total);
                };
                rows.flatten().collect()
            } else {
                let sql = format!(
                    "SELECT m.thread_id, COALESCE(c.name, m.thread_id), m.direction, COALESCE(m.sender,''),
                            m.text, m.ts, COALESCE(m.msg_id,''), COALESCE(m.cli_msg_id,''),
                            COALESCE(m.hidden,0), COALESCE(m.trashed,0),
                            COALESCE(m.msg_type,'chat.undo'), COALESCE(m.content,'')
                     FROM messages m
                     LEFT JOIN conversations c ON c.id = m.thread_id
                     WHERE {CAPTURED_RECALL_WHERE}
                     ORDER BY m.ts DESC LIMIT ?1"
                );
                let Ok(mut stmt) = conn.prepare_cached(&sql) else {
                    return (Vec::new(), total);
                };
                let Ok(rows) = stmt.query_map(rusqlite::params![lim], map_row) else {
                    return (Vec::new(), total);
                };
                rows.flatten().collect()
            };
            (items, total)
        })
        .unwrap_or_else(|_| (Vec::new(), 0))
    }
}
