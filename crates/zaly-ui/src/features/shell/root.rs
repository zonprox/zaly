//! Root GPUI Shell orchestrating the entire Zaly UI (Login, 3-pane workspace, overlays, and modals).

use gpui::prelude::*;
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, FontFallbacks, FontWeight, MouseButton,
    Subscription, Window, div, px,
};
use zalo_domain::events::SecurityWarningKind;
use zalo_domain::i18n::t;
use zaly_state::{AppRegistry, MainTab, actions, media_cache};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::title_bar::{
    WindowChromeBarProps, recommended_window_background, render_window_chrome_bar,
};
use crate::design::theme::{
    Palette, palette_of, sync_gpui_component_theme_from_settings, window_appearance_is_dark,
};
use crate::design::tokens::{Elevation, Layout, Radius, TypeScale};
use crate::features::auth::{LockScreenView, render_login};
use crate::features::call::{
    CallPillView, GroupCallInviteModalView, GroupCallPickModalView, render_call_bar,
};
use crate::features::chat::ChatPaneView;
use crate::features::composer::ComposerView;
use crate::features::contacts::{
    ContactManagerModalView, ContactsPaneView, CreateGroupModalView, InviteMembersModalView,
};
use crate::features::info::{InfoPanelView, render_info_panel};
use crate::features::overlays::GlobalModalsView;
use crate::features::overlays::menus::QuickReactView;
use crate::features::picker::PickerView;
use crate::features::settings::{ProfileModalView, StorageModalView};
use crate::features::sidebar::SidebarView;

use super::activity::{
    note_unlocked_or_login_wall_tick, record_user_activity_or_lock, render_activity_sensor,
};
use super::dock_pill::DockPillView;
use super::overlays_layer::DrawerLayerState;
use super::{rail, toast};

const MOBILE_NARROW_BP: f64 = 600.0;
const COMPACT_SIDEBAR_BP: f64 = 900.0;
const OVERLAY_INFO_BP: f64 = 1160.0;

/// Main Zaly GPUI window: switches cleanly between QR Login and the 3-pane workspace
/// while mounting all root-layer popovers, drawers, modals, and the fullscreen Lightbox.
pub struct RootShell {
    focus_handle: FocusHandle,
    pub(super) sidebar: Entity<SidebarView>,
    chat: Entity<ChatPaneView>,
    composer: Entity<ComposerView>,
    picker: Entity<PickerView>,
    pub(super) info: Entity<InfoPanelView>,
    contacts: Entity<ContactsPaneView>,
    pub(super) create_group_modal: Entity<CreateGroupModalView>,
    pub(super) invite_members_modal: Entity<InviteMembersModalView>,
    pub(super) group_call_pick_modal: Entity<GroupCallPickModalView>,
    pub(super) group_call_invite_modal: Entity<GroupCallInviteModalView>,
    pub(super) call_pill: Entity<CallPillView>,
    pub(super) profile_modal: Entity<ProfileModalView>,
    pub(super) storage_modal: Entity<StorageModalView>,
    pub(super) contact_manager: Entity<ContactManagerModalView>,
    pub(super) quick_react: Entity<QuickReactView>,
    pub(super) modals: Entity<GlobalModalsView>,
    dock_pill: Entity<DockPillView>,
    lock_screen: Entity<LockScreenView>,
    pub(super) pending_geom: Option<(f64, f64, f64, f64, f64, bool)>,
    pub(super) last_windowed_bounds: Option<(f64, f64, f64, f64)>,
    pub(super) geom_save_seq: u64,
    pub(super) last_title_unread: i64,
    last_window_title: String,
    last_viewport: (f64, f64),
    last_compact_layout: bool,
    last_show_info: bool,
    last_compact_sidebar_open: bool,
    local_sidebar_anim_gen: u64,
    local_info_anim_gen: u64,
    last_theme: String,
    last_accent: String,
    last_translucent: bool,
    last_high_contrast: bool,
    last_ui_scale_pct: u16,
    last_ui_font_family: Option<String>,
    last_system_dark: bool,
    pub(super) last_session_gen: u64,
    was_locked: bool,
    _subs: Vec<Subscription>,
}

