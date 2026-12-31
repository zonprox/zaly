//! Native macOS Menu Bar (`cx.set_menus`) and Dock Menu (`cx.set_dock_menu`) following
//! Apple Human Interface Guidelines (`the-menu-bar.md`, `dock-menus.md`, `settings.md`).

#[cfg(target_os = "macos")]
use std::time::{Duration, Instant};

use gpui::{App, Global, KeyBinding, actions};
#[cfg(any(not(target_os = "windows"), test))]
use gpui::{Menu, MenuItem, OsAction, SystemMenuType};
use zalo_domain::i18n::Lang;
#[cfg(any(not(target_os = "windows"), test))]
use zalo_domain::i18n::t;
use zalo_domain::model::auth::{MAX_MULTI_ACCOUNTS, TrayAccountEntry};
use zalo_domain::model::settings::{ShellSettingsPatch, UI_SCALE_PRESETS};
use zaly_state::{
    ActiveModal, AppEvent, AppRegistry, MainTab, SettingsTab, actions as zaly_actions,
};

#[cfg(target_os = "macos")]
const MACOS_QUIT_CONFIRM_WINDOW: Duration = Duration::from_millis(2500);

actions!(
    zaly_menu,
    [
        AboutZaly,
        OpenSettings,
        OpenProfile,
        CheckUpdates,
        OpenSyncHistory,
        OpenStorageCache,
        NewGroup,
        StartVoiceCall,
        StartVideoCall,
        ShowMessages,
        ShowContacts,
        ShowNotifications,
        ShowTrash,
        HideZaly,
        HideOthers,
        ShowAll,
        QuitZaly,
        LockZaly,
        CloseWindow,
        UndoAction,
        RedoAction,
        CutAction,
        CopyAction,
        PasteAction,
        SelectAllAction,
        FindInChat,
        QuickSearch,
        ToggleSidebar,
        ToggleInfoPanel,
        ZoomReset,
        ZoomIn,
        ZoomOut,
        ToggleAntiPeek,
        ToggleFullScreen,
        MinimizeWindow,
        ZoomWindow,
        BringAllToFront,
        ShowMainWindow,
        SwitchAccountSlot0,
        SwitchAccountSlot1,
        SwitchAccountSlot2,
        AddAccountMenu,
    ]
);

/// Step `ShellSettings.ui_scale_pct` through [`UI_SCALE_PRESETS`] (`delta`: `-1`, `0` reset, `+1`).
pub fn step_ui_scale(delta: i8, cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    let cur = reg.settings.read(cx).shell_settings.ui_scale_pct;
    let next = if delta == 0 {
        100
    } else {
        let idx = UI_SCALE_PRESETS.iter().position(|&p| p >= cur).unwrap_or(0);
        if delta > 0 {
            UI_SCALE_PRESETS[(idx + 1).min(UI_SCALE_PRESETS.len() - 1)]
        } else {
            UI_SCALE_PRESETS[idx.saturating_sub(1)]
        }
    };
    if next != cur {
        let _ = reg.update_shell_settings(
            &ShellSettingsPatch {
                ui_scale_pct: Some(next),
                ..Default::default()
            },
            cx,
        );
    }
}

