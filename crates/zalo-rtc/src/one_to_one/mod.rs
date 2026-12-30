//! 1-on-1 VoIP call coordination (ZRTC + SRTP + video pipeline).

pub mod assembler;
pub mod controls;
pub mod incoming;
pub mod manager;
pub mod media_loop;
pub mod media_threads;
pub mod outgoing;
pub mod signalling_flow;
pub mod video_pipeline;

#[cfg(test)]
mod tests;

pub use assembler::{AuAssembler, H264Assembler, VideoFrame, split_annexb_nals};
pub use controls::{
    accept, accept_with_options, decline, handle_ws_event, hangup, incoming, invite, mute,
    set_audio_device, set_camera, set_noise_suppression, set_screen_share, set_speaker_off,
    set_video_effects,
};
pub use manager::{ActiveCall, CallManager, IncomingCall, call_engine_redact, redact_long_strings};
pub use video_pipeline::{
    CameraErrorCallback, Capture1v1Params, CaptureToPreviewParams, EncodedVideoPacket,
    ScreenCapturePreviewParams, VideoPacketSink, start_capture_to_with_preview,
    start_capture_with_preview, start_capture_with_preview_checked,
    start_screen_capture_to_with_preview, start_stream_with_preview, start_video_pipe,
    start_video_pipe_ssrc,
};