impl RootShell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let focus_handle = cx.focus_handle();

        let sidebar = cx.new(|cx| SidebarView::new(window, cx));
        let chat = cx.new(|cx| ChatPaneView::new(window, cx));
        let composer = cx.new(|cx| ComposerView::new(window, cx));
        let picker = cx.new(|cx| PickerView::new(window, cx));
        let info = cx.new(|cx| InfoPanelView::new(window, cx));
        let contacts = cx.new(|cx| ContactsPaneView::new(window, cx));
        let create_group_modal = cx.new(|cx| CreateGroupModalView::new(window, cx));
        let invite_members_modal = cx.new(|cx| InviteMembersModalView::new(window, cx));
        let group_call_pick_modal = cx.new(|cx| GroupCallPickModalView::new(window, cx));
        let group_call_invite_modal = cx.new(|cx| GroupCallInviteModalView::new(window, cx));
        let call_pill = cx.new(CallPillView::new);
        let profile_modal = cx.new(|cx| ProfileModalView::new(window, cx));
        let storage_modal = cx.new(|cx| StorageModalView::new(window, cx));
        let contact_manager = cx.new(|cx| ContactManagerModalView::new(window, cx));
        let quick_react = cx.new(|cx| QuickReactView::new(window, cx));
        let modals = cx.new(|cx| GlobalModalsView::new(window, cx));
        let dock_pill = cx.new(DockPillView::new);
        let lock_screen = cx.new(|cx| LockScreenView::new(window, cx));

        let initial_windowed_bounds = {
            let (pos, w, h, _) = reg.saved_chat_window_bounds();
            pos.filter(|(x, y)| x.is_finite() && y.is_finite())
                .filter(|_| w.is_finite() && h.is_finite() && w >= 420.0 && h >= 420.0)
                .map(|(x, y)| (x, y, w, h))
        };
        let initial_session_gen = reg.session_gen(cx);
        let subs = Self::setup_subscriptions(&reg, window, cx);

        let initial_sys_dark = window_appearance_is_dark(window.appearance());
        reg.settings.update(cx, |s, _| {
            s.system_is_dark = initial_sys_dark;
        });
        let (
            initial_theme,
            initial_accent,
            initial_translucent,
            initial_high_contrast,
            initial_ui_scale_pct,
            initial_ui_font_family,
        ) = {
            let s = reg.settings.read(cx);
            (
                s.shell_settings.theme.clone(),
                s.shell_settings.accent_color.clone(),
                s.shell_settings.window_translucency,
                s.shell_settings.high_contrast,
                s.shell_settings.ui_scale_pct,
                s.shell_settings.ui_font_family.clone(),
            )
        };
        {
            let sett_snap = reg.settings.read(cx).shell_settings.clone();
            let mut tmp = zaly_state::SettingsStore::new(sett_snap, Default::default());
            tmp.system_is_dark = initial_sys_dark;
            sync_gpui_component_theme_from_settings(&tmp, Some(window), cx);
        }

        Self {
            focus_handle,
            sidebar,
            chat,
            composer,
            picker,
            info,
            contacts,
            create_group_modal,
            invite_members_modal,
            group_call_pick_modal,
            group_call_invite_modal,
            call_pill,
            profile_modal,
            storage_modal,
            contact_manager,
            quick_react,
            modals,
            dock_pill,
            lock_screen,
            pending_geom: None,
            last_windowed_bounds: initial_windowed_bounds,
            geom_save_seq: 0,
            last_title_unread: -1,
            last_window_title: String::new(),
            last_viewport: (0.0, 0.0),
            last_compact_layout: false,
            last_show_info: false,
            last_compact_sidebar_open: false,
            local_sidebar_anim_gen: 0,
            local_info_anim_gen: 0,
            last_theme: initial_theme,
            last_accent: initial_accent,
            last_translucent: initial_translucent,
            last_high_contrast: initial_high_contrast,
            last_ui_scale_pct: initial_ui_scale_pct,
            last_ui_font_family: initial_ui_font_family,
            last_system_dark: initial_sys_dark,
            last_session_gen: initial_session_gen,
            was_locked: false,
            _subs: subs,
        }
    }

    pub(super) fn reset_child_views(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sidebar = cx.new(|cx| SidebarView::new(window, cx));
        self.chat = cx.new(|cx| ChatPaneView::new(window, cx));
        self.composer = cx.new(|cx| ComposerView::new(window, cx));
        self.picker = cx.new(|cx| PickerView::new(window, cx));
        self.info = cx.new(|cx| InfoPanelView::new(window, cx));
        self.contacts = cx.new(|cx| ContactsPaneView::new(window, cx));
        self.create_group_modal = cx.new(|cx| CreateGroupModalView::new(window, cx));
        self.invite_members_modal = cx.new(|cx| InviteMembersModalView::new(window, cx));
        self.group_call_pick_modal = cx.new(|cx| GroupCallPickModalView::new(window, cx));
        self.group_call_invite_modal = cx.new(|cx| GroupCallInviteModalView::new(window, cx));
        self.call_pill = cx.new(CallPillView::new);
        self.profile_modal = cx.new(|cx| ProfileModalView::new(window, cx));
        self.storage_modal = cx.new(|cx| StorageModalView::new(window, cx));
        self.contact_manager = cx.new(|cx| ContactManagerModalView::new(window, cx));
        self.quick_react = cx.new(|cx| QuickReactView::new(window, cx));
        self.modals = cx.new(|cx| GlobalModalsView::new(window, cx));
        self.dock_pill = cx.new(DockPillView::new);
        self.lock_screen = cx.new(|cx| LockScreenView::new(window, cx));
        self.last_title_unread = -1;
        self.last_compact_sidebar_open = false;
        self.last_show_info = false;
        self.was_locked = false;
    }
}

