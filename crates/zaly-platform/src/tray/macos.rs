//! Intentional macOS tray no-op stub.
//!
//! On macOS, system tray account switching and application commands live in the native Dock
//! menu and top application Menu Bar (`apps/zaly-desktop/src/menus.rs`) rather than a separate
//! status-bar item, so `tray::install` is intentionally a no-op on `target_os = "macos"`.

use std::sync::Arc;

use super::{TrayEventSink, TrayState};

pub fn install(_state: Arc<TrayState>, _emit: TrayEventSink) {}
