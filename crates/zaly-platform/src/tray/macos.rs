//! macOS tray stub (macOS uses the Dock icon and application menu bar).

use std::sync::Arc;

use super::{TrayEventSink, TrayState};

pub fn install(_state: Arc<TrayState>, _emit: TrayEventSink) {}
