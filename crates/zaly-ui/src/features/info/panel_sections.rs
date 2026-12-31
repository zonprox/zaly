//! Media, files, and links preview accordion sections for `InfoPanelView`.

use std::collections::{HashMap, HashSet};

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, div, px};
use gpui_component::input::Input;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{ActiveModal, AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::{
    GroupAvatarProps, render_avatar_in_group, render_group_avatar_in_group,
};
use crate::design::primitives::modal_frame::action_btn;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_text_dots};
use crate::design::theme::Palette;
use crate::design::tokens::{Elevation, Layout, Radius};

use super::identity_sub;
use super::panel::{ClickHandler, InfoPanelView, SectionHeadProps};

const MIN_CHAT_VIEWPORT_W: f32 = 380.0;

pub(crate) fn clamp_info_panel_width(desired: f32, live_vw: f32, sidebar_collapsed: bool) -> f32 {
    let base = if desired.is_finite() {
        desired
    } else {
        domain::settings::INFO_PANEL_DEFAULT_W
    };
    let max_for_chat = if live_vw > 100.0 {
        let chrome_w = if sidebar_collapsed {
            Layout::SHELL_PAD * 2.0 + Layout::SHELL_GAP
        } else {
            Layout::SHELL_PAD * 2.0 + Layout::RAIL_W + Layout::SIDEBAR_W + Layout::SHELL_GAP * 3.0
        };
        (live_vw - chrome_w - MIN_CHAT_VIEWPORT_W).max(domain::settings::INFO_PANEL_MIN_W)
    } else {
        domain::settings::INFO_PANEL_MAX_W
    };
    let upper = domain::settings::INFO_PANEL_MAX_W.min(max_for_chat);
    base.clamp(domain::settings::INFO_PANEL_MIN_W, upper)
}

pub(super) struct PanelHeroProps<'a> {
    pub tid: &'a str,
    pub thread: &'a domain::Thread,
    pub group: &'a domain::GroupInfo,
    pub avatar_url: &'a str,
    pub group_total: i64,
    pub can_edit_group: bool,
    pub lang: Lang,
    pub pal: Palette,
}

