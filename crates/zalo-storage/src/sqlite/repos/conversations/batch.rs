//! Batch SQLite transactions for friend identities, preload updates, group rosters, and unread counts.

use crate::sqlite::Db;
use crate::sqlite::repos::now_seconds;

/// How a friend/contact identity updates the `conversations` registry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FriendConvMode {
    None,
    Cloud,
    Oa,
    ExistingUser,
}

/// Entry for [`Db::batch_persist_friend_identities`].
#[derive(Clone, Debug)]
pub struct FriendIdentityEntry {
    pub uid: String,
    pub name: String,
    pub avatar: String,
    pub mode: FriendConvMode,
}

/// User name entry for [`Db::batch_persist_preload_updates`].
#[derive(Clone, Debug)]
pub struct PreloadUserEntry {
    pub uid: String,
    pub name: String,
}

/// Conversation last-message update for [`Db::batch_persist_preload_updates`].
#[derive(Clone, Debug)]
pub struct PreloadConvLastEntry {
    pub thread_id: String,
    pub label: String,
    pub msg_type: String,
    pub ts: i64,
    pub msg_id: String,
    pub cli_msg_id: String,
    pub hint_oa: bool,
}

/// Group metadata batch entry for [`Db::batch_persist_groups`].
#[derive(Clone, Debug)]
pub struct GroupBatchRow {
    pub id: String,
    pub name: String,
    pub avatar: String,
    pub total: i64,
    pub member_avatars_json: Option<String>,
}

