//! Linux XDG desktop entry & hicolor icon installation.

use std::path::PathBuf;

use tracing::{debug, info};

use super::{APP_ID, OPT_OUT_ENV, data_dir_from, identity_paths, install_into};

fn data_dir() -> Option<PathBuf> {
    let xdg = std::env::var_os("XDG_DATA_HOME").map(|v| v.to_string_lossy().into_owned());
    let home = std::env::var_os("HOME").map(|v| v.to_string_lossy().into_owned());
    data_dir_from(xdg.as_deref(), home.as_deref())
}

pub fn ensure_installed(no_desktop_install: bool) {
    if no_desktop_install {
        debug!("[shell] app_identity: desktop entry install disabled ({OPT_OUT_ENV})");
        return;
    }
    let Some(data_dir) = data_dir() else {
        debug!("[shell] app_identity: missing XDG_DATA_HOME/HOME — skipping identity install");
        return;
    };
    let exe = std::env::current_exe()
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| APP_ID.to_string());
    match install_into(&data_dir, &exe, zaly_assets::branding::LOGO_PNG) {
        Ok(()) => {
            let (_, entry) = identity_paths(&data_dir);
            info!("[shell] app_identity: identity ready ({})", entry.display());
        }
        Err(e) => debug!("[shell] app_identity: failed to install identity ({e}) — continuing"),
    }
}
