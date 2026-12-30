//! Contacts, friend requests, user profiles, and notification center models.

use serde::{Deserialize, Serialize};

/// Minimal cached user display info (`uid -> (name, avatar)`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserMini {
    pub name: String,
    pub avatar: String,
}

/// Friend contact entry.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FriendItem {
    pub uid: String,
    pub name: String,
    pub zalo_name: String,
    pub avatar: String,
    pub status: String,
    pub online: bool,
    pub gender: i64,
    pub sdob: String,
}

/// Incoming or sent friend request item.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FriendRequest {
    pub uid: String,
    pub name: String,
    pub avatar: String,
    pub msg: String,
    pub ts: i64,
    pub incoming: bool,
}

/// Full user profile card details.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserProfileDetail {
    pub uid: String,
    pub name: String,
    pub zalo_name: String,
    pub avatar: String,
    pub cover: String,
    pub status: String,
    pub sdob: String,
    pub phone: String,
    pub gender: i64,
    pub is_friend: bool,
    pub online: bool,
    pub oa: bool,
    #[serde(default)]
    pub cloud: bool,
}

/// Real notification event item displayed in the Notification Center.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct NotificationItem {
    pub id: String,
    /// `friend_req` | `friend` | `reminder` | `call` | `activity` | `unread`
    pub kind: String,
    pub thread_id: String,
    pub thread_name: String,
    pub avatar: String,
    pub title: String,
    pub body: String,
    pub ts: i64,
    pub due_ts: i64,
    pub msg_id: String,
    pub cli_id: String,
    pub missed: bool,
    pub done: bool,
    /// When `friend_req`, holds the sender UID for immediate Accept / Decline actions.
    pub action_uid: String,
}
