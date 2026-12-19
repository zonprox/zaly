//! Anti-zip-bomb validation and bounded entry extraction for ZIP / OOXML archives.

use std::fs::{self, OpenOptions};
use std::io::{Cursor, Read, Seek};
use std::path::{Component, Path, PathBuf};

use zalo_domain::model::{
    DocumentPreviewError, MAX_OOXML_ENTRIES, MAX_OOXML_ENTRY_BYTES, MAX_OOXML_TOTAL_BYTES,
};
use zip::ZipArchive;
use zip::result::ZipError;

pub const DEFAULT_ZIP_EXTRACT_MAX_ENTRIES: usize = 2000;
pub const DEFAULT_ZIP_EXTRACT_MAX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
pub const DEFAULT_ZIP_EXTRACT_MAX_ENTRY_BYTES: u64 = 256 * 1024 * 1024;
pub const DEFAULT_ZIP_EXTRACT_MAX_RATIO: u64 = 100;

/// Resource limits enforced by [`zip_extract_safe`] and [`zip_extract_reader_safe`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ZipExtractLimits {
    pub max_entries: usize,
    pub max_total_bytes: u64,
    pub max_entry_bytes: u64,
    pub max_compression_ratio: u64,
}

impl Default for ZipExtractLimits {
    fn default() -> Self {
        Self {
            max_entries: DEFAULT_ZIP_EXTRACT_MAX_ENTRIES,
            max_total_bytes: DEFAULT_ZIP_EXTRACT_MAX_TOTAL_BYTES,
            max_entry_bytes: DEFAULT_ZIP_EXTRACT_MAX_ENTRY_BYTES,
            max_compression_ratio: DEFAULT_ZIP_EXTRACT_MAX_RATIO,
        }
    }
}

impl ZipExtractLimits {
    fn effective(self) -> Self {
        Self {
            max_entries: self.max_entries.clamp(1, DEFAULT_ZIP_EXTRACT_MAX_ENTRIES),
            max_total_bytes: self
                .max_total_bytes
                .clamp(1, DEFAULT_ZIP_EXTRACT_MAX_TOTAL_BYTES),
            max_entry_bytes: self
                .max_entry_bytes
                .clamp(1, DEFAULT_ZIP_EXTRACT_MAX_ENTRY_BYTES),
            max_compression_ratio: self
                .max_compression_ratio
                .clamp(1, DEFAULT_ZIP_EXTRACT_MAX_RATIO),
        }
    }
}

/// Summary returned after validating an entire ZIP archive within safety limits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZipSummary {
    pub entry_count: usize,
    pub total_uncompressed_bytes: u64,
}

/// Validate a ZIP/OOXML archive against entry count, path traversal, and streaming decompression limits.
pub fn validate_zip_archive(bytes: &[u8]) -> Result<ZipSummary, DocumentPreviewError> {
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(map_zip_error)?;
    let entry_count = archive.len();
    if entry_count > MAX_OOXML_ENTRIES {
        return Err(DocumentPreviewError::ZipBomb(format!(
            "archive contains {entry_count} entries (limit {MAX_OOXML_ENTRIES})"
        )));
    }

    let mut total_bytes: u64 = 0;
    let mut scratch = vec![0u8; 32 * 1024];

    for idx in 0..entry_count {
        let entry = archive.by_index(idx).map_err(map_zip_error)?;
        let entry_name = validate_entry_name(&entry)?;

        if entry.size() > MAX_OOXML_ENTRY_BYTES as u64 {
            return Err(DocumentPreviewError::ZipBomb(format!(
                "entry '{entry_name}' declared size {} exceeds limit {MAX_OOXML_ENTRY_BYTES}",
                entry.size()
            )));
        }

        let mut limited = entry.take((MAX_OOXML_ENTRY_BYTES + 1) as u64);
        let mut entry_read: usize = 0;
        loop {
            let n = limited.read(&mut scratch).map_err(|e| {
                DocumentPreviewError::InvalidZip(format!("failed decompressing entry: {e}"))
            })?;
            if n == 0 {
                break;
            }
            entry_read = entry_read.saturating_add(n);
            if entry_read > MAX_OOXML_ENTRY_BYTES {
                return Err(DocumentPreviewError::ZipBomb(format!(
                    "decompressed entry exceeds {MAX_OOXML_ENTRY_BYTES} byte limit"
                )));
            }
            total_bytes = total_bytes.saturating_add(n as u64);
            if total_bytes > MAX_OOXML_TOTAL_BYTES as u64 {
                return Err(DocumentPreviewError::ZipBomb(format!(
                    "cumulative decompressed bytes exceed {MAX_OOXML_TOTAL_BYTES} byte limit"
                )));
            }
        }
    }

    Ok(ZipSummary {
        entry_count,
        total_uncompressed_bytes: total_bytes,
    })
}

