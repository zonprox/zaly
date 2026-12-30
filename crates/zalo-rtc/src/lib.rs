//! Layer-3 VoIP 1-on-1 and Zavi SFU group call orchestration for Zaly.
//!
//! Decoupled from storage, platform shell, and UI via [`host::RtcHost`],
//! instance-owned [`frame_hub::FrameHub`], and [`group::GroupCallStats`].

#![deny(unsafe_code)]

pub mod config;
pub mod devices;
pub mod frame_hub;
pub mod group;
pub mod host;
pub mod one_to_one;

pub use config::CallDebugConfig;
pub use frame_hub::FrameHub;
pub use group::{
    ACTIVE_MEDIA_CALL_STATE, GroupCall, GroupCallStats, GroupManager, GroupMediaConfig,
    GroupMediaInfo, GroupMediaRunner, GroupMember, GroupRing, IN_ROOM_CALL_STATE,
    InboundVideoFrame, MediaEvent, PingInfo,
};
pub use host::{CallHistoryMsg, RtcHost, SessionSnapshot};
pub use one_to_one::{
    ActiveCall, CallManager, EncodedVideoPacket, H264Assembler, IncomingCall, VideoFrame,
    VideoPacketSink,
};
