//! Account settings (`settings` table), group registry, and wipe operations.

use std::collections::HashSet;

use crate::sqlite::Db;

impl Db {
    /// Read a key-value pair from the `settings` table.
    pub fn setting(&self, key: &str) -> Option<String> {
        self.with_read(|conn| {
            conn.prepare_cached("SELECT value FROM settings WHERE key = ?1")
                .and_then(|mut st| st.query_row(rusqlite::params![key], |r| r.get(0)))
                .ok()
        })
        .ok()
        .flatten()
    }

    /// Write a key-value pair into the `settings` table.
    pub fn set_setting(&self, key: &str, value: &str) {
        if let Ok(conn) = self.lock() {
            let _ = conn.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                rusqlite::params![key, value],
            );
        }
    }

    fn oa_consumed_setting_key(key: &str) -> Option<String> {
        let trimmed = key.trim();
        if trimmed.is_empty() {
            return None;
        }
        if trimmed.starts_with("oa_consumed:") {
            Some(trimmed.to_string())
        } else {
            Some(format!("oa_consumed:{trimmed}"))
        }
    }

    /// Check whether an interactive OA action button has already been consumed.
    pub fn is_oa_action_consumed(&self, key: &str) -> bool {
        let Some(k) = Self::oa_consumed_setting_key(key) else {
            return false;
        };
        self.setting(&k).as_deref() == Some("1")
    }

    /// Mark an interactive OA action button as consumed in `settings` (cleared on `wipe_all`).
    pub fn mark_oa_action_consumed(&self, key: &str) {
        if let Some(k) = Self::oa_consumed_setting_key(key) {
            self.set_setting(&k, "1");
        }
    }

    /// Known group ID list — Zalo group IDs can also be all-numeric, so
    /// they cannot be inferred from ID shape alone.
    pub fn group_ids(&self) -> HashSet<String> {
        self.setting("group_ids")
            .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
            .unwrap_or_default()
            .into_iter()
            .collect()
    }

    pub fn save_group_ids(&self, ids: &[String]) {
        if let Ok(s) = serde_json::to_string(ids) {
            self.set_setting("group_ids", &s);
        }
    }

    /// Merge additional group IDs (additive, preserving the existing registry) inside a single transaction.
    pub fn merge_group_ids(&self, ids: &[String]) {
        if ids.is_empty() {
            return;
        }
        let Ok(mut conn) = self.lock() else {
            return;
        };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return;
        };
        let mut merged: Vec<String> = tx
            .query_row(
                "SELECT value FROM settings WHERE key = 'group_ids'",
                [],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
            .unwrap_or_default();
        let mut changed = false;
        for id in ids {
            let id = id.trim();
            if id.is_empty() || id == "0" || merged.iter().any(|x| x == id) {
                continue;
            }
            merged.push(id.to_string());
            changed = true;
        }
        if changed && let Ok(s) = serde_json::to_string(&merged) {
            merged.sort();
            if let Ok(s_sorted) = serde_json::to_string(&merged) {
                let _ = tx.execute(
                    "INSERT INTO settings (key, value) VALUES ('group_ids', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    rusqlite::params![s_sorted],
                );
            } else {
                let _ = tx.execute(
                    "INSERT INTO settings (key, value) VALUES ('group_ids', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    rusqlite::params![s],
                );
            }
        }
        let _ = tx.commit();
    }

    /// Remove a single group ID from the `group_ids` registry inside a writer transaction.
    pub fn remove_group_id(&self, id: &str) {
        let tid = id.trim();
        if tid.is_empty() {
            return;
        }
        let Ok(mut conn) = self.lock() else {
            return;
        };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return;
        };
        let mut ids: Vec<String> = tx
            .query_row(
                "SELECT value FROM settings WHERE key = 'group_ids'",
                [],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
            .unwrap_or_default();
        let before = ids.len();
        ids.retain(|x| x.trim() != tid);
        if ids.len() != before
            && let Ok(s) = serde_json::to_string(&ids)
        {
            let _ = tx.execute(
                "INSERT INTO settings (key, value) VALUES ('group_ids', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                rusqlite::params![s],
            );
        }
        let _ = tx.commit();
    }

    /// Clean up 32-char uppercase+digit `globalId` values that slipped into `group_ids` or
    /// `conversations` in an older sync version, atomically within a single writer transaction.
    pub fn prune_stale_global_id_groups(&self) {
        let is_gid = |s: &str| {
            s.len() == 32
                && s.chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                && s.chars().any(|c| c.is_ascii_uppercase())
        };
        let Ok(mut conn) = self.lock() else { return };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return;
        };
        let cur: Vec<String> = tx
            .query_row(
                "SELECT value FROM settings WHERE key = 'group_ids'",
                [],
                |r| r.get::<_, String>(0),
            )
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
            .unwrap_or_default();
        let mut cleaned: Vec<String> = cur.iter().filter(|id| !is_gid(id)).cloned().collect();
        if cleaned.len() != cur.len() {
            cleaned.sort();
            if let Ok(s) = serde_json::to_string(&cleaned) {
                let _ = tx.execute(
                    "INSERT INTO settings (key, value) VALUES ('group_ids', ?1)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    rusqlite::params![s],
                );
            }
        }
        let convs: Vec<(String, String, i64)> = tx
            .prepare("SELECT id, conv_type, member_count FROM conversations")
            .ok()
            .and_then(|mut st| {
                st.query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                        r.get::<_, Option<i64>>(2)?.unwrap_or(0),
                    ))
                })
                .ok()
                .map(|rows| rows.flatten().collect())
            })
            .unwrap_or_default();
        for (id, ctype, mcount) in convs {
            if !is_gid(&id) {
                continue;
            }
            let msg_cnt: i64 = tx
                .query_row(
                    "SELECT COUNT(*) FROM messages WHERE thread_id = ?1",
                    rusqlite::params![&id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if msg_cnt == 0 {
                let _ = tx.execute(
                    "DELETE FROM conversations WHERE id = ?1",
                    rusqlite::params![&id],
                );
            } else if ctype == "group" && mcount <= 0 {
                let _ = tx.execute(
                    "UPDATE conversations SET conv_type = 'unknown' WHERE id = ?1",
                    rusqlite::params![&id],
                );
            }
        }
        let _ = tx.commit();
    }

    /// Delete all messages while preserving login/settings and conversation identities/flags,
    /// propagating errors and truncating the WAL file.
    pub fn wipe_messages(&self) -> Result<(), String> {
        let mut conn = self.lock()?;
        let _rg = self
            .read_conn
            .lock()
            .map_err(|e| format!("db read lock: {e}"))?;
        let _sg = self
            .search_conn
            .lock()
            .map_err(|e| format!("db search lock: {e}"))?;
        self.search_gen
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);

        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM messages", [])
            .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO messages_fts(messages_fts) VALUES('delete-all')",
            [],
        )
        .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM sqlite_sequence WHERE name='messages'", [])
            .map_err(|e| e.to_string())?;
        tx.execute(
            "UPDATE conversations SET last_text='', last_msg_type='', last_msg_id='',
                last_cli_msg_id='', last_ts=0, unread=0",
            [],
        )
        .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;

        conn.execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")
            .map_err(|e| e.to_string())?;
        if let Ok(mut tg) = self.trashed_or_hidden_ids.lock() {
            tg.clear();
        }
        Ok(())
    }

    /// Wipe all per-account data across every table and in-memory cache set,
    /// propagating all errors and truncating the WAL file.
    pub fn wipe_all(&self) -> Result<(), String> {
        let mut conn = self.lock()?;
        let _rg = self
            .read_conn
            .lock()
            .map_err(|e| format!("db read lock: {e}"))?;
        let _sg = self
            .search_conn
            .lock()
            .map_err(|e| format!("db search lock: {e}"))?;
        self.search_gen
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);

        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| e.to_string())?;
        tx.execute("DELETE FROM messages", [])
            .map_err(|e| e.to_string())?;
        tx.execute(
            "INSERT INTO messages_fts(messages_fts) VALUES('delete-all')",
            [],
        )
        .map_err(|e| e.to_string())?;
        for table in [
            "settings",
            "conversations",
            "conv_msg_status",
            "user_names",
            "local_todos",
            "sync_watermarks",
            "sync_gaps",
            "sync_failed_partitions",
            "reaction_actions",
            "local_files",
            "deleted_tombstones",
            "deleted_threads",
            "thread_drafts",
            "saved_albums",
        ] {
            tx.execute(&format!("DELETE FROM {table}"), [])
                .map_err(|e| e.to_string())?;
        }
        tx.execute("DELETE FROM sqlite_sequence WHERE name='messages'", [])
            .map_err(|e| e.to_string())?;
        tx.commit().map_err(|e| e.to_string())?;

        conn.execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")
            .map_err(|e| e.to_string())?;
        if let Ok(mut dg) = self.deleted_ids.lock() {
            dg.clear();
        }
        if let Ok(mut tg) = self.trashed_or_hidden_ids.lock() {
            tg.clear();
        }
        Ok(())
    }
}
