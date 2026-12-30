//! macOS LaunchAgents autostart (`~/Library/LaunchAgents/vn.muoi.zaly.plist`).

use std::fs;
use std::path::PathBuf;

use zalo_domain::model::settings::ShellSettings;

use super::format_launch_agent_plist;

fn launch_agent_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)?;
    Some(
        home.join("Library")
            .join("LaunchAgents")
            .join("vn.muoi.zaly.plist"),
    )
}

pub fn sync_autostart(enabled: bool) {
    let Some(plist_path) = launch_agent_path() else {
        return;
    };
    if !enabled {
        let _ = fs::remove_file(&plist_path);
        return;
    }
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let plist = format_launch_agent_plist(&exe.to_string_lossy());
    if let Some(dir) = plist_path.parent()
        && fs::create_dir_all(dir).is_ok()
    {
        let _ = fs::write(&plist_path, plist);
    }
}

pub fn reconcile_autostart(settings: &mut ShellSettings) {
    if let Some(plist_path) = launch_agent_path() {
        let exists = plist_path.is_file();
        if exists
            && fs::read_to_string(&plist_path)
                .map(|raw| super::autostart_missing_flag(&raw))
                .unwrap_or(false)
        {
            sync_autostart(true);
        }
        if settings.autostart != exists {
            settings.autostart = exists;
        }
    }
}