/// Validate a ZIP archive first, then extract a single named entry up to `MAX_OOXML_ENTRY_BYTES`.
pub fn read_zip_entry_bounded(
    bytes: &[u8],
    entry_name: &str,
) -> Result<Vec<u8>, DocumentPreviewError> {
    validate_zip_archive(bytes)?;
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(map_zip_error)?;
    let entry = archive.by_name(entry_name).map_err(|err| match err {
        ZipError::FileNotFound => {
            DocumentPreviewError::Parse(format!("missing archive entry '{entry_name}'"))
        }
        other => map_zip_error(other),
    })?;
    validate_entry_name(&entry)?;

    let cap = entry
        .size()
        .min(MAX_OOXML_ENTRY_BYTES as u64)
        .try_into()
        .unwrap_or(0);
    let mut out = Vec::with_capacity(cap);
    let mut limited = entry.take((MAX_OOXML_ENTRY_BYTES + 1) as u64);
    limited.read_to_end(&mut out).map_err(|e| {
        DocumentPreviewError::InvalidZip(format!("failed reading '{entry_name}': {e}"))
    })?;
    if out.len() > MAX_OOXML_ENTRY_BYTES {
        return Err(DocumentPreviewError::ZipBomb(format!(
            "entry '{entry_name}' exceeds {MAX_OOXML_ENTRY_BYTES} byte limit"
        )));
    }
    Ok(out)
}

fn validate_entry_name<R: Read>(
    entry: &zip::read::ZipFile<'_, R>,
) -> Result<String, DocumentPreviewError> {
    if entry.name_raw().contains(&0) {
        return Err(DocumentPreviewError::ZipBomb(
            "archive entry name contains NUL byte".into(),
        ));
    }
    let name = entry.name().map_err(map_zip_error)?;
    if name.starts_with('/') || name.starts_with('\\') || name.contains('\\') {
        return Err(DocumentPreviewError::ZipBomb(format!(
            "unsafe archive entry path '{name}'"
        )));
    }
    for seg in name.split('/') {
        if seg == ".." {
            return Err(DocumentPreviewError::ZipBomb(format!(
                "path traversal detected in archive entry '{name}'"
            )));
        }
        if seg.contains(':') || is_windows_reserved_segment(seg) {
            return Err(DocumentPreviewError::ZipBomb(format!(
                "unsafe or Windows reserved name '{seg}' in archive entry '{name}'"
            )));
        }
    }
    if entry.enclosed_name().is_none() {
        return Err(DocumentPreviewError::ZipBomb(format!(
            "path traversal detected in archive entry '{name}'"
        )));
    }
    Ok(name.into_owned())
}

