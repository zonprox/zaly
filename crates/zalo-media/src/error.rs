//! Unified error types for `zalo-media`.

use thiserror::Error;
use zalo_domain::error::DomainError;

/// Categorized error returned by audio, video, decode, screen capture, and image operations.
#[derive(Debug, Error)]
pub enum MediaError {
    #[error("opus codec error: {0}")]
    Opus(#[from] opus::Error),

    #[error("audio device error: {0}")]
    Cpal(#[from] cpal::Error),

    #[error("no audio device available")]
    NoAudioDevice,

    #[error("image codec error: {0}")]
    Image(String),

    #[error("video decoder unavailable: {0}")]
    DecoderUnavailable(String),

    #[error("screen capture error: {0}")]
    ScreenCapture(String),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("{0}")]
    Message(String),
}

impl From<MediaError> for DomainError {
    fn from(err: MediaError) -> Self {
        Self::Media(err.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_error_converts_to_domain_error() {
        let err = MediaError::DecoderUnavailable("missing libavcodec".into());
        let domain: DomainError = err.into();
        assert_eq!(
            domain,
            DomainError::Media("video decoder unavailable: missing libavcodec".into())
        );
    }
}
