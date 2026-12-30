//! Storage repository port traits implemented by `zalo-storage`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

use crate::error::{DomainError, DomainResult};
use crate::model::conversation::{ConversationRow, ThreadInteractionStat};
use crate::model::media::LocalFileRow;
use crate::model::message::{ChatSearchFilter, HiddenMsgItem, MsgStatusEntry, SearchHit};
use crate::model::productivity::TodoItem;

/// Strongly-typed message history row returned by SQLite history queries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoredHistoryRow {
    pub from: String,
    pub text: String,
    pub sender: String,
    pub sender_uid: String,
    pub ts: i64,
    pub msg_type: String,
    pub content: String,
    pub msg_id: String,
    pub cli_msg_id: String,
    pub starred: bool,
    pub reactions: BTreeMap<String, Vec<String>>,
    pub reaction_users: BTreeMap<String, String>,
    pub hidden: bool,
    pub seen: Option<bool>,
    pub delivered: Option<bool>,
}

/// Raw message persistence row produced by sync/realtime mappers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoredMessageRow {
    pub thread_id: String,
    pub direction: String,
    pub sender: String,
    pub sender_uid: String,
    pub text: String,
    pub ts: i64,
    pub msg_id: Option<String>,
    pub cli_msg_id: Option<String>,
    pub msg_type: String,
    pub content: String,
}

/// Summary update for a conversation's latest message metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConversationLastPatch {
    pub id: String,
    pub conv_type: String,
    pub text: String,
    pub msg_type: String,
    pub ts: i64,
    pub msg_id: String,
    pub cli_msg_id: String,
}

/// Typed hidden, trashed, or recalled message row returned by SQLite moderation queries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModerationMessageRow {
    pub thread_id: String,
    pub thread_name: String,
    pub mine: bool,
    pub sender: String,
    pub text: String,
    pub ts: i64,
    pub msg_id: String,
    pub cli_msg_id: String,
    pub hidden: bool,
    pub trashed: bool,
    pub recalled: bool,
    pub msg_type: String,
    pub content: String,
}

/// Typed message search / global filter row returned by SQLite search queries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoredSearchRow {
    pub thread_id: String,
    pub direction: String,
    pub sender: String,
    pub text: String,
    pub ts: i64,
    pub msg_type: String,
    pub msg_id: String,
    pub cli_msg_id: String,
    pub reactions_json: String,
}

impl StoredSearchRow {
    /// Convert this storage row into a domain [`SearchHit`].
    pub fn into_search_hit(self) -> SearchHit {
        SearchHit {
            thread_id: self.thread_id,
            msg_id: self.msg_id,
            cli_id: self.cli_msg_id,
            sender: self.sender,
            text: self.text,
            ts: self.ts,
            mine: self.direction == "me",
            msg_type: self.msg_type,
            ..Default::default()
        }
    }
}

/// Typed local task or chat reminder row returned by SQLite todo queries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StoredTodoRow {
    pub id: String,
    pub content: String,
    pub done: bool,
    pub thread_id: String,
    pub due_ms: i64,
    pub created_ms: i64,
    pub is_reminder: bool,
}

impl StoredTodoRow {
    /// Convert this storage row into a domain [`TodoItem`].
    pub fn into_todo_item(self) -> TodoItem {
        TodoItem {
            id: self.id,
            content: self.content,
            done: self.done,
            due_ms: self.due_ms,
            created_ms: self.created_ms,
        }
    }
}

/// Account-scoped SQLite storage lifecycle & maintenance port.
pub trait StorageLifecyclePort: Send + Sync {
    fn current_owner_uid(&self) -> Option<String>;
    fn current_db_gen(&self) -> u64;
    fn matches_owner(&self, expected_uid: &str) -> bool;
    fn switch_account(&self, data_dir: &Path, uid: &str) -> DomainResult<()>;
    fn switch_account_with_keyring_entry(
        &self,
        data_dir: &Path,
        uid: &str,
        _keyring_entry: &str,
    ) -> DomainResult<()> {
        self.switch_account(data_dir, uid)
    }
    fn switch_to_empty(&self) -> DomainResult<()>;
    fn shrink_memory(&self);
    fn run_pragma_optimize(&self);
    fn wipe_messages(&self) -> DomainResult<()>;
    fn wipe_all(&self) -> DomainResult<()>;
}

