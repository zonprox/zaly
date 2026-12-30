//! Permanent purging of trashed messages (bulk & single-message) with hidden/PIN-lock isolation.

use std::collections::{HashMap, HashSet};

use rusqlite::OptionalExtension as _;

use crate::sqlite::Db;
use crate::sqlite::repos::{
    MAX_DELETED_TOMBSTONES, load_deleted_ids_from_conn, load_trashed_or_hidden_from_conn,
    record_deleted_tombstones_scoped_in_conn, refresh_conversation_last_in_conn,
    thread_tombstone_key, ts_tombstone_key, valid_msg_id,
};

impl Db {
    /// Permanently purge all non-PIN-locked locally trashed messages and record deletion tombstones
    /// so subsequent sync cycles never resurrect them.
    pub fn purge_trashed_messages(&self) -> Result<usize, String> {
        let conn = self.lock()?;
        let rows: Vec<(i64, String, String, String, i64)> = {
            let mut stmt = conn
                .prepare_cached(
                    "SELECT m.id, m.thread_id, COALESCE(m.msg_id, ''), COALESCE(m.cli_msg_id, ''), COALESCE(m.ts, 0)
                     FROM messages m
                     LEFT JOIN conversations c ON c.id = m.thread_id
                     WHERE COALESCE(m.trashed, 0) = 1
                       AND COALESCE(c.hidden, 0) = 0
                       AND COALESCE(c.pin_hash, '') = ''",
                )
                .map_err(|e| e.to_string())?;
            stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            })
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .collect()
        };
        if rows.is_empty() {
            return Ok(0);
        }

        let mut touched_threads: HashSet<String> = HashSet::new();
        let mut by_thread: HashMap<String, Vec<String>> = HashMap::new();
        let mut all_tombstones: Vec<String> = Vec::new();
        for (_, tid, mid, cid, ts) in &rows {
            touched_threads.insert(tid.clone());
            let has_mid = valid_msg_id(Some(mid)).is_some();
            let has_cid = valid_msg_id(Some(cid)).is_some();
            let entry = by_thread.entry(tid.clone()).or_default();
            if !has_mid
                && !has_cid
                && let Some(tsk) = ts_tombstone_key(tid, *ts)
            {
                entry.push(tsk.clone());
                all_tombstones.push(tsk);
            }
            if let Some(tk) = thread_tombstone_key(tid, mid) {
                entry.push(tk.clone());
                all_tombstones.push(tk);
            }
            if let Some(tk) = thread_tombstone_key(tid, cid) {
                entry.push(tk.clone());
                all_tombstones.push(tk);
            }
        }

        let mut deleted = 0usize;
        let mut pruned = false;
        conn.execute_batch("BEGIN IMMEDIATE")
            .map_err(|e| e.to_string())?;
        let res: Result<(), String> = (|| {
            for (rowid, _, _, _, _) in &rows {
                deleted += conn
                    .execute(
                        "DELETE FROM messages WHERE id = ?1",
                        rusqlite::params![rowid],
                    )
                    .map_err(|e| e.to_string())?;
            }
            for (tid, keys) in &by_thread {
                if !keys.is_empty()
                    && record_deleted_tombstones_scoped_in_conn(&conn, tid, keys, false)
                {
                    pruned = true;
                }
            }
            Ok(())
        })();
        match res {
            Ok(()) => {
                conn.execute_batch("COMMIT").map_err(|e| e.to_string())?;
            }
            Err(err) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(err);
            }
        }

        for tid in &touched_threads {
            refresh_conversation_last_in_conn(&conn, tid);
        }
        if !all_tombstones.is_empty()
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
        if let Ok(mut tg) = self.trashed_or_hidden_ids.lock() {
            *tg = load_trashed_or_hidden_from_conn(&conn);
        }
        Ok(deleted)
    }

    /// Permanently delete a single trashed message in `thread_id` (recording deletion tombstones)
    /// while strictly refusing hidden or PIN-locked conversations (`hidden != 0 OR pin_hash != ''`).
    pub fn purge_single_trashed_message(
        &self,
        thread_id: &str,
        msg_id: &str,
        cli_id: &str,
    ) -> Result<bool, String> {
        let tid = thread_id.trim();
        if tid.is_empty() {
            return Err("thread_id must not be empty".to_string());
        }
        let mid = valid_msg_id(Some(msg_id)).unwrap_or("");
        let cid = valid_msg_id(Some(cli_id)).unwrap_or("");
        if mid.is_empty() && cid.is_empty() {
            return Ok(false);
        }

        let conn = self.lock()?;
        conn.execute_batch("BEGIN IMMEDIATE")
            .map_err(|e| e.to_string())?;

        let mut tombstones: Vec<String> = Vec::new();
        let mut pruned = false;
        let outcome: Result<bool, String> = (|| {
            let locked_or_hidden = conn
                .query_row(
                    "SELECT COALESCE(hidden, 0) != 0 OR COALESCE(pin_hash, '') != ''
                     FROM conversations
                     WHERE id = ?1",
                    rusqlite::params![tid],
                    |r| r.get::<_, i64>(0),
                )
                .optional()
                .map_err(|e| e.to_string())?
                .unwrap_or(0)
                != 0;
            if locked_or_hidden {
                return Err(
                    "cannot permanently delete messages from a hidden or PIN-locked conversation"
                        .to_string(),
                );
            }

            let rows: Vec<(i64, String, String, i64)> = {
                let mut stmt = conn
                    .prepare_cached(
                        "SELECT id, COALESCE(msg_id, ''), COALESCE(cli_msg_id, ''), COALESCE(ts, 0)
                         FROM messages
                         WHERE thread_id = ?1
                           AND COALESCE(trashed, 0) = 1
                           AND ((?2 != '' AND msg_id = ?2) OR (?3 != '' AND cli_msg_id = ?3))",
                    )
                    .map_err(|e| e.to_string())?;
                let mapped = stmt
                    .query_map(rusqlite::params![tid, mid, cid], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, i64>(3)?,
                        ))
                    })
                    .map_err(|e| e.to_string())?;
                let mut out = Vec::new();
                for row in mapped {
                    out.push(row.map_err(|e| e.to_string())?);
                }
                out
            };
            if rows.is_empty() {
                return Ok(false);
            }

            for (rowid, r_mid, r_cid, ts) in &rows {
                conn.execute(
                    "DELETE FROM messages WHERE id = ?1",
                    rusqlite::params![rowid],
                )
                .map_err(|e| e.to_string())?;
                let has_mid = valid_msg_id(Some(r_mid)).is_some();
                let has_cid = valid_msg_id(Some(r_cid)).is_some();
                if !has_mid
                    && !has_cid
                    && let Some(tsk) = ts_tombstone_key(tid, *ts)
                {
                    tombstones.push(tsk);
                }
                if let Some(tk) = thread_tombstone_key(tid, r_mid) {
                    tombstones.push(tk);
                }
                if let Some(tk) = thread_tombstone_key(tid, r_cid) {
                    tombstones.push(tk);
                }
            }
            if !tombstones.is_empty()
                && record_deleted_tombstones_scoped_in_conn(&conn, tid, &tombstones, false)
            {
                pruned = true;
            }
            Ok(true)
        })();

        let purged = match outcome {
            Ok(purged) => {
                conn.execute_batch("COMMIT").map_err(|e| e.to_string())?;
                purged
            }
            Err(err) => {
                let _ = conn.execute_batch("ROLLBACK");
                return Err(err);
            }
        };

        if purged {
            refresh_conversation_last_in_conn(&conn, tid);
            if !tombstones.is_empty()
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
            if let Ok(mut tg) = self.trashed_or_hidden_ids.lock() {
                *tg = load_trashed_or_hidden_from_conn(&conn);
            }
        }
        Ok(purged)
    }
}
