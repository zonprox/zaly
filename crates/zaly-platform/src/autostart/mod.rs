//! Cross-platform OS login autostart management.

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

use zalo_domain::model::settings::ShellSettings;

/// Synchronize OS login autostart registration for the current executable.
pub fn sync_autostart(enabled: bool) {
    #[cfg(target_os = "linux")]
    linux::sync_autostart(enabled);
    #[cfg(target_os = "macos")]
    macos::sync_autostart(enabled);
    #[cfg(target_os = "windows")]
    windows::sync_autostart(enabled);
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let _ = enabled;
}

/// Reconcile `settings.autostart` with the actual OS autostart registration on startup.
pub fn reconcile_autostart(settings: &mut ShellSettings) {
    #[cfg(target_os = "linux")]
    linux::reconcile_autostart(settings);
    #[cfg(target_os = "macos")]
    macos::reconcile_autostart(settings);
    #[cfg(target_os = "windows")]
    windows::reconcile_autostart(settings);
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    let _ = settings;
}

/// CLI flag emitted into OS autostart entries so Zaly distinguishes login autostart
/// (honoring `start_minimized`) from interactive manual launches.
pub const AUTOSTART_FLAG: &str = "--autostart";

/// Escape special XML characters for macOS LaunchAgent `.plist` strings.
pub fn xml_escape_plist(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Format macOS LaunchAgent plist payload for `vn.muoi.zaly`.
pub fn format_launch_agent_plist(exe: &str) -> String {
    let exe_escaped = xml_escape_plist(exe);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n\
<dict>\n\
  <key>Label</key><string>vn.muoi.zaly</string>\n\
  <key>ProgramArguments</key>\n\
  <array><string>{exe_escaped}</string><string>{AUTOSTART_FLAG}</string></array>\n\
  <key>RunAtLoad</key><true/>\n\
</dict>\n\
</plist>\n"
    )
}

/// Format XDG autostart `.desktop` payload for Linux.
pub fn format_linux_autostart_entry(exe: &str) -> String {
    let exec_val = crate::app_identity::quote_exec(exe);
    format!(
        "[Desktop Entry]\n\
Type=Application\n\
Name=Zaly\n\
Comment=Zalo Desktop Client\n\
Exec={exec_val} {AUTOSTART_FLAG}\n\
Terminal=false\n\
Categories=Network;InstantMessaging;\n\
X-GNOME-Autostart-enabled=true\n"
    )
}

/// Format Windows `HKCU\...\Run\Zaly` command string with `--autostart`.
pub fn format_windows_autostart_command(exe: &str) -> String {
    format!("\"{exe}\" {AUTOSTART_FLAG}")
}

/// Returns `true` when an existing autostart entry lacks [`AUTOSTART_FLAG`].
pub fn autostart_missing_flag(content: &str) -> bool {
    let has_plist_arg = content.contains(&format!("<string>{AUTOSTART_FLAG}</string>"));
    let has_cli_arg = content.split_whitespace().any(|tok| tok == AUTOSTART_FLAG);
    !(has_plist_arg || has_cli_arg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plist_escapes_xml_and_includes_autostart_flag() {
        let plist = format_launch_agent_plist("/Applications/Zaly & Co.app/Contents/MacOS/zaly");
        assert!(plist.contains("<string>vn.muoi.zaly</string>"));
        assert!(plist.contains("Zaly &amp; Co.app"));
        assert!(plist.contains("<string>--autostart</string>"));
        assert!(plist.contains("<key>RunAtLoad</key><true/>"));
        assert!(!autostart_missing_flag(&plist));
    }

    #[test]
    fn linux_autostart_entry_quotes_exec_paths_and_includes_autostart_flag() {
        let entry = format_linux_autostart_entry("/opt/my zaly/zaly");
        assert!(entry.contains("Exec=\"/opt/my zaly/zaly\" --autostart"));
        assert!(entry.contains("X-GNOME-Autostart-enabled=true"));
        assert!(!autostart_missing_flag(&entry));
    }

    #[test]
    fn windows_autostart_command_includes_autostart_flag() {
        let cmd = format_windows_autostart_command(r"C:\Program Files\Zaly\zaly.exe");
        assert_eq!(cmd, r#""C:\Program Files\Zaly\zaly.exe" --autostart"#);
        assert!(!autostart_missing_flag(&cmd));
    }

    #[test]
    fn autostart_missing_flag_detects_legacy_entries() {
        let legacy_desktop = "[Desktop Entry]\nExec=\"/usr/bin/zaly\"\n";
        assert!(autostart_missing_flag(legacy_desktop));
        let legacy_plist =
            "<array><string>/Applications/Zaly.app/Contents/MacOS/zaly</string></array>";
        assert!(autostart_missing_flag(legacy_plist));
        let legacy_win = r#""C:\Users\u\AppData\Local\Zaly\zaly.exe""#;
        assert!(autostart_missing_flag(legacy_win));
    }
}
