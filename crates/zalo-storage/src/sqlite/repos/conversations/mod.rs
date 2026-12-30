//! Conversation registry, flags/PINs, unread watermarks, previews, and globalId migration.

pub mod batch;
pub mod migrate;
pub mod registry;
pub mod unread;

pub use batch::{
    FriendConvMode, FriendIdentityEntry, GroupBatchRow, PreloadConvLastEntry, PreloadUserEntry,
};

use crate::sqlite::Db;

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

impl Db {
    /// Query `(hidden, muted)` flags for `thread_id` via the MVCC `read_conn` pool.
    pub fn thread_hidden_muted_flags(&self, thread_id: &str) -> (bool, bool) {
        let tid = thread_id.trim();
        if tid.is_empty() || tid == "0" {
            return (false, false);
        }
        self.with_read(|conn| {
            conn.prepare_cached(
                "SELECT COALESCE(hidden, 0), COALESCE(muted, 0) FROM conversations WHERE id = ?1",
            )
            .and_then(|mut st| {
                st.query_row(rusqlite::params![tid], |r| {
                    Ok((r.get::<_, i64>(0)? != 0, r.get::<_, i64>(1)? != 0))
                })
            })
            .unwrap_or((false, false))
        })
        .unwrap_or((false, false))
    }
}
