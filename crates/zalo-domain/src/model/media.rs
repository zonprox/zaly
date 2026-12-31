//! Media archive, upload planning, local file tracking, and lightbox models.

use serde::{Deserialize, Serialize};

/// Photo or video item inside a conversation's shared media archive.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct MediaPhoto {
    pub url: String,
    pub thumb: String,
    pub href: String,
    pub kind: String,
    pub ts: i64,
}

/// Multi-photo batch metadata parsed from `chat.photo` `params`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhotoGroupMeta {
    pub group_id: String,
    pub total: usize,
}

/// Outbound album-grouping metadata attached when sending multiple photos together.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendPhotoGroupMeta {
    pub group_layout_id: String,
    pub id_in_group: usize,
    pub total_item_in_group: usize,
}

/// Shared file item inside a conversation's media archive.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct MediaFile {
    pub title: String,
    pub href: String,
    pub size: i64,
    pub description: String,
    pub ts: i64,
    pub ext: String,
    pub synced: bool,
    pub local_path: String,
}

/// Shared link item inside a conversation's media archive.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct MediaLink {
    pub url: String,
    pub title: String,
    pub host: String,
    pub thumb: String,
    pub ts: i64,
}

/// Conversation media archive grouped into photos/videos, files, and links.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct MediaArchive {
    pub photos: Vec<MediaPhoto>,
    pub files: Vec<MediaFile>,
    pub links: Vec<MediaLink>,
}

/// Outbound upload media classification (detected by extension).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UploadKind {
    Image,
    Video,
    Voice,
    File,
}

impl UploadKind {
    /// Canonical lowercase kind string used in Zalo upload APIs.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "video",
            Self::Voice => "voice",
            Self::File => "file",
        }
    }
}

/// Authoritative acknowledgement returned after sending a message, sticker, or media attachment.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentMessageAck {
    pub cli_id: String,
    pub msg_id: String,
    pub ts_ms: i64,
}

/// Typed upload validation error providing exact MB details for user-facing localization.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum UploadError {
    FileTooLarge {
        actual_bytes: u64,
        max_bytes: u64,
        kind: UploadKind,
    },
    EmptyFile,
    MissingExtension,
    Other(String),
}

impl UploadError {
    /// Format a clear, bilingual user-facing error message with exact MB measurements.
    pub fn format_user_message(&self, lang: crate::i18n::Lang, file_name: &str) -> String {
        let name = file_name.trim();
        let label = if name.is_empty() {
            crate::i18n::t(lang, "Tệp", "File")
        } else {
            name
        };
        match self {
            Self::FileTooLarge {
                actual_bytes,
                max_bytes,
                ..
            } => {
                let actual_mb = (*actual_bytes as f64) / (1024.0 * 1024.0);
                let max_mb = (*max_bytes as f64) / (1024.0 * 1024.0);
                match lang {
                    crate::i18n::Lang::Vi => {
                        format!("{label} quá lớn ({actual_mb:.1} MB / giới hạn {max_mb:.0} MB)")
                    }
                    crate::i18n::Lang::En => {
                        format!("{label} is too large ({actual_mb:.1} MB / limit {max_mb:.0} MB)")
                    }
                }
            }
            Self::EmptyFile => match lang {
                crate::i18n::Lang::Vi => format!("{label} rỗng (0 byte)"),
                crate::i18n::Lang::En => format!("{label} is empty (0 bytes)"),
            },
            Self::MissingExtension => match lang {
                crate::i18n::Lang::Vi => format!("{label} thiếu phần mở rộng tệp"),
                crate::i18n::Lang::En => format!("{label} has no file extension"),
            },
            Self::Other(msg) => msg.clone(),
        }
    }

