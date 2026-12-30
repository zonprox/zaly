//! Typed persistence repositories for `thread_drafts`, `saved_albums`, and `deleted_threads`.

use std::collections::HashMap;

use zalo_domain::error::{DomainError, DomainResult};

use crate::sqlite::Db;

/// Persisted composer draft row for a single conversation (`thread_drafts` table).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ThreadDraftRow {
    pub thread_id: String,
    pub draft_text: String,
    pub fmt_json: String,
    pub quote_json: String,
    pub updated_at: i64,
}

/// Persisted album bulk-save status row (`saved_albums` table).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedAlbumRow {
    pub album_key: String,
    pub saved_dir: String,
    pub saved_at: i64,
}

impl Db {
    /// Read a saved composer draft for `thread_id` (`with_read`, zero writer lock contention).
    pub fn get_thread_draft(&self, thread_id: &str) -> DomainResult<Option<ThreadDraftRow>> {
        let tid = thread_id.trim();
        if tid.is_empty() {
            return Ok(None);
        }
        self.with_read(|conn| {
            let mut st = conn
                .prepare_cached(
                    "SELECT thread_id, draft_text, fmt_json, quote_json, updated_at
                     FROM thread_drafts
                     WHERE thread_id = ?1
                     LIMIT 1",
                )
                .map_err(|e| e.to_string())?;
            match st.query_row(rusqlite::params![tid], |r| {
                Ok(ThreadDraftRow {
                    thread_id: r.get(0)?,
                    draft_text: r.get(1)?,
                    fmt_json: r.get(2)?,
                    quote_json: r.get(3)?,
                    updated_at: r.get(4)?,
                })
            }) {
                Ok(row) => Ok(Some(row)),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                Err(e) => Err(e.to_string()),
            }
        })
        .map_err(DomainError::Storage)?
        .map_err(DomainError::Storage)
    }

