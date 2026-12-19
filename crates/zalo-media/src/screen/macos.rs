//! macOS screen capture wrapper (`ffmpeg -f avfoundation`).

use crate::error::MediaError;
use crate::video::VideoCapture;

pub fn start_macos_capture(max_width: u32, fps: u32) -> Result<VideoCapture, MediaError> {
    #[cfg(target_os = "macos")]
    {
        VideoCapture::start_screen_macos(max_width, fps).map_err(Into::into)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (max_width, fps);
        Err(MediaError::ScreenCapture(
            "macOS screen capture is only supported on macOS".into(),
        ))
    }
}
