//! Strongly-typed domain identifiers to prevent mixing UIDs, thread IDs, message IDs, and call IDs.

use std::fmt;

use serde::{Deserialize, Serialize};

macro_rules! string_id {
    ($(#[$meta:meta])* $name:ident) => {
        $(#[$meta])*
        #[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            pub fn new(value: impl Into<String>) -> Self {
                Self(value.into())
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }

            pub fn is_empty(&self) -> bool {
                self.0.trim().is_empty()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                Self(value)
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                Self(value.to_string())
            }
        }
    };
}

macro_rules! int_id {
    ($(#[$meta:meta])* $name:ident, $ty:ty) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub $ty);

        impl $name {
            pub const fn new(value: $ty) -> Self {
                Self(value)
            }

            pub const fn get(self) -> $ty {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }

        impl From<$ty> for $name {
            fn from(value: $ty) -> Self {
                Self(value)
            }
        }
    };
}

string_id!(
    /// Zalo account UID.
    AccountId
);
string_id!(
    /// Conversation / thread identifier (peer UID or group ID).
    ThreadId
);
string_id!(
    /// Server-assigned message identifier (`msgId`).
    MessageId
);
string_id!(
    /// Client-generated optimistic message identifier (`cliMsgId`).
    ClientMsgId
);
string_id!(
    /// Group conversation identifier.
    GroupId
);
string_id!(
    /// User identifier (`uid` or global ID).
    UserId
);
string_id!(
    /// Group call identifier.
    GroupCallId
);
string_id!(
    /// Reminder identifier.
    ReminderId
);
string_id!(
    /// Todo item identifier.
    TodoId
);
string_id!(
    /// Stable normalized file cache key.
    FileKey
);

int_id!(
    /// Numeric 1-on-1 call identifier.
    CallId,
    u64
);
int_id!(
    /// Sticker identifier.
    StickerId,
    i64
);
int_id!(
    /// Sticker pack / category identifier.
    StickerPackId,
    i64
);
int_id!(
    /// Group poll identifier.
    PollId,
    i64
);
int_id!(
    /// Conversation category label identifier.
    LabelId,
    i64
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn string_and_int_ids_roundtrip_and_format() {
        let uid = AccountId::from("1638179590741156401");
        assert_eq!(uid.as_str(), "1638179590741156401");
        assert_eq!(uid.to_string(), "1638179590741156401");
        assert!(!uid.is_empty());
        assert!(ThreadId::default().is_empty());

        let json = serde_json::to_string(&uid).unwrap();
        assert_eq!(json, "\"1638179590741156401\"");
        assert_eq!(serde_json::from_str::<AccountId>(&json).unwrap(), uid);

        let call_id = CallId::new(42);
        assert_eq!(call_id.get(), 42);
        assert_eq!(call_id.to_string(), "42");
        let cid_json = serde_json::to_string(&call_id).unwrap();
        assert_eq!(cid_json, "42");
        assert_eq!(serde_json::from_str::<CallId>(&cid_json).unwrap(), call_id);
    }
}
