//! Private, bounded debug logging helpers for VoIP diagnostics.
//!
//! Writes only inside the user's private application data directory (`0o700`/`0o600`),
//! refuses symlinks (`create_new` + metadata/inode checks), and enforces a hard size cap
//! instead of writing predictable files to shared temp directories.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

pub(crate) const MAX_VOIP_DEBUG_LOG_BYTES: u64 = 2 * 1024 * 1024;

fn private_logs_dir() -> Option<PathBuf> {
    let data_dir = zalo_domain::paths::default_data_dir().ok()?;
    Some(data_dir.join("logs"))
}

fn ensure_private_dir(dir: &Path) -> Option<()> {
    if let Ok(meta) = fs::symlink_metadata(dir) {
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return None;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
        }
        return Some(());
    }
    if let Some(parent) = dir.parent()
        && !parent.as_os_str().is_empty()
    {
        ensure_private_dir(parent)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder.create(dir).ok()?;
    }
    #[cfg(not(unix))]
    {
        fs::create_dir(dir).ok()?;
    }
    Some(())
}

pub(crate) fn append_private_log(filename: &str, line: &str) {
    let Some(dir) = private_logs_dir() else {
        return;
    };
    append_private_log_in_dir(&dir, filename, line);
}

pub(crate) fn append_private_log_in_dir(dir: &Path, filename: &str, line: &str) {
    if filename.is_empty() || filename.contains('/') || filename.contains('\\') || filename == ".."
    {
        return;
    }
    if ensure_private_dir(dir).is_none() {
        return;
    }
    let path = dir.join(filename);

    let mut file = match fs::symlink_metadata(&path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return;
            }
            if meta.len() >= MAX_VOIP_DEBUG_LOG_BYTES {
                return;
            }
            let mut opts = OpenOptions::new();
            opts.write(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                opts.mode(0o600);
            }
            let Ok(f) = opts.open(&path) else {
                return;
            };
            #[cfg(unix)]
            {
                use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
                let Ok(fmeta) = f.metadata() else {
                    return;
                };
                if fmeta.dev() != meta.dev() || fmeta.ino() != meta.ino() {
                    return;
                }
                if (fmeta.mode() & 0o077) != 0 {
                    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
                }
            }
            f
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut opts = OpenOptions::new();
            opts.write(true).create_new(true).append(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                opts.mode(0o600);
            }
            let Ok(f) = opts.open(&path) else {
                return;
            };
            f
        }
        Err(_) => return,
    };

    if let Ok(meta) = file.metadata()
        && meta.len() < MAX_VOIP_DEBUG_LOG_BYTES
    {
        let sanitized: String = line
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let _ = writeln!(file, "{sanitized}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_log_creates_0600_file_blocks_symlinks_and_caps_size() {
        let root =
            std::env::temp_dir().join(format!("zaly-voip-log-test-{}", rand::random::<u64>()));
        let logs = root.join("logs");

        append_private_log_in_dir(&logs, "relay.log", "hello\nworld");
        let log_path = logs.join("relay.log");
        assert!(log_path.is_file());
        let text = fs::read_to_string(&log_path).unwrap();
        assert_eq!(text, "hello world\n");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let dir_mode = fs::metadata(&logs).unwrap().permissions().mode() & 0o777;
            let file_mode = fs::metadata(&log_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(dir_mode, 0o700);
            assert_eq!(file_mode, 0o600);

            let target = root.join("victim.txt");
            fs::write(&target, "keep").unwrap();
            let sym = logs.join("sym.log");
            std::os::unix::fs::symlink(&target, &sym).unwrap();
            append_private_log_in_dir(&logs, "sym.log", "injected");
            assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
        }

        // Size cap enforcement: prefill above cap and verify no further writes occur.
        let capped = logs.join("capped.log");
        fs::write(&capped, vec![b'x'; MAX_VOIP_DEBUG_LOG_BYTES as usize]).unwrap();
        append_private_log_in_dir(&logs, "capped.log", "extra");
        assert_eq!(
            fs::metadata(&capped).unwrap().len(),
            MAX_VOIP_DEBUG_LOG_BYTES
        );

        let _ = fs::remove_dir_all(&root);
    }
}
