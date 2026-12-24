//! Pure domain models, safety limits, and typed errors for in-app document preview.

use serde::{Deserialize, Serialize};

use crate::i18n::Lang;

/// Hard maximum byte size for in-RAM document preview (10 MiB).
pub const MAX_PREVIEW_BYTES: usize = 10 * 1024 * 1024;
/// Maximum decompressed bytes per OOXML / ZIP entry (16 MiB).
pub const MAX_OOXML_ENTRY_BYTES: usize = 16 * 1024 * 1024;
/// Maximum cumulative decompressed bytes across all OOXML / ZIP entries (32 MiB).
pub const MAX_OOXML_TOTAL_BYTES: usize = 32 * 1024 * 1024;
/// Maximum number of entries permitted inside a ZIP / OOXML archive.
pub const MAX_OOXML_ENTRIES: usize = 512;
/// Maximum XML element nesting depth allowed during parsing.
pub const MAX_XML_DEPTH: usize = 64;
/// Maximum XML node count allowed by `roxmltree`.
pub const MAX_XML_NODES: u32 = 200_000;
/// Maximum JSON nesting depth allowed when pretty-printing.
pub const MAX_JSON_DEPTH: usize = 64;
/// Maximum number of worksheet tabs extracted per spreadsheet.
pub const MAX_SPREADSHEET_SHEETS: usize = 32;
/// Maximum number of rows extracted per worksheet.
pub const MAX_SPREADSHEET_ROWS: usize = 100;
/// Maximum number of columns extracted per worksheet.
pub const MAX_SPREADSHEET_COLS: usize = 30;
/// Maximum number of PDF pages rasterized visually.
pub const MAX_PDF_PREVIEW_PAGES: usize = 8;
/// Maximum number of PDF pages processed for text extraction.
pub const MAX_PDF_TEXT_PAGES: usize = 64;
/// Maximum character count retained for text/code/PDF-text previews (256 KiB).
pub const MAX_TEXT_PREVIEW_CHARS: usize = 256 * 1024;
/// Maximum line count retained for text/code previews.
pub const MAX_TEXT_PREVIEW_LINES: usize = 4_000;
/// Maximum edge dimension in pixels for rasterized SVG previews.
pub const MAX_SVG_RENDER_DIM: u32 = 1400;

/// Supported document preview categories.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DocumentKind {
    Pdf,
    Docx,
    Spreadsheet,
    Text,
    Svg,
}

impl DocumentKind {
    /// Detect a previewable document kind from attachment `title` and/or `url`.
    ///
    /// Strips `?query` and `#fragment` from `url` before inspecting filename/extension.
    pub fn detect(title: &str, url: &str) -> Option<Self> {
        let title_trimmed = title.trim();
        if !title_trimmed.is_empty() {
            if let Some(kind) = classify_filename(title_trimmed) {
                return Some(kind);
            }
            if has_explicit_extension(title_trimmed) {
                return None;
            }
        }

        let clean_url = strip_query_and_fragment(url.trim());
        if clean_url.is_empty() {
            return None;
        }
        let last_segment = clean_url.rsplit('/').next().unwrap_or(clean_url);
        if last_segment.is_empty() {
            return None;
        }
        classify_filename(last_segment)
    }

    /// Return `true` when `(title, url)` maps to a supported previewable format.
    pub fn is_previewable(title: &str, url: &str) -> bool {
        Self::detect(title, url).is_some()
    }

    /// Short uppercase format badge suitable for UI headers.
    pub const fn badge_label(self) -> &'static str {
        match self {
            Self::Pdf => "PDF",
            Self::Docx => "DOCX",
            Self::Spreadsheet => "SHEET",
            Self::Text => "TEXT",
            Self::Svg => "SVG",
        }
    }
}

fn strip_query_and_fragment(raw: &str) -> &str {
    let before_fragment = raw.split('#').next().unwrap_or(raw);
    before_fragment.split('?').next().unwrap_or(before_fragment)
}

fn has_explicit_extension(name: &str) -> bool {
    let file_name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    if let Some((stem, ext)) = file_name.rsplit_once('.') {
        !stem.is_empty()
            && !ext.is_empty()
            && ext.len() <= 10
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
            && !ext.chars().all(|c| c.is_ascii_digit())
    } else {
        false
    }
}

