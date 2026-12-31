//! Background FTS5 v2 & partial-index builder, one-time storage optimizer, and DB maintenance.

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use zalo_content::text::{deleted_ids_from_content, recalled_ids_from_content};

use crate::sqlite::Db;
use crate::sqlite::repos::{
    MAX_IDS_PER_NOTICE, build_recalled_content, compact_message_content,
    find_message_rowids_in_thread_by_ids, is_generic_media_label,
    record_deleted_tombstones_scoped_in_conn, refresh_conversation_last_in_conn,
    thread_tombstone_key, valid_msg_id,
};

pub(crate) const ARCHIVE_PARTIAL_INDEX_DDL: &str =
    "CREATE INDEX IF NOT EXISTS idx_messages_thread_archive_ts
ON messages(thread_id, ts DESC, id DESC)
WHERE msg_type IN (
    'chat.photo','chat.doodle','chat.video.msg','chat.video',
    'share.file','chat.file',
    'chat.recommended','chat.list.action','chat.webcontent','chat.webcontent.v2'
) AND COALESCE(trashed,0)=0 AND COALESCE(hidden,0)=0";

pub(crate) const PARTIAL_INDEX_DDLS: &[&str] = &[
    "CREATE INDEX IF NOT EXISTS idx_messages_hidden_ts ON messages(ts DESC) WHERE hidden = 1",
    "CREATE INDEX IF NOT EXISTS idx_messages_trashed_ts ON messages(ts DESC) WHERE trashed = 1",
    "CREATE INDEX IF NOT EXISTS idx_messages_recalled_ts ON messages(ts DESC) WHERE msg_type IN ('chat.undo', 'recall')",
    "CREATE INDEX IF NOT EXISTS idx_messages_reactions_ts ON messages(ts DESC) WHERE reactions IS NOT NULL AND length(reactions) > 2",
    "CREATE INDEX IF NOT EXISTS idx_messages_at_mention_ts ON messages(ts DESC) WHERE instr(text, '@') > 0",
    "CREATE INDEX IF NOT EXISTS idx_messages_delete_notices ON messages(thread_id) WHERE msg_type = 'chat.delete'",
    "CREATE INDEX IF NOT EXISTS idx_messages_reminders_ts ON messages(ts DESC) WHERE msg_type IN ('chat.ecard', 'webchat')",
    ARCHIVE_PARTIAL_INDEX_DDL,
];

pub(crate) const FTS5_DROP_MAIN_TRIGGERS_DDL: &str = "
    DROP TRIGGER IF EXISTS messages_ai;
    DROP TRIGGER IF EXISTS messages_ad;
    DROP TRIGGER IF EXISTS messages_au;
";

pub(crate) const FTS5_DROP_BG_TRIGGERS_DDL: &str = "
    DROP TRIGGER IF EXISTS messages_fts_bg_ad;
    DROP TRIGGER IF EXISTS messages_fts_bg_au;
";

pub(crate) const FTS5_CREATE_MAIN_TRIGGERS_DDL: &str = "
    CREATE TRIGGER IF NOT EXISTS messages_ai AFTER INSERT ON messages BEGIN
        INSERT INTO messages_fts(rowid, text, thread_id) VALUES (new.id, new.text, new.thread_id);
    END;
    CREATE TRIGGER IF NOT EXISTS messages_ad AFTER DELETE ON messages BEGIN
        INSERT INTO messages_fts(messages_fts, rowid, text, thread_id) VALUES('delete', old.id, old.text, old.thread_id);
    END;
    CREATE TRIGGER IF NOT EXISTS messages_au AFTER UPDATE OF text, thread_id ON messages BEGIN
        INSERT INTO messages_fts(messages_fts, rowid, text, thread_id) VALUES('delete', old.id, old.text, old.thread_id);
        INSERT INTO messages_fts(rowid, text, thread_id) VALUES (new.id, new.text, new.thread_id);
    END;
";

pub(crate) const FTS5_CREATE_BG_TRIGGERS_DDL: &str = "
    CREATE TRIGGER IF NOT EXISTS messages_fts_bg_ad AFTER DELETE ON messages
    WHEN old.id <= COALESCE((SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'fts5_cursor_id'), 0)
    BEGIN
        INSERT INTO messages_fts(messages_fts, rowid, text, thread_id)
        VALUES('delete', old.id, old.text, old.thread_id);
    END;
    CREATE TRIGGER IF NOT EXISTS messages_fts_bg_au AFTER UPDATE OF text, thread_id ON messages
    WHEN old.id <= COALESCE((SELECT CAST(value AS INTEGER) FROM settings WHERE key = 'fts5_cursor_id'), 0)
    BEGIN
        INSERT INTO messages_fts(messages_fts, rowid, text, thread_id)
        VALUES('delete', old.id, old.text, old.thread_id);
        INSERT INTO messages_fts(rowid, text, thread_id)
        VALUES(new.id, new.text, new.thread_id);
    END;