    /// Encode a structured prefix that survives `Result<_, String>` transport layers cleanly.
    pub fn to_wire_string(&self) -> String {
        match self {
            Self::FileTooLarge {
                actual_bytes,
                max_bytes,
                kind,
            } => format!(
                "UPLOAD_TOO_LARGE:{actual_bytes}:{max_bytes}:{}",
                kind.as_str()
            ),
            Self::EmptyFile => "UPLOAD_EMPTY_FILE".to_string(),
            Self::MissingExtension => "UPLOAD_MISSING_EXTENSION".to_string(),
            Self::Other(msg) => msg.clone(),
        }
    }

    /// Decode a structured error string produced by [`Self::to_wire_string`].
    pub fn from_wire_string(raw: &str) -> Option<Self> {
        if let Some(rest) = raw.strip_prefix("UPLOAD_TOO_LARGE:") {
            let mut parts = rest.split(':');
            let actual_bytes = parts.next()?.parse::<u64>().ok()?;
            let max_bytes = parts.next()?.parse::<u64>().ok()?;
            let kind = match parts.next().unwrap_or("file") {
                "image" => UploadKind::Image,
                "video" => UploadKind::Video,
                "voice" => UploadKind::Voice,
                _ => UploadKind::File,
            };
            return Some(Self::FileTooLarge {
                actual_bytes,
                max_bytes,
                kind,
            });
        }
        if raw == "UPLOAD_EMPTY_FILE" {
            return Some(Self::EmptyFile);
        }
        if raw == "UPLOAD_MISSING_EXTENSION" {
            return Some(Self::MissingExtension);
        }
        None
    }
}

/// Locally validated upload plan: kind, byte size, chunk count, MD5 digests, and dimensions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadPlan {
    pub kind: UploadKind,
    pub size: u64,
    pub chunks: u64,
    pub md5: String,
    pub chunk_md5: Vec<String>,
    pub width: Option<i32>,
    pub height: Option<i32>,
}

/// Persisted local downloaded file entry (`local_files` table).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalFileRow {
    pub file_key: String,
    pub thread_id: String,
    pub msg_id: String,
    pub kind: String,
    pub file_name: String,
    pub local_path: String,
    pub size_bytes: u64,
    pub downloaded_at: i64,
    pub last_accessed_at: i64,
}

/// Attachment staged in the message composer before sending.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingAttachment {
    pub path: String,
    pub name: String,
    pub preview_url: String,
    pub is_image: bool,
}

/// Parsed OpenGraph / link card metadata.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkMeta {
    pub title: String,
    pub desc: String,
    pub image: String,
    pub host: String,
}

/// Prepared local voice playback file (decrypted / transcoded to a private temp file when needed).
#[derive(Clone, Debug, PartialEq)]
pub struct PreparedVoiceAudio {
    pub path: std::path::PathBuf,
    pub ext: String,
    pub duration_secs: Option<f64>,
    pub is_temp: bool,
}

/// Returns `true` when `url` points to a video asset rather than a static image.
pub fn is_video_media_url(url: &str) -> bool {
    let low = url.trim().to_ascii_lowercase();
    if low.is_empty() {
        return false;
    }
    let path = low.split('?').next().unwrap_or(&low);
    low.contains("video-stal")
        || low.contains(".dlmd.me/")
        || low.contains("zalo-video")
        || path.ends_with(".mp4")
        || path.ends_with(".mov")
        || path.ends_with(".webm")
        || path.ends_with(".mkv")
        || path.ends_with(".m4v")
}

/// Single media item inside the full-screen lightbox viewer.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct LightboxItem {
    pub url: String,
    pub thumb: String,
    pub video: bool,
    pub thread_id: String,
    pub msg_id: String,
    pub cli_id: String,
}

impl LightboxItem {
    /// Construct a photo or auto-detected video lightbox item from a URL.
    pub fn photo(url: String) -> Self {
        let video = is_video_media_url(&url);
        Self {
            thumb: if video { String::new() } else { url.clone() },
            url,
            video,
            thread_id: String::new(),
            msg_id: String::new(),
            cli_id: String::new(),
        }
    }

