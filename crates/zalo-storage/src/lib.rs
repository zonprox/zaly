//! Encrypted SQLCipher persistence, Vietnamese FTS5 search, and OS keyring vault for Zaly.
//!
//! Layer-2 infrastructure crate depending solely on `zalo-domain` and `zalo-content`.
//! Zero `unsafe` code is permitted anywhere in this crate.

#![deny(unsafe_code)]

pub mod error;
pub mod sqlite;
pub mod vault;

pub use error::{StorageError, StorageResult};
pub use sqlite::{
    AsMsgDirection, CacheMessage, ConversationLastUpdate, Db, FriendConvMode, FriendIdentityEntry,
    GroupBatchRow, PreloadConvLastEntry, PreloadUserEntry, SavedAlbumRow, SqliteStore,
    SyncConvUpdate, SyncMsgRow, ThreadDraftRow, ThreadReactionOp, account_dir,
};
pub use vault::Vault;
pub use zalo_domain::model::{ConversationRow, LocalFileRow, ThreadInteractionStat};
pub use zalo_domain::paths::{data_dir_from, default_data_dir};
pub use zalo_domain::ports::storage::StoredHistoryRow;
