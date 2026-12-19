//! VoIP 1-on-1 call, group call (Zavi SFU), device info, and live video frame models.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

/// Latest live video frame in RAM per channel (`1v1-peer`, `1v1-local`, `grp-local`, `grp-{ssrc}`).
///
/// - On Linux: prefers raw `rgb` buffer (`3` bytes/px) for direct GPU upload with zero JPEG overhead.
/// - On Windows/macOS or ffmpeg MJPEG fallback: carries compressed `jpeg` bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveFrame {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub rgb: Option<Arc<Vec<u8>>>,
    pub jpeg: Arc<Vec<u8>>,
}

impl Default for LiveFrame {
    fn default() -> Self {
        Self {
            seq: 0,
            width: 0,
            height: 0,
            rgb: None,
            jpeg: Arc::new(Vec::new()),
        }
    }
}

/// Audio input/output device descriptor.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub label: String,
    pub is_input: bool,
    pub channels: u16,
    pub sample_rate: u32,
}

/// `(input_devices, output_devices)` as `(device_id, display_label)` pairs.
pub type AudioDeviceLists = (Vec<(String, String)>, Vec<(String, String)>);

/// Camera / video capture device descriptor.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoDeviceInfo {
    pub path: String,
    pub label: String,
    pub is_ir: bool,
}

/// Persisted VoIP audio/video device preferences (`zcall-devices.json`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicePrefs {
    #[serde(default)]
    pub mic: String,
    #[serde(default)]
    pub speaker: String,
    #[serde(default)]
    pub camera: String,
}

/// Lifecycle phase of a 1-on-1 VoIP call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CallState {
    #[default]
    Idle,
    Calling,
    Ringing,
    Outgoing,
    Incoming,
    IncomingEnded,
    Connecting,
    Connected,
    Ended,
    Error,
}

impl CallState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Calling => "calling",
            Self::Ringing => "ringing",
            Self::Outgoing => "outgoing",
            Self::Incoming => "incoming",
            Self::IncomingEnded => "incoming-ended",
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::Ended => "ended",
            Self::Error => "error",
        }
    }
}

/// Typed 1-on-1 call state snapshot shared between `zalo-rtc`, `zaly-state`, and `zaly-ui`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallSnapshot {
    pub call_id: u64,
    pub peer_uid: String,
    pub name: String,
    pub avatar: String,
    pub state: CallState,
    pub video: bool,
    pub cam_on: bool,
    pub sharing_screen: bool,
    pub peer_cam_on: bool,
    pub peer_muted: bool,
    pub muted: bool,
    pub speaker_off: bool,
    pub seconds: u64,
    pub sent_packets: u64,
    pub recv_packets: u64,
    pub started_ms: i64,
    pub error: String,
    pub reason: Option<String>,
}

/// Incoming 1-on-1 call offer summary.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncomingCallInfo {
    pub call_id: u64,
    pub peer_uid: String,
    pub video: bool,
}

/// Member status within an active or ringing group call.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupCallMember {
    pub id: String,
    pub name: String,
    pub avatar: String,
    pub muted: bool,
    pub video: bool,
    pub call_state: i64,
    pub me: bool,
    pub join_time: Option<u64>,
}

/// Lifecycle phase of a group call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GroupCallState {
    #[default]
    Idle,
    Calling,
    Incoming,
    IncomingEnded,
    Connecting,
    Connected,
    Ended,
    Error,
}

impl GroupCallState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Calling => "calling",
            Self::Incoming => "incoming",
            Self::IncomingEnded => "incoming-ended",
            Self::Connecting => "connecting",
            Self::Connected => "connected",
            Self::Ended => "ended",
            Self::Error => "error",
        }
    }
}

/// Typed group call snapshot emitted by `zalo-rtc::GroupManager`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupCallSnapshot {
    pub state: GroupCallState,
    pub count: usize,
    pub call_id: String,
    pub conv_id: String,
    pub group_id: String,
    pub host_id: String,
    pub name: String,
    pub avatar: String,
    pub video: bool,
    pub muted: bool,
    pub speaker_off: bool,
    pub cam_on: bool,
    pub sharing_screen: bool,
    pub started_ms: i64,
    pub self_id: String,
    pub members: Vec<GroupCallMember>,
    pub subtitle: String,
    pub has_media: bool,
    pub error: String,
}

/// Group SFU media endpoint & SRTP session parameters.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupMediaSessionInfo {
    pub servers: Vec<String>,
    pub rtcp_servers: Vec<String>,
    pub session: String,
    pub srtp_key: String,
    pub rtp_addr_raw: String,
    pub rtcp_addr_raw: String,
    pub rtp_addr_v6: String,
    pub rtcp_addr_v6: String,
    pub call_id_u32: u32,
    pub my_ssrc: u32,
    pub host_ssrc: u32,
}

/// Ringing / active group call metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupRingInfo {
    pub call_id: String,
    pub group_id: String,
    pub group_noise_id: String,
    pub host: String,
    pub receiver: String,
    pub name: String,
    pub avatar: String,
    pub video: bool,
    pub member_count: usize,
    pub host_name: String,
    pub host_uid64: String,
    pub call_type: u64,
    pub max_users: u64,
    pub ping_interval_secs: u64,
}

/// Incoming call popup window state (shared across 1-on-1 and group calls).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncomingCallPopup {
    pub call_id: String,
    pub peer_uid: String,
    pub name: String,
    pub avatar: String,
    pub video: bool,
    pub is_group: bool,
    pub quick_replies: Vec<String>,
}

/// Optimistic call-history badge emitted to chat when a call ends.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallHistoryBadge {
    pub thread_id: String,
    pub from_me: bool,
    pub sender: String,
    pub text: String,
    pub msg_type: String,
    pub content_raw: String,
    pub cli_msg_id: String,
    pub ts: i64,
}
