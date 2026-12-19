//! Vietnamese diacritic-folding FTS5 v2 full-text search and global mention/reaction filtering.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;

use serde_json::Value;
use zalo_domain::model::message::SearchHit;
use zalo_domain::ports::storage::StoredSearchRow;

use super::users::user_names_from_conn;
use super::{content_mentions_uid, deleted_msg_ids_from_conn, is_deleted_in_thread};
use crate::sqlite::Db;

#[inline]
pub(crate) fn is_combining_diacritic(ch: char) -> bool {
    matches!(
        ch,
        '\u{0300}'..='\u{036f}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}'
    )
}

/// Fold Vietnamese diacritics (both precomposed NFC and combining NFD) + lowercase for exact
/// unaccented phrase matching.
pub(crate) fn fold_vi_diacritics(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars().flat_map(|c| c.to_lowercase()) {
        if is_combining_diacritic(ch) {
            continue;
        }
        let mapped = match ch {
            'à' | 'á' | 'ạ' | 'ả' | 'ã' | 'â' | 'ầ' | 'ấ' | 'ậ' | 'ẩ' | 'ẫ' | 'ă' | 'ằ' | 'ắ'
            | 'ặ' | 'ẳ' | 'ẵ' => 'a',
            'è' | 'é' | 'ẹ' | 'ẻ' | 'ẽ' | 'ê' | 'ề' | 'ế' | 'ệ' | 'ể' | 'ễ' => {
                'e'
            }
            'ì' | 'í' | 'ị' | 'ỉ' | 'ĩ' => 'i',
            'ò' | 'ó' | 'ọ' | 'ỏ' | 'õ' | 'ô' | 'ồ' | 'ố' | 'ộ' | 'ổ' | 'ỗ' | 'ơ' | 'ờ' | 'ớ'
            | 'ợ' | 'ở' | 'ỡ' => 'o',
            'ù' | 'ú' | 'ụ' | 'ủ' | 'ũ' | 'ư' | 'ừ' | 'ứ' | 'ự' | 'ử' | 'ữ' => {
                'u'
            }
            'ỳ' | 'ý' | 'ỵ' | 'ỷ' | 'ỹ' => 'y',
            'đ' => 'd',
            other => other,
        };
        out.push(mapped);
    }
    out
}

