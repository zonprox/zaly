//! Offline Sync-v2 gap tracking (`sync_gaps`) and failed partition checkpoints (`sync_failed_partitions`).

use super::now_seconds;
use crate::sqlite::Db;

/// Merge adjacent or overlapping offline gaps within 5 minutes (epoch ms).
const MERGE_GAP_WINDOW_MS: i64 = 5 * 60 * 1000;
const MAX_SYNC_GAP_ROWS: usize = 256;

impl Db {
    /// Record an offline WS gap `[from_ts, to_ts]` (epoch ms) and merge overlapping or
    /// adjacent intervals within 5 minutes inside a single writer transaction.
    pub fn record_and_merge_sync_gap(&self, from_ts: i64, to_ts: i64) {
        let start = from_ts.min(to_ts).max(0);
        let end = from_ts.max(to_ts);
        if end <= 0 {
            return;
        }
        let Ok(mut conn) = self.lock() else {
            return;
        };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return;
        };

        let mut intervals: Vec<(i64, i64)> = tx
            .prepare_cached("SELECT from_ts, to_ts FROM sync_gaps ORDER BY from_ts ASC, to_ts ASC")
            .ok()
            .and_then(|mut st| {
                st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
                    .ok()
                    .map(|rows| rows.flatten().collect())
            })
            .unwrap_or_default();

        intervals.push((start, end));
        intervals.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

        let mut merged: Vec<(i64, i64)> = Vec::with_capacity(intervals.len());
        for (s, e) in intervals {
            if e <= 0 {
                continue;
            }
            let s = s.max(0);
            if let Some(last) = merged.last_mut()
                && s <= last.1.saturating_add(MERGE_GAP_WINDOW_MS)
            {
                last.1 = last.1.max(e);
            } else {
                merged.push((s, e));
            }
        }
        if merged.len() > MAX_SYNC_GAP_ROWS {
            let drain_count = merged.len() - MAX_SYNC_GAP_ROWS;
            merged.drain(0..drain_count);
        }

        if tx.execute("DELETE FROM sync_gaps", []).is_ok() {
            if let Ok(mut ins) =
                tx.prepare_cached("INSERT INTO sync_gaps (from_ts, to_ts) VALUES (?1, ?2)")
            {
                for (s, e) in merged {
                    let _ = ins.execute(rusqlite::params![s, e]);
                }
            }
            let _ = tx.commit();
        }
    }

    /// Return all persisted offline sync gaps `(from_ts, to_ts)` ordered chronologically.
    pub fn get_sync_gaps(&self) -> Vec<(i64, i64)> {
        self.with_read(|conn| {
            let Ok(mut st) = conn.prepare_cached(
                "SELECT from_ts, to_ts FROM sync_gaps ORDER BY from_ts ASC, to_ts ASC",
            ) else {
                return Vec::new();
            };
            st.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
                .ok()
                .map(|rows| rows.flatten().collect())
                .unwrap_or_default()
        })
        .unwrap_or_default()
    }

    /// Clear all persisted offline sync gaps after incremental recovery succeeds.
    pub fn clear_sync_gaps(&self) {
        if let Ok(conn) = self.lock() {
            let _ = conn.execute("DELETE FROM sync_gaps", []);
        }
    }

    /// Record or update a failed Sync-v2 partition checkpoint and increment `retries`.
    pub fn upsert_sync_failed_partition(&self, partition_key: &str, from_ts: i64, err_code: i64) {
        let key = partition_key.trim();
        if key.is_empty() {
            return;
        }
        let Ok(conn) = self.lock() else {
            return;
        };
        let now = now_seconds();
        let clean_from = from_ts.max(0);
        let _ = conn.execute(
            "INSERT INTO sync_failed_partitions (partition_key, from_ts, err_code, retries, updated_at)
             VALUES (?1, ?2, ?3, 1, ?4)
             ON CONFLICT(partition_key) DO UPDATE SET
                 from_ts = CASE
                     WHEN excluded.from_ts > 0 AND (sync_failed_partitions.from_ts = 0 OR excluded.from_ts < sync_failed_partitions.from_ts)
                     THEN excluded.from_ts
                     ELSE sync_failed_partitions.from_ts END,
                 err_code = excluded.err_code,
                 retries = sync_failed_partitions.retries + 1,
                 updated_at = excluded.updated_at",
            rusqlite::params![key, clean_from, err_code, now],
        );
    }

    /// Return all persisted failed partitions as `(partition_key, from_ts, err_code, retries)`.
    pub fn get_sync_failed_partitions(&self) -> Vec<(String, i64, i64, i64)> {
        self.with_read(|conn| {
            let Ok(mut st) = conn.prepare_cached(
                "SELECT partition_key, from_ts, err_code, retries
                 FROM sync_failed_partitions
                 ORDER BY updated_at ASC, partition_key ASC",
            ) else {
                return Vec::new();
            };
            st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            })
            .ok()
            .map(|rows| rows.flatten().collect())
            .unwrap_or_default()
        })
        .unwrap_or_default()
    }

    /// Remove a single failed partition checkpoint after successful decode/persist.
    pub fn clear_sync_failed_partition(&self, partition_key: &str) {
        let key = partition_key.trim();
        if key.is_empty() {
            return;
        }
        if let Ok(conn) = self.lock() {
            let _ = conn.execute(
                "DELETE FROM sync_failed_partitions WHERE partition_key = ?1",
                rusqlite::params![key],
            );
        }
    }

    /// Remove all failed partition checkpoints.
    pub fn clear_all_sync_failed_partitions(&self) {
        if let Ok(conn) = self.lock() {
            let _ = conn.execute("DELETE FROM sync_failed_partitions", []);
        }
    }
}
