//! Typed domain and shell events emitted by `zalo-engine`, `zalo-rtc`, and `zaly-platform`.
//!
//! Replaces untyped `(String, serde_json::Value)` event tuples between core and state layers.

use serde::{Deserialize, Serialize};

use crate::model::auth::QrState;
use crate::model::call::{AudioTestPhase, CallSnapshot, GroupCallSnapshot};
use crate::model::conversation::SyncProgress;
use crate::model::productivity::PollInfo;

/// Unified typed event stream consumed by `zaly-state::event_pump`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum DomainEvent {
    // --- Authentication & Session ---
    QrStatus(QrState),
    QrDone {
        uid: String,
        ws_urls: Vec<String>,
        auto_sync: bool,
    },
    SessionExpired,
    LoggedOut {
        wiped: bool,
    },
    SecurityWarning {
        kind: SecurityWarningKind,
        detail: String,
    },

    // --- Messaging & Realtime Chat ---
    MessageReceived {
        thread_id: String,
        from_me: bool,
        sender: String,
        sender_uid: String,
        text: String,
        ts: i64,
        msg_type: String,
        content_raw: String,
        msg_id: String,
        cli_msg_id: String,
        is_group: bool,
        #[serde(default)]
        is_hidden: bool,
        #[serde(default)]
        is_muted: bool,
        #[serde(default)]
        is_replay: bool,
    },
    MessageReceipt {
        thread_id: String,
        seen: bool,
        ts: i64,
        msg_id: i64,
        seen_uids: Vec<String>,
        delivered_uids: Vec<String>,
    },
    MessageReaction {
        thread_id: String,
        msg_id: String,
        cli_msg_id: String,
        action_id: String,
        icon: String,
        uid: String,
        sender_name: String,
        historical: bool,
        removed: bool,
        target_mine: bool,
    },
    MessageDeleted {
        thread_id: String,
        ids: Vec<String>,
    },
    MessageRecalled {
        thread_id: String,
        ids: Vec<String>,
        is_latest: bool,
    },
    PinUpdated {
        thread_id: String,
    },
    CloudSync {
        thread_id: String,
        action: String,
    },
    UnreadCleared {
        thread_id: String,
    },
    Typing {
        thread_id: String,
        stopped: bool,
    },
    Presence {
        thread_id: String,
        last_online_ms: i64,
    },
    PollUpdated {
        thread_id: String,
        poll: Option<PollInfo>,
    },
    FriendsChanged {
        source: String,
        thread_id: Option<String>,
    },
    HiddenThreadsChanged,
    GroupInfoInvalidated {
        group_id: String,
    },
    OaActionConsumed {
        thread_id: String,
        msg_id: String,
        action_key: String,
    },

    // --- Media Uploads & Sync ---
    UploadProgress {
        file_id: String,
        uploaded: i64,
        total: i64,
    },
    UploadCompleted {
        file_id: String,
        url: String,
    },
    SyncProgress(SyncProgress),
    SyncPostprocessDone,
    WsReconnected,

    // --- 1-on-1 VoIP Calls ---
    CallState(CallSnapshot),
    CallVideoFrame {
        call_id: u64,
        slot: String,
        seq: u64,
        width: u32,
        height: u32,
        is_local: bool,
    },
    CallPeerCam {
        call_id: u64,
        on: bool,
        screen_share: bool,
    },
    CallPeerMute {
        call_id: u64,
        muted: bool,
    },

    // --- Group Calls (Zavi SFU) ---
    GroupCallState(GroupCallSnapshot),
    GroupCallVideoFrame {
        call_id: String,
        slot: String,
        seq: u64,
        width: u32,
        height: u32,
        is_local: bool,
    },
    GroupCallSpeaking {
        ssrc: u32,
        speaking: bool,
    },
    GroupCallMicLevel {
        level: f32,
    },
    GroupCallEnded {
        call_id: String,
        conv_id: String,
    },

    // --- Pre-Call Audio & Camera Device Testing ---
    AudioTestLevel {
        session_id: u64,
        rms: f32,
    },
    AudioTestState {
        session_id: u64,
        phase: AudioTestPhase,
    },
    CameraPreviewFrame {
        seq: u64,
        width: u32,
        height: u32,
    },

    // --- Video Effects & Camera Hardware Errors ---
    VideoEffectsFallback {
        reason: String,
    },
    CallCameraError {
        call_id: Option<String>,
        reason: String,
    },

    // --- Desktop Shell / Tray / Notification Actions ---
    System(SystemEvent),
}