impl Focusable for RootShell {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for RootShell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::cloned(cx);
        if reg.overlay.read(cx).doc_preview.has_pending_drops() {
            let drops = reg
                .overlay
                .update(cx, |o, _| o.doc_preview.take_pending_drops());
            media_cache::MediaCache::enqueue_external_drops_on_app(cx, drops);
        }
        let _ = media_cache::MediaCache::flush_window_drops(window, cx);

        let vp = window.viewport_size();
        let vw = f32::from(vp.width) as f64;
        let vh = f32::from(vp.height) as f64;
        if (vw - self.last_viewport.0).abs() > 1.0 || (vh - self.last_viewport.1).abs() > 1.0 {
            self.last_viewport = (vw, vh);
            reg.overlay.update(cx, |o, _| {
                o.viewport = (vw, vh);
            });
        }

        let is_mobile_narrow = vw > 100.0 && vw < MOBILE_NARROW_BP;
        let is_compact = vw > 100.0 && vw < COMPACT_SIDEBAR_BP;
        let info_overlay = vw > 100.0 && vw < OVERLAY_INFO_BP;
        if is_compact != self.last_compact_layout {
            self.last_compact_layout = is_compact;
            reg.overlay.update(cx, |o, _| {
                o.compact_layout = is_compact;
                if !is_compact {
                    o.compact_sidebar_open = false;
                }
            });
        }

        let (
            logged_in,
            app_locked,
            me_name,
            theme_name,
            accent_color,
            translucent,
            high_contrast,
            ui_scale_pct,
            ui_font_family,
            system_dark,
            lang,
            pal,
            rail_tab,
            has_active,
            show_info,
            compact_sidebar_open,
            sidebar_collapsed,
            sidebar_drawer_gen,
            info_drawer_gen,
            sticker_open,
            active_modal,
            security_warning,
        ) = {
            let sess = reg.session.read(cx);
            let sett = reg.settings.read(cx);
            let ov = reg.overlay.read(cx);
            let mut pal = palette_of(sett);
            pal.reduce_motion = pal.reduce_motion || cx.reduce_motion();
            let pck = reg.picker.read(cx);
            (
                sess.logged_in,
                sess.app_locked,
                sess.me.name.trim().to_string(),
                sett.shell_settings.theme.clone(),
                sett.shell_settings.accent_color.clone(),
                sett.shell_settings.window_translucency,
                sett.shell_settings.high_contrast,
                sett.shell_settings.ui_scale_pct,
                sett.shell_settings.ui_font_family.clone(),
                sett.system_is_dark,
                sett.lang(),
                pal,
                ov.rail_tab,
                reg.conversation.read(cx).active.is_some(),
                reg.info.read(cx).show_info,
                ov.compact_sidebar_open,
                ov.sidebar_collapsed,
                ov.sidebar_drawer_gen,
                ov.info_drawer_gen,
                pck.sticker_open && pck.target == zaly_state::PickerTarget::MainComposer,
                ov.active_modal.clone(),
                ov.security_warning.clone(),
            )
        };

