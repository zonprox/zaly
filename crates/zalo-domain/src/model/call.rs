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

/// `(input_devices, output_devices)` as `(device_id, display_label)` pairs.
pub type AudioDeviceLists = (Vec<(String, String)>, Vec<(String, String)>);

/// Pre-call audio device test lifecycle phase.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioTestPhase {
    #[default]
    Idle,
    PlayingSpeaker,
    RecordingMic,
    RecordedReady,
    PlayingOriginal,
    PlayingDenoised,
    Loopback,
}

/// Camera color filter mode applied during live calls and settings preview.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VideoFilter {
    #[default]
    #[serde(alias = "none")]
    Natural,
    SoftBright,
    Warm,
    Crisp,
    LightSmooth,
    Bw,
}

impl VideoFilter {
    pub const ALL: &'static [Self] = &[
        Self::Natural,
        Self::SoftBright,
        Self::Warm,
        Self::Crisp,
        Self::LightSmooth,
        Self::Bw,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Natural => "none",
            Self::SoftBright => "soft_bright",
            Self::Warm => "warm",
            Self::Crisp => "crisp",
            Self::LightSmooth => "light_smooth",
            Self::Bw => "bw",
        }
    }

    pub fn from_id(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "soft_bright" => Self::SoftBright,
            "warm" => Self::Warm,
            "crisp" => Self::Crisp,
            "light_smooth" => Self::LightSmooth,
            "bw" => Self::Bw,
            _ => Self::Natural,
        }
    }
}

/// Built-in local virtual background preset image.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VirtualBgPreset {
    Office,
    Studio,
    Cafe,
    Abstract,
}

impl VirtualBgPreset {
    pub const ALL: &'static [Self] = &[Self::Office, Self::Studio, Self::Cafe, Self::Abstract];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Office => "office",
            Self::Studio => "studio",
            Self::Cafe => "cafe",
            Self::Abstract => "abstract",
        }
    }

    pub const fn asset_name(self) -> &'static str {
        match self {
            Self::Office => "bg-office.webp",
            Self::Studio => "bg-studio.webp",
            Self::Cafe => "bg-cafe.webp",
            Self::Abstract => "bg-abstract.webp",
        }
    }

    pub fn from_id(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "office" => Some(Self::Office),
            "studio" => Some(Self::Studio),
            "cafe" => Some(Self::Cafe),
            "abstract" => Some(Self::Abstract),
            _ => None,
        }
    }
}

/// Virtual background compositing mode for camera preview and video calls.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VirtualBgMode {
    #[default]
    None,
    BlurLight,
    BlurStrong,
    Preset(VirtualBgPreset),
    Custom,
}

/// Combined camera effects configuration shared between settings, preview, and active calls.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoEffectsConfig {
    pub mirror: bool,
    pub filter: VideoFilter,
    pub virtual_bg: VirtualBgMode,
    pub custom_bg_path: Option<String>,
}

impl Default for VideoEffectsConfig {
    fn default() -> Self {
        Self {
            mirror: true,
            filter: VideoFilter::Natural,
            virtual_bg: VirtualBgMode::None,
            custom_bg_path: None,
        }
    }
}

impl VideoEffectsConfig {
    /// Returns `true` when any CPU pixel effect (mirror, color filter, or virtual background)
    /// requires the RGB24 processing pipeline rather than direct passthrough capture.
    pub fn needs_pixel_pipeline(&self) -> bool {
        self.mirror || self.filter != VideoFilter::Natural || self.virtual_bg != VirtualBgMode::None
    }
}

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