    /// Construct a media lightbox item with explicit video flag and optional poster thumbnail.
    pub fn media(url: String, thumb: String, video: bool) -> Self {
        let is_vid = video || is_video_media_url(&url);
        let safe_thumb = if !thumb.is_empty() && !is_video_media_url(&thumb) {
            thumb
        } else if !is_vid {
            url.clone()
        } else {
            String::new()
        };
        Self {
            url,
            thumb: safe_thumb,
            video: is_vid,
            thread_id: String::new(),
            msg_id: String::new(),
            cli_id: String::new(),
        }
    }
}

/// Lightbox viewer gallery state.
#[derive(Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct LightboxState {
    pub items: Vec<LightboxItem>,
    pub index: usize,
}

impl LightboxState {
    pub fn current(&self) -> Option<&LightboxItem> {
        self.items.get(self.index)
    }

    pub fn clamp_index(&self, idx: usize) -> usize {
        idx.min(self.items.len().saturating_sub(1))
    }
}

/// Classification of media fetch or availability probe failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum MediaFailureKind {
    Expired,
    Transient,
}

impl MediaFailureKind {
    /// Classify an error message into [`Self::Expired`] (permanent server expiry or non-media
    /// error payload) vs [`Self::Transient`] (retryable network, timeout, or 429/5xx failure).
    pub fn from_error_str(s: &str) -> Self {
        let trimmed = s.trim();
        let expired_vi =
            crate::model::DocumentPreviewError::Expired.localized(crate::i18n::Lang::Vi);
        let expired_en =
            crate::model::DocumentPreviewError::Expired.localized(crate::i18n::Lang::En);
        if trimmed == expired_vi
            || trimmed == expired_en
            || trimmed.contains(&expired_vi)
            || trimmed.contains(&expired_en)
        {
            return Self::Expired;
        }
        let low = trimmed.to_ascii_lowercase();
        if low.contains("__zaly_media_expired__")
            || low.contains("http 404")
            || low.contains("http 410")
            || low.contains("status 404")
            || low.contains("status 410")
            || low.contains("(404")
            || low.contains("(410")
            || low.contains("404 not found")
            || low.contains("410 gone")
            || low.contains("non-media")
            || low.contains("html error page")
            || low.contains("json error")
            || low.contains("expired")
            || low.contains("hết hạn")
        {
            Self::Expired
        } else {
            Self::Transient
        }
    }
}

#[cfg(test)]
mod tests {
    use super::MediaFailureKind;
    use crate::i18n::Lang;
    use crate::model::DocumentPreviewError;

    #[test]
    fn media_failure_kind_classifies_expired_vs_transient() {
        assert_eq!(
            MediaFailureKind::from_error_str(&DocumentPreviewError::Expired.localized(Lang::Vi)),
            MediaFailureKind::Expired
        );
        assert_eq!(
            MediaFailureKind::from_error_str(&DocumentPreviewError::Expired.localized(Lang::En)),
            MediaFailureKind::Expired
        );
        assert_eq!(
            MediaFailureKind::from_error_str("__zaly_media_expired__: HTTP 404"),
            MediaFailureKind::Expired
        );
        assert_eq!(
            MediaFailureKind::from_error_str("image download failed: HTTP 410 Gone"),
            MediaFailureKind::Expired
        );
        assert_eq!(
            MediaFailureKind::from_error_str("CDN returned an HTML error page instead of media"),
            MediaFailureKind::Expired
        );
        assert_eq!(
            MediaFailureKind::from_error_str("Tệp hoặc ảnh đã hết hạn trên máy chủ"),
            MediaFailureKind::Expired
        );
        assert_eq!(
            MediaFailureKind::from_error_str("image download failed: HTTP 503 Service Unavailable"),
            MediaFailureKind::Transient
        );
        assert_eq!(
            MediaFailureKind::from_error_str(
                "media download truncated: received 404 of 1000 bytes"
            ),
            MediaFailureKind::Transient
        );
        assert_eq!(
            MediaFailureKind::from_error_str("request timed out"),
            MediaFailureKind::Transient
        );
    }
}
