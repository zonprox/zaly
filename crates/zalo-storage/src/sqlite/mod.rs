//! SQLCipher local persistence store, WAL read/search pools, migrations, and port implementations.

pub mod connection;
pub mod migrations;
pub mod repos;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(crate) mod testutil;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};

use zalo_domain::error::{DomainError, DomainResult};
use zalo_domain::model::{
    ChatSearchFilter, ConversationRow, HiddenMsgItem, LocalFileRow, MsgStatusEntry, SearchHit,
    ThreadInteractionStat, TodoItem,
};
use zalo_domain::ports::storage::{
    ConversationLastPatch, ConversationRepository, LocalFileRepository, MessageRepository,
    SearchRepository, SettingsRepository, StorageLifecyclePort, StoredMessageRow,
    SyncStateRepository, TodoRepository,
};

pub use repos::compact_message_content;
pub use repos::conversations::{
    ConversationLastUpdate, FriendConvMode, FriendIdentityEntry, GroupBatchRow,
    PreloadConvLastEntry, PreloadUserEntry,
};
pub use repos::drafts_albums::{SavedAlbumRow, ThreadDraftRow};
pub use repos::messages::CacheMessage;
pub use repos::reactions::ThreadReactionOp;
pub use zalo_domain::paths::account_dir;

use crate::vault;

/// Thread-safe handle to the account's SQLCipher WAL database with separated writer,
/// read-only MVCC reader, and dedicated search reader connections.
#[derive(Clone)]
pub struct Db {
    pub conn: Arc<Mutex<rusqlite::Connection>>,
    read_conn: Arc<Mutex<Option<rusqlite::Connection>>>,
    search_conn: Arc<Mutex<Option<rusqlite::Connection>>>,
    search_gen: Arc<AtomicU64>,
    current_path: Arc<Mutex<Option<PathBuf>>>,
    owner_uid: Arc<Mutex<Option<String>>>,
    db_gen: Arc<AtomicU64>,
    deleted_ids: Arc<Mutex<HashSet<String>>>,
    trashed_or_hidden_ids: Arc<Mutex<HashSet<String>>>,
    fts_ready: Arc<AtomicBool>,
    partial_idx_ready: Arc<AtomicBool>,
    fts_backfilling: Arc<AtomicBool>,
}

impl Db {
    /// Default limits sent to `GET /api/preloadconvers/get-last-msgs`:
    /// at most 60 most recent conversations and <= 2600 raw JSON bytes so after AES+Base64
    /// the query string stays < 4 KB (avoiding Zalo Nginx HTTP 414 URI Too Long).
    pub const LOCAL_MSG_MAP_MAX_THREADS: usize = 60;
    pub const LOCAL_MSG_MAP_MAX_BYTES: usize = 2600;
}

/// Pre-normalized message record for batch persistence in a single SQLite transaction.
#[derive(Clone, Debug, Default)]
pub struct SyncMsgRow {
    pub direction: String,
    pub sender: String,
    pub sender_uid: String,
    pub text: String,
    pub ts: i64,
    pub msg_id: Option<String>,
    pub cli_msg_id: Option<String>,
    pub msg_type: String,
    pub content: String,
    pub recall_ids: Vec<String>,
    pub delete_ids: Vec<String>,
}

/// Supports passing message direction as a string (`"me"`, `"them"`) or `bool` (`from_me`).
pub trait AsMsgDirection {
    fn as_msg_direction(&self) -> &str;
}

impl AsMsgDirection for str {
    #[inline]
    fn as_msg_direction(&self) -> &str {
        self
    }
}

impl AsMsgDirection for &str {
    #[inline]
    fn as_msg_direction(&self) -> &str {
        self
    }
}

impl AsMsgDirection for String {
    #[inline]
    fn as_msg_direction(&self) -> &str {
        self.as_str()
    }
}

impl AsMsgDirection for &String {
    #[inline]
    fn as_msg_direction(&self) -> &str {
        self.as_str()
    }
}

impl AsMsgDirection for bool {
    #[inline]
    fn as_msg_direction(&self) -> &str {
        if *self { "me" } else { "them" }
    }
}