        if self.was_locked && !app_locked {
            reg.touch_user_activity();
            note_unlocked_or_login_wall_tick(cx);
        }
        self.was_locked = app_locked;

        if theme_name != self.last_theme
            || accent_color != self.last_accent
            || translucent != self.last_translucent
            || high_contrast != self.last_high_contrast
            || ui_scale_pct != self.last_ui_scale_pct
            || ui_font_family != self.last_ui_font_family
            || system_dark != self.last_system_dark
        {
            let effective_translucent =
                translucent && !high_contrast && !theme_name.eq_ignore_ascii_case("oled");
            let prev_effective_translucent = self.last_translucent
                && !self.last_high_contrast
                && !self.last_theme.eq_ignore_ascii_case("oled");
            if effective_translucent != prev_effective_translucent {
                window.set_background_appearance(recommended_window_background(
                    effective_translucent,
                ));
            }
            self.last_theme = theme_name;
            self.last_accent = accent_color;
            self.last_translucent = translucent;
            self.last_high_contrast = high_contrast;
            self.last_ui_scale_pct = ui_scale_pct;
            self.last_ui_font_family = ui_font_family;
            self.last_system_dark = system_dark;
            let sett_snap = reg.settings.read(cx).shell_settings.clone();
            let mut tmp = zaly_state::SettingsStore::new(sett_snap, Default::default());
            tmp.system_is_dark = system_dark;
            sync_gpui_component_theme_from_settings(&tmp, Some(window), cx);
        }

        let _ = me_name;
        let title = "Zaly".to_string();
        if title != self.last_window_title {
            self.last_window_title = title.clone();
            window.set_window_title(&title);
        }

        let win_active = window.is_window_active();
        let wrap_window = |content: gpui::AnyElement| -> gpui::AnyElement {
            #[cfg(target_os = "linux")]
            {
                gpui_component::window_border()
                    .child(content)
                    .into_any_element()
            }
            #[cfg(not(target_os = "linux"))]
            {
                content
            }
        };
        let emoji_fallbacks = FontFallbacks::from_fonts(vec![
            "Zalo Emoji".into(),
            "Segoe UI Emoji".into(),
            "Twemoji".into(),
            "Twitter Color Emoji".into(),
            "Apple Color Emoji".into(),
            "Noto Emoji".into(),
            "Noto Sans Symbols 2".into(),
            "Noto Sans Symbols".into(),
            "Symbola".into(),
        ]);

