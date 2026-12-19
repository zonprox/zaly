//! Windows screen capture wrapper (`ffmpeg -f gdigrab`).

use crate::error::MediaError;
use crate::video::VideoCapture;

pub fn start_windows_capture(max_width: u32, fps: u32) -> Result<VideoCapture, MediaError> {
    #[cfg(target_os = "windows")]
    {
        VideoCapture::start_screen_windows(max_width, fps).map_err(Into::into)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (max_width, fps);
        Err(MediaError::ScreenCapture(
            "Windows screen capture is only supported on Windows".into(),
        ))
    }
}