/// Conversation preview & metadata update bundled with a sync partition.
#[derive(Clone, Debug)]
pub struct SyncConvUpdate {
    pub conv_type: String,
    pub name: String,
    pub hint_oa: bool,
    pub last_label: String,
    pub last_msg_type: String,
    pub last_ts: i64,
    pub last_msg_id: String,
    pub last_cli_msg_id: String,
}

impl StorageLifecyclePort for Db {
    fn current_owner_uid(&self) -> Option<String> {
        Db::current_owner_uid(self)
    }

    fn current_db_gen(&self) -> u64 {
        Db::current_db_gen(self)
    }

    fn matches_owner(&self, expected_uid: &str) -> bool {
        Db::matches_owner(self, expected_uid)
    }

    fn switch_account(&self, data_dir: &Path, uid: &str) -> DomainResult<()> {
        Db::switch_account(self, data_dir, uid).map_err(DomainError::Storage)
    }

    fn switch_account_with_keyring_entry(
        &self,
        data_dir: &Path,
        uid: &str,
        keyring_entry: &str,
    ) -> DomainResult<()> {
        Db::switch_account_with_keyring_entry(self, data_dir, uid, keyring_entry)
            .map_err(DomainError::Storage)
    }

    fn switch_to_empty(&self) -> DomainResult<()> {
        Db::switch_to_empty(self).map_err(DomainError::Storage)
    }

    fn shrink_memory(&self) {
        Db::shrink_memory(self);
    }

    fn run_pragma_optimize(&self) {
        Db::run_pragma_optimize(self);
    }

    fn wipe_messages(&self) -> DomainResult<()> {
        Db::wipe_messages(self).map_err(DomainError::Storage)
    }

    fn wipe_all(&self) -> DomainResult<()> {
        Db::wipe_all(self).map_err(DomainError::Storage)
    }
}

impl MessageRepository for Db {
    fn message_count(&self) -> i64 {
        Db::message_count(self)
    }

    fn cache_message(&self, row: &StoredMessageRow) -> DomainResult<bool> {
        let entry = CacheMessage {
            thread_id: &row.thread_id,
            direction: &row.direction,
            sender: &row.sender,
            sender_uid: &row.sender_uid,
            text: &row.text,
            ts: row.ts,
            msg_id: row.msg_id.as_deref(),
            cli_msg_id: row.cli_msg_id.as_deref(),
            msg_type: &row.msg_type,
            content: &row.content,
        };
        Ok(Db::cache_message(self, &entry))
    }

    fn insert_sent(&self, thread_id: &str, text: &str, ts: i64) -> bool {
        Db::insert_sent(self, thread_id, text, ts)
    }

    fn update_sent_ids(&self, thread_id: &str, ts: i64, msg_id: &str, cli_msg_id: &str) -> bool {
        let Ok(conn) = self.lock() else {
            return false;
        };
        let mid = (!msg_id.trim().is_empty()).then_some(msg_id);
        let cid = (!cli_msg_id.trim().is_empty()).then_some(cli_msg_id);
        conn.execute(
            "UPDATE messages SET msg_id = COALESCE(msg_id, ?1), cli_msg_id = COALESCE(cli_msg_id, ?2)
             WHERE thread_id = ?3 AND direction = 'me' AND ABS(ts - ?4) < 15000
             AND (msg_id IS NULL OR cli_msg_id IS NULL)",
            rusqlite::params![mid, cid, thread_id, ts],
        )
        .is_ok()
    }

    fn history(
        &self,
        thread_id: &str,
        before_ts: Option<i64>,
        limit: usize,
    ) -> Vec<StoredMessageRow> {
        self.history_rows(thread_id, before_ts, limit)
    }

    fn delete_messages_by_ids(&self, ids: &[String]) -> usize {
        Db::delete_messages_by_ids(self, ids)
    }

    fn recall_messages_by_ids(&self, ids: &[String]) -> usize {
        Db::recall_messages_by_ids(self, ids)
    }

    fn toggle_starred(&self, thread_id: &str, ts: i64, text: &str) -> Option<bool> {
        Db::toggle_starred(self, thread_id, ts, text)
    }