";

pub(crate) fn load_fts_ready_from_conn(conn: &rusqlite::Connection) -> bool {
    conn.query_row(
        "SELECT value FROM settings WHERE key = 'fts5_ready_v2'",
        [],
        |r| r.get::<_, String>(0),
    )
    .map(|v| v == "1")
    .unwrap_or(false)
}

pub(crate) fn load_partial_idx_ready_from_conn(conn: &rusqlite::Connection) -> bool {
    conn.query_row(
        "SELECT value FROM settings WHERE key = 'partial_idx_v1'",
        [],
        |r| r.get::<_, String>(0),
    )
    .map(|v| v == "1")
    .unwrap_or(false)
}

pub(crate) fn load_partial_idx_archive_ready_from_conn(conn: &rusqlite::Connection) -> bool {
    conn.query_row(
        "SELECT value FROM settings WHERE key = 'partial_idx_archive_v1'",
        [],
        |r| r.get::<_, String>(0),
    )
    .map(|v| v == "1")
    .unwrap_or(false)
}

pub(crate) fn ensure_archive_partial_index_in_conn(conn: &rusqlite::Connection) -> bool {
    if load_partial_idx_archive_ready_from_conn(conn) {
        return true;
    }
    if conn.execute(ARCHIVE_PARTIAL_INDEX_DDL, []).is_ok() {
        let _ = conn.execute(
            "INSERT INTO settings (key, value) VALUES ('partial_idx_archive_v1', '1')
             ON CONFLICT(key) DO UPDATE SET value = '1'",
            [],
        );
        true
    } else {
        false
    }
}

impl Db {
    /// Atomically execute a single FTS5 v2 backfill step (`batch_size` rows) inside an `Immediate` transaction:
    /// - When `cur == 0`: drop `messages_ai/ad/au`, run `'delete-all'`, enable guard triggers for `id <= fts5_cursor_id`.
    /// - Upon reaching the end: sweep all remaining rows `id > cur`, drop background triggers, recreate `messages_ai/ad/au`,
    ///   set `fts5_ready_v2 = '1'` & `fts5_cursor_id = '0'`, and `COMMIT` atomically (0% overlap, 0% `SQLITE_CORRUPT_VTAB`).
    pub(crate) fn run_fts5_backfill_step(&self, batch_size: i64) -> Result<bool, String> {
        let mut conn = self.lock()?;
        if load_fts_ready_from_conn(&conn) {
            self.fts_ready.store(true, Ordering::Release);
            return Ok(true);
        }
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        let max_id: i64 = tx
            .query_row("SELECT COALESCE(MAX(id), 0) FROM messages", [], |r| {
                r.get(0)
            })
            .unwrap_or(0);
        let cur: i64 = tx
            .query_row(
                "SELECT value FROM settings WHERE key = 'fts5_cursor_id'",
                [],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        if cur <= 0 {
            let _ = tx.execute_batch(FTS5_DROP_MAIN_TRIGGERS_DDL);
            tx.execute(
                "INSERT INTO messages_fts(messages_fts) VALUES('delete-all')",
                [],
            )
            .map_err(|e| e.to_string())?;
            let _ = tx.execute_batch(FTS5_CREATE_BG_TRIGGERS_DDL);
        } else {
            let _ = tx.execute_batch(FTS5_DROP_MAIN_TRIGGERS_DDL);
            let _ = tx.execute_batch(FTS5_CREATE_BG_TRIGGERS_DDL);
        }
        let step = batch_size.max(1);
        let next = (cur.max(0) + step).min(max_id);
        if next > cur.max(0) {
            tx.execute(
                "INSERT INTO messages_fts(rowid, text, thread_id)
                 SELECT id, text, thread_id FROM messages
                 WHERE id > ?1 AND id <= ?2",
                rusqlite::params![cur.max(0), next],
            )
            .map_err(|e| e.to_string())?;
        }
        if next >= max_id {
            // Sweep any remaining rows with `id > next` and restore the main triggers in the same transaction.
            tx.execute(
                "INSERT INTO messages_fts(rowid, text, thread_id)
                 SELECT id, text, thread_id FROM messages
                 WHERE id > ?1",
                rusqlite::params![next],
            )
            .map_err(|e| e.to_string())?;
            tx.execute_batch(FTS5_DROP_BG_TRIGGERS_DDL)
                .map_err(|e| e.to_string())?;
            tx.execute_batch(FTS5_CREATE_MAIN_TRIGGERS_DDL)
                .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO settings (key, value) VALUES ('fts5_ready_v2', '1')
                 ON CONFLICT(key) DO UPDATE SET value = '1'",
                [],
            )
            .map_err(|e| e.to_string())?;
            tx.execute(
                "INSERT INTO settings (key, value) VALUES ('fts5_cursor_id', '0')
                 ON CONFLICT(key) DO UPDATE SET value = '0'",
                [],
            )
            .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            self.fts_ready.store(true, Ordering::Release);
            Ok(true)
        } else {
            tx.execute(
                "INSERT INTO settings (key, value) VALUES ('fts5_cursor_id', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                rusqlite::params![next.to_string()],
            )
            .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            Ok(false)
        }
    }

