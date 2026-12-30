//! Native file/folder dialogs, safe local file/folder opening, and OS shell reveal utilities.

use std::path::{Path, PathBuf};

use crate::runtime::spawn_bg;

pub async fn pick_folder_native(title: &str, initial_dir: Option<&Path>) -> Option<String> {
    let mut dlg = rfd::AsyncFileDialog::new().set_title(title);
    if let Some(dir) = initial_dir.filter(|d| d.is_dir()) {
        dlg = dlg.set_directory(dir);
    }
    dlg.pick_folder()
        .await
        .map(|h| h.path().to_string_lossy().into_owned())
}

fn is_bidi_or_control(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
        )
}

/// Sanitize a suggested filename for native OS Save As dialogs (strips paths, `..`, controls, BiDi).
pub fn sanitize_dialog_filename(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|&c| !is_bidi_or_control(c) && !matches!(c, '/' | '\\' | '\0'))
        .collect();
    let trimmed = cleaned.trim_matches(|c: char| c.is_whitespace() || c == '.');
    if trimmed.is_empty() || trimmed.contains("..") {
        return "download.bin".to_string();
    }
    let safe = zalo_engine::media::sanitize_download_name(trimmed, "");
    if safe.is_empty() {
        "download.bin".to_string()
    } else {
        safe
    }
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn ensure_dialog_extension(chosen: PathBuf, suggested_name: &str) -> PathBuf {
    if chosen.extension().is_some() {
        return chosen;
    }
    let clean_suggested = sanitize_dialog_filename(suggested_name);
    let Some(ext) = Path::new(&clean_suggested)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::trim)
        .filter(|e| !e.is_empty() && !e.contains(['/', '\\', '.']))
    else {
        return chosen;
    };
    let Some(file_name) = chosen.file_name().and_then(|n| n.to_str()) else {
        return chosen;
    };
    let trimmed = file_name.trim_end_matches('.');
    if trimmed.is_empty() {
        return chosen;
    }
    chosen.with_file_name(format!("{trimmed}.{ext}"))
}

pub async fn save_file_dialog_native(
    title: &str,
    initial_dir: &Path,
    suggested_name: &str,
) -> Option<PathBuf> {
    let _ = std::fs::create_dir_all(initial_dir);
    let safe_name = sanitize_dialog_filename(suggested_name);
    let mut dlg = rfd::AsyncFileDialog::new()
        .set_title(title)
        .set_file_name(&safe_name);
    if initial_dir.is_dir() {
        dlg = dlg.set_directory(initial_dir);
    }
    let chosen = dlg.save_file().await.map(|h| h.path().to_path_buf())?;
    #[cfg(target_os = "windows")]
    {
        Some(ensure_dialog_extension(chosen, &safe_name))
    }
    #[cfg(not(target_os = "windows"))]
    {
        Some(chosen)
    }
}

pub fn open_external(url: &str) {
    let u = url.trim().to_string();
    let low = u.to_ascii_lowercase();
    if !low.starts_with("http://") && !low.starts_with("https://") {
        return;
    }
    spawn_bg(async move {
        let _ = tokio::task::spawn_blocking(move || open::that_detached(&u)).await;
    });
}

/// Return `true` when `path` carries an executable, script, shortcut, installer, or bundle
/// extension that must never be auto-launched via the OS shell handler.
pub fn is_dangerous_executable_ext(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.trim().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "exe"
            | "bat"
            | "cmd"
            | "com"
            | "msi"
            | "msp"
            | "scr"
            | "pif"
            | "vbs"
            | "vbe"
            | "js"
            | "jse"
            | "wsf"
            | "wsh"
            | "ps1"
            | "psm1"
            | "psd1"
            | "hta"
            | "lnk"
            | "url"
            | "reg"
            | "inf"
            | "cpl"
            | "msc"
            | "jar"
            | "jnlp"
            | "appimage"
            | "desktop"
            | "sh"
            | "bash"
            | "zsh"
            | "csh"
            | "ksh"
            | "command"
            | "tool"
            | "app"
            | "dmg"
            | "pkg"
            | "deb"
            | "rpm"
            | "py"
            | "pyw"
            | "pl"
            | "rb"
            | "php"
            | "dll"
            | "so"
            | "dylib"
            | "elf"
            | "bin"
            | "run"
            | "out"
            | "iso"
            | "img"
            | "vhd"
            | "vhdx"
            | "chm"
            | "scf"
            | "gadget"
            | "action"
            | "workflow"
            | "applescript"
            | "scpt"
            | "html"
            | "htm"
            | "xhtml"
            | "svg"
            | "mht"
            | "mhtml"
    )
}

