//! SQLite repository modules and shared persistence helpers.

pub mod conversations;
pub mod drafts_albums;
pub mod files;
pub mod messages;
pub mod reactions;
pub mod search;
pub mod search_filtered;
pub mod settings;
pub mod sync;
pub mod sync_gaps;
pub mod todos;
pub mod users;

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use zalo_content::text::deleted_ids_from_content;

pub(crate) use reactions::update_message_reactions_by_ids;

pub(crate) const MAX_DELETED_TOMBSTONES: usize = 10_000;
pub(crate) const MAX_IDS_PER_NOTICE: usize = 64;
const MAX_REMOTE_TOMBSTONES_PER_THREAD: i64 = 500;
const MAX_LOCAL_TOMBSTONES_PER_THREAD: i64 = 2_000;

pub(crate) fn now_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(crate) fn next_tombstone_clock_us() -> i64 {
    static LAST_US: AtomicI64 = AtomicI64::new(0);
    let now_us = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as i64)
        .unwrap_or(0);
    let mut prev = LAST_US.load(Ordering::Relaxed);
    loop {
        let next = now_us.max(prev + 1);
        match LAST_US.compare_exchange_weak(prev, next, Ordering::AcqRel, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(cur) => prev = cur,
        }
    }
}

/// Detect 32-character uppercase alphanumeric `globalId` from `transfer-sync-v2` (user/OA/Cloud).
/// Requires at least one ASCII uppercase letter so 32-digit numeric UIDs are never misclassified.
pub fn looks_like_global_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        && id.bytes().any(|b| b.is_ascii_uppercase())
}

pub(crate) fn infer_sender_uid(
    direction: &str,
    _sender: &str,
    explicit_uid: &str,
    content: &str,
) -> String {
    let exp = explicit_uid.trim();
    if !exp.is_empty() && exp != "0" {
        return exp.to_string();
    }
    if direction != "me"
        && !content.is_empty()
        && (content.contains("uidFrom") || content.contains("senderUid"))
        && let Ok(v) = serde_json::from_str::<Value>(content)
    {
        for key in ["senderUid", "uidFrom"] {
            if let Some(val) = v.get(key) {
                let s = match val {
                    Value::String(st) => st.trim().to_string(),
                    Value::Number(n) => n.to_string(),
                    _ => String::new(),
                };
                if !s.is_empty() && s != "0" {
                    return s;
                }
            }
        }
    }
    String::new()
}

/// Strip `propertyExt` when it only contains default Zalo telemetry unused by the UI,
/// preserving `mentions` and `decorInfo`.
pub fn compact_message_content(content: &str) -> String {
    if content.is_empty() || !content.contains("propertyExt") {
        return content.to_string();
    }
    let Ok(mut val) = serde_json::from_str::<Value>(content) else {
        return content.to_string();
    };
    let Some(obj) = val.as_object_mut() else {
        return content.to_string();
    };
    let keep_prop = obj
        .get("propertyExt")
        .map(|p| {
            let s = p.to_string();
            s.contains("mentions") || s.contains("decorInfo")
        })
        .unwrap_or(false);
    if !keep_prop {
        obj.remove("propertyExt");
    } else {
        return content.to_string();
    }
    if obj.is_empty() {
        String::new()
    } else {
        val.to_string()
    }
}

pub(crate) fn valid_msg_id(id: Option<&str>) -> Option<&str> {
    id.map(str::trim).filter(|s| !s.is_empty() && *s != "0")
}

pub(crate) fn is_generic_media_label(text: &str) -> bool {
    matches!(
        text.trim(),
        "" | "[Ảnh]"
            | "[Tệp]"
            | "[Sticker]"
            | "[Video]"
            | "[Tin nhắn]"
            | "[Tin nhắn thoại]"
            | "[GIF]"
            | "[Danh thiếp]"
            | "[Liên kết]"
            | "[Vị trí]"
            | "[Hình vẽ]"
            | "[Cuộc gọi]"
    )
}

pub(crate) fn content_dedupe_prefix(content: &str) -> String {
    content.trim().chars().take(96).collect()
}

