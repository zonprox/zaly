//! Linux system tray via StatusNotifierItem (`ksni`, pure D-Bus without GTK/AppIndicator).

use std::sync::Arc;

use ksni::TrayMethods;
use tracing::warn;
use zalo_domain::events::SystemEvent;
use zalo_domain::i18n::t;
use zalo_domain::model::auth::{MAX_MULTI_ACCOUNTS, TrayAccountEntry};

use super::{
    ORDERING, TRAY_ICON_SIZE, TrayEventSink, TrayState, badge_label, bake_badge, base_icon_rgba,
    tray_account_id, tray_display_title, unix_ms,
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
    accounts: Vec<TrayAccountEntry>,
    current_uid: Option<String>,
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
        tray_account_id(self.current_uid.as_deref())
    }

    fn title(&self) -> String {
        tray_display_title(self.unread, &self.accounts, self.current_uid.as_deref())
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

    fn activate(&mut self, _x: i32, _y: i32, _xdg_token: Option<String>) {
        self.send_event(SystemEvent::ToggleMainWindow);
    }

    fn secondary_activate(&mut self, _x: i32, _y: i32, _xdg_token: Option<String>) {
        self.send_event(SystemEvent::ToggleMainWindow);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        let lang = self.state.lang();
        let mut items: Vec<MenuItem<Self>> = vec![
            StandardItem {
                label: t(lang, "Mở Zaly", "Open Zaly").to_string(),
                activate: Box::new(|this: &mut Self, _| {
                    this.send_event(SystemEvent::ShowMainWindow);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: t(lang, "Cài đặt", "Settings").to_string(),
                activate: Box::new(|this: &mut Self, _| {
                    this.send_event(SystemEvent::OpenSettings);
                }),
                ..Default::default()
            }
            .into(),
        ];

        let mut account_items: Vec<MenuItem<Self>> = Vec::new();
        for acct in &self.accounts {
            let uid = acct.uid.clone();
            let label = if acct.is_running && !acct.is_current {
                format!("{} ({})", acct.label, t(lang, "Đang chạy", "Running"))
            } else {
                acct.label.clone()
            };
            account_items.push(
                CheckmarkItem {
                    label,
                    checked: acct.is_current,
                    activate: Box::new(move |this: &mut Self, _| {
                        this.send_event(SystemEvent::SwitchAccount { uid: uid.clone() });
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }
        if self.accounts.len() < MAX_MULTI_ACCOUNTS {
            if !account_items.is_empty() {
                account_items.push(MenuItem::Separator);
            }
            account_items.push(
                StandardItem {
                    label: t(lang, "Thêm tài khoản", "Add account").to_string(),
                    activate: Box::new(|this: &mut Self, _| {
                        this.send_event(SystemEvent::AddAccount);
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }
        if !account_items.is_empty() {
            items.push(
                Submenu {
                    label: t(lang, "Tài khoản", "Accounts").to_string(),
                    submenu: account_items,
                    ..Default::default()
                }
                .into(),
            );
        }

        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: t(lang, "Thoát", "Quit").to_string(),
                activate: Box::new(|this: &mut Self, _| {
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
        );
        items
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
                    let accounts = state.accounts();
                    let current_uid = state.current_uid();
                    if handle
                        .update(move |t| {
                            t.unread = u;
                            t.accounts = accounts;
                            t.current_uid = current_uid;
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
        accounts: state.accounts(),
        current_uid: state.current_uid(),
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
