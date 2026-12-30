//! Reaction ledger (`reaction_actions`) and per-message reaction aggregation.

use std::collections::{BTreeMap, HashSet};

use super::{
    find_message_rowids_exact_unscoped, find_message_rowids_in_thread_exact, valid_msg_id,
};
use crate::sqlite::Db;

/// Parameters for persisting a thread-scoped message reaction event.
#[derive(Clone, Copy, Debug, Default)]
pub struct ThreadReactionOp<'a> {
    pub thread_id: &'a str,
    pub msg_id: &'a str,
    pub cli_msg_id: &'a str,
    pub action_id: &'a str,
    pub icon: &'a str,
    pub uid: &'a str,
    pub remove: bool,
}

pub(crate) fn update_message_reactions_by_ids(
    conn: &rusqlite::Connection,
    mid: &str,
    cid: &str,
    json: &str,
) -> bool {
    let ids =
        find_message_rowids_exact_unscoped(conn, valid_msg_id(Some(mid)), valid_msg_id(Some(cid)));
    if ids.is_empty() {
        return true;
    }
    let Ok(mut st) = conn.prepare_cached("UPDATE messages SET reactions = ?1 WHERE id = ?2") else {
        return false;
    };
    let mut ok = true;
    for id in ids {
        if st.execute(rusqlite::params![json, id]).is_err() {
            ok = false;
        }
    }
    ok
}

pub(crate) fn update_message_reactions_in_thread(
    conn: &rusqlite::Connection,
    thread_id: &str,
    mid: &str,
    cid: &str,
    json: &str,
) -> bool {
    let tid = thread_id.trim();
    if tid.is_empty() || tid == "0" {
        return false;
    }
    let ids = find_message_rowids_in_thread_exact(
        conn,
        tid,
        valid_msg_id(Some(mid)),
        valid_msg_id(Some(cid)),
    );
    if ids.is_empty() {
        return true;
    }
    let Ok(mut st) =
        conn.prepare_cached("UPDATE messages SET reactions = ?1 WHERE id = ?2 AND thread_id = ?3")
    else {
        return false;
    };
    let mut ok = true;
    for id in ids {
        if st.execute(rusqlite::params![json, id, tid]).is_err() {
            ok = false;
        }
    }
    ok
}

impl Db {
    pub fn apply_reaction(&self, msg_id: &str, icon: &str, uid: &str, remove: bool) -> bool {
        self.apply_reaction_ids(msg_id, "", icon, uid, remove)
    }

    /// Update reactions by `(msg_id, cli_msg_id)` pair without double-counting when one message matches both IDs.
    pub fn apply_reaction_ids(
        &self,
        msg_id: &str,
        cli_msg_id: &str,
        icon: &str,
        uid: &str,
        remove: bool,
    ) -> bool {
        self.apply_reaction_ids_action(msg_id, cli_msg_id, "", icon, uid, remove)
    }

    /// Thread-scoped reaction persistence and ledger deduplication (`msg_id` matches `msg_id` only,
    /// `cli_msg_id` matches `cli_msg_id` only, scoped strictly to `thread_id`).
    pub fn apply_reaction_in_thread(&self, op: &ThreadReactionOp<'_>) -> bool {
        let tid = op.thread_id.trim();
        if tid.is_empty() || tid == "0" {
            return false;
        }
        self.apply_reaction_inner(Some(tid), op)
    }

    /// Read `reaction_actions` events matching `mid` against `msg_id` ONLY and `cid` against `cli_msg_id` ONLY.
    /// When `thread_id` is non-empty, restricts to `(thread_id = ?1 OR thread_id = '')`.
    fn fetch_reaction_actions_for_ids_in_thread(
        conn: &rusqlite::Connection,
        thread_id: &str,
        mid: &str,
        cid: &str,
    ) -> Vec<(i64, String, String, String, i64, i64)> {
        let tid = thread_id.trim();
        let m = valid_msg_id(Some(mid));
        let c = valid_msg_id(Some(cid));
        if m.is_none() && c.is_none() {
            return Vec::new();
        }
        let mut seen_rowids = HashSet::new();
        let mut out = Vec::new();

        let map_row =
            |r: &rusqlite::Row<'_>| -> rusqlite::Result<(i64, String, String, String, i64, i64)> {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            };

        if let Some(mv) = m {
            let sql = if tid.is_empty() {
                "SELECT rowid, action_id, icon, uid, removed, ts FROM reaction_actions WHERE msg_id = ?1"
            } else {
                "SELECT rowid, action_id, icon, uid, removed, ts FROM reaction_actions WHERE msg_id = ?1 AND (thread_id = ?2 OR thread_id = '')"
            };
            if let Ok(mut st) = conn.prepare_cached(sql) {
                let res = if tid.is_empty() {
                    st.query_map(rusqlite::params![mv], map_row)
                } else {
                    st.query_map(rusqlite::params![mv, tid], map_row)
                };
                if let Ok(rows) = res {
                    for item in rows.flatten() {
                        if seen_rowids.insert(item.0) {
                            out.push(item);
                        }
                    }
                }
            }
        }

        if let Some(cv) = c {
            let sql = if tid.is_empty() {
                "SELECT rowid, action_id, icon, uid, removed, ts FROM reaction_actions WHERE cli_msg_id = ?1"
            } else {
                "SELECT rowid, action_id, icon, uid, removed, ts FROM reaction_actions WHERE cli_msg_id = ?1 AND (thread_id = ?2 OR thread_id = '')"
            };
            if let Ok(mut st) = conn.prepare_cached(sql) {
                let res = if tid.is_empty() {
                    st.query_map(rusqlite::params![cv], map_row)
                } else {
                    st.query_map(rusqlite::params![cv, tid], map_row)
                };
                if let Ok(rows) = res {
                    for item in rows.flatten() {
                        if seen_rowids.insert(item.0) {
                            out.push(item);
                        }
                    }
                }
            }
        }
        out
    }

