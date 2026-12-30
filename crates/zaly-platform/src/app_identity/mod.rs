//! Desktop shell app identity: `.desktop` entry and hicolor icon installer.

#[cfg(target_os = "linux")]
mod linux;

use std::io;
use std::path::{Path, PathBuf};

/// Matches `DESKTOP_ID` in `dock_badge` — the desktop id used by Unity LauncherEntry.
pub const APP_ID: &str = "zaly";
/// Marker line identifying files managed by this module (safe to overwrite).
pub const MANAGED_MARKER: &str = "# Managed by Zaly";
/// Icon size installed into hicolor (scales up cleanly and downscales accurately on GNOME/KDE).
pub const ICON_SIZE: u32 = 256;
/// Env var to disable identity installation.
pub const OPT_OUT_ENV: &str = "ZALY_NO_DESKTOP_INSTALL";

/// XDG data dir from env — purely for testing. `XDG_DATA_HOME` must be absolute
/// to count (XDG spec); missing/fallback -> `$HOME/.local/share`; no HOME -> `None`.
pub fn data_dir_from(xdg: Option<&str>, home: Option<&str>) -> Option<PathBuf> {
    if let Some(x) = xdg.filter(|s| !s.trim().is_empty()) {
        let p = PathBuf::from(x);
        if p.is_absolute() || x.starts_with('/') {
            return Some(p);
        }
    }
    home.filter(|s| !s.trim().is_empty())
        .map(|h| PathBuf::from(h).join(".local/share"))
}

/// Icon + desktop entry paths under `data_dir`: `(hicolor png, applications desktop)`.
pub fn identity_paths(data_dir: &Path) -> (PathBuf, PathBuf) {
    let size = format!("{ICON_SIZE}x{ICON_SIZE}");
    let icon = data_dir
        .join("icons/hicolor")
        .join(&size)
        .join("apps")
        .join(format!("{APP_ID}.png"));
    let entry = data_dir
        .join("applications")
        .join(format!("{APP_ID}.desktop"));
    (icon, entry)
}

/// Quote and escape `Exec=` per XDG Desktop Entry spec (escape `"`, `\`, `` ` ``, `$`
/// inside double-quoted strings, and strip control chars `\r`/`\n`/`\0`).
pub fn quote_exec(exe: &str) -> String {
    let clean: String = exe
        .chars()
        .filter(|&c| c != '\r' && c != '\n' && c != '\0')
        .collect();
    let needs_quote = clean.is_empty()
        || clean.chars().any(|c| {
            c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\''
                        | '\\'
                        | '$'
                        | '`'
                        | ';'
                        | '>'
                        | '<'
                        | '~'
                        | '|'
                        | '&'
                        | '*'
                        | '?'
                        | '#'
                        | '('
                        | ')'
                )
        });
    if !needs_quote {
        return clean;
    }
    let mut out = String::with_capacity(clean.len() + 2);
    out.push('"');
    for c in clean.chars() {
        if matches!(c, '"' | '\\' | '`' | '$') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    out
}

/// Desktop entry contents. `StartupWMClass` + id match the binary name
/// (`zaly`) so X11 `WM_CLASS` / Wayland `app_id` (GPUI) match immediately.
pub fn desktop_entry(exe: &str) -> String {
    format!(
        "{MANAGED_MARKER} — rewritten on launch; delete this file to disable.\n\
[Desktop Entry]\n\
Type=Application\n\
Name=Zaly\n\
GenericName=Zalo Client\n\
Comment=Messaging & calling desktop client (Zaly — Muối)\n\
Exec={}\n\
Icon={APP_ID}\n\
Terminal=false\n\
Categories=Network;InstantMessaging;\n\
StartupWMClass={APP_ID}\n\
StartupNotify=true\n",
        quote_exec(exe)
    )
}

/// Install identity into `data_dir`. Decode/write I/O errors only return `Err` — caller logs,
/// app must keep running (only badge is lost, never block the shell).
pub fn install_into(data_dir: &Path, exe: &str, icon_png: &[u8]) -> io::Result<()> {
    let (icon_path, entry_path) = identity_paths(data_dir);

    // 1) Hicolor icon — write only if absent (do not overwrite user-customized icons).
    if !icon_path.exists() {
        let resized = resize_png(icon_png, ICON_SIZE)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
        if let Some(parent) = icon_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&icon_path, resized)?;
    }

    // 2) Desktop entry — missing -> write; marker present (our file) -> rewrite to
    //    update Exec; no marker -> preserve (do not overwrite third-party files).
    let existing = std::fs::read_to_string(&entry_path).ok();
    let needs_write = match existing.as_deref() {
        None => true,
        Some(s) => s.starts_with(MANAGED_MARKER) && s != desktop_entry(exe),
    };
    if needs_write {
        if let Some(parent) = entry_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&entry_path, desktop_entry(exe))?;
    }
    Ok(())
}

/// Decode PNG + square resize (Triangle) -> PNG bytes.
pub(crate) fn resize_png(png: &[u8], size: u32) -> Result<Vec<u8>, image::ImageError> {
    let img = image::load_from_memory(png)?;
    let out = image::imageops::resize(
        &img.to_rgba8(),
        size,
        size,
        image::imageops::FilterType::Triangle,
    );
    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(out).write_to(&mut buf, image::ImageFormat::Png)?;
    Ok(buf.into_inner())
}