/// Return `true` only when `path` is an existing regular file and not a symbolic link.
pub fn is_regular_non_symlink_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|md| !md.file_type().is_symlink() && md.is_file())
}

fn is_safe_local_fs_path(p: &str) -> bool {
    !(p.is_empty()
        || p.contains("://")
        || p.starts_with("\\\\")
        || p.starts_with("//")
        || p.contains('\0'))
}

/// Safely open a verified local regular file. Rejects URI schemes and UNC paths, and redirects
/// executable/script/shortcut/active-content files to `reveal_in_folder` instead of executing them.
pub fn open_local(path: &str) {
    let p = path.trim().to_string();
    if !is_safe_local_fs_path(&p) {
        return;
    }
    spawn_bg(async move {
        let _ = tokio::task::spawn_blocking(move || {
            let pb = Path::new(&p);
            let Ok(canonical) = std::fs::canonicalize(pb) else {
                return;
            };
            if !canonical.is_file() {
                return;
            }
            if is_dangerous_executable_ext(&canonical) {
                reveal_in_folder_blocking(&canonical);
                return;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                if let Ok(meta) = std::fs::metadata(&canonical)
                    && (meta.permissions().mode() & 0o111) != 0
                    && canonical.extension().is_none()
                {
                    reveal_in_folder_blocking(&canonical);
                    return;
                }
            }
            let _ = open::that_detached(&canonical);
        })
        .await;
    });
}

/// Safely ensure a local directory exists and open it in the OS file manager off the UI thread.
/// Rejects URI schemes, UNC paths, NUL bytes, and symlinked targets.
pub fn open_or_create_local_dir(path: &str) {
    let p = path.trim().to_string();
    if !is_safe_local_fs_path(&p) {
        return;
    }
    spawn_bg(async move {
        let _ = tokio::task::spawn_blocking(move || {
            let pb = Path::new(&p);
            if let Ok(md) = std::fs::symlink_metadata(pb)
                && (md.file_type().is_symlink() || !md.is_dir())
            {
                return;
            }
            if std::fs::create_dir_all(pb).is_err() {
                return;
            }
            let Ok(canonical) = std::fs::canonicalize(pb) else {
                return;
            };
            if !canonical.is_dir() {
                return;
            }
            let _ = open::that_detached(&canonical);
        })
        .await;
    });
}

#[cfg(target_os = "linux")]
fn percent_encode_file_uri(abs: &Path) -> String {
    use std::os::unix::ffi::OsStrExt as _;
    let mut out = String::from("file://");
    for &b in abs.as_os_str().as_bytes() {
        let keep = b.is_ascii_alphanumeric() || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~');
        if keep {
            out.push(b as char);
        } else {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "%{b:02X}");
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn linux_file_manager_method(is_dir: bool) -> &'static str {
    if is_dir {
        "org.freedesktop.FileManager1.ShowFolders"
    } else {
        "org.freedesktop.FileManager1.ShowItems"
    }
}

fn reveal_fallback_target(pb: &Path) -> PathBuf {
    if pb.is_dir() {
        pb.to_path_buf()
    } else {
        pb.parent()
            .filter(|d| !d.as_os_str().is_empty())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| pb.to_path_buf())
    }
}

