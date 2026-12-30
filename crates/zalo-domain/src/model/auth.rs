//! Authentication, QR login, and user self-profile models.

use serde::{Deserialize, Serialize};

/// Maximum number of parallel accounts supported in Zaly multi-account mode.
pub const MAX_MULTI_ACCOUNTS: usize = 3;

/// Target account profile selected at startup (`--account`, `--add-account`, or default).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountProfileTarget {
    #[default]
    PrimaryOrDefault,
    Account(String),
    AddAccountStaging,
}

impl AccountProfileTarget {
    /// Returns the explicit account UID if targeting a specific account profile.
    pub fn account_uid(&self) -> Option<&str> {
        match self {
            Self::Account(uid) => Some(uid.as_str()),
            Self::PrimaryOrDefault | Self::AddAccountStaging => None,
        }
    }

    /// Returns `true` when booting into staging QR login for adding a new account.
    pub const fn is_staging(&self) -> bool {
        matches!(self, Self::AddAccountStaging)
    }
}

/// Non-secret metadata for a registered local account profile (`accounts.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AccountProfileSummary {
    pub uid: String,
    pub display_name: String,
    pub avatar: String,
    pub keyring_entry: String,
    pub last_active_ms: i64,
}

/// Account entry rendered in the system tray / Dock account switcher menu.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TrayAccountEntry {
    pub uid: String,
    pub label: String,
    pub is_current: bool,
    pub is_running: bool,
}

/// Lifecycle phase for QR code login.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QrPhase {
    #[default]
    Idle,
    Waiting,
    Scanned,
    Confirmed,
    Expired,
    Cancelled,
    Error,
}

/// Current QR authentication state pushed to UI.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QrState {
    pub phase: QrPhase,
    #[serde(default)]
    pub qr_image: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub message: Option<String>,
    #[serde(default)]
    pub refreshed: bool,
}

/// Session status reported at startup or on check.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionStatus {
    pub logged_in: bool,
    #[serde(default)]
    pub uid: Option<String>,
    #[serde(default)]
    pub expired: bool,
}

/// Authenticated user's own profile.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeProfile {
    pub uid: String,
    pub global: String,
    pub name: String,
    pub avatar: String,
    pub status: String,
    pub cover: String,
    pub gender: i64,
    pub sdob: String,
    pub phone: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_status_roundtrip() {
        let s = SessionStatus {
            logged_in: true,
            uid: Some("1638179590741156401".into()),
            expired: false,
        };
        let json = serde_json::to_string(&s).unwrap();
        let back: SessionStatus = serde_json::from_str(&json).unwrap();
        assert_eq!(back, s);
    }

    #[test]
    fn multi_account_models_roundtrip_and_cap() {
        assert_eq!(MAX_MULTI_ACCOUNTS, 3);

        let default_target = AccountProfileTarget::default();
        assert_eq!(default_target, AccountProfileTarget::PrimaryOrDefault);
        assert_eq!(default_target.account_uid(), None);
        assert!(!default_target.is_staging());

        let acct = AccountProfileTarget::Account("123456".into());
        assert_eq!(acct.account_uid(), Some("123456"));
        assert!(!acct.is_staging());

        let staging = AccountProfileTarget::AddAccountStaging;
        assert_eq!(staging.account_uid(), None);
        assert!(staging.is_staging());

        let summary = AccountProfileSummary {
            uid: "123456".into(),
            display_name: "Alice".into(),
            avatar: "https://example.com/a.jpg".into(),
            keyring_entry: "master_key_v1_123456".into(),
            last_active_ms: 1_700_000_000_000,
        };
        let s_json = serde_json::to_string(&summary).unwrap();
        assert_eq!(
            serde_json::from_str::<AccountProfileSummary>(&s_json).unwrap(),
            summary
        );

        let tray = TrayAccountEntry {
            uid: "123456".into(),
            label: "Alice".into(),
            is_current: true,
            is_running: true,
        };
        let t_json = serde_json::to_string(&tray).unwrap();
        assert_eq!(
            serde_json::from_str::<TrayAccountEntry>(&t_json).unwrap(),
            tray
        );
    }
}
