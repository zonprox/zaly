//! Account-scoped local file/media cache index (`local_files` table).

use std::path::Path;

use zalo_domain::error::{DomainError, DomainResult};
use zalo_domain::model::LocalFileRow;

use crate::sqlite::Db;

impl Db {
    /// Insert or update index entry for a file/media saved in the account's local store (`local_files`).
    pub fn upsert_local_file(&self, row: &LocalFileRow) {
        let Ok(conn) = self.lock() else {
            return;
        };
        let _ = conn.execute(
            "INSERT INTO local_files (file_key, thread_id, msg_id, kind, file_name, local_path, size_bytes, downloaded_at, last_accessed_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(file_key) DO UPDATE SET
                 thread_id = CASE WHEN excluded.thread_id != '' THEN excluded.thread_id ELSE local_files.thread_id END,
                 msg_id = CASE WHEN excluded.msg_id != '' THEN excluded.msg_id ELSE local_files.msg_id END,
                 kind = excluded.kind,
                 file_name = excluded.file_name,
                 local_path = excluded.local_path,
                 size_bytes = excluded.size_bytes,
                 last_accessed_at = excluded.last_accessed_at",
            rusqlite::params![
                row.file_key,
                row.thread_id,
                row.msg_id,
                row.kind,
                row.file_name,
                row.local_path,
                row.size_bytes as i64,
                row.downloaded_at,
                row.last_accessed_at,
            ],
        );
    }

    /// Read-only lookup (`with_read`, zero writes per read) of a local file record by `file_key`.
    pub fn lookup_local_file(&self, file_key: &str) -> Option<LocalFileRow> {
        if file_key.trim().is_empty() {
            return None;
        }
        let row = self
            .with_read(|conn| {
                conn.prepare_cached(
                    "SELECT file_key, thread_id, msg_id, kind, file_name, local_path, size_bytes, downloaded_at, last_accessed_at
                     FROM local_files WHERE file_key = ?1",
                )
                .and_then(|mut st| {
                    st.query_row(rusqlite::params![file_key], |r| {
                        Ok(LocalFileRow {
                            file_key: r.get(0)?,
                            thread_id: r.get(1)?,
                            msg_id: r.get(2)?,
                            kind: r.get(3)?,
                            file_name: r.get(4)?,
                            local_path: r.get(5)?,
                            size_bytes: r.get::<_, i64>(6)?.max(0) as u64,
                            downloaded_at: r.get(7)?,
                            last_accessed_at: r.get(8)?,
                        })
                    })
                })
                .ok()
            })
            .ok()
            .flatten()?;
        if !row.local_path.is_empty() && Path::new(&row.local_path).is_file() {
            Some(row)
        } else {
            None
        }
    }

    /// List all local files for the current account (for storage stats, read via `read_conn`).
    pub fn list_local_files(&self) -> Vec<LocalFileRow> {
        self.with_read(|conn| {
            let Ok(mut stmt) = conn.prepare_cached(
                "SELECT file_key, thread_id, msg_id, kind, file_name, local_path, size_bytes, downloaded_at, last_accessed_at
                 FROM local_files ORDER BY downloaded_at DESC",
            ) else {
                return Vec::new();
            };
            let Ok(rows) = stmt.query_map([], |r| {
                Ok(LocalFileRow {
                    file_key: r.get(0)?,
                    thread_id: r.get(1)?,
                    msg_id: r.get(2)?,
                    kind: r.get(3)?,
                    file_name: r.get(4)?,
                    local_path: r.get(5)?,
                    size_bytes: r.get::<_, i64>(6)?.max(0) as u64,
                    downloaded_at: r.get(7)?,
                    last_accessed_at: r.get(8)?,
                })
            }) else {
                return Vec::new();
            };
            rows.flatten().collect()
        })
        .unwrap_or_default()
    }