fn reveal_in_folder_blocking(pb: &Path) {
    let fallback_target = reveal_fallback_target(pb);
    #[cfg(target_os = "linux")]
    {
        if pb.exists() {
            let is_dir = pb.is_dir();
            let abs = std::fs::canonicalize(pb).unwrap_or_else(|_| pb.to_path_buf());
            let uri = percent_encode_file_uri(&abs);
            let uri_arg = format!("['{uri}']");
            let method = linux_file_manager_method(is_dir);
            let ok = std::process::Command::new("gdbus")
                .args([
                    "call",
                    "--session",
                    "--dest",
                    "org.freedesktop.FileManager1",
                    "--object-path",
                    "/org/freedesktop/FileManager1",
                    "--method",
                    method,
                    &uri_arg,
                    "",
                ])
                .output()
                .is_ok_and(|o| o.status.success());
            if ok {
                return;
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        if pb.is_file() {
            use std::os::windows::process::CommandExt as _;
            let explorer = std::env::var_os("SystemRoot")
                .map(|sr| PathBuf::from(sr).join("System32").join("explorer.exe"))
                .filter(|p| p.is_file())
                .unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32\explorer.exe"));
            let mut cmd = std::process::Command::new(explorer);
            cmd.creation_flags(0x0800_0000).arg("/select,").arg(pb);
            if cmd.spawn().is_ok() {
                return;
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if pb.is_file()
            && std::process::Command::new("open")
                .arg("-R")
                .arg(pb)
                .spawn()
                .is_ok()
        {
            return;
        }
    }
    let _ = open::that_detached(fallback_target);
}

/// Open the containing folder in the system file manager (highlighting the file when supported).
pub fn reveal_in_folder(path: &str) {
    let p = path.trim().to_string();
    if p.is_empty() {
        return;
    }
    spawn_bg(async move {
        let _ = tokio::task::spawn_blocking(move || reveal_in_folder_blocking(Path::new(&p))).await;
    });
}

pub fn is_openable_local(path: &str) -> bool {
    !path.trim().is_empty() && Path::new(path.trim()).exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn percent_encode_file_uri_handles_commas_spaces_and_unicode() {
        let uri = percent_encode_file_uri(Path::new("/tmp/report, #1 (new).pdf"));
        assert!(uri.starts_with("file:///tmp/"));
        assert!(!uri.contains(','));
        assert!(!uri.contains(' '));
        assert!(!uri.contains('#'));
        assert!(uri.contains("%2C"));
        assert!(uri.contains("%20"));
        assert!(uri.contains("%23"));
    }

    #[test]
    fn dangerous_executable_ext_flags_scripts_and_allows_documents() {
        for bad in [
            "/tmp/dropper.exe",
            "/tmp/run.bat",
            "/tmp/setup.ps1",
            "/tmp/evil.desktop",
            "/tmp/payload.sh",
            "/tmp/link.lnk",
            "/tmp/app.jar",
            "/tmp/page.hta",
        ] {
            assert!(
                is_dangerous_executable_ext(Path::new(bad)),
                "expected dangerous: {bad}"
            );
        }
        for safe in ["/tmp/report.pdf", "/tmp/photo.png", "/tmp/notes.txt"] {
            assert!(
                !is_dangerous_executable_ext(Path::new(safe)),
                "expected safe: {safe}"
            );
        }
    }

    #[test]
    fn sanitize_dialog_filename_strips_traversal_controls_and_bidi() {
        let spoofed = "../../evil\u{202E}fdp.exe";
        let clean = sanitize_dialog_filename(spoofed);
        assert!(!clean.contains('/'));
        assert!(!clean.contains('\\'));
        assert!(!clean.contains(".."));
        assert!(!clean.contains('\u{202E}'));
        assert!(clean.ends_with(".exe"));

        assert_eq!(sanitize_dialog_filename("...\0\n"), "download.bin");
    }

    #[test]
    fn ensure_dialog_extension_preserves_missing_ext_and_keeps_explicit_ext() {
        let appended = ensure_dialog_extension(PathBuf::from("/tmp/photo"), "avatar.png");
        assert_eq!(appended, PathBuf::from("/tmp/photo.png"));

        let kept = ensure_dialog_extension(PathBuf::from("/tmp/photo.webp"), "avatar.png");
        assert_eq!(kept, PathBuf::from("/tmp/photo.webp"));

        let no_ext = ensure_dialog_extension(PathBuf::from("/tmp/README"), "README");
        assert_eq!(no_ext, PathBuf::from("/tmp/README"));
    }

    #[test]
    fn safe_local_fs_path_rejects_uris_unc_and_nul() {
        for bad in [
            "",
            "file:///etc/passwd",
            "https://evil.example/dir",
            r"\\server\share\logs",
            "//server/share/logs",
            "/tmp/log\0dir",
        ] {
            assert!(!is_safe_local_fs_path(bad), "must reject: {bad:?}");
        }
        for ok in [
            "/home/alice/.local/share/vn.muoi.zaly",
            r"C:\Users\alice\AppData\Roaming\vn.muoi.zaly",
        ] {
            assert!(is_safe_local_fs_path(ok), "must accept: {ok:?}");
        }
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn linux_file_manager_method_distinguishes_folders_and_files() {
        assert_eq!(
            linux_file_manager_method(true),
            "org.freedesktop.FileManager1.ShowFolders"
        );
        assert_eq!(
            linux_file_manager_method(false),
            "org.freedesktop.FileManager1.ShowItems"
        );
    }
}
