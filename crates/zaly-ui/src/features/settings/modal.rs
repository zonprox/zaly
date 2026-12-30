//! Settings view (`SettingsModalView`) hosting the 6 settings tabs inside the standalone Settings window.

use std::sync::Arc;

use gpui::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, FontWeight, Render, RenderImage, ScrollHandle, Subscription,
    Window, div, px,
};
use gpui_component::input::{InputEvent, InputState};
use gpui_component::scroll::{Scrollbar, ScrollbarMode};
use gpui_component::text::TextViewState;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::call::VirtualBgPreset;
use zalo_domain::model::settings::{ShellSettingsPatch, UpdatePhase};
use zaly_state::{
    AppRegistry, SettingsTab, actions, media_cache::MediaCache, runtime::SessionSnapshotGuard,
};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::otp_input::{OtpCodeEvent, OtpCodeState};
use crate::design::primitives::stepped_slider::SteppedSliderState;
use crate::design::theme::palette_from_app;
use crate::design::tokens::{Elevation, Radius, TypeScale};

use super::apply_shell_patch;
use super::tabs::hotkeys::collect_all_configured_combos;

fn visible_tabs() -> [SettingsTab; 9] {
    [
        SettingsTab::General,
        SettingsTab::Appearance,
        SettingsTab::Sound,
        SettingsTab::Privacy,
        SettingsTab::CaptureOcr,
        SettingsTab::Hotkeys,
        SettingsTab::QuickReply,
        SettingsTab::Data,
        SettingsTab::System,
    ]
}

fn tab_id(tab: SettingsTab) -> &'static str {
    match tab {
        SettingsTab::General => "set-tab-general",
        SettingsTab::Appearance => "set-tab-appearance",
        SettingsTab::Privacy => "set-tab-privacy",
        SettingsTab::Sound => "set-tab-sound",
        SettingsTab::CaptureOcr => "set-tab-capture-ocr",
        SettingsTab::Hotkeys => "set-tab-hotkeys",
        SettingsTab::Data => "set-tab-data",
        SettingsTab::QuickReply => "set-tab-quickreply",
        SettingsTab::System => "set-tab-system",
    }
}

pub(super) fn tab_label(tab: SettingsTab, lang: Lang) -> &'static str {
    match tab {
        SettingsTab::General => t(lang, "Chung", "General"),
        SettingsTab::Appearance => t(lang, "Giao diện", "Appearance"),
        SettingsTab::Privacy => t(lang, "Riêng tư", "Privacy"),
        SettingsTab::Sound => t(lang, "Âm thanh & Cuộc gọi", "Audio & Calls"),
        SettingsTab::CaptureOcr => t(lang, "Chụp ảnh & OCR", "Capture & OCR"),
        SettingsTab::Hotkeys => t(lang, "Phím tắt", "Hotkeys"),
        SettingsTab::Data => t(lang, "Dữ liệu", "Data"),
        SettingsTab::QuickReply => t(lang, "Phản hồi", "Quick Reply"),
        SettingsTab::System => t(lang, "Hệ thống", "System"),
    }
}

fn tab_icon(tab: SettingsTab) -> IconKind {
    match tab {
        SettingsTab::General => IconKind::Sliders,
        SettingsTab::Appearance => IconKind::Palette,
        SettingsTab::Privacy => IconKind::Shield,
        SettingsTab::Sound => IconKind::Volume,
        SettingsTab::CaptureOcr => IconKind::Camera,
        SettingsTab::Hotkeys => IconKind::Layers,
        SettingsTab::Data => IconKind::Sync,
        SettingsTab::QuickReply => IconKind::Sparkles,
        SettingsTab::System => IconKind::Settings,
    }
}

