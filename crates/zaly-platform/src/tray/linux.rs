//! Linux system tray via StatusNotifierItem (`ksni`, pure D-Bus without GTK/AppIndicator).

use std::sync::Arc;

use ksni::TrayMethods;
use tracing::warn;
use zalo_domain::events::SystemEvent;
use zalo_domain::i18n::t;

use super::{
    ORDERING, TRAY_ICON_SIZE, TrayEventSink, TrayState, badge_label, bake_badge, base_icon_rgba,
    unix_ms, window_title,
};

fn rgba_to_argb32(rgba: &[u8]) -> Vec<u8> {
    let mut argb = Vec::with_capacity(rgba.len());
    for px in rgba.as_chunks::<4>().0 {
        argb.push(px[3]);
        argb.push(px[0]);
        argb.push(px[1]);
        argb.push(px[2]);
    }
    argb
}

struct ZalyTray {
    base_icons: Vec<(usize, Vec<u8>)>,
    unread: i64,
    state: Arc<TrayState>,
    emit: TrayEventSink,
}

impl ZalyTray {
    fn send_event(&self, event: SystemEvent) {
        if self.state.menu_event_is_echo(unix_ms()) {
            return;
        }
        (self.emit)(event);
    }
}

impl ksni::Tray for ZalyTray {
    fn id(&self) -> String {
        "zaly".to_string()
    }

    fn title(&self) -> String {
        window_title(self.unread)
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let lbl = badge_label(self.unread);
        self.base_icons
            .iter()
            .map(|(size, base)| {
                let mut rgba = base.clone();
                if !lbl.is_empty() {
                    bake_badge(&mut rgba, *size, &lbl);
                }
                ksni::Icon {
                    width: *size as i32,
                    height: *size as i32,
                    data: rgba_to_argb32(&rgba),
                }
            })
            .collect()
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.send_event(SystemEvent::ToggleMainWindow);
    }

    fn secondary_activate(&mut self, _x: i32, _y: i32) {
        self.send_event(SystemEvent::ToggleMainWindow);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        let lang = self.state.lang();
        vec![
            StandardItem {
                label: t(lang, "Mở Zaly", "Open Zaly").to_string(),
                activate: Box::new(|this: &mut Self| {
                    this.send_event(SystemEvent::ShowMainWindow);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: t(lang, "Cài đặt", "Settings").to_string(),
                activate: Box::new(|this: &mut Self| {
                    this.send_event(SystemEvent::OpenSettings);
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: t(lang, "Thoát", "Quit").to_string(),
                activate: Box::new(|this: &mut Self| {
                    this.state.mark_quitting();
                    this.send_event(SystemEvent::QuitApp);
                    std::thread::spawn(|| {
                        std::thread::sleep(std::time::Duration::from_millis(350));
                        std::process::exit(0);
                    });
                }),
                ..Default::default()
            }
            .into(),
        ]
    }
}

async fn run_tray_loop(tray: ZalyTray, state: Arc<TrayState>) {
    match tray.spawn().await {
        Ok(handle) => {
            state.alive.store(true, ORDERING);
            state.note_installed();
            loop {
                state.notify.notified().await;
                let badge_dirty = state.badge_dirty.swap(false, ORDERING);
                let menu_dirty = state.menu_dirty.swap(false, ORDERING);
                if badge_dirty || menu_dirty {
                    let u = state.unread_total();
                    if handle
                        .update(move |t| {
                            t.unread = u;
                        })
                        .await
                        .is_none()
                    {
                        state.alive.store(false, ORDERING);
                        break;
                    }
                }
            }
        }
        Err(e) => {
            warn!("[shell] failed to register D-Bus SNI tray: {e}");
        }
    }
}

pub fn install(state: Arc<TrayState>, emit: TrayEventSink) {
    let mut base_icons = Vec::new();
    for size in [TRAY_ICON_SIZE, TRAY_ICON_SIZE * 2] {
        if let Some((rgba, s)) = base_icon_rgba(size) {
            base_icons.push((s, rgba));
        }
    }
    if base_icons.is_empty() {
        return;
    }
    let tray = ZalyTray {
        base_icons,
        unread: state.unread_total(),
        state: Arc::clone(&state),
        emit,
    };
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(run_tray_loop(tray, state));
    } else {
        let _ = std::thread::Builder::new()
            .name("zaly-linux-tray".into())
            .spawn(move || {
                if let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    rt.block_on(run_tray_loop(tray, state));
                }
            });
    }
}
