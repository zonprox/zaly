//! Message history pagination (`history`, `history_around`, and typed `StoredMessageRow` reads).

use std::collections::BTreeMap;

use serde_json::Value;
use zalo_content::text::{decode_action_text, should_decode_text};
use zalo_domain::ports::storage::{StoredHistoryRow, StoredMessageRow};

use crate::sqlite::Db;
use crate::sqlite::repos::users::user_names_from_conn;
use crate::sqlite::repos::{deleted_msg_ids_from_conn, is_deleted_in_thread};

struct RawHistoryRow {
    row_id: i64,
    direction: String,
    text: String,
    raw_sender: String,
    ts: i64,
    msg_type: String,
    content: String,
    msg_id: String,
    cli_msg_id: String,
    starred: bool,
    reactions_raw: Option<String>,
    hidden: bool,
    db_sender_uid: String,
}

impl Db {
    pub fn history(
        &self,
        thread_id: &str,
        before_ts: Option<i64>,
        after_ts: Option<i64>,
        limit: u32,
    ) -> Result<Vec<StoredHistoryRow>, String> {
        let start_gen = self.current_db_gen();
        let before = before_ts.unwrap_or(i64::MAX);
        let ram_deleted = self
            .deleted_ids
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();

        type RepairedReaction = (i64, String);
        type HistoryReadBatch = (Vec<StoredHistoryRow>, Vec<RepairedReaction>);
        let (out, repaired_reactions) = self.with_read(
            |conn| -> Result<HistoryReadBatch, String> {
                let mut deleted = deleted_msg_ids_from_conn(conn, thread_id);
                for k in &ram_deleted {
                    deleted.insert(k.clone());
                }
                let names = user_names_from_conn(conn);
                let (max_seen_id, max_deliver_id): (i64, i64) = conn
                    .query_row(
                        "SELECT COALESCE(MAX(seen_msg_id), 0), COALESCE(MAX(deliver_msg_id), 0)
                         FROM conv_msg_status WHERE thread_id = ?1",
                        rusqlite::params![thread_id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .unwrap_or((0, 0));
                let (sql, order_desc) = match after_ts {
                    Some(_) => (
                        "SELECT id, direction, text, sender, ts, msg_type, content, msg_id, cli_msg_id, starred, reactions, COALESCE(hidden,0), COALESCE(sender_uid,'') FROM messages
                         WHERE thread_id = ?1 AND ts > ?2 AND COALESCE(trashed,0) = 0 ORDER BY ts ASC, id ASC LIMIT ?3",
                        false,
                    ),
                    None => (
                        "SELECT id, direction, text, sender, ts, msg_type, content, msg_id, cli_msg_id, starred, reactions, COALESCE(hidden,0), COALESCE(sender_uid,'') FROM messages
                         WHERE thread_id = ?1 AND ts < ?2 AND COALESCE(trashed,0) = 0 ORDER BY ts DESC, id DESC LIMIT ?3",
                        true,
                    ),
                };
                let mut has_sender_uid = true;
                let mut has_hidden = true;
                let mut has_reactions = true;
                let mut stmt = match conn.prepare_cached(sql) {
                    Ok(st) => st,
                    Err(_) => {
                        has_sender_uid = false;
                        let sql1 = sql.replace(", COALESCE(sender_uid,'')", "");
                        match conn.prepare_cached(&sql1) {
                            Ok(st) => st,
                            Err(_) => {
                                has_hidden = false;
                                let sql2 = sql1
                                    .replace(", COALESCE(hidden,0)", "")
                                    .replace(" AND COALESCE(trashed,0) = 0", "");
                                match conn.prepare_cached(&sql2) {
                                    Ok(st) => st,
                                    Err(_) => {
                                        has_reactions = false;
                                        let fallback =
                                            sql2.replace(", starred, reactions", ", starred");
                                        conn.prepare_cached(&fallback)
                                            .map_err(|e| e.to_string())?
                                    }
                                }
                            }
                        }
                    }
                };
                let map_raw_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<RawHistoryRow> {
                    Ok(RawHistoryRow {
                        row_id: r.get::<_, i64>(0)?,
                        direction: r.get::<_, String>(1)?,
                        text: r.get::<_, String>(2)?,
                        raw_sender: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                        ts: r.get::<_, i64>(4)?,
                        msg_type: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                        content: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                        msg_id: r.get::<_, Option<String>>(7)?.unwrap_or_default(),
                        cli_msg_id: r.get::<_, Option<String>>(8)?.unwrap_or_default(),
                        starred: r.get::<_, Option<i64>>(9)?.unwrap_or(0) == 1,
                        reactions_raw: if has_reactions {
                            r.get::<_, Option<String>>(10)?
                        } else {
                            None
                        },
                        hidden: if has_reactions && has_hidden {
                            r.get::<_, Option<i64>>(11)?.unwrap_or(0) == 1
                        } else {
                            false
                        },
                        db_sender_uid: if has_reactions && has_hidden && has_sender_uid {
                            r.get::<_, Option<String>>(12)?.unwrap_or_default()
                        } else {
                            String::new()
                        },
                    })
                };

                let mut raw_rows: Vec<RawHistoryRow> = stmt
                    .query_map(
                        rusqlite::params![thread_id, after_ts.unwrap_or(before), i64::from(limit)],
                        map_raw_row,
                    )
                    .map_err(|e| e.to_string())?
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| e.to_string())?;
                drop(stmt);

                // Fetch up to 20 sibling rows sharing `ts = min_ts AND id < min_id` so same-ms albums are never split.
                if order_desc
                    && has_reactions
                    && has_hidden
                    && has_sender_uid
                    && limit > 0
                    && raw_rows.len() == limit as usize
                    && let Some(oldest) = raw_rows.last()
                {
                    let min_ts = oldest.ts;
                    let min_id = oldest.row_id;
                    if let Ok(mut sib_stmt) = conn.prepare_cached(
                        "SELECT id, direction, text, sender, ts, msg_type, content, msg_id, cli_msg_id, starred, reactions, COALESCE(hidden,0), COALESCE(sender_uid,'')
                         FROM messages
                         WHERE thread_id = ?1 AND ts = ?2 AND id < ?3 AND COALESCE(trashed,0) = 0
                         ORDER BY id DESC LIMIT 20",
                    ) && let Ok(sibs) = sib_stmt.query_map(
                        rusqlite::params![thread_id, min_ts, min_id],
                        map_raw_row,
                    ) {
                        raw_rows.extend(sibs.flatten());
                    }
                }

                let mut out = Vec::with_capacity(raw_rows.len());
                let mut repairs: Vec<(i64, String)> = Vec::new();
                for raw in raw_rows {
                    if raw.msg_type == "chat.delete" {
                        continue;
                    }
                    if is_deleted_in_thread(&deleted, thread_id, &raw.msg_id, &raw.cli_msg_id, raw.ts) {
                        continue;
                    }
                    let sender_uid = raw.db_sender_uid.trim().to_string();
                    let mut final_text = raw.text;
                    if should_decode_text(&raw.msg_type, &raw.content, &final_text)
                        && let Some(decoded) =
                            decode_action_text(&raw.msg_type, &raw.content, &final_text)
                        && !decoded.trim().is_empty()
                    {
                        final_text = decoded;
                    }
                    let mut reactions_map: BTreeMap<String, Vec<String>> = raw
                        .reactions_raw
                        .as_deref()
                        .and_then(|s| serde_json::from_str::<Value>(s).ok())
                        .and_then(|v| {
                            v.as_object().map(|obj| {
                                obj.iter()
                                    .filter_map(|(icon, list)| {
                                        let uids: Vec<String> = list
                                            .as_array()?
                                            .iter()
                                            .filter_map(|u| u.as_str())
                                            .filter(|uid| !uid.is_empty())
                                            .map(str::to_string)
                                            .collect();
                                        Some((icon.clone(), uids))
                                    })
                                    .collect()
                            })
                        })
                        .unwrap_or_default();

                    if reactions_map.is_empty()
                        && raw.msg_type != "chat.undo"
                        && raw.msg_type != "recall"
                        && (!raw.msg_id.is_empty() || !raw.cli_msg_id.is_empty())
                        && let Some(rebuilt) = Self::recompute_reactions_from_ledger_in_thread(
                            conn,
                            thread_id,
                            &raw.msg_id,
                            &raw.cli_msg_id,
                        )
                        && !rebuilt.is_empty()
                    {
                        let json_str =
                            serde_json::to_string(&rebuilt).unwrap_or_else(|_| "{}".into());
                        reactions_map = rebuilt;
                        repairs.push((raw.row_id, json_str));
                    }

                    let mut reaction_users = BTreeMap::new();
                    for uids in reactions_map.values() {
                        for uid in uids {
                            if uid.is_empty() || reaction_users.contains_key(uid) {
                                continue;
                            }
                            reaction_users
                                .insert(uid.clone(), names.get(uid).cloned().unwrap_or_default());
                        }
                    }

                    let (seen, delivered) = if raw.direction == "me"
                        && let Ok(mid_num) = raw.msg_id.parse::<i64>()
                        && mid_num > 0
                    {
                        let is_seen = max_seen_id > 0 && mid_num <= max_seen_id;
                        let is_deliv =
                            is_seen || (max_deliver_id > 0 && mid_num <= max_deliver_id);
                        (Some(is_seen), Some(is_deliv))
                    } else {
                        (None, None)
                    };

                    out.push(StoredHistoryRow {
                        from: raw.direction,
                        text: final_text,
                        sender: raw.raw_sender,
                        sender_uid,
                        ts: raw.ts,
                        msg_type: raw.msg_type,
                        content: raw.content,
                        msg_id: raw.msg_id,
                        cli_msg_id: raw.cli_msg_id,
                        starred: raw.starred,
                        reactions: reactions_map,
                        reaction_users,
                        hidden: raw.hidden,
                        seen,
                        delivered,
                    });
                }
                if order_desc {
                    out.reverse();
                }
                Ok((out, repairs))
            },
        )??;

        if !repaired_reactions.is_empty()
            && self.current_db_gen() == start_gen
            && let Ok(mut wconn) = self.lock()
            && self.current_db_gen() == start_gen
            && let Ok(tx) =
                wconn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        {
            if let Ok(mut upd) =
                tx.prepare_cached("UPDATE messages SET reactions = ?1 WHERE id = ?2")
            {
                for (row_id, json_str) in repaired_reactions {
                    let _ = upd.execute(rusqlite::params![json_str, row_id]);
                }
            }
            let _ = tx.commit();
        }

        Ok(out)
    }

    /// Typed history query implementing [`zalo_domain::ports::storage::MessageRepository::history`].
    pub(crate) fn history_rows(
        &self,
        thread_id: &str,
        before_ts: Option<i64>,
        limit: usize,
    ) -> Vec<StoredMessageRow> {
        let before = before_ts.unwrap_or(i64::MAX);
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
                "SELECT direction, COALESCE(sender,''), COALESCE(sender_uid,''), text, ts,
                        COALESCE(msg_type,''), COALESCE(content,''), COALESCE(msg_id,''), COALESCE(cli_msg_id,'')
                 FROM messages
                 WHERE thread_id = ?1 AND ts < ?2 AND COALESCE(trashed,0) = 0
                 ORDER BY ts DESC, id DESC LIMIT ?3",
            ) else {
                return Vec::new();
            };
            let Ok(rows) = stmt.query_map(
                rusqlite::params![thread_id, before, limit as i64],
                |r| {
                    Ok(StoredMessageRow {
                        thread_id: thread_id.to_string(),
                        direction: r.get(0)?,
                        sender: r.get(1)?,
                        sender_uid: r.get(2)?,
                        text: r.get(3)?,
                        ts: r.get(4)?,
                        msg_type: r.get(5)?,
                        content: r.get(6)?,
                        msg_id: r.get::<_, String>(7).ok().filter(|s| !s.is_empty()),
                        cli_msg_id: r.get::<_, String>(8).ok().filter(|s| !s.is_empty()),
                    })
                },
            ) else {
                return Vec::new();
            };
            let mut out: Vec<StoredMessageRow> = rows
                .flatten()
                .filter(|r| {
                    r.msg_type != "chat.delete"
                        && !is_deleted_in_thread(
                            &deleted,
                            thread_id,
                            r.msg_id.as_deref().unwrap_or(""),
                            r.cli_msg_id.as_deref().unwrap_or(""),
                            r.ts,
                        )
                })
                .map(|mut r| {
                    if should_decode_text(&r.msg_type, &r.content, &r.text)
                        && let Some(decoded) = decode_action_text(&r.msg_type, &r.content, &r.text)
                        && !decoded.trim().is_empty()
                    {
                        r.text = decoded;
                    }
                    r
                })
                .collect();
            out.reverse();
            out
        })
        .unwrap_or_default()
    }

    /// Read the context window around `target_ts` (`before` older/equal + `after` newer messages).
    /// Returns `(messages_asc, has_older, has_newer)`.
    pub fn history_around(
        &self,
        thread_id: &str,
        target_ts: i64,
        before: usize,
        after: usize,
    ) -> Result<(Vec<StoredHistoryRow>, bool, bool), String> {
        let before_n = before.clamp(1, 200);
        let after_n = after.clamp(0, 200);
        let mut older = self.history(
            thread_id,
            Some(target_ts.saturating_add(1)),
            None,
            (before_n + 1) as u32,
        )?;
        let has_older = older.len() > before_n;
        if has_older {
            let excess = older.len() - before_n;
            older.drain(..excess);
        }
        let mut newer = if after_n > 0 {
            self.history(thread_id, None, Some(target_ts), (after_n + 1) as u32)?
        } else {
            Vec::new()
        };
        let has_newer = newer.len() > after_n;
        if has_newer {
            newer.truncate(after_n);
        }
        older.extend(newer);
        Ok((older, has_older, has_newer))
    }
}