/// Build a JSON payload preserving original content (`orig_text`, `orig_type`, `orig_content`)
/// along with recall metadata (`recalled_at`, `recalled_by`) for Anti-Recall.
pub(crate) fn build_recalled_content_with_meta(
    orig_type: &str,
    orig_text: &str,
    orig_content: &str,
    recalled_at: i64,
    recalled_by: &str,
) -> String {
    if orig_type == "chat.undo" || orig_type == "recall" {
        if orig_content.contains("\"orig_text\"")
            || orig_content.contains("\"orig_content\"")
            || orig_content.contains("\"orig_type\"")
        {
            return orig_content.to_string();
        }
        if !orig_text.trim().is_empty() && orig_text.trim() != "Tin nhắn đã được thu hồi"
        {
            return serde_json::json!({
                "recalled": true,
                "recalled_at": recalled_at,
                "recalled_by": recalled_by,
                "orig_text": orig_text,
                "orig_type": orig_type,
                "orig_content": orig_content,
            })
            .to_string();
        }
        return if orig_content.trim().is_empty() {
            serde_json::json!({
                "recalled": true,
                "recalled_at": recalled_at,
                "recalled_by": recalled_by,
            })
            .to_string()
        } else {
            orig_content.to_string()
        };
    }
    serde_json::json!({
        "recalled": true,
        "recalled_at": recalled_at,
        "recalled_by": recalled_by,
        "orig_text": orig_text,
        "orig_type": orig_type,
        "orig_content": orig_content,
    })
    .to_string()
}

/// Build a JSON payload preserving original content (`orig_text`, `orig_type`, `orig_content`) for Anti-Recall.
pub(crate) fn build_recalled_content(
    orig_type: &str,
    orig_text: &str,
    orig_content: &str,
) -> String {
    build_recalled_content_with_meta(orig_type, orig_text, orig_content, 0, "")
}

/// Locate `messages.id` within `thread_id` matching `msg_id` against `msg_id` ONLY
/// and `cli_msg_id` against `cli_msg_id` ONLY (never cross-column, never cross-thread).
pub(crate) fn find_message_rowids_in_thread_exact(
    conn: &rusqlite::Connection,
    thread_id: &str,
    mid: Option<&str>,
    cid: Option<&str>,
) -> Vec<i64> {
    let tid = thread_id.trim();
    if tid.is_empty() || tid == "0" {
        return Vec::new();
    }
    let mut out = Vec::new();
    if let Some(m) = valid_msg_id(mid)
        && let Ok(mut st_m) =
            conn.prepare_cached("SELECT id FROM messages WHERE thread_id = ?1 AND msg_id = ?2")
        && let Ok(rows) = st_m.query_map(rusqlite::params![tid, m], |r| r.get::<_, i64>(0))
    {
        for id in rows.flatten() {
            if !out.contains(&id) {
                out.push(id);
            }
        }
    }
    if let Some(c) = valid_msg_id(cid)
        && let Ok(mut st_c) =
            conn.prepare_cached("SELECT id FROM messages WHERE thread_id = ?1 AND cli_msg_id = ?2")
        && let Ok(rows) = st_c.query_map(rusqlite::params![tid, c], |r| r.get::<_, i64>(0))
    {
        for id in rows.flatten() {
            if !out.contains(&id) {
                out.push(id);
            }
        }
    }
    out
}

