//! Linux XDG autostart (`~/.config/autostart/zaly.desktop`).

use std::fs;
use std::path::PathBuf;

use zalo_domain::model::settings::ShellSettings;

use super::format_linux_autostart_entry;

fn xdg_config_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}

pub fn sync_autostart(enabled: bool) {
    let Some(cfg_dir) = xdg_config_dir() else {
        return;
    };
    let dir = cfg_dir.join("autostart");
    let path = dir.join("zaly.desktop");
    if !enabled {
        let _ = fs::remove_file(&path);
        return;
    }
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.to_str().map(str::to_string))
        .unwrap_or_else(|| "zaly".to_string());
    let content = format_linux_autostart_entry(&exe);
    if fs::create_dir_all(&dir).is_ok() {
        let _ = fs::write(&path, content);
    }
}

pub fn reconcile_autostart(settings: &mut ShellSettings) {
    if let Some(base) = xdg_config_dir() {
        let path = base.join("autostart").join("zaly.desktop");
        let exists = path.is_file();
        if exists
            && fs::read_to_string(&path)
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