    /// Delete local file index entries by thread list + scope (`None` = all,
    /// `Some("images")` = images/videos, `Some("files")` = files), wrapped in one `Immediate`
    /// transaction and propagating every SQLite error.
    pub fn try_delete_local_files_for_threads(
        &self,
        thread_ids: &[String],
        kind_filter: Option<&str>,
        only_under_dir: Option<&Path>,
    ) -> DomainResult<Vec<(String, u64)>> {
        if thread_ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut conn = self.lock().map_err(DomainError::Storage)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let mut out = Vec::new();
        let query = match kind_filter {
            Some("images") => {
                "SELECT file_key, local_path, size_bytes FROM local_files WHERE thread_id = ?1 AND kind IN ('image','video')"
            }
            Some("files") => {
                "SELECT file_key, local_path, size_bytes FROM local_files WHERE thread_id = ?1 AND kind NOT IN ('image','video')"
            }
            _ => "SELECT file_key, local_path, size_bytes FROM local_files WHERE thread_id = ?1",
        };
        {
            let mut st_sel = tx
                .prepare_cached(query)
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            let mut st_del = tx
                .prepare_cached("DELETE FROM local_files WHERE file_key = ?1")
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            for tid in thread_ids {
                let mut matched: Vec<(String, String, u64)> = Vec::new();
                let rows = st_sel
                    .query_map(rusqlite::params![tid], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, i64>(2)?.max(0) as u64,
                        ))
                    })
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                for row in rows {
                    matched.push(row.map_err(|e| DomainError::Storage(e.to_string()))?);
                }
                for (fk, lp, sz) in matched {
                    if let Some(root) = only_under_dir
                        && !Path::new(&lp).starts_with(root)
                    {
                        continue;
                    }
                    st_del
                        .execute(rusqlite::params![fk])
                        .map_err(|e| DomainError::Storage(e.to_string()))?;
                    out.push((lp, sz));
                }
            }
        }
        tx.commit()
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(out)
    }

    /// Delete local file index entries by thread list + scope (`None` = all,
    /// `Some("images")` = images/videos, `Some("files")` = files), wrapped in one `Immediate` transaction.
    pub fn delete_local_files_for_threads(
        &self,
        thread_ids: &[String],
        kind_filter: Option<&str>,
        only_under_dir: Option<&Path>,
    ) -> Vec<(String, u64)> {
        match self.try_delete_local_files_for_threads(thread_ids, kind_filter, only_under_dir) {
            Ok(rows) => rows,
            Err(err) => {
                eprintln!("[files] delete_local_files_for_threads failed: {err}");
                Vec::new()
            }
        }
    }

    /// Pin local cached media/files belonging to recalled message IDs in `thread_id`
    /// so LRU vault cleanup never evicts anti-recall evidence.
    pub fn pin_local_files_for_recall(&self, thread_id: &str, msg_ids: &[String]) -> usize {
        let tid = thread_id.trim();
        if tid.is_empty() || msg_ids.is_empty() {
            return 0;
        }
        let Ok(conn) = self.lock() else {
            return 0;
        };
        pin_local_files_for_recall_conn(&conn, tid, msg_ids)
    }

    /// Mark a single `local_files` entry as pinned for anti-recall protection.
    pub fn mark_local_file_pinned(&self, file_key: &str) {
        let fk = file_key.trim();
        if fk.is_empty() {
            return;
        }
        let Ok(conn) = self.lock() else {
            return;
        };
        let _ = conn.execute(
            "UPDATE local_files SET pinned_recall = 1 WHERE file_key = ?1",
            rusqlite::params![fk],
        );
    }

    /// Read-only lookup of a cached local file by `(thread_id, msg_id)` for offline anti-recall display.
    pub fn lookup_local_file_by_msg(&self, thread_id: &str, msg_id: &str) -> Option<LocalFileRow> {
        let tid = thread_id.trim();
        let mid = msg_id.trim();
        if tid.is_empty() || mid.is_empty() {
            return None;
        }
        let row = self
            .with_read(|conn| {
                conn.prepare_cached(
                    "SELECT file_key, thread_id, msg_id, kind, file_name, local_path, size_bytes, downloaded_at, last_accessed_at
                     FROM local_files
                     WHERE thread_id = ?1 AND msg_id = ?2
                     ORDER BY pinned_recall DESC, downloaded_at DESC
                     LIMIT 1",
                )
                .and_then(|mut st| {
                    st.query_row(rusqlite::params![tid, mid], |r| {
                        Ok(LocalFileRow {
                            file_key: r.get(0)?,
                            thread_id: r.get(1)?,
                            msg_id: r.get(2)?,
                            kind: r.get(3)?,
                            file_name: r.get(4)?,
                            local_path: r.get(5)?,
                            size_bytes: r.get::<_, i64>(6)?.max(0) as u64,
                            downloaded_at: r.get(7)?,
                            last_accessed_at: r.get(8)?,
                        })
                    })
                })
                .ok()
            })
            .ok()
            .flatten()?;
        if !row.local_path.is_empty() && Path::new(&row.local_path).is_file() {
            Some(row)
        } else {
            None
        }
    }

    /// Fallible variant of [`Db::prune_unpinned_vault_files`] propagating every SQLite error.
    pub fn try_prune_unpinned_vault_files(
        &self,
        vault_root: &Path,
        quota_bytes: u64,
    ) -> DomainResult<Vec<String>> {
        if quota_bytes == 0 {
            return Ok(Vec::new());
        }
        let mut conn = self.lock().map_err(DomainError::Storage)?;
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        let candidates: Vec<(String, String, u64)> = {
            let mut st = tx
                .prepare_cached(
                    "SELECT file_key, local_path, size_bytes
                     FROM local_files
                     WHERE pinned_recall = 0
                     ORDER BY last_accessed_at ASC, downloaded_at ASC",
                )
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            let rows = st
                .query_map([], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?.max(0) as u64,
                    ))
                })
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            let mut list = Vec::new();
            for row in rows {
                let (fk, lp, sz) = row.map_err(|e| DomainError::Storage(e.to_string()))?;
                if Path::new(&lp).starts_with(vault_root) {
                    list.push((fk, lp, sz));
                }
            }
            list
        };

        let mut total: u64 = candidates.iter().map(|(_, _, sz)| *sz).sum();
        if total <= quota_bytes {
            return Ok(Vec::new());
        }
        let mut evicted = Vec::new();
        {
            let mut st_del = tx
                .prepare_cached("DELETE FROM local_files WHERE file_key = ?1")
                .map_err(|e| DomainError::Storage(e.to_string()))?;
            for (fk, lp, sz) in candidates {
                if total <= quota_bytes {
                    break;
                }
                st_del
                    .execute(rusqlite::params![fk])
                    .map_err(|e| DomainError::Storage(e.to_string()))?;
                total = total.saturating_sub(sz);
                evicted.push(lp);
            }
        }
        tx.commit()
            .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(evicted)
    }

    /// Evict oldest unpinned (`pinned_recall = 0`) entries located strictly under `vault_root`
    /// until total unpinned vault bytes fall at or below `quota_bytes`.
    /// Never evicts `pinned_recall = 1` entries. Returns local disk paths removed from the index.
    pub fn prune_unpinned_vault_files(&self, vault_root: &Path, quota_bytes: u64) -> Vec<String> {
        match self.try_prune_unpinned_vault_files(vault_root, quota_bytes) {
            Ok(evicted) => evicted,
            Err(err) => {
                eprintln!("[files] prune_unpinned_vault_files failed: {err}");
                Vec::new()
            }
        }
    }
}