fn is_windows_reserved_segment(seg: &str) -> bool {
    let trimmed = seg.trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        return false;
    }
    let stem = trimmed.split('.').next().unwrap_or(trimmed);
    let upper = stem.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "CONIN$"
            | "CONOUT$"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn validate_safe_extract_rel_path<R: Read>(
    entry: &zip::read::ZipFile<'_, R>,
) -> Result<PathBuf, String> {
    if entry.name_raw().contains(&0) {
        return Err("archive entry name contains NUL byte".into());
    }
    let name = entry
        .name()
        .map_err(|e| format!("invalid archive entry name: {e}"))?;
    if entry.is_symlink() {
        return Err(format!("refusing symlink entry '{name}' in archive"));
    }
    if let Some(mode) = entry.unix_mode() {
        let file_type = mode & 0o170_000;
        if file_type == 0o120_000 {
            return Err(format!("refusing symlink entry '{name}' in archive"));
        }
        if file_type != 0 && file_type != 0o100_000 && file_type != 0o040_000 {
            return Err(format!(
                "refusing special file entry '{name}' (mode {mode:#o})"
            ));
        }
    }
    if name.is_empty() || name.starts_with('/') || name.starts_with('\\') || name.contains('\\') {
        return Err(format!("unsafe archive entry path '{name}'"));
    }
    let bytes = name.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(format!("drive prefix rejected in archive entry '{name}'"));
    }
    for seg in name.split('/') {
        if seg == ".." {
            return Err(format!("path traversal detected in archive entry '{name}'"));
        }
        if seg.contains(':') || is_windows_reserved_segment(seg) {
            return Err(format!(
                "unsafe or Windows reserved name '{seg}' in archive entry '{name}'"
            ));
        }
    }
    let rel = entry
        .enclosed_name()
        .ok_or_else(|| format!("path traversal detected in archive entry '{name}'"))?;
    let mut clean = PathBuf::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(part) => {
                let s = part
                    .to_str()
                    .ok_or_else(|| format!("non-UTF-8 archive entry '{name}'"))?;
                if s.contains(':') || is_windows_reserved_segment(s) {
                    return Err(format!(
                        "unsafe or Windows reserved name '{s}' in archive entry '{name}'"
                    ));
                }
                clean.push(part);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(format!("unsafe path component in archive entry '{name}'"));
            }
        }
    }
    if clean.as_os_str().is_empty() && !entry.is_dir() {
        return Err(format!("empty archive entry path '{name}'"));
    }
    Ok(clean)
}

fn ensure_no_symlink_inside(root: &Path, rel: &Path) -> Result<(), String> {
    let mut cur = root.to_path_buf();
    for comp in rel.components() {
        cur.push(comp);
        if let Ok(md) = fs::symlink_metadata(&cur)
            && md.file_type().is_symlink()
        {
            return Err(format!(
                "refusing to traverse or overwrite symlink '{}'",
                cur.display()
            ));
        }
    }
    Ok(())
}

/// Safely extract a ZIP archive byte slice into `dest_dir` while enforcing entry count,
/// per-entry/total byte caps, compression-ratio zip-bomb guards, symlink/traversal checks,
/// and Windows reserved filename rejection.
pub fn zip_extract_safe(
    archive_bytes: &[u8],
    dest_dir: &Path,
    limits: ZipExtractLimits,
) -> Result<Vec<PathBuf>, String> {
    zip_extract_reader_safe(Cursor::new(archive_bytes), dest_dir, limits)
}

