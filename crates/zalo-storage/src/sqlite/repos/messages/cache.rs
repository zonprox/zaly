//! Message insertion, deduplication, call-log merging, and anti-recall preservation.

use serde_json::Value;

use super::CacheMessage;
use crate::sqlite::Db;
use crate::sqlite::repos::{
    build_recalled_content, compact_message_content, content_dedupe_prefix, infer_sender_uid,
    is_generic_media_label, looks_like_global_id, valid_msg_id,
};

impl Db {
    /// Merge `old` and `new` content JSON: preserve `quote`/`mentions` and prefer the richer payload.
    pub(crate) fn merge_message_content(old: &str, new: &str) -> String {
        let old_t = old.trim();
        let new_t = new.trim();
        if new_t.is_empty() {
            return old.to_string();
        }
        if old_t.is_empty() {
            return new.to_string();
        }
        let old_v = serde_json::from_str::<Value>(old_t).ok();
        let new_v = serde_json::from_str::<Value>(new_t).ok();
        match (old_v, new_v) {
            (Some(Value::Object(mut o)), Some(Value::Object(mut n))) => {
                for keep_key in ["quote", "mentions"] {
                    if !n.contains_key(keep_key)
                        && let Some(v) = o.remove(keep_key)
                    {
                        n.insert(keep_key.into(), v);
                    }
                }
                if n.len() >= o.len() || new_t.len() >= old_t.len() {
                    Value::Object(n).to_string()
                } else {
                    for keep_key in ["quote", "mentions"] {
                        if !o.contains_key(keep_key)
                            && let Some(v) = n.remove(keep_key)
                        {
                            o.insert(keep_key.into(), v);
                        }
                    }
                    Value::Object(o).to_string()
                }
            }
            (Some(Value::Object(o)), None)
                if o.contains_key("quote") || o.contains_key("mentions") =>
            {
                old.to_string()
            }
            (None, Some(Value::Object(n)))
                if n.contains_key("quote") || n.contains_key("mentions") =>
            {
                new.to_string()
            }
            _ => {
                if new_t.len() > old_t.len() {
                    new.to_string()
                } else {
                    old.to_string()
                }
            }
        }
    }

