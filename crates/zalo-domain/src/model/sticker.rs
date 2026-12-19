//! Sticker, GIF, and Zalo sprite/font emoji models.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Returns `true` when `url` is a syntactically safe `https://` URL with a non-empty valid host,
/// no userinfo (`@`), and no whitespace or ASCII control characters.
fn is_valid_https_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if rest.is_empty()
        || url
            .chars()
            .any(|c| c.is_ascii_control() || c.is_whitespace())
    {
        return false;
    }

    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return false;
    }

    let (host, port_opt) = if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ipv6, tail)) = after_open.split_once(']') else {
            return false;
        };
        if ipv6.is_empty()
            || !ipv6
                .bytes()
                .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
        {
            return false;
        }
        let port = if tail.is_empty() {
            None
        } else if let Some(p) = tail.strip_prefix(':') {
            Some(p)
        } else {
            return false;
        };
        return port.is_none_or(|p| !p.is_empty() && p.parse::<u16>().is_ok_and(|n| n > 0));
    } else if let Some((h, p)) = authority.split_once(':') {
        (h, Some(p))
    } else {
        (authority, None)
    };

    if let Some(p) = port_opt
        && (p.is_empty() || !p.parse::<u16>().is_ok_and(|n| n > 0))
    {
        return false;
    }

    !host.is_empty()
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.starts_with('-')
        && !host.ends_with('-')
        && !host.contains("..")
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}

/// Static or animated WebPC sticker image URL on Zalo CDN (`*.zadn.vn`).
pub fn sticker_url(id: i64, size: u32) -> String {
    format!("https://zalo-api.zadn.vn/api/emoticon/sticker/webpc?eid={id}&size={size}")
}

/// Horizontal sprite-sheet URL on Zalo CDN (`*.zadn.vn`).
pub fn sticker_sprite_url(id: i64, size: u32) -> String {
    format!("https://zalo-api.zadn.vn/api/emoticon/sprite?eid={id}&size={size}")
}

/// Binary-wrapped ZIP archive URL on Zalo CDN (`*.zadn.vn`) containing animated WebP or PNG frames.
pub fn sticker_archive_url(id: i64, size: u32) -> String {
    format!("https://zalo-api.zadn.vn/api/emoticon/sticker?eid={id}&size={size}")
}

/// Optional metadata hints from Zalo's `sticker_detail` API for accelerating animated asset fetches.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct StickerFetchHint {
    #[serde(default)]
    pub sprite_url: String,
    #[serde(default)]
    pub webp_url: String,
    #[serde(default)]
    pub total_frames: u32,
    #[serde(default)]
    pub duration_ms: u32,
}

/// Raw downloaded sticker payload ready for frame decoding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StickerAsset {
    /// Horizontal sprite sheet with `frames >= 2` and optional `duration_ms` (`0` = unspecified).
    SpriteSheet {
        bytes: Vec<u8>,
        frames: u32,
        duration_ms: u32,
    },
    /// Animated WebP, APNG, GIF, or static image bytes.
    ImageBytes {
        bytes: Vec<u8>,
        /// `true` when an upstream animated fetch failed transiently (timeout/network), so callers
        /// avoid caching a 1-frame fallback permanently.
        animation_fetch_failed: bool,
    },
    /// Zalo sticker ZIP archive (direct from `/webpc` or stripped of the `/sticker` binary header).
    ZipArchive { bytes: Vec<u8> },
}

/// Sticker entry inside a pack or search result.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct StickerHit {
    pub id: i64,
    pub cat_id: i64,
    pub kind: i64,
    /// Original image URL returned by the Zalo API (`stickerWebpUrl` / `stickerUrl`) if present.
    pub url: String,
    /// Optional sprite-sheet URL returned by the Zalo API (`stickerSpriteUrl`).
    #[serde(default)]
    pub sprite_url: String,
    /// Optional declared frame count from `totalFrames`.
    #[serde(default)]
    pub total_frames: u32,
    /// Optional declared animation duration (ms) from `duration`.
    #[serde(default)]
    pub duration_ms: u32,
}

impl StickerHit {
    /// Resolve the best thumbnail URL for rendering at `size` px.
    pub fn thumb_src(&self, size: u32) -> String {
        if is_valid_https_url(&self.url) {
            self.url.clone()
        } else {
            sticker_url(self.id, size)
        }
    }

    /// Build a [`StickerFetchHint`] carrying sanitized HTTPS metadata from this hit.
    pub fn fetch_hint(&self) -> StickerFetchHint {
        StickerFetchHint {
            sprite_url: if is_valid_https_url(&self.sprite_url) {
                self.sprite_url.clone()
            } else {
                String::new()
            },
            webp_url: if is_valid_https_url(&self.url) {
                self.url.clone()
            } else {
                String::new()
            },
            total_frames: self.total_frames,
            duration_ms: self.duration_ms,
        }
    }
}

/// Animated sticker sprite-sheet metadata (only present when frame count >= 2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StickerSpriteMeta {
    pub uri: String,
    pub frames: u32,
}

/// Sticker pack metadata from the local store or Zalo sticker store.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct StickerPack {
    #[serde(default)]
    pub id: i64,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub icon: String,
    /// Large cover image (`thumbImg`) distinguishing each pack.
    #[serde(default)]
    pub cover: String,
    /// Pack price (`0` = free).
    #[serde(default)]
    pub price: i64,
    /// Declared sticker count in the pack.
    #[serde(default)]
    pub total: i64,
}

