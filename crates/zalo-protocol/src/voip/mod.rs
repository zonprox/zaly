//! VoIP call signaling orchestration and ZRTC media transport.

pub(crate) mod debug_log;
pub mod events;
pub mod relay;
pub mod rtp;
pub mod signalling;
pub mod srtp;
pub mod state_machine;
pub mod transport;
pub mod zrtc;

// Compatibility alias for callers migrating from `zalo_core::call::session`.
pub use state_machine as session;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum CallState {
    Idle,
    Ringing,
    Connecting,
    Connected,
    Ended,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallSignal {
    pub call_id: String,
    pub peer_uid: String,
    pub state: CallState,
    /// SDP offer/answer (placeholder until captured).
    pub sdp: Option<String>,
    /// ICE candidates (placeholder until captured).
    pub ice: Vec<String>,
}