/// 9-tab Settings view rendered inside the wide independent auxiliary Settings window.
pub struct SettingsModalView {
    tab: SettingsTab,
    pub(super) sound_ring_scroll: ScrollHandle,
    pub(super) sound_noti_scroll: ScrollHandle,
    pub(super) recording_hotkey_id: Option<String>,
    pub(super) playing_file: Option<String>,
    pub(super) playing_seq: u64,
    pub(super) lock_pin_input: Entity<OtpCodeState>,
    pub(super) lock_new_pin_input: Entity<OtpCodeState>,
    pub(super) pin_length_target: usize,
    pub(super) lock_edit_mode: Option<bool>,
    pub(super) pending_auto_lock_mins: Option<u16>,
    pub(super) pending_auto_lock_verify: bool,
    pub(super) pending_auto_lock_guard: Option<SessionSnapshotGuard>,
    pub(super) qr_input: Entity<InputState>,
    pub(super) qr_edit_input: Entity<InputState>,
    pub(super) editing_qr_idx: Option<usize>,
    pub(super) custom_color_open: bool,
    pub(super) picker_hue: f32,
    pub(super) zoom_slider: Entity<SteppedSliderState>,
    pub(super) zoom_input: Entity<InputState>,
    pub(super) wp_opacity_slider: Entity<SteppedSliderState>,
    pub(super) wp_brightness_slider: Entity<SteppedSliderState>,
    pub(super) auto_lock_slider: Entity<SteppedSliderState>,
    pub(super) available_fonts: Vec<String>,
    pub(super) fonts_loading: bool,
    pub(super) fonts_loaded: bool,
    pub(super) font_picker_open: bool,
    pub(super) changelog_open: bool,
    pub(super) changelog_state: Option<Entity<TextViewState>>,
    pub(super) changelog_scroll: ScrollHandle,
    pub(super) audio_device_dropdown: Option<&'static str>,
    pub(super) cam_preview_frame: Option<(u64, Arc<RenderImage>)>,
    pub(super) vbg_preset_thumbs: Vec<(VirtualBgPreset, Arc<RenderImage>)>,
    pub(super) sound_scroll_pending: bool,
    body_scroll: ScrollHandle,
    last_lang: Lang,
    pub(super) last_zoom_pct: u16,
    _subs: Vec<Subscription>,
}

