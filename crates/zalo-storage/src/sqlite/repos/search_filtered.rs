//! Filtered in-conversation message search (`Photo`, `Video`, `File`, `Link`, `Voice`, sender,
//! time range) with media preview URL extraction and preceding-text context lookup.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::Ordering;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use zalo_domain::model::message::{
    ChatSearchFilter, SearchHit, SearchMediaKindFilter, SearchTimeFilter,
};

use super::search::{
    build_fts5_query, fold_vi_diacritics, is_combining_diacritic, resolve_display_sender,
};
use super::users::user_names_from_conn;
use super::{deleted_msg_ids_from_conn, is_deleted_in_thread};
use crate::sqlite::Db;

const MS_PER_DAY: i64 = 86_400_000;
const SCAN_CANDIDATES_LIMIT: i64 = 10_000;
const FTS_CANDIDATES_LIMIT: i64 = 2_000;
const PRECEDING_SCAN_LIMIT: i64 = 16;
const SENDERS_SCAN_LIMIT: i64 = 2_000;

struct FilteredRow {
    row_id: i64,
    thread_id: String,
    direction: String,
    sender: String,
    sender_uid: String,
    text: String,
    ts: i64,
    msg_type: String,
    content: String,
    msg_id: String,
    cli_msg_id: String,
}

struct PrecedingContext {
    text: String,
    sender: String,
    ts: i64,
}

struct SearchLookupCtx<'a> {
    thread_id: &'a str,
    ram_deleted: &'a HashSet<String>,
    ram_trashed_hidden: &'a HashSet<String>,
    thread_deleted: &'a HashSet<String>,
    names: &'a HashMap<String, String>,
    own_uid: &'a str,
}

fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn resolve_time_bounds(conn: &rusqlite::Connection, time: SearchTimeFilter) -> (i64, i64) {
    let now_ms = now_epoch_ms();
    match time {
        SearchTimeFilter::Any => (i64::MIN, i64::MAX),
        SearchTimeFilter::Today => {
            let midnight_ms = conn
                .query_row(
                    "SELECT CAST(strftime('%s', 'now', 'localtime', 'start of day', 'utc') AS INTEGER) * 1000",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap_or_else(|_| now_ms.saturating_sub(MS_PER_DAY));
            (midnight_ms, i64::MAX)
        }
        SearchTimeFilter::Last7Days => (now_ms.saturating_sub(7 * MS_PER_DAY), i64::MAX),
        SearchTimeFilter::Last30Days => (now_ms.saturating_sub(30 * MS_PER_DAY), i64::MAX),
        SearchTimeFilter::Custom { from_ms, to_ms } => (from_ms, to_ms),
    }
}

fn own_uid_from_conn(db: &Db, conn: &rusqlite::Connection) -> String {
    if let Some(uid) = db.current_owner_uid() {
        return uid;
    }
    conn.query_row(
        "SELECT value FROM settings WHERE key = 'account_uid'",
        [],
        |r| r.get::<_, String>(0),
    )
    .ok()
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty())
    .unwrap_or_default()
}

fn sanitize_http_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return String::new();
    }
    let low = trimmed.to_ascii_lowercase();
    if low.starts_with("https://") || low.starts_with("http://") {
        trimmed.to_string()
    } else {
        String::new()
    }
}

fn contains_link_marker(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    let low = s.to_ascii_lowercase();
    low.contains("http://") || low.contains("https://") || low.contains("zalo.me/")
}

fn content_searchable_summary(content: &str) -> String {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Ok(v) = serde_json::from_str::<Value>(trimmed) else {
        return String::new();
    };
    let mut parts = Vec::new();
    for key in ["title", "description", "href", "url"] {
        if let Some(s) = v.get(key).and_then(|x| x.as_str()).map(str::trim)
            && !s.is_empty()
        {
            parts.push(s.to_string());
        }
    }
    parts.join(" ")
}

fn is_non_link_recommended(content: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(content.trim()) else {
        return false;
    };
    let action = v
        .get("action")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let title = v.get("title").and_then(|x| x.as_str()).unwrap_or("");
    if action == "recommened.user"
        || action == "recommended.user"
        || action.contains("call")
        || title.eq_ignore_ascii_case("sendBubbleMessage")
        || title.eq_ignore_ascii_case("sendGroupCallMessage")
    {
        return true;
    }
    let params = match v.get("params") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
        Some(p @ Value::Object(_)) => Some(p.clone()),
        _ => None,
    };
    params.as_ref().is_some_and(|p| {
        p.get("calltype").is_some()
            || p.get("callType").is_some()
            || p.get("callId").is_some()
            || p.get("call_id").is_some()
    })
}

