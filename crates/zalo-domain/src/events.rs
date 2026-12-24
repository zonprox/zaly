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
}
