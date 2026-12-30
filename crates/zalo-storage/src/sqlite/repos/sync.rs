//! Sync partition batch persistence, incremental watermarks (`sync_watermarks`), and `local_msg_map`.

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use zalo_content::text::{deleted_ids_from_content, recalled_ids_from_content};

use super::messages::{delete_messages_in_thread_conn, recall_messages_in_thread_conn};
use super::{
    MAX_DELETED_TOMBSTONES, MAX_IDS_PER_NOTICE, build_recalled_content, compact_message_content,
    content_dedupe_prefix, infer_sender_uid, is_deleted_in_thread, is_generic_media_label,
    load_deleted_ids_from_conn, now_seconds, refresh_conversation_last_in_conn, valid_msg_id,
};
use crate::sqlite::{Db, SyncConvUpdate, SyncMsgRow};

fn cli_dedupe_compatible(
    dir_a: &str,
    suid_a: &str,
    mid_a: Option<&str>,
    dir_b: &str,
    suid_b: &str,
    mid_b: Option<&str>,
) -> bool {
    let dir_ok = dir_a.is_empty() || dir_b.is_empty() || dir_a == dir_b;
    let suid_ok = suid_a.is_empty() || suid_b.is_empty() || suid_a == suid_b;
    let mid_ok = match (mid_a, mid_b) {
        (Some(a), Some(b)) => a == b,
        _ => true,
    };
    dir_ok && suid_ok && mid_ok
}

fn record_seen_cli(
    seen_cli_ids: &mut HashMap<String, Vec<(String, String, Option<String>)>>,
    cid: &str,
    direction: &str,
    sender_uid: &str,
    clean_mid: Option<&str>,
) {
    seen_cli_ids.entry(cid.to_string()).or_default().push((
        direction.to_string(),
        sender_uid.to_string(),
        clean_mid.map(str::to_string),
    ));
}

impl Db {
    /// Persist an entire sync message partition (up to 2,000 messages) in chunked `Immediate`
    /// transactions using an in-memory `HashSet` for dedupe + prepared `INSERT`.
    pub fn save_sync_partition_batch(
        &self,
        thread_id: &str,
        rows: &[SyncMsgRow],
        conv: Option<&SyncConvUpdate>,
    ) -> u64 {
        let db_gen = self.current_db_gen();
        self.save_sync_partition_batch_for_gen(thread_id, rows, conv, db_gen)
    }