/// Locate `messages.id` within `thread_id` matching any ID in `ids` against `msg_id` or `cli_msg_id`
/// strictly scoped to `thread_id`.
pub(crate) fn find_message_rowids_in_thread_by_ids(
    conn: &rusqlite::Connection,
    thread_id: &str,
    ids: &[String],
) -> Vec<i64> {
    let tid = thread_id.trim();
    if tid.is_empty() || tid == "0" || ids.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut st_m = conn
        .prepare_cached("SELECT id FROM messages WHERE thread_id = ?1 AND msg_id = ?2")
        .ok();
    let mut st_c = conn
        .prepare_cached("SELECT id FROM messages WHERE thread_id = ?1 AND cli_msg_id = ?2")
        .ok();
    for raw in ids.iter().take(MAX_IDS_PER_NOTICE) {
        let Some(k) = valid_msg_id(Some(raw)) else {
            continue;
        };
        if let Some(ref mut st) = st_m
            && let Ok(rows) = st.query_map(rusqlite::params![tid, k], |r| r.get::<_, i64>(0))
        {
            for id in rows.flatten() {
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
        if let Some(ref mut st) = st_c
            && let Ok(rows) = st.query_map(rusqlite::params![tid, k], |r| r.get::<_, i64>(0))
        {
            for id in rows.flatten() {
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
    }
    out
}

/// Legacy unscoped exact-column lookup (matching `msg_id` -> `msg_id` and `cli_msg_id` -> `cli_msg_id` only).
pub(crate) fn find_message_rowids_exact_unscoped(
    conn: &rusqlite::Connection,
    mid: Option<&str>,
    cid: Option<&str>,
) -> Vec<i64> {
    let mut out = Vec::new();
    if let Some(m) = valid_msg_id(mid)
        && let Ok(mut st_m) = conn.prepare_cached("SELECT id FROM messages WHERE msg_id = ?1")
        && let Ok(rows) = st_m.query_map(rusqlite::params![m], |r| r.get::<_, i64>(0))
    {
        for id in rows.flatten() {
            if !out.contains(&id) {
                out.push(id);
            }
        }
    }
    if let Some(c) = valid_msg_id(cid)
        && let Ok(mut st_c) = conn.prepare_cached("SELECT id FROM messages WHERE cli_msg_id = ?1")
        && let Ok(rows) = st_c.query_map(rusqlite::params![c], |r| r.get::<_, i64>(0))
    {
        for id in rows.flatten() {
            if !out.contains(&id) {
                out.push(id);
            }
        }
    }
    out
}

/// Legacy unscoped lookup for single-list trait methods (`MessageRepository::delete_messages_by_ids` / `recall_messages_by_ids`).
pub(crate) fn find_message_rowids_by_ids(
    conn: &rusqlite::Connection,
    mid: &str,
    cid: &str,
) -> Vec<i64> {
    let mut out = Vec::new();
    let mut keys: Vec<&str> = Vec::with_capacity(2);
    let m = mid.trim();
    if !m.is_empty() && m != "0" {
        keys.push(m);
    }
    let c = cid.trim();
    if !c.is_empty() && c != "0" && !keys.contains(&c) {
        keys.push(c);
    }
    if keys.is_empty() {
        return out;
    }
    if let Ok(mut st_m) = conn.prepare_cached("SELECT id FROM messages WHERE msg_id = ?1") {
        for &k in &keys {
            if let Ok(rows) = st_m.query_map(rusqlite::params![k], |r| r.get::<_, i64>(0)) {
                for id in rows.flatten() {
                    if !out.contains(&id) {
                        out.push(id);
                    }
                }
            }
        }
    }
    if let Ok(mut st_c) = conn.prepare_cached("SELECT id FROM messages WHERE cli_msg_id = ?1") {
        for &k in &keys {
            if let Ok(rows) = st_c.query_map(rusqlite::params![k], |r| r.get::<_, i64>(0)) {
                for id in rows.flatten() {
                    if !out.contains(&id) {
                        out.push(id);
                    }
                }
            }
        }
    }
    out
}

#[inline]
pub(crate) fn thread_tombstone_key(thread_id: &str, id: &str) -> Option<String> {
    let tid = thread_id.trim();
    let k = id.trim();
    if tid.is_empty() || tid == "0" || k.is_empty() || k == "0" {
        None
    } else {
        Some(format!("tid:{tid}:{k}"))
    }
}

#[inline]
pub(crate) fn thread_msg_tombstone_key(thread_id: &str, mid: &str) -> Option<String> {
    let tid = thread_id.trim();
    let k = mid.trim();
    if tid.is_empty() || tid == "0" || k.is_empty() || k == "0" {
        None
    } else {
        Some(format!("tid:{tid}:m:{k}"))
    }
}

#[inline]
pub(crate) fn thread_cli_tombstone_key(thread_id: &str, cid: &str) -> Option<String> {
    let tid = thread_id.trim();
    let k = cid.trim();
    if tid.is_empty() || tid == "0" || k.is_empty() || k == "0" {
        None
    } else {
        Some(format!("tid:{tid}:c:{k}"))
    }
}

#[inline]
pub(crate) fn ts_tombstone_key(thread_id: &str, ts: i64) -> Option<String> {
    let tid = thread_id.trim();
    if tid.is_empty() || tid == "0" || ts <= 0 {
        None
    } else {
        Some(format!("ts:{tid}:{ts}"))
    }
}

pub(crate) fn load_trashed_or_hidden_from_conn(conn: &rusqlite::Connection) -> HashSet<String> {
    let mut set = HashSet::new();
    let Ok(mut stmt) = conn.prepare(
        "SELECT thread_id, COALESCE(msg_id, ''), COALESCE(cli_msg_id, ''), COALESCE(ts, 0)
         FROM messages WHERE hidden = 1
         UNION ALL
         SELECT thread_id, COALESCE(msg_id, ''), COALESCE(cli_msg_id, ''), COALESCE(ts, 0)
         FROM messages WHERE trashed = 1",
    ) else {
        return set;
    };
    if let Ok(rows) = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, i64>(3)?,
        ))
    }) {
        for (tid, mid, cid, ts) in rows.flatten() {
            let has_mid = valid_msg_id(Some(&mid)).is_some();
            let has_cid = valid_msg_id(Some(&cid)).is_some();
            if let Some(tk) = thread_tombstone_key(&tid, &mid) {
                set.insert(tk);
            }
            if let Some(tk) = thread_tombstone_key(&tid, &cid) {
                set.insert(tk);
            }
            if !has_mid
                && !has_cid
                && let Some(tsk) = ts_tombstone_key(&tid, ts)
            {
                set.insert(tsk);
            }
        }
    }
    set
}

