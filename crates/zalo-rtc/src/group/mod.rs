//! Zavi SFU group call coordination, roster state machine, and multi-SSRC media transport.

pub mod audio_crypto;
pub mod controls;
pub mod http_helpers;
pub mod manager;
pub mod media_info;
pub mod ring;
pub mod room_loop;
pub mod roster;
pub mod session;
pub mod sfu_media;
pub mod sfu_threads;
pub mod stats;

#[cfg(test)]
mod ring_tests;
#[cfg(test)]
mod tests;

pub use controls::{
    decline, force_stop, handle_ws_event, hangup, invite_members, restart_camera_if_on,
    set_audio_device, set_camera, set_muted, set_noise_suppression, set_screen_share,
    set_speaker_off, set_video_effects,
};
pub use manager::GroupManager;
pub use media_info::{GroupMediaInfo, GroupMember, PingInfo, id_value, parse_ping_response};
pub use ring::GroupRing;
pub use roster::{ACTIVE_MEDIA_CALL_STATE, GroupCall, IN_ROOM_CALL_STATE};
pub use session::{accept, start};
pub use sfu_media::{
    GroupMediaConfig, GroupMediaRunner, GroupVideoFrame, InboundVideoFrame, MediaEvent,
};
pub use stats::GroupCallStats;