pub(crate) fn matches_media_kind(
    kind: SearchMediaKindFilter,
    msg_type: &str,
    text: &str,
    content: &str,
) -> bool {
    let mt = msg_type.trim();
    match kind {
        SearchMediaKindFilter::All => true,
        SearchMediaKindFilter::Photo => matches!(mt, "chat.photo" | "chat.doodle" | "chat.gif"),
        SearchMediaKindFilter::Video => matches!(mt, "chat.video" | "chat.video.msg"),
        SearchMediaKindFilter::File => matches!(mt, "share.file" | "chat.file"),
        SearchMediaKindFilter::Voice => matches!(mt, "chat.voice" | "chat.voice.msg"),
        SearchMediaKindFilter::Link => {
            if matches!(mt, "chat.link" | "link") {
                return true;
            }
            if mt == "chat.recommended" {
                return !is_non_link_recommended(content)
                    && (contains_link_marker(text) || contains_link_marker(content));
            }
            if matches!(
                mt,
                "webchat" | "chat.text" | "text" | "" | "chat.webcontent" | "chat.webcontent.v2"
            ) {
                return contains_link_marker(text) || contains_link_marker(content);
            }
            contains_link_marker(text)
        }
    }
}

fn matches_sender_filter(
    target_uid: Option<&str>,
    own_uid: &str,
    direction: &str,
    sender_uid: &str,
    sender: &str,
) -> bool {
    let Some(target) = target_uid.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    let suid = sender_uid.trim();
    if !suid.is_empty() && suid != "0" {
        return suid == target;
    }
    if direction == "me" {
        if !own_uid.is_empty() && target == own_uid {
            return true;
        }
        if own_uid.is_empty() && target == "me" {
            return true;
        }
    }
    sender.trim() == target
}

fn extract_media_urls(msg_type: &str, content: &str) -> (String, String) {
    let mt = msg_type.trim();
    if !matches!(
        mt,
        "chat.photo" | "chat.doodle" | "chat.gif" | "chat.video" | "chat.video.msg"
    ) {
        return (String::new(), String::new());
    }
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return (String::new(), String::new());
    }
    let Ok(c) = serde_json::from_str::<Value>(trimmed) else {
        let fallback = sanitize_http_url(trimmed);
        return (fallback.clone(), fallback);
    };
    let params_obj: Option<Value> = match c.get("params") {
        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
        Some(v @ Value::Object(_)) => Some(v.clone()),
        _ => None,
    };
    let pick = |v: Option<&Value>, key: &str| -> String {
        v.and_then(|o| o.get(key))
            .and_then(|x| x.as_str())
            .map(sanitize_http_url)
            .unwrap_or_default()
    };

    let mut thumb = pick(Some(&c), "thumb");
    if thumb.is_empty() {
        thumb = pick(params_obj.as_ref(), "thumb");
    }
    if thumb.is_empty() {
        thumb = pick(Some(&c), "thumbUrl");
    }

    let is_photo = matches!(mt, "chat.photo" | "chat.doodle");
    let keys: &[&str] = if is_photo {
        &["hdUrl", "hd", "oriUrl", "rawUrl", "href", "url"]
    } else {
        &["href", "hdUrl", "rawUrl", "url", "hd"]
    };
    let mut media_url = String::new();
    for key in keys {
        media_url = pick(Some(&c), key);
        if !media_url.is_empty() {
            break;
        }
        media_url = pick(params_obj.as_ref(), key);
        if !media_url.is_empty() {
            break;
        }
    }
    if media_url.is_empty() {
        media_url = thumb.clone();
    }
    if thumb.is_empty() {
        thumb = media_url.clone();
    }
    (media_url, thumb)
}