pub(crate) fn load_deleted_ids_from_conn(conn: &rusqlite::Connection) -> HashSet<String> {
    let mut set = HashSet::new();
    let cap = MAX_DELETED_TOMBSTONES * 2;
    let query = conn
        .prepare("SELECT tomb_key FROM deleted_tombstones ORDER BY is_remote ASC, deleted_at DESC LIMIT ?1")
        .or_else(|_| conn.prepare("SELECT tomb_key FROM deleted_tombstones ORDER BY deleted_at DESC LIMIT ?1"));
    if let Ok(mut stmt) = query
        && let Ok(rows) = stmt.query_map(rusqlite::params![cap as i64], |r| r.get::<_, String>(0))
    {
        for k in rows.flatten() {
            if !k.trim().is_empty() && k != "0" {
                set.insert(k);
            }
        }
    }
    if let Ok(raw) = conn.query_row(
        "SELECT value FROM settings WHERE key = 'deleted_msg_ids'",
        [],
        |r| r.get::<_, String>(0),
    ) && let Ok(legacy) = serde_json::from_str::<Vec<String>>(&raw)
    {
        for s in legacy {
            if !s.trim().is_empty() && s != "0" && set.len() < cap {
                set.insert(s);
            }
        }
    }
    set
}

pub(crate) fn record_deleted_tombstones_in_conn(
    conn: &rusqlite::Connection,
    keys: &[String],
) -> bool {
    record_deleted_tombstones_scoped_in_conn(conn, "", keys, false)
}

