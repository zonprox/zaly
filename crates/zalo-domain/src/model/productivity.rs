//! Reminders, local todos, and group poll models.

use serde::{Deserialize, Serialize};

use super::message::Message;

/// Group or conversation reminder item.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct Reminder {
    pub id: String,
    pub title: String,
    pub emoji: String,
    pub ts: i64,
}

/// Local task / to-do item.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct TodoItem {
    pub id: String,
    pub content: String,
    pub done: bool,
    pub due_ms: i64,
    pub created_ms: i64,
}

/// Single option in a group poll.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct PollOption {
    pub id: i64,
    pub content: String,
    pub votes: i64,
    pub voted: bool,
    pub voters: Vec<String>,
}

/// Full group poll state.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct PollInfo {
    pub poll_id: i64,
    pub question: String,
    pub options: Vec<PollOption>,
    pub allow_multi: bool,
    pub allow_add: bool,
    pub is_anonymous: bool,
    pub closed: bool,
    pub total_votes: i64,
    pub expired_time: i64,
}

/// State backing the poll detail / voting modal.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct PollModalState {
    pub poll: PollInfo,
    pub msg: Message,
    pub creator: String,
}

/// Historical poll snapshot with creation timestamp.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct PollHistoryEntry {
    pub poll: PollInfo,
    pub ts: i64,
}

/// Kind of poll activity event in a group feed.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PollEventKind {
    #[default]
    Create,
    Vote,
    Change,
    AddOption,
}

impl PollEventKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Vote => "vote",
            Self::Change => "change",
            Self::AddOption => "add_option",
        }
    }
}

/// Poll activity item extracted from group message history.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct PollEvent {
    pub ts: i64,
    pub uid: String,
    pub d_name: String,
    pub kind: PollEventKind,
    pub question: String,
}
