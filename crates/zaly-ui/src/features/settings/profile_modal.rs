//! Own User Profile modal (`ProfileModalView`).

use gpui::prelude::*;
use gpui::{
    AnyElement, App, AsyncApp, Context, Entity, FontWeight, SharedString, Subscription, Window,
    div, px,
};
use gpui_component::input::{InputEvent, InputState};
use zalo_domain::i18n::t;
use zaly_state::{ActiveModal, AppRegistry, actions, runtime};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::modal_frame::{action_btn, modal_backdrop, modal_header};
use crate::design::theme::{Palette, palette_of};
use crate::design::tokens::Radius;

/// Modal dialog displaying and editing the signed-in user's profile.
pub struct ProfileModalView {
    name_input: Entity<InputState>,
    dob_input: Entity<InputState>,
    gender: i64,
    synced_open: bool,
    last_synced_uid: String,
    last_synced_name: String,
    _subs: Vec<Subscription>,
}

impl ProfileModalView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let (init_name, init_dob, init_gender, lang) = {
            let sess = reg.session.read(cx);
            (
                sess.me.name.clone(),
                sess.me.sdob.clone(),
                if sess.me.gender == 1 { 1 } else { 0 },
                reg.lang(cx),
            )
        };

        let name_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(lang, "Nhập tên hiển thị…", "Enter display name…"))
                .default_value(init_name)
        });
        let dob_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("1996-05-20")
                .default_value(init_dob)
        });

        let subs = vec![
            cx.observe(&reg.overlay, |this, overlay, cx| {
                if !matches!(overlay.read(cx).active_modal, Some(ActiveModal::Profile)) {
                    this.synced_open = false;
                    this.last_synced_uid.clear();
                    this.last_synced_name.clear();
                }
                cx.notify();
            }),
            cx.observe(&reg.session, |this, sess, cx| {
                let s = sess.read(cx);
                if !s.logged_in || s.app_locked {
                    this.synced_open = false;
                    this.last_synced_uid.clear();
                    this.last_synced_name.clear();
                }
                cx.notify();
            }),
            cx.subscribe_in(&name_input, window, |this, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.save_profile(cx);
                }
            }),
            cx.subscribe_in(&dob_input, window, |this, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.save_profile(cx);
                }
            }),
        ];

        Self {
            name_input,
            dob_input,
            gender: init_gender,
            synced_open: false,
            last_synced_uid: String::new(),
            last_synced_name: String::new(),
            _subs: subs,
        }
    }

    fn sync_from_store_if_opened(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reg = AppRegistry::get(cx);
        let (uid, name, dob, gender, lang) = {
            let sess = reg.session.read(cx);
            (
                sess.me.uid.clone(),
                sess.me.name.clone(),
                sess.me.sdob.clone(),
                if sess.me.gender == 1 { 1 } else { 0 },
                reg.lang(cx),
            )
        };
        let late_load = self.last_synced_uid.is_empty()
            && (!uid.is_empty() || (self.last_synced_name.is_empty() && !name.is_empty()));
        if self.synced_open && !late_load {
            return;
        }
        self.gender = gender;
        self.name_input.update(cx, |inp, cx| {
            inp.set_placeholder(
                t(lang, "Nhập tên hiển thị…", "Enter display name…"),
                window,
                cx,
            );
            inp.set_value(name.clone(), window, cx);
        });
        self.dob_input.update(cx, |inp, cx| {
            inp.set_value(dob, window, cx);
        });
        self.last_synced_uid = uid;
        self.last_synced_name = name;
        self.synced_open = true;
    }

    fn save_profile(&mut self, cx: &mut Context<Self>) {
        {
            let s = AppRegistry::get(cx).session.read(cx);
            if !s.logged_in || s.app_locked {
                return;
            }
        }
        let name = self.name_input.read(cx).value().trim().to_string();
        let dob = self.dob_input.read(cx).value().trim().to_string();
        let gender = self.gender;
        if name.is_empty() {
            let reg = AppRegistry::cloned(cx);
            let lang = reg.lang(cx);
            reg.show_toast(
                t(
                    lang,
                    "Tên hiển thị không được để trống",
                    "Display name cannot be empty",
                ),
                true,
                cx,
            );
            return;
        }
        actions::auth::update_own_profile_now(name, gender, dob, cx);
    }

    fn pick_and_upload_avatar(&mut self, cx: &mut Context<Self>) {
        let reg = AppRegistry::cloned(cx);
        {
            let s = reg.session.read(cx);
            if !s.logged_in || s.app_locked {
                return;
            }
        }
        let guard = reg.session_guard(cx);
        let lang = reg.lang(cx);
        let title = t(lang, "Chọn ảnh đại diện cá nhân", "Choose profile photo").to_string();
        cx.spawn(async move |_this, cx: &mut AsyncApp| {
            let picked =
                runtime::spawn_bg(
                    async move { runtime::pick_files_native(&title, true, false).await },
                )
                .await;
            if let Ok(files) = picked
                && let Some(path) = files.into_iter().next()
            {
                cx.update(|cx| {
                    let s = reg.session.read(cx);
                    if !guard.is_valid(s) || s.app_locked {
                        return;
                    }
                    let l = reg.lang(cx);
                    reg.show_toast(
                        t(l, "Đang tải ảnh đại diện lên…", "Uploading profile photo…"),
                        false,
                        cx,
                    );
                    actions::auth::upload_own_avatar_now(path, 1.0, 0.0, 0.0, cx);
                });
            }
        })
        .detach();
    }

    fn close(&mut self, cx: &mut Context<Self>) {
        self.synced_open = false;
        self.last_synced_uid.clear();
        self.last_synced_name.clear();
        AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
            o.close_modal();
            cx.notify();
        });
    }
}