    fn set_message_hidden(
        &self,
        thread_id: &str,
        msg_id: &str,
        cli_id: &str,
        hidden: bool,
    ) -> DomainResult<()> {
        Db::set_message_hidden(self, thread_id, msg_id, cli_id, 0, hidden)
            .map(|_| ())
            .map_err(DomainError::Storage)
    }

    fn set_message_trashed(
        &self,
        thread_id: &str,
        msg_id: &str,
        cli_id: &str,
        trashed: bool,
    ) -> DomainResult<()> {
        Db::set_message_trashed(self, thread_id, msg_id, cli_id, 0, trashed)
            .map(|_| ())
            .map_err(DomainError::Storage)
    }

    fn list_hidden_or_trashed_messages(&self, limit: usize) -> Vec<HiddenMsgItem> {
        Db::list_hidden_or_trashed_rows(self, limit)
            .into_iter()
            .map(|row| {
                let orig_type = serde_json::from_str::<serde_json::Value>(&row.content)
                    .ok()
                    .and_then(|j| {
                        j.get("orig_type")
                            .and_then(|t| t.as_str())
                            .map(str::to_string)
                    })
                    .unwrap_or_default();
                HiddenMsgItem {
                    thread_id: row.thread_id,
                    thread_name: row.thread_name,
                    msg_id: row.msg_id,
                    cli_id: row.cli_msg_id,
                    sender: row.sender,
                    text: row.text,
                    ts: row.ts,
                    mine: row.mine,
                    hidden: row.hidden,
                    trashed: row.trashed,
                    recalled: row.recalled,
                    msg_type: row.msg_type,
                    orig_type,
                    ..Default::default()
                }
            })
            .collect()
    }

    fn apply_reaction_ids(
        &self,
        msg_id: &str,
        cli_msg_id: &str,
        action_id: Option<&str>,
        icon: &str,
        uid: &str,
        remove: bool,
    ) -> bool {
        Db::apply_reaction_ids_action(
            self,
            msg_id,
            cli_msg_id,
            action_id.unwrap_or(""),
            icon,
            uid,
            remove,
        )
    }

    fn list_msg_status(&self, thread_id: &str) -> Vec<MsgStatusEntry> {
        Db::list_msg_status(self, thread_id)
            .into_iter()
            .map(|(uid, seen_msg_id, deliver_msg_id, updated_ts)| {
                let (name, avatar) = self.lookup_user_meta(&uid);
                MsgStatusEntry {
                    uid,
                    name,
                    avatar,
                    seen_msg_id,
                    deliver_msg_id,
                    updated_ts,
                }
            })
            .collect()
    }
}

impl ConversationRepository for Db {
    fn conversations(&self) -> Vec<ConversationRow> {
        Db::conversations(self)
    }

    fn remember_conversation(&self, id: &str, name: &str, avatar: &str, conv_type: &str) {
        Db::remember_conversation(self, id, name, avatar, conv_type);
    }

    fn update_conversation_last(&self, patch: &ConversationLastPatch) {
        Db::update_conversation_last(
            self,
            ConversationLastUpdate {
                id: &patch.id,
                conv_type: &patch.conv_type,
                text: &patch.text,
                msg_type: &patch.msg_type,
                ts: patch.ts,
                msg_id: &patch.msg_id,
                cli_msg_id: &patch.cli_msg_id,
            },
        );
    }

    fn mark_thread_read(&self, thread_id: &str) {
        Db::mark_thread_read(self, thread_id);
    }

    fn bump_unread(&self, thread_id: &str, ts: i64) -> bool {
        Db::bump_unread(self, thread_id, ts)
    }

    fn sync_pinned_flags(&self, pinned_ids: &[String]) {
        Db::sync_pinned_flags(self, pinned_ids);
    }

    fn sync_hidden_flags(&self, hidden_ids: &[String]) {
        Db::sync_hidden_flags(self, hidden_ids);
    }

    fn sync_muted_flags(&self, muted_ids: &[String]) {
        Db::sync_muted_flags(self, muted_ids);
    }

    fn is_conversation_muted(&self, id: &str) -> bool {
        Db::is_conversation_muted(self, id)
    }

    fn server_muted_ids(&self) -> HashSet<String> {
        Db::server_muted_ids(self)
    }

