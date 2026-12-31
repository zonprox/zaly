//! Media codecs, audio/video devices, live decoding, screen capture, and image processing for Zaly.
//!
//! - `audio`: Opus 16 kHz mono, 20 ms frame (320 samples), multi-SSRC mixer, `cpal`, and `symphonia` + `opus` voice WAV decoding
//! - `video`: H.264 Annex-B capture/packetizer and camera enumeration
//! - `decode`: zero-buffering embedded OpenH264 H.264 decoder
//! - `screen`: cross-platform screen capture (`xdg-desktop-portal` / `x11grab` / `avfoundation` / `gdigrab`)
//! - `image`: pure-Rust image decoding (PNG/JPEG/WebP/GIF/BMP/JXL), resizing, and avatar cropping
//! - `document`: pure-Rust PDF page rasterization and sandboxed SVG rendering
//! - `error`: unified [`MediaError`]

#![deny(unsafe_code)]

pub mod audio;
pub mod decode;
pub mod document;
pub mod error;
pub mod image;
pub mod ocr;
pub mod screen;
pub mod video;

// Compatibility & convenience top-level re-exports.
pub use audio::{
    AdaptiveOpusJitterBuffer, AudioDenoiser, AudioEngine, AudioError, AudioTestSession,
    DecodedVoiceWav, DeviceInfo, FRAME_SAMPLES, GroupAudioEngine, MAX_PACKET,
    MAX_VOICE_DURATION_SECS, MAX_VOICE_INPUT_BYTES, MAX_VOICE_WAV_BYTES, MultiStreamOpusMixer,
    OpusDecoder, OpusEncoder, SAMPLE_RATE, SPEAKING_HOLD_TICKS, SPEAKING_RMS_THRESHOLD,
    StreamingDownsampler, StreamingUpsampler, ZaloAudioDevicePort, decode_voice_to_wav, frame_rms,
    list_audio_device_pairs, list_devices, play_speaker_test_chime, resample_linear,
};
pub use decode::{DecodedFrame, LiveVideoDecoder, ZaloMediaPipelinePort};
pub use error::MediaError;
pub use image::processing::{
    encode_jpeg_bytes, image_has_transparency, resize_and_center_crop_rgba, resize_simd,
    resize_thumbnail_exact_simd,
};
pub use image::{
    ZaloImageCodec, crop_avatar_jpeg_from_bytes, decode_image_bytes, decode_image_path,
    encode_fast_png_bytes, image_dimensions_from_bytes, image_dimensions_from_path,
    resize_thumbnail, rgba_to_jpeg, rgba_to_rgb,
};
pub use ocr::{OcrEngineCache, unload_ocr_model, unload_ocr_model_if_idle};
pub use screen::{PortalCastSession, ScreenCaptureSession, ScreenCapturer, open_portal_stream};
pub use video::{
    AnnexBParser, PresetBgLoader, RawCameraKiller, RawCameraStream, RealtimeEffectsCaptureConfig,
    SELFIE_SEG_MAX_BYTES, SELFIE_SEG_MODEL_BYTES, SELFIE_SEG_MODEL_SHA256, SELFIE_SEG_MODEL_URL,
    SelfieSegmenter, VbgFallbackCallback, VideoCapture, VideoEffectsProcessor, VideoError,
    VirtualBgApplyStatus, ZaloVideoDevicePort, apply_color_filter, apply_no_window,
    apply_video_effects, camera_input_and_filter_args, ffmpeg_executable, is_ir_camera_label,
    list_video_devices, mirror_rgb_horizontal, packetize_nal, parse_avfoundation_screen_index,
    preferred_camera_device, raw_camera_input_and_filter_args, resolve_media_tool,
};