    /// Build partial indexes (hidden/trashed/recalled/reactions/mentions) and the
    /// FTS5 v2 `(text, thread_id)` index in the background in 12,000-row batches for large DBs (> 5,000 messages)
    /// with a 15ms pause between batches so UI rendering and new message writes are never blocked.
    pub fn backfill_fts5_background(&self) {
        if self.fts_ready.load(Ordering::Acquire) && self.partial_idx_ready.load(Ordering::Acquire)
        {
            return;
        }
        if self.fts_backfilling.swap(true, Ordering::AcqRel) {
            return;
        }
        let db = self.clone();
        std::thread::Builder::new()
            .name("db-fts5-backfill".to_string())
            .spawn(move || {
                let start_path = db.current_path.lock().ok().and_then(|g| g.clone());
                let start_gen = db.current_db_gen();

                if !db.partial_idx_ready.load(Ordering::Acquire) {
                    let t_idx = std::time::Instant::now();
                    let mut all_ok = true;
                    for ddl in PARTIAL_INDEX_DDLS {
                        let cur_path = db.current_path.lock().ok().and_then(|g| g.clone());
                        if cur_path != start_path || db.current_db_gen() != start_gen {
                            db.fts_backfilling.store(false, Ordering::Release);
                            return;
                        }
                        if let Ok(conn) = db.lock() {
                            if conn.execute(ddl, []).is_err() {
                                all_ok = false;
                            }
                        } else {
                            all_ok = false;
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(15));
                    }
                    if all_ok && let Ok(conn) = db.lock() {
                        let _ = conn.execute(
                            "INSERT INTO settings (key, value) VALUES ('partial_idx_v1', '1')
                             ON CONFLICT(key) DO UPDATE SET value = '1'",
                            [],
                        );
                        let _ = conn.execute(
                            "INSERT INTO settings (key, value) VALUES ('partial_idx_archive_v1', '1')
                             ON CONFLICT(key) DO UPDATE SET value = '1'",
                            [],
                        );
                        db.partial_idx_ready.store(true, Ordering::Release);
                        eprintln!(
                            "[db] Partial indexes ready ({}ms)",
                            t_idx.elapsed().as_millis()
                        );
                    }
                }
                if let Ok(conn) = db.lock() {
                    ensure_archive_partial_index_in_conn(&conn);
                }

                if db.fts_ready.load(Ordering::Acquire) {
                    db.fts_backfilling.store(false, Ordering::Release);
                    return;
                }
                let t0 = std::time::Instant::now();
                const BATCH: i64 = 12_000;
                loop {
                    let cur_path = db.current_path.lock().ok().and_then(|g| g.clone());
                    if cur_path != start_path || db.current_db_gen() != start_gen {
                        db.fts_backfilling.store(false, Ordering::Release);
                        return;
                    }
                    match db.run_fts5_backfill_step(BATCH) {
                        Ok(true) => {
                            eprintln!("[db] FTS5 v2 index ready ({}ms)", t0.elapsed().as_millis());
                            break;
                        }
                        Ok(false) => {
                            std::thread::sleep(std::time::Duration::from_millis(15));
                        }
                        Err(_) => break,
                    }
                }
                db.fts_backfilling.store(false, Ordering::Release);
            })
            .ok();
    }

