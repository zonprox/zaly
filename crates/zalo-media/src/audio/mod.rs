//! Opus 16 kHz mono codecs, multi-SSRC mixer, and cross-platform audio capture/playback.

pub mod codec;
pub mod denoise;
pub mod devices;
pub mod engine;
pub mod jitter;
pub mod mixer;
pub mod test_session;
pub mod voice_decode;

use thiserror::Error;

use crate::error::MediaError;

pub const SAMPLE_RATE: u32 = 16_000;
/// 20 ms @ 16 kHz.
pub const FRAME_SAMPLES: usize = 320;
pub const MAX_PACKET: usize = 4000;

#[derive(Debug, Error)]
pub enum AudioError {
    #[error("opus: {0}")]
    Opus(#[from] opus::Error),
    #[error("cpal: {0}")]
    Cpal(#[from] cpal::Error),
    #[error("no audio device available")]
    NoDevice,
    #[error("{0}")]
    Msg(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
}

impl From<AudioError> for MediaError {
    fn from(err: AudioError) -> Self {
        match err {
            AudioError::Opus(e) => Self::Opus(e),
            AudioError::Cpal(e) => Self::Cpal(e),
            AudioError::NoDevice => Self::NoAudioDevice,
            AudioError::Msg(m) => Self::Message(m),
            AudioError::Io(e) => Self::Io(e),
        }
    }
}

pub use codec::{
    OpusDecoder, OpusEncoder, StreamingDownsampler, StreamingUpsampler, resample_linear,
};
pub use denoise::AudioDenoiser;
pub use devices::{DeviceInfo, ZaloAudioDevicePort, list_audio_device_pairs, list_devices};
pub use engine::{AudioEngine, GroupAudioEngine};
pub use jitter::AdaptiveOpusJitterBuffer;
pub use mixer::{MultiStreamOpusMixer, SPEAKING_HOLD_TICKS, SPEAKING_RMS_THRESHOLD, frame_rms};
pub use test_session::{AudioTestSession, play_speaker_test_chime};
pub use voice_decode::{
    DecodedVoiceWav, MAX_VOICE_DURATION_SECS, MAX_VOICE_INPUT_BYTES, MAX_VOICE_WAV_BYTES,
    decode_voice_to_wav,
};