/// Stream-safe variant of [`zip_extract_safe`] accepting any seekable reader (e.g. `File`).
pub fn zip_extract_reader_safe<R: Read + Seek>(
    reader: R,
    dest_dir: &Path,
    limits: ZipExtractLimits,
) -> Result<Vec<PathBuf>, String> {
    let limits = limits.effective();
    let mut archive = ZipArchive::new(reader).map_err(|e| format!("invalid zip archive: {e}"))?;
    let entry_count = archive.len();
    if entry_count > limits.max_entries {
        return Err(format!(
            "archive contains {entry_count} entries (limit {})",
            limits.max_entries
        ));
    }

    fs::create_dir_all(dest_dir)
        .map_err(|e| format!("create extraction dir {}: {e}", dest_dir.display()))?;
    if let Ok(md) = fs::symlink_metadata(dest_dir)
        && md.file_type().is_symlink()
    {
        return Err(format!(
            "refusing symlink extraction root {}",
            dest_dir.display()
        ));
    }

    let mut extracted = Vec::new();
    let mut total_bytes: u64 = 0;
    let mut scratch = vec![0u8; 32 * 1024];

    for idx in 0..entry_count {
        let mut entry = archive
            .by_index(idx)
            .map_err(|e| format!("read archive entry #{idx}: {e}"))?;
        let rel_path = validate_safe_extract_rel_path(&entry)?;

        if entry.is_dir() {
            if !rel_path.as_os_str().is_empty() {
                ensure_no_symlink_inside(dest_dir, &rel_path)?;
                let dir_target = dest_dir.join(&rel_path);
                fs::create_dir_all(&dir_target)
                    .map_err(|e| format!("create dir {}: {e}", dir_target.display()))?;
            }
            continue;
        }

        let declared_size = entry.size();
        let compressed_size = entry.compressed_size();
        if declared_size > limits.max_entry_bytes {
            return Err(format!(
                "entry '{}' declared size {} exceeds limit {}",
                rel_path.display(),
                declared_size,
                limits.max_entry_bytes
            ));
        }
        if compressed_size > 0
            && declared_size > 1024
            && declared_size > compressed_size.saturating_mul(limits.max_compression_ratio)
        {
            return Err(format!(
                "entry '{}' exceeds max compression ratio {}:1",
                rel_path.display(),
                limits.max_compression_ratio
            ));
        }

        ensure_no_symlink_inside(dest_dir, &rel_path)?;
        let out_path = dest_dir.join(&rel_path);
        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create parent dir {}: {e}", parent.display()))?;
        }
        ensure_no_symlink_inside(dest_dir, &rel_path)?;

        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let mut out_file = opts
            .open(&out_path)
            .map_err(|e| format!("create extracted file {}: {e}", out_path.display()))?;

        let mut entry_bytes: u64 = 0;
        let write_res: Result<(), String> = (|| {
            use std::io::Write as _;
            loop {
                let n = entry
                    .read(&mut scratch)
                    .map_err(|e| format!("decompress '{}': {e}", rel_path.display()))?;
                if n == 0 {
                    break;
                }
                entry_bytes = entry_bytes.saturating_add(n as u64);
                if entry_bytes > limits.max_entry_bytes {
                    return Err(format!(
                        "entry '{}' exceeds max size {}",
                        rel_path.display(),
                        limits.max_entry_bytes
                    ));
                }
                if compressed_size > 0
                    && entry_bytes > 1024
                    && entry_bytes > compressed_size.saturating_mul(limits.max_compression_ratio)
                {
                    return Err(format!(
                        "entry '{}' exceeds max compression ratio {}:1",
                        rel_path.display(),
                        limits.max_compression_ratio
                    ));
                }
                total_bytes = total_bytes.saturating_add(n as u64);
                if total_bytes > limits.max_total_bytes {
                    return Err(format!(
                        "archive total bytes exceed limit {}",
                        limits.max_total_bytes
                    ));
                }
                out_file
                    .write_all(&scratch[..n])
                    .map_err(|e| format!("write {}: {e}", out_path.display()))?;
            }
            out_file
                .flush()
                .map_err(|e| format!("flush {}: {e}", out_path.display()))?;
            Ok(())
        })();

        if let Err(err) = write_res {
            drop(out_file);
            let _ = fs::remove_file(&out_path);
            return Err(err);
        }
        extracted.push(out_path);
    }

    Ok(extracted)
}

