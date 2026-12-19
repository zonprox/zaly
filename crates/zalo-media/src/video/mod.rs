//! H.264 Annex-B video capture, NAL packetization, and camera device discovery.

pub mod annexb;
pub mod capture;
pub mod codecs;
pub mod container;
pub mod devices;
pub mod mp4;

use thiserror::Error;

use crate::error::MediaError;

pub use annexb::{AnnexBParser, packetize_nal};
pub use capture::{
    VideoCapture, apply_no_window, camera_input_and_filter_args, ffmpeg_executable,
    resolve_media_tool,
};
pub use devices::macos::{parse_avfoundation_screen_index, parse_avfoundation_video_devices};
pub use devices::windows::parse_dshow_video_devices;
pub use devices::{
    ZaloVideoDevicePort, is_ir_camera_label, list_video_devices, preferred_camera_device,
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