    /// Silent one-time per-account DB storage optimization (`db_opt_v2`).
    pub fn optimize_storage_if_needed(&self) -> Option<(u64, u64)> {
        let already_done = self
            .lock()
            .ok()
            .and_then(|conn| {
                conn.query_row(
                    "SELECT value FROM settings WHERE key = 'db_opt_v2'",
                    [],
                    |r| r.get::<_, String>(0),
                )
                .ok()
            })
            .map(|v| v == "1")
            .unwrap_or(false);
        if already_done {
            if let Ok(conn) = self.lock()
                && let Ok(db_p) =
                    conn.query_row("PRAGMA database_list", [], |r| r.get::<_, String>(2))
            {
                let wal_sz = std::fs::metadata(format!("{db_p}-wal"))
                    .map(|m| m.len())
                    .unwrap_or(0);
                if wal_sz > 16 * 1024 * 1024 {
                    let _ = conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);");
                }
            }
            return None;
        }

        let db_path_opt: Option<PathBuf> = self.lock().ok().and_then(|conn| {
            conn.query_row("PRAGMA database_list", [], |r| r.get::<_, String>(2))
                .ok()
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
        });
        let measure = |p: &Option<PathBuf>| -> u64 {
            let Some(bp) = p else {
                return 0;
            };
            let main_b = std::fs::metadata(bp).map(|m| m.len()).unwrap_or(0);
            let wal_b = std::fs::metadata(format!("{}-wal", bp.display()))
                .map(|m| m.len())
                .unwrap_or(0);
            main_b.saturating_add(wal_b)
        };
        let before_bytes = measure(&db_path_opt);

        let Ok(conn) = self.lock() else {
            return None;
        };

        let _ = conn.execute_batch(
            "DROP INDEX IF EXISTS idx_messages_thread;
             DROP INDEX IF EXISTS idx_messages_thread_msgid;
             DROP INDEX IF EXISTS idx_messages_thread_climid;
             DROP INDEX IF EXISTS idx_messages_msgid_only;
             DROP INDEX IF EXISTS idx_messages_climid_only;
             DROP INDEX IF EXISTS idx_messages_thread_type_ts;
             CREATE INDEX IF NOT EXISTS idx_messages_msgid_only ON messages(msg_id) WHERE msg_id IS NOT NULL;
             CREATE INDEX IF NOT EXISTS idx_messages_climid_only ON messages(cli_msg_id) WHERE cli_msg_id IS NOT NULL;
             CREATE INDEX IF NOT EXISTS idx_messages_thread_type_ts ON messages(thread_id, msg_type, ts DESC) WHERE msg_type IS NOT NULL;",
        );

        let mut last_id: i64 = 0;
        loop {
            let batch: Vec<(i64, String)> = conn
                .prepare(
                    "SELECT id, content FROM messages
                     WHERE id > ?1
                       AND content LIKE '%propertyExt%'
                       AND content NOT LIKE '%mentions%'
                       AND content NOT LIKE '%decorInfo%'
                     ORDER BY id ASC LIMIT 20000",
                )
                .and_then(|mut s| {
                    let it = s.query_map(rusqlite::params![last_id], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
                    })?;
                    Ok(it.flatten().collect())
                })
                .unwrap_or_default();
            if batch.is_empty() {
                break;
            }
            if let Some((lid, _)) = batch.last() {
                last_id = *lid;
            }
            let _ = conn.execute_batch("BEGIN IMMEDIATE");
            if let Ok(mut upd) =
                conn.prepare_cached("UPDATE messages SET content = ?1 WHERE id = ?2")
            {
                for (id, raw) in batch {
                    let compact = compact_message_content(&raw);
                    if compact != raw {
                        let _ = upd.execute(rusqlite::params![compact, id]);
                    }
                }
            }
            let _ = conn.execute_batch("COMMIT");
        }

        let _ = conn.execute(
            "INSERT OR REPLACE INTO settings (key, value) VALUES ('db_opt_v2', '1')",
            [],
        );
        let _ = conn.execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE); PRAGMA optimize;");
        drop(conn);

        let after_bytes = measure(&db_path_opt);
        Some((before_bytes, after_bytes))
    }
}