fn map_zip_error(err: ZipError) -> DocumentPreviewError {
    match err {
        ZipError::InvalidPassword => {
            DocumentPreviewError::EncryptedOrUnsupported("password-protected archive".into())
        }
        ZipError::UnsupportedArchive(msg) if msg == ZipError::PASSWORD_REQUIRED => {
            DocumentPreviewError::EncryptedOrUnsupported("password-protected archive".into())
        }
        ZipError::UnsupportedArchive(msg) => {
            DocumentPreviewError::EncryptedOrUnsupported(msg.to_string())
        }
        ZipError::CompressionMethodNotSupported(id) => {
            DocumentPreviewError::EncryptedOrUnsupported(format!(
                "unsupported compression method {id}"
            ))
        }
        other => DocumentPreviewError::InvalidZip(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use super::*;
    use zip::CompressionMethod;
    use zip::write::SimpleFileOptions;

    fn build_zip(entries: &[(&str, &[u8], CompressionMethod)]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            for (name, data, method) in entries {
                let opts = SimpleFileOptions::default().compression_method(*method);
                writer.start_file(*name, opts).unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn accepts_valid_zip_and_reads_entry() {
        let bytes = build_zip(&[
            ("word/document.xml", b"<doc/>", CompressionMethod::Deflated),
            ("docProps/core.xml", b"<core/>", CompressionMethod::Stored),
        ]);
        let summary = validate_zip_archive(&bytes).unwrap();
        assert_eq!(summary.entry_count, 2);
        assert_eq!(summary.total_uncompressed_bytes, 13);

        let content = read_zip_entry_bounded(&bytes, "word/document.xml").unwrap();
        assert_eq!(content, b"<doc/>");
    }

    #[test]
    fn rejects_excessive_entry_count() {
        let mut owned_names = Vec::with_capacity(MAX_OOXML_ENTRIES + 1);
        for i in 0..=MAX_OOXML_ENTRIES {
            owned_names.push(format!("e{i}.txt"));
        }
        let entries: Vec<(&str, &[u8], CompressionMethod)> = owned_names
            .iter()
            .map(|n| (n.as_str(), b"a".as_slice(), CompressionMethod::Stored))
            .collect();
        let bytes = build_zip(&entries);
        let err = validate_zip_archive(&bytes).unwrap_err();
        assert!(matches!(err, DocumentPreviewError::ZipBomb(_)));
    }

    #[test]
    fn rejects_path_traversal_and_backslashes() {
        for bad_name in ["../evil.xml", "/etc/passwd", "word\\..\\evil.xml"] {
            let bytes = build_zip(&[(bad_name, b"x", CompressionMethod::Stored)]);
            let err = validate_zip_archive(&bytes).unwrap_err();
            assert!(
                matches!(err, DocumentPreviewError::ZipBomb(_)),
                "expected ZipBomb for {bad_name}, got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_deflate_entry_zip_bomb() {
        let payload = vec![b'A'; MAX_OOXML_ENTRY_BYTES + 4096];
        let bytes = build_zip(&[("big.xml", &payload, CompressionMethod::Deflated)]);
        let err = validate_zip_archive(&bytes).unwrap_err();
        assert!(matches!(err, DocumentPreviewError::ZipBomb(_)));
    }

    #[test]
    fn rejects_cumulative_total_zip_bomb() {
        let chunk = vec![b'B'; 12 * 1024 * 1024];
        let bytes = build_zip(&[
            ("a.xml", &chunk, CompressionMethod::Deflated),
            ("b.xml", &chunk, CompressionMethod::Deflated),
            ("c.xml", &chunk, CompressionMethod::Deflated),
        ]);
        let err = validate_zip_archive(&bytes).unwrap_err();
        assert!(matches!(err, DocumentPreviewError::ZipBomb(_)));
    }

    #[test]
    fn read_zip_entry_bounded_reports_missing_entry_and_blocks_bombs() {
        let valid = build_zip(&[("word/document.xml", b"<doc/>", CompressionMethod::Deflated)]);
        let missing = read_zip_entry_bounded(&valid, "word/missing.xml").unwrap_err();
        assert!(matches!(missing, DocumentPreviewError::Parse(_)));

        let bomb_payload = vec![b'Z'; MAX_OOXML_ENTRY_BYTES + 1024];
        let bomb = build_zip(&[(
            "word/document.xml",
            &bomb_payload,
            CompressionMethod::Deflated,
        )]);
        let err = read_zip_entry_bounded(&bomb, "word/document.xml").unwrap_err();
        assert!(matches!(err, DocumentPreviewError::ZipBomb(_)));
    }

    fn temp_extract_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "zaly-zip-safe-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn zip_extract_safe_extracts_valid_files_and_cleans_up() {
        let dir = temp_extract_dir("ok");
        let bytes = build_zip(&[
            (
                "docs/readme.txt",
                b"hello zaly",
                CompressionMethod::Deflated,
            ),
            ("empty.bin", b"", CompressionMethod::Stored),
        ]);
        let files = zip_extract_safe(&bytes, &dir, ZipExtractLimits::default()).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(
            fs::read(dir.join("docs/readme.txt")).unwrap(),
            b"hello zaly"
        );
        assert_eq!(fs::read(dir.join("empty.bin")).unwrap(), b"");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_extract_safe_rejects_symlinks_traversal_and_reserved_names() {
        let dir = temp_extract_dir("bad");

        // Symlink via ZipWriter::add_symlink (sets Unix S_IFLNK 0o120000)
        let mut cur = Cursor::new(Vec::new());
        {
            let mut w = zip::ZipWriter::new(&mut cur);
            w.add_symlink("link", "/etc/passwd", SimpleFileOptions::default())
                .unwrap();
            w.finish().unwrap();
        }
        let err =
            zip_extract_safe(&cur.into_inner(), &dir, ZipExtractLimits::default()).unwrap_err();
        assert!(err.contains("symlink"), "unexpected error: {err}");

        // Path traversal & drive prefix
        for bad in ["../escape.txt", "sub/../../escape.txt", "C:drive.txt"] {
            let bytes = build_zip(&[(bad, b"x", CompressionMethod::Stored)]);
            let err = zip_extract_safe(&bytes, &dir, ZipExtractLimits::default()).unwrap_err();
            assert!(!err.is_empty(), "expected rejection for {bad}");
        }

        // Windows reserved names
        for reserved in [
            "CON",
            "sub/NUL.txt",
            "com1.log",
            "LPT9",
            "CONIN$",
            "CONOUT$",
            "sub/conin$.txt",
            "conout$.log",
        ] {
            let bytes = build_zip(&[(reserved, b"x", CompressionMethod::Stored)]);
            let err = zip_extract_safe(&bytes, &dir, ZipExtractLimits::default()).unwrap_err();
            assert!(
                err.contains("reserved"),
                "expected reserved rejection for {reserved}, got: {err}"
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_extract_safe_rejects_zip_bombs_by_entries_size_and_ratio() {
        let dir = temp_extract_dir("bomb");

        // Entry count limit
        let bytes = build_zip(&[
            ("1.txt", b"a", CompressionMethod::Stored),
            ("2.txt", b"b", CompressionMethod::Stored),
            ("3.txt", b"c", CompressionMethod::Stored),
        ]);
        let err = zip_extract_safe(
            &bytes,
            &dir,
            ZipExtractLimits {
                max_entries: 2,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("entries"), "unexpected error: {err}");

        // Entry size limit
        let big = vec![b'X'; 4096];
        let bytes_big = build_zip(&[("big.bin", &big, CompressionMethod::Stored)]);
        let err = zip_extract_safe(
            &bytes_big,
            &dir,
            ZipExtractLimits {
                max_entry_bytes: 1024,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(err.contains("exceeds"), "unexpected error: {err}");

        // High compression ratio bomb (>100:1)
        let zeros = vec![0u8; 256 * 1024];
        let bomb = build_zip(&[("zeros.bin", &zeros, CompressionMethod::Deflated)]);
        let err = zip_extract_safe(&bomb, &dir, ZipExtractLimits::default()).unwrap_err();
        assert!(err.contains("ratio"), "unexpected error: {err}");

        let _ = fs::remove_dir_all(&dir);
    }
}