impl SettingsModalView {
    pub fn new_standalone(
        initial_tab: SettingsTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let reg = AppRegistry::cloned(cx);
        let lang = reg.lang(cx);

        let lock_pin_input = cx.new(|cx| OtpCodeState::new(4, window, cx).masked(true));
        let lock_new_pin_input = cx.new(|cx| OtpCodeState::new(4, window, cx).masked(true));
        let zoom_slider = cx.new(SteppedSliderState::new);
        let initial_zoom_pct = reg.settings.read(cx).shell_settings.ui_scale_pct;
        let zoom_input = cx.new(|cx| {
            let mut st = InputState::new(window, cx).placeholder("80..200");
            st.set_value(initial_zoom_pct.to_string(), window, cx);
            st
        });
        let wp_opacity_slider = cx.new(SteppedSliderState::new);
        let wp_brightness_slider = cx.new(SteppedSliderState::new);
        let auto_lock_slider = cx.new(SteppedSliderState::new);
        let qr_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Thêm phản hồi nhanh…",
                "Add quick reply…",
            ))
        });
        let qr_edit_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(lang, "Nội dung phản hồi…", "Reply text…"))
        });

        let subs = vec![
            cx.observe(&reg.overlay, |_, _, cx| cx.notify()),
            cx.observe(&reg.settings, |_, _, cx| cx.notify()),
            cx.observe(&reg.social, |_, _, cx| cx.notify()),
            cx.observe(&reg.session, |this, sess, cx| {
                let (
                    logged_in,
                    app_locked,
                    configured,
                    busy,
                    err_msg,
                    failed_attempts,
                    valid_guard,
                ) = {
                    let s = sess.read(cx);
                    let guard_ok = this
                        .pending_auto_lock_guard
                        .as_ref()
                        .is_some_and(|g| g.is_valid(s));
                    (
                        s.logged_in,
                        s.app_locked,
                        s.app_lock_configured,
                        s.app_lock_busy,
                        s.app_lock_err.clone(),
                        s.app_lock_failed_attempts,
                        guard_ok,
                    )
                };
                if !logged_in || app_locked || !configured {
                    this.lock_edit_mode = None;
                    this.pending_auto_lock_mins = None;
                    this.pending_auto_lock_verify = false;
                    this.pending_auto_lock_guard = None;
                    this.clear_lock_otp_inputs(cx);
                }
                if !logged_in || app_locked {
                    this.editing_qr_idx = None;
                    this.audio_device_dropdown = None;
                    if let Some((_, old_img)) = this.cam_preview_frame.take() {
                        MediaCache::enqueue_external_drops_on_app(cx, vec![old_img]);
                    }
                    actions::call_devices::stop_all_device_tests(cx);
                    if this.playing_file.is_some() {
                        actions::media::stop_sound_preview(cx);
                        this.playing_file = None;
                    }
                } else if this.pending_auto_lock_verify && !busy {
                    this.pending_auto_lock_verify = false;
                    this.pending_auto_lock_guard = None;
                    if valid_guard && configured {
                        if err_msg.is_empty() && failed_attempts == 0 {
                            if let Some(mins) = this.pending_auto_lock_mins.take() {
                                apply_shell_patch(
                                    ShellSettingsPatch {
                                        auto_lock_minutes: Some(mins),
                                        ..Default::default()
                                    },
                                    None,
                                    cx,
                                );
                                let reg = AppRegistry::cloned(cx);
                                let lang = reg.lang(cx);
                                reg.show_toast(
                                    t(
                                        lang,
                                        "Đã cập nhật thời gian tự động khoá",
                                        "Auto-lock timer updated",
                                    ),
                                    false,
                                    cx,
                                );
                            }
                        } else if !err_msg.is_empty() {
                            sess.update(cx, |s, _| {
                                s.app_lock_err.clear();
                            });
                            AppRegistry::cloned(cx).show_toast(err_msg, true, cx);
                        }
                    } else {
                        this.pending_auto_lock_mins = None;
                    }
                }
                cx.notify();
            }),
            cx.observe(&lock_pin_input, |_, _, cx| cx.notify()),
            cx.observe(&lock_new_pin_input, |_, _, cx| cx.notify()),
            cx.observe(&zoom_slider, |_, _, cx| cx.notify()),
            cx.observe(&wp_opacity_slider, |_, _, cx| cx.notify()),
            cx.observe(&wp_brightness_slider, |_, _, cx| cx.notify()),
            cx.observe(&auto_lock_slider, |_, _, cx| cx.notify()),
            cx.subscribe_in(
                &zoom_input,
                window,
                |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.submit_manual_zoom(window, cx);
                    }
                },
            ),
            cx.subscribe_in(
                &lock_pin_input,
                window,
                |this, _, ev: &OtpCodeEvent, window, cx| match ev {
                    OtpCodeEvent::Complete => {
                        if this.lock_edit_mode == Some(true) {
                            this.lock_new_pin_input
                                .update(cx, |inp, cx| inp.focus(window, cx));
                        }
                    }
                    OtpCodeEvent::Submit => {
                        let configured = AppRegistry::get(cx).session.read(cx).app_lock_configured;
                        if !configured {
                            this.submit_set_lock_pin(window, cx);
                        } else if this.pending_auto_lock_mins.is_some() {
                            this.submit_auto_lock_pin(window, cx);
                        } else if this.lock_edit_mode == Some(false) {
                            this.submit_clear_lock_pin(window, cx);
                        } else if this.lock_edit_mode == Some(true) {
                            if !this.lock_new_pin_input.read(cx).is_complete() {
                                this.lock_new_pin_input
                                    .update(cx, |inp, cx| inp.focus(window, cx));
                            } else {
                                this.submit_change_lock_pin(window, cx);
                            }
                        }
                    }
                    OtpCodeEvent::InvalidInput => {
                        let reg = AppRegistry::cloned(cx);
                        let lang = reg.lang(cx);
                        reg.show_toast(
                            t(
                                lang,
                                "Mã khoá chỉ gồm các chữ số 0–9",
                                "Passcode must contain digits 0–9 only",
                            ),
                            true,
                            cx,
                        );
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &lock_new_pin_input,
                window,
                |this, _, ev: &OtpCodeEvent, window, cx| match ev {
                    OtpCodeEvent::Submit if this.lock_edit_mode == Some(true) => {
                        this.submit_change_lock_pin(window, cx);
                    }
                    OtpCodeEvent::InvalidInput => {
                        let reg = AppRegistry::cloned(cx);
                        let lang = reg.lang(cx);
                        reg.show_toast(
                            t(
                                lang,
                                "Mã khoá chỉ gồm các chữ số 0–9",
                                "Passcode must contain digits 0–9 only",
                            ),
                            true,
                            cx,
                        );
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(&qr_input, window, |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.add_quick_reply(window, cx);
                }
            }),
            cx.subscribe_in(
                &qr_edit_input,
                window,
                |this, _, ev: &InputEvent, window, cx| {
                    if matches!(ev, InputEvent::PressEnter { .. }) {
                        this.commit_edit_quick_reply(window, cx);
                    }
                },
            ),
        ];

        if initial_tab == SettingsTab::Privacy {
            if !reg.session.read(cx).app_lock_configured {
                lock_pin_input.update(cx, |inp, cx| inp.focus(window, cx));
            }
            actions::social::load_blocked_users_now(cx);
        }
        if initial_tab == SettingsTab::CaptureOcr {
            if !reg.settings.read(cx).ocr_pack_status_loaded {
                actions::ocr::refresh_ocr_pack_statuses(cx);
            }
            let combos = collect_all_configured_combos(&reg.settings.read(cx).shell_settings);
            actions::screenshot::probe_hotkeys_once(combos, cx);
        } else if initial_tab == SettingsTab::Hotkeys {
            let combos = collect_all_configured_combos(&reg.settings.read(cx).shell_settings);
            actions::screenshot::probe_hotkeys_once(combos, cx);
        } else if initial_tab == SettingsTab::Sound {
            actions::call_devices::refresh_audio_video_devices(cx);
        }

        Self {
            tab: initial_tab,
            sound_ring_scroll: ScrollHandle::new(),
            sound_noti_scroll: ScrollHandle::new(),
            recording_hotkey_id: None,
            playing_file: None,
            playing_seq: 0,
            lock_pin_input,
            lock_new_pin_input,
            pin_length_target: 4,
            lock_edit_mode: None,
            pending_auto_lock_mins: None,
            pending_auto_lock_verify: false,
            pending_auto_lock_guard: None,
            qr_input,
            qr_edit_input,
            editing_qr_idx: None,
            custom_color_open: false,
            picker_hue: 211.0,
            zoom_slider,
            zoom_input,
            wp_opacity_slider,
            wp_brightness_slider,
            auto_lock_slider,
            available_fonts: Vec::new(),
            fonts_loading: false,
            fonts_loaded: false,
            font_picker_open: false,
            changelog_open: false,
            changelog_state: None,
            changelog_scroll: ScrollHandle::new(),
            audio_device_dropdown: None,
            cam_preview_frame: None,
            vbg_preset_thumbs: Vec::new(),
            sound_scroll_pending: initial_tab == SettingsTab::Sound,
            body_scroll: ScrollHandle::new(),
            last_lang: lang,
            last_zoom_pct: initial_zoom_pct,
            _subs: subs,
        }
    }

    pub fn current_tab(&self) -> SettingsTab {
        self.tab
    }

    pub fn set_tab(&mut self, tab: SettingsTab, window: &mut Window, cx: &mut Context<Self>) {
        self.select_tab(tab, cx);
        if tab == SettingsTab::Privacy && !AppRegistry::get(cx).session.read(cx).app_lock_configured
        {
            self.lock_pin_input
                .update(cx, |inp, cx| inp.focus(window, cx));
        }
    }

    fn select_tab(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        if tab != SettingsTab::Sound {
            self.audio_device_dropdown = None;
            if let Some((_, old_img)) = self.cam_preview_frame.take() {
                MediaCache::enqueue_external_drops_on_app(cx, vec![old_img]);
            }
            actions::call_devices::stop_all_device_tests(cx);
            if self.playing_file.is_some() {
                actions::media::stop_sound_preview(cx);
                self.playing_file = None;
            }
        } else {
            self.sound_scroll_pending = true;
            AppRegistry::cloned(cx).settings.update(cx, |s, _| {
                s.sound_scroll_pending = true;
            });
            actions::call_devices::refresh_audio_video_devices(cx);
        }
        if tab != SettingsTab::Hotkeys {
            self.recording_hotkey_id = None;
        }
        if tab != SettingsTab::QuickReply {
            self.editing_qr_idx = None;
        }
        if tab != SettingsTab::General {
            self.font_picker_open = false;
        }
        if tab != SettingsTab::System {
            self.changelog_open = false;
            self.changelog_state = None;
        }
        if tab != SettingsTab::Privacy {
            self.lock_edit_mode = None;
            self.pending_auto_lock_mins = None;
            self.pending_auto_lock_verify = false;
            self.pending_auto_lock_guard = None;
            self.clear_lock_otp_inputs(cx);
        } else if self.tab != SettingsTab::Privacy {
            actions::social::load_blocked_users_now(cx);
        }
        if tab == SettingsTab::CaptureOcr {
            let (need_ocr_load, combos) = {
                let s = AppRegistry::get(cx).settings.read(cx);
                (
                    !s.ocr_pack_status_loaded,
                    collect_all_configured_combos(&s.shell_settings),
                )
            };
            if need_ocr_load {
                actions::ocr::refresh_ocr_pack_statuses(cx);
            }
            actions::screenshot::probe_hotkeys_once(combos, cx);
        } else if tab == SettingsTab::Hotkeys {
            let combos = collect_all_configured_combos(
                &AppRegistry::get(cx).settings.read(cx).shell_settings,
            );
            actions::screenshot::probe_hotkeys_once(combos, cx);
        }
        if self.tab != tab {
            self.tab = tab;
            apply_shell_patch(
                ShellSettingsPatch {
                    last_settings_tab: Some(tab.as_key().to_string()),
                    ..Default::default()
                },
                None,
                cx,
            );
        }
        cx.notify();
    }

    pub fn dismiss_changelog_if_open(&mut self, cx: &mut Context<Self>) -> bool {
        if self.changelog_open {
            self.close_changelog(cx);
            true
        } else {
            false
        }
    }
}

