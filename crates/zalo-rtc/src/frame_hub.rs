//! Instance-owned live video frame cache (`FrameHub`) replacing global `STORE` statics.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use zalo_domain::model::call::LiveFrame;

/// Instance-owned cache holding the latest live video frame per slot
/// (`1v1-peer`, `1v1-local`, `grp-local`, `grp-{ssrc}`).
#[derive(Debug, Default)]
pub struct FrameHub {
    next_seq: AtomicU64,
    frames: Mutex<HashMap<String, LiveFrame>>,
}

impl FrameHub {
    pub fn new() -> Self {
        Self::default()
    }

    /// Store a raw RGB24 frame (`width * height * 3`) under `slot` and return its monotonic sequence.
    pub fn store_rgb(&self, slot: &str, width: u32, height: u32, rgb: Vec<u8>) -> u64 {
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed) + 1;
        if let Ok(mut map) = self.frames.lock() {
            map.insert(
                slot.to_string(),
                LiveFrame {
                    seq,
                    width,
                    height,
                    rgb: Some(Arc::new(rgb)),
                    jpeg: Arc::new(Vec::new()),
                },
            );
        }
        seq
    }

    /// Store a compressed JPEG frame under `slot` and return its monotonic sequence.
    pub fn store_jpeg(&self, slot: &str, width: u32, height: u32, jpeg: Vec<u8>) -> u64 {
        let seq = self.next_seq.fetch_add(1, Ordering::Relaxed) + 1;
        if let Ok(mut map) = self.frames.lock() {
            map.insert(
                slot.to_string(),
                LiveFrame {
                    seq,
                    width,
                    height,
                    rgb: None,
                    jpeg: Arc::new(jpeg),
                },
            );
        }
        seq
    }

    /// Store a decoded RGBA8 frame uniformly as raw RGB24 across all platforms
    /// (zero JPEG encode/decode round-trip overhead on Windows/macOS).
    pub fn store_decoded_rgba(
        &self,
        slot: &str,
        rgba: &[u8],
        width: u32,
        height: u32,
        _quality: u8,
    ) -> Option<u64> {
        let rgb = zalo_media::image::rgba_to_rgb(rgba, width, height)?;
        Some(self.store_rgb(slot, width, height, rgb))
    }

    /// Retrieve the latest frame for `slot` (if any).
    pub fn get(&self, slot: &str) -> Option<LiveFrame> {
        self.frames.lock().ok()?.get(slot).cloned()
    }

    /// Remove a single slot from the hub.
    pub fn clear(&self, slot: &str) {
        if let Ok(mut map) = self.frames.lock() {
            map.remove(slot);
        }
    }

    /// Remove all slots matching `prefix` (e.g. `"1v1-"` or `"grp-"`).
    pub fn clear_prefix(&self, prefix: &str) {
        if let Ok(mut map) = self.frames.lock() {
            map.retain(|k, _| !k.starts_with(prefix));
        }
    }
}

/// Parse `(width, height)` dimensions from a JPEG SOF0/SOF1/SOF2 marker.
pub fn jpeg_dimensions(jpeg: &[u8]) -> (u32, u32) {
    let mut i = 2usize;
    while i + 9 < jpeg.len() {
        if jpeg[i] != 0xFF {
            i += 1;
            continue;
        }
        let marker = jpeg[i + 1];
        if marker == 0xD9 || marker == 0xDA {
            break;
        }
        let seg_len = u16::from_be_bytes([jpeg[i + 2], jpeg[i + 3]]) as usize;
        if matches!(marker, 0xC0..=0xC2) && i + 8 < jpeg.len() {
            let h = u16::from_be_bytes([jpeg[i + 5], jpeg[i + 6]]) as u32;
            let w = u16::from_be_bytes([jpeg[i + 7], jpeg[i + 8]]) as u32;
            return (w, h);
        }
        if seg_len < 2 {
            break;
        }
        i += 2 + seg_len;
    }
    (0, 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_frame_hub_roundtrip_and_prefix_clear() {
        let hub = FrameHub::new();
        let s1 = hub.store_jpeg(
            "test-1v1-peer",
            240,
            426,
            vec![0xFF, 0xD8, 1, 2, 0xFF, 0xD9],
        );
        let s2 = hub.store_jpeg(
            "test-1v1-local",
            640,
            480,
            vec![0xFF, 0xD8, 3, 4, 0xFF, 0xD9],
        );
        assert!(s2 > s1);
        let f1 = hub.get("test-1v1-peer").expect("peer frame stored");
        assert_eq!((f1.width, f1.height, f1.seq), (240, 426, s1));
        assert_eq!(f1.jpeg.as_slice(), &[0xFF, 0xD8, 1, 2, 0xFF, 0xD9]);
        hub.clear_prefix("test-1v1-");
        assert!(hub.get("test-1v1-peer").is_none());
        assert!(hub.get("test-1v1-local").is_none());
    }

    #[test]
    fn rgba_to_jpeg_preserves_full_rgb_color() {
        let mut rgba = Vec::with_capacity(16 * 16 * 4);
        for _ in 0..(16 * 16) {
            rgba.extend_from_slice(&[240, 24, 24, 255]);
        }
        let jpg = zalo_media::image::rgba_to_jpeg(&rgba, 16, 16, 85).expect("jpeg encoded");
        let decoded = zalo_media::image::decode_image_bytes(&jpg)
            .expect("jpeg decoded")
            .to_rgb8();
        let px = decoded.get_pixel(8, 8);
        assert!(
            px[0] > 200 && px[1] < 60 && px[2] < 60,
            "expected red RGB, got {:?}",
            px
        );
    }
}
