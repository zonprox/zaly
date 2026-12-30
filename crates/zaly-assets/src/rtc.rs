//! Static binary payloads required by the ZRTC / Zavi SFU call media engine.

/// Static group video stats packet template (`assets/rtc/group_video_stats.bin`).
pub const GROUP_VIDEO_STATS: &[u8] = include_bytes!("../../../assets/rtc/group_video_stats.bin");

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtc_payload_is_non_empty() {
        assert!(!GROUP_VIDEO_STATS.is_empty());
    }
}