impl Db {
    /// Persist `send2me_id`, friend display names, and Cloud/OA/user conversation hints in one transaction.
    pub fn batch_persist_friend_identities(
        &self,
        send2me_id: Option<&str>,
        entries: &[FriendIdentityEntry],
    ) {
        if send2me_id.is_none() && entries.is_empty() {
            return;
        }
        let Ok(mut conn) = self.conn.lock() else {
            return;
        };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return;
        };
        let now = now_seconds();
        if let Some(cid) = send2me_id.filter(|s| !s.trim().is_empty()) {
            let _ = tx.execute(
                "INSERT INTO settings (key, value) VALUES ('send2me_id', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                rusqlite::params![cid.trim()],
            );
        }
        {
            let mut ins_user = tx
                .prepare_cached(
                    "INSERT INTO user_names (uid, name) VALUES (?1, ?2)
                     ON CONFLICT(uid) DO UPDATE SET name = excluded.name",
                )
                .ok();
            let mut up_conv = tx
                .prepare_cached(
                    "INSERT INTO conversations (id, name, avatar, conv_type, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)
                     ON CONFLICT(id) DO UPDATE SET
                        name = CASE WHEN conversations.conv_type = 'group' OR trim(excluded.name) = '' THEN conversations.name ELSE excluded.name END,
                        avatar = CASE WHEN conversations.conv_type = 'group' OR trim(excluded.avatar) = '' THEN conversations.avatar ELSE excluded.avatar END,
                        conv_type = CASE
                            WHEN excluded.conv_type = 'unknown' THEN conversations.conv_type
                            WHEN excluded.conv_type = 'cloud' AND conversations.conv_type IN ('unknown', 'user', 'stranger') THEN 'cloud'
                            WHEN excluded.conv_type = 'oa' AND conversations.conv_type IN ('unknown', 'user', 'stranger') THEN 'oa'
                            WHEN excluded.conv_type = 'group' AND conversations.conv_type IN ('unknown', 'user', 'stranger') THEN 'group'
                            WHEN conversations.conv_type IN ('unknown', 'stranger') OR excluded.conv_type = conversations.conv_type THEN excluded.conv_type
                            ELSE conversations.conv_type END,
                        updated_at = excluded.updated_at",
                )
                .ok();
            let mut upd_existing = tx
                .prepare_cached(
                    "UPDATE conversations SET
                        name = CASE WHEN trim(?2) = '' THEN name ELSE ?2 END,
                        avatar = CASE WHEN trim(?3) = '' THEN avatar ELSE ?3 END,
                        conv_type = CASE WHEN conv_type IN ('unknown', 'oa', 'stranger') THEN 'user' ELSE conv_type END,
                        updated_at = ?4
                     WHERE id = ?1 AND conv_type NOT IN ('group', 'cloud')",
                )
                .ok();
            for e in entries {
                let uid = e.uid.trim();
                let name = e.name.trim();
                if uid.is_empty() || uid == "0" {
                    continue;
                }
                if !name.is_empty()
                    && let Some(ref mut st) = ins_user
                {
                    let _ = st.execute(rusqlite::params![uid, name]);
                }
                let av = {
                    let a = e.avatar.trim();
                    if a.ends_with("/default") { "" } else { a }
                };
                match e.mode {
                    FriendConvMode::None => {}
                    FriendConvMode::Cloud => {
                        if let Some(ref mut st) = up_conv {
                            let _ = st.execute(rusqlite::params![uid, name, av, "cloud", now]);
                        }
                    }
                    FriendConvMode::Oa => {
                        if let Some(ref mut st) = up_conv {
                            let _ = st.execute(rusqlite::params![uid, name, av, "oa", now]);
                        }
                    }
                    FriendConvMode::ExistingUser => {
                        if let Some(ref mut st) = upd_existing {
                            let _ = st.execute(rusqlite::params![uid, name, av, now]);
                        }
                    }
                }
            }
        }
        let _ = tx.commit();
    }

    /// Persist user display names, discovered group IDs, and conversation last-message metadata from preload.
    pub fn batch_persist_preload_updates(
        &self,
        users: &[PreloadUserEntry],
        discovered_groups: &[String],
        conv_last_ops: &[PreloadConvLastEntry],
    ) {
        if users.is_empty() && discovered_groups.is_empty() && conv_last_ops.is_empty() {
            return;
        }
        let Ok(mut conn) = self.conn.lock() else {
            return;
        };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return;
        };
        let now = now_seconds();
        {
            if let Ok(mut ins_u) = tx.prepare_cached(
                "INSERT INTO user_names (uid, name) VALUES (?1, ?2)
                 ON CONFLICT(uid) DO UPDATE SET name = excluded.name",
            ) {
                for u in users {
                    let uid = u.uid.trim();
                    let nm = u.name.trim();
                    if !uid.is_empty() && !nm.is_empty() {
                        let _ = ins_u.execute(rusqlite::params![uid, nm]);
                    }
                }
            }
            if let Ok(mut ins_grp) = tx.prepare_cached(
                "INSERT INTO conversations (id, name, avatar, conv_type, updated_at)
                 VALUES (?1, '', '', 'group', ?2)
                 ON CONFLICT(id) DO UPDATE SET
                    conv_type = CASE WHEN conversations.conv_type IN ('unknown', 'user') THEN 'group' ELSE conversations.conv_type END,
                    updated_at = excluded.updated_at",
            ) {
                for gid in discovered_groups {
                    let _ = ins_grp.execute(rusqlite::params![gid, now]);
                }
            }
            if let Ok(mut upd_last) = tx.prepare_cached(
                "INSERT INTO conversations (id, conv_type, last_text, last_msg_type, last_ts, last_msg_id, last_cli_msg_id, updated_at)
                 VALUES (?1, 'unknown', ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(id) DO UPDATE SET
                    last_text = CASE WHEN excluded.last_ts >= conversations.last_ts AND trim(excluded.last_text) != ''
                                     THEN excluded.last_text ELSE conversations.last_text END,
                    last_msg_type = CASE WHEN excluded.last_ts >= conversations.last_ts
                                     THEN excluded.last_msg_type ELSE conversations.last_msg_type END,
                    last_ts = CASE WHEN excluded.last_ts >= conversations.last_ts THEN excluded.last_ts ELSE conversations.last_ts END,
                    last_msg_id = CASE WHEN excluded.last_ts >= conversations.last_ts AND trim(excluded.last_msg_id) != ''
                                     THEN excluded.last_msg_id ELSE conversations.last_msg_id END,
                    last_cli_msg_id = CASE WHEN excluded.last_ts >= conversations.last_ts AND trim(excluded.last_cli_msg_id) != ''
                                     THEN excluded.last_cli_msg_id ELSE conversations.last_cli_msg_id END,
                    updated_at = excluded.updated_at",
            ) {
                for op in conv_last_ops {
                    let _ = upd_last.execute(rusqlite::params![
                        op.thread_id.trim(),
                        op.label.trim(),
                        op.msg_type.trim(),
                        op.ts,
                        op.msg_id.trim(),
                        op.cli_msg_id.trim(),
                        now
                    ]);
                }
            }
            if let Ok(mut hint_st) = tx.prepare_cached(
                "UPDATE conversations SET conv_type = 'oa', updated_at = ?2
                 WHERE id = ?1 AND conv_type = 'unknown'",
            ) {
                for op in conv_last_ops {
                    if op.hint_oa {
                        let _ = hint_st.execute(rusqlite::params![op.thread_id.trim(), now]);
                    }
                }
            }
        }
        let _ = tx.commit();
    }

    /// Batch-persist group names, avatars, member counts, and member avatar arrays in one transaction.
    pub fn batch_persist_groups(&self, rows: &[GroupBatchRow]) {
        if rows.is_empty() {
            return;
        }
        let Ok(mut conn) = self.conn.lock() else {
            return;
        };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return;
        };
        let now = now_seconds();
        {
            let mut up_g = tx
                .prepare_cached(
                    "INSERT INTO conversations (id, name, avatar, conv_type, member_count, updated_at)
                     VALUES (?1, ?2, ?3, 'group', MAX(0, ?4), ?5)
                     ON CONFLICT(id) DO UPDATE SET
                        name = CASE WHEN trim(excluded.name) = '' THEN conversations.name ELSE excluded.name END,
                        avatar = CASE WHEN trim(excluded.avatar) = '' THEN conversations.avatar ELSE excluded.avatar END,
                        conv_type = 'group',
                        member_count = CASE WHEN ?4 > 0 THEN MAX(conversations.member_count, ?4) ELSE conversations.member_count END,
                        updated_at = excluded.updated_at",
                )
                .ok();
            let mut up_avs = tx
                .prepare_cached("UPDATE conversations SET member_avatars = ?2 WHERE id = ?1")
                .ok();
            for row in rows {
                if let Some(ref mut st) = up_g {
                    let _ = st.execute(rusqlite::params![
                        row.id, row.name, row.avatar, row.total, now
                    ]);
                }
                if let (Some(st), Some(js)) = (&mut up_avs, row.member_avatars_json.as_deref()) {
                    let _ = st.execute(rusqlite::params![row.id, js]);
                }
            }
        }
        let _ = tx.commit();
    }

    /// Batch-sync `conversations.unread` counts for entries that differ from the in-memory registry.
    pub fn batch_sync_unread_counts(&self, diffs: &[(&str, i64)]) {
        if diffs.is_empty() {
            return;
        }
        let Ok(mut conn) = self.conn.lock() else {
            return;
        };
        let Ok(tx) = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        else {
            return;
        };
        let now = now_seconds();
        if let Ok(mut st) = tx.prepare_cached(
            "INSERT INTO conversations (id, unread, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(id) DO UPDATE SET
                unread = excluded.unread,
                updated_at = excluded.updated_at",
        ) {
            for (id, n) in diffs {
                let _ = st.execute(rusqlite::params![id, n, now]);
            }
        }
        let _ = tx.commit();
    }

    /// Overwrite `conversations.last_*` directly (used by unit tests verifying stale-row masking).
    pub fn set_conversation_last_raw(
        &self,
        id: &str,
        last_text: &str,
        last_ts: i64,
        last_msg_id: &str,
    ) {
        if let Ok(conn) = self.lock() {
            let _ = conn.execute(
                "UPDATE conversations SET last_text = ?2, last_ts = ?3, last_msg_id = ?4 WHERE id = ?1",
                rusqlite::params![id, last_text, last_ts, last_msg_id],
            );
        }
    }

    /// Insert a legacy MD5 hidden-conversation PIN (used by unit tests verifying Argon2id auto-upgrade).
    pub fn set_legacy_md5_pin(&self, id: &str, salt: &str, md5_hash: &str) {
        if let Ok(conn) = self.lock() {
            let _ = conn.execute(
                "INSERT INTO conversations (id, pin_salt, pin_hash, hidden, updated_at)
                 VALUES (?1, ?2, ?3, 1, 100)
                 ON CONFLICT(id) DO UPDATE SET pin_salt = excluded.pin_salt, pin_hash = excluded.pin_hash, hidden = 1",
                rusqlite::params![id, salt, md5_hash],
            );
        }
    }
}