fn find_preceding_text(
    conn: &rusqlite::Connection,
    ctx: &SearchLookupCtx<'_>,
    hit_ts: i64,
    hit_row_id: i64,
) -> Option<PrecedingContext> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT direction, COALESCE(sender, ''), COALESCE(sender_uid, ''), text, ts,
                    COALESCE(msg_id, ''), COALESCE(cli_msg_id, '')
             FROM messages
             WHERE thread_id = ?1
               AND ts <= ?2
               AND (ts < ?2 OR id < ?3)
               AND COALESCE(hidden, 0) = 0
               AND COALESCE(trashed, 0) = 0
               AND COALESCE(msg_type, '') IN ('webchat', 'chat.text', 'text', '')
               AND COALESCE(msg_type, '') NOT IN ('chat.delete', 'chat.undo')
               AND length(trim(text)) > 0
             ORDER BY ts DESC, id DESC
             LIMIT ?4",
        )
        .ok()?;
    let rows = stmt
        .query_map(
            rusqlite::params![ctx.thread_id, hit_ts, hit_row_id, PRECEDING_SCAN_LIMIT],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                    r.get::<_, String>(6)?,
                ))
            },
        )
        .ok()?;

    for (direction, sender, suid, text, ts, msg_id, cli_msg_id) in rows.flatten() {
        if is_deleted_in_thread(ctx.ram_deleted, ctx.thread_id, &msg_id, &cli_msg_id, ts)
            || is_deleted_in_thread(ctx.thread_deleted, ctx.thread_id, &msg_id, &cli_msg_id, ts)
            || is_deleted_in_thread(
                ctx.ram_trashed_hidden,
                ctx.thread_id,
                &msg_id,
                &cli_msg_id,
                ts,
            )
        {
            continue;
        }
        let eff_suid = if suid.trim().is_empty() && direction == "me" {
            ctx.own_uid
        } else {
            suid.as_str()
        };
        let resolved_sender = resolve_display_sender(ctx.names, eff_suid, &sender);
        return Some(PrecedingContext {
            text,
            sender: resolved_sender,
            ts,
        });
    }
    None
}

