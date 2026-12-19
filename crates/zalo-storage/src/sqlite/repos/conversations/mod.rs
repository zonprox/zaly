//! Conversation registry, flags/PINs, unread watermarks, previews, and globalId migration.

pub mod batch;
pub mod migrate;
pub mod registry;
pub mod unread;

pub use batch::{
    FriendConvMode, FriendIdentityEntry, GroupBatchRow, PreloadConvLastEntry, PreloadUserEntry,
};

/// Payload for updating the latest message metadata in the `conversations` registry.
#[derive(Debug, Clone, Copy)]
pub struct ConversationLastUpdate<'a> {
    pub id: &'a str,
    pub conv_type: &'a str,
    pub text: &'a str,
    pub msg_type: &'a str,
    pub ts: i64,
    pub msg_id: &'a str,
    pub cli_msg_id: &'a str,
}
