//! Linux PolicyKit (`pkexec`) session authentication adapter (100% safe Rust).

use std::path::Path;

use tokio::process::Command;

fn has_pkexec_in_path(path_env: Option<&std::ffi::OsStr>) -> bool {
    let Some(raw) = path_env else {
        return false;
    };
    std::env::split_paths(raw).any(|dir| {
        let candidate = dir.join("pkexec");
        candidate.is_file()
    })
}

pub(crate) fn parse_pkexec_exit_code(code: Option<i32>) -> Result<bool, String> {
    match code {
        Some(0) => Ok(true),
        // 126: dismissed/canceled by user; 127: not authorized / no agent available.
        Some(126) => Ok(false),
        Some(127) => Err("Polkit authentication agent unavailable or authorization failed".into()),
        Some(other) => Err(format!("Polkit authentication failed (exit code {other})")),
        None => Ok(false),
    }
}

pub fn is_supported() -> bool {
    let has_session = std::env::var_os("DISPLAY").is_some()
        || std::env::var_os("WAYLAND_DISPLAY").is_some()
        || std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_some();
    has_session
        && (Path::new("/usr/bin/pkexec").is_file()
            || has_pkexec_in_path(std::env::var_os("PATH").as_deref()))
}

pub async fn authenticate(_prompt: &str) -> Result<bool, String> {
    if !is_supported() {
        return Err("Polkit (`pkexec`) is unavailable in this session".to_string());
    }
    let status = Command::new("pkexec")
        .arg("true")
        .status()
        .await
        .map_err(|e| format!("failed to launch pkexec: {e}"))?;
    parse_pkexec_exit_code(status.code())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkexec_exit_codes_map_cleanly() {
        assert_eq!(parse_pkexec_exit_code(Some(0)), Ok(true));
        assert_eq!(parse_pkexec_exit_code(Some(126)), Ok(false));
        assert_eq!(parse_pkexec_exit_code(None), Ok(false));
        assert!(parse_pkexec_exit_code(Some(127)).is_err());
        assert!(parse_pkexec_exit_code(Some(1)).is_err());
    }
}