pub(crate) fn record_deleted_tombstones_scoped_in_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
    keys: &[String],
    is_remote: bool,
) -> bool {
    if keys.is_empty() {
        return false;
    }
    let tid = thread_id.trim();
    let remote_i = i64::from(is_remote);
    if let Ok(mut ins) = conn.prepare_cached(
        "INSERT INTO deleted_tombstones (tomb_key, deleted_at, thread_id, is_remote)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(tomb_key) DO UPDATE SET
             deleted_at = excluded.deleted_at,
             thread_id = CASE WHEN excluded.thread_id != '' THEN excluded.thread_id ELSE deleted_tombstones.thread_id END,
             is_remote = MIN(deleted_tombstones.is_remote, excluded.is_remote)",
    ) {
        for k in keys {
            let trimmed = k.trim();
            if trimmed.is_empty() || trimmed == "0" {
                continue;
            }
            let stamp = next_tombstone_clock_us();
            let _ = ins.execute(rusqlite::params![trimmed, stamp, tid, remote_i]);
        }
    } else if let Ok(mut ins) = conn.prepare_cached(
        "INSERT INTO deleted_tombstones (tomb_key, deleted_at)
         VALUES (?1, ?2)
         ON CONFLICT(tomb_key) DO UPDATE SET deleted_at = excluded.deleted_at",
    ) {
        for k in keys {
            let trimmed = k.trim();
            if trimmed.is_empty() || trimmed == "0" {
                continue;
            }
            let stamp = next_tombstone_clock_us();
            let _ = ins.execute(rusqlite::params![trimmed, stamp]);
        }
    }

    let mut pruned = false;
    if !tid.is_empty() {
        let per_thread_cap = if is_remote {
            MAX_REMOTE_TOMBSTONES_PER_THREAD
        } else {
            MAX_LOCAL_TOMBSTONES_PER_THREAD
        };
        let thread_cnt: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM deleted_tombstones WHERE thread_id = ?1 AND is_remote = ?2",
                rusqlite::params![tid, remote_i],
                |r| r.get(0),
            )
            .unwrap_or(0);
        if thread_cnt > per_thread_cap {
            let _ = conn.execute(
                "DELETE FROM deleted_tombstones
                 WHERE thread_id = ?1 AND is_remote = ?2
                   AND tomb_key NOT IN (
                       SELECT tomb_key FROM deleted_tombstones
                       WHERE thread_id = ?1 AND is_remote = ?2
                       ORDER BY deleted_at DESC
                       LIMIT ?3
                   )",
                rusqlite::params![tid, remote_i, per_thread_cap],
            );
            pruned = true;
        }
    }

    let remote_total: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM deleted_tombstones WHERE is_remote = 1",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if remote_total > MAX_DELETED_TOMBSTONES as i64 {
        let _ = conn.execute(
            "DELETE FROM deleted_tombstones
             WHERE is_remote = 1
               AND tomb_key NOT IN (
                   SELECT tomb_key FROM deleted_tombstones
                   WHERE is_remote = 1
                   ORDER BY deleted_at DESC
                   LIMIT ?1
               )",
            rusqlite::params![MAX_DELETED_TOMBSTONES as i64],
        );
        pruned = true;
    }

    let local_total: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM deleted_tombstones WHERE is_remote = 0",
            [],
            |r| r.get(0),
        )
        .unwrap_or(0);
    if local_total > MAX_DELETED_TOMBSTONES as i64 {
        let _ = conn.execute(
            "DELETE FROM deleted_tombstones
             WHERE is_remote = 0
               AND tomb_key NOT IN (
                   SELECT tomb_key FROM deleted_tombstones
                   WHERE is_remote = 0
                   ORDER BY deleted_at DESC
                   LIMIT ?1
               )",
            rusqlite::params![MAX_DELETED_TOMBSTONES as i64],
        );
        pruned = true;
    }
    pruned
}

pub(crate) fn all_deleted_msg_ids_by_thread(
    conn: &rusqlite::Connection,
) -> HashMap<String, HashSet<String>> {
    let mut map: HashMap<String, HashSet<String>> = HashMap::new();
    let Ok(mut stmt) = conn
        .prepare_cached("SELECT thread_id, content FROM messages WHERE msg_type = 'chat.delete'")
    else {
        return map;
    };
    let Ok(rows) = stmt.query_map([], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?))
    }) else {
        return map;
    };
    for (tid, content_opt) in rows.flatten() {
        if let Some(content) = content_opt {
            let ids = deleted_ids_from_content(&content);
            if !ids.is_empty() {
                let entry = map.entry(tid).or_default();
                for id in ids {
                    entry.insert(id);
                }
            }
        }
    }
    map
}

pub(crate) fn deleted_msg_ids_from_conn(
    conn: &rusqlite::Connection,
    thread_id: &str,
) -> HashSet<String> {
    let mut out = HashSet::new();
    let Ok(mut stmt) = conn.prepare_cached(
        "SELECT content FROM messages WHERE thread_id=?1 AND msg_type='chat.delete'",
    ) else {
        return out;
    };
    let Ok(rows) = stmt.query_map(rusqlite::params![thread_id], |r| {
        r.get::<_, Option<String>>(0)
    }) else {
        return out;
    };
    for content in rows.flatten().flatten() {
        for id in deleted_ids_from_content(&content) {
            out.insert(id);
        }
    }
    out
}

pub(crate) fn is_deleted_in_thread(
    deleted: &HashSet<String>,
    thread_id: &str,
    msg_id: &str,
    cli_msg_id: &str,
    ts: i64,
) -> bool {
    if deleted.is_empty() {
        return false;
    }
    let tid = thread_id.trim();
    let mid = msg_id.trim();
    let cid = cli_msg_id.trim();
    if !mid.is_empty() && mid != "0" {
        if deleted.contains(mid) {
            return true;
        }
        if !tid.is_empty()
            && (deleted.contains(&format!("tid:{tid}:{mid}"))
                || deleted.contains(&format!("tid:{tid}:m:{mid}")))
        {
            return true;
        }
    }
    if !cid.is_empty() && cid != "0" {
        if deleted.contains(cid) {
            return true;
        }
        if !tid.is_empty()
            && (deleted.contains(&format!("tid:{tid}:{cid}"))
                || deleted.contains(&format!("tid:{tid}:c:{cid}")))
        {
            return true;
        }
    }
    ts > 0 && !tid.is_empty() && deleted.contains(&format!("ts:{tid}:{ts}"))
}

