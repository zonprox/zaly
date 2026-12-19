//! Slim 54px frameless navigation dock for Zaly (brand mark, 4 tabs, privacy/settings, bottom profile).

use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{AnyElement, App, Global, KeyDownEvent, SharedString, Window, div, px};
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zalo_domain::model::settings::UpdatePhase;
use zaly_state::{AppEvent, AppRegistry, MainTab, SettingsTab, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar_in_group;
use crate::design::primitives::badge::count_badge;
use crate::design::theme::{Palette, palette_from_app};
use crate::design::tokens::{Elevation, Layout, Radius, TypeScale};

#[derive(Default)]
struct RailClickState {
    last_chat_click: Option<Instant>,
}

impl Global for RailClickState {}

pub fn reset_rail_globals(cx: &mut App) {
    if cx.try_global::<RailClickState>().is_some() {
        *cx.global_mut::<RailClickState>() = RailClickState::default();
    }
}

pub fn rail_tab_label(tab: MainTab, lang: Lang) -> &'static str {
    match tab {
        MainTab::Messages => t(lang, "Tin nhắn", "Messages"),
        MainTab::Contacts => t(lang, "Bạn bè", "Contacts"),
        MainTab::Notifications => t(lang, "Thông báo", "Notifications"),
        MainTab::Trash => t(lang, "Tin nhắn thu hồi & Thùng rác", "Recalled & Trash"),
    }
}

fn format_badge(n: i64) -> Option<String> {
    if n <= 0 {
        None
    } else if n > 99 {
        Some("99+".to_string())
    } else {
        Some(n.to_string())
    }
}

struct RailNavBtnProps {
    id: &'static str,
    tooltip: &'static str,
    kind: IconKind,
    icon_size: f32,
    radius_px: f32,
    active: bool,
    badge: Option<String>,
    subtle_badge: bool,
    pal: Palette,
}

fn rail_nav_btn(
    props: RailNavBtnProps,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let RailNavBtnProps {
        id,
        tooltip,
        kind,
        icon_size,
        radius_px,
        active,
        badge,
        subtle_badge,
        pal,
    } = props;

    let (bg, border, icon_color, hover_bg) = if active {
        (
            pal.rail_active,
            pal.rail_active_border(),
            pal.accent_fg,
            pal.rail_active,
        )
    } else {
        (
            gpui::transparent_black(),
            gpui::transparent_black(),
            pal.rail_fg,
            pal.rail_hover,
        )
    };

    let on_click = Rc::new(on_click);
    let on_key_cb = Rc::clone(&on_click);
    let mut btn = div()
        .id(id)
        .role(gpui::Role::Tab)
        .aria_label(tooltip)
        .aria_selected(active)
        .focusable()
        .tab_stop(true)
        .relative()
        .size(px(40.0))
        .rounded(px(radius_px))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .active(move |s| s.bg(pal.active_subtle))
        .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
        .tooltip(move |window, cx| Tooltip::new(tooltip).build(window, cx))
        .on_key_down(move |ev: &KeyDownEvent, window, cx| {
            let k = ev.keystroke.key.as_str();
            if (k == "enter" || k == "space")
                && !ev.keystroke.modifiers.control
                && !ev.keystroke.modifiers.platform
                && !ev.keystroke.modifiers.alt
            {
                cx.stop_propagation();
                on_key_cb(window, cx);
            }
        })
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
        .when(active, |el| el.shadow(Elevation::control(pal.is_dark)))
        .child(icon(kind, icon_size, icon_color));

    if let Some(label) = badge {
        if subtle_badge {
            let (badge_bg, badge_fg) = (pal.surface3, pal.muted);
            btn = btn.child(
                div().absolute().top(px(-2.0)).right(px(-3.0)).child(
                    count_badge(label, badge_bg, badge_fg, false)
                        .h(px(15.0))
                        .min_w(px(15.0))
                        .px(px(4.0))
                        .text_size(pal.fs(TypeScale::MICRO))
                        .line_height(px(10.0)),
                ),
            );
        } else {
            btn = btn.child(
                div().absolute().top(px(-3.0)).right(px(-4.0)).child(
                    count_badge(label, pal.badge, pal.white(), true)
                        .h(px(16.0))
                        .min_w(px(16.0))
                        .px(px(4.0))
                        .text_size(pal.fs(10.0))
                        .line_height(px(10.0))
                        .border_1()
                        .border_color(pal.rail),
                ),
            );
        }
    }

    btn.into_any_element()
}

