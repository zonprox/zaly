//! Migration of 32-char `globalId` records into numeric `uid` records across all tables.

use crate::sqlite::Db;
use crate::sqlite::migrations::cleanup_duplicate_messages;
use crate::sqlite::repos::{
    load_deleted_ids_from_conn, load_trashed_or_hidden_from_conn, looks_like_global_id,
};

fn migrate_thread_tombstones_in_tx(tx: &rusqlite::Transaction<'_>, gid: &str, uid: &str) {
    let ts_pfx = format!("ts:{gid}:");
    let tid_pfx = format!("tid:{gid}:");
    let rows: Vec<(String, i64, i64)> = tx
        .prepare_cached(
            "SELECT tomb_key, deleted_at, is_remote FROM deleted_tombstones
             WHERE thread_id = ?1
                OR substr(tomb_key, 1, length(?2)) = ?2
                OR substr(tomb_key, 1, length(?3)) = ?3",
        )
        .ok()
        .and_then(|mut st| {
            st.query_map(rusqlite::params![gid, ts_pfx, tid_pfx], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            })
            .ok()
            .map(|it| it.flatten().collect())
        })
        .unwrap_or_default();
    if rows.is_empty() {
        return;
    }
    let mut ins = tx
        .prepare_cached(
            "INSERT INTO deleted_tombstones (tomb_key, deleted_at, thread_id, is_remote)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(tomb_key) DO UPDATE SET
                 deleted_at = MAX(deleted_tombstones.deleted_at, excluded.deleted_at),
                 thread_id = CASE WHEN excluded.thread_id != '' THEN excluded.thread_id ELSE deleted_tombstones.thread_id END,
                 is_remote = MIN(deleted_tombstones.is_remote, excluded.is_remote)",
        )
        .ok();
    let mut del = tx
        .prepare_cached("DELETE FROM deleted_tombstones WHERE tomb_key = ?1")
        .ok();
    for (old_key, deleted_at, is_remote) in rows {
        let new_key = if let Some(rest) = old_key.strip_prefix(&ts_pfx) {
            format!("ts:{uid}:{rest}")
        } else if let Some(rest) = old_key.strip_prefix(&tid_pfx) {
            format!("tid:{uid}:{rest}")
        } else {
            old_key.clone()
        };
        if let Some(ref mut st_ins) = ins {
            let _ = st_ins.execute(rusqlite::params![new_key, deleted_at, uid, is_remote]);
        }
        if new_key != old_key
            && let Some(ref mut st_del) = del
        {
            let _ = st_del.execute(rusqlite::params![old_key]);
        }
    }
}