    /// Generation-bound variant of [`Db::save_sync_partition_batch`]: checks `self.current_db_gen() == expected_db_gen`
    /// after every lock acquisition and strictly scopes deletes, recalls, and `cli_msg_id` matching to `thread_id`.
    pub fn save_sync_partition_batch_for_gen(
        &self,
        thread_id: &str,
        rows: &[SyncMsgRow],
        conv: Option<&SyncConvUpdate>,
        expected_db_gen: u64,
    ) -> u64 {
        let tid = thread_id.trim();
        if tid.is_empty()
            || tid == "0"
            || rows.is_empty()
            || self.current_db_gen() != expected_db_gen
        {
            return 0;
        }

        let mut batch_delete_ids: HashSet<String> = HashSet::new();
        let mut recalled_ids: HashSet<String> = HashSet::new();
        let mut recall_requests: Vec<(String, String, String)> = Vec::new();
        let mut present_target_ids: HashSet<String> = HashSet::new();

        for r in rows {
            let is_del_row = r.msg_type == "chat.delete" || !r.delete_ids.is_empty();
            if is_del_row {
                for did in &r.delete_ids {
                    let d = did.trim();
                    if !d.is_empty() && d != "0" {
                        batch_delete_ids.insert(d.to_string());
                    }
                }
                if r.msg_type == "chat.delete" && !r.content.is_empty() {
                    for did in deleted_ids_from_content(&r.content)
                        .into_iter()
                        .take(MAX_IDS_PER_NOTICE)
                    {
                        let d = did.trim();
                        if !d.is_empty() && d != "0" {
                            batch_delete_ids.insert(d.to_string());
                        }
                    }
                }
                continue;
            }
            let content_recalls = if r.msg_type == "chat.undo" || r.msg_type == "recall" {
                recalled_ids_from_content(&r.content)
            } else {
                Vec::new()
            };
            let is_recall_notice = !r.recall_ids.is_empty() || !content_recalls.is_empty();
            if is_recall_notice {
                let eff_suid = infer_sender_uid(&r.direction, &r.sender, &r.sender_uid, &r.content);
                for rid in r
                    .recall_ids
                    .iter()
                    .chain(content_recalls.iter())
                    .take(MAX_IDS_PER_NOTICE)
                {
                    let clean = rid.trim();
                    if !clean.is_empty() && clean != "0" && recalled_ids.insert(clean.to_string()) {
                        recall_requests.push((
                            clean.to_string(),
                            eff_suid.clone(),
                            r.direction.clone(),
                        ));
                    }
                }
            } else {
                if let Some(mid) = valid_msg_id(r.msg_id.as_deref()) {
                    present_target_ids.insert(mid.to_string());
                }
                if let Some(cid) = valid_msg_id(r.cli_msg_id.as_deref()) {
                    present_target_ids.insert(cid.to_string());
                }
            }
        }

        if !batch_delete_ids.is_empty() {
            let del_list: Vec<String> = batch_delete_ids.iter().cloned().collect();
            if let Ok(mut conn) = self.lock() {
                if self.current_db_gen() != expected_db_gen {
                    return 0;
                }
                let del_res = if let Ok(tx) =
                    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                {
                    let (_, tombstones, pruned) =
                        delete_messages_in_thread_conn(&tx, tid, &del_list, true);
                    if tx.commit().is_ok() {
                        Some((tombstones, pruned))
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some((tombstones, pruned)) = del_res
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
            } else {
                return 0;
            }
        }
        let mut recalled_existing_keys: HashSet<String> = HashSet::new();
        if !recall_requests.is_empty() {
            if let Ok(mut conn) = self.lock() {
                if self.current_db_gen() != expected_db_gen {
                    return 0;
                }
                if let Ok(tx) =
                    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
                {
                    for (rid, suid, dir) in &recall_requests {
                        if recall_messages_in_thread_conn(
                            &tx,
                            tid,
                            std::slice::from_ref(rid),
                            Some(suid),
                            Some(dir),
                        ) > 0
                        {
                            recalled_existing_keys.insert(rid.clone());
                        }
                    }
                    let _ = tx.commit();
                }
            } else {
                return 0;
            }
        }

        const SUB_CHUNK: usize = 500;
        let total_chunks = rows.len().div_ceil(SUB_CHUNK);
        let mut total_inserted: u64 = 0;
        let mut seen_msg_ids: HashSet<String> = HashSet::with_capacity(rows.len());
        let mut seen_cli_ids: HashMap<String, Vec<(String, String, Option<String>)>> =
            HashMap::with_capacity(rows.len());
        let mut thread_had_prior_rows: Option<bool> = None;

        for (chunk_idx, chunk) in rows.chunks(SUB_CHUNK).enumerate() {
            let is_last = chunk_idx + 1 == total_chunks;
            let Ok(mut conn) = self.lock() else {
                break;
            };
            if self.current_db_gen() != expected_db_gen {
                break;
            }
            // Refresh tombstones under the writer lock for every sub-chunk (closes TOCTOU).
            let deleted_snapshot: HashSet<String> = self
                .deleted_ids
                .lock()
                .ok()
                .map(|g| g.clone())
                .unwrap_or_default();
            let trashed_snapshot: HashSet<String> = self
                .trashed_or_hidden_ids
                .lock()
                .ok()
                .map(|g| g.clone())
                .unwrap_or_default();
            let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            else {
                break;
            };
            let check_db_existing = *thread_had_prior_rows.get_or_insert_with(|| {
                tx.query_row(
                    "SELECT 1 FROM messages WHERE thread_id = ?1 LIMIT 1",
                    rusqlite::params![tid],
                    |_| Ok(true),
                )
                .unwrap_or(false)
            });

            let mut min_ts = i64::MAX;
            let mut max_ts = i64::MIN;
            if check_db_existing {
                for r in chunk {
                    if r.msg_type == "chat.delete" || !r.delete_ids.is_empty() {
                        continue;
                    }
                    if r.ts < min_ts {
                        min_ts = r.ts;
                    }
                    if r.ts > max_ts {
                        max_ts = r.ts;
                    }
                }
            }
            let mut seen_exact: HashSet<(i64, String, String)> = HashSet::new();
            let mut seen_media_exact: HashSet<(i64, String, String)> = HashSet::new();
            if check_db_existing
                && min_ts <= max_ts
                && let Ok(mut st) = tx.prepare_cached(
                    "SELECT ts, direction, COALESCE(text,''), COALESCE(msg_type,''), COALESCE(content,'')
                     FROM messages WHERE thread_id = ?1 AND ts >= ?2 AND ts <= ?3",
                )
                && let Ok(iter) = st.query_map(rusqlite::params![tid, min_ts, max_ts], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                    ))
                })
            {
                for (ts, dir, text, mtype, content) in iter.flatten() {
                    if !is_generic_media_label(&text) {
                        seen_exact.insert((ts, dir, text));
                    } else {
                        let pfx = content_dedupe_prefix(&content);
                        if !pfx.is_empty() {
                            seen_media_exact.insert((ts, mtype, pfx));
                        }
                    }
                }
            }

            let mut inserted: u64 = 0;
            {
                let Ok(mut ins) = tx.prepare_cached(
                    "INSERT INTO messages (thread_id, direction, sender, sender_uid, text, ts, msg_id, cli_msg_id, msg_type, content)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                ) else {
                    break;
                };
                let mut chk_mid = tx
                    .prepare_cached(
                        "SELECT id, COALESCE(msg_type,''), COALESCE(content,''), COALESCE(text,'')
                         FROM messages WHERE msg_id = ?1 AND thread_id = ?2 LIMIT 1",
                    )
                    .ok();
                let mut chk_cid = tx
                    .prepare_cached(
                        "SELECT id, COALESCE(msg_type,''), COALESCE(content,''),
                                COALESCE(msg_id,''), COALESCE(direction,''), COALESCE(sender_uid,''),
                                COALESCE(text,'')
                         FROM messages WHERE cli_msg_id = ?1 AND thread_id = ?2 LIMIT 10",
                    )
                    .ok();
                let mut backfill_existing = tx
                    .prepare_cached(
                        "UPDATE messages SET
                             msg_id = COALESCE(NULLIF(NULLIF(msg_id, ''), '0'), ?1),
                             cli_msg_id = COALESCE(NULLIF(NULLIF(cli_msg_id, ''), '0'), ?2),
                             sender_uid = COALESCE(NULLIF(sender_uid, ''), ?3),
                             content = CASE WHEN ?4 != '' THEN ?4 ELSE content END,
                             msg_type = CASE WHEN ?5 != '' THEN ?5 ELSE msg_type END,
                             text = CASE WHEN ?6 != '' THEN ?6 ELSE text END
                         WHERE id = ?7",
                    )
                    .ok();

                for r in chunk {
                    if r.msg_type == "chat.delete" || !r.delete_ids.is_empty() {
                        continue;
                    }
                    let clean_mid = valid_msg_id(r.msg_id.as_deref());
                    let clean_cid = valid_msg_id(r.cli_msg_id.as_deref());
                    let is_tombstoned = !deleted_snapshot.is_empty()
                        && is_deleted_in_thread(
                            &deleted_snapshot,
                            tid,
                            clean_mid.unwrap_or(""),
                            clean_cid.unwrap_or(""),
                            r.ts,
                        );
                    if clean_mid.is_some_and(|m| batch_delete_ids.contains(m))
                        || clean_cid.is_some_and(|c| batch_delete_ids.contains(c))
                        || is_tombstoned
                    {
                        continue;
                    }

                    let extra_recalls = if r.msg_type == "chat.undo" || r.msg_type == "recall" {
                        recalled_ids_from_content(&r.content)
                    } else {
                        Vec::new()
                    };
                    if !r.recall_ids.is_empty() || !extra_recalls.is_empty() {
                        let matched_target = r
                            .recall_ids
                            .iter()
                            .chain(extra_recalls.iter())
                            .map(|s| s.trim())
                            .any(|rid| {
                                !rid.is_empty()
                                    && (recalled_existing_keys.contains(rid)
                                        || present_target_ids.contains(rid))
                            });
                        if matched_target {
                            continue;
                        }
                    }

                    let eff_sender_uid =
                        infer_sender_uid(&r.direction, &r.sender, &r.sender_uid, &r.content);
                    let compacted_content = compact_message_content(&r.content);
                    let is_incoming_recall = r.msg_type == "chat.undo" || r.msg_type == "recall";

                    if let Some(mid) = clean_mid {
                        if seen_msg_ids.contains(mid) {
                            continue;
                        }
                        let found_db = if check_db_existing {
                            chk_mid.as_mut().and_then(|s| {
                                s.query_row(rusqlite::params![mid, tid], |row| {
                                    Ok((
                                        row.get::<_, i64>(0)?,
                                        row.get::<_, String>(1)?,
                                        row.get::<_, String>(2)?,
                                        row.get::<_, String>(3)?,
                                    ))
                                })
                                .ok()
                            })
                        } else {
                            None
                        };
                        if let Some((row_id, old_mtype, old_content, old_text)) = found_db {
                            let (backfill_content, backfill_mtype, backfill_text) = if (old_mtype
                                == "chat.undo"
                                || old_mtype == "recall")
                                && !is_incoming_recall
                                && !old_content.contains("\"orig_text\"")
                            {
                                (
                                    build_recalled_content(
                                        &r.msg_type,
                                        &r.text,
                                        &compacted_content,
                                    ),
                                    String::new(),
                                    String::new(),
                                )
                            } else if old_mtype != "chat.undo"
                                && old_mtype != "recall"
                                && !is_incoming_recall
                            {
                                let old_is_e2ee = old_text
                                    == zalo_content::text::E2EE_PLACEHOLDER_VI
                                    || zalo_content::text::is_e2ee_ciphertext(&old_text)
                                    || zalo_content::text::is_e2ee_ciphertext(&old_content);
                                let new_is_plain = !r.text.trim().is_empty()
                                    && r.text != zalo_content::text::E2EE_PLACEHOLDER_VI
                                    && !zalo_content::text::is_e2ee_ciphertext(&r.text)
                                    && !zalo_content::text::is_e2ee_ciphertext(&compacted_content);
                                let upgrading_e2ee = old_is_e2ee && new_is_plain;
                                let next_content =
                                    if upgrading_e2ee && !compacted_content.is_empty() {
                                        compacted_content.clone()
                                    } else {
                                        let merged = Self::merge_message_content(
                                            &old_content,
                                            &compacted_content,
                                        );
                                        if merged != old_content {
                                            merged
                                        } else {
                                            String::new()
                                        }
                                    };
                                let next_mtype = if upgrading_e2ee
                                    || ((old_mtype.is_empty() || old_mtype == "webchat")
                                        && !r.msg_type.is_empty()
                                        && r.msg_type != "webchat")
                                {
                                    r.msg_type.clone()
                                } else {
                                    String::new()
                                };
                                let next_text = if upgrading_e2ee {
                                    r.text.clone()
                                } else {
                                    String::new()
                                };
                                (next_content, next_mtype, next_text)
                            } else {
                                (String::new(), String::new(), String::new())
                            };
                            if let Some(ref mut bf) = backfill_existing {
                                let _ = bf.execute(rusqlite::params![
                                    clean_mid,
                                    clean_cid,
                                    eff_sender_uid,
                                    backfill_content,
                                    backfill_mtype,
                                    backfill_text,
                                    row_id,
                                ]);
                            }
                            seen_msg_ids.insert(mid.to_string());
                            if let Some(cid) = clean_cid {
                                record_seen_cli(
                                    &mut seen_cli_ids,
                                    cid,
                                    &r.direction,
                                    &eff_sender_uid,
                                    clean_mid,
                                );
                            }
                            continue;
                        }
                    }

                    if let Some(cid) = clean_cid {
                        if seen_cli_ids.get(cid).is_some_and(|entries| {
                            entries.iter().any(|(odir, osuid, ex_mid)| {
                                cli_dedupe_compatible(
                                    odir,
                                    osuid,
                                    ex_mid.as_deref(),
                                    &r.direction,
                                    &eff_sender_uid,
                                    clean_mid,
                                )
                            })
                        }) {
                            continue;
                        }
                        let found_db = if check_db_existing {
                            chk_cid.as_mut().and_then(|s| {
                                let rows_iter = s
                                    .query_map(rusqlite::params![cid, tid], |row| {
                                        Ok((
                                            row.get::<_, i64>(0)?,
                                            row.get::<_, String>(1)?,
                                            row.get::<_, String>(2)?,
                                            row.get::<_, String>(3)?,
                                            row.get::<_, String>(4)?,
                                            row.get::<_, String>(5)?,
                                            row.get::<_, String>(6)?,
                                        ))
                                    })
                                    .ok()?;
                                rows_iter
                                    .flatten()
                                    .find(|(_, _, _, omid, odir, osuid, _)| {
                                        cli_dedupe_compatible(
                                            odir,
                                            osuid,
                                            valid_msg_id(Some(omid)),
                                            &r.direction,
                                            &eff_sender_uid,
                                            clean_mid,
                                        )
                                    })
                                    .map(|(id, mt, cnt, _, _, _, txt)| (id, mt, cnt, txt))
                            })
                        } else {
                            None
                        };
                        if let Some((row_id, old_mtype, old_content, old_text)) = found_db {
                            let (backfill_content, backfill_mtype, backfill_text) = if (old_mtype
                                == "chat.undo"
                                || old_mtype == "recall")
                                && !is_incoming_recall
                                && !old_content.contains("\"orig_text\"")
                            {
                                (
                                    build_recalled_content(
                                        &r.msg_type,
                                        &r.text,
                                        &compacted_content,
                                    ),
                                    String::new(),
                                    String::new(),
                                )
                            } else if old_mtype != "chat.undo"
                                && old_mtype != "recall"
                                && !is_incoming_recall
                            {
                                let old_is_e2ee = old_text
                                    == zalo_content::text::E2EE_PLACEHOLDER_VI
                                    || zalo_content::text::is_e2ee_ciphertext(&old_text)
                                    || zalo_content::text::is_e2ee_ciphertext(&old_content);
                                let new_is_plain = !r.text.trim().is_empty()
                                    && r.text != zalo_content::text::E2EE_PLACEHOLDER_VI
                                    && !zalo_content::text::is_e2ee_ciphertext(&r.text)
                                    && !zalo_content::text::is_e2ee_ciphertext(&compacted_content);
                                let upgrading_e2ee = old_is_e2ee && new_is_plain;
                                let next_content =
                                    if upgrading_e2ee && !compacted_content.is_empty() {
                                        compacted_content.clone()
                                    } else {
                                        let merged = Self::merge_message_content(
                                            &old_content,
                                            &compacted_content,
                                        );
                                        if merged != old_content {
                                            merged
                                        } else {
                                            String::new()
                                        }
                                    };
                                let next_mtype = if upgrading_e2ee
                                    || ((old_mtype.is_empty() || old_mtype == "webchat")
                                        && !r.msg_type.is_empty()
                                        && r.msg_type != "webchat")
                                {
                                    r.msg_type.clone()
                                } else {
                                    String::new()
                                };
                                let next_text = if upgrading_e2ee {
                                    r.text.clone()
                                } else {
                                    String::new()
                                };
                                (next_content, next_mtype, next_text)
                            } else {
                                (String::new(), String::new(), String::new())
                            };
                            if let Some(ref mut bf) = backfill_existing {
                                let _ = bf.execute(rusqlite::params![
                                    clean_mid,
                                    clean_cid,
                                    eff_sender_uid,
                                    backfill_content,
                                    backfill_mtype,
                                    backfill_text,
                                    row_id,
                                ]);
                            }
                            record_seen_cli(
                                &mut seen_cli_ids,
                                cid,
                                &r.direction,
                                &eff_sender_uid,
                                clean_mid,
                            );
                            if let Some(mid) = clean_mid {
                                seen_msg_ids.insert(mid.to_string());
                            }
                            continue;
                        }
                    }

                    let targeted_by_recall = clean_mid.is_some_and(|m| recalled_ids.contains(m))
                        || clean_cid.is_some_and(|c| recalled_ids.contains(c));
                    let (eff_text, eff_mtype, eff_content) =
                        if targeted_by_recall || is_incoming_recall {
                            (
                                "Tin nhắn đã được thu hồi",
                                "chat.undo",
                                build_recalled_content(&r.msg_type, &r.text, &compacted_content),
                            )
                        } else {
                            (r.text.as_str(), r.msg_type.as_str(), compacted_content)
                        };

                    let generic_label = is_generic_media_label(eff_text);
                    let media_pfx = if generic_label {
                        content_dedupe_prefix(&eff_content)
                    } else {
                        String::new()
                    };
                    if !generic_label {
                        if seen_exact.contains(&(r.ts, r.direction.clone(), eff_text.to_string())) {
                            continue;
                        }
                    } else if !media_pfx.is_empty()
                        && seen_media_exact.contains(&(
                            r.ts,
                            eff_mtype.to_string(),
                            media_pfx.clone(),
                        ))
                    {
                        continue;
                    }
                    if ins
                        .execute(rusqlite::params![
                            tid,
                            r.direction,
                            r.sender,
                            eff_sender_uid,
                            eff_text,
                            r.ts,
                            clean_mid,
                            clean_cid,
                            eff_mtype,
                            eff_content,
                        ])
                        .is_ok()
                    {
                        inserted += 1;
                        if let Some(mid) = clean_mid {
                            seen_msg_ids.insert(mid.to_string());
                        }
                        if let Some(cid) = clean_cid {
                            record_seen_cli(
                                &mut seen_cli_ids,
                                cid,
                                &r.direction,
                                &eff_sender_uid,
                                clean_mid,
                            );
                        }
                        if !generic_label {
                            seen_exact.insert((r.ts, r.direction.clone(), eff_text.to_string()));
                        } else if !media_pfx.is_empty() {
                            seen_media_exact.insert((r.ts, eff_mtype.to_string(), media_pfx));
                        }
                    }
                }
            }

            if is_last && let Some(c) = conv {
                let now = now_seconds();
                if !c.name.trim().is_empty() {
                    let _ = tx.execute(
                        "INSERT INTO user_names (uid, name) VALUES (?1, ?2)
                         ON CONFLICT(uid) DO UPDATE SET name = excluded.name",
                        rusqlite::params![tid, c.name.trim()],
                    );
                }
                let ctype = if c.conv_type.trim().is_empty() {
                    "unknown"
                } else {
                    c.conv_type.trim()
                };
                let _ = tx.execute(
                    "INSERT INTO conversations (id, name, avatar, conv_type, updated_at)
                     VALUES (?1, ?2, '', ?3, ?4)
                     ON CONFLICT(id) DO UPDATE SET
                        name = CASE WHEN trim(excluded.name) = '' THEN conversations.name ELSE excluded.name END,
                        conv_type = CASE
                            WHEN excluded.conv_type = 'unknown' THEN conversations.conv_type
                            WHEN excluded.conv_type = 'cloud' AND conversations.conv_type IN ('unknown', 'user', 'stranger') THEN 'cloud'
                            WHEN excluded.conv_type = 'oa' AND conversations.conv_type IN ('unknown', 'user', 'stranger') THEN 'oa'
                            WHEN excluded.conv_type = 'group' AND conversations.conv_type IN ('unknown', 'user', 'stranger') THEN 'group'
                            WHEN conversations.conv_type IN ('unknown', 'stranger') OR excluded.conv_type = conversations.conv_type THEN excluded.conv_type
                            ELSE conversations.conv_type END,
                        updated_at = excluded.updated_at",
                    rusqlite::params![tid, c.name.trim(), ctype, now],
                );
                if c.hint_oa {
                    let _ = tx.execute(
                        "UPDATE conversations SET conv_type = 'oa' WHERE id = ?1 AND conv_type = 'unknown'",
                        rusqlite::params![tid],
                    );
                }
                if c.last_ts > 0 {
                    let lmid = valid_msg_id(Some(&c.last_msg_id));
                    let lcid = valid_msg_id(Some(&c.last_cli_msg_id));
                    let last_deleted = is_deleted_in_thread(
                        &deleted_snapshot,
                        tid,
                        lmid.unwrap_or(""),
                        lcid.unwrap_or(""),
                        c.last_ts,
                    ) || lmid.is_some_and(|m| batch_delete_ids.contains(m))
                        || lcid.is_some_and(|ci| batch_delete_ids.contains(ci));
                    let last_trashed_or_hidden = is_deleted_in_thread(
                        &trashed_snapshot,
                        tid,
                        lmid.unwrap_or(""),
                        lcid.unwrap_or(""),
                        c.last_ts,
                    );
                    let last_recalled = lmid.is_some_and(|m| recalled_ids.contains(m))
                        || lcid.is_some_and(|ci| recalled_ids.contains(ci));
                    let db_row_suppressed = {
                        let by_mid = lmid.is_some_and(|m| {
                            tx.query_row(
                                "SELECT 1 FROM messages
                                 WHERE thread_id = ?1 AND msg_id = ?2
                                   AND (COALESCE(hidden,0) != 0 OR COALESCE(trashed,0) != 0
                                        OR COALESCE(msg_type,'') IN ('chat.undo','recall','chat.delete'))
                                 LIMIT 1",
                                rusqlite::params![tid, m],
                                |_| Ok(true),
                            )
                            .unwrap_or(false)
                        });
                        let by_cid = !by_mid
                            && lcid.is_some_and(|ci| {
                                tx.query_row(
                                    "SELECT 1 FROM messages
                                     WHERE thread_id = ?1 AND cli_msg_id = ?2
                                       AND (COALESCE(hidden,0) != 0 OR COALESCE(trashed,0) != 0
                                            OR COALESCE(msg_type,'') IN ('chat.undo','recall','chat.delete'))
                                     LIMIT 1",
                                    rusqlite::params![tid, ci],
                                    |_| Ok(true),
                                )
                                .unwrap_or(false)
                            });
                        by_mid || by_cid
                    };
                    if last_deleted || last_trashed_or_hidden || last_recalled || db_row_suppressed
                    {
                        refresh_conversation_last_in_conn(&tx, tid);
                    } else {
                        let _ = tx.execute(
                            "UPDATE conversations SET
                                last_text = CASE WHEN ?2 >= last_ts AND trim(?3) != '' THEN ?3 ELSE last_text END,
                                last_msg_type = CASE WHEN ?2 >= last_ts AND trim(?4) != '' THEN ?4 ELSE last_msg_type END,
                                last_ts = CASE WHEN ?2 >= last_ts THEN ?2 ELSE last_ts END,
                                last_msg_id = CASE WHEN ?2 >= last_ts AND trim(?5) != '' THEN ?5 ELSE last_msg_id END,
                                last_cli_msg_id = CASE WHEN ?2 >= last_ts AND trim(?6) != '' THEN ?6 ELSE last_cli_msg_id END,
                                updated_at = ?7
                             WHERE id = ?1",
                            rusqlite::params![
                                tid,
                                c.last_ts,
                                c.last_label.trim(),
                                c.last_msg_type.trim(),
                                c.last_msg_id.trim(),
                                c.last_cli_msg_id.trim(),
                                now,
                            ],
                        );
                    }
                }
            }

            if tx.commit().is_ok() {
                total_inserted += inserted;
            }
            drop(conn);
            if !is_last {
                std::thread::yield_now();
            }
        }
        total_inserted
    }

    /// Read all incremental sync watermarks: `partition_key -> (synced_min_ts, synced_max_ts, full_synced)`.
    pub fn get_sync_watermarks(&self) -> HashMap<String, (i64, i64, bool)> {
        self.with_read(|conn| {
            let mut out = HashMap::new();
            let Ok(mut st) = conn.prepare_cached(
                "SELECT partition_key, synced_min_ts, synced_max_ts, full_synced FROM sync_watermarks",
            ) else {
                return out;
            };
            if let Ok(rows) = st.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)? != 0,
                ))
            }) {
                for (k, min_ts, max_ts, full) in rows.flatten() {
                    if !k.trim().is_empty() {
                        out.insert(k, (min_ts, max_ts, full));
                    }
                }
            }
            out
        })
        .unwrap_or_default()
    }

    /// Update the sync watermark for a conversation (keep smallest min, largest max, monotonically upgrade `full_synced`).
    pub fn upsert_sync_watermark(
        &self,
        partition_key: &str,
        thread_id: &str,
        min_ts: i64,
        max_ts: i64,
        mark_full: bool,
    ) {
        let db_gen = self.current_db_gen();
        let _ = self.upsert_sync_watermark_for_gen(
            partition_key,
            thread_id,
            min_ts,
            max_ts,
            mark_full,
            db_gen,
        );
    }

    /// Generation-bound variant of [`Db::upsert_sync_watermark`]: aborts if `db_gen` changed.
    pub fn upsert_sync_watermark_for_gen(
        &self,
        partition_key: &str,
        thread_id: &str,
        min_ts: i64,
        max_ts: i64,
        mark_full: bool,
        expected_db_gen: u64,
    ) -> bool {
        let key = partition_key.trim();
        if key.is_empty() || self.current_db_gen() != expected_db_gen {
            return false;
        }
        let Ok(conn) = self.lock() else {
            return false;
        };
        if self.current_db_gen() != expected_db_gen {
            return false;
        }
        let now = now_seconds();
        let full_i = i64::from(mark_full);
        conn.execute(
            "INSERT INTO sync_watermarks (partition_key, thread_id, synced_min_ts, synced_max_ts, full_synced, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(partition_key) DO UPDATE SET
                thread_id = CASE WHEN trim(excluded.thread_id) != '' THEN excluded.thread_id ELSE sync_watermarks.thread_id END,
                synced_min_ts = CASE
                    WHEN excluded.synced_min_ts > 0 AND (sync_watermarks.synced_min_ts = 0 OR excluded.synced_min_ts < sync_watermarks.synced_min_ts)
                    THEN excluded.synced_min_ts
                    ELSE sync_watermarks.synced_min_ts END,
                synced_max_ts = CASE
                    WHEN excluded.synced_max_ts > sync_watermarks.synced_max_ts
                    THEN excluded.synced_max_ts
                    ELSE sync_watermarks.synced_max_ts END,
                full_synced = CASE WHEN excluded.full_synced = 1 THEN 1 ELSE sync_watermarks.full_synced END,
                updated_at = excluded.updated_at",
            rusqlite::params![key, thread_id.trim(), min_ts.max(0), max_ts.max(0), full_i, now],
        )
        .is_ok()
    }

    /// Clear all watermarks, offline gaps, and failed partitions to trigger a full resync from scratch.
    pub fn clear_sync_watermarks(&self) {
        if let Ok(mut conn) = self.lock()
            && let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        {
            let _ = tx.execute("DELETE FROM sync_watermarks", []);
            let _ = tx.execute("DELETE FROM sync_gaps", []);
            let _ = tx.execute("DELETE FROM sync_failed_partitions", []);
            let _ = tx.commit();
        }
    }

    /// Last-known message watermarks for up to 60 most recent conversations (`{"threadId":"msgId"}`).
    pub fn local_msg_map(&self) -> String {
        self.local_latest_ts_and_msg_map(
            Self::LOCAL_MSG_MAP_MAX_THREADS,
            Self::LOCAL_MSG_MAP_MAX_BYTES,
        )
        .0
    }

    /// Return `(json_map, local_latest_ts)` capped to `max_threads` and `max_json_bytes` to avoid HTTP 414.
    pub fn local_latest_ts_and_msg_map(
        &self,
        max_threads: usize,
        max_json_bytes: usize,
    ) -> (String, HashMap<String, i64>) {
        self.with_read(|conn| {
            let mut tids: Vec<String> = Vec::new();
            // Loose index skip-scan over `idx_messages_thread_ts_id(thread_id, ts DESC, id DESC)`:
            // O(K log N) B-tree seeks instead of O(N) full index scan across all messages.
            if let Ok(mut st) = conn.prepare_cached(
                "WITH RECURSIVE tids(t) AS (
                     SELECT (SELECT MIN(thread_id) FROM messages)
                     UNION ALL
                     SELECT (SELECT MIN(thread_id) FROM messages WHERE thread_id > t)
                     FROM tids
                     WHERE t IS NOT NULL
                 )
                 SELECT t FROM tids WHERE t IS NOT NULL",
            ) && let Ok(rows) = st.query_map([], |r| r.get::<_, String>(0))
            {
                tids = rows.flatten().collect();
            }
            let mut local_ts = HashMap::with_capacity(tids.len());
            let mut candidates: Vec<(i64, String, String)> = Vec::with_capacity(tids.len());
            if let Ok(mut st_last) = conn.prepare_cached(
                "SELECT ts, msg_id FROM messages WHERE thread_id = ?1 ORDER BY ts DESC, id DESC LIMIT 1",
            ) {
                for tid in tids {
                    if let Ok((ts, mid_opt)) = st_last.query_row(rusqlite::params![&tid], |r| {
                        Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?))
                    }) {
                        if ts > 0 {
                            local_ts.insert(tid.clone(), ts);
                        }
                        if let Some(mid) = mid_opt
                            && !mid.trim().is_empty()
                        {
                            candidates.push((ts, tid, mid));
                        }
                    }
                }
            }
            candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            let cap = max_threads.min(candidates.len());
            let mut map = serde_json::Map::with_capacity(cap);
            let mut est_bytes: usize = 2;
            for (_, tid, mid) in candidates.into_iter().take(cap) {
                let entry_bytes = tid.len() + mid.len() + 6;
                if !map.is_empty() && est_bytes + entry_bytes > max_json_bytes {
                    break;
                }
                est_bytes += entry_bytes;
                map.insert(tid, Value::String(mid));
            }
            let json = serde_json::to_string(&map).unwrap_or_else(|_| "{}".into());
            (json, local_ts)
        })
        .unwrap_or_else(|_| ("{}".into(), HashMap::new()))
    }
}