    fn extract_call_id(content: &str) -> Option<String> {
        let v = serde_json::from_str::<Value>(content.trim()).ok()?;
        let pick = |obj: &Value| -> Option<String> {
            let raw = obj.get("callId").or_else(|| obj.get("call_id"))?;
            let s = match raw {
                Value::String(s) => s.trim().to_string(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            };
            if s.is_empty() || s == "0" {
                None
            } else {
                Some(s)
            }
        };
        if let Some(id) = pick(&v) {
            return Some(id);
        }
        match v.get("params") {
            Some(p @ Value::Object(_)) => pick(p),
            Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok().and_then(|p| pick(&p)),
            _ => None,
        }
    }

    pub(crate) fn extract_call_duration(content: &str) -> u64 {
        let Ok(v) = serde_json::from_str::<Value>(content.trim()) else {
            return 0;
        };
        let read_dur = |obj: &Value| -> u64 {
            obj.get("duration")
                .and_then(|x| {
                    x.as_u64()
                        .or_else(|| x.as_str().and_then(|s| s.parse().ok()))
                })
                .unwrap_or(0)
        };
        let top = read_dur(&v);
        if top > 0 {
            return top;
        }
        match v.get("params") {
            Some(p @ Value::Object(_)) => read_dur(p),
            Some(Value::String(s)) => serde_json::from_str::<Value>(s)
                .ok()
                .map(|p| read_dur(&p))
                .unwrap_or(0),
            _ => 0,
        }
    }

    fn merge_call_content(old: &str, new: &str) -> String {
        let old_dur = Self::extract_call_duration(old);
        let new_dur = Self::extract_call_duration(new);
        if old_dur == 0 || new_dur > 0 {
            return if new.trim().is_empty() {
                old.to_string()
            } else {
                new.to_string()
            };
        }
        let Ok(mut v) = serde_json::from_str::<Value>(new.trim()) else {
            return new.to_string();
        };
        match v.get_mut("params") {
            Some(Value::Object(map)) => {
                map.insert("duration".into(), Value::from(old_dur));
                return v.to_string();
            }
            Some(Value::String(s)) => {
                if let Ok(Value::Object(mut map)) = serde_json::from_str::<Value>(s) {
                    map.insert("duration".into(), Value::from(old_dur));
                    *s = Value::Object(map).to_string();
                    return v.to_string();
                }
            }
            _ => {}
        }
        new.to_string()
    }

    /// Persist a message to SQLite using [`CacheMessage`]; returns `true` if newly inserted
    /// (or when upgrading `sender` from empty/UID to display name).
    pub fn cache_message(&self, msg: &CacheMessage<'_>) -> bool {
        self.cache_message_inner(msg)
    }

    fn cache_message_inner(&self, msg: &CacheMessage<'_>) -> bool {
        let thread_id = msg.thread_id;
        let direction = msg.direction;
        let sender = msg.sender;
        let sender_uid = msg.sender_uid;
        let text = msg.text;
        let ts = msg.ts;
        let msg_type = msg.msg_type;
        let content_owned = compact_message_content(msg.content);
        let content = content_owned.as_str();
        let clean_mid = valid_msg_id(msg.msg_id);
        let clean_cid = valid_msg_id(msg.cli_msg_id);

        if self.is_message_deleted(thread_id, clean_mid, clean_cid, ts) {
            return false;
        }
        let eff_sender_uid = infer_sender_uid(direction, sender, sender_uid, content);
        let incoming_is_recall = msg_type == "chat.undo" || msg_type == "recall";

        let Ok(conn) = self.lock() else {
            return false;
        };
        // Re-check delete tombstones under the writer lock to close TOCTOU with concurrent deletion.
        if self.is_message_deleted(thread_id, clean_mid, clean_cid, ts) {
            return false;
        }

        let maybe_upgrade_sender = |conn: &rusqlite::Connection,
                                    row_id: i64,
                                    new_sender: &str,
                                    new_uid: &str|
         -> bool {
            if !new_uid.is_empty()
                && let Ok(mut st) = conn.prepare_cached(
                    "UPDATE messages SET sender_uid = COALESCE(NULLIF(sender_uid, ''), ?1) WHERE id = ?2",
                )
            {
                let _ = st.execute(rusqlite::params![new_uid, row_id]);
            }
            let new_s = new_sender.trim();
            if new_s.is_empty() {
                return false;
            }
            let old_sender: String = conn
                .prepare_cached("SELECT COALESCE(sender,'') FROM messages WHERE id = ?1")
                .and_then(|mut st| st.query_row(rusqlite::params![row_id], |r| r.get(0)))
                .unwrap_or_default();
            let old_s = old_sender.trim();
            let is_raw = |s: &str| {
                !s.is_empty()
                    && ((s.len() >= 6 && s.bytes().all(|b| b.is_ascii_digit()))
                        || looks_like_global_id(s))
            };
            let upgrade = old_s.is_empty() || (is_raw(old_s) && !is_raw(new_s));
            if upgrade
                && let Ok(mut st) =
                    conn.prepare_cached("UPDATE messages SET sender = ?1 WHERE id = ?2")
            {
                let _ = st.execute(rusqlite::params![new_s, row_id]);
            }
            upgrade
        };

        let update_matched_row = |conn: &rusqlite::Connection,
                                  row_id: i64,
                                  old_text: &str,
                                  old_content: &str,
                                  old_mtype: &str|
         -> bool {
            let old_is_recalled = old_mtype == "chat.undo" || old_mtype == "recall";
            if old_is_recalled {
                let updated_content = if !incoming_is_recall
                    && !old_content.contains("\"orig_text\"")
                    && (!text.trim().is_empty() || !content.trim().is_empty())
                {
                    build_recalled_content(msg_type, text, content)
                } else if old_content.trim().is_empty() {
                    "{\"recalled\":true}".to_string()
                } else {
                    old_content.to_string()
                };
                if let Ok(mut st) = conn.prepare_cached(
                    "UPDATE messages SET
                        msg_id = COALESCE(NULLIF(NULLIF(msg_id,''),'0'), ?1),
                        cli_msg_id = COALESCE(NULLIF(NULLIF(cli_msg_id,''),'0'), ?2),
                        sender_uid = COALESCE(NULLIF(sender_uid,''), ?3),
                        text = 'Tin nhắn đã được thu hồi',
                        msg_type = 'chat.undo',
                        content = ?4,
                        reactions = NULL
                     WHERE id = ?5",
                ) {
                    let _ = st.execute(rusqlite::params![
                        clean_mid,
                        clean_cid,
                        eff_sender_uid,
                        updated_content,
                        row_id,
                    ]);
                }
                return maybe_upgrade_sender(conn, row_id, sender, &eff_sender_uid);
            }

            if incoming_is_recall {
                let preserved = build_recalled_content(old_mtype, old_text, old_content);
                if let Ok(mut st) = conn.prepare_cached(
                    "UPDATE messages SET
                        msg_id = COALESCE(NULLIF(NULLIF(msg_id,''),'0'), ?1),
                        cli_msg_id = COALESCE(NULLIF(NULLIF(cli_msg_id,''),'0'), ?2),
                        sender_uid = COALESCE(NULLIF(sender_uid,''), ?3),
                        text = 'Tin nhắn đã được thu hồi',
                        msg_type = 'chat.undo',
                        content = ?4,
                        reactions = NULL
                     WHERE id = ?5",
                ) {
                    let _ = st.execute(rusqlite::params![
                        clean_mid,
                        clean_cid,
                        eff_sender_uid,
                        preserved,
                        row_id,
                    ]);
                }
                return maybe_upgrade_sender(conn, row_id, sender, &eff_sender_uid);
            }

            let old_is_e2ee = old_text == zalo_content::text::E2EE_PLACEHOLDER_VI
                || zalo_content::text::is_e2ee_ciphertext(old_text)
                || zalo_content::text::is_e2ee_ciphertext(old_content);
            let new_is_plain = !text.trim().is_empty()
                && text != zalo_content::text::E2EE_PLACEHOLDER_VI
                && !zalo_content::text::is_e2ee_ciphertext(text)
                && !zalo_content::text::is_e2ee_ciphertext(content);
            let upgrading_e2ee = old_is_e2ee && new_is_plain;
            let better_text = upgrading_e2ee
                || (text != "[Tin nhắn]"
                    && text != "[Tệp]"
                    && (old_text == "[Tin nhắn]"
                        || old_text == "[Tệp]"
                        || text.len() > old_text.len()));
            let upgrade_mtype = upgrading_e2ee
                || old_mtype.is_empty()
                || (old_mtype == "webchat" && !msg_type.is_empty() && msg_type != "webchat");
            let merged_content = if upgrading_e2ee && !content.trim().is_empty() {
                content.to_string()
            } else {
                Self::merge_message_content(old_content, content)
            };
            let update_ts = ts > 0 && clean_mid.is_some();
            if let Ok(mut st) = conn.prepare_cached(
                "UPDATE messages SET
                    ts = CASE
                        WHEN ?9 AND (
                            COALESCE(ts, 0) <= 0
                            OR COALESCE(NULLIF(msg_id,''),'0') = '0'
                            OR direction = 'me'
                        ) THEN ?10
                        ELSE ts
                    END,
                    msg_id = COALESCE(NULLIF(NULLIF(msg_id,''),'0'), ?1),
                    cli_msg_id = COALESCE(NULLIF(NULLIF(cli_msg_id,''),'0'), ?2),
                    sender_uid = COALESCE(NULLIF(sender_uid,''), ?3),
                    text = CASE WHEN ?4 THEN ?5 ELSE text END,
                    msg_type = CASE WHEN ?6 THEN ?7 ELSE msg_type END,
                    content = ?8
                 WHERE id = ?11",
            ) {
                let _ = st.execute(rusqlite::params![
                    clean_mid,
                    clean_cid,
                    eff_sender_uid,
                    better_text,
                    text,
                    upgrade_mtype,
                    msg_type,
                    merged_content,
                    update_ts,
                    ts,
                    row_id,
                ]);
            }
            if update_ts
                && direction == "me"
                && let Ok(mut st_conv) = conn.prepare_cached(
                    "UPDATE conversations SET last_ts = ?1
                     WHERE id = ?2
                       AND ((?3 IS NOT NULL AND last_msg_id = ?3)
                            OR (?4 IS NOT NULL AND last_cli_msg_id = ?4))",
                )
            {
                let _ = st_conv.execute(rusqlite::params![ts, thread_id, clean_mid, clean_cid]);
            }
            maybe_upgrade_sender(conn, row_id, sender, &eff_sender_uid)
        };

        // 1) Dedupe by globalMsgId first (`idx_messages_msgid_only`).
        if let Some(mid) = clean_mid {
            let found: Option<(i64, String, String, String)> = conn
                .prepare_cached(
                    "SELECT id, COALESCE(text,''), COALESCE(content,''), COALESCE(msg_type,'')
                     FROM messages WHERE msg_id=?1 AND thread_id=?2 LIMIT 1",
                )
                .and_then(|mut st| {
                    st.query_row(rusqlite::params![mid, thread_id], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                    })
                })
                .ok();
            if let Some((row_id, old_text, old_content, old_mtype)) = found {
                return update_matched_row(&conn, row_id, &old_text, &old_content, &old_mtype);
            }
        }

        let compat_sender_only = |old_dir: &str, old_suid: &str| -> bool {
            let dir_ok = old_dir.is_empty() || direction.is_empty() || old_dir == direction;
            let suid_ok =
                old_suid.is_empty() || eff_sender_uid.is_empty() || old_suid == eff_sender_uid;
            dir_ok && suid_ok
        };
        let compat_sender_and_mid = |old_dir: &str, old_suid: &str, old_mid: &str| -> bool {
            let existing_mid = valid_msg_id(Some(old_mid));
            let mid_ok = existing_mid.is_none() || clean_mid.is_none() || existing_mid == clean_mid;
            compat_sender_only(old_dir, old_suid) && mid_ok
        };

        // 2) Dedupe by `(cli_msg_id, thread_id)` ONLY when direction, sender_uid, and msg_id are compatible.
        if let Some(cid) = clean_cid {
            let found: Option<(i64, String, String, String)> = conn
                .prepare_cached(
                    "SELECT id, COALESCE(text,''), COALESCE(content,''), COALESCE(msg_type,''),
                            COALESCE(direction,''), COALESCE(sender_uid,''), COALESCE(msg_id,'')
                     FROM messages WHERE cli_msg_id=?1 AND thread_id=?2 LIMIT 10",
                )
                .ok()
                .and_then(|mut st| {
                    let rows = st
                        .query_map(rusqlite::params![cid, thread_id], |r| {
                            Ok((
                                r.get::<_, i64>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, String>(4)?,
                                r.get::<_, String>(5)?,
                                r.get::<_, String>(6)?,
                            ))
                        })
                        .ok()?;
                    rows.flatten()
                        .find(|(_, _, _, _, odir, osuid, omid)| {
                            compat_sender_and_mid(odir, osuid, omid)
                        })
                        .map(|(id, txt, cnt, mt, _, _, _)| (id, txt, cnt, mt))
                });
            if let Some((row_id, old_text, old_content, old_mtype)) = found {
                return update_matched_row(&conn, row_id, &old_text, &old_content, &old_mtype);
            }
        }

        // 3) Dedupe call logs by `callId` within the thread (only when sender/direction/msg_id do not conflict).
        let low_c = content.to_ascii_lowercase();
        let is_call_log = low_c.contains("recommened.calltime")
            || low_c.contains("recommened.groupcall")
            || low_c.contains("recommened.misscall")
            || low_c.contains("recommened.calling")
            || low_c.contains("recommened.receivecall");
        if is_call_log && let Some(call_id) = Self::extract_call_id(content) {
            let pat = format!("%{call_id}%");
            let existing_call: Option<(i64, String, String)> = conn
                .prepare_cached(
                    "SELECT id, COALESCE(text,''), COALESCE(content,''),
                            COALESCE(direction,''), COALESCE(sender_uid,''), COALESCE(msg_id,'')
                     FROM messages
                     WHERE thread_id=?1 AND msg_type='chat.recommended' AND content LIKE ?2
                     ORDER BY id DESC LIMIT 10",
                )
                .ok()
                .and_then(|mut stmt| {
                    let rows = stmt
                        .query_map(rusqlite::params![thread_id, pat], |r| {
                            Ok((
                                r.get::<_, i64>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, String>(4)?,
                                r.get::<_, String>(5)?,
                            ))
                        })
                        .ok()?;
                    rows.flatten()
                        .find(|row| {
                            Self::extract_call_id(&row.2).as_deref() == Some(call_id.as_str())
                                && compat_sender_and_mid(&row.3, &row.4, &row.5)
                        })
                        .map(|(id, txt, cnt, _, _, _)| (id, txt, cnt))
                });
            if let Some((row_id, old_text, old_content)) = existing_call {
                let merged = Self::merge_call_content(&old_content, content);
                let better_text = !text.is_empty()
                    && text != "[Tin nhắn]"
                    && text != "[Cuộc gọi]"
                    && text != "sendGroupCallMessage"
                    && text != "sendBubbleMessage"
                    && (old_text.is_empty()
                        || old_text == "[Tin nhắn]"
                        || old_text == "[Cuộc gọi]"
                        || old_text == "sendGroupCallMessage");
                if let Ok(mut st) = conn.prepare_cached(
                    "UPDATE messages SET
                        msg_id = COALESCE(NULLIF(NULLIF(msg_id,''),'0'), ?1),
                        cli_msg_id = COALESCE(NULLIF(NULLIF(cli_msg_id,''),'0'), ?2),
                        sender_uid = COALESCE(NULLIF(sender_uid,''), ?3),
                        text = CASE WHEN ?4 THEN ?5 ELSE text END,
                        content = ?6
                     WHERE id = ?7",
                ) {
                    let _ = st.execute(rusqlite::params![
                        clean_mid,
                        clean_cid,
                        eff_sender_uid,
                        better_text,
                        text,
                        merged,
                        row_id,
                    ]);
                }
                return false;
            }
        }

        // 4) Optimistic / exact-timestamp fallback dedupe (also guarded against sender_uid / msg_id conflict).
        let exists: Option<(i64, String, String, String)> = if is_call_log && clean_mid.is_some() {
            None
        } else if clean_mid.is_some() {
            let optimistic = conn
                .prepare_cached(
                    "SELECT id, COALESCE(text,''), COALESCE(content,''), COALESCE(msg_type,''),
                            COALESCE(direction,''), COALESCE(sender_uid,''), COALESCE(msg_id,'')
                     FROM messages
                     WHERE thread_id=?1 AND direction=?2 AND text=?3
                       AND (msg_id IS NULL OR msg_id = '' OR msg_id = '0')
                       AND ABS(ts - ?4) < 15000
                     LIMIT 5",
                )
                .ok()
                .and_then(|mut st| {
                    st.query_map(rusqlite::params![thread_id, direction, text, ts], |r| {
                        Ok((
                            r.get::<_, i64>(0)?,
                            r.get::<_, String>(1)?,
                            r.get::<_, String>(2)?,
                            r.get::<_, String>(3)?,
                            r.get::<_, String>(4)?,
                            r.get::<_, String>(5)?,
                            r.get::<_, String>(6)?,
                        ))
                    })
                    .ok()?
                    .flatten()
                    .find(|(_, _, _, _, odir, osuid, omid)| {
                        compat_sender_and_mid(odir, osuid, omid)
                    })
                    .map(|(id, txt, cnt, mt, _, _, _)| (id, txt, cnt, mt))
                });
            if optimistic.is_some() {
                optimistic
            } else if !is_generic_media_label(text) {
                conn.prepare_cached(
                    "SELECT id, COALESCE(text,''), COALESCE(content,''), COALESCE(msg_type,''),
                            COALESCE(direction,''), COALESCE(sender_uid,''), COALESCE(msg_id,'')
                     FROM messages
                     WHERE thread_id=?1 AND direction=?2 AND ts=?3
                       AND COALESCE(msg_type,'')=?4 AND text=?5
                     LIMIT 5",
                )
                .ok()
                .and_then(|mut st| {
                    st.query_map(
                        rusqlite::params![thread_id, direction, ts, msg_type, text],
                        |r| {
                            Ok((
                                r.get::<_, i64>(0)?,
                                r.get::<_, String>(1)?,
                                r.get::<_, String>(2)?,
                                r.get::<_, String>(3)?,
                                r.get::<_, String>(4)?,
                                r.get::<_, String>(5)?,
                                r.get::<_, String>(6)?,
                            ))
                        },
                    )
                    .ok()?
                    .flatten()
                    .find(|(_, _, _, _, odir, osuid, _)| compat_sender_only(odir, osuid))
                    .map(|(id, txt, cnt, mt, _, _, _)| (id, txt, cnt, mt))
                })
            } else {
                let pfx = content_dedupe_prefix(content);
                if pfx.is_empty() {
                    None
                } else {
                    conn.prepare_cached(
                        "SELECT id, COALESCE(text,''), COALESCE(content,''), COALESCE(msg_type,''),
                                COALESCE(direction,''), COALESCE(sender_uid,''), COALESCE(msg_id,'')
                         FROM messages
                         WHERE thread_id=?1 AND direction=?2 AND ts=?3
                           AND COALESCE(msg_type,'')=?4 AND text=?5
                           AND substr(trim(COALESCE(content,'')), 1, 96) = ?6
                         LIMIT 5",
                    )
                    .ok()
                    .and_then(|mut st| {
                        st.query_map(
                            rusqlite::params![thread_id, direction, ts, msg_type, text, pfx],
                            |r| {
                                Ok((
                                    r.get::<_, i64>(0)?,
                                    r.get::<_, String>(1)?,
                                    r.get::<_, String>(2)?,
                                    r.get::<_, String>(3)?,
                                    r.get::<_, String>(4)?,
                                    r.get::<_, String>(5)?,
                                    r.get::<_, String>(6)?,
                                ))
                            },
                        )
                        .ok()?
                        .flatten()
                        .find(|(_, _, _, _, odir, osuid, _)| compat_sender_only(odir, osuid))
                        .map(|(id, txt, cnt, mt, _, _, _)| (id, txt, cnt, mt))
                    })
                }
            }
        } else {
            conn.prepare_cached(
                "SELECT id, COALESCE(text,''), COALESCE(content,''), COALESCE(msg_type,''),
                        COALESCE(direction,''), COALESCE(sender_uid,''), COALESCE(msg_id,'')
                 FROM messages
                 WHERE thread_id=?1 AND direction=?2 AND text=?3 AND ABS(ts - ?4) < 15000
                 LIMIT 5",
            )
            .ok()
            .and_then(|mut st| {
                st.query_map(rusqlite::params![thread_id, direction, text, ts], |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                })
                .ok()?
                .flatten()
                .find(|(_, _, _, _, odir, osuid, omid)| compat_sender_and_mid(odir, osuid, omid))
                .map(|(id, txt, cnt, mt, _, _, _)| (id, txt, cnt, mt))
            })
        };

