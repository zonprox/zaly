//! Bounded text, code, config, and JSON preview parser.

use zalo_domain::model::{
    DocumentPreviewError, MAX_JSON_DEPTH, MAX_TEXT_PREVIEW_CHARS, MAX_TEXT_PREVIEW_LINES,
    ParsedDocument,
};

/// Decode and truncate a text/code/config payload with binary rejection and bounded JSON pretty-printing.
pub fn parse_text(bytes: &[u8], file_name: &str) -> Result<ParsedDocument, DocumentPreviewError> {
    let decoded = decode_text_bytes(bytes)?;
    let language = detect_language(file_name).to_string();

    let formatted = if language == "json" {
        try_pretty_json(&decoded).unwrap_or(decoded)
    } else {
        decoded
    };

    let mut out = String::new();
    let mut line_count: usize = 0;
    let mut truncated = false;

    for raw_line in formatted.lines() {
        if line_count >= MAX_TEXT_PREVIEW_LINES {
            truncated = true;
            break;
        }
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let sep_len = usize::from(line_count > 0);
        if out.len() + sep_len + line.len() > MAX_TEXT_PREVIEW_CHARS {
            let remaining = MAX_TEXT_PREVIEW_CHARS.saturating_sub(out.len() + sep_len);
            if remaining > 0 {
                if line_count > 0 {
                    out.push('\n');
                }
                let cut = floor_char_boundary(line, remaining);
                out.push_str(&line[..cut]);
                line_count += 1;
            }
            truncated = true;
            break;
        }
        if line_count > 0 {
            out.push('\n');
        }
        out.push_str(line);
        line_count += 1;
    }

    Ok(ParsedDocument::Text {
        language,
        content: out,
        line_count,
        truncated,
    })
}

fn decode_text_bytes(bytes: &[u8]) -> Result<String, DocumentPreviewError> {
    if bytes.starts_with(&[0xFF, 0xFE]) {
        return decode_utf16(&bytes[2..], true);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        return decode_utf16(&bytes[2..], false);
    }

    let payload = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if payload.contains(&0) {
        return Err(DocumentPreviewError::EncryptedOrUnsupported(
            "binary payload cannot be previewed as text".into(),
        ));
    }

    let text = std::str::from_utf8(payload)
        .map_err(|_| DocumentPreviewError::Parse("text file is not valid UTF-8".into()))?;
    Ok(text.to_string())
}

fn decode_utf16(bytes: &[u8], little_endian: bool) -> Result<String, DocumentPreviewError> {
    if !bytes.len().is_multiple_of(2) {
        return Err(DocumentPreviewError::Parse(
            "invalid UTF-16 byte length".into(),
        ));
    }
    let (chunks, _) = bytes.as_chunks::<2>();
    let units: Vec<u16> = chunks
        .iter()
        .map(|c| {
            if little_endian {
                u16::from_le_bytes(*c)
            } else {
                u16::from_be_bytes(*c)
            }
        })
        .collect();
    String::from_utf16(&units)
        .map_err(|_| DocumentPreviewError::Parse("invalid UTF-16 code unit sequence".into()))
}

fn try_pretty_json(raw: &str) -> Option<String> {
    if raw.len() > MAX_TEXT_PREVIEW_CHARS || !json_depth_within_limit(raw, MAX_JSON_DEPTH) {
        return None;
    }
    let val: serde_json::Value = serde_json::from_str(raw).ok()?;
    serde_json::to_string_pretty(&val).ok()
}

fn json_depth_within_limit(raw: &str, max_depth: usize) -> bool {
    let mut depth: usize = 0;
    let mut in_string = false;
    let mut escaped = false;

    for b in raw.bytes() {
        if in_string {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > max_depth {
                    return false;
                }
            }
            b'}' | b']' => {
                depth = depth.saturating_sub(1);
            }
            _ => {}
        }
    }
    true
}