impl Db {
    /// Migrate messages stored under 32-char `globalId` to numeric `uid`, updating `sender_uid` + sender name,
    /// reassigning own messages, merging conversation metadata (including PIN verifiers), updating
    /// `local_files`, `local_todos`, `conv_msg_status`, `sync_watermarks`, and `deleted_tombstones`,
    /// and reloading in-memory tombstone sets after commit.
    pub fn migrate_global_ids(&self, pairs: &[(String, String, String)], me_global: &str) {
        let Ok(mut conn) = self.lock() else { return };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return;
        };
        let mut moved_msgs = 0usize;
        let mut migrated_any_thread = false;
        {
            let mut upd_tid = tx
                .prepare_cached("UPDATE messages SET thread_id=?1 WHERE thread_id=?2")
                .ok();
            let mut upd_sender_uid = tx
                .prepare_cached(
                    "UPDATE messages SET sender_uid=?1
                     WHERE sender_uid=?2 OR (sender_uid='' AND sender=?2)",
                )
                .ok();
            let mut upd_sender = tx
                .prepare_cached(
                    "UPDATE messages SET sender=?1 WHERE sender=?2 AND direction='them'",
                )
                .ok();
            let mut upd_lf_tid = tx
                .prepare_cached("UPDATE local_files SET thread_id=?1 WHERE thread_id=?2")
                .ok();
            let mut upd_todo_tid = tx
                .prepare_cached("UPDATE local_todos SET thread_id=?1 WHERE thread_id=?2")
                .ok();
            let mut upd_wm_tid = tx
                .prepare_cached("UPDATE sync_watermarks SET thread_id=?1 WHERE thread_id=?2")
                .ok();
            let mut merge_msg_status = tx
                .prepare_cached(
                    "INSERT INTO conv_msg_status (thread_id, uid, seen_msg_id, deliver_msg_id, updated_ts)
                     SELECT ?1, uid, seen_msg_id, deliver_msg_id, updated_ts
                     FROM conv_msg_status WHERE thread_id = ?2
                     ON CONFLICT(thread_id, uid) DO UPDATE SET
                         seen_msg_id = MAX(conv_msg_status.seen_msg_id, excluded.seen_msg_id),
                         deliver_msg_id = MAX(conv_msg_status.deliver_msg_id, excluded.deliver_msg_id),
                         updated_ts = MAX(conv_msg_status.updated_ts, excluded.updated_ts)",
                )
                .ok();
            let mut del_msg_status = tx
                .prepare_cached("DELETE FROM conv_msg_status WHERE thread_id = ?1")
                .ok();
            let mut chk_conv = tx
                .prepare_cached("SELECT 1 FROM conversations WHERE id=?1 LIMIT 1")
                .ok();
            let mut upd_conv_id = tx
                .prepare_cached("UPDATE conversations SET id=?1 WHERE id=?2")
                .ok();
            let mut merge_conv = tx
                .prepare_cached(
                    "UPDATE conversations SET
                        name = CASE WHEN trim(name)='' THEN
                            COALESCE((SELECT name FROM conversations g WHERE g.id=?2), name)
                            ELSE name END,
                        avatar = CASE WHEN trim(avatar)='' THEN
                            COALESCE((SELECT avatar FROM conversations g WHERE g.id=?2), avatar)
                            ELSE avatar END,
                        conv_type = CASE WHEN conv_type='unknown' OR trim(conv_type)='' THEN
                            COALESCE((SELECT conv_type FROM conversations g WHERE g.id=?2), conv_type)
                            ELSE conv_type END,
                        last_text = CASE WHEN
                            COALESCE((SELECT last_ts FROM conversations g WHERE g.id=?2), 0) >= last_ts
                            AND trim(COALESCE((SELECT last_text FROM conversations g WHERE g.id=?2), '')) != '' THEN
                            COALESCE((SELECT last_text FROM conversations g WHERE g.id=?2), last_text)
                            ELSE last_text END,
                        last_msg_type = CASE WHEN
                            COALESCE((SELECT last_ts FROM conversations g WHERE g.id=?2), 0) >= last_ts
                            AND trim(COALESCE((SELECT last_msg_type FROM conversations g WHERE g.id=?2), '')) != '' THEN
                            COALESCE((SELECT last_msg_type FROM conversations g WHERE g.id=?2), last_msg_type)
                            ELSE last_msg_type END,
                        last_msg_id = CASE WHEN
                            (COALESCE((SELECT last_ts FROM conversations g WHERE g.id=?2), 0) >= last_ts
                             AND trim(COALESCE((SELECT last_msg_id FROM conversations g WHERE g.id=?2), '')) != '')
                            OR trim(last_msg_id) = '' THEN
                            COALESCE(NULLIF(trim((SELECT last_msg_id FROM conversations g WHERE g.id=?2)), ''), last_msg_id)
                            ELSE last_msg_id END,
                        last_cli_msg_id = CASE WHEN
                            (COALESCE((SELECT last_ts FROM conversations g WHERE g.id=?2), 0) >= last_ts
                             AND trim(COALESCE((SELECT last_cli_msg_id FROM conversations g WHERE g.id=?2), '')) != '')
                            OR trim(last_cli_msg_id) = '' THEN
                            COALESCE(NULLIF(trim((SELECT last_cli_msg_id FROM conversations g WHERE g.id=?2)), ''), last_cli_msg_id)
                            ELSE last_cli_msg_id END,
                        last_ts = MAX(last_ts,
                            COALESCE((SELECT last_ts FROM conversations g WHERE g.id=?2), 0)),
                        hidden = MAX(hidden,
                            COALESCE((SELECT hidden FROM conversations g WHERE g.id=?2), 0)),
                        pinned = MAX(pinned,
                            COALESCE((SELECT pinned FROM conversations g WHERE g.id=?2), 0)),
                        muted = MAX(muted,
                            COALESCE((SELECT muted FROM conversations g WHERE g.id=?2), 0)),
                        pin_salt = CASE WHEN (trim(pin_salt)='' OR trim(pin_hash)='')
                            AND trim(COALESCE((SELECT pin_salt FROM conversations g WHERE g.id=?2), '')) != ''
                            AND trim(COALESCE((SELECT pin_hash FROM conversations g WHERE g.id=?2), '')) != ''
                            THEN COALESCE((SELECT pin_salt FROM conversations g WHERE g.id=?2), pin_salt)
                            ELSE pin_salt END,
                        pin_hash = CASE WHEN (trim(pin_salt)='' OR trim(pin_hash)='')
                            AND trim(COALESCE((SELECT pin_salt FROM conversations g WHERE g.id=?2), '')) != ''
                            AND trim(COALESCE((SELECT pin_hash FROM conversations g WHERE g.id=?2), '')) != ''
                            THEN COALESCE((SELECT pin_hash FROM conversations g WHERE g.id=?2), pin_hash)
                            ELSE pin_hash END
                     WHERE id = ?1",
                )
                .ok();
            let mut del_conv = tx
                .prepare_cached("DELETE FROM conversations WHERE id=?1")
                .ok();

            for (gid, uid, name) in pairs {
                let gid = gid.trim();
                let uid = uid.trim();
                if !looks_like_global_id(gid) || uid == "0" {
                    continue;
                }
                if !uid.is_empty() {
                    if let Some(ref mut st) = upd_tid
                        && let Ok(n) = st.execute(rusqlite::params![uid, gid])
                    {
                        moved_msgs += n;
                    }
                    if let Some(ref mut st) = upd_sender_uid {
                        let _ = st.execute(rusqlite::params![uid, gid]);
                    }
                }
                if !name.trim().is_empty() {
                    if let Some(ref mut st) = upd_sender {
                        let _ = st.execute(rusqlite::params![name.trim(), gid]);
                    }
                } else if !uid.is_empty()
                    && let Some(ref mut st) = upd_sender
                {
                    let _ = st.execute(rusqlite::params![uid, gid]);
                }
                if !uid.is_empty() && uid != gid {
                    migrated_any_thread = true;
                    if let Some(ref mut st) = upd_lf_tid {
                        let _ = st.execute(rusqlite::params![uid, gid]);
                    }
                    if let Some(ref mut st) = upd_todo_tid {
                        let _ = st.execute(rusqlite::params![uid, gid]);
                    }
                    if let Some(ref mut st) = upd_wm_tid {
                        let _ = st.execute(rusqlite::params![uid, gid]);
                    }
                    migrate_thread_tombstones_in_tx(&tx, gid, uid);
                    if let Some(ref mut st) = merge_msg_status {
                        let _ = st.execute(rusqlite::params![uid, gid]);
                    }
                    if let Some(ref mut st) = del_msg_status {
                        let _ = st.execute(rusqlite::params![gid]);
                    }
                    let _ = tx.execute(
                        "INSERT INTO deleted_threads (thread_id, deleted_at_ms)
                         SELECT ?1, deleted_at_ms FROM deleted_threads WHERE thread_id = ?2
                         ON CONFLICT(thread_id) DO UPDATE SET
                             deleted_at_ms = MAX(deleted_threads.deleted_at_ms, excluded.deleted_at_ms)",
                        rusqlite::params![uid, gid],
                    );
                    let _ = tx.execute(
                        "DELETE FROM deleted_threads WHERE thread_id = ?1",
                        rusqlite::params![gid],
                    );
                    let _ = tx.execute(
                        "INSERT INTO thread_drafts (thread_id, draft_text, fmt_json, quote_json, updated_at)
                         SELECT ?1, draft_text, fmt_json, quote_json, updated_at FROM thread_drafts WHERE thread_id = ?2
                         ON CONFLICT(thread_id) DO UPDATE SET
                             draft_text = CASE WHEN excluded.updated_at > thread_drafts.updated_at THEN excluded.draft_text ELSE thread_drafts.draft_text END,
                             fmt_json = CASE WHEN excluded.updated_at > thread_drafts.updated_at THEN excluded.fmt_json ELSE thread_drafts.fmt_json END,
                             quote_json = CASE WHEN excluded.updated_at > thread_drafts.updated_at THEN excluded.quote_json ELSE thread_drafts.quote_json END,
                             updated_at = MAX(thread_drafts.updated_at, excluded.updated_at)",
                        rusqlite::params![uid, gid],
                    );
                    let _ = tx.execute(
                        "DELETE FROM thread_drafts WHERE thread_id = ?1",
                        rusqlite::params![gid],
                    );
                    let has_gid = chk_conv
                        .as_mut()
                        .and_then(|s| s.query_row(rusqlite::params![gid], |_| Ok(())).ok())
                        .is_some();
                    if has_gid {
                        let has_uid = chk_conv
                            .as_mut()
                            .and_then(|s| s.query_row(rusqlite::params![uid], |_| Ok(())).ok())
                            .is_some();
                        if !has_uid {
                            if let Some(ref mut st) = upd_conv_id {
                                let _ = st.execute(rusqlite::params![uid, gid]);
                            }
                        } else {
                            if let Some(ref mut st) = merge_conv {
                                let _ = st.execute(rusqlite::params![uid, gid]);
                            }
                            if let Some(ref mut st) = del_conv {
                                let _ = st.execute(rusqlite::params![gid]);
                            }
                        }
                    }
                }
            }
        }
        let me_g = me_global.trim();
        if looks_like_global_id(me_g) {
            let me_uid_mapped = pairs
                .iter()
                .find(|(gid, _, _)| gid.trim() == me_g)
                .map(|(_, uid, _)| uid.trim())
                .filter(|u| !u.is_empty() && *u != "0")
                .unwrap_or("");
            let _ = tx.execute(
                "UPDATE messages SET direction='me', sender='', sender_uid=?2
                 WHERE sender=?1 OR sender_uid=?1",
                rusqlite::params![me_g, me_uid_mapped],
            );
            let _ = tx.execute(
                "UPDATE conversations SET conv_type='cloud' WHERE id=?1",
                rusqlite::params![me_g],
            );
            if !me_uid_mapped.is_empty() {
                let _ = tx.execute(
                    "UPDATE conversations SET conv_type='cloud' WHERE id=?1",
                    rusqlite::params![me_uid_mapped],
                );
            }
        }
        let committed = tx.commit().is_ok();
        if moved_msgs > 0 {
            cleanup_duplicate_messages(&conn);
        }
        if committed && migrated_any_thread {
            if let Ok(mut dg) = self.deleted_ids.lock() {
                *dg = load_deleted_ids_from_conn(&conn);
            }
            if let Ok(mut tg) = self.trashed_or_hidden_ids.lock() {
                *tg = load_trashed_or_hidden_from_conn(&conn);
            }
        }
    }
}