pub(crate) fn pin_local_files_for_recall_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    msg_ids: &[String],
) -> usize {
    let tid = thread_id.trim();
    if tid.is_empty() || msg_ids.is_empty() {
        return 0;
    }
    let mut pinned = 0usize;
    if let Ok(mut st) = conn.prepare_cached(
        "UPDATE local_files SET pinned_recall = 1
         WHERE thread_id = ?1 AND msg_id = ?2 AND msg_id != ''",
    ) {
        for raw_id in msg_ids {
            let id = raw_id.trim();
            if id.is_empty() || id == "0" {
                continue;
            }
            if let Ok(n) = st.execute(rusqlite::params![tid, id]) {
                pinned += n;
            }
        }
    }
    pinned
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sqlite::testutil::TempDir;

    #[test]
    fn prune_unpinned_vault_files_never_evicts_pinned_recall_entries() {
        let tmp = TempDir::new("vault-prune");
        let db = Db::open(&tmp.0).expect("open db");
        let vault = tmp.0.join("media_vault");
        std::fs::create_dir_all(&vault).unwrap();

        let p1 = vault.join("recalled.jpg");
        let p2 = vault.join("old.jpg");
        let p3 = vault.join("new.jpg");
        std::fs::write(&p1, b"recalled-bytes").unwrap();
        std::fs::write(&p2, b"old-bytes").unwrap();
        std::fs::write(&p3, b"new-bytes").unwrap();

        db.upsert_local_file(&LocalFileRow {
            file_key: "k1".into(),
            thread_id: "t1".into(),
            msg_id: "m1".into(),
            kind: "image".into(),
            file_name: "recalled.jpg".into(),
            local_path: p1.to_string_lossy().into(),
            size_bytes: 500,
            downloaded_at: 100,
            last_accessed_at: 100,
        });
        db.upsert_local_file(&LocalFileRow {
            file_key: "k2".into(),
            thread_id: "t1".into(),
            msg_id: "m2".into(),
            kind: "image".into(),
            file_name: "old.jpg".into(),
            local_path: p2.to_string_lossy().into(),
            size_bytes: 600,
            downloaded_at: 200,
            last_accessed_at: 200,
        });
        db.upsert_local_file(&LocalFileRow {
            file_key: "k3".into(),
            thread_id: "t1".into(),
            msg_id: "m3".into(),
            kind: "image".into(),
            file_name: "new.jpg".into(),
            local_path: p3.to_string_lossy().into(),
            size_bytes: 300,
            downloaded_at: 300,
            last_accessed_at: 300,
        });

        assert_eq!(db.pin_local_files_for_recall("t1", &["m1".to_string()]), 1);
        let evicted = db.prune_unpinned_vault_files(&vault, 400);
        assert_eq!(evicted, vec![p2.to_string_lossy().to_string()]);
        assert!(
            db.lookup_local_file("k1").is_some(),
            "pinned recall file must remain"
        );
        assert!(
            db.lookup_local_file("k2").is_none(),
            "oldest unpinned file evicted"
        );
        assert!(
            db.lookup_local_file("k3").is_some(),
            "newest unpinned within quota kept"
        );
    }
}
