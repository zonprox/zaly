//! Cross-platform screen capture abstraction (`ScreenCapturer` + `ScreenCaptureSession`).

#[cfg(target_os = "linux")]
pub mod linux_portal;
pub mod macos;
pub mod windows;

use crate::error::MediaError;
use crate::video::VideoCapture;

#[cfg(target_os = "linux")]
pub use linux_portal::{PortalCastSession, open_portal_stream};

#[cfg(not(target_os = "linux"))]
pub struct PortalCastSession;

#[cfg(not(target_os = "linux"))]
impl PortalCastSession {
    pub async fn close(self) {}
}

#[cfg(not(target_os = "linux"))]
pub async fn open_portal_stream() -> Result<PortalCastSession, MediaError> {
    Err(MediaError::ScreenCapture(
        "xdg-desktop-portal ScreenCast is only supported on Linux".into(),
    ))
}

/// Active screen-sharing capture stream plus optional Linux portal session handle.
pub struct ScreenCaptureSession {
    pub capture: VideoCapture,
    pub portal: Option<PortalCastSession>,
}

impl ScreenCaptureSession {
    pub fn stop(&mut self) {
        self.capture.stop();
    }

    pub async fn close(mut self) {
        self.capture.stop();
        if let Some(portal) = self.portal.take() {
            portal.close().await;
        }
    }
}

/// Cross-platform screen capture strategy selector.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenCapturer {
    /// Linux: `xdg-desktop-portal` + PipeWire with automatic `x11grab` fallback.
    LinuxPortal,
    /// Linux: direct `ffmpeg -f x11grab`.
    LinuxX11,
    /// macOS: `ffmpeg -f avfoundation`.
    MacOs,
    /// Windows: `ffmpeg -f gdigrab`.
    Windows,
}

impl ScreenCapturer {
    /// Select the default native screen capture backend for the current OS.
    pub fn native() -> Self {
        #[cfg(target_os = "linux")]
        {
            Self::LinuxPortal
        }
        #[cfg(target_os = "macos")]
        {
            Self::MacOs
        }
        #[cfg(target_os = "windows")]
        {
            Self::Windows
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
        {
            Self::LinuxX11
        }
    }

    /// Start capturing the screen into H.264 Annex-B NAL units.
    pub async fn start(
        &self,
        max_width: u32,
        fps: u32,
    ) -> Result<ScreenCaptureSession, MediaError> {
        match self {
            #[cfg(target_os = "linux")]
            Self::LinuxPortal => {
                let (capture, portal) = linux_portal::start_portal_or_x11(max_width, fps).await?;
                Ok(ScreenCaptureSession { capture, portal })
            }
            #[cfg(not(target_os = "linux"))]
            Self::LinuxPortal => Err(MediaError::ScreenCapture(
                "Linux portal screen capture is only supported on Linux".into(),
            )),
            #[cfg(target_os = "linux")]
            Self::LinuxX11 => {
                let capture = linux_portal::start_x11_capture(max_width, fps)?;
                Ok(ScreenCaptureSession {
                    capture,
                    portal: None,
                })
            }
            #[cfg(not(target_os = "linux"))]
            Self::LinuxX11 => Err(MediaError::ScreenCapture(
                "Linux X11 screen capture is only supported on Linux".into(),
            )),
            Self::MacOs => {
                let capture = macos::start_macos_capture(max_width, fps)?;
                Ok(ScreenCaptureSession {
                    capture,
                    portal: None,
                })
            }
            Self::Windows => {
                let capture = windows::start_windows_capture(max_width, fps)?;
                Ok(ScreenCaptureSession {
                    capture,
                    portal: None,
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_capturer_matches_target_os() {
        let cap = ScreenCapturer::native();
        #[cfg(target_os = "linux")]
        assert_eq!(cap, ScreenCapturer::LinuxPortal);
        #[cfg(target_os = "macos")]
        assert_eq!(cap, ScreenCapturer::MacOs);
        #[cfg(target_os = "windows")]
        assert_eq!(cap, ScreenCapturer::Windows);
    }
}