/// Deduplicate by `(thread_id, msg_id)` AND `(thread_id, cli_msg_id)`:
/// keep the richest row, merge `reactions` / `msg_id` / `cli_msg_id` / `content` / `text`,
/// and delete duplicate rows. Skips empty or `"0"` IDs.
pub(crate) fn cleanup_duplicate_messages(conn: &rusqlite::Connection) {
    let _ = conn.execute_batch(
        "UPDATE messages SET
            reactions = COALESCE(reactions, (
                SELECT m2.reactions FROM messages m2
                WHERE m2.thread_id = messages.thread_id AND m2.msg_id = messages.msg_id
                  AND m2.reactions IS NOT NULL AND m2.reactions != '{}'
                LIMIT 1)),
            cli_msg_id = COALESCE(NULLIF(cli_msg_id, ''), (
                SELECT m2.cli_msg_id FROM messages m2
                WHERE m2.thread_id = messages.thread_id AND m2.msg_id = messages.msg_id
                  AND m2.cli_msg_id IS NOT NULL AND m2.cli_msg_id != '' AND m2.cli_msg_id != '0'
                LIMIT 1)),
            content = COALESCE((
                SELECT m2.content FROM messages m2
                WHERE m2.thread_id = messages.thread_id AND m2.msg_id = messages.msg_id
                  AND m2.content IS NOT NULL AND m2.content != ''
                ORDER BY length(m2.content) DESC
                LIMIT 1), content)
         WHERE msg_id IS NOT NULL AND msg_id != '' AND msg_id != '0'
           AND (thread_id, msg_id) IN (
               SELECT thread_id, msg_id FROM messages
               WHERE msg_id IS NOT NULL AND msg_id != '' AND msg_id != '0'
               GROUP BY thread_id, msg_id HAVING COUNT(*) > 1
           );
         DELETE FROM messages WHERE msg_id IS NOT NULL AND msg_id != '' AND msg_id != '0'
           AND id NOT IN (
               SELECT MAX(id) FROM messages
               WHERE msg_id IS NOT NULL AND msg_id != '' AND msg_id != '0'
               GROUP BY thread_id, msg_id
           );",
    );

    let dup_groups: Vec<(String, String)> = {
        let Ok(mut stmt) = conn.prepare(
            "SELECT thread_id, cli_msg_id FROM messages
             WHERE cli_msg_id IS NOT NULL AND cli_msg_id != '' AND cli_msg_id != '0'
             GROUP BY thread_id, cli_msg_id
             HAVING COUNT(*) > 1",
        ) else {
            return;
        };
        let Ok(rows) = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        else {
            return;
        };
        rows.flatten().collect()
    };
    if dup_groups.is_empty() {
        return;
    }
    for (tid, cid) in dup_groups {
        struct DupRow {
            id: i64,
            msg_id: String,
            text: String,
            msg_type: String,
            content: String,
            reactions: Option<String>,
            direction: String,
            sender_uid: String,
        }
        let rows: Vec<DupRow> = {
            let Ok(mut stmt) = conn.prepare(
                "SELECT id, COALESCE(msg_id,''), COALESCE(text,''), COALESCE(msg_type,''),
                        COALESCE(content,''), reactions, COALESCE(direction,''), COALESCE(sender_uid,'')
                 FROM messages
                 WHERE thread_id = ?1 AND cli_msg_id = ?2
                 ORDER BY id ASC",
            ) else {
                continue;
            };
            let Ok(iter) = stmt.query_map(rusqlite::params![tid, cid], |r| {
                Ok(DupRow {
                    id: r.get(0)?,
                    msg_id: r.get(1)?,
                    text: r.get(2)?,
                    msg_type: r.get(3)?,
                    content: r.get(4)?,
                    reactions: r.get(5)?,
                    direction: r.get(6)?,
                    sender_uid: r.get(7)?,
                })
            }) else {
                continue;
            };
            iter.flatten().collect()
        };
        if rows.len() <= 1 {
            continue;
        }
        let mut clusters: Vec<Vec<usize>> = Vec::new();
        for (idx, row) in rows.iter().enumerate() {
            let r_mid = valid_msg_id(Some(&row.msg_id));
            let matched = clusters.iter().position(|cluster| {
                cluster.iter().all(|&other_idx| {
                    let other = &rows[other_idx];
                    let dir_ok = row.direction.is_empty()
                        || other.direction.is_empty()
                        || row.direction == other.direction;
                    let suid_ok = row.sender_uid.is_empty()
                        || other.sender_uid.is_empty()
                        || row.sender_uid == other.sender_uid;
                    let o_mid = valid_msg_id(Some(&other.msg_id));
                    let mid_ok = r_mid.is_none() || o_mid.is_none() || r_mid == o_mid;
                    dir_ok && suid_ok && mid_ok
                })
            });
            if let Some(c_idx) = matched {
                clusters[c_idx].push(idx);
            } else {
                clusters.push(vec![idx]);
            }
        }
        for cluster in clusters {
            if cluster.len() <= 1 {
                continue;
            }
            let keeper_pos = cluster
                .iter()
                .copied()
                .max_by_key(|&i| {
                    let row = &rows[i];
                    let has_mid = u8::from(valid_msg_id(Some(&row.msg_id)).is_some());
                    let real_text = u8::from(!is_generic_media_label(&row.text));
                    (has_mid, real_text, row.content.len(), row.id)
                })
                .unwrap_or(cluster[cluster.len() - 1]);
            let keeper_id = rows[keeper_pos].id;
            let mut best_mid = valid_msg_id(Some(&rows[keeper_pos].msg_id)).map(str::to_string);
            let mut best_text = rows[keeper_pos].text.clone();
            let mut best_mtype = rows[keeper_pos].msg_type.clone();
            let mut best_content = rows[keeper_pos].content.clone();
            let mut best_reactions = rows[keeper_pos]
                .reactions
                .clone()
                .filter(|r| !r.trim().is_empty() && r.trim() != "{}");

            for &i in &cluster {
                if i == keeper_pos {
                    continue;
                }
                let row = &rows[i];
                if best_mid.is_none() {
                    best_mid = valid_msg_id(Some(&row.msg_id)).map(str::to_string);
                }
                if (is_generic_media_label(&best_text) && !is_generic_media_label(&row.text))
                    || (!is_generic_media_label(&row.text) && row.text.len() > best_text.len())
                {
                    best_text = row.text.clone();
                }
                if best_mtype.trim().is_empty() && !row.msg_type.trim().is_empty() {
                    best_mtype = row.msg_type.clone();
                }
                best_content = Db::merge_message_content(&best_content, &row.content);
                if best_reactions.is_none() {
                    best_reactions = row
                        .reactions
                        .clone()
                        .filter(|r| !r.trim().is_empty() && r.trim() != "{}");
                }
            }
            let _ = conn.execute(
                "UPDATE messages
                 SET msg_id = COALESCE(?1, msg_id),
                     text = ?2,
                     msg_type = ?3,
                     content = ?4,
                     reactions = COALESCE(?5, reactions)
                 WHERE id = ?6 AND thread_id = ?7",
                rusqlite::params![
                    best_mid,
                    best_text,
                    best_mtype,
                    best_content,
                    best_reactions,
                    keeper_id,
                    &tid,
                ],
            );
            for &i in &cluster {
                if i != keeper_pos {
                    let _ = conn.execute(
                        "DELETE FROM messages WHERE id = ?1 AND thread_id = ?2",
                        rusqlite::params![rows[i].id, &tid],
                    );
                }
            }
        }
    }
}