    pub(crate) fn recompute_reactions_from_ledger_in_thread(
        conn: &rusqlite::Connection,
        thread_id: &str,
        mid: &str,
        cid: &str,
    ) -> Option<BTreeMap<String, Vec<String>>> {
        let mut entries = Self::fetch_reaction_actions_for_ids_in_thread(conn, thread_id, mid, cid);
        if entries.is_empty() {
            return None;
        }
        let cast_sqlite_int = |s: &str| -> i64 {
            let t = s.trim_start();
            let end = t
                .char_indices()
                .take_while(|&(i, ch)| ch.is_ascii_digit() || (i == 0 && (ch == '-' || ch == '+')))
                .map(|(i, ch)| i + ch.len_utf8())
                .last()
                .unwrap_or(0);
            t[..end].parse::<i64>().unwrap_or(0)
        };
        entries.sort_by(|a, b| {
            cast_sqlite_int(&a.1)
                .cmp(&cast_sqlite_int(&b.1))
                .then_with(|| a.1.cmp(&b.1))
        });
        let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (_, _, ricon, ruid, rrem, _) in entries {
            let norm = ricon.trim();
            if rrem != 0 || norm.is_empty() {
                for uids in map.values_mut() {
                    uids.retain(|u| u != &ruid);
                }
                map.retain(|_, uids| !uids.is_empty());
            } else {
                map.entry(norm.to_string()).or_default().push(ruid);
            }
        }
        Some(map)
    }

    /// Rebuild the exact `{icon: [uid, ...]}` map from the `reaction_actions` ledger in ascending
    /// `action_id` order — eliminates double-counting and preserves reactions arriving before the message.
    pub(crate) fn recompute_reactions_from_ledger(
        conn: &rusqlite::Connection,
        mid: &str,
        cid: &str,
    ) -> Option<BTreeMap<String, Vec<String>>> {
        Self::recompute_reactions_from_ledger_in_thread(conn, "", mid, cid)
    }

    /// Update reactions with durable `action_id` deduplication in SQLite.
    pub fn apply_reaction_ids_action(
        &self,
        msg_id: &str,
        cli_msg_id: &str,
        action_id: &str,
        icon: &str,
        uid: &str,
        remove: bool,
    ) -> bool {
        let op = ThreadReactionOp {
            thread_id: "",
            msg_id,
            cli_msg_id,
            action_id,
            icon,
            uid,
            remove,
        };
        self.apply_reaction_inner(None, &op)
    }

