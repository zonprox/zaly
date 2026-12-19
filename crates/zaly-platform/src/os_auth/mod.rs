//! Cross-platform OS user authentication (Windows Logon / CredUI, macOS Touch ID / password,
//! Linux Polkit) for unlocking App Lock.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

const DEFAULT_AUTH_PROMPT: &str = "Authenticate to unlock Zaly";
const MAX_PROMPT_CHARS: usize = 160;

/// Normalize and bound an OS authentication prompt string (strips control characters).
pub(crate) fn sanitize_prompt(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_PROMPT_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        DEFAULT_AUTH_PROMPT.to_string()
    } else {
        trimmed.to_string()
    }
}

/// Returns `true` when native OS authentication (Windows CredUI+LogonUser, Touch ID, or Polkit)
/// is available in the current desktop session.
pub fn is_supported() -> bool {
    #[cfg(target_os = "linux")]
    {
        linux::is_supported()
    }
    #[cfg(target_os = "windows")]
    {
        windows::is_supported()
    }
    #[cfg(target_os = "macos")]
    {
        macos::is_supported()
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        false
    }
}

/// Prompt the current OS user to authenticate natively without blocking the GPUI main thread.
///
/// Returns `Ok(true)` on verification success, `Ok(false)` when canceled/dismissed or rejected
/// by OS credential validation, or `Err(reason)` when the OS authentication service cannot be
/// invoked.
pub async fn authenticate(prompt: &str) -> Result<bool, String> {
    let clean = sanitize_prompt(prompt);
    #[cfg(target_os = "linux")]
    {
        linux::authenticate(&clean).await
    }
    #[cfg(target_os = "windows")]
    {
        windows::authenticate(&clean).await
    }
    #[cfg(target_os = "macos")]
    {
        macos::authenticate(&clean).await
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = clean;
        Err("OS authentication is not supported on this platform".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_prompt_strips_control_chars_and_bounds_length() {
        assert_eq!(sanitize_prompt("   \n\t  "), DEFAULT_AUTH_PROMPT);
        assert_eq!(sanitize_prompt("  Unlock\x00 Zaly\nNow "), "Unlock ZalyNow");
        let long = "A".repeat(300);
        assert_eq!(sanitize_prompt(&long).len(), MAX_PROMPT_CHARS);
    }

    #[test]
    fn is_supported_does_not_panic() {
        let _ = is_supported();
    }

    #[test]
    fn authenticate_future_is_send() {
        fn assert_send<T: Send>(_: T) {}
        assert_send(authenticate("Unlock Zaly"));
    }
}