/// Best-effort identity installation on startup (Linux XDG only).
/// Respects `no_desktop_install` (populated from `ZalyAppConfig` / `ZALY_NO_DESKTOP_INSTALL`).
pub fn ensure_installed(no_desktop_install: bool) {
    #[cfg(target_os = "linux")]
    linux::ensure_installed(no_desktop_install);
    #[cfg(not(target_os = "linux"))]
    let _ = no_desktop_install;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "zaly-appicon-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn data_dir_respects_xdg_and_home() {
        assert_eq!(
            data_dir_from(Some("/opt/data"), Some("/home/u")),
            Some(PathBuf::from("/opt/data"))
        );
        assert_eq!(
            data_dir_from(Some("relative"), Some("/home/u")),
            Some(PathBuf::from("/home/u/.local/share"))
        );
        assert_eq!(
            data_dir_from(Some("   "), Some("/home/u")),
            Some(PathBuf::from("/home/u/.local/share"))
        );
        assert_eq!(data_dir_from(None, None), None);
        assert_eq!(
            data_dir_from(Some("/opt/data"), None),
            Some(PathBuf::from("/opt/data"))
        );
    }

    #[test]
    fn identity_paths_use_app_id() {
        let base = PathBuf::from("/xdg");
        let (icon, entry) = identity_paths(&base);
        assert_eq!(
            icon,
            PathBuf::from("/xdg/icons/hicolor/256x256/apps/zaly.png")
        );
        assert_eq!(entry, PathBuf::from("/xdg/applications/zaly.desktop"));
    }

    #[test]
    fn icon_resizes_to_hicolor_size() {
        let bytes = resize_png(zaly_assets::branding::LOGO_PNG, ICON_SIZE).unwrap();
        assert!(bytes.len() > 32);
        let img = image::load_from_memory(&bytes).unwrap();
        assert_eq!((img.width(), img.height()), (ICON_SIZE, ICON_SIZE));
        assert!(img.to_rgba8().pixels().any(|p| p.0[3] > 0));
    }

    #[test]
    fn desktop_entry_declares_identity() {
        let text = desktop_entry("/usr/local/bin/zaly");
        assert!(
            text.starts_with(MANAGED_MARKER),
            "marker must be on first line"
        );
        assert!(text.contains("[Desktop Entry]"));
        assert!(text.contains("Exec=/usr/local/bin/zaly"));
        assert!(text.contains("Icon=zaly"));
        assert!(text.contains("StartupWMClass=zaly"));
        assert!(text.contains("Type=Application"));
        assert!(text.contains("Terminal=false"));
    }

    #[test]
    fn exec_with_spaces_is_quoted() {
        assert_eq!(quote_exec("/opt/my app/zaly"), "\"/opt/my app/zaly\"");
        assert_eq!(quote_exec("/plain/path"), "/plain/path");
        assert_eq!(quote_exec(""), "\"\"");
        assert_eq!(
            quote_exec("/opt/a\"b$c`d\\e/zaly\nName=Evil"),
            "\"/opt/a\\\"b\\$c\\`d\\\\e/zalyName=Evil\""
        );
    }

    #[test]
    fn install_creates_both_files_idempotent() {
        let dir = temp_dir("fresh");
        let png = zaly_assets::branding::LOGO_PNG;
        install_into(&dir, "/bin/zaly", png).unwrap();
        let (icon, entry) = identity_paths(&dir);
        assert!(icon.exists());
        assert!(entry.exists());
        let first = std::fs::read_to_string(&entry).unwrap();
        assert_eq!(first, desktop_entry("/bin/zaly"));

        install_into(&dir, "/bin/zaly", png).unwrap();
        assert_eq!(std::fs::read_to_string(&entry).unwrap(), first);

        install_into(&dir, "/new/place/zaly", png).unwrap();
        let second = std::fs::read_to_string(&entry).unwrap();
        assert!(second.contains("Exec=/new/place/zaly"));
        assert!(second.starts_with(MANAGED_MARKER));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn install_respects_unmanaged_entry() {
        let dir = temp_dir("unmanaged");
        let (_, entry) = identity_paths(&dir);
        std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
        std::fs::write(&entry, "[Desktop Entry]\nName=Custom\n").unwrap();
        install_into(&dir, "/bin/zaly", zaly_assets::branding::LOGO_PNG).unwrap();
        assert_eq!(
            std::fs::read_to_string(&entry).unwrap(),
            "[Desktop Entry]\nName=Custom\n"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn install_respects_existing_icon() {
        let dir = temp_dir("iconkeep");
        let (icon, _) = identity_paths(&dir);
        std::fs::create_dir_all(icon.parent().unwrap()).unwrap();
        std::fs::write(&icon, b"user icon bytes").unwrap();
        install_into(&dir, "/bin/zaly", zaly_assets::branding::LOGO_PNG).unwrap();
        assert_eq!(std::fs::read(&icon).unwrap(), b"user icon bytes");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
