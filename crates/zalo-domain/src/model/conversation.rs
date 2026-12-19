//! Conversation, thread list, label, pin, storage summary, and sync progress models.

use serde::{Deserialize, Serialize};

/// Default display name for Zalo's personal My Documents conversation (`t_m7e0gb8n8z`)
/// when Zalo's API has not yet supplied a display name.
pub const DEFAULT_MY_DOCUMENTS_NAME: &str = "My Documents";

/// Resolve the display name for Zalo's personal My Documents conversation, preserving the
/// authoritative name supplied by Zalo (`displayName` / `zaloName`) and falling back to
/// [`DEFAULT_MY_DOCUMENTS_NAME`] only when empty, raw ID/username, or legacy hardcoded overrides.
pub fn resolve_cloud_display_name(raw_name: &str, thread_id: &str) -> String {
    let trimmed = raw_name.trim();
    if trimmed.is_empty()
        || trimmed == thread_id
        || trimmed.eq_ignore_ascii_case("t_m7e0gb8n8z")
        || trimmed == "Cloud của tôi"
        || trimmed.eq_ignore_ascii_case("My Cloud")
    {
        DEFAULT_MY_DOCUMENTS_NAME.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Flattened sidebar conversation entry for UI rendering.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct Thread {
    pub id: String,
    pub name: String,
    pub last: String,
    pub avatar: String,
    pub group: bool,
    pub oa: bool,
    pub cloud: bool,
    /// `true` if in the friends contact list (`getfriends`), distinguishing Messages from Strangers.
    pub is_friend: bool,
    /// Up to 4 group member avatar URLs (for stacked avatar when the group has no custom avatar).
    pub member_avatars: Vec<String>,
    pub derived: bool,
    pub unread: i64,
    pub last_ts: i64,
    pub presence: String,
    pub pinned: bool,
    /// Server pin order (`pinconvers/list`), `None` when unpinned or order unavailable.
    pub pin_order: Option<usize>,
    pub muted: bool,
    pub hidden: bool,
    /// Conversation belongs to the "Other" folder (`archivedchat/list` / `update`).
    pub archived: bool,
    /// Last message was sent by self (`"You: ..."`).
    pub last_mine: bool,
    /// Sender name of the last message (group: `"{Name}: ..."`).
    pub last_sender: String,
    /// Category label IDs (`convlabel/get`) attached to this conversation.
    pub label_ids: Vec<i64>,
    /// Persisted group member count (`getlg/v3` + `getmg-v2` backfill); 0 = unknown.
    pub member: i64,
    /// Latest reaction dropped in an unopened conversation `(icon_code, reactor_name)`.
    pub last_reaction: Option<(String, String)>,
    /// Hidden PIN set (local, 4-digit) — hidden threads with a PIN appear in quick search.
    pub pin_protected: bool,
    /// `true` when unread messages in this thread mention the current user (`@me` / `@All`).
    #[serde(default)]
    pub unread_mention: bool,
}

/// Conversation category label (`convlabel/get`).
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct ConvLabel {
    pub id: i64,
    pub text: String,
    pub color: String,
    pub conversations: Vec<String>,
}

/// Versioned collection of conversation category labels.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct LabelState {
    pub version: i64,
    pub labels: Vec<ConvLabel>,
}

/// Pinned message item in a conversation.
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct PinnedItem {
    pub id: String,
    pub msg_id: String,
    pub cli_id: String,
    pub title: String,
    pub sender: String,
    pub ts: i64,
}

/// Interaction statistics for a thread computed from local message history.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadInteractionStat {
    pub thread_id: String,
    pub total_msgs: i64,
    pub my_msgs: i64,
    pub other_msgs: i64,
    pub last_ts: i64,
    pub first_ts: i64,
    pub last_my_ts: i64,
}

/// Raw persisted row from the `conversations` table in `zaly.db`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConversationRow {
    pub id: String,
    pub name: String,
    pub avatar: String,
    pub conv_type: String,
    pub hidden: bool,
    pub muted: bool,
    pub pinned: bool,
    pub unread: i64,
    pub last_ts: i64,
    pub last_msg_id: String,
    pub last_cli_msg_id: String,
    pub last_text: String,
    pub last_msg_type: String,
    pub updated_at: i64,
    pub last_seen_ts: i64,
    pub last_seen_msg_id: String,
    pub member_count: i64,
    pub member_avatars: Vec<String>,
}

/// Per-conversation storage usage breakdown (`accounts/<uid>/files/` + DB-matched downloads).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadStorageRow {
    pub thread_id: String,
    pub image_bytes: u64,
    pub file_bytes: u64,
    pub image_count: usize,
    pub file_count: usize,
    pub total_bytes: u64,
    pub sample_files: Vec<String>,
    pub folder_path: String,
}

/// Account-level local storage summary and underlying volume capacity.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountStorageSummary {
    pub account_uid: String,
    pub disk_total_bytes: u64,
    pub disk_free_bytes: u64,
    pub db_bytes: u64,
    pub thumbs_bytes: u64,
    pub thumbs_count: usize,
    pub files_bytes: u64,
    pub files_count: usize,
    pub legacy_bytes: u64,
    pub legacy_count: usize,
    pub legacy_samples: Vec<String>,
    pub legacy_dir: String,
    pub thumbs_dir: String,
    pub threads: Vec<ThreadStorageRow>,
}

/// Progress snapshot for initial / manual message history sync (`transfer-sync-v2`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncProgress {
    pub running: bool,
    pub done: bool,
    pub phase: String,
    pub status: String,
    pub status_code: i64,
    pub conversations: u64,
    pub round_done: u64,
    pub round_total: u64,
    pub messages: u64,
    pub percent: u8,
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_MY_DOCUMENTS_NAME, resolve_cloud_display_name};

    #[test]
    fn resolve_cloud_display_name_preserves_zalo_name_and_normalizes_fallbacks() {
        assert_eq!(
            resolve_cloud_display_name("My Documents", "4511173271240897382"),
            "My Documents"
        );
        assert_eq!(
            resolve_cloud_display_name("Zalo Drive", "4511173271240897382"),
            "Zalo Drive"
        );
        for fallback in [
            "",
            "   ",
            "4511173271240897382",
            "t_m7e0gb8n8z",
            "Cloud của tôi",
            "My Cloud",
        ] {
            assert_eq!(
                resolve_cloud_display_name(fallback, "4511173271240897382"),
                DEFAULT_MY_DOCUMENTS_NAME,
                "expected fallback to default name for {fallback:?}"
            );
        }
    }
}