impl Db {
    /// Search messages inside a single conversation with optional media-kind, sender, and time filters
    /// on the dedicated `search_conn` (`query_only = ON`), returning enriched [`SearchHit`] rows.
    pub fn search_messages_filtered(
        &self,
        thread_id: &str,
        query: &str,
        filter: &ChatSearchFilter,
        limit: usize,
    ) -> Result<Vec<SearchHit>, String> {
        let tid = thread_id.trim();
        let q_raw = query.trim();
        let q = q_raw.to_lowercase();
        if tid.is_empty() || limit == 0 || (q.is_empty() && filter.is_default()) {
            return Ok(Vec::new());
        }
        let cap = limit.min(200);
        let my_gen = self
            .search_gen
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        let use_fts = !q.is_empty() && self.fts_ready.load(Ordering::Relaxed);
        let fts_expr = if use_fts {
            build_fts5_query(q_raw).map(|terms| {
                let esc = tid.replace('"', "\"\"");
                format!("thread_id:\"{esc}\" AND text:({terms})")
            })
        } else {
            None
        };

        let ram_deleted = self
            .deleted_ids
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        let ram_trashed_hidden = self
            .trashed_or_hidden_ids
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();

        self.with_search(|conn| -> Result<Vec<SearchHit>, String> {
            if self.search_gen.load(Ordering::Acquire) != my_gen {
                return Ok(Vec::new());
            }
            let (from_ms, to_ms) = resolve_time_bounds(conn, filter.time);
            if from_ms > to_ms {
                return Ok(Vec::new());
            }

            let names = user_names_from_conn(conn);
            let own_uid = own_uid_from_conn(self, conn);
            let thread_deleted = deleted_msg_ids_from_conn(conn, tid);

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
                if q.is_empty() {
                    return true;
                }
                if query_has_diacritics {
                    text.to_lowercase().contains(&q)
                        || (q.chars().any(is_combining_diacritic)
                            && fold_vi_diacritics(text).contains(&q_folded))
                } else {
                    fold_vi_diacritics(text).contains(&q_folded)
                }
            };

            let read_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<FilteredRow> {
                Ok(FilteredRow {
                    row_id: r.get::<_, i64>(0)?,
                    thread_id: r.get::<_, String>(1)?,
                    direction: r.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    sender: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    sender_uid: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                    text: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    ts: r.get::<_, Option<i64>>(6)?.unwrap_or(0),
                    msg_type: r.get::<_, Option<String>>(7)?.unwrap_or_default(),
                    content: r.get::<_, Option<String>>(8)?.unwrap_or_default(),
                    msg_id: r.get::<_, Option<String>>(9)?.unwrap_or_default(),
                    cli_msg_id: r.get::<_, Option<String>>(10)?.unwrap_or_default(),
                })
            };

            let mut candidates: Vec<FilteredRow> = Vec::new();
            let mut seen_row_ids = HashSet::<i64>::new();
            let try_push = |candidates: &mut Vec<FilteredRow>,
                            seen_row_ids: &mut HashSet<i64>,
                            row: FilteredRow|
             -> bool {
                if row.ts < from_ms || row.ts > to_ms {
                    return false;
                }
                let text_matched = matches_query(&row.text)
                    || (!filter.is_default()
                        && matches_query(&content_searchable_summary(&row.content)));
                if !text_matched {
                    return false;
                }
                if !matches_media_kind(filter.kind, &row.msg_type, &row.text, &row.content) {
                    return false;
                }
                if !matches_sender_filter(
                    filter.sender_uid.as_deref(),
                    &own_uid,
                    &row.direction,
                    &row.sender_uid,
                    &row.sender,
                ) {
                    return false;
                }
                if is_deleted_in_thread(&ram_deleted, tid, &row.msg_id, &row.cli_msg_id, row.ts)
                    || is_deleted_in_thread(
                        &thread_deleted,
                        tid,
                        &row.msg_id,
                        &row.cli_msg_id,
                        row.ts,
                    )
                    || is_deleted_in_thread(
                        &ram_trashed_hidden,
                        tid,
                        &row.msg_id,
                        &row.cli_msg_id,
                        row.ts,
                    )
                {
                    return false;
                }
                if seen_row_ids.insert(row.row_id) {
                    candidates.push(row);
                }
                true
            };

            let mut fts_executed = false;
            if let Some(ref expr) = fts_expr {
                let fts_sql = "WITH fts_ids AS MATERIALIZED (
                         SELECT rowid AS mid FROM messages_fts
                         WHERE messages_fts MATCH ?1
                         ORDER BY rowid DESC
                         LIMIT ?2
                     )
                     SELECT m.id, m.thread_id, m.direction, m.sender, COALESCE(m.sender_uid, ''),
                            m.text, m.ts, COALESCE(m.msg_type, ''), COALESCE(m.content, ''),
                            COALESCE(m.msg_id, ''), COALESCE(m.cli_msg_id, '')
                     FROM fts_ids f
                     JOIN messages m ON m.id = f.mid
                     WHERE m.thread_id = ?3
                       AND m.ts >= ?4
                       AND m.ts <= ?5
                       AND COALESCE(m.hidden, 0) = 0
                       AND COALESCE(m.trashed, 0) = 0
                       AND COALESCE(m.msg_type, '') NOT IN ('chat.delete', 'chat.undo', 'recall')";
                if let Ok(mut stmt) = conn.prepare_cached(fts_sql)
                    && let Ok(rows) = stmt.query_map(
                        rusqlite::params![expr, FTS_CANDIDATES_LIMIT, tid, from_ms, to_ms],
                        read_row,
                    )
                {
                    fts_executed = true;
                    for row in rows.flatten() {
                        if self.search_gen.load(Ordering::Acquire) != my_gen {
                            return Ok(Vec::new());
                        }
                        try_push(&mut candidates, &mut seen_row_ids, row);
                    }
                }
            }

            if !fts_executed
                || !filter.is_default()
                || (candidates.is_empty() && (q.is_empty() || has_punct))
            {
                let scan_sql = "SELECT id, thread_id, direction, sender, COALESCE(sender_uid, ''),
                            text, ts, COALESCE(msg_type, ''), COALESCE(content, ''),
                            COALESCE(msg_id, ''), COALESCE(cli_msg_id, '')
                     FROM messages
                     WHERE thread_id = ?1
                       AND ts >= ?2
                       AND ts <= ?3
                       AND COALESCE(hidden, 0) = 0
                       AND COALESCE(trashed, 0) = 0
                       AND COALESCE(msg_type, '') NOT IN ('chat.delete', 'chat.undo', 'recall')
                     ORDER BY ts DESC, id DESC
                     LIMIT ?4";
                let mut stmt = conn.prepare_cached(scan_sql).map_err(|e| e.to_string())?;
                let mut rows = stmt
                    .query(rusqlite::params![
                        tid,
                        from_ms,
                        to_ms,
                        SCAN_CANDIDATES_LIMIT
                    ])
                    .map_err(|e| e.to_string())?;
                let mut scan_matched = 0usize;
                while let Some(r) = rows.next().map_err(|e| e.to_string())? {
                    if self.search_gen.load(Ordering::Acquire) != my_gen {
                        return Ok(Vec::new());
                    }
                    if let Ok(row) = read_row(r)
                        && try_push(&mut candidates, &mut seen_row_ids, row)
                    {
                        scan_matched += 1;
                        if scan_matched >= cap {
                            break;
                        }
                    }
                }
            }

            candidates.sort_by_key(|r| (std::cmp::Reverse(r.ts), std::cmp::Reverse(r.row_id)));
            candidates.truncate(cap);

            let lookup_ctx = SearchLookupCtx {
                thread_id: tid,
                ram_deleted: &ram_deleted,
                ram_trashed_hidden: &ram_trashed_hidden,
                thread_deleted: &thread_deleted,
                names: &names,
                own_uid: &own_uid,
            };
            let mut out = Vec::with_capacity(candidates.len());
            for row in candidates {
                let eff_suid = if row.sender_uid.trim().is_empty() && row.direction == "me" {
                    own_uid.clone()
                } else {
                    row.sender_uid.clone()
                };
                let resolved_sender = resolve_display_sender(&names, &eff_suid, &row.sender);
                let (media_url, thumb_url) = extract_media_urls(&row.msg_type, &row.content);
                let preceding = find_preceding_text(conn, &lookup_ctx, row.ts, row.row_id);
                let (preceding_text, preceding_sender, preceding_ts) = match preceding {
                    Some(p) => (p.text, p.sender, p.ts),
                    None => (String::new(), String::new(), 0),
                };
                out.push(SearchHit {
                    thread_id: row.thread_id,
                    msg_id: row.msg_id,
                    cli_id: row.cli_msg_id,
                    sender: resolved_sender,
                    text: row.text,
                    ts: row.ts,
                    mine: row.direction == "me",
                    sender_uid: eff_suid,
                    msg_type: row.msg_type,
                    media_url,
                    thumb_url,
                    preceding_text,
                    preceding_sender,
                    preceding_ts,
                });
            }
            Ok(out)
        })?
    }

    /// List distinct `(sender_uid, display_name)` participants with visible messages in `thread_id`
    /// on the dedicated `search_conn` (`query_only = ON`).
    pub fn list_thread_senders(&self, thread_id: &str) -> Result<Vec<(String, String)>, String> {
        let tid = thread_id.trim();
        if tid.is_empty() {
            return Ok(Vec::new());
        }
        let ram_deleted = self
            .deleted_ids
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        let ram_trashed_hidden = self
            .trashed_or_hidden_ids
            .lock()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();

        self.with_search(|conn| -> Result<Vec<(String, String)>, String> {
            let names = user_names_from_conn(conn);
            let own_uid = own_uid_from_conn(self, conn);
            let thread_deleted = deleted_msg_ids_from_conn(conn, tid);

            let mut stmt = conn
                .prepare_cached(
                    "SELECT COALESCE(sender_uid, ''), COALESCE(sender, ''), direction,
                            COALESCE(msg_id, ''), COALESCE(cli_msg_id, ''), COALESCE(ts, 0)
                     FROM messages
                     WHERE thread_id = ?1
                       AND COALESCE(hidden, 0) = 0
                       AND COALESCE(trashed, 0) = 0
                       AND COALESCE(msg_type, '') NOT IN ('chat.delete', 'chat.undo', 'recall')
                     ORDER BY ts DESC, id DESC
                     LIMIT ?2",
                )
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map(rusqlite::params![tid, SENDERS_SCAN_LIMIT], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, i64>(5)?,
                    ))
                })
                .map_err(|e| e.to_string())?;

            let mut by_uid: HashMap<String, String> = HashMap::new();
            for (raw_suid, raw_sender, direction, msg_id, cli_msg_id, ts) in rows.flatten() {
                if is_deleted_in_thread(&ram_deleted, tid, &msg_id, &cli_msg_id, ts)
                    || is_deleted_in_thread(&thread_deleted, tid, &msg_id, &cli_msg_id, ts)
                    || is_deleted_in_thread(&ram_trashed_hidden, tid, &msg_id, &cli_msg_id, ts)
                {
                    continue;
                }
                let suid = raw_suid.trim();
                let sender = raw_sender.trim();
                let key = if !suid.is_empty() && suid != "0" {
                    suid.to_string()
                } else if direction == "me" {
                    if !own_uid.is_empty() {
                        own_uid.clone()
                    } else if !sender.is_empty() {
                        sender.to_string()
                    } else {
                        "me".to_string()
                    }
                } else if !sender.is_empty() {
                    sender.to_string()
                } else {
                    continue;
                };
                let label = resolve_display_sender(&names, &key, sender);
                by_uid
                    .entry(key)
                    .and_modify(|existing| {
                        if existing.is_empty() && !label.is_empty() {
                            *existing = label.clone();
                        }
                    })
                    .or_insert(label);
            }

            let mut out: Vec<(String, String)> = by_uid.into_iter().collect();
            out.sort_by(|a, b| {
                a.1.to_lowercase()
                    .cmp(&b.1.to_lowercase())
                    .then_with(|| a.0.cmp(&b.0))
            });
            Ok(out)
        })?
    }
}