fn classify_filename(raw: &str) -> Option<DocumentKind> {
    let stripped = strip_query_and_fragment(raw);
    let file_name = stripped
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(stripped)
        .trim();
    if file_name.is_empty() {
        return None;
    }
    let lower = file_name.to_ascii_lowercase();

    match lower.as_str() {
        "dockerfile" | "makefile" | "readme" | "license" | "changelog" | ".gitignore"
        | ".gitattributes" | ".dockerignore" | ".env" => return Some(DocumentKind::Text),
        _ => {}
    }

    let ext = lower.rsplit_once('.').map(|(_, e)| e)?;
    match ext {
        "pdf" => Some(DocumentKind::Pdf),
        "docx" => Some(DocumentKind::Docx),
        "xlsx" | "xls" | "ods" | "xlsb" | "csv" | "tsv" => Some(DocumentKind::Spreadsheet),
        "svg" => Some(DocumentKind::Svg),
        "txt" | "md" | "markdown" | "json" | "xml" | "yaml" | "yml" | "toml" | "log" | "ini"
        | "conf" | "cfg" | "env" | "sh" | "bash" | "zsh" | "fish" | "ps1" | "bat" | "rs" | "js"
        | "mjs" | "cjs" | "ts" | "tsx" | "jsx" | "py" | "html" | "htm" | "css" | "scss"
        | "less" | "sql" | "go" | "java" | "kt" | "kts" | "c" | "h" | "cpp" | "hpp" | "cc"
        | "cs" | "swift" | "rb" | "php" | "lua" | "r" | "dart" | "vue" | "svelte" | "diff"
        | "patch" | "gitignore" | "gitattributes" | "dockerignore" => Some(DocumentKind::Text),
        _ => None,
    }
}

/// Source descriptor passed into the engine to load and parse a document preview.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DocumentSource {
    pub cache_key: String,
    pub title: String,
    pub url: String,
    pub local_path: Option<String>,
    pub declared_size: Option<u64>,
    pub kind: DocumentKind,
}

/// Rasterized RGBA8 image for a single PDF page (unpremultiplied RGBA8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentPageImage {
    pub page_index: usize,
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Bounded worksheet table extracted from a spreadsheet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentSheet {
    pub name: String,
    pub rows: Vec<Vec<String>>,
    pub total_rows: usize,
    pub total_cols: usize,
    pub truncated_rows: bool,
    pub truncated_cols: bool,
}

/// Styled inline run extracted from a DOCX paragraph or list item.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocxRun {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

/// Structural block extracted from a DOCX document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DocxBlock {
    Heading {
        level: u8,
        text: String,
    },
    Paragraph(Vec<DocxRun>),
    ListItem {
        ordered: bool,
        index: usize,
        runs: Vec<DocxRun>,
    },
    Table(Vec<Vec<String>>),
}

/// Parsed and/or rasterized document payload ready for UI caching and presentation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParsedDocument {
    Pdf {
        total_pages: usize,
        pages: Vec<DocumentPageImage>,
        page_texts: Vec<String>,
        truncated_pages: bool,
    },
    Docx {
        blocks: Vec<DocxBlock>,
        plain_text: String,
        truncated: bool,
    },
    Spreadsheet {
        sheets: Vec<DocumentSheet>,
        truncated_sheets: bool,
    },
    Text {
        language: String,
        content: String,
        line_count: usize,
        truncated: bool,
    },
    Svg {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
        source_text: String,
        truncated_source: bool,
    },
}

/// Typed error returned by document preview loading, validation, parsing, and rasterization.
#[derive(thiserror::Error, Clone, Debug, PartialEq, Eq)]
pub enum DocumentPreviewError {
    #[error("file exceeds preview size limit ({size} bytes > {limit} bytes)")]
    TooLarge { size: u64, limit: usize },
    #[error("invalid archive: {0}")]
    InvalidZip(String),
    #[error("archive exceeded safety limits: {0}")]
    ZipBomb(String),
    #[error("XML exceeded safety limits: {0}")]
    XmlLimit(String),
    #[error("document preview timed out")]
    Timeout,
    #[error("document is encrypted or unsupported: {0}")]
    EncryptedOrUnsupported(String),
    #[error("network error: {0}")]
    Network(String),
    #[error("file has expired or is no longer available on the server (HTTP 404/410)")]
    Expired,
    #[error("failed to parse document: {0}")]
    Parse(String),
}