pub(crate) fn is_deletion_notice(msg_type: &str) -> bool {
    matches!(msg_type, "chat.delete" | "chat.text.delete" | "chat.undo")
}

pub(crate) fn content_mentions_uid(content: &str, uid: &str) -> bool {
    if content.is_empty() || !content.contains("mentions") {
        return false;
    }
    let target = uid.trim();
    let check_arr = |arr: &[Value]| -> bool {
        for item in arr {
            let item_uid = match item.get("uid") {
                Some(Value::String(s)) => s.trim().to_string(),
                Some(Value::Number(n)) => n.to_string(),
                _ => String::new(),
            };
            if item_uid == "-1" || (!target.is_empty() && item_uid == target) {
                return true;
            }
        }
        false
    };
    let check_mentions_val = |mv: &Value| -> bool {
        match mv {
            Value::Array(arr) => check_arr(arr),
            Value::String(s) => serde_json::from_str::<Value>(s)
                .ok()
                .and_then(|parsed| parsed.as_array().map(|arr| check_arr(arr)))
                .unwrap_or(false),
            _ => false,
        }
    };
    let Ok(v) = serde_json::from_str::<Value>(content) else {
        return false;
    };
    if let Some(mv) = v.get("mentions")
        && check_mentions_val(mv)
    {
        return true;
    }
    if let Some(pm) = v.pointer("/propertyExt/mentions")
        && check_mentions_val(pm)
    {
        return true;
    }
    if let Some(ext_val) = v.pointer("/propertyExt/ext") {
        let ext_parsed = match ext_val {
            Value::String(s) => serde_json::from_str::<Value>(s).ok(),
            Value::Object(_) => Some(ext_val.clone()),
            _ => None,
        };
        if let Some(em) = ext_parsed.as_ref().and_then(|o| o.get("mentions"))
            && check_mentions_val(em)
        {
            return true;
        }
    }
    if let Some(params_val) = v.get("params") {
        let params_parsed = match params_val {
            Value::String(s) => serde_json::from_str::<Value>(s).ok(),
            Value::Object(_) => Some(params_val.clone()),
            _ => None,
        };
        if let Some(pm) = params_parsed.as_ref().and_then(|o| o.get("mentions"))
            && check_mentions_val(pm)
        {
            return true;
        }
    }
    false
}

/// Recompute `conversations.last_text / last_msg_type / last_ts / last_msg_id / last_cli_msg_id`
/// from the latest valid remaining row in `messages` (skipping `chat.delete`, `trashed=1`, AND `hidden=1`).
pub(crate) fn refresh_conversation_last_in_conn(conn: &rusqlite::Connection, tid: &str) {
    let latest: Option<(String, String, i64, String, String)> = conn
        .query_row(
            "SELECT COALESCE(text, ''), COALESCE(msg_type, ''), ts,
                    COALESCE(msg_id, ''), COALESCE(cli_msg_id, '')
             FROM messages
             WHERE thread_id = ?1
               AND COALESCE(msg_type, '') != 'chat.delete'
               AND COALESCE(trashed, 0) = 0
               AND COALESCE(hidden, 0) = 0
             ORDER BY ts DESC, id DESC LIMIT 1",
            rusqlite::params![tid],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )
        .ok();
    if let Some((text, msg_type, ts, msg_id, cli_msg_id)) = latest {
        let label: String = text.chars().take(120).collect();
        let _ = conn.execute(
            "UPDATE conversations
             SET last_text = ?1,
                 last_msg_type = ?2,
                 last_ts = ?3,
                 last_msg_id = ?4,
                 last_cli_msg_id = ?5
             WHERE id = ?6",
            rusqlite::params![label, msg_type, ts, msg_id, cli_msg_id, tid],
        );
    } else {
        let _ = conn.execute(
            "UPDATE conversations
             SET last_text = '',
                 last_msg_type = '',
                 last_msg_id = '',
                 last_cli_msg_id = ''
             WHERE id = ?1",
            rusqlite::params![tid],
        );
    }
}