/// Message persistence, history queries, receipts, reactions, and moderation state.
pub trait MessageRepository: Send + Sync {
    fn message_count(&self) -> i64;
    fn cache_message(&self, row: &StoredMessageRow) -> DomainResult<bool>;
    fn insert_sent(&self, thread_id: &str, text: &str, ts: i64) -> bool;
    fn update_sent_ids(&self, thread_id: &str, ts: i64, msg_id: &str, cli_msg_id: &str) -> bool;
    fn history(
        &self,
        thread_id: &str,
        before_ts: Option<i64>,
        limit: usize,
    ) -> Vec<StoredMessageRow>;
    fn delete_messages_by_ids(&self, ids: &[String]) -> usize;
    fn recall_messages_by_ids(&self, ids: &[String]) -> usize;
    fn toggle_starred(&self, thread_id: &str, ts: i64, text: &str) -> Option<bool>;
    fn set_message_hidden(
        &self,
        thread_id: &str,
        msg_id: &str,
        cli_id: &str,
        hidden: bool,
    ) -> DomainResult<()>;
    fn set_message_trashed(
        &self,
        thread_id: &str,
        msg_id: &str,
        cli_id: &str,
        trashed: bool,
    ) -> DomainResult<()>;
    fn list_hidden_or_trashed_messages(&self, limit: usize) -> Vec<HiddenMsgItem>;
    fn apply_reaction_ids(
        &self,
        msg_id: &str,
        cli_msg_id: &str,
        action_id: Option<&str>,
        icon: &str,
        uid: &str,
        remove: bool,
    ) -> bool;
    fn list_msg_status(&self, thread_id: &str) -> Vec<MsgStatusEntry>;
}

/// Conversation list, flags, pins, unread counts, and interaction stats.
pub trait ConversationRepository: Send + Sync {
    fn conversations(&self) -> Vec<ConversationRow>;
    fn remember_conversation(&self, id: &str, name: &str, avatar: &str, conv_type: &str);
    fn update_conversation_last(&self, patch: &ConversationLastPatch);
    fn mark_thread_read(&self, thread_id: &str);
    fn bump_unread(&self, thread_id: &str, ts: i64) -> bool;
    fn sync_pinned_flags(&self, pinned_ids: &[String]);
    fn sync_hidden_flags(&self, hidden_ids: &[String]);
    fn sync_muted_flags(&self, muted_ids: &[String]);
    fn is_conversation_muted(&self, id: &str) -> bool;
    fn server_muted_ids(&self) -> HashSet<String>;
    fn is_conversation_group(&self, _id: &str) -> bool {
        false
    }
    fn remove_group_id(&self, _id: &str) {}
    fn set_conversation_pin(&self, id: &str, pin: Option<&str>);
    fn verify_conversation_pin_status(&self, id: &str, pin: &str) -> bool;
    fn is_conversation_hidden(&self, id: &str) -> DomainResult<bool>;
    fn delete_thread_local(&self, thread_id: &str);
    fn delete_thread_local_before(&self, thread_id: &str, _cutoff_ts: i64) -> DomainResult<()> {
        self.delete_thread_local(thread_id);
        Ok(())
    }
    fn thread_interaction_stats(&self) -> Vec<ThreadInteractionStat>;
}

/// Full-text search repository (`messages_fts`).
pub trait SearchRepository: Send + Sync {
    fn search_messages(&self, thread_id: Option<&str>, query: &str, limit: usize)
    -> Vec<SearchHit>;

    fn search_messages_filtered(
        &self,
        _thread_id: &str,
        _query: &str,
        _filter: &ChatSearchFilter,
        _limit: usize,
    ) -> DomainResult<Vec<SearchHit>> {
        Err(DomainError::Unsupported(
            "search_messages_filtered not implemented".into(),
        ))
    }

    fn list_thread_senders(&self, _thread_id: &str) -> Vec<(String, String)> {
        Vec::new()
    }
}

/// Sync watermarks and partition checkpoint repository.
pub trait SyncStateRepository: Send + Sync {
    fn get_sync_watermarks(&self) -> HashMap<String, (i64, i64, bool)>;
    fn upsert_sync_watermark(&self, thread_id: &str, min_ts: i64, max_ts: i64, complete: bool);
    fn clear_sync_watermarks(&self);
}

/// Cached local media file index repository (`local_files`).
pub trait LocalFileRepository: Send + Sync {
    fn upsert_local_file(&self, row: &LocalFileRow);
    fn lookup_local_file(&self, file_key: &str) -> Option<LocalFileRow>;
    fn list_local_files(&self) -> Vec<LocalFileRow>;
    fn delete_local_files_for_threads(&self, thread_ids: &[String]) -> usize;
}

/// Key-value account settings repository (`settings` table).
pub trait SettingsRepository: Send + Sync {
    fn setting(&self, key: &str) -> Option<String>;
    fn set_setting(&self, key: &str, value: &str);
}

/// Local task / to-do repository (`local_todos` table).
pub trait TodoRepository: Send + Sync {
    fn list_todos(&self) -> Vec<TodoItem>;
    fn insert_todo(&self, content: &str, due_ms: i64, thread_id: &str) -> DomainResult<TodoItem>;
    fn toggle_todo(&self, id: &str, done: bool) -> DomainResult<()>;
    fn delete_todo(&self, id: &str) -> DomainResult<()>;
}