fn info_row(label: &'static str, value: String, pal: Palette) -> AnyElement {
    div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .py(px(6.0))
        .border_b_1()
        .border_color(pal.border)
        .child(
            div()
                .text_size(pal.fs(12.0))
                .text_color(pal.muted)
                .child(label),
        )
        .child(
            div()
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.text)
                .truncate()
                .child(SharedString::from(value)),
        )
        .into_any_element()
}

fn gender_chip(
    id: &'static str,
    label: &'static str,
    selected: bool,
    pal: Palette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let (bg, border, fg) = if selected {
        (pal.accent_soft, pal.accent, pal.accent_fg)
    } else {
        (pal.surface2, pal.border, pal.text2)
    };
    div()
        .id(id)
        .flex_1()
        .py(px(7.0))
        .px(px(12.0))
        .rounded(px(Radius::SM))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .text_size(pal.fs(13.0))
        .font_weight(if selected {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(fg)
        .cursor_pointer()
        .hover(move |s| {
            if selected {
                s.bg(pal.accent_soft)
            } else {
                s.bg(pal.surface3)
            }
        })
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
        .when(selected, |d| d.child(icon(IconKind::Check, 13.0, fg)))
        .child(label)
        .into_any_element()
}

impl Render for ProfileModalView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let reg = AppRegistry::get(cx);
        let is_open = matches!(
            reg.overlay.read(cx).active_modal,
            Some(ActiveModal::Profile)
        );
        if !is_open {
            self.synced_open = false;
            self.last_synced_uid.clear();
            self.last_synced_name.clear();
            return div().into_any_element();
        }
        self.sync_from_store_if_opened(window, cx);

        let (lang, pal, me, avatar, uid) = {
            let reg = AppRegistry::get(cx);
            let sess = reg.session.read(cx);
            let s = reg.settings.read(cx);
            let avatar = if sess.me.avatar.is_empty() {
                sess.qr_avatar.clone()
            } else {
                sess.me.avatar.clone()
            };
            let uid = if sess.me.uid.is_empty() {
                sess.my_uid.clone()
            } else {
                sess.me.uid.clone()
            };
            (s.lang(), palette_of(s), sess.me.clone(), avatar, uid)
        };

        let display_name = if me.name.trim().is_empty() {
            t(lang, "Tài khoản Zalo", "Zalo Account").to_string()
        } else {
            me.name.clone()
        };

        let view_close = cx.entity();
        let on_upload_avatar = cx.listener(|this, _, _, cx| {
            this.pick_and_upload_avatar(cx);
        });
        let on_save = cx.listener(|this, _, _, cx| {
            this.save_profile(cx);
        });
        let view_male = cx.entity();
        let view_female = cx.entity();

        let mut info_rows = div().w_full().flex().flex_col();
        let mut has_meta = false;
        if !me.phone.trim().is_empty() {
            has_meta = true;
            info_rows = info_rows.child(info_row(
                t(lang, "Điện thoại", "Phone"),
                me.phone.clone(),
                pal,
            ));
        }
        if !uid.trim().is_empty() {
            has_meta = true;
            info_rows = info_rows.child(info_row("Zalo ID", uid, pal));
        }
        if !me.status.trim().is_empty() {
            has_meta = true;
            info_rows = info_rows.child(info_row(
                t(lang, "Giới thiệu", "Bio"),
                me.status.clone(),
                pal,
            ));
        }

        let av_el = render_avatar(&avatar, &display_name, 68.0, true, pal, cx);
        let card = div()
            .w(px(440.0))
            .max_w(px(460.0))
            .max_h(px(660.0))
            .rounded(px(Radius::SHEET))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(modal_header(
                t(lang, "Hồ sơ cá nhân", "My Profile"),
                pal,
                move |_, cx| {
                    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                        o.close_modal();
                        cx.notify();
                    });
                },
            ))
            .child(
                div()
                    .id("profile-modal-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .p(px(18.0))
                    .flex()
                    .flex_col()
                    .gap(px(16.0))
                    .child(
                        div()
                            .w_full()
                            .p(px(14.0))
                            .rounded(px(Radius::PANEL))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(14.0))
                            .child(av_el)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(pal.fs(16.0))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(pal.text)
                                            .truncate()
                                            .child(display_name),
                                    )
                                    .child(
                                        div().text_size(pal.fs(12.0)).text_color(pal.green).child(t(
                                            lang,
                                            "Đang hoạt động",
                                            "Online",
                                        )),
                                    )
                                    .child(
                                        div()
                                            .id("profile-upload-avatar")
                                            .mt(px(2.0))
                                            .px(px(10.0))
                                            .py(px(5.0))
                                            .rounded(px(Radius::SM))
                                            .bg(pal.accent_soft)
                                            .border_1()
                                            .border_color(pal.accent_border())
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .w(px(156.0))
                                            .justify_center()
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(pal.accent_hover()))
                                            .on_click(on_upload_avatar)
                                            .child(icon(IconKind::Camera, 13.0, pal.accent_fg))
                                            .child(
                                                div()
                                                    .text_size(pal.fs(12.0))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(pal.accent_fg)
                                                    .child(t(
                                                        lang,
                                                        "Đổi ảnh đại diện",
                                                        "Change photo",
                                                    )),
                                            ),
                                    ),
                            ),
                    )
                    .when(has_meta, |d| {
                        d.child(
                            div()
                                .w_full()
                                .px(px(12.0))
                                .py(px(4.0))
                                .rounded(px(Radius::LG))
                                .bg(pal.surface2)
                                .border_1()
                                .border_color(pal.border)
                                .child(info_rows),
                        )
                    })
                    .child(
                        div()
                            .w_full()
                            .p(px(14.0))
                            .rounded(px(Radius::LG))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .flex_col()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(icon(IconKind::Edit, 14.0, pal.accent_fg))
                                    .child(
                                        div()
                                            .text_size(pal.fs(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.text)
                                            .child(t(lang, "Chỉnh sửa thông tin", "Edit profile")),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.0))
                                    .child(
                                        div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                                            lang,
                                            "Tên hiển thị",
                                            "Display name",
                                        )),
                                    )
                                    .child(
                                        gpui_component::input::Input::new(&self.name_input)
                                            .w_full(),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.0))
                                    .child(
                                        div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                                            lang,
                                            "Giới tính",
                                            "Gender",
                                        )),
                                    )
                                    .child(
                                        div()
                                            .w_full()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.0))
                                            .child(gender_chip(
                                                "profile-gender-male",
                                                t(lang, "Nam", "Male"),
                                                self.gender == 0,
                                                pal,
                                                move |_, cx| {
                                                    view_male.update(cx, |this, cx| {
                                                        this.gender = 0;
                                                        cx.notify();
                                                    });
                                                },
                                            ))
                                            .child(gender_chip(
                                                "profile-gender-female",
                                                t(lang, "Nữ", "Female"),
                                                self.gender == 1,
                                                pal,
                                                move |_, cx| {
                                                    view_female.update(cx, |this, cx| {
                                                        this.gender = 1;
                                                        cx.notify();
                                                    });
                                                },
                                            )),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.0))
                                    .child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(
                                        t(lang, "Ngày sinh (YYYY-MM-DD)", "Birthday (YYYY-MM-DD)"),
                                    ))
                                    .child(
                                        gpui_component::input::Input::new(&self.dob_input).w_full(),
                                    ),
                            )
                            .child(
                                div()
                                    .mt(px(4.0))
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap(px(8.0))
                                    .child(action_btn(
                                        "profile-close-btn",
                                        t(lang, "Đóng", "Close"),
                                        false,
                                        false,
                                        pal,
                                        move |_, cx| {
                                            AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                                o.close_modal();
                                                cx.notify();
                                            });
                                        },
                                    ))
                                    .child(
                                        div()
                                            .id("profile-save-btn")
                                            .px(px(14.0))
                                            .py(px(7.0))
                                            .rounded(px(Radius::SM))
                                            .bg(pal.accent)
                                            .text_color(pal.accent_ink)
                                            .text_size(pal.fs(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(pal.accent2))
                                            .on_click(on_save)
                                            .child(t(lang, "Lưu thay đổi", "Save changes")),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.muted)
                                    .child(t(lang, "Tài khoản & dữ liệu", "Account & data")),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(8.0))
                                    .child({
                                        let fg = pal.accent_fg;
                                        div()
                                            .id("profile-open-sync")
                                            .px(px(11.0))
                                            .py(px(7.0))
                                            .rounded(px(Radius::SM))
                                            .bg(pal.accent_soft)
                                            .border_1()
                                            .border_color(pal.accent_border())
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .text_size(pal.fs(12.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(fg)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(pal.accent_hover()))
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                AppRegistry::cloned(cx).overlay.update(
                                                    cx,
                                                    |o, cx| {
                                                        o.open_modal(ActiveModal::Sync);
                                                        cx.notify();
                                                    },
                                                );
                                                actions::sync::sync_check(cx);
                                            })
                                            .child(icon(IconKind::Cloud, 13.5, fg))
                                            .child(t(lang, "Đồng bộ tin nhắn", "Sync messages"))
                                    })
                                    .child({
                                        let fg = pal.purple_fg();
                                        div()
                                            .id("profile-open-storage")
                                            .px(px(11.0))
                                            .py(px(7.0))
                                            .rounded(px(Radius::SM))
                                            .bg(pal.purple_alpha(if pal.is_dark {
                                                0.14
                                            } else {
                                                0.08
                                            }))
                                            .border_1()
                                            .border_color(pal.purple_alpha(0.26))
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .text_size(pal.fs(12.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(fg)
                                            .cursor_pointer()
                                            .hover(move |s| {
                                                s.bg(pal.purple_alpha(if pal.is_dark {
                                                    0.22
                                                } else {
                                                    0.15
                                                }))
                                            })
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                AppRegistry::cloned(cx).overlay.update(
                                                    cx,
                                                    |o, cx| {
                                                        o.open_modal(ActiveModal::Storage);
                                                        cx.notify();
                                                    },
                                                );
                                            })
                                            .child(icon(IconKind::PieChart, 13.5, fg))
                                            .child(t(lang, "Dung lượng", "Storage"))
                                    })
                                    .child(
                                        div()
                                            .id("profile-open-settings")
                                            .px(px(11.0))
                                            .py(px(7.0))
                                            .rounded(px(Radius::SM))
                                            .bg(pal.surface2)
                                            .border_1()
                                            .border_color(pal.border)
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .text_size(pal.fs(12.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.text)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(pal.surface3))
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                AppRegistry::cloned(cx).overlay.update(
                                                    cx,
                                                    |o, cx| {
                                                        o.close_modal();
                                                        cx.emit(zaly_state::AppEvent::OpenSettingsWindow(None));
                                                        cx.notify();
                                                    },
                                                );
                                            })
                                            .child(icon(IconKind::Settings, 13.5, pal.muted))
                                            .child(t(lang, "Cài đặt Zaly", "Zaly Settings")),
                                    )
                                    .child(
                                        div()
                                            .id("profile-open-logout")
                                            .px(px(11.0))
                                            .py(px(7.0))
                                            .rounded(px(Radius::SM))
                                            .bg(pal.danger_alpha(if pal.is_dark {
                                                0.14
                                            } else {
                                                0.08
                                            }))
                                            .border_1()
                                            .border_color(pal.danger_alpha(0.28))
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .text_size(pal.fs(12.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.danger_fg)
                                            .cursor_pointer()
                                            .hover(|s| s.bg(pal.danger_alpha(0.20)))
                                            .on_click(move |_, _, cx| {
                                                cx.stop_propagation();
                                                AppRegistry::cloned(cx).overlay.update(
                                                    cx,
                                                    |o, cx| {
                                                        o.open_modal(ActiveModal::LogoutConfirm);
                                                        cx.notify();
                                                    },
                                                );
                                            })
                                            .child(icon(IconKind::Logout, 13.5, pal.danger_fg))
                                            .child(t(lang, "Đăng xuất", "Log out")),
                                    ),
                            ),
                    ),
            );

        modal_backdrop(
            "profile-modal-backdrop",
            pal,
            move |_, cx| {
                view_close.update(cx, |this, cx| this.close(cx));
            },
            card,
        )
    }
}

/// Render [`ProfileModalView`] inside the root overlay layer.
pub fn render_profile_modal(view: &Entity<ProfileModalView>) -> AnyElement {
    view.clone().into_any_element()
}