/// Build the 64px left vertical navigation rail (4 tabs + top avatar + bottom Settings).
pub fn render_rail(_window: &mut Window, cx: &mut App) -> AnyElement {
    let reg = AppRegistry::cloned(cx);
    let (
        lang,
        pal,
        my_uid,
        avatar,
        me_name,
        current_tab,
        total_unread,
        unseen_notifs,
        trash_count,
        _settings_open,
        has_update_notice,
        update_ready,
        update_version,
        anti_peek_active,
        anti_peek_count,
        app_lock_configured,
    ) = {
        let s = reg.settings.read(cx);
        let sess = reg.session.read(cx);
        let conv = reg.conversation.read(cx);
        let ov = reg.overlay.read(cx);
        let pal = palette_from_app(cx);
        let avatar = if sess.me.avatar.is_empty() {
            sess.qr_avatar.clone()
        } else {
            sess.me.avatar.clone()
        };
        let trash_count = reg
            .chat
            .read(cx)
            .hidden_msgs_cache
            .iter()
            .filter(|item| item.trashed)
            .count() as i64;
        let has_update_notice = s.update_state.has_update_notice();
        let update_ready = matches!(s.update_state.phase, UpdatePhase::ReadyToRestart { .. });
        let update_version = s.update_state.available_version().map(str::to_string);
        let settings_open = crate::features::settings::is_settings_window_open(cx);
        let anti_peek_active = s.shell_settings.is_anti_peek_active();
        let anti_peek_count = s.shell_settings.anti_peek_count();
        let app_lock_configured = sess.app_lock_configured;
        (
            s.lang(),
            pal,
            sess.my_uid.clone(),
            avatar,
            sess.me.name.clone(),
            ov.rail_tab,
            conv.unread_total(),
            reg.social
                .read(cx)
                .unread_notifications_count(&conv.threads) as i64,
            trash_count,
            settings_open,
            has_update_notice,
            update_ready,
            update_version,
            anti_peek_active,
            anti_peek_count,
            app_lock_configured,
        )
    };

    let display_name = if me_name.trim().is_empty() {
        "Zaly".to_string()
    } else {
        me_name.clone()
    };

    let uid_click = my_uid;
    let name_click = me_name;
    let av_click = avatar.clone();
    let me_ring = pal.border_strong;
    let me_tip = SharedString::from(display_name.clone());
    let me_btn = div()
        .id("rail-me")
        .role(gpui::Role::Button)
        .aria_label(me_tip.clone())
        .focusable()
        .tab_stop(true)
        .group("prv-rail-me")
        .relative()
        .size(px(36.0))
        .rounded_full()
        .border_1()
        .border_color(me_ring)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(move |s| s.border_color(pal.accent))
        .active(move |s| s.opacity(0.84))
        .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
        .tooltip(move |window, cx| Tooltip::new(me_tip.clone()).build(window, cx))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            actions::social::open_person_card(
                domain::GroupMember {
                    uid: uid_click.clone(),
                    name: name_click.clone(),
                    avatar: av_click.clone(),
                    ..Default::default()
                },
                cx,
            );
        })
        .child(render_avatar_in_group(
            &avatar,
            &display_name,
            34.0,
            false,
            "prv-rail-me",
            pal,
            cx,
        ));

    let cloud_id = reg.resolve_cloud_id(cx);
    let (active_tid, active_is_cloud) = {
        let conv = reg.conversation.read(cx);
        (
            conv.active.clone(),
            conv.active_thread().is_some_and(|t| t.cloud),
        )
    };
    let cloud_active = current_tab == MainTab::Messages
        && (active_is_cloud
            || cloud_id
                .as_deref()
                .is_some_and(|cid| active_tid.as_deref() == Some(cid)));
    let chat_tab_active = current_tab == MainTab::Messages && !cloud_active;

    let tab_chat = rail_nav_btn(
        RailNavBtnProps {
            id: "rail-tab-chat",
            tooltip: rail_tab_label(MainTab::Messages, lang),
            kind: if chat_tab_active {
                IconKind::ChatFilled
            } else {
                IconKind::Chat
            },
            icon_size: 20.0,
            radius_px: Radius::MD,
            active: chat_tab_active,
            badge: format_badge(total_unread),
            subtle_badge: false,
            pal,
        },
        move |_, cx| {
            let now = Instant::now();
            if cx.try_global::<RailClickState>().is_none() {
                cx.set_global(RailClickState::default());
            }
            let is_double = {
                let st = cx.global_mut::<RailClickState>();
                let hit = st
                    .last_chat_click
                    .is_some_and(|prev| now.duration_since(prev) <= Duration::from_millis(450));
                st.last_chat_click = if hit { None } else { Some(now) };
                hit
            };
            let reg = AppRegistry::cloned(cx);
            reg.info.update(cx, |i, cx| {
                if i.show_info {
                    i.show_info = false;
                    cx.notify();
                }
            });
            let (was_chat, compact_layout, was_open) = {
                let ov = reg.overlay.read(cx);
                (
                    ov.rail_tab == MainTab::Messages,
                    ov.compact_layout,
                    ov.compact_sidebar_open,
                )
            };
            reg.overlay.update(cx, |o, cx| {
                if matches!(o.active_menu, Some(zaly_state::ActiveMenu::ChatHeader)) {
                    o.close_popovers();
                }
                if compact_layout {
                    if was_chat && was_open {
                        o.compact_sidebar_open = false;
                    } else {
                        o.rail_tab = MainTab::Messages;
                        o.compact_sidebar_open = true;
                        o.sidebar_drawer_gen = o.sidebar_drawer_gen.wrapping_add(1);
                    }
                } else {
                    o.rail_tab = MainTab::Messages;
                }
                cx.notify();
            });
            if !compact_layout && was_chat && is_double {
                reg.conversation.update(cx, |c, cx| {
                    c.stranger_filter = false;
                    cx.emit(AppEvent::ScrollSidebarTop);
                    cx.notify();
                });
            }
        },
    );

    let tab_contacts = rail_nav_btn(
        RailNavBtnProps {
            id: "rail-tab-contacts",
            tooltip: rail_tab_label(MainTab::Contacts, lang),
            kind: if current_tab == MainTab::Contacts {
                IconKind::ContactsFilled
            } else {
                IconKind::Contacts
            },
            icon_size: 20.0,
            radius_px: Radius::MD,
            active: current_tab == MainTab::Contacts,
            badge: None,
            subtle_badge: false,
            pal,
        },
        move |_, cx| {
            switch_rail_tab(MainTab::Contacts, cx);
            actions::social::load_contacts_now(cx);
            actions::social::load_friend_requests_now(cx);
        },
    );

    let tab_notifs = rail_nav_btn(
        RailNavBtnProps {
            id: "rail-tab-notifs",
            tooltip: rail_tab_label(MainTab::Notifications, lang),
            kind: if current_tab == MainTab::Notifications {
                IconKind::BellFilled
            } else {
                IconKind::Bell
            },
            icon_size: 20.0,
            radius_px: Radius::MD,
            active: current_tab == MainTab::Notifications,
            badge: format_badge(unseen_notifs),
            subtle_badge: false,
            pal,
        },
        move |_, cx| {
            switch_rail_tab(MainTab::Notifications, cx);
            actions::chat::load_notifications_now(cx);
        },
    );

    let tab_trash = rail_nav_btn(
        RailNavBtnProps {
            id: "rail-tab-trash",
            tooltip: rail_tab_label(MainTab::Trash, lang),
            kind: if current_tab == MainTab::Trash {
                IconKind::TrashFilled
            } else {
                IconKind::Trash
            },
            icon_size: 20.0,
            radius_px: Radius::MD,
            active: current_tab == MainTab::Trash,
            badge: format_badge(trash_count),
            subtle_badge: true,
            pal,
        },
        move |_, cx| {
            switch_rail_tab(MainTab::Trash, cx);
            actions::message_archive::refresh_hidden_msgs_now(cx);
        },
    );

    let settings_open = crate::features::settings::is_settings_window_open(cx);
    let cloud_tip: SharedString = reg
        .conversation
        .read(cx)
        .threads
        .iter()
        .find(|th| th.cloud)
        .map(|th| zalo_domain::model::resolve_cloud_display_name(&th.name, &th.id))
        .unwrap_or_else(|| zalo_domain::model::DEFAULT_MY_DOCUMENTS_NAME.to_string())
        .into();
    let (cld_bg, cld_border, cld_fg, cld_hover_bg) = if cloud_active {
        (
            pal.rail_active,
            pal.rail_active_border(),
            pal.accent_fg,
            pal.rail_active,
        )
    } else {
        (
            gpui::transparent_black(),
            gpui::transparent_black(),
            pal.rail_fg,
            pal.rail_hover,
        )
    };
    let btn_cloud = div()
        .id("rail-btn-cloud")
        .role(gpui::Role::Button)
        .aria_label(cloud_tip.clone())
        .aria_selected(cloud_active)
        .focusable()
        .tab_stop(true)
        .size(px(38.0))
        .rounded(px(10.0))
        .bg(cld_bg)
        .border_1()
        .border_color(cld_border)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(move |s| s.bg(cld_hover_bg))
        .active(move |s| s.bg(pal.active_subtle))
        .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
        .when(cloud_active, |el| {
            el.shadow(Elevation::control(pal.is_dark))
        })
        .tooltip(move |window, cx| Tooltip::new(cloud_tip.clone()).build(window, cx))
        .on_key_down(move |ev: &KeyDownEvent, _, cx| {
            let k = ev.keystroke.key.as_str();
            if (k == "enter" || k == "space")
                && !ev.keystroke.modifiers.control
                && !ev.keystroke.modifiers.platform
                && !ev.keystroke.modifiers.alt
            {
                cx.stop_propagation();
                actions::chat::open_cloud_now(cx);
            }
        })
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            actions::chat::open_cloud_now(cx);
        })
        .child(icon(
            if cloud_active {
                IconKind::CloudFilled
            } else {
                IconKind::Cloud
            },
            18.5,
            cld_fg,
        ));

    let settings_tooltip: SharedString = match update_version.as_deref() {
        Some(ver) if has_update_notice => {
            if lang.is_en() {
                format!("Settings · Update v{ver} available").into()
            } else {
                format!("Cài đặt · Có bản cập nhật v{ver}").into()
            }
        }
        _ => t(lang, "Cài đặt", "Settings").into(),
    };
    let (set_bg, set_border, set_icon_color, set_hover_bg) = if settings_open {
        (
            pal.rail_active,
            pal.rail_active_border(),
            pal.accent_fg,
            pal.rail_active,
        )
    } else {
        (
            gpui::transparent_black(),
            gpui::transparent_black(),
            pal.rail_fg,
            pal.rail_hover,
        )
    };
    let mut btn_settings = div()
        .id("rail-btn-settings")
        .role(gpui::Role::Button)
        .aria_label(settings_tooltip.clone())
        .aria_keyshortcuts(if cfg!(target_os = "macos") {
            "Meta+,"
        } else {
            "Control+,"
        })
        .focusable()
        .tab_stop(true)
        .relative()
        .size(px(38.0))
        .rounded(px(10.0))
        .bg(set_bg)
        .border_1()
        .border_color(set_border)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(move |s| s.bg(set_hover_bg))
        .active(move |s| s.bg(pal.active_subtle))
        .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
        .tooltip(move |window, cx| Tooltip::new(settings_tooltip.clone()).build(window, cx))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            let reg = AppRegistry::cloned(cx);
            let target_tab = if reg.settings.read(cx).update_state.has_update_notice() {
                Some(SettingsTab::System)
            } else {
                None
            };
            reg.overlay.update(cx, |o, cx| {
                o.close_popovers();
                cx.emit(AppEvent::OpenSettingsWindow(target_tab));
                cx.notify();
            });
        })
        .child(icon(IconKind::Settings, 18.0, set_icon_color));

    if has_update_notice {
        let dot_color = if update_ready { pal.green } else { pal.accent };
        btn_settings = btn_settings.child(
            div()
                .absolute()
                .top(px(4.0))
                .right(px(4.0))
                .size(px(8.0))
                .rounded_full()
                .bg(dot_color)
                .border_2()
                .border_color(pal.rail),
        );
    }

    let shortcut_lbl = if cfg!(target_os = "macos") {
        "⌘⇧H"
    } else {
        "Ctrl+Shift+H"
    };
    let anti_peek_tooltip: SharedString = if anti_peek_active {
        if lang.is_en() {
            format!("Anti-peek privacy ON ({anti_peek_count}/5) · {shortcut_lbl}").into()
        } else {
            format!("Chống nhìn trộm ĐANG BẬT ({anti_peek_count}/5) · {shortcut_lbl}").into()
        }
    } else if lang.is_en() {
        format!("Anti-peek privacy OFF · {shortcut_lbl}").into()
    } else {
        format!("Chống nhìn trộm ĐANG TẮT · {shortcut_lbl}").into()
    };
    let (ap_bg, ap_border, ap_fg, ap_hover_bg) = if anti_peek_active {
        (
            pal.accent_soft,
            pal.accent_border(),
            pal.accent_fg,
            pal.accent_hover(),
        )
    } else {
        (
            gpui::transparent_black(),
            gpui::transparent_black(),
            pal.rail_fg,
            pal.rail_hover,
        )
    };
    let mut btn_anti_peek = div()
        .id("rail-btn-anti-peek")
        .role(gpui::Role::Button)
        .aria_label(anti_peek_tooltip.clone())
        .aria_selected(anti_peek_active)
        .focusable()
        .tab_stop(true)
        .relative()
        .size(px(38.0))
        .rounded(px(10.0))
        .bg(ap_bg)
        .border_1()
        .border_color(ap_border)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(move |s| s.bg(ap_hover_bg))
        .active(move |s| s.bg(pal.active_subtle))
        .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
        .tooltip(move |window, cx| Tooltip::new(anti_peek_tooltip.clone()).build(window, cx))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            actions::privacy::toggle_anti_peek_mode(cx);
        })
        .child(icon(
            if anti_peek_active {
                IconKind::EyeOff
            } else {
                IconKind::Eye
            },
            18.0,
            ap_fg,
        ));

    if anti_peek_active {
        btn_anti_peek = btn_anti_peek.child(
            div()
                .absolute()
                .top(px(4.0))
                .right(px(4.0))
                .size(px(8.0))
                .rounded_full()
                .bg(pal.green)
                .border_2()
                .border_color(pal.rail),
        );
    }

    let lock_shortcut = if cfg!(target_os = "macos") {
        "⌘L"
    } else {
        "Ctrl+L"
    };
    let lock_tip: SharedString = if lang.is_en() {
        format!("Lock screen · {lock_shortcut}").into()
    } else {
        format!("Khoá màn hình · {lock_shortcut}").into()
    };
    let btn_lock = if app_lock_configured {
        Some(
            div()
                .id("rail-btn-lock")
                .role(gpui::Role::Button)
                .aria_label(lock_tip.clone())
                .focusable()
                .tab_stop(true)
                .size(px(38.0))
                .rounded(px(10.0))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .cursor_pointer()
                .hover(move |s| s.bg(pal.rail_hover))
                .active(move |s| s.bg(pal.active_subtle))
                .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
                .tooltip(move |window, cx| Tooltip::new(lock_tip.clone()).build(window, cx))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    actions::privacy::lock_app_now(cx);
                })
                .child(icon(IconKind::Lock, 17.5, pal.rail_fg)),
        )
    } else {
        None
    };

    let dock_divider = || div().w(px(22.0)).h(px(1.0)).my(px(4.0)).bg(pal.line_soft);

    div()
        .id("main-rail")
        .w(px(Layout::RAIL_W))
        .h_full()
        .flex_shrink_0()
        .bg(pal.rail)
        .flex()
        .flex_col()
        .items_center()
        .py(px(6.0))
        .gap(px(6.0))
        .child(me_btn)
        .child(dock_divider())
        .child(
            div()
                .id("rail-tablist")
                .role(gpui::Role::TabList)
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.0))
                .child(tab_chat)
                .child(tab_contacts)
                .child(tab_notifs)
                .child(tab_trash),
        )
        .child(dock_divider())
        .child(btn_cloud)
        .child(btn_anti_peek)
        .when_some(btn_lock, |el, b| el.child(b))
        .child(btn_settings)
        .child(div().flex_1())
        .into_any_element()
}

fn switch_rail_tab(target: MainTab, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.info.update(cx, |i, cx| {
        if i.show_info {
            i.show_info = false;
            cx.notify();
        }
    });
    reg.overlay.update(cx, |o, cx| {
        if matches!(o.active_menu, Some(zaly_state::ActiveMenu::ChatHeader)) {
            o.close_popovers();
        }
        let same = o.rail_tab == target;
        if o.compact_layout {
            if same && o.compact_sidebar_open {
                o.compact_sidebar_open = false;
            } else {
                o.rail_tab = target;
                o.compact_sidebar_open = true;
                o.sidebar_drawer_gen = o.sidebar_drawer_gen.wrapping_add(1);
            }
        } else {
            o.rail_tab = target;
        }
        cx.notify();
    });
}
