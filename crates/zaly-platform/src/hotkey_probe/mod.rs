//! Lightweight one-shot ShareX-style OS hotkey availability probe (no persistent background daemon).

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use zalo_domain::model::HotkeyAvailability;

/// Parsed modifier bitmask + normalized ASCII/named key for one-shot OS hotkey probing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedHotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub meta: bool,
    pub key: String,
}

pub(crate) fn parse_hotkey(combo: &str) -> Option<ParsedHotkey> {
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut meta = false;
    let mut key = String::new();
    for raw in combo.split('+') {
        let tok = raw.trim();
        if tok.is_empty() {
            continue;
        }
        match tok.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ctrl = true,
            "alt" | "option" | "opt" => alt = true,
            "shift" => shift = true,
            "cmd" | "command" | "super" | "meta" | "win" => meta = true,
            other => {
                if !key.is_empty() {
                    return None;
                }
                key = other.to_string();
            }
        }
    }
    if key.is_empty() {
        return None;
    }
    Some(ParsedHotkey {
        ctrl,
        alt,
        shift,
        meta,
        key,
    })
}

/// Probe once whether `combo` (e.g., `"Ctrl+Alt+S"`) can be registered system-wide right now
/// without spawning any daemon or keeping the hotkey claimed.
pub fn probe_hotkey_availability(combo: &str) -> HotkeyAvailability {
    let Some(parsed) = parse_hotkey(combo) else {
        return HotkeyAvailability::Unknown;
    };
    #[cfg(target_os = "linux")]
    {
        linux::probe(&parsed)
    }
    #[cfg(target_os = "windows")]
    {
        windows::probe(&parsed)
    }
    #[cfg(target_os = "macos")]
    {
        macos::probe(&parsed)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    {
        let _ = parsed;
        HotkeyAvailability::Unknown
    }
}

#[cfg(test)]
mod tests {
    use super::parse_hotkey;

    #[test]
    fn parses_standard_combos() {
        let p = parse_hotkey("Ctrl+Alt+S").expect("valid");
        assert!(p.ctrl && p.alt && !p.shift && !p.meta);
        assert_eq!(p.key, "s");

        let m = parse_hotkey("Cmd+Shift+F").expect("valid");
        assert!(m.meta && m.shift && !m.ctrl && !m.alt);
        assert_eq!(m.key, "f");

        assert!(parse_hotkey("").is_none());
        assert!(parse_hotkey("Ctrl+Alt").is_none());
    }
}