impl StickerPack {
    /// Best preview image for the pack: prefer HTTPS `cover`, falling back to HTTPS `icon`.
    /// Returns `""` when neither field contains a valid `https://` URL.
    pub fn preview_img(&self) -> &str {
        if is_valid_https_url(&self.cover) {
            return &self.cover;
        }
        if is_valid_https_url(&self.icon)
            && !self.icon.ends_with("/ami3_icon.png")
            && !self.icon.ends_with("/icon.png")
        {
            return &self.icon;
        }
        if is_valid_https_url(&self.icon) {
            &self.icon
        } else {
            ""
        }
    }
}

/// GIF search/trending entry.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct GifItem {
    pub id: String,
    pub url: String,
    pub preview: String,
    pub width: i64,
    pub height: i64,
    pub title: String,
}

/// Recent sticker entry preserving `kind` (`type`) for accurate animated resending.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct RecentSticker {
    pub id: i64,
    #[serde(default)]
    pub cat_id: i64,
    #[serde(default)]
    pub kind: i64,
}

/// Persisted `zaly-packs.json` v2 payload (saved packs + recent stickers).
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct PacksFile {
    #[serde(default)]
    pub packs: Vec<StickerPack>,
    #[serde(default)]
    pub recent: Vec<RecentSticker>,
}

/// Single emoji in the Zalo sprite map (`code`, `pos`, and 1-based `index`).
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct EmojiEntry {
    pub code: String,
    pub pos: String,
    #[serde(default)]
    pub index: usize,
}

/// Loaded Zalo emoji sprite pack.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct EmojiPack {
    pub sprite: String,
    pub entries: Vec<EmojiEntry>,
    pub bg_size: String,
}

/// Tokenized inline message segment for sprite-based emoji rendering.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum EmojiPart {
    Text(String),
    Emoji { pos: String },
}

/// Compiled color emoji `sbix` font source `(path, cols, cell_px, unicode_index_map)`.
pub type EmojiFontSource = (PathBuf, u32, u32, Vec<(u32, u32, u32)>);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_sticker_roundtrip_preserves_kind() {
        let recent = RecentSticker {
            id: 12345,
            cat_id: 99,
            kind: 7,
        };
        let json = serde_json::to_string(&recent).unwrap();
        let back: RecentSticker = serde_json::from_str(&json).unwrap();
        assert_eq!(back, recent);
    }

    #[test]
    fn sticker_hit_prefers_https_url_or_cdn_fallback() {
        let with_url = StickerHit {
            id: 1,
            cat_id: 2,
            kind: 3,
            url: "https://cdn.example.com/s.webp".into(),
            ..Default::default()
        };
        assert_eq!(with_url.thumb_src(130), "https://cdn.example.com/s.webp");

        let fallback = StickerHit {
            id: 42,
            cat_id: 2,
            kind: 3,
            url: String::new(),
            ..Default::default()
        };
        assert_eq!(
            fallback.thumb_src(130),
            "https://zalo-api.zadn.vn/api/emoticon/sticker/webpc?eid=42&size=130"
        );
    }

    #[test]
    fn sticker_pack_preview_img_rejects_non_https_urls() {
        let malicious_inputs = [
            "http://cdn.example.com/cover.png",
            "zasset://localhost/thumb/../../etc/passwd",
            "/etc/passwd",
            "/dev/zero",
            "file:///etc/passwd",
            "\\\\evil-smb\\share\\icon.png",
            "data:image/png;base64,AAAA",
            "javascript:alert(1)",
            "https://",
            "https:///etc/passwd",
            "https://?q=1",
            "https://#frag",
            "https://:443/x.png",
            "https://user@cdn.example.com/x.png",
            "https://user:pass@cdn.example.com/x.png",
            "https://cdn.example.com:/x.png",
            "https://cdn.example.com:0/x.png",
            "https://cdn.example.com:abc/x.png",
            "https://../etc/passwd",
            "https://\\evil/x.png",
            " https://cdn.example.com/leading-space.png",
            "https://cdn.example.com/with space.png",
            "https://cdn.example.com/ctrl\n.png",
        ];

        for bad in malicious_inputs {
            let pack = StickerPack {
                id: 1,
                cover: bad.into(),
                icon: bad.into(),
                ..Default::default()
            };
            assert_eq!(
                pack.preview_img(),
                "",
                "expected empty preview_img for non-HTTPS/malformed input {bad:?}"
            );

            let hit = StickerHit {
                id: 77,
                cat_id: 2,
                kind: 3,
                url: bad.into(),
                ..Default::default()
            };
            assert_eq!(
                hit.thumb_src(130),
                sticker_url(77, 130),
                "expected CDN fallback for non-HTTPS StickerHit::url {bad:?}"
            );
        }

        let fallback_to_icon = StickerPack {
            id: 2,
            cover: "zasset://localhost/thumb/evil".into(),
            icon: "https://cdn.example.com/pack-icon.png".into(),
            ..Default::default()
        };
        assert_eq!(
            fallback_to_icon.preview_img(),
            "https://cdn.example.com/pack-icon.png"
        );

        let valid_cover = StickerPack {
            id: 3,
            cover: "https://cdn.example.com/cover.webp".into(),
            icon: "https://cdn.example.com/icon.png".into(),
            ..Default::default()
        };
        assert_eq!(
            valid_cover.preview_img(),
            "https://cdn.example.com/cover.webp"
        );

        let valid_with_port = StickerPack {
            id: 4,
            cover: "https://cdn.example.com:8443/cover.webp?v=1".into(),
            ..Default::default()
        };
        assert_eq!(
            valid_with_port.preview_img(),
            "https://cdn.example.com:8443/cover.webp?v=1"
        );
    }
}