/// Build a safe FTS5 adjacent-phrase query from user keywords.
pub(crate) fn build_fts5_query(query: &str) -> Option<String> {
    let mut tokens: Vec<String> = Vec::new();
    let mut cur = String::new();
    for ch in query.chars() {
        if ch.is_alphanumeric() || (!cur.is_empty() && is_combining_diacritic(ch)) {
            cur.push(ch);
        } else if !cur.is_empty() {
            tokens.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        tokens.push(cur);
    }
    if tokens.is_empty() {
        return None;
    }
    let phrase: String = tokens
        .into_iter()
        .take(8)
        .map(|t| t.replace('"', "\"\""))
        .collect::<Vec<_>>()
        .join(" ");
    Some(format!("\"{phrase}\"*"))
}

struct SearchRow {
    thread_id: String,
    direction: String,
    sender: String,
    sender_uid: String,
    text: String,
    ts: i64,
    msg_type: String,
    msg_id: String,
    cli_msg_id: String,
}

fn resolve_display_sender(
    names: &HashMap<String, String>,
    sender_uid: &str,
    sender: &str,
) -> String {
    let suid = sender_uid.trim();
    if !suid.is_empty() {
        return names.get(suid).cloned().unwrap_or_else(|| {
            if sender.is_empty() {
                suid.to_string()
            } else {
                sender.to_string()
            }
        });
    }
    if sender.is_empty() {
        String::new()
    } else {
        names
            .get(sender)
            .cloned()
            .unwrap_or_else(|| sender.to_string())
    }
}

impl Db {
    /// Search local messages in SQLite returning strongly-typed [`SearchHit`] items.
    pub fn search_message_hits(
        &self,
        thread_id: Option<&str>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchHit>, String> {
        self.search_message_rows(thread_id, query, limit)
            .map(|rows| {
                rows.into_iter()
                    .map(StoredSearchRow::into_search_hit)
                    .collect()
            })
    }

    /// Search local messages in SQLite (within one conversation or across the entire DB)
    /// using FTS5 v2 (`messages_fts(text, thread_id)`) on the dedicated `search_conn`.
    pub fn search_message_rows(
        &self,
        thread_id: Option<&str>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<StoredSearchRow>, String> {
        let q_raw = query.trim();
        let q = q_raw.to_lowercase();
        if q.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let cap = limit.min(200);
        let tid = thread_id.map(str::trim).filter(|s| !s.is_empty());
        let my_gen = self
            .search_gen
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        let use_fts = self.fts_ready.load(Ordering::Relaxed);
        let fts_terms = if use_fts {
            build_fts5_query(q_raw)
        } else {
            None
        };
        let fts_expr = fts_terms.map(|terms| {
            if let Some(t) = tid {
                let esc = t.replace('"', "\"\"");
                format!("thread_id:\"{esc}\" AND text:({terms})")
            } else {
                format!("text:({terms})")
            }
        });

        let ram_deleted = self
            .deleted_ids
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        self.with_search(|conn| -> Result<Vec<StoredSearchRow>, String> {
            if self.search_gen.load(Ordering::Acquire) != my_gen {
                return Ok(Vec::new());
            }
            let names = user_names_from_conn(conn);
            let mut deleted_cache: HashMap<String, HashSet<String>> = HashMap::new();
            let mut out = Vec::new();
            let mut seen_keys = HashSet::<(String, i64, String)>::new();

            let mut push_row = |out: &mut Vec<StoredSearchRow>, row: SearchRow| {
                let key = (row.thread_id.clone(), row.ts, row.msg_id.clone());
                if !seen_keys.insert(key) {
                    return;
                }
                if is_deleted_in_thread(
                    &ram_deleted,
                    &row.thread_id,
                    &row.msg_id,
                    &row.cli_msg_id,
                    row.ts,
                ) {
                    return;
                }
                let deleted = deleted_cache
                    .entry(row.thread_id.clone())
                    .or_insert_with(|| deleted_msg_ids_from_conn(conn, &row.thread_id));
                if is_deleted_in_thread(
                    deleted,
                    &row.thread_id,
                    &row.msg_id,
                    &row.cli_msg_id,
                    row.ts,
                ) {
                    return;
                }
                let resolved_sender =
                    resolve_display_sender(&names, &row.sender_uid, &row.sender);
                out.push(StoredSearchRow {
                    thread_id: row.thread_id,
                    direction: row.direction,
                    sender: resolved_sender,
                    text: row.text,
                    ts: row.ts,
                    msg_type: row.msg_type,
                    msg_id: row.msg_id,
                    cli_msg_id: row.cli_msg_id,
                    reactions_json: String::new(),
                });
            };

            let read_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<SearchRow> {
                Ok(SearchRow {
                    thread_id: r.get::<_, String>(0)?,
                    direction: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                    sender: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    text: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    ts: r.get::<_, Option<i64>>(4)?.unwrap_or(0),
                    msg_type: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    msg_id: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                    cli_msg_id: r.get::<_, Option<String>>(7)?.unwrap_or_default(),
                    sender_uid: r.get::<_, Option<String>>(8)?.unwrap_or_default(),
                })
            };

            let has_punct = q
                .chars()
                .any(|c| !c.is_alphanumeric() && !c.is_whitespace() && !is_combining_diacritic(c));
            let q_folded = fold_vi_diacritics(&q);
            let query_has_diacritics = q
                .chars()
                .filter(|c| !is_combining_diacritic(*c))
                .collect::<String>()
                != q_folded
                || q.chars().any(is_combining_diacritic);
            let matches_query = |text: &str| -> bool {
                if query_has_diacritics {
                    text.to_lowercase().contains(&q)
                        || (q.chars().any(is_combining_diacritic)
                            && fold_vi_diacritics(text).contains(&q_folded))
                } else {
                    fold_vi_diacritics(text).contains(&q_folded)
                }
            };

            if let Some(ref expr) = fts_expr {
                let fts_limit = (cap * 5).clamp(250, 500) as i64;
                let fts_sql = if tid.is_some() {
                    "WITH fts_ids AS MATERIALIZED (
                         SELECT rowid AS mid FROM messages_fts
                         WHERE messages_fts MATCH ?1
                         ORDER BY rowid DESC
                         LIMIT ?2
                     )
                     SELECT m.thread_id, m.direction, m.sender, m.text, m.ts, m.msg_type, m.msg_id, m.cli_msg_id, COALESCE(m.sender_uid, '')
                     FROM fts_ids f
                     JOIN messages m ON m.id = f.mid
                     WHERE m.thread_id = ?3
                       AND COALESCE(m.msg_type, '') != 'chat.delete'
                       AND COALESCE(m.hidden, 0) = 0
                       AND COALESCE(m.trashed, 0) = 0"
                } else {
                    "WITH fts_ids AS MATERIALIZED (
                         SELECT rowid AS mid FROM messages_fts
                         WHERE messages_fts MATCH ?1
                         ORDER BY rowid DESC
                         LIMIT ?2
                     )
                     SELECT m.thread_id, m.direction, m.sender, m.text, m.ts, m.msg_type, m.msg_id, m.cli_msg_id, COALESCE(m.sender_uid, '')
                     FROM fts_ids f
                     JOIN messages m ON m.id = f.mid
                     LEFT JOIN conversations c ON c.id = m.thread_id
                     WHERE COALESCE(m.msg_type, '') != 'chat.delete'
                       AND COALESCE(m.hidden, 0) = 0
                       AND COALESCE(m.trashed, 0) = 0
                       AND COALESCE(c.hidden, 0) = 0
                       AND COALESCE(c.pin_hash, '') = ''"
                };
                let mut fts_executed = false;
                if let Ok(mut stmt) = conn.prepare_cached(fts_sql) {
                    let rows_res = if let Some(t) = tid {
                        stmt.query_map(rusqlite::params![expr, fts_limit, t], read_row)
                    } else {
                        stmt.query_map(rusqlite::params![expr, fts_limit], read_row)
                    };
                    if let Ok(rows) = rows_res {
                        fts_executed = true;
                        for row in rows.flatten() {
                            if !matches_query(&row.text) {
                                continue;
                            }
                            push_row(&mut out, row);
                        }
                    }
                }
                if fts_executed {
                    out.sort_by_key(|a| std::cmp::Reverse(a.ts));
                    out.truncate(cap);
                    if !out.is_empty() || !has_punct {
                        return Ok(out);
                    }
                }
            }

            let (sql, scan_limit): (&str, i64) = if tid.is_some() {
                (
                    "SELECT thread_id, direction, sender, text, ts, msg_type, msg_id, cli_msg_id, COALESCE(sender_uid, '')
                     FROM messages
                     WHERE thread_id = ?1
                       AND COALESCE(msg_type, '') != 'chat.delete'
                       AND COALESCE(hidden, 0) = 0
                       AND COALESCE(trashed, 0) = 0
                       AND length(COALESCE(text, '')) > 0
                     ORDER BY ts DESC LIMIT ?2",
                    3_000,
                )
            } else {
                (
                    "SELECT m.thread_id, m.direction, m.sender, m.text, m.ts, m.msg_type, m.msg_id, m.cli_msg_id, COALESCE(m.sender_uid, '')
                     FROM messages m
                     LEFT JOIN conversations c ON c.id = m.thread_id
                     WHERE COALESCE(m.msg_type, '') != 'chat.delete'
                       AND COALESCE(m.hidden, 0) = 0
                       AND COALESCE(m.trashed, 0) = 0
                       AND COALESCE(c.hidden, 0) = 0
                       AND COALESCE(c.pin_hash, '') = ''
                       AND length(COALESCE(m.text, '')) > 0
                     ORDER BY m.ts DESC LIMIT ?1",
                    3_000,
                )
            };
            let mut stmt = conn.prepare_cached(sql).map_err(|e| e.to_string())?;
            let mut rows = if let Some(t) = tid {
                stmt.query(rusqlite::params![t, scan_limit])
                    .map_err(|e| e.to_string())?
            } else {
                stmt.query(rusqlite::params![scan_limit])
                    .map_err(|e| e.to_string())?
            };
            while let Some(r) = rows.next().map_err(|e| e.to_string())? {
                if self.search_gen.load(Ordering::Acquire) != my_gen {
                    return Ok(Vec::new());
                }
                let text = r.get::<_, Option<String>>(3).unwrap_or(None).unwrap_or_default();
                if !matches_query(&text) {
                    continue;
                }
                if let Ok(row) = read_row(r) {
                    push_row(&mut out, row);
                    if out.len() >= cap {
                        break;
                    }
                }
            }
            Ok(out)
        })?
    }

    /// Fast message filtering across all conversations by `"mentions"` or `"reactions"`.
    pub fn filter_message_rows_global(
        &self,
        mode: &str,
        own_uid: &str,
        own_name: &str,
        limit: usize,
    ) -> Result<Vec<StoredSearchRow>, String> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let ram_deleted = self
            .deleted_ids
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        self.with_read(|conn| -> Result<Vec<StoredSearchRow>, String> {
            let names = user_names_from_conn(conn);
            let mut deleted_cache: HashMap<String, HashSet<String>> = HashMap::new();
            let cap = limit.min(120);
            let mut out = Vec::new();
            let uid = own_uid.trim();
            let uname_low = own_name.trim().to_lowercase();

            let sql = match mode {
                "reactions" => {
                    "SELECT m.thread_id, m.direction, m.sender, m.text, m.ts, m.msg_type, m.msg_id, m.cli_msg_id, COALESCE(m.content, ''), COALESCE(m.reactions, ''), COALESCE(m.sender_uid, '')
                     FROM messages m
                     LEFT JOIN conversations c ON c.id = m.thread_id
                     WHERE m.reactions IS NOT NULL
                       AND length(m.reactions) > 2
                       AND COALESCE(m.msg_type, '') != 'chat.delete'
                       AND COALESCE(m.trashed, 0) = 0
                       AND COALESCE(m.hidden, 0) = 0
                       AND COALESCE(c.hidden, 0) = 0
                       AND COALESCE(c.pin_hash, '') = ''
                     ORDER BY m.ts DESC LIMIT 500"
                }
                "mentions" => {
                    "SELECT m.thread_id, m.direction, m.sender, m.text, m.ts, m.msg_type, m.msg_id, m.cli_msg_id, COALESCE(m.content, ''), COALESCE(m.reactions, ''), COALESCE(m.sender_uid, '')
                     FROM messages m
                     LEFT JOIN conversations c ON c.id = m.thread_id
                     WHERE instr(m.text, '@') > 0
                       AND COALESCE(m.msg_type, '') != 'chat.delete'
                       AND COALESCE(m.trashed, 0) = 0
                       AND COALESCE(m.hidden, 0) = 0
                       AND COALESCE(c.hidden, 0) = 0
                       AND COALESCE(c.pin_hash, '') = ''
                     ORDER BY m.ts DESC LIMIT 800"
                }
                _ => return Ok(Vec::new()),
            };

            let mut stmt = conn.prepare_cached(sql).map_err(|e| e.to_string())?;
            let mut rows = stmt.query([]).map_err(|e| e.to_string())?;

            while let Some(r) = rows.next().map_err(|e| e.to_string())? {
                let rtid = r.get::<_, String>(0).unwrap_or_default();
                let direction = r.get::<_, Option<String>>(1).unwrap_or(None).unwrap_or_default();
                let sender = r.get::<_, Option<String>>(2).unwrap_or(None).unwrap_or_default();
                let text = r.get::<_, Option<String>>(3).unwrap_or(None).unwrap_or_default();
                let ts = r.get::<_, Option<i64>>(4).unwrap_or(None).unwrap_or(0);
                let msg_type = r.get::<_, Option<String>>(5).unwrap_or(None).unwrap_or_default();
                let msg_id = r.get::<_, Option<String>>(6).unwrap_or(None).unwrap_or_default();
                let cli_msg_id = r.get::<_, Option<String>>(7).unwrap_or(None).unwrap_or_default();
                let content = r.get::<_, Option<String>>(8).unwrap_or(None).unwrap_or_default();
                let reactions = r.get::<_, Option<String>>(9).unwrap_or(None).unwrap_or_default();
                let sender_uid = r.get::<_, Option<String>>(10).unwrap_or(None).unwrap_or_default();
                let matched = match mode {
                    "reactions" => serde_json::from_str::<Value>(&reactions)
                        .ok()
                        .and_then(|v| v.as_object().cloned())
                        .is_some_and(|m| m.values().any(|arr| arr.as_array().is_some_and(|a| !a.is_empty()))),
                    "mentions" => {
                        let tl = text.to_lowercase();
                        let tf = fold_vi_diacritics(&tl);
                        let by_text = tl.contains("@all")
                            || tf.contains("@tat ca")
                            || (!uname_low.is_empty() && tl.contains(&format!("@{uname_low}")));
                        let by_content = content_mentions_uid(&content, uid);
                        by_text || by_content
                    }
                    _ => false,
                };
                if !matched {
                    continue;
                }
                if is_deleted_in_thread(&ram_deleted, &rtid, &msg_id, &cli_msg_id, ts) {
                    continue;
                }
                let deleted = deleted_cache
                    .entry(rtid.clone())
                    .or_insert_with(|| deleted_msg_ids_from_conn(conn, &rtid));
                if is_deleted_in_thread(deleted, &rtid, &msg_id, &cli_msg_id, ts) {
                    continue;
                }
                let resolved_sender = resolve_display_sender(&names, &sender_uid, &sender);
                out.push(StoredSearchRow {
                    thread_id: rtid,
                    direction,
                    sender: resolved_sender,
                    text,
                    ts,
                    msg_type,
                    msg_id,
                    cli_msg_id,
                    reactions_json: reactions,
                });
                if out.len() >= cap {
                    break;
                }
            }
            Ok(out)
        })?
    }
}
