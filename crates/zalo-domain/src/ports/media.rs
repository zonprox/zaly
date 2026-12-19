//! Media pipeline, device enumeration, image codec, and live video frame sink ports.

use crate::error::DomainResult;
use crate::model::call::{AudioDeviceLists, LiveFrame, VideoDeviceInfo};

/// Audio input/output device enumeration port implemented by `zalo-media` / `zalo-rtc`.
pub trait AudioDevicePort: Send + Sync {
    fn list_audio_devices(&self) -> AudioDeviceLists;
}

/// Camera device enumeration port implemented by `zalo-media` / `zalo-rtc`.
pub trait VideoDevicePort: Send + Sync {
    fn list_video_devices(&self) -> Vec<VideoDeviceInfo>;
    fn preferred_camera_device(&self, override_env: Option<&str>) -> String;
}

/// In-memory live call video frame store (`FrameHub` in `zalo-rtc`).
pub trait VideoFrameSinkPort: Send + Sync {
    fn store_rgb_frame(&self, slot: &str, width: u32, height: u32, rgb: Vec<u8>) -> u64;
    fn store_jpeg_frame(&self, slot: &str, width: u32, height: u32, jpeg: Vec<u8>) -> u64;
    fn get_frame(&self, slot: &str) -> Option<LiveFrame>;
    fn clear_frame(&self, slot: &str);
    fn clear_prefix(&self, prefix: &str);
}

/// Pure image decoding / processing port implemented by `zalo-media`.
pub trait ImageCodecPort: Send + Sync {
    fn image_dimensions(&self, bytes: &[u8]) -> Option<(u32, u32)>;
    fn rgba_to_jpeg(&self, rgba: &[u8], width: u32, height: u32, quality: u8) -> Option<Vec<u8>>;
    fn crop_avatar_jpeg(
        &self,
        bytes: &[u8],
        zoom: f32,
        offset_x: f32,
        offset_y: f32,
    ) -> DomainResult<Vec<u8>>;
}

/// High-level media pipeline capability port.
pub trait MediaPipelinePort: Send + Sync {
    fn has_hardware_video_decoder(&self) -> bool;
}