pub(crate) fn cleanup_delete_notices(conn: &rusqlite::Connection) {
    let notices: Vec<(i64, String, String)> = {
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, thread_id, COALESCE(content, '') FROM messages WHERE msg_type = 'chat.delete'",
        ) else {
            return;
        };
        let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        }) else {
            return;
        };
        rows.flatten().collect()
    };
    if notices.is_empty() {
        return;
    }
    let mut touched = std::collections::HashSet::new();
    for (row_id, tid, content) in notices {
        let mut tombstones = Vec::new();
        let ids: Vec<String> = deleted_ids_from_content(&content)
            .into_iter()
            .take(MAX_IDS_PER_NOTICE)
            .collect();
        for target_rowid in find_message_rowids_in_thread_by_ids(conn, &tid, &ids) {
            if target_rowid != row_id {
                let _ = conn.execute(
                    "DELETE FROM messages WHERE id = ?1 AND thread_id = ?2",
                    rusqlite::params![target_rowid, &tid],
                );
            }
        }
        for id in ids {
            if let Some(tk) = thread_tombstone_key(&tid, &id) {
                tombstones.push(tk);
            }
        }
        let _ = record_deleted_tombstones_scoped_in_conn(conn, &tid, &tombstones, true);
        let _ = conn.execute(
            "DELETE FROM messages WHERE id = ?1 AND thread_id = ?2",
            rusqlite::params![row_id, &tid],
        );
        touched.insert(tid);
    }
    for tid in touched {
        refresh_conversation_last_in_conn(conn, &tid);
    }
}