        if let Some((row_id, old_text, old_content, old_mtype)) = exists {
            let old_is_recalled = old_mtype == "chat.undo" || old_mtype == "recall";
            if old_is_recalled {
                return update_matched_row(&conn, row_id, &old_text, &old_content, &old_mtype);
            }
            let merged_content = Self::merge_message_content(&old_content, content);
            let update_ts = ts > 0 && clean_mid.is_some();
            if let Ok(mut st) = conn.prepare_cached(
                "UPDATE messages SET
                    ts = CASE
                        WHEN ?6 AND (
                            COALESCE(ts, 0) <= 0
                            OR COALESCE(NULLIF(msg_id,''),'0') = '0'
                            OR direction = 'me'
                        ) THEN ?7
                        ELSE ts
                    END,
                    msg_id = COALESCE(NULLIF(NULLIF(msg_id,''),'0'), ?1),
                    cli_msg_id = COALESCE(NULLIF(NULLIF(cli_msg_id,''),'0'), ?2),
                    sender_uid = COALESCE(NULLIF(sender_uid,''), ?3),
                    msg_type = CASE WHEN COALESCE(msg_type,'') = '' THEN ?4 ELSE msg_type END,
                    content = ?5
                 WHERE id = ?8",
            ) {
                let _ = st.execute(rusqlite::params![
                    clean_mid,
                    clean_cid,
                    eff_sender_uid,
                    msg_type,
                    merged_content,
                    update_ts,
                    ts,
                    row_id,
                ]);
            }
            return maybe_upgrade_sender(&conn, row_id, sender, &eff_sender_uid);
        }

        conn.prepare_cached(
            "INSERT INTO messages (thread_id, direction, sender, sender_uid, text, ts, msg_id, cli_msg_id, msg_type, content)
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)",
        )
        .and_then(|mut st| {
            st.execute(rusqlite::params![
                thread_id,
                direction,
                sender,
                eff_sender_uid,
                text,
                ts,
                clean_mid,
                clean_cid,
                msg_type,
                content,
            ])
        })
        .is_ok()
    }
}