impl Render for SettingsModalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::get(cx);
        let (lang, cfg, hidden_pin_count, update_state) = {
            let s = reg.settings.read(cx);
            let conv = reg.conversation.read(cx);
            (
                s.lang(),
                s.shell_settings.clone(),
                conv.hidden_pin_count(),
                s.update_state.clone(),
            )
        };

        if self.last_zoom_pct != cfg.ui_scale_pct {
            self.last_zoom_pct = cfg.ui_scale_pct;
            self.zoom_input.update(cx, |inp, cx| {
                inp.set_value(cfg.ui_scale_pct.to_string(), window, cx);
            });
        }
        if self.last_lang != lang {
            self.last_lang = lang;
            self.qr_input.update(cx, |inp, cx| {
                inp.set_placeholder(
                    t(
                        lang,
                        "Thêm câu phản hồi nhanh mới (tối đa 5 câu)…",
                        "Add a new quick reply (up to 5)…",
                    ),
                    window,
                    cx,
                );
            });
            self.qr_edit_input.update(cx, |inp, cx| {
                inp.set_placeholder(
                    t(
                        lang,
                        "Nhập nội dung phản hồi nhanh…",
                        "Enter quick reply message…",
                    ),
                    window,
                    cx,
                );
            });
        }

        let pal = palette_from_app(cx);
        let has_update_notice = update_state.has_update_notice();
        let update_ready = matches!(update_state.phase, UpdatePhase::ReadyToRestart { .. });

        let mut nav_list = div()
            .id("settings-nav-tablist")
            .role(Role::TabList)
            .flex()
            .flex_col()
            .gap(px(3.0))
            .px(px(10.0))
            .flex_1();
        for tab_item in visible_tabs() {
            let is_active = self.tab == tab_item;
            let on_tab = cx.listener(move |this, _, _, cx| {
                this.select_tab(tab_item, cx);
            });
            let (row_bg, row_fg, ico_fg) = if is_active {
                (pal.accent_soft, pal.text, pal.accent_fg)
            } else {
                (gpui::transparent_black(), pal.muted, pal.muted)
            };
            let tab_lbl = tab_label(tab_item, lang);
            let mut nav_btn = div()
                .id(tab_id(tab_item))
                .role(Role::Tab)
                .aria_label(tab_lbl)
                .aria_selected(is_active)
                .focusable()
                .tab_stop(true)
                .w_full()
                .h(px(34.0))
                .px(px(10.0))
                .rounded(px(Radius::SM))
                .bg(row_bg)
                .flex()
                .items_center()
                .gap(px(9.0))
                .text_size(pal.fs(TypeScale::BODY))
                .font_weight(if is_active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(row_fg)
                .cursor_pointer()
                .hover(move |s| {
                    if is_active {
                        s
                    } else {
                        s.bg(pal.hover_subtle).text_color(pal.text)
                    }
                })
                .active(move |s| s.bg(pal.active_subtle))
                .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
                .on_click(on_tab)
                .child(icon(tab_icon(tab_item), 15.5, ico_fg))
                .child(div().flex_1().min_w_0().truncate().child(tab_lbl));
            if tab_item == SettingsTab::System && has_update_notice {
                nav_btn = nav_btn.child(
                    div()
                        .size(px(7.0))
                        .rounded_full()
                        .flex_shrink_0()
                        .bg(if update_ready { pal.green } else { pal.accent }),
                );
            }
            nav_list = nav_list.child(nav_btn);
        }

        let nav_sidebar = div()
            .w(px(210.0))
            .h_full()
            .flex_shrink_0()
            .bg(pal.bg2)
            .rounded_bl(px(Radius::MD))
            .overflow_hidden()
            .border_r_1()
            .border_color(pal.line_soft)
            .flex()
            .flex_col()
            .pt(px(10.0))
            .child(nav_list)
            .child(
                div()
                    .px(px(14.0))
                    .py(px(12.0))
                    .border_t_1()
                    .border_color(pal.line_soft)
                    .text_size(pal.fs(TypeScale::CAPTION))
                    .text_color(pal.faint)
                    .child(format!("Zaly v{}", env!("CARGO_PKG_VERSION"))),
            );

        let content_header = div()
            .w_full()
            .h(px(50.0))
            .flex_shrink_0()
            .pl(px(20.0))
            .pr(px(14.0))
            .border_b_1()
            .border_color(pal.line_soft)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .text_size(pal.fs(TypeScale::TITLE2))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.text)
                    .child(tab_label(self.tab, lang)),
            );

        let body: AnyElement = match self.tab {
            SettingsTab::General => self.render_general_tab(lang, &cfg, pal, cx),
            SettingsTab::Appearance => self.render_appearance_tab(lang, &cfg, pal, cx),
            SettingsTab::Privacy => self.render_privacy_tab(lang, &cfg, hidden_pin_count, pal, cx),
            SettingsTab::Sound => self.render_sound_tab(lang, &cfg, pal, cx),
            SettingsTab::CaptureOcr => self.render_capture_ocr_tab(lang, &cfg, pal, cx),
            SettingsTab::Hotkeys => self.render_hotkeys_tab(lang, &cfg, pal, cx),
            SettingsTab::Data => self.render_data_tab(lang, &cfg, pal, cx),
            SettingsTab::QuickReply => self.render_quick_reply_tab(lang, &cfg, pal, cx),
            SettingsTab::System => self.render_system_tab(lang, &cfg, &update_state, pal, cx),
        };

        let body_scrollbar = Scrollbar::vertical(&self.body_scroll).mode(ScrollbarMode::Always);
        let content_pane = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(content_header)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(
                        div()
                            .id("settings-body-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.body_scroll)
                            .px(px(20.0))
                            .pt(px(12.0))
                            .pb(px(22.0))
                            .child(body),
                    )
                    .child(body_scrollbar),
            );

        let mut base = div()
            .relative()
            .size_full()
            .bg(pal.chat_bg)
            .border_t_1()
            .border_color(pal.line_soft)
            .overflow_hidden()
            .flex()
            .flex_row()
            .child(nav_sidebar)
            .child(content_pane);
        if self.changelog_open {
            base = base.child(self.render_changelog_overlay(lang, pal, cx));
        }
        base.into_any_element()
    }
}
