//! Message persistence, history queries, moderation, and delivery status receipts.

pub mod cache;
pub mod history;
pub mod moderation;
pub mod purge;

pub(crate) use moderation::{delete_messages_in_thread_conn, recall_messages_in_thread_conn};

use crate::sqlite::Db;
use crate::sqlite::repos::{deleted_msg_ids_from_conn, is_deleted_in_thread, valid_msg_id};

/// Parameter struct for caching a message (avoids exceeding clippy's 8-argument threshold).
#[derive(Clone, Copy, Debug, Default)]
pub struct CacheMessage<'a> {
    pub thread_id: &'a str,
    pub direction: &'a str,
    pub sender: &'a str,
    pub sender_uid: &'a str,
    pub text: &'a str,
    pub ts: i64,
    pub msg_id: Option<&'a str>,
    pub cli_msg_id: Option<&'a str>,
    pub msg_type: &'a str,
    pub content: &'a str,
}

impl Db {
    /// Total number of messages currently stored in the account DB.
    pub fn message_count(&self) -> i64 {
        self.with_read(|conn| {
            conn.query_row("SELECT COUNT(*) FROM messages", [], |r| r.get::<_, i64>(0))
                .unwrap_or(0)
        })
        .unwrap_or(0)
    }

    /// Number of stored messages in a single conversation thread.
    pub fn thread_message_count(&self, thread_id: &str) -> i64 {
        self.with_read(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM messages WHERE thread_id = ?1",
                rusqlite::params![thread_id],
                |r| r.get::<_, i64>(0),
            )
            .unwrap_or(0)
        })
        .unwrap_or(0)
    }

    /// Query raw `(msg_type, text, content, ts)` rows for building a thread's media archive,
    /// filtering out deleted/tombstoned rows.
    pub fn thread_media_rows(
        &self,
        thread_id: &str,
        limit: usize,
    ) -> Result<Vec<(String, String, String, i64)>, String> {
        let tid = thread_id.to_string();
        let lim = limit.max(1) as i64;
        let ram_deleted = self
            .deleted_ids
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        self.with_read(
            |conn| -> Result<Vec<(String, String, String, i64)>, String> {
                let mut deleted = deleted_msg_ids_from_conn(conn, &tid);
                for k in &ram_deleted {
                    deleted.insert(k.clone());
                }
                let mut stmt = conn
                    .prepare_cached(
                        "SELECT COALESCE(msg_type,''), text, COALESCE(content,''), ts,
                                COALESCE(msg_id,''), COALESCE(cli_msg_id,'')
                         FROM messages
                         WHERE thread_id=?1 AND msg_type NOT IN ('chat.delete','chat.undo')
                           AND COALESCE(trashed,0)=0 AND COALESCE(hidden,0)=0
                         ORDER BY ts DESC, id DESC LIMIT ?2",
                    )
                    .map_err(|e| e.to_string())?;
                let rows = stmt
                    .query_map(rusqlite::params![tid, lim], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, i64>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, String>(5)?,
                        ))
                    })
                    .map_err(|e| e.to_string())?;
                Ok(rows
                    .flatten()
                    .filter(|(_, _, _, ts, mid, cid)| {
                        !is_deleted_in_thread(&deleted, &tid, mid, cid, *ts)
                    })
                    .map(|(mt, txt, content, ts, _, _)| (mt, txt, content, ts))
                    .collect())
            },
        )?
    }

    /// Query `(thread_id, text, content)` rows for media/file messages to migrate legacy downloads.
    pub fn legacy_download_message_rows(&self) -> Vec<(String, String, String)> {
        self.with_read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT thread_id, COALESCE(text,''), COALESCE(content,'')
                 FROM messages
                 WHERE msg_type IN ('chat.file','share.file','chat.photo','chat.doodle','chat.video.msg','chat.video','chat.gif')
                 ORDER BY ts DESC",
            )?;
            let it = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            Ok::<_, rusqlite::Error>(it.flatten().collect())
        })
        .ok()
        .and_then(|r| r.ok())
        .unwrap_or_default()
    }

    /// Poll history for a group: scans `content` containing polls from newest to oldest,
    /// excluding hidden, trashed, and deleted/tombstoned rows.
    pub fn polls_for_thread(&self, thread_id: &str, limit: usize) -> Vec<(i64, String)> {
        let ram_deleted = self
            .deleted_ids
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        self.with_read(|conn| {
            let mut deleted = deleted_msg_ids_from_conn(conn, thread_id);
            for k in &ram_deleted {
                deleted.insert(k.clone());
            }
            let Ok(mut stmt) = conn.prepare_cached(
                "SELECT ts, COALESCE(content,''), COALESCE(msg_id,''), COALESCE(cli_msg_id,'')
                 FROM messages
                 WHERE thread_id = ?1
                   AND COALESCE(trashed, 0) = 0
                   AND COALESCE(hidden, 0) = 0
                   AND COALESCE(msg_type, '') != 'chat.delete'
                   AND (COALESCE(msg_type,'') LIKE '%poll%' OR COALESCE(content,'') LIKE '%poll_id%' OR COALESCE(content,'') LIKE '%pollDetail%')
                 ORDER BY ts DESC LIMIT ?2",
            ) else {
                return Vec::new();
            };
            let Ok(rows) = stmt.query_map(
                rusqlite::params![thread_id, limit as i64],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            ) else {
                return Vec::new();
            };
            rows.filter_map(|r| r.ok())
                .filter(|(ts, c, mid, cid)| {
                    !c.trim().is_empty()
                        && !is_deleted_in_thread(&deleted, thread_id, mid, cid, *ts)
                })
                .map(|(ts, c, _, _)| (ts, c))
                .collect()
        })
        .unwrap_or_default()
    }

    /// Thread-scoped check whether the target message (`msg_id`/`cli_msg_id`) was sent by self (`direction = 'me'`).
    pub fn is_self_message_in_thread(
        &self,
        thread_id: &str,
        msg_id: &str,
        cli_msg_id: &str,
    ) -> bool {
        let tid = thread_id.trim();
        let mid = valid_msg_id(Some(msg_id));
        let cid = valid_msg_id(Some(cli_msg_id));
        if tid.is_empty() || tid == "0" || (mid.is_none() && cid.is_none()) {
            return false;
        }
        self.with_read(|conn| {
            if let Some(m) = mid
                && let Ok(mut st) = conn.prepare_cached(
                    "SELECT direction FROM messages WHERE thread_id = ?1 AND msg_id = ?2 LIMIT 1",
                )
                && let Ok(dir) = st.query_row(rusqlite::params![tid, m], |r| r.get::<_, String>(0))
            {
                return dir == "me";
            }
            if let Some(c) = cid
                && let Ok(mut st) = conn.prepare_cached(
                    "SELECT direction FROM messages WHERE thread_id = ?1 AND cli_msg_id = ?2 LIMIT 1",
                )
                && let Ok(dir) = st.query_row(rusqlite::params![tid, c], |r| r.get::<_, String>(0))
            {
                return dir == "me";
            }
            false
        })
        .unwrap_or(false)
    }

    /// Check whether the target message (`msg_id`/`cli_msg_id`) was sent by self (`direction = 'me'`),
    /// matching `msg_id` to `msg_id` and `cli_msg_id` to `cli_msg_id` without cross-column matching.
    pub fn is_self_message(&self, msg_id: &str, cli_msg_id: &str) -> bool {
        let mid = valid_msg_id(Some(msg_id));
        let cid = valid_msg_id(Some(cli_msg_id));
        if mid.is_none() && cid.is_none() {
            return false;
        }
        self.with_read(|conn| {
            if let Some(m) = mid
                && let Ok(mut st) =
                    conn.prepare_cached("SELECT direction FROM messages WHERE msg_id = ?1 LIMIT 1")
                && let Ok(dir) = st.query_row(rusqlite::params![m], |r| r.get::<_, String>(0))
            {
                return dir == "me";
            }
            if let Some(c) = cid
                && let Ok(mut st) = conn
                    .prepare_cached("SELECT direction FROM messages WHERE cli_msg_id = ?1 LIMIT 1")
                && let Ok(dir) = st.query_row(rusqlite::params![c], |r| r.get::<_, String>(0))
            {
                return dir == "me";
            }
            false
        })
        .unwrap_or(false)
    }

    /// Fast-insert a newly sent message record into the local database.
    pub fn insert_sent(&self, thread_id: &str, text: &str, ts: i64) -> bool {
        let Ok(conn) = self.lock() else {
            return false;
        };
        conn.execute(
            "INSERT INTO messages (thread_id, direction, sender, text, ts)
             VALUES (?1,'me',NULL,?2,?3)",
            rusqlite::params![thread_id, text, ts],
        )
        .is_ok()
    }

    /// Populate `msgId` (server) + `cliMsgId` (clientId at send time) for the sent message.
    pub fn update_sent_ids(
        &self,
        thread_id: &str,
        text: &str,
        ts: i64,
        msg_id: Option<&str>,
        cli_msg_id: Option<&str>,
    ) -> bool {
        let Ok(conn) = self.lock() else {
            return false;
        };
        conn.execute(
            "UPDATE messages SET msg_id = COALESCE(msg_id, ?1), cli_msg_id = COALESCE(cli_msg_id, ?2)
             WHERE thread_id = ?3 AND direction = 'me' AND text = ?4 AND ABS(ts - ?5) < 15000
             AND (msg_id IS NULL OR cli_msg_id IS NULL)",
            rusqlite::params![msg_id, cli_msg_id, thread_id, text, ts],
        )
        .is_ok()
    }

    /// Star / unstar a message (local-only, zero network traffic).
    pub fn toggle_starred(&self, thread_id: &str, ts: i64, text: &str) -> Option<bool> {
        let Ok(conn) = self.lock() else {
            return None;
        };
        let row: Option<(i64, i64)> = conn
            .query_row(
                "SELECT id, starred FROM messages WHERE thread_id = ?1 AND text = ?2
                 ORDER BY ABS(ts - ?3), id DESC LIMIT 1",
                rusqlite::params![thread_id, text, ts],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .ok();
        let (id, cur) = row?;
        let next = i64::from(cur != 1);
        conn.execute(
            "UPDATE messages SET starred = ?1 WHERE id = ?2",
            rusqlite::params![next, id],
        )
        .ok()?;
        Some(next == 1)
    }

    /// Auto-repair legacy `text` labels misclassified by an earlier sync.
    pub fn repair_synced_message_labels(&self) -> usize {
        let Ok(conn) = self.lock() else {
            return 0;
        };
        crate::sqlite::migrations::repair_synced_message_labels_in_conn(&conn)
    }

    /// Monotonically merge `seen_msg_id` / `deliver_msg_id` watermarks for one recipient in a thread.
    pub fn upsert_msg_status(
        &self,
        thread_id: &str,
        uid: &str,
        seen_msg_id: i64,
        deliver_msg_id: i64,
        updated_ts: i64,
    ) {
        let tid = thread_id.trim();
        let uid = uid.trim();
        if tid.is_empty()
            || uid.is_empty()
            || uid == "0"
            || (seen_msg_id <= 0 && deliver_msg_id <= 0)
        {
            return;
        }
        let deliver_eff = deliver_msg_id.max(seen_msg_id);
        let Ok(conn) = self.lock() else {
            return;
        };
        let _ = conn.execute(
            "INSERT INTO conv_msg_status (thread_id, uid, seen_msg_id, deliver_msg_id, updated_ts)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(thread_id, uid) DO UPDATE SET
               seen_msg_id = MAX(seen_msg_id, excluded.seen_msg_id),
               deliver_msg_id = MAX(deliver_msg_id, excluded.deliver_msg_id),
               updated_ts = CASE
                 WHEN excluded.seen_msg_id > seen_msg_id OR excluded.deliver_msg_id > deliver_msg_id
                 THEN MAX(updated_ts, excluded.updated_ts)
                 ELSE updated_ts
               END",
            rusqlite::params![
                tid,
                uid,
                seen_msg_id.max(0),
                deliver_eff.max(0),
                updated_ts.max(0)
            ],
        );
    }

    /// List of stored `(uid, seen_msg_id, deliver_msg_id, updated_ts)` watermarks for a conversation.
    pub fn list_msg_status(&self, thread_id: &str) -> Vec<(String, i64, i64, i64)> {
        self.with_read(|conn| {
            let Ok(mut stmt) = conn.prepare_cached(
                "SELECT uid, seen_msg_id, deliver_msg_id, updated_ts
                 FROM conv_msg_status WHERE thread_id = ?1
                 ORDER BY seen_msg_id DESC, deliver_msg_id DESC",
            ) else {
                return Vec::new();
            };
            let Ok(rows) = stmt.query_map(rusqlite::params![thread_id], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            }) else {
                return Vec::new();
            };
            rows.flatten().collect()
        })
        .unwrap_or_default()
    }
}
