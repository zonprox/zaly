//! Authentication, QR login, and user self-profile models.

use serde::{Deserialize, Serialize};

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

/// Result of completing QR authentication.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthResult {
    pub uid: String,
    #[serde(default)]
    pub ws_urls: Vec<String>,
    #[serde(default)]
    pub auto_sync: bool,
}

/// Non-secret metadata associated with a persisted session (`session.json` header).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSecretsMeta {
    pub uid: String,
    #[serde(default)]
    pub sealed: bool,
    #[serde(default)]
    pub imei: Option<String>,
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
}