/// Non-fatal security or data-hygiene warnings surfaced by core services to the UI.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecurityWarningKind {
    LegacyUnencryptedSession,
    LogoutWipeIncomplete,
}

/// Actions injected by desktop tray, notifications, or OS shell into the state layer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SystemEvent {
    ShowMainWindow,
    ToggleMainWindow,
    QuitApp,
    OpenThread {
        thread_id: String,
        #[serde(default)]
        activation_token: Option<String>,
    },
    OpenMessages,
    OpenSettings,
    OpenSync,
    CallAccept {
        no_cam: bool,
    },
    CallDecline,
    CallDeclineWithReply {
        text: String,
    },
    CallToggleMute,
    CallToggleSpeaker,
    CallToggleCamera,
    CallHangup,
    CallSetAudioDevice {
        input: Option<String>,
        output: Option<String>,
    },
    CallSetVideoDevice {
        path: String,
    },
    GroupCallAccept,
    GroupCallDecline,
    GroupCallToggleMute,
    GroupCallToggleSpeaker,
    GroupCallToggleCamera,
    GroupCallToggleScreenShare,
    GroupCallHangup,
    GroupCallSetAudioDevice {
        input: Option<String>,
        output: Option<String>,
    },
    GroupCallSetVideoDevice {
        path: String,
    },
    OpenGroupInvite {
        url: String,
    },
    SwitchAccount {
        uid: String,
    },
    AddAccount,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_domain_and_system_events_roundtrip() {
        let events = vec![
            DomainEvent::VideoEffectsFallback {
                reason: "model missing".into(),
            },
            DomainEvent::CallCameraError {
                call_id: Some("42".into()),
                reason: "camera busy".into(),
            },
            DomainEvent::System(SystemEvent::OpenGroupInvite {
                url: "https://zalo.me/g/abc123".into(),
            }),
            DomainEvent::System(SystemEvent::SwitchAccount {
                uid: "123456".into(),
            }),
            DomainEvent::System(SystemEvent::AddAccount),
            DomainEvent::GroupInfoInvalidated {
                group_id: "g_123".into(),
            },
            DomainEvent::OaActionConsumed {
                thread_id: "oa_1".into(),
                msg_id: "m_1".into(),
                action_key: "act_1".into(),
            },
        ];
        for ev in events {
            let json = serde_json::to_string(&ev).unwrap();
            let back: DomainEvent = serde_json::from_str(&json).unwrap();
            assert_eq!(back, ev);
        }
    }

    #[test]
    fn message_received_deserializes_legacy_payload_without_hidden_muted_flags() {
        let json = r#"{
            "MessageReceived": {
                "thread_id": "t1",
                "from_me": false,
                "sender": "Alice",
                "sender_uid": "101",
                "text": "Hi",
                "ts": 1700000000000,
                "msg_type": "webchat",
                "content_raw": "{}",
                "msg_id": "m1",
                "cli_msg_id": "c1",
                "is_group": false
            }
        }"#;
        let ev: DomainEvent = serde_json::from_str(json).unwrap();
        match ev {
            DomainEvent::MessageReceived {
                is_hidden,
                is_muted,
                is_replay,
                ..
            } => {
                assert!(!is_hidden);
                assert!(!is_muted);
                assert!(!is_replay);
            }
            other => panic!("expected MessageReceived, got {other:?}"),
        }
    }
}
