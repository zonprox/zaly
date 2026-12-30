//! H.264 Annex-B video capture, NAL packetization, and camera device discovery.

pub mod annexb;
pub mod capture;
pub mod capture_effects;
pub mod codecs;
pub mod container;
pub mod devices;
pub mod effects;
pub mod mp4;
pub mod segmentation;

use thiserror::Error;

use crate::error::MediaError;

pub use annexb::{AnnexBParser, packetize_nal};
pub use capture::{
    RawCameraKiller, RawCameraStream, VideoCapture, apply_no_window, camera_input_and_filter_args,
    ffmpeg_executable, raw_camera_input_and_filter_args, resolve_media_tool,
};
pub use capture_effects::RealtimeEffectsCaptureConfig;
pub use devices::macos::{parse_avfoundation_screen_index, parse_avfoundation_video_devices};
pub use devices::windows::parse_dshow_video_devices;
pub use devices::{
    ZaloVideoDevicePort, is_ir_camera_label, list_video_devices, preferred_camera_device,
};
pub use effects::{
    PresetBgLoader, VbgFallbackCallback, VideoEffectsProcessor, VirtualBgApplyStatus,
    apply_color_filter, apply_video_effects, mirror_rgb_horizontal,
};
pub use segmentation::{
    SELFIE_SEG_MAX_BYTES, SELFIE_SEG_MODEL_BYTES, SELFIE_SEG_MODEL_SHA256, SELFIE_SEG_MODEL_URL,
    SelfieSegmenter,
};

#[derive(Debug, Error)]
pub enum VideoError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Msg(String),
}

impl From<VideoError> for MediaError {
    fn from(err: VideoError) -> Self {
        match err {
            VideoError::Io(e) => Self::Io(e),
            VideoError::Msg(m) => Self::Message(m),
        }
    }
}