pub(crate) fn prune_empty_synced_conversations_in_conn(conn: &rusqlite::Connection) -> usize {
    conn.execute(
        "DELETE FROM conversations
         WHERE trim(last_text) = ''
           AND pinned = 0
           AND hidden = 0
           AND muted = 0
           AND conv_type != 'cloud'
           AND NOT EXISTS (SELECT 1 FROM messages m WHERE m.thread_id = conversations.id)",
        [],
    )
    .unwrap_or(0)
}

pub(crate) fn repair_synced_message_labels_in_conn(conn: &rusqlite::Connection) -> usize {
    let mut n = 0usize;
    n += conn
        .execute(
            "UPDATE messages SET text = '[Video]'
             WHERE msg_type IN ('chat.video.msg', 'chat.video')
               AND (text IS NULL OR trim(text) = '' OR text = '[Tin nhắn]')",
            [],
        )
        .unwrap_or(0);
    n += conn
        .execute(
            "UPDATE messages SET text = '[Hình vẽ]'
             WHERE msg_type = 'chat.doodle'
               AND (text IS NULL OR trim(text) = '' OR text = '[Tin nhắn]')",
            [],
        )
        .unwrap_or(0);
    n += conn
        .execute(
            "UPDATE messages SET text = '[Liên kết]'
             WHERE msg_type = 'chat.recommended'
               AND text = '[Cuộc gọi]'
               AND content LIKE '%recommened.link%'",
            [],
        )
        .unwrap_or(0);
    n += conn
        .execute(
            "UPDATE messages SET text = '[Danh thiếp]'
             WHERE msg_type IN ('chat.recommended', 'chat.contact', 'chat.vcard')
               AND (text = '[Cuộc gọi]' OR (text LIKE '{%' AND (text LIKE '%qrCodeUrl%' OR text LIKE '%\"phone\"%')))
               AND (content LIKE '%recommened.user%' OR content LIKE '%recommend.user%' OR msg_type IN ('chat.contact', 'chat.vcard'))",
            [],
        )
        .unwrap_or(0);
    n += conn
        .execute(
            "UPDATE conversations SET last_text = '[Danh thiếp]'
             WHERE last_text LIKE '{%' AND last_text LIKE '%qrCodeUrl%'",
            [],
        )
        .unwrap_or(0);
    let _ = conn.execute(
        "UPDATE conversations SET last_text = '[Video]'
         WHERE last_msg_type IN ('chat.video.msg', 'chat.video')
           AND (trim(last_text) = '' OR last_text = '[Tin nhắn]')",
        [],
    );
    let _ = conn.execute(
        "UPDATE conversations SET last_text = '[Hình vẽ]'
         WHERE last_msg_type = 'chat.doodle'
           AND (trim(last_text) = '' OR last_text = '[Tin nhắn]')",
        [],
    );
    let _ = conn.execute(
        "UPDATE conversations SET last_text = '[Sticker]'
         WHERE last_msg_type = 'chat.sticker' AND trim(last_text) = ''",
        [],
    );
    // Repair raw Signal v3 E2EE ciphertext previews already cached in conversations.last_text.
    let e2ee_conv_ids: Vec<String> = conn
        .prepare(
            "SELECT id, last_text FROM conversations
             WHERE length(trim(last_text)) >= 48
               AND instr(trim(last_text), ' ') = 0",
        )
        .ok()
        .and_then(|mut st| {
            let rows = st
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .ok()?;
            Some(
                rows.flatten()
                    .filter(|(_, txt)| zalo_content::text::is_e2ee_ciphertext(txt))
                    .map(|(id, _)| id)
                    .collect(),
            )
        })
        .unwrap_or_default();
    if let Ok(mut upd) = conn.prepare("UPDATE conversations SET last_text = ?1 WHERE id = ?2") {
        for cid in e2ee_conv_ids {
            n += upd
                .execute(rusqlite::params![
                    zalo_content::text::E2EE_PLACEHOLDER_VI,
                    cid
                ])
                .unwrap_or(0);
        }
    }
    // Upgrade bracketed or JSON sticker payloads misclassified as `webchat` so they render as stickers.
    n += conn
        .execute(
            "UPDATE messages SET msg_type = 'chat.sticker'
             WHERE (msg_type = '' OR msg_type = 'webchat')
               AND (
                   (trim(content) LIKE '[^%,%^]' AND length(trim(content)) <= 40)
                   OR (
                       content LIKE '%\"catId\"%'
                       AND (content LIKE '%\"id\"%' OR content LIKE '%\"stickerId\"%')
                       AND (trim(text) = '' OR trim(text) = '[Sticker]')
                   )
               )",
            [],
        )
        .unwrap_or(0);
    let _ = conn.execute(
        "UPDATE conversations
         SET last_text = (
             SELECT m.text FROM messages m
             WHERE m.thread_id = conversations.id
               AND m.msg_type = 'chat.recommended'
             ORDER BY m.ts DESC, m.id DESC LIMIT 1
         )
         WHERE last_msg_type = 'chat.recommended'
           AND last_text = '[Cuộc gọi]'
           AND EXISTS (
               SELECT 1 FROM messages m
               WHERE m.thread_id = conversations.id
                 AND m.msg_type = 'chat.recommended'
                 AND m.text IN ('[Liên kết]', '[Danh thiếp]')
                 AND m.ts = conversations.last_ts
           )",
        [],
    );
    n
}