        if !logged_in {
            let toast_el = toast::render_toast(cx);
            let chrome_bar = render_window_chrome_bar(
                WindowChromeBarProps {
                    id: "zaly-login-chrome".into(),
                    title: "".into(),
                    show_sidebar_toggle: false,
                    sidebar_collapsed: false,
                    window_active: win_active,
                    allow_maximize: true,
                    pal,
                    lang,
                    on_toggle_sidebar: None,
                },
                window,
                cx,
            );
            let mut login_root = div()
                .id("zaly-root-login")
                .track_focus(&self.focus_handle)
                .on_key_down(cx.listener(Self::on_key_down))
                .relative()
                .flex()
                .flex_col()
                .size_full()
                .bg(pal.bg)
                .text_color(pal.text)
                .child(chrome_bar)
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.0))
                        .w_full()
                        .child(render_login(window, cx)),
                )
                .when_some(toast_el, |d, el| d.child(el));
            login_root.text_style().font_fallbacks = Some(emoji_fallbacks);
            return wrap_window(login_root.into_any_element());
        }

        if app_locked {
            let chrome_bar = render_window_chrome_bar(
                WindowChromeBarProps {
                    id: "zaly-lock-chrome".into(),
                    title: "".into(),
                    show_sidebar_toggle: false,
                    sidebar_collapsed: false,
                    window_active: win_active,
                    allow_maximize: true,
                    pal,
                    lang,
                    on_toggle_sidebar: None,
                },
                window,
                cx,
            );
            let mut lock_root = div()
                .id("zaly-root-locked")
                .track_focus(&self.focus_handle)
                .on_key_down(cx.listener(Self::on_key_down))
                .relative()
                .flex()
                .flex_col()
                .size_full()
                .bg(pal.bg)
                .text_color(pal.text)
                .child(chrome_bar)
                .child(
                    div()
                        .flex_1()
                        .min_h(px(0.0))
                        .w_full()
                        .child(self.lock_screen.clone()),
                );
            lock_root.text_style().font_fallbacks = Some(emoji_fallbacks);
            return wrap_window(lock_root.into_any_element());
        }

        let with_info = show_info && rail_tab != MainTab::Contacts && has_active;
        let show_sidebar_overlay = is_compact && compact_sidebar_open;
        let show_info_overlay = with_info && info_overlay;

        if show_sidebar_overlay && !self.last_compact_sidebar_open {
            self.local_sidebar_anim_gen = self.local_sidebar_anim_gen.wrapping_add(1);
        }
        self.last_compact_sidebar_open = show_sidebar_overlay;

        if show_info_overlay && !self.last_show_info {
            self.local_info_anim_gen = self.local_info_anim_gen.wrapping_add(1);
            if compact_sidebar_open {
                reg.overlay.update(cx, |o, _| {
                    o.compact_sidebar_open = false;
                });
            }
        }
        self.last_show_info = show_info_overlay;

        let sidebar_anim_key = sidebar_drawer_gen.wrapping_add(self.local_sidebar_anim_gen);
        let info_anim_key = info_drawer_gen.wrapping_add(self.local_info_anim_gen);
        let composer_el = self.composer.clone().into_any_element();
        let picker_el = if sticker_open {
            Some(self.picker.clone().into_any_element())
        } else {
            None
        };
        let chat_el = self.chat.update(cx, |v, cx| {
            v.render_pane(composer_el, picker_el, window, cx)
        });

        let call_bar = render_call_bar(window, cx);

        let reg_kdown = reg.clone();
        let reg_kup = reg.clone();
        let reg_mods = reg.clone();
        let reg_peek = reg.clone();
        let dock_pill_dismiss = self.dock_pill.clone();
        let root_bg = if win_active { pal.bg } else { pal.bg_solid };
        let mut root = div()
            .id("zaly-root-shell")
            .track_focus(&self.focus_handle)
            .capture_key_down(move |_, _, cx| {
                record_user_activity_or_lock(&reg_kdown, cx);
            })
            .capture_key_up(move |_, _, cx| {
                record_user_activity_or_lock(&reg_kup, cx);
            })
            .on_modifiers_changed(move |_, _, cx| {
                record_user_activity_or_lock(&reg_mods, cx);
            })
            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                if reg_peek.overlay.read(cx).dock_peek_open {
                    actions::appearance::set_dock_peek_open(false, cx);
                }
                if dock_pill_dismiss.read(cx).has_open_popover() {
                    dock_pill_dismiss.update(cx, |d, cx| d.close_transient_popovers(cx));
                }
            })
            .on_key_down(cx.listener(Self::on_key_down))
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .bg(root_bg)
            .text_color(pal.text)
            .child(render_activity_sensor(reg.clone()));
        root.text_style().font_fallbacks = Some(emoji_fallbacks);

        let shell_pad = if is_mobile_narrow {
            4.0
        } else {
            Layout::SHELL_PAD
        };
        let shell_gap = if is_mobile_narrow {
            4.0
        } else {
            Layout::SHELL_GAP
        };
        let toggle_collapsed = if is_compact {
            !compact_sidebar_open
        } else {
            sidebar_collapsed
        };
        let ov_toggle = reg.overlay.clone();
        let chrome_bar = render_window_chrome_bar(
            WindowChromeBarProps {
                id: "zaly-workspace-chrome".into(),
                title: title.into(),
                show_sidebar_toggle: true,
                sidebar_collapsed: toggle_collapsed,
                window_active: win_active,
                allow_maximize: true,
                pal,
                lang,
                on_toggle_sidebar: Some(Box::new(move |_, cx| {
                    let compact_now = ov_toggle.read(cx).compact_layout;
                    if compact_now {
                        ov_toggle.update(cx, |o, cx| {
                            o.compact_sidebar_open = !o.compact_sidebar_open;
                            if o.compact_sidebar_open {
                                o.sidebar_drawer_gen = o.sidebar_drawer_gen.wrapping_add(1);
                            }
                            cx.notify();
                        });
                    } else {
                        let next = !ov_toggle.read(cx).sidebar_collapsed;
                        actions::appearance::set_dock_collapsed(next, cx);
                    }
                })),
            },
            window,
            cx,
        );
        root = root.child(chrome_bar);

        let mut body = div()
            .flex()
            .flex_row()
            .flex_1()
            .min_h(px(0.0))
            .min_w(px(0.0))
            .px(px(shell_pad))
            .pb(px(shell_pad))
            .pt(px(0.0))
            .gap(px(shell_gap))
            .overflow_hidden();

        if !is_compact && !sidebar_collapsed {
            body = body
                .child(rail::render_rail(window, cx))
                .child(self.sidebar.clone());
        } else if is_compact && !is_mobile_narrow {
            body = body.child(rail::render_rail(window, cx));
        }

        let mut main_stage = div()
            .relative()
            .flex()
            .flex_row()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .gap(px(shell_gap))
            .overflow_hidden();

        if rail_tab == MainTab::Contacts {
            main_stage = main_stage.child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .overflow_hidden()
                    .child(self.contacts.clone()),
            );
        } else {
            main_stage = main_stage.child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .h_full()
                    .overflow_hidden()
                    .child(chat_el),
            );
            if with_info && !info_overlay {
                main_stage = main_stage.child(render_info_panel(&self.info));
            }
        }

        main_stage = self.mount_compact_drawers(
            main_stage,
            &reg,
            DrawerLayerState {
                show_sidebar_overlay,
                show_info_overlay,
                is_mobile_narrow,
                sidebar_anim_key,
                info_anim_key,
                pal,
            },
            window,
            cx,
        );

        main_stage = main_stage.child(self.dock_pill.clone());

        let content_column = if let Some((warn_kind, warn_detail)) = security_warning {
            div()
                .flex_1()
                .min_w(px(0.0))
                .h_full()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .overflow_hidden()
                .child(render_security_warning_banner(
                    warn_kind,
                    &warn_detail,
                    pal,
                    lang,
                    &reg,
                ))
                .child(main_stage)
                .into_any_element()
        } else {
            main_stage.into_any_element()
        };

        body = body.child(content_column);
        root = root.child(body);
        if let Some(bar) = call_bar {
            root = root.child(bar);
        }
        root = self.mount_root_overlays(root, active_modal, window, cx);

        wrap_window(root.into_any_element())
    }
}