fn detect_language(file_name: &str) -> &'static str {
    let base = file_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(file_name)
        .trim()
        .to_ascii_lowercase();
    match base.as_str() {
        "dockerfile" => return "dockerfile",
        "makefile" => return "makefile",
        "readme" | "license" | "changelog" => return "text",
        ".gitignore" | ".gitattributes" | ".dockerignore" | ".env" => return "config",
        _ => {}
    }
    let ext = base.rsplit_once('.').map(|(_, e)| e).unwrap_or("");
    match ext {
        "json" => "json",
        "rs" => "rust",
        "ts" | "tsx" => "typescript",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "py" => "python",
        "md" | "markdown" => "markdown",
        "yaml" | "yml" => "yaml",
        "toml" => "toml",
        "xml" | "svg" => "xml",
        "html" | "htm" => "html",
        "css" | "scss" | "less" => "css",
        "sql" => "sql",
        "sh" | "bash" | "zsh" | "fish" => "shell",
        "ps1" => "powershell",
        "bat" => "batch",
        "go" => "go",
        "java" => "java",
        "kt" | "kts" => "kotlin",
        "c" | "h" => "c",
        "cpp" | "hpp" | "cc" => "cpp",
        "cs" => "csharp",
        "swift" => "swift",
        "rb" => "ruby",
        "php" => "php",
        "lua" => "lua",
        "r" => "r",
        "dart" => "dart",
        "vue" => "vue",
        "svelte" => "svelte",
        "diff" | "patch" => "diff",
        "ini" | "conf" | "cfg" | "env" => "config",
        "log" => "log",
        _ => "text",
    }
}

fn floor_char_boundary(s: &str, max_bytes: usize) -> usize {
    if max_bytes >= s.len() {
        return s.len();
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_utf16_le_and_rejects_binary_nul_payloads() {
        let mut utf16_le = vec![0xFF, 0xFE];
        for unit in "hello\nworld".encode_utf16() {
            utf16_le.extend_from_slice(&unit.to_le_bytes());
        }
        let parsed = parse_text(&utf16_le, "note.txt").unwrap();
        let ParsedDocument::Text {
            content,
            line_count,
            truncated,
            ..
        } = parsed
        else {
            panic!("expected Text");
        };
        assert_eq!(content, "hello\nworld");
        assert_eq!(line_count, 2);
        assert!(!truncated);

        let binary = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
        let err = parse_text(binary, "fake.txt").unwrap_err();
        assert!(matches!(
            err,
            DocumentPreviewError::EncryptedOrUnsupported(_)
        ));
    }

    #[test]
    fn pretty_prints_bounded_json_and_skips_deep_json_recursion() {
        let parsed = parse_text(br#"{"a":1,"b":[2,3]}"#, "data.json").unwrap();
        let ParsedDocument::Text {
            language, content, ..
        } = parsed
        else {
            panic!("expected Text");
        };
        assert_eq!(language, "json");
        assert!(content.contains('\n'));

        let deep_open = "[".repeat(MAX_JSON_DEPTH + 10);
        let deep_close = "]".repeat(MAX_JSON_DEPTH + 10);
        let deep = format!("{deep_open}1{deep_close}");
        let parsed_deep = parse_text(deep.as_bytes(), "deep.json").unwrap();
        let ParsedDocument::Text { content, .. } = parsed_deep else {
            panic!("expected Text");
        };
        assert_eq!(content, deep);
    }

    #[test]
    fn truncates_excessive_lines() {
        let mut big = String::new();
        for i in 0..(MAX_TEXT_PREVIEW_LINES + 50) {
            big.push_str(&format!("line {i}\n"));
        }
        let parsed = parse_text(big.as_bytes(), "app.log").unwrap();
        let ParsedDocument::Text {
            language,
            line_count,
            truncated,
            ..
        } = parsed
        else {
            panic!("expected Text");
        };
        assert_eq!(language, "log");
        assert_eq!(line_count, MAX_TEXT_PREVIEW_LINES);
        assert!(truncated);
    }

    #[test]
    fn decodes_utf16_be_utf8_bom_and_truncates_by_char_budget() {
        let mut utf16_be = vec![0xFE, 0xFF];
        for unit in "hello BE".encode_utf16() {
            utf16_be.extend_from_slice(&unit.to_be_bytes());
        }
        let parsed_be = parse_text(&utf16_be, "be.txt").unwrap();
        assert!(matches!(
            parsed_be,
            ParsedDocument::Text { ref content, truncated: false, .. } if content == "hello BE"
        ));

        let mut utf8_bom = vec![0xEF, 0xBB, 0xBF];
        utf8_bom.extend_from_slice(b"fn main() {}");
        let parsed_rs = parse_text(&utf8_bom, "main.rs").unwrap();
        assert!(matches!(
            parsed_rs,
            ParsedDocument::Text { ref language, ref content, .. }
                if language == "rust" && content == "fn main() {}"
        ));

        let huge_line = "a".repeat(MAX_TEXT_PREVIEW_CHARS + 512);
        let parsed_huge = parse_text(huge_line.as_bytes(), "huge.txt").unwrap();
        match parsed_huge {
            ParsedDocument::Text {
                content, truncated, ..
            } => {
                assert!(truncated);
                assert_eq!(content.len(), MAX_TEXT_PREVIEW_CHARS);
            }
            other => panic!("expected Text, got {other:?}"),
        }
    }
}