impl DocumentPreviewError {
    /// Format a user-facing localized description for the preview modal.
    pub fn localized(&self, lang: Lang) -> String {
        match self {
            Self::TooLarge { size, limit } => {
                let size_mb = (*size as f64) / (1024.0 * 1024.0);
                let limit_mb = (*limit as f64) / (1024.0 * 1024.0);
                if lang.is_en() {
                    format!(
                        "File is too large for in-app preview ({size_mb:.1} MiB > {limit_mb:.0} MiB limit). Download or open it externally."
                    )
                } else {
                    format!(
                        "Tệp quá lớn để xem trước ({size_mb:.1} MiB > giới hạn {limit_mb:.0} MiB). Vui lòng tải về hoặc mở bằng ứng dụng ngoài."
                    )
                }
            }
            Self::InvalidZip(detail) => {
                if lang.is_en() {
                    format!("Archive structure is invalid or corrupted ({detail}).")
                } else {
                    format!("Cấu trúc tệp nén không hợp lệ hoặc bị hỏng ({detail}).")
                }
            }
            Self::ZipBomb(detail) => {
                if lang.is_en() {
                    format!("Archive blocked by safety limits ({detail}).")
                } else {
                    format!("Tệp bị chặn do vượt quá giới hạn an toàn ({detail}).")
                }
            }
            Self::XmlLimit(detail) => {
                if lang.is_en() {
                    format!("Document XML exceeds safety limits ({detail}).")
                } else {
                    format!("Nội dung XML vượt quá giới hạn an toàn ({detail}).")
                }
            }
            Self::Timeout => {
                if lang.is_en() {
                    "Document loading or rendering timed out.".to_string()
                } else {
                    "Quá thời gian tải hoặc xử lý tài liệu.".to_string()
                }
            }
            Self::EncryptedOrUnsupported(detail) => {
                if lang.is_en() {
                    format!("Document is password-protected or unsupported ({detail}).")
                } else {
                    format!("Tài liệu được đặt mật khẩu hoặc chưa hỗ trợ ({detail}).")
                }
            }
            Self::Network(detail) => {
                if lang.is_en() {
                    format!("Could not download document ({detail}).")
                } else {
                    format!("Không thể tải tài liệu ({detail}).")
                }
            }
            Self::Expired => {
                if lang.is_en() {
                    "File has expired or is no longer available on the server (HTTP 404/410)"
                        .to_string()
                } else {
                    "Tệp đã hết hạn hoặc không còn tồn tại trên máy chủ (HTTP 404/410)".to_string()
                }
            }
            Self::Parse(detail) => {
                if lang.is_en() {
                    format!("Unable to parse document ({detail}).")
                } else {
                    format!("Không thể đọc nội dung tài liệu ({detail}).")
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detect_strips_query_and_fragment_and_handles_extensionless_names() {
        assert_eq!(
            DocumentKind::detect("report.pdf", "https://cdn.zdn.vn/file?key=1#page=2"),
            Some(DocumentKind::Pdf)
        );
        assert_eq!(
            DocumentKind::detect(
                "attachment",
                "https://cdn.zdn.vn/files/sheet.XLSX?sig=abc&t=123#sheet1"
            ),
            Some(DocumentKind::Spreadsheet)
        );
        assert_eq!(
            DocumentKind::detect("", "https://cdn.zdn.vn/repo/Dockerfile?raw=1#L10"),
            Some(DocumentKind::Text)
        );
        assert_eq!(
            DocumentKind::detect(".gitignore", ""),
            Some(DocumentKind::Text)
        );
        assert_eq!(
            DocumentKind::detect("diagram.svg", "https://cdn.zdn.vn/x.bin"),
            Some(DocumentKind::Svg)
        );
        assert_eq!(
            DocumentKind::detect("notes.docx", ""),
            Some(DocumentKind::Docx)
        );
        assert_eq!(
            DocumentKind::detect("installer.exe", "https://cdn.zdn.vn/report.pdf"),
            None
        );
        assert!(!DocumentKind::is_previewable(
            "archive.zip",
            "https://cdn.zdn.vn/archive.zip"
        ));
        assert_eq!(
            DocumentKind::detect("Monthly Report", "https://cdn.zdn.vn/files/report.pdf?dl=1"),
            Some(DocumentKind::Pdf)
        );
        assert_eq!(
            DocumentKind::detect("Report.2026.01", "https://cdn.zdn.vn/files/report.pdf?dl=1"),
            Some(DocumentKind::Pdf)
        );
        assert_eq!(
            DocumentKind::detect("[Invoice] report.v2.final.pdf", "https://cdn.zdn.vn/x.bin"),
            Some(DocumentKind::Pdf)
        );
        assert_eq!(DocumentKind::Pdf.badge_label(), "PDF");
        assert_eq!(DocumentKind::Docx.badge_label(), "DOCX");
        assert_eq!(DocumentKind::Spreadsheet.badge_label(), "SHEET");
        assert_eq!(DocumentKind::Text.badge_label(), "TEXT");
        assert_eq!(DocumentKind::Svg.badge_label(), "SVG");
    }

    #[test]
    fn localized_errors_differ_by_language() {
        let cases = [
            DocumentPreviewError::TooLarge {
                size: 12 * 1024 * 1024,
                limit: MAX_PREVIEW_BYTES,
            },
            DocumentPreviewError::InvalidZip("corrupt".into()),
            DocumentPreviewError::ZipBomb("limit".into()),
            DocumentPreviewError::XmlLimit("depth".into()),
            DocumentPreviewError::Timeout,
            DocumentPreviewError::EncryptedOrUnsupported("locked".into()),
            DocumentPreviewError::Network("http 500".into()),
            DocumentPreviewError::Expired,
            DocumentPreviewError::Parse("bad".into()),
        ];
        for err in &cases {
            let en = err.localized(Lang::En);
            let vi = err.localized(Lang::Vi);
            assert!(!en.is_empty(), "empty En message for {err:?}");
            assert!(!vi.is_empty(), "empty Vi message for {err:?}");
            assert_ne!(en, vi, "expected distinct localization for {err:?}");
        }
    }
}