/// Bind standard macOS / cross-platform menu bar key shortcuts and install global action handlers,
/// the 6-menu Apple macOS Menu Bar, and the macOS Dock menu.
pub fn install_app_menus(cx: &mut App) {
    cx.bind_keys([
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-,", OpenSettings, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-h", HideZaly, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("alt-cmd-h", HideOthers, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-q", QuitZaly, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-w", CloseWindow, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-m", MinimizeWindow, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("ctrl-cmd-f", ToggleFullScreen, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-b", ToggleSidebar, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-k", QuickSearch, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-f", FindInChat, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-l", LockZaly, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("shift-cmd-h", ToggleAntiPeek, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-=", ZoomIn, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd--", ZoomOut, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-0", ZoomReset, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-i", ToggleInfoPanel, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-1", ShowMessages, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-2", ShowContacts, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-3", ShowNotifications, None),
        #[cfg(target_os = "macos")]
        KeyBinding::new("cmd-4", ShowTrash, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-,", OpenSettings, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("f11", ToggleFullScreen, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-q", QuitZaly, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-=", ZoomIn, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl--", ZoomOut, None),
        #[cfg(not(target_os = "macos"))]
        KeyBinding::new("ctrl-0", ZoomReset, None),
    ]);

    cx.on_action(|_: &AboutZaly, cx| {
        if let Some(reg) = AppRegistry::try_get(cx).cloned() {
            reg.overlay.update(cx, |_, cx| {
                cx.emit(AppEvent::OpenSettingsWindow(Some(SettingsTab::System)));
            });
        }
    });
    cx.on_action(|_: &OpenSettings, cx| {
        if let Some(reg) = AppRegistry::try_get(cx).cloned()
            && reg.logged_in(cx)
        {
            reg.overlay.update(cx, |_, cx| {
                cx.emit(AppEvent::OpenSettingsWindow(None));
            });
        }
    });
    cx.on_action(|_: &OpenProfile, cx| {
        if let Some(reg) = AppRegistry::try_get(cx).cloned()
            && reg.logged_in(cx)
            && !reg.session.read(cx).app_locked
        {
            reg.overlay.update(cx, |o, cx| {
                o.open_modal(ActiveModal::Profile);
                cx.notify();
            });
        }
    });
    cx.on_action(|_: &OpenSyncHistory, cx| {
        if let Some(reg) = AppRegistry::try_get(cx).cloned()
            && reg.logged_in(cx)
            && !reg.session.read(cx).app_locked
        {
            reg.overlay.update(cx, |o, cx| {
                o.open_modal(ActiveModal::Sync);
                cx.notify();
            });
        }
    });
    cx.on_action(|_: &OpenStorageCache, cx| {
        if let Some(reg) = AppRegistry::try_get(cx).cloned()
            && reg.logged_in(cx)
            && !reg.session.read(cx).app_locked
        {
            reg.overlay.update(cx, |o, cx| {
                o.open_modal(ActiveModal::Storage);
                cx.notify();
            });
        }
    });
    cx.on_action(|_: &NewGroup, cx| {
        if let Some(reg) = AppRegistry::try_get(cx).cloned()
            && reg.logged_in(cx)
            && !reg.session.read(cx).app_locked
        {
            reg.overlay.update(cx, |o, cx| {
                o.open_modal(ActiveModal::CreateGroup);
                cx.notify();
            });
            zaly_actions::social::load_contacts_now(cx);
        }
    });
    cx.on_action(|_: &StartVoiceCall, cx| {
        if let Some(reg) = AppRegistry::try_get(cx).cloned()
            && reg.logged_in(cx)
            && !reg.session.read(cx).app_locked
            && let Some(th) = reg.conversation.read(cx).active_thread().cloned()
            && !th.cloud
            && !th.oa
        {
            if th.group {
                reg.overlay.update(cx, |o, cx| {
                    o.open_modal(ActiveModal::GroupCallPick);
                    cx.notify();
                });
            } else {
                zaly_actions::call::start_call(false, cx);
            }
        }
    });
    cx.on_action(|_: &StartVideoCall, cx| {
        if let Some(reg) = AppRegistry::try_get(cx).cloned()
            && reg.logged_in(cx)
            && !reg.session.read(cx).app_locked
            && let Some(th) = reg.conversation.read(cx).active_thread().cloned()
            && !th.cloud
            && !th.oa
        {
            if th.group {
                reg.overlay.update(cx, |o, cx| {
                    o.open_modal(ActiveModal::GroupCallPick);
                    cx.notify();
                });
            } else {
                zaly_actions::call::start_call(true, cx);
            }
        }
    });
    cx.on_action(|_: &ShowMessages, cx| switch_main_tab(MainTab::Messages, cx));
    cx.on_action(|_: &ShowContacts, cx| switch_main_tab(MainTab::Contacts, cx));
    cx.on_action(|_: &ShowNotifications, cx| switch_main_tab(MainTab::Notifications, cx));
    cx.on_action(|_: &ShowTrash, cx| switch_main_tab(MainTab::Trash, cx));
    cx.on_action(|_: &CheckUpdates, cx| {
        zaly_actions::updater::check_for_updates_now(true, cx);
        if let Some(reg) = AppRegistry::try_get(cx).cloned()
            && reg.logged_in(cx)
        {
            reg.overlay.update(cx, |_, cx| {
                cx.emit(AppEvent::OpenSettingsWindow(Some(SettingsTab::System)));
            });
        }
    });
    #[cfg(target_os = "macos")]
    {
        cx.on_action(|_: &HideZaly, cx| cx.hide());
        cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
        cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    }
    #[cfg(not(target_os = "macos"))]
    {
        // `gpui-pre-windows` implements `hide_other_apps` / `unhide_other_apps` via
        // `unimplemented!()`; keep these macOS-only menu actions harmless no-ops elsewhere.
        cx.on_action(|_: &HideZaly, _| {});
        cx.on_action(|_: &HideOthers, _| {});
        cx.on_action(|_: &ShowAll, _| {});
    }
    cx.on_action(|_: &QuitZaly, cx| {
        let Some(reg) = AppRegistry::try_get(cx).cloned() else {
            cx.quit();
            return;
        };
        #[cfg(target_os = "macos")]
        {
            let confirmed = reg.overlay.update(cx, |o, _| {
                if o.macos_quit_armed_at
                    .is_some_and(|at| at.elapsed() <= MACOS_QUIT_CONFIRM_WINDOW)
                {
                    o.macos_quit_armed_at = None;
                    true
                } else {
                    o.macos_quit_armed_at = Some(Instant::now());
                    false
                }
            });
            if confirmed {
                reg.overlay.update(cx, |_, cx| cx.emit(AppEvent::QuitApp));
            } else {
                let lang = reg.lang(cx);
                reg.show_toast(
                    t(
                        lang,
                        "Nhấn ⌘Q lần nữa để thoát Zaly",
                        "Press ⌘Q again to quit Zaly",
                    ),
                    false,
                    cx,
                );
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            if reg.logged_in(cx)
                && !matches!(
                    reg.overlay.read(cx).active_modal,
                    Some(ActiveModal::QuitConfirm)
                )
            {
                reg.overlay.update(cx, |o, cx| {
                    o.close_popovers();
                    o.open_modal(ActiveModal::QuitConfirm);
                    cx.notify();
                });
            } else {
                reg.overlay.update(cx, |_, cx| cx.emit(AppEvent::QuitApp));
            }
        }
    });
    cx.on_action(|_: &LockZaly, cx| {
        if let Some(reg) = AppRegistry::try_get(cx).cloned()
            && reg.logged_in(cx)
        {
            zaly_actions::privacy::lock_app_now(cx);
        }
    });
    cx.on_action(|_: &CloseWindow, cx| {
        if let Some(win) = cx.active_window() {
            cx.defer(move |cx| {
                let is_main_window = win
                    .downcast::<gpui_component::Root>()
                    .and_then(|rw| {
                        rw.update(cx, |root, _, _| {
                            root.view().clone().downcast::<zaly_ui::RootShell>().is_ok()
                        })
                        .ok()
                    })
                    .unwrap_or(false);
                let reg = AppRegistry::try_get(cx).cloned();
                let _ = win.update(cx, |_, window, cx| {
                    if is_main_window
                        && let Some(ref reg) = reg
                        && reg.logged_in(cx)
                    {
                        zaly_actions::chat_draft::flush_thread_draft_now(cx);
                        crate::bootstrap::persist_main_window_bounds(reg, window, cx);
                    }
                    window.remove_window();
                });
            });
        }
    });
    cx.on_action(|_: &UndoAction, _| {});
    cx.on_action(|_: &RedoAction, _| {});
    cx.on_action(|_: &CutAction, _| {});
    cx.on_action(|_: &CopyAction, _| {});
    cx.on_action(|_: &PasteAction, _| {});
    cx.on_action(|_: &SelectAllAction, _| {});
    cx.on_action(|_: &FindInChat, cx| {
        if let Some(reg) = AppRegistry::try_get(cx).cloned()
            && reg.logged_in(cx)
            && reg.conversation.read(cx).active.is_some()
        {
            reg.chat.update(cx, |c, cx| {
                if c.chat_search_open {
                    c.reset_chat_search();
                } else {
                    c.chat_search_open = true;
                }
                cx.notify();
            });
        }
    });
    cx.on_action(|_: &QuickSearch, cx| {
        if let Some(reg) = AppRegistry::try_get(cx).cloned()
            && reg.logged_in(cx)
        {
            reg.conversation.update(cx, |c, cx| {
                c.search_open = true;
                cx.notify();
            });
            reg.overlay.update(cx, |o, cx| {
                o.rail_tab = MainTab::Messages;
                o.sidebar_collapsed = false;
                if o.compact_layout {
                    o.compact_sidebar_open = true;
                    o.sidebar_drawer_gen = o.sidebar_drawer_gen.wrapping_add(1);
                }
                cx.notify();
            });
        }
    });
    cx.on_action(|_: &ToggleSidebar, cx| {
        if let Some(reg) = AppRegistry::try_get(cx).cloned()
            && reg.logged_in(cx)
        {
            reg.overlay.update(cx, |o, cx| {
                if o.compact_layout {
                    o.compact_sidebar_open = !o.compact_sidebar_open;
                    if o.compact_sidebar_open {
                        o.sidebar_drawer_gen = o.sidebar_drawer_gen.wrapping_add(1);
                    }
                } else {
                    o.sidebar_collapsed = !o.sidebar_collapsed;
                }
                cx.notify();
            });
            sync_app_menus(cx);
        }
    });
    cx.on_action(|_: &ToggleInfoPanel, cx| {
        if let Some(reg) = AppRegistry::try_get(cx).cloned()
            && reg.logged_in(cx)
        {
            zaly_actions::chat_search::toggle_info(cx);
        }
    });
    cx.on_action(|_: &ZoomReset, cx| step_ui_scale(0, cx));
    cx.on_action(|_: &ZoomIn, cx| step_ui_scale(1, cx));
    cx.on_action(|_: &ZoomOut, cx| step_ui_scale(-1, cx));
    cx.on_action(|_: &ToggleAntiPeek, cx| {
        if let Some(reg) = AppRegistry::try_get(cx).cloned()
            && reg.logged_in(cx)
        {
            zaly_actions::privacy::toggle_anti_peek_mode(cx);
        }
    });
    cx.on_action(|_: &ToggleFullScreen, cx| {
        if let Some(win) = cx.active_window() {
            cx.defer(move |cx| {
                let _ = win.update(cx, |_, window, _| window.toggle_fullscreen());
            });
        }
    });
    cx.on_action(|_: &MinimizeWindow, cx| {
        if let Some(win) = cx.active_window() {
            cx.defer(move |cx| {
                let _ = win.update(cx, |_, window, _| window.minimize_window());
            });
        }
    });
    cx.on_action(|_: &ZoomWindow, cx| {
        if let Some(win) = cx.active_window() {
            cx.defer(move |cx| {
                let _ = win.update(cx, |_, window, _| window.zoom_window());
            });
        }
    });
    cx.on_action(|_: &BringAllToFront, cx| {
        cx.activate(true);
    });
    cx.on_action(|_: &ShowMainWindow, cx| {
        if let Some(reg) = AppRegistry::try_get(cx).cloned() {
            reg.overlay
                .update(cx, |_, cx| cx.emit(AppEvent::FocusMainWindow));
        }
    });
    cx.on_action(|_: &SwitchAccountSlot0, cx| trigger_menu_account_switch(0, cx));
    cx.on_action(|_: &SwitchAccountSlot1, cx| trigger_menu_account_switch(1, cx));
    cx.on_action(|_: &SwitchAccountSlot2, cx| trigger_menu_account_switch(2, cx));
    cx.on_action(|_: &AddAccountMenu, cx| {
        if let Some(reg) = AppRegistry::try_get(cx).cloned() {
            reg.add_account(cx);
        }
    });

    sync_app_menus(cx);
}

fn trigger_menu_account_switch(slot: usize, cx: &mut App) {
    let uid = cx
        .try_global::<MenuSyncState>()
        .and_then(|s| s.slot_uids.get(slot).and_then(|u| u.clone()));
    if let Some(uid) = uid
        && let Some(reg) = AppRegistry::try_get(cx).cloned()
    {
        reg.switch_to_account(&uid, cx);
    }
}

/// Switch the active main sidebar section from a menu command.
fn switch_main_tab(tab: MainTab, cx: &mut App) {
    let Some(reg) = AppRegistry::try_get(cx).cloned() else {
        return;
    };
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    reg.overlay.update(cx, |o, cx| {
        o.rail_tab = tab;
        o.close_popovers();
        cx.notify();
    });
    if tab == MainTab::Contacts {
        zaly_actions::social::load_contacts_now(cx);
    } else if tab == MainTab::Notifications {
        zaly_actions::chat::load_notifications_now(cx);
    } else if tab == MainTab::Trash {
        zaly_actions::message_archive::refresh_hidden_msgs_now(cx);
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct MenuSyncKey {
    lang: Lang,
    sidebar_collapsed: bool,
    info_open: bool,
    anti_peek_on: bool,
    logged_in: bool,
    accounts: Vec<TrayAccountEntry>,
    can_add_account: bool,
}

#[derive(Default)]
struct MenuSyncState {
    last_synced: Option<MenuSyncKey>,
    slot_uids: [Option<String>; MAX_MULTI_ACCOUNTS],
}

impl Global for MenuSyncState {}

fn should_resync_menus(last: Option<&MenuSyncKey>, next: &MenuSyncKey) -> bool {
    last != Some(next)
}

#[cfg(any(not(target_os = "windows"), test))]
fn switch_account_menu_item(slot: usize, acct: &TrayAccountEntry) -> MenuItem {
    let label = if acct.is_current {
        format!("✓ {}", acct.label)
    } else {
        acct.label.clone()
    };
    match slot {
        0 => MenuItem::action(label, SwitchAccountSlot0),
        1 => MenuItem::action(label, SwitchAccountSlot1),
        _ => MenuItem::action(label, SwitchAccountSlot2),
    }
}

#[cfg(any(not(target_os = "windows"), test))]
fn build_account_menu_items(
    lang: Lang,
    accounts: &[TrayAccountEntry],
    can_add_account: bool,
    allow_separator: bool,
) -> Vec<MenuItem> {
    let mut items = Vec::new();
    for (idx, acct) in accounts.iter().take(MAX_MULTI_ACCOUNTS).enumerate() {
        items.push(switch_account_menu_item(idx, acct));
    }
    if can_add_account {
        if allow_separator && !items.is_empty() {
            items.push(MenuItem::separator());
        }
        let count = accounts.len().min(MAX_MULTI_ACCOUNTS);
        let lbl = if lang.is_en() {
            format!("Add account ({count}/{MAX_MULTI_ACCOUNTS})")
        } else {
            format!("Thêm tài khoản ({count}/{MAX_MULTI_ACCOUNTS})")
        };
        items.push(MenuItem::action(lbl, AddAccountMenu));
    }
    items
}

#[cfg(any(not(target_os = "windows"), test))]
fn build_app_menus(key: &MenuSyncKey) -> Vec<Menu> {
    let lang = key.lang;
    let sidebar_lbl = if key.sidebar_collapsed {
        t(lang, "Hiện thanh bên", "Show Sidebar")
    } else {
        t(lang, "Ẩn thanh bên", "Hide Sidebar")
    };
    let info_lbl = if key.info_open {
        t(lang, "Ẩn thông tin hội thoại", "Hide Conversation Info")
    } else {
        t(lang, "Hiện thông tin hội thoại", "Show Conversation Info")
    };
    let anti_peek_lbl = if key.anti_peek_on {
        t(lang, "Tắt chống nhìn trộm", "Disable Anti-Peek Privacy")
    } else {
        t(lang, "Bật chống nhìn trộm", "Enable Anti-Peek Privacy")
    };

    let account_items = build_account_menu_items(lang, &key.accounts, key.can_add_account, true);
    let mut app_items = vec![
        MenuItem::action(t(lang, "Giới thiệu Zaly", "About Zaly"), AboutZaly),
        MenuItem::separator(),
        MenuItem::action(t(lang, "Cài đặt…", "Settings…"), OpenSettings),
        MenuItem::action(t(lang, "Hồ sơ cá nhân…", "Profile…"), OpenProfile),
        MenuItem::action(
            t(lang, "Kiểm tra cập nhật…", "Check for Updates…"),
            CheckUpdates,
        ),
    ];
    if !account_items.is_empty() {
        app_items.push(MenuItem::separator());
        app_items.push(MenuItem::submenu(
            Menu::new(t(lang, "Tài khoản", "Accounts")).items(account_items),
        ));
    }
    app_items.extend([
        MenuItem::separator(),
        MenuItem::os_submenu(t(lang, "Dịch vụ", "Services"), SystemMenuType::Services),
        MenuItem::separator(),
        MenuItem::action(t(lang, "Ẩn Zaly", "Hide Zaly"), HideZaly),
        MenuItem::action(t(lang, "Ẩn ứng dụng khác", "Hide Others"), HideOthers),
        MenuItem::action(t(lang, "Hiện tất cả", "Show All"), ShowAll),
        MenuItem::separator(),
        MenuItem::action(t(lang, "Thoát Zaly", "Quit Zaly"), QuitZaly),
    ]);

    vec![
        Menu::new("Zaly").items(app_items),
        Menu::new(t(lang, "Tệp", "File")).items([
            MenuItem::action(t(lang, "Tạo nhóm mới…", "New Group…"), NewGroup),
            MenuItem::separator(),
            MenuItem::action(t(lang, "Gọi thoại", "Voice Call"), StartVoiceCall),
            MenuItem::action(t(lang, "Gọi video", "Video Call"), StartVideoCall),
            MenuItem::separator(),
            MenuItem::action(
                t(lang, "Đồng bộ lịch sử…", "Sync History…"),
                OpenSyncHistory,
            ),
            MenuItem::action(
                t(lang, "Bộ nhớ & Bộ đệm…", "Storage & Cache…"),
                OpenStorageCache,
            ),
            MenuItem::separator(),
            MenuItem::action(t(lang, "Khoá Zaly", "Lock Zaly"), LockZaly),
            MenuItem::separator(),
            MenuItem::action(t(lang, "Đóng cửa sổ", "Close Window"), CloseWindow),
        ]),
        Menu::new(t(lang, "Sửa", "Edit")).items([
            MenuItem::os_action(t(lang, "Hoàn tác", "Undo"), UndoAction, OsAction::Undo),
            MenuItem::os_action(t(lang, "Làm lại", "Redo"), RedoAction, OsAction::Redo),
            MenuItem::separator(),
            MenuItem::os_action(t(lang, "Cắt", "Cut"), CutAction, OsAction::Cut),
            MenuItem::os_action(t(lang, "Sao chép", "Copy"), CopyAction, OsAction::Copy),
            MenuItem::os_action(t(lang, "Dán", "Paste"), PasteAction, OsAction::Paste),
            MenuItem::os_action(
                t(lang, "Chọn tất cả", "Select All"),
                SelectAllAction,
                OsAction::SelectAll,
            ),
            MenuItem::separator(),
            MenuItem::action(t(lang, "Tìm trong hội thoại…", "Find in Chat…"), FindInChat),
            MenuItem::action(t(lang, "Tìm kiếm nhanh…", "Quick Search…"), QuickSearch),
        ]),
        Menu::new(t(lang, "Hiển thị", "View")).items([
            MenuItem::action(t(lang, "Tin nhắn", "Messages"), ShowMessages),
            MenuItem::action(t(lang, "Danh bạ", "Contacts"), ShowContacts),
            MenuItem::action(t(lang, "Thông báo", "Notifications"), ShowNotifications),
            MenuItem::action(t(lang, "Thùng rác", "Trash"), ShowTrash),
            MenuItem::separator(),
            MenuItem::action(sidebar_lbl, ToggleSidebar),
            MenuItem::action(info_lbl, ToggleInfoPanel),
            MenuItem::separator(),
            MenuItem::action(t(lang, "Cỡ chữ mặc định", "Actual Size"), ZoomReset),
            MenuItem::action(t(lang, "Phóng to chữ", "Zoom In"), ZoomIn),
            MenuItem::action(t(lang, "Thu nhỏ chữ", "Zoom Out"), ZoomOut),
            MenuItem::separator(),
            MenuItem::action(anti_peek_lbl, ToggleAntiPeek),
            MenuItem::separator(),
            MenuItem::action(
                t(lang, "Toàn màn hình", "Enter Full Screen"),
                ToggleFullScreen,
            ),
        ]),
        Menu::new(t(lang, "Cửa sổ", "Window")).items([
            MenuItem::action(t(lang, "Thu nhỏ", "Minimize"), MinimizeWindow),
            MenuItem::action(t(lang, "Phóng to / Khôi phục", "Zoom"), ZoomWindow),
            MenuItem::separator(),
            MenuItem::action(
                t(lang, "Đưa tất cả lên trước", "Bring All to Front"),
                BringAllToFront,
            ),
        ]),
        Menu::new(t(lang, "Trợ giúp", "Help")).items([MenuItem::action(
            t(lang, "Bộ nhớ & Chẩn đoán…", "Storage & Diagnostics…"),
            OpenStorageCache,
        )]),
    ]
}

#[cfg(any(target_os = "macos", test))]
fn build_dock_menu_items(
    lang: Lang,
    anti_peek_on: bool,
    accounts: &[TrayAccountEntry],
    can_add_account: bool,
    allow_separator: bool,
) -> Vec<MenuItem> {
    let anti_peek_lbl = if anti_peek_on {
        t(lang, "Tắt chống nhìn trộm", "Disable Anti-Peek Privacy")
    } else {
        t(lang, "Bật chống nhìn trộm", "Enable Anti-Peek Privacy")
    };
    let mut items = vec![
        MenuItem::action(
            t(lang, "Mở cửa sổ chính", "Show Main Window"),
            ShowMainWindow,
        ),
        MenuItem::action(t(lang, "Tìm kiếm nhanh…", "Quick Search…"), QuickSearch),
        MenuItem::action(t(lang, "Cài đặt…", "Settings…"), OpenSettings),
    ];
    let account_items = build_account_menu_items(lang, accounts, can_add_account, allow_separator);
    if !account_items.is_empty() {
        if allow_separator {
            items.push(MenuItem::separator());
        }
        items.extend(account_items);
    }
    if allow_separator {
        items.push(MenuItem::separator());
    }
    items.push(MenuItem::action(anti_peek_lbl, ToggleAntiPeek));
    items
}

/// Synchronize native Menu Bar and macOS Dock Menu labels whenever language, sidebar,
/// inspector, anti-peek, or active account state changes.
///
/// Deduplicated via [`MenuSyncState`] so unrelated `overlay` / `info` / `settings` notifications
/// never trigger redundant OS menu updates. On Windows, native GPUI dock menus are intentionally
/// skipped because `gpui-pre-windows` maps `set_dock_menu` to an unserialized detached COM
/// `ICustomDestinationList` JumpList write that rejects separators and emits `--dock-action`
/// CLI links; Zaly on Windows provides a dedicated Win32 system tray menu and taskbar badge
/// via `zaly-platform`.
pub fn sync_app_menus(cx: &mut App) {
    let key = AppRegistry::try_get(cx)
        .map(|reg| {
            let sett = reg.settings.read(cx);
            let sess = reg.session.read(cx);
            let cur_uid = sess.effective_uid().trim();
            let raw_accounts = reg.cached_registered_accounts(cx);
            let accounts: Vec<TrayAccountEntry> = raw_accounts
                .into_iter()
                .take(MAX_MULTI_ACCOUNTS)
                .map(|a| {
                    let is_current = sess.logged_in && !cur_uid.is_empty() && a.uid == cur_uid;
                    let label = if !a.display_name.trim().is_empty() {
                        a.display_name.trim().to_string()
                    } else {
                        a.uid.clone()
                    };
                    TrayAccountEntry {
                        uid: a.uid,
                        label,
                        is_current,
                        is_running: is_current,
                    }
                })
                .collect();
            let can_add_account =
                accounts.len() < MAX_MULTI_ACCOUNTS && reg.cached_can_add_account(cx);
            MenuSyncKey {
                lang: sett.lang(),
                sidebar_collapsed: reg.overlay.read(cx).sidebar_collapsed,
                info_open: reg.info.read(cx).show_info,
                anti_peek_on: sett.shell_settings.is_anti_peek_active(),
                logged_in: sess.logged_in,
                accounts,
                can_add_account,
            }
        })
        .unwrap_or(MenuSyncKey {
            lang: Lang::Vi,
            sidebar_collapsed: false,
            info_open: false,
            anti_peek_on: false,
            logged_in: false,
            accounts: Vec::new(),
            can_add_account: true,
        });

    let last = cx
        .try_global::<MenuSyncState>()
        .and_then(|s| s.last_synced.as_ref());
    if !should_resync_menus(last, &key) {
        return;
    }
    let mut slot_uids: [Option<String>; MAX_MULTI_ACCOUNTS] = Default::default();
    for (idx, acct) in key.accounts.iter().take(MAX_MULTI_ACCOUNTS).enumerate() {
        slot_uids[idx] = Some(acct.uid.clone());
    }
    cx.set_global(MenuSyncState {
        last_synced: Some(key.clone()),
        slot_uids,
    });

    #[cfg(not(target_os = "windows"))]
    cx.set_menus(build_app_menus(&key));

    #[cfg(target_os = "macos")]
    cx.set_dock_menu(build_dock_menu_items(
        key.lang,
        key.anti_peek_on,
        &key.accounts,
        key.can_add_account,
        true,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_sync_deduplicates_identical_keys_and_resyncs_on_change() {
        let base = MenuSyncKey {
            lang: Lang::Vi,
            sidebar_collapsed: false,
            info_open: false,
            anti_peek_on: false,
            logged_in: true,
            accounts: Vec::new(),
            can_add_account: true,
        };
        assert!(should_resync_menus(None, &base));
        assert!(!should_resync_menus(Some(&base), &base));

        let toggled_info = MenuSyncKey {
            info_open: true,
            ..base.clone()
        };
        assert!(should_resync_menus(Some(&base), &toggled_info));
        assert!(!should_resync_menus(Some(&toggled_info), &toggled_info));

        let toggled_lang = MenuSyncKey {
            lang: Lang::En,
            ..base
        };
        assert!(should_resync_menus(Some(&toggled_info), &toggled_lang));
    }

    #[test]
    fn dock_menu_items_include_accounts_and_omit_separators_when_disabled() {
        let accounts = vec![
            TrayAccountEntry {
                uid: "111".into(),
                label: "Alice".into(),
                is_current: true,
                is_running: true,
            },
            TrayAccountEntry {
                uid: "222".into(),
                label: "Bob".into(),
                is_current: false,
                is_running: false,
            },
        ];
        let mac_items = build_dock_menu_items(Lang::En, false, &accounts, true, true);
        assert!(mac_items.iter().any(|it| matches!(it, MenuItem::Separator)));

        let action_only = build_dock_menu_items(Lang::En, true, &accounts, true, false);
        assert!(
            action_only
                .iter()
                .all(|it| matches!(it, MenuItem::Action { .. })),
            "non-separator dock menu must contain only MenuItem::Action entries"
        );
        assert_eq!(action_only.len(), 7);
    }

    #[test]
    fn app_menus_build_all_six_top_level_menus_for_both_languages() {
        let accounts = vec![TrayAccountEntry {
            uid: "111".into(),
            label: "Alice".into(),
            is_current: true,
            is_running: true,
        }];
        for lang in [Lang::Vi, Lang::En] {
            let menus = build_app_menus(&MenuSyncKey {
                lang,
                sidebar_collapsed: true,
                info_open: true,
                anti_peek_on: true,
                logged_in: true,
                accounts: accounts.clone(),
                can_add_account: true,
            });
            assert_eq!(menus.len(), 6);
        }
    }
}