    fn apply_reaction_inner(&self, thread_id: Option<&str>, op: &ThreadReactionOp<'_>) -> bool {
        let tid = thread_id.map(str::trim).unwrap_or("");
        let mid = op.msg_id.trim();
        let cid = op.cli_msg_id.trim();
        let aid = op.action_id.trim();
        let icon = op.icon;
        let uid = op.uid;
        let remove = op.remove;
        if ((mid.is_empty() || mid == "0") && (cid.is_empty() || cid == "0")) || uid.is_empty() {
            return false;
        }
        let Ok(conn) = self.lock() else { return false };
        let norm_icon = icon.trim();
        let is_rem = remove || norm_icon.is_empty();
        if !aid.is_empty() {
            let norm_store_icon = if is_rem { "" } else { norm_icon };
            let rem_flag = i64::from(is_rem);
            let now_sec = super::now_seconds();

            let exists: bool = conn
                .prepare_cached("SELECT 1 FROM reaction_actions WHERE action_id = ?1 LIMIT 1")
                .and_then(|mut st| st.query_row(rusqlite::params![aid], |_| Ok(true)))
                .unwrap_or(false);
            if exists {
                return false;
            }

            let existing_entries =
                Self::fetch_reaction_actions_for_ids_in_thread(&conn, tid, mid, cid);
            let is_provisional_action_id = aid.starts_with("18");
            if is_provisional_action_id {
                let recently_canonical =
                    existing_entries
                        .iter()
                        .any(|(_, act_id, ricon, ruid, rrem, rts)| {
                            ruid == uid
                                && ricon == norm_store_icon
                                && *rrem == rem_flag
                                && !act_id.starts_with("18")
                                && (*rts - now_sec).abs() <= 120
                        });
                if recently_canonical {
                    return false;
                }
            } else {
                let provisional_rowid = existing_entries
                    .iter()
                    .filter(|(_, act_id, ricon, ruid, rrem, _)| {
                        ruid == uid
                            && ricon == norm_store_icon
                            && *rrem == rem_flag
                            && act_id.starts_with("18")
                    })
                    .min_by_key(|(rowid, _, _, _, _, rts)| (*rts, *rowid))
                    .map(|(rowid, ..)| *rowid);
                let replaced = if let Some(prow) = provisional_rowid {
                    conn.prepare_cached("DELETE FROM reaction_actions WHERE rowid = ?1")
                        .and_then(|mut st| st.execute(rusqlite::params![prow]))
                        .unwrap_or(0)
                } else {
                    0
                };
                if let Ok(mut st) = conn.prepare_cached(
                    "INSERT OR IGNORE INTO reaction_actions
                     (action_id, thread_id, msg_id, cli_msg_id, icon, uid, removed, ts)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                ) {
                    let _ = st.execute(rusqlite::params![
                        aid,
                        tid,
                        mid,
                        cid,
                        norm_store_icon,
                        uid,
                        rem_flag,
                        now_sec,
                    ]);
                }
                if let Some(map) =
                    Self::recompute_reactions_from_ledger_in_thread(&conn, tid, mid, cid)
                {
                    let json = serde_json::to_string(&map).unwrap_or_else(|_| "{}".into());
                    if !tid.is_empty() {
                        let _ = update_message_reactions_in_thread(&conn, tid, mid, cid, &json);
                    } else {
                        let _ = update_message_reactions_by_ids(&conn, mid, cid, &json);
                    }
                }
                return replaced == 0;
            }

            let inserted = conn
                .prepare_cached(
                    "INSERT OR IGNORE INTO reaction_actions
                     (action_id, thread_id, msg_id, cli_msg_id, icon, uid, removed, ts)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                )
                .and_then(|mut st| {
                    st.execute(rusqlite::params![
                        aid,
                        tid,
                        mid,
                        cid,
                        norm_store_icon,
                        uid,
                        rem_flag,
                        now_sec,
                    ])
                })
                .unwrap_or(0);
            if inserted == 0 {
                return false;
            }
            if let Some(map) = Self::recompute_reactions_from_ledger_in_thread(&conn, tid, mid, cid)
            {
                let json = serde_json::to_string(&map).unwrap_or_else(|_| "{}".into());
                if !tid.is_empty() {
                    let _ = update_message_reactions_in_thread(&conn, tid, mid, cid, &json);
                } else {
                    let _ = update_message_reactions_by_ids(&conn, mid, cid, &json);
                }
            }
            return true;
        }

        let target_ids = if !tid.is_empty() {
            find_message_rowids_in_thread_exact(
                &conn,
                tid,
                valid_msg_id(Some(mid)),
                valid_msg_id(Some(cid)),
            )
        } else {
            find_message_rowids_exact_unscoped(
                &conn,
                valid_msg_id(Some(mid)),
                valid_msg_id(Some(cid)),
            )
        };
        let current: Option<String> = target_ids.first().and_then(|&row_id| {
            conn.prepare_cached("SELECT reactions FROM messages WHERE id = ?1")
                .and_then(|mut st| st.query_row(rusqlite::params![row_id], |r| r.get(0)))
                .ok()
                .flatten()
        });
        let mut map: BTreeMap<String, Vec<String>> = current
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if is_rem {
            for uids in map.values_mut() {
                uids.retain(|u| u != uid);
            }
            map.retain(|_, uids| !uids.is_empty());
        } else {
            map.entry(norm_icon.to_string())
                .or_default()
                .push(uid.to_string());
        }
        let json = serde_json::to_string(&map).unwrap_or_else(|_| "{}".into());
        if !tid.is_empty() {
            update_message_reactions_in_thread(&conn, tid, mid, cid, &json)
        } else {
            update_message_reactions_by_ids(&conn, mid, cid, &json)
        }
    }
}