impl InfoPanelView {
    pub(super) fn render_media_preview_section(
        &self,
        photos: &[domain::MediaPhoto],
        avail_w: f32,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut sec_media = div()
            .pb(px(10.0))
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(self.render_section_head(
                SectionHeadProps {
                    key: "media",
                    title: t(lang, "Ảnh/Video", "Photos/Videos").to_string(),
                    right_el: None,
                    load_todos_on_open: false,
                    pal,
                },
                cx,
            ));

        if !self.collapsed.contains("media") {
            if photos.is_empty() {
                sec_media =
                    sec_media.child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                        lang,
                        "Chưa có ảnh/video được chia sẻ trong hội thoại này",
                        "No photos/videos shared in this conversation",
                    )));
            } else {
                let view_all_ph = cx.entity().clone();
                sec_media = sec_media
                    .child(self.render_adaptive_photo_grid(photos, 6, avail_w, pal, cx))
                    .child(
                        div()
                            .id("info-see-all-ph")
                            .w_full()
                            .h(px(30.0))
                            .rounded(px(Radius::SM))
                            .bg(pal.surface2)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(move |_, _, cx| {
                                view_all_ph.update(cx, |this, cx| {
                                    this.archive_tab = Some(0);
                                    cx.notify();
                                });
                            })
                            .child(if photos.len() > 6 {
                                format!("{} ({})", t(lang, "Xem tất cả", "View all"), photos.len())
                            } else {
                                t(lang, "Xem tất cả", "View all").to_string()
                            }),
                    );
            }
        }
        sec_media.into_any_element()
    }

    pub(super) fn render_files_preview_section(
        &self,
        files: &[domain::MediaFile],
        saved_files: &HashMap<String, String>,
        downloading_files: &HashSet<String>,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut sec_files = div()
            .pb(px(10.0))
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(7.0))
            .child(self.render_section_head(
                SectionHeadProps {
                    key: "files",
                    title: t(lang, "File", "Files").to_string(),
                    right_el: None,
                    load_todos_on_open: false,
                    pal,
                },
                cx,
            ));

        if !self.collapsed.contains("files") {
            if files.is_empty() {
                sec_files =
                    sec_files.child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                        lang,
                        "Chưa có file được chia sẻ trong hội thoại này",
                        "No files shared in this conversation",
                    )));
            } else {
                for (i, f) in files.iter().take(3).enumerate() {
                    sec_files = sec_files.child(self.render_file_row(
                        i,
                        f,
                        saved_files,
                        downloading_files,
                        lang,
                        pal,
                        cx,
                    ));
                }
                let view_all_fi = cx.entity().clone();
                sec_files = sec_files.child(
                    div()
                        .id("info-see-all-fi")
                        .w_full()
                        .h(px(30.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            view_all_fi.update(cx, |this, cx| {
                                this.archive_tab = Some(1);
                                cx.notify();
                            });
                        })
                        .child(if files.len() > 3 {
                            format!("{} ({})", t(lang, "Xem tất cả", "View all"), files.len())
                        } else {
                            t(lang, "Xem tất cả", "View all").to_string()
                        }),
                );
            }
        }
        sec_files.into_any_element()
    }

    pub(super) fn render_links_preview_section(
        &self,
        all_links: &[domain::MediaLink],
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut sec_links = div()
            .pb(px(10.0))
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(7.0))
            .child(self.render_section_head(
                SectionHeadProps {
                    key: "links",
                    title: t(lang, "Link", "Links").to_string(),
                    right_el: None,
                    load_todos_on_open: false,
                    pal,
                },
                cx,
            ));

        if !self.collapsed.contains("links") {
            if all_links.is_empty() {
                sec_links =
                    sec_links.child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                        lang,
                        "Chưa có liên kết được chia sẻ trong hội thoại này",
                        "No links shared in this conversation",
                    )));
            } else {
                for (i, l) in all_links.iter().take(3).enumerate() {
                    sec_links = sec_links.child(self.render_link_row(i, l, lang, pal, cx));
                }
                let view_all_lk = cx.entity().clone();
                sec_links = sec_links.child(
                    div()
                        .id("info-see-all-lk")
                        .w_full()
                        .h(px(30.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            view_all_lk.update(cx, |this, cx| {
                                this.archive_tab = Some(2);
                                cx.notify();
                            });
                        })
                        .child(if all_links.len() > 3 {
                            format!(
                                "{} ({})",
                                t(lang, "Xem tất cả", "View all"),
                                all_links.len()
                            )
                        } else {
                            t(lang, "Xem tất cả", "View all").to_string()
                        }),
                );
            }
        }
        sec_links.into_any_element()
    }

    pub(super) fn render_identity_and_quick_row(
        &self,
        props: PanelHeroProps<'_>,
        cx: &mut Context<Self>,
    ) -> (AnyElement, AnyElement) {
        let PanelHeroProps {
            tid,
            thread,
            group,
            avatar_url,
            group_total,
            can_edit_group,
            lang,
            pal,
        } = props;
        let flags = AntiPeekFlags::from_app(cx);
        let is_group = thread.group;
        let is_oa = thread.oa;
        let is_cloud = thread.cloud;

        let hero_av: AnyElement = if is_group {
            let mavs = if group.id == tid && !group.member_avatars.is_empty() {
                group.member_avatars.as_slice()
            } else {
                thread.member_avatars.as_slice()
            };
            let mcnt = group.total.max(thread.member);
            render_group_avatar_in_group(
                GroupAvatarProps {
                    src: avatar_url,
                    name: &thread.name,
                    member_avatars: mavs,
                    member_count: mcnt,
                    size_px: 58.0,
                    ring_color: pal.bg2,
                    pal,
                },
                "prv-info-header",
                cx,
            )
        } else {
            render_avatar_in_group(
                avatar_url,
                &thread.name,
                58.0,
                !is_oa && thread.presence == "online",
                "prv-info-header",
                pal,
                cx,
            )
        };
        let mut av_box = div().relative().child(hero_av);
        if is_group && can_edit_group {
            let gid_up = tid.to_string();
            av_box = av_box.child(
                div()
                    .id("info-grp-av-upload")
                    .absolute()
                    .bottom(px(-2.0))
                    .right(px(-2.0))
                    .size(px(22.0))
                    .rounded_full()
                    .bg(pal.accent)
                    .border_2()
                    .border_color(pal.bg2)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::group::pick_and_upload_group_avatar(gid_up.clone(), cx);
                    })
                    .child(icon(IconKind::Camera, 11.0, pal.accent_ink)),
            );
        }

        let name_block: AnyElement = if self.editing_name {
            let input_el = if is_group {
                Input::new(&self.group_name_input).w_full()
            } else {
                Input::new(&self.alias_input).w_full()
            };
            let view_save = cx.entity().clone();
            let view_cancel = cx.entity().clone();
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(input_el)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .child(action_btn(
                            "info-name-cancel",
                            t(lang, "Huỷ", "Cancel"),
                            false,
                            false,
                            pal,
                            move |_, cx| {
                                view_cancel.update(cx, |this, cx| {
                                    this.editing_name = false;
                                    cx.notify();
                                });
                            },
                        ))
                        .child(action_btn(
                            "info-name-save",
                            t(lang, "Lưu", "Save"),
                            true,
                            false,
                            pal,
                            move |_, cx| {
                                if is_group {
                                    actions::group::rename_group_now(cx);
                                } else {
                                    actions::conv::alias_now(cx);
                                }
                                view_save.update(cx, |this, cx| {
                                    this.editing_name = false;
                                    cx.notify();
                                });
                            },
                        )),
                )
                .into_any_element()
        } else {
            let can_edit_name = (is_group && can_edit_group) || (!is_group && !is_oa && !is_cloud);
            let cur_name = if is_cloud {
                zalo_domain::model::resolve_cloud_display_name(&thread.name, tid)
            } else {
                thread.name.clone()
            };
            let view_ed = cx.entity().clone();
            let hero_name_el = mask_text_dots(
                div()
                    .text_size(pal.fs(15.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.text)
                    .truncate()
                    .child(cur_name.clone())
                    .into_any_element(),
                "••••••",
                flags.hide_names,
                "prv-info-header",
                15.0,
                pal.text,
            );
            div()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .max_w_full()
                .child(hero_name_el)
                .when(can_edit_name, |el| {
                    el.child(
                        div()
                            .id("info-edit-name-btn")
                            .size(px(24.0))
                            .rounded(px(Radius::MENU_ITEM))
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(move |_, window, cx| {
                                let nm = cur_name.clone();
                                view_ed.update(cx, |this, cx| {
                                    if is_group {
                                        this.group_name_input.update(cx, |inp, cx| {
                                            inp.set_value(nm.clone(), window, cx);
                                        });
                                        AppRegistry::cloned(cx)
                                            .info
                                            .update(cx, |info, _| info.group_name_draft = nm);
                                    } else {
                                        this.alias_input.update(cx, |inp, cx| {
                                            inp.set_value(nm.clone(), window, cx);
                                        });
                                        AppRegistry::cloned(cx)
                                            .info
                                            .update(cx, |info, _| info.alias = nm);
                                    }
                                    this.editing_name = true;
                                    cx.notify();
                                });
                            })
                            .child(icon(IconKind::Edit, 13.0, pal.muted)),
                    )
                })
                .into_any_element()
        };

        let mut identity = div()
            .id("info-hero-identity")
            .group("prv-info-header")
            .hover(|s| s)
            .w_full()
            .px(px(14.0))
            .pt(px(14.0))
            .pb(px(10.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.0))
            .child(av_box)
            .child(name_block);

        if is_group && group_total > 0 {
            identity = identity.child(
                div()
                    .text_size(pal.fs(12.0))
                    .text_color(pal.muted)
                    .child(identity_sub(thread, group_total, lang)),
            );
        }

        let quick_btn = |id: &'static str,
                         kind: IconKind,
                         label: &'static str,
                         active: bool,
                         on_click: ClickHandler|
         -> AnyElement {
            div()
                .id(id)
                .flex_1()
                .py(px(4.0))
                .px(px(2.0))
                .rounded(px(Radius::SM))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(6.0))
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface2))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    on_click(window, cx);
                })
                .child(
                    div()
                        .size(px(38.0))
                        .rounded_full()
                        .bg(if active {
                            pal.accent_soft
                        } else {
                            pal.surface2
                        })
                        .border_1()
                        .border_color(if active { pal.accent } else { pal.border })
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(
                            kind,
                            16.0,
                            if active { pal.accent_fg } else { pal.text2 },
                        )),
                )
                .child(
                    div()
                        .text_size(pal.fs(11.0))
                        .line_height(px(13.0))
                        .text_color(if active { pal.accent_fg } else { pal.muted })
                        .text_center()
                        .max_w(px(68.0))
                        .child(label),
                )
                .into_any_element()
        };

        let muted = thread.muted;
        let pinned_t = thread.pinned;
        let hidden_t = thread.hidden;
        let tid_hide = tid.to_string();
        let name_hide = thread.name.clone();
        let tid_fourth = tid.to_string();

        let quick_row = div()
            .w_full()
            .flex_shrink_0()
            .px(px(10.0))
            .pt(px(4.0))
            .pb(px(12.0))
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .items_start()
            .gap(px(4.0))
            .child(quick_btn(
                "info-q-mute",
                if muted {
                    IconKind::Unmute
                } else {
                    IconKind::Mute
                },
                if muted {
                    t(lang, "Bật thông báo", "Unmute")
                } else {
                    t(lang, "Tắt thông báo", "Mute")
                },
                muted,
                Box::new(move |_, cx| {
                    actions::conv::conv_now("mute", !muted, cx);
                }),
            ))
            .child(quick_btn(
                "info-q-pin",
                if pinned_t {
                    IconKind::PinOff
                } else {
                    IconKind::Pin
                },
                if pinned_t {
                    t(lang, "Bỏ ghim", "Unpin")
                } else {
                    t(lang, "Ghim", "Pin")
                },
                pinned_t,
                Box::new(move |_, cx| {
                    actions::conv::conv_now("pin", !pinned_t, cx);
                }),
            ))
            .child(quick_btn(
                "info-q-hide",
                if hidden_t {
                    IconKind::Eye
                } else {
                    IconKind::EyeOff
                },
                if hidden_t {
                    t(lang, "Bỏ ẩn", "Unhide")
                } else {
                    t(lang, "Ẩn trò chuyện", "Hide")
                },
                hidden_t,
                Box::new(move |_, cx| {
                    if hidden_t {
                        actions::conv::unhide_conv_now(tid_hide.clone(), cx);
                    } else {
                        AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                            o.open_modal(ActiveModal::HideConversation {
                                tid: tid_hide.clone(),
                                name: name_hide.clone(),
                            });
                            cx.notify();
                        });
                    }
                }),
            ))
            .child(if is_group {
                quick_btn(
                    "info-q-gset",
                    IconKind::Settings,
                    t(lang, "Quản lý nhóm", "Manage Group"),
                    false,
                    Box::new(move |_, cx| {
                        actions::group::open_group_settings_popup(tid_fourth.clone(), cx);
                    }),
                )
            } else {
                quick_btn(
                    "info-q-mkgrp",
                    IconKind::UserPlus,
                    t(lang, "Tạo nhóm", "New group"),
                    false,
                    Box::new(move |_, cx| {
                        let reg = AppRegistry::cloned(cx);
                        if reg.social.read(cx).friends.is_empty() {
                            actions::social::load_contacts_now(cx);
                        }
                        reg.overlay.update(cx, |o, cx| {
                            o.open_modal(ActiveModal::CreateGroup);
                            cx.notify();
                        });
                    }),
                )
            });

        (identity.into_any_element(), quick_row.into_any_element())
    }

    pub(super) fn handle_resize_move(
        &mut self,
        mx: f32,
        pressed_left: bool,
        live_vw: f32,
        sidebar_collapsed: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((start_x, start_w)) = self.dragging_width else {
            return;
        };
        let next_w = clamp_info_panel_width(start_w + (start_x - mx), live_vw, sidebar_collapsed);
        if !pressed_left {
            self.dragging_width = None;
            self.live_width = None;
            let _ = AppRegistry::cloned(cx).update_shell_settings(
                &domain::settings::ShellSettingsPatch {
                    info_panel_width: Some(next_w),
                    ..Default::default()
                },
                cx,
            );
        } else {
            self.live_width = Some(next_w);
        }
        cx.notify();
    }

    pub(super) fn finish_resize_drag(
        &mut self,
        mx: f32,
        live_vw: f32,
        sidebar_collapsed: bool,
        cx: &mut Context<Self>,
    ) {
        let Some((start_x, start_w)) = self.dragging_width.take() else {
            return;
        };
        let final_w = self.live_width.take().unwrap_or_else(|| {
            clamp_info_panel_width(start_w + (start_x - mx), live_vw, sidebar_collapsed)
        });
        let _ = AppRegistry::cloned(cx).update_shell_settings(
            &domain::settings::ShellSettingsPatch {
                info_panel_width: Some(final_w),
                ..Default::default()
            },
            cx,
        );
        cx.notify();
    }

    pub(super) fn finalize_panel_container(
        &self,
        panel: gpui::Stateful<gpui::Div>,
        info_w: f32,
        is_overlay: bool,
        live_vw: f32,
        sidebar_collapsed: bool,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ent_move = cx.entity().clone();
        let ent_up = cx.entity().clone();
        let dragging_now = self.dragging_width.is_some();
        panel
            .relative()
            .w(px(info_w))
            .h_full()
            .flex_shrink_0()
            .rounded(px(Radius::PANEL))
            .bg(pal.bg2)
            .border_1()
            .border_color(if is_overlay {
                pal.border_strong
            } else {
                pal.border
            })
            .when(is_overlay, |d| {
                d.shadow(Elevation::floating_panel(pal.is_dark))
            })
            .overflow_hidden()
            .flex()
            .flex_col()
            .when(!is_overlay, |d| {
                d.on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
                    if this.dragging_width.is_some() {
                        let mx = f32::from(ev.position.x);
                        let pressed_left = ev.pressed_button == Some(gpui::MouseButton::Left);
                        this.handle_resize_move(mx, pressed_left, live_vw, sidebar_collapsed, cx);
                    }
                }))
                .on_mouse_up(
                    gpui::MouseButton::Left,
                    cx.listener(move |this, ev: &gpui::MouseUpEvent, _, cx| {
                        if this.dragging_width.is_some() {
                            this.finish_resize_drag(
                                f32::from(ev.position.x),
                                live_vw,
                                sidebar_collapsed,
                                cx,
                            );
                        }
                    }),
                )
                .child(
                    div()
                        .id("info-panel-resize-handle")
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(px(6.0))
                        .cursor_col_resize()
                        .hover(move |s| s.bg(pal.accent_alpha(0.35)))
                        .on_mouse_down(
                            gpui::MouseButton::Left,
                            cx.listener(move |this, ev: &gpui::MouseDownEvent, _window, cx| {
                                cx.stop_propagation();
                                if ev.click_count >= 2 {
                                    this.dragging_width = None;
                                    this.live_width = None;
                                    let reset_w = clamp_info_panel_width(
                                        domain::settings::INFO_PANEL_DEFAULT_W,
                                        live_vw,
                                        sidebar_collapsed,
                                    );
                                    let _ = AppRegistry::cloned(cx).update_shell_settings(
                                        &domain::settings::ShellSettingsPatch {
                                            info_panel_width: Some(reset_w),
                                            ..Default::default()
                                        },
                                        cx,
                                    );
                                    cx.notify();
                                } else {
                                    let mx = f32::from(ev.position.x);
                                    this.dragging_width = Some((mx, info_w));
                                    this.live_width = Some(info_w);
                                    cx.notify();
                                }
                            }),
                        ),
                )
                .when(dragging_now, |d| {
                    d.child(
                        gpui::canvas(
                            |_, _, _| {},
                            move |_, _, window, _| {
                                let em = ent_move.clone();
                                window.on_mouse_event(
                                    move |ev: &gpui::MouseMoveEvent, phase, _, cx| {
                                        if phase != gpui::DispatchPhase::Capture
                                            || em.read(cx).dragging_width.is_none()
                                        {
                                            return;
                                        }
                                        let mx = f32::from(ev.position.x);
                                        let pressed_left =
                                            ev.pressed_button == Some(gpui::MouseButton::Left);
                                        em.update(cx, |this, cx| {
                                            this.handle_resize_move(
                                                mx,
                                                pressed_left,
                                                live_vw,
                                                sidebar_collapsed,
                                                cx,
                                            );
                                        });
                                    },
                                );
                                let eu = ent_up.clone();
                                window.on_mouse_event(
                                    move |ev: &gpui::MouseUpEvent, phase, _, cx| {
                                        if phase != gpui::DispatchPhase::Capture
                                            || ev.button != gpui::MouseButton::Left
                                            || eu.read(cx).dragging_width.is_none()
                                        {
                                            return;
                                        }
                                        let mx = f32::from(ev.position.x);
                                        eu.update(cx, |this, cx| {
                                            this.finish_resize_drag(
                                                mx,
                                                live_vw,
                                                sidebar_collapsed,
                                                cx,
                                            );
                                        });
                                    },
                                );
                            },
                        )
                        .absolute()
                        .size(px(0.0)),
                    )
                })
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::clamp_info_panel_width;
    use zalo_domain::model::settings::{INFO_PANEL_DEFAULT_W, INFO_PANEL_MAX_W, INFO_PANEL_MIN_W};

    #[test]
    fn clamp_info_panel_width_respects_bounds_and_min_chat_viewport() {
        assert_eq!(
            clamp_info_panel_width(f32::NAN, 1440.0, false),
            INFO_PANEL_DEFAULT_W
        );
        assert_eq!(
            clamp_info_panel_width(180.0, 1440.0, false),
            INFO_PANEL_MIN_W
        );
        assert_eq!(
            clamp_info_panel_width(900.0, 1600.0, false),
            INFO_PANEL_MAX_W
        );
        // At 1160px with sidebar open (400px chrome + 380px min chat), max info width is 380px.
        assert_eq!(clamp_info_panel_width(640.0, 1160.0, false), 380.0);
        // With sidebar collapsed (24px chrome + 380px min chat), full 640px fits cleanly.
        assert_eq!(clamp_info_panel_width(640.0, 1160.0, true), 640.0);
    }
}