    /// Insert or update a composer draft for `thread_id`.
    pub fn upsert_thread_draft(
        &self,
        thread_id: &str,
        draft_text: &str,
        fmt_json: &str,
        quote_json: &str,
        updated_at: i64,
    ) -> DomainResult<()> {
        let tid = thread_id.trim();
        if tid.is_empty() {
            return Err(DomainError::Validation(
                "thread_id must not be empty".to_string(),
            ));
        }
        let conn = self.lock().map_err(DomainError::Storage)?;
        conn.execute(
            "INSERT INTO thread_drafts (thread_id, draft_text, fmt_json, quote_json, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(thread_id) DO UPDATE SET
                 draft_text = excluded.draft_text,
                 fmt_json = excluded.fmt_json,
                 quote_json = excluded.quote_json,
                 updated_at = excluded.updated_at",
            rusqlite::params![tid, draft_text, fmt_json, quote_json, updated_at],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    /// Remove the saved composer draft for `thread_id`.
    pub fn delete_thread_draft(&self, thread_id: &str) -> DomainResult<()> {
        let tid = thread_id.trim();
        if tid.is_empty() {
            return Ok(());
        }
        let conn = self.lock().map_err(DomainError::Storage)?;
        conn.execute(
            "DELETE FROM thread_drafts WHERE thread_id = ?1",
            rusqlite::params![tid],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    /// Read saved album metadata by `album_key` (`with_read`).
    pub fn get_saved_album(&self, album_key: &str) -> DomainResult<Option<SavedAlbumRow>> {
        let key = album_key.trim();
        if key.is_empty() {
            return Ok(None);
        }
        self.with_read(|conn| {
            let mut st = conn
                .prepare_cached(
                    "SELECT album_key, saved_dir, saved_at
                     FROM saved_albums
                     WHERE album_key = ?1
                     LIMIT 1",
                )
                .map_err(|e| e.to_string())?;
            match st.query_row(rusqlite::params![key], |r| {
                Ok(SavedAlbumRow {
                    album_key: r.get(0)?,
                    saved_dir: r.get(1)?,
                    saved_at: r.get(2)?,
                })
            }) {
                Ok(row) => Ok(Some(row)),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                Err(e) => Err(e.to_string()),
            }
        })
        .map_err(DomainError::Storage)?
        .map_err(DomainError::Storage)
    }

    /// Insert or update a saved album directory record.
    pub fn upsert_saved_album(
        &self,
        album_key: &str,
        saved_dir: &str,
        saved_at: i64,
    ) -> DomainResult<()> {
        let key = album_key.trim();
        if key.is_empty() {
            return Err(DomainError::Validation(
                "album_key must not be empty".to_string(),
            ));
        }
        let conn = self.lock().map_err(DomainError::Storage)?;
        conn.execute(
            "INSERT INTO saved_albums (album_key, saved_dir, saved_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(album_key) DO UPDATE SET
                 saved_dir = excluded.saved_dir,
                 saved_at = excluded.saved_at",
            rusqlite::params![key, saved_dir, saved_at],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }

    /// List all saved album records (`with_read`).
    pub fn list_saved_albums(&self) -> DomainResult<Vec<SavedAlbumRow>> {
        self.with_read(|conn| {
            let mut st = conn
                .prepare_cached(
                    "SELECT album_key, saved_dir, saved_at
                     FROM saved_albums
                     ORDER BY saved_at DESC",
                )
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map([], |r| {
                    Ok(SavedAlbumRow {
                        album_key: r.get(0)?,
                        saved_dir: r.get(1)?,
                        saved_at: r.get(2)?,
                    })
                })
                .map_err(|e| e.to_string())?;
            let mut out = Vec::new();
            for row in rows {
                out.push(row.map_err(|e| e.to_string())?);
            }
            Ok(out)
        })
        .map_err(DomainError::Storage)?
        .map_err(DomainError::Storage)
    }

    /// Look up the local deletion cutoff timestamp (epoch ms) for `thread_id`.
    pub fn get_deleted_thread_cutoff(&self, thread_id: &str) -> DomainResult<Option<i64>> {
        let tid = thread_id.trim();
        if tid.is_empty() {
            return Ok(None);
        }
        self.with_read(|conn| {
            let mut st = conn
                .prepare_cached(
                    "SELECT deleted_at_ms FROM deleted_threads WHERE thread_id = ?1 LIMIT 1",
                )
                .map_err(|e| e.to_string())?;
            match st.query_row(rusqlite::params![tid], |r| r.get::<_, i64>(0)) {
                Ok(ts) => Ok(Some(ts)),
                Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
                Err(e) => Err(e.to_string()),
            }
        })
        .map_err(DomainError::Storage)?
        .map_err(DomainError::Storage)
    }

    /// Load all per-thread local deletion cutoff timestamps (`thread_id -> deleted_at_ms`).
    pub fn deleted_thread_cutoffs(&self) -> DomainResult<HashMap<String, i64>> {
        self.with_read(|conn| {
            let mut st = conn
                .prepare_cached("SELECT thread_id, deleted_at_ms FROM deleted_threads")
                .map_err(|e| e.to_string())?;
            let rows = st
                .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
                .map_err(|e| e.to_string())?;
            let mut map = HashMap::new();
            for row in rows {
                let (tid, ts) = row.map_err(|e| e.to_string())?;
                map.insert(tid, ts);
            }
            Ok(map)
        })
        .map_err(DomainError::Storage)?
        .map_err(DomainError::Storage)
    }

    /// Record or advance the local deletion cutoff timestamp (monotonic `MAX`) for `thread_id`.
    pub fn upsert_deleted_thread(&self, thread_id: &str, deleted_at_ms: i64) -> DomainResult<()> {
        let tid = thread_id.trim();
        if tid.is_empty() {
            return Err(DomainError::Validation(
                "thread_id must not be empty".to_string(),
            ));
        }
        let conn = self.lock().map_err(DomainError::Storage)?;
        conn.execute(
            "INSERT INTO deleted_threads (thread_id, deleted_at_ms)
             VALUES (?1, ?2)
             ON CONFLICT(thread_id) DO UPDATE SET
                 deleted_at_ms = MAX(deleted_threads.deleted_at_ms, excluded.deleted_at_ms)",
            rusqlite::params![tid, deleted_at_ms],
        )
        .map_err(|e| DomainError::Storage(e.to_string()))?;
        Ok(())
    }
}