fn render_security_warning_banner(
    kind: SecurityWarningKind,
    detail: &str,
    pal: Palette,
    lang: zalo_domain::i18n::Lang,
    reg: &AppRegistry,
) -> gpui::AnyElement {
    let title = match kind {
        SecurityWarningKind::LegacyUnencryptedSession => t(
            lang,
            "Cảnh báo bảo mật: Phiên đăng nhập chưa được mã hoá bằng khoá hệ thống",
            "Security warning: Session restored from legacy unencrypted storage",
        ),
        SecurityWarningKind::LogoutWipeIncomplete => t(
            lang,
            "Cảnh báo bảo mật: Một phần dữ liệu phiên cũ chưa được xoá hoàn toàn",
            "Security warning: Previous session data wipe was incomplete",
        ),
    };
    let text = if detail.trim().is_empty() {
        title.to_string()
    } else {
        format!("{title} ({detail})")
    };
    let reg_dismiss = reg.clone();
    div()
        .id("zaly-security-warning-banner")
        .w_full()
        .px(px(12.0))
        .py(px(7.0))
        .rounded(px(Radius::MD))
        .bg(pal.amber_alpha(if pal.is_dark { 0.18 } else { 0.14 }))
        .border_1()
        .border_color(pal.amber_alpha(0.38))
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.0))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(icon(IconKind::Shield, 15.0, pal.amber_fg))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(pal.fs(TypeScale::CALLOUT))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text)
                        .truncate()
                        .child(text),
                ),
        )
        .child(
            div()
                .id("zaly-security-warning-dismiss")
                .role(gpui::Role::Button)
                .aria_label(t(lang, "Đóng cảnh báo", "Dismiss Warning"))
                .focusable()
                .tab_stop(true)
                .min_h(px(28.0))
                .px(px(10.0))
                .py(px(4.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .text_size(pal.fs(TypeScale::CAPTION))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.text2)
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .active(move |s| s.bg(pal.active_subtle))
                .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    reg_dismiss.overlay.update(cx, |o, cx| {
                        o.dismiss_security_warning(cx);
                    });
                })
                .child(t(lang, "Đóng", "Dismiss")),
        )
        .into_any_element()
}