pub(crate) fn cleanup_recalled_notices(conn: &rusqlite::Connection) {
    let notices: Vec<(i64, String, String, String, String)> = {
        let Ok(mut stmt) = conn.prepare(
            "SELECT id, thread_id, COALESCE(content, ''), COALESCE(direction, ''), COALESCE(sender_uid, '')
             FROM messages
             WHERE msg_type = 'chat.undo' AND text != 'Tin nhắn đã được thu hồi'",
        ) else {
            return;
        };
        let Ok(rows) = stmt.query_map([], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        }) else {
            return;
        };
        rows.flatten().collect()
    };
    let mut touched = std::collections::HashSet::new();
    for (row_id, tid, content, notice_dir, notice_suid) in notices {
        touched.insert(tid.clone());
        let ids: Vec<String> = recalled_ids_from_content(&content)
            .into_iter()
            .take(MAX_IDS_PER_NOTICE)
            .collect();
        if !ids.is_empty() {
            let mut matched_other = false;
            for cand_rowid in find_message_rowids_in_thread_by_ids(conn, &tid, &ids) {
                if cand_rowid == row_id {
                    continue;
                }
                let Ok((orig_type, orig_text, orig_content, orig_dir, orig_suid)) = conn.query_row(
                    "SELECT COALESCE(msg_type, ''), COALESCE(text, ''), COALESCE(content, ''),
                            COALESCE(direction, ''), COALESCE(sender_uid, '')
                     FROM messages WHERE id = ?1 AND thread_id = ?2",
                    rusqlite::params![cand_rowid, &tid],
                    |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                        ))
                    },
                ) else {
                    continue;
                };
                if orig_type == "chat.delete" {
                    continue;
                }
                if !notice_dir.is_empty() && !orig_dir.is_empty() && notice_dir != orig_dir {
                    continue;
                }
                if !notice_suid.is_empty() && !orig_suid.is_empty() && notice_suid != orig_suid {
                    continue;
                }
                if orig_type == "chat.undo" || orig_type == "recall" {
                    matched_other = true;
                    continue;
                }
                let backup = build_recalled_content(&orig_type, &orig_text, &orig_content);
                if let Ok(n) = conn.execute(
                    "UPDATE messages
                     SET msg_type = 'chat.undo',
                         text = 'Tin nhắn đã được thu hồi',
                         content = ?1,
                         reactions = NULL
                     WHERE id = ?2 AND thread_id = ?3",
                    rusqlite::params![backup, cand_rowid, &tid],
                ) && n > 0
                {
                    matched_other = true;
                }
            }
            if matched_other {
                let _ = conn.execute(
                    "DELETE FROM messages WHERE id = ?1 AND thread_id = ?2",
                    rusqlite::params![row_id, &tid],
                );
                continue;
            }
        }
        let _ = conn.execute(
            "UPDATE messages
             SET text = 'Tin nhắn đã được thu hồi',
                 content = '{\"recalled\":true}',
                 reactions = NULL
             WHERE id = ?1 AND thread_id = ?2",
            rusqlite::params![row_id, &tid],
        );
    }
    let _ = conn.execute(
        "DELETE FROM messages
         WHERE msg_type = 'chat.undo'
           AND COALESCE(content, '') = '{\"recalled\":true}'
           AND EXISTS (
               SELECT 1 FROM messages orig
               WHERE orig.id != messages.id
                 AND orig.thread_id = messages.thread_id
                 AND orig.direction = messages.direction
                 AND orig.msg_type = 'chat.undo'
                 AND orig.content LIKE '%\"orig_text\"%'
                 AND messages.ts >= orig.ts
                 AND (messages.ts - orig.ts) <= 60000
           )",
        [],
    );
    for tid in touched {
        refresh_conversation_last_in_conn(conn, &tid);
    }
}