    fn is_conversation_group(&self, id: &str) -> bool {
        Db::is_conversation_group(self, id)
    }

    fn remove_group_id(&self, id: &str) {
        Db::remove_group_id(self, id);
    }

    fn set_conversation_pin(&self, id: &str, pin: Option<&str>) {
        Db::set_conversation_pin(self, id, pin);
    }

    fn verify_conversation_pin_status(&self, id: &str, pin: &str) -> bool {
        match Db::verify_conversation_pin_status(self, id) {
            Ok(Some((salt, hash))) => vault::verify_pin_hash(&salt, &hash, pin).0,
            Ok(None) | Err(_) => false,
        }
    }

    fn is_conversation_hidden(&self, id: &str) -> DomainResult<bool> {
        Db::is_conversation_hidden(self, id).map_err(DomainError::Storage)
    }

    fn delete_thread_local(&self, thread_id: &str) {
        Db::delete_thread_local(self, thread_id);
    }

    fn delete_thread_local_before(&self, thread_id: &str, cutoff_ts: i64) -> DomainResult<()> {
        Db::delete_thread_local_before(self, thread_id, cutoff_ts)
    }

    fn thread_interaction_stats(&self) -> Vec<ThreadInteractionStat> {
        Db::thread_interaction_stats(self)
    }
}

impl SearchRepository for Db {
    fn search_messages(
        &self,
        thread_id: Option<&str>,
        query: &str,
        limit: usize,
    ) -> Vec<SearchHit> {
        Db::search_message_hits(self, thread_id, query, limit).unwrap_or_default()
    }

    fn search_messages_filtered(
        &self,
        thread_id: &str,
        query: &str,
        filter: &ChatSearchFilter,
        limit: usize,
    ) -> DomainResult<Vec<SearchHit>> {
        Db::search_messages_filtered(self, thread_id, query, filter, limit)
            .map_err(DomainError::Storage)
    }

    fn list_thread_senders(&self, thread_id: &str) -> Vec<(String, String)> {
        Db::list_thread_senders(self, thread_id).unwrap_or_default()
    }
}

impl SyncStateRepository for Db {
    fn get_sync_watermarks(&self) -> HashMap<String, (i64, i64, bool)> {
        Db::get_sync_watermarks(self)
    }

    fn upsert_sync_watermark(&self, thread_id: &str, min_ts: i64, max_ts: i64, complete: bool) {
        Db::upsert_sync_watermark(self, thread_id, thread_id, min_ts, max_ts, complete);
    }

    fn clear_sync_watermarks(&self) {
        Db::clear_sync_watermarks(self);
    }
}

impl LocalFileRepository for Db {
    fn upsert_local_file(&self, row: &LocalFileRow) {
        Db::upsert_local_file(self, row);
    }

    fn lookup_local_file(&self, file_key: &str) -> Option<LocalFileRow> {
        Db::lookup_local_file(self, file_key)
    }

    fn list_local_files(&self) -> Vec<LocalFileRow> {
        Db::list_local_files(self)
    }

    fn delete_local_files_for_threads(&self, thread_ids: &[String]) -> usize {
        Db::delete_local_files_for_threads(self, thread_ids, None, None).len()
    }
}

impl SettingsRepository for Db {
    fn setting(&self, key: &str) -> Option<String> {
        Db::setting(self, key)
    }

    fn set_setting(&self, key: &str, value: &str) {
        Db::set_setting(self, key, value);
    }
}

impl TodoRepository for Db {
    fn list_todos(&self) -> Vec<TodoItem> {
        Db::list_local_todos(self)
    }

    fn insert_todo(&self, content: &str, due_ms: i64, thread_id: &str) -> DomainResult<TodoItem> {
        Db::insert_local_todo(self, content, due_ms, thread_id).map_err(DomainError::Storage)
    }

    fn toggle_todo(&self, id: &str, done: bool) -> DomainResult<()> {
        Db::todo_toggle_local(self, id, done).map_err(DomainError::Storage)
    }

    fn delete_todo(&self, id: &str) -> DomainResult<()> {
        Db::todo_delete_local(self, id).map_err(DomainError::Storage)
    }
}
