//! Reminders, to-dos, security settings, and danger zone sections for `InfoPanelView`.

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, MouseButton, MouseDownEvent, SharedString, div, px};
use gpui_component::input::Input;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{
    ActiveMenu, ActiveModal, AppRegistry, ReminderDetailState, SideCtxMenu, SideCtxTarget, actions,
};

use crate::design::format::{fmt_time, local_offset_for};
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::checkbox::render_checkbox;
use crate::design::primitives::modal_frame::{CardBtnStyle, action_btn, card_icon_btn};
use crate::design::primitives::privacy::{AntiPeekFlags, mask_content_area_full};
use crate::design::primitives::switch::render_toggle_switch;
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::panel::{ClickHandler, InfoPanelView, SectionHeadProps};

pub(super) struct DangerSectionProps<'a> {
    pub tid: &'a str,
    pub thread_name: &'a str,
    pub is_group: bool,
    pub is_oa: bool,
    pub is_cloud: bool,
    pub is_leader: bool,
    pub lang: Lang,
    pub pal: Palette,
}

fn ttl_label(ttl_ms: i64, lang: Lang) -> &'static str {
    match ttl_ms {
        0 => t(lang, "Không bao giờ", "Never"),
        1..=86_400_000 => t(lang, "1 ngày", "1 day"),
        86_400_001..=604_800_000 => t(lang, "7 ngày", "7 days"),
        _ => t(lang, "30 ngày", "30 days"),
    }
}

impl InfoPanelView {
    pub(super) fn render_reminders_section(
        &self,
        reminders: &[domain::Reminder],
        reminder_delay: i64,
        thread_name: &str,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let flags = AntiPeekFlags::from_app(cx);
        let offset = local_offset_for(Some(cx));
        let mut rem_sec = div()
            .pb(px(10.0))
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(self.render_section_head(
                SectionHeadProps {
                    key: "reminders",
                    title: format!(
                        "{} ({})",
                        t(lang, "Danh sách nhắc hẹn", "Reminders"),
                        reminders.len()
                    ),
                    right_el: None,
                    load_todos_on_open: false,
                    pal,
                },
                cx,
            ));

        if !self.collapsed.contains("reminders") {
            let view_rem_add = cx.entity().clone();
            let mut delay_chips = div().flex().flex_wrap().gap(px(5.0));
            for (vi_l, en_l, mins) in [
                ("+15p", "+15m", 15i64),
                ("+1 giờ", "+1h", 60),
                ("+3 giờ", "+3h", 180),
                ("Ngày mai", "Tomorrow", 1440),
            ] {
                let on = reminder_delay == mins;
                delay_chips = delay_chips.child(
                    div()
                        .id(SharedString::from(format!("info-rem-d-{mins}")))
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded_full()
                        .bg(if on { pal.accent_soft } else { pal.surface2 })
                        .border_1()
                        .border_color(if on { pal.accent } else { pal.border })
                        .text_size(pal.fs(11.0))
                        .text_color(if on { pal.accent_fg } else { pal.text2 })
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            AppRegistry::cloned(cx).info.update(cx, |info, cx| {
                                info.reminder_delay_mins = mins;
                                cx.notify();
                            });
                        })
                        .child(t(lang, vi_l, en_l)),
                );
            }

            rem_sec = rem_sec
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .child(Input::new(&self.reminder_input)),
                        )
                        .child(action_btn(
                            "info-rem-create",
                            t(lang, "Tạo", "Create"),
                            true,
                            false,
                            pal,
                            move |window, cx| {
                                view_rem_add.update(cx, |this, cx| {
                                    actions::productivity::reminder_now(cx);
                                    this.reminder_input
                                        .update(cx, |inp, cx| inp.set_value("", window, cx));
                                });
                            },
                        )),
                )
                .child(delay_chips);

            if reminders.is_empty() {
                rem_sec =
                    rem_sec.child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                        lang,
                        "Chưa có nhắc hẹn",
                        "No reminders yet",
                    )));
            } else {
                for (ri, r) in reminders.iter().enumerate() {
                    let r_open = r.clone();
                    let r_ctx = r.clone();
                    let rid_del = r.id.clone();
                    let creator_nm = thread_name.to_string();
                    let creator_ctx = thread_name.to_string();

                    let rem_card = div()
                        .id(SharedString::from(format!("info-rem-{ri}")))
                        .w_full()
                        .px(px(9.0))
                        .py(px(7.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_mouse_down(MouseButton::Right, move |ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            let x = f32::from(ev.position.x) as f64;
                            let y = f32::from(ev.position.y) as f64;
                            AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                o.close_popovers();
                                o.active_menu = Some(ActiveMenu::SideCtx(SideCtxMenu {
                                    target: SideCtxTarget::Reminder {
                                        id: r_ctx.id.clone(),
                                        title: r_ctx.title.clone(),
                                        ts: r_ctx.ts,
                                        creator: creator_ctx.clone(),
                                    },
                                    x,
                                    y,
                                }));
                                cx.notify();
                            });
                        })
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let reg = AppRegistry::cloned(cx);
                            let l = reg.lang(cx);
                            let due_text = fmt_time(r_open.ts, offset);
                            reg.overlay.update(cx, |o, cx| {
                                o.open_modal(ActiveModal::ReminderDetail(ReminderDetailState {
                                    id: r_open.id.clone(),
                                    title: r_open.title.clone(),
                                    creator: creator_nm.clone(),
                                    created_ts: r_open.ts,
                                    due_text,
                                    due_ts: r_open.ts,
                                    repeat_label: t(l, "Không lặp lại", "Does not repeat")
                                        .to_string(),
                                }));
                                cx.notify();
                            });
                        })
                        .child(icon(IconKind::Clock, 15.0, pal.amber))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(pal.fs(12.0))
                                        .text_color(pal.text)
                                        .truncate()
                                        .child(r.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(pal.fs(11.0))
                                        .text_color(pal.muted)
                                        .child(fmt_time(r.ts, offset)),
                                ),
                        )
                        .when(!rid_del.is_empty(), |el| {
                            el.child(
                                div()
                                    .id(SharedString::from(format!("info-rem-del-{ri}")))
                                    .size(px(22.0))
                                    .rounded(px(Radius::MENU_ITEM))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(pal.danger_alpha(0.18)))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        actions::productivity::reminder_remove_now(
                                            rid_del.clone(),
                                            cx,
                                        );
                                    })
                                    .child(icon(IconKind::Trash, 12.0, pal.danger_fg)),
                            )
                        })
                        .into_any_element();
                    rem_sec = rem_sec.child(mask_content_area_full(
                        rem_card,
                        flags.hide_info,
                        "prv-info-body",
                        0.06,
                        None,
                    ));
                }
            }
        }
        rem_sec.into_any_element()
    }

    pub(super) fn render_todos_section(
        &self,
        todos: &[domain::TodoItem],
        todo_loading: bool,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let flags = AntiPeekFlags::from_app(cx);
        let td_ref_btn = div()
            .id("info-todo-refresh")
            .size(px(22.0))
            .rounded(px(Radius::MENU_ITEM))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(move |s| s.bg(pal.surface3))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                actions::productivity::load_todos_now(cx);
            })
            .child(icon(IconKind::Refresh, 12.0, pal.muted))
            .into_any_element();

        let mut todo_sec = div()
            .pb(px(10.0))
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(self.render_section_head(
                SectionHeadProps {
                    key: "todos",
                    title: format!(
                        "{} ({})",
                        t(lang, "Giao việc (To-Do)", "To-Do"),
                        todos.len()
                    ),
                    right_el: Some(td_ref_btn),
                    load_todos_on_open: true,
                    pal,
                },
                cx,
            ));

        if !self.collapsed.contains("todos") {
            let view_td_add = cx.entity().clone();
            todo_sec = todo_sec.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(Input::new(&self.todo_input)),
                    )
                    .child(action_btn(
                        "info-todo-add",
                        t(lang, "Thêm", "Add"),
                        true,
                        false,
                        pal,
                        move |window, cx| {
                            view_td_add.update(cx, |this, cx| {
                                this.submit_todo(window, cx);
                            });
                        },
                    )),
            );

            if todo_loading && todos.is_empty() {
                todo_sec =
                    todo_sec.child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                        lang,
                        "Đang tải công việc…",
                        "Loading tasks…",
                    )));
            } else if todos.is_empty() {
                todo_sec =
                    todo_sec.child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                        lang,
                        "Chưa có công việc nào",
                        "No tasks yet",
                    )));
            } else {
                for (ti, td) in todos.iter().take(20).enumerate() {
                    let td_id = td.id.clone();
                    let td_del_id = td.id.clone();
                    let done = td.done;

                    let todo_card = div()
                        .id(SharedString::from(format!("info-td-{ti}")))
                        .w_full()
                        .px(px(8.0))
                        .py(px(7.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            actions::productivity::todo_toggle_now(td_id.clone(), !done, cx);
                        })
                        .child(render_checkbox(done, true, pal))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(pal.fs(12.0))
                                .text_color(if done { pal.muted } else { pal.text })
                                .when(done, |el| el.line_through())
                                .truncate()
                                .child(td.content.clone()),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("info-td-del-{ti}")))
                                .size(px(22.0))
                                .rounded(px(Radius::MENU_ITEM))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(pal.danger_alpha(0.18)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    actions::productivity::todo_delete_now(td_del_id.clone(), cx);
                                })
                                .child(icon(IconKind::Trash, 12.0, pal.danger_fg)),
                        )
                        .into_any_element();
                    todo_sec = todo_sec.child(mask_content_area_full(
                        todo_card,
                        flags.hide_info,
                        "prv-info-body",
                        0.06,
                        None,
                    ));
                }
            }
        }
        todo_sec.into_any_element()
    }

    pub(super) fn render_security_section(
        &self,
        tid: &str,
        thread: &domain::Thread,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut sec_security = div()
            .pb(px(10.0))
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(self.render_section_head(
                SectionHeadProps {
                    key: "security",
                    title: t(lang, "Cài đặt bảo mật", "Security settings").to_string(),
                    right_el: None,
                    load_todos_on_open: false,
                    pal,
                },
                cx,
            ));

        if !self.collapsed.contains("security") {
            if !thread.oa && !thread.cloud {
                let cur_ttl = self.auto_del_ttl;
                let ttl_open = self.auto_del_open;
                let view_ttl = cx.entity().clone();
                sec_security = sec_security.child(
                    div()
                        .id("info-ttl-row")
                        .px(px(9.0))
                        .py(px(8.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            view_ttl.update(cx, |this, cx| {
                                this.auto_del_open = !this.auto_del_open;
                                cx.notify();
                            });
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(icon(IconKind::Clock, 15.0, pal.muted))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .text_size(pal.fs(12.0))
                                                .text_color(pal.text)
                                                .child(t(
                                                    lang,
                                                    "Tin nhắn tự xóa",
                                                    "Disappearing messages",
                                                )),
                                        )
                                        .child(
                                            div()
                                                .text_size(pal.fs(11.0))
                                                .text_color(pal.muted)
                                                .child(ttl_label(cur_ttl, lang)),
                                        ),
                                ),
                        )
                        .child(icon(
                            if ttl_open {
                                IconKind::ChevronUp
                            } else {
                                IconKind::ChevronDown
                            },
                            13.0,
                            pal.muted,
                        )),
                );

                if ttl_open {
                    let mut chips = div().flex().flex_wrap().gap(px(5.0));
                    for (vi_l, en_l, val) in [
                        ("Không bao giờ", "Never", 0i64),
                        ("1 ngày", "1 day", 86_400_000i64),
                        ("7 ngày", "7 days", 604_800_000i64),
                        ("30 ngày", "30 days", 2_592_000_000i64),
                    ] {
                        let on = cur_ttl == val;
                        let view_c = cx.entity().clone();
                        let tid_c = tid.to_string();
                        chips = chips.child(
                            div()
                                .id(SharedString::from(format!("info-ttl-{val}")))
                                .px(px(9.0))
                                .py(px(4.0))
                                .rounded_full()
                                .bg(if on { pal.accent_soft } else { pal.surface2 })
                                .border_1()
                                .border_color(if on { pal.accent } else { pal.border })
                                .text_size(pal.fs(12.0))
                                .text_color(if on { pal.accent_fg } else { pal.text2 })
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    let toast_seq = AppRegistry::get(cx).overlay.read(cx).toast.seq;
                                    let tid_pend = tid_c.clone();
                                    view_c.update(cx, |this, cx| {
                                        let prev_ttl = this.auto_del_ttl;
                                        this.prev_auto_del_ttl =
                                            Some((tid_pend, prev_ttl, toast_seq));
                                        this.auto_del_ttl = val;
                                        this.auto_del_open = false;
                                        cx.notify();
                                    });
                                    actions::conv::set_auto_delete_ttl(
                                        tid_c.clone(),
                                        val,
                                        vi_l,
                                        en_l,
                                        cx,
                                    );
                                })
                                .child(t(lang, vi_l, en_l)),
                        );
                    }
                    sec_security = sec_security.child(chips);
                }
            }

            let tid_h = tid.to_string();
            let name_h = thread.name.clone();
            let hid = thread.hidden;
            sec_security = sec_security.child(
                div()
                    .id("info-sec-hide-row")
                    .px(px(9.0))
                    .py(px(8.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        if hid {
                            actions::conv::unhide_conv_now(tid_h.clone(), cx);
                        } else {
                            AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                o.open_modal(ActiveModal::HideConversation {
                                    tid: tid_h.clone(),
                                    name: name_h.clone(),
                                });
                                cx.notify();
                            });
                        }
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(icon(IconKind::EyeOff, 15.0, pal.muted))
                            .child(div().text_size(pal.fs(12.0)).text_color(pal.text).child(t(
                                lang,
                                "Ẩn trò chuyện",
                                "Hide conversation",
                            ))),
                    )
                    .child(render_toggle_switch(hid, true, pal)),
            );

            let auto_dl_on = AppRegistry::get(cx)
                .settings
                .read(cx)
                .shell_settings
                .auto_download_threads
                .contains(tid);
            let tid_ad = tid.to_string();
            sec_security = sec_security.child(
                div()
                    .id("info-sec-autodl-row")
                    .px(px(9.0))
                    .py(px(8.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let _ = AppRegistry::cloned(cx).update_shell_settings(
                            &domain::settings::ShellSettingsPatch {
                                toggle_auto_download_thread: Some((tid_ad.clone(), !auto_dl_on)),
                                ..Default::default()
                            },
                            cx,
                        );
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .flex_1()
                            .min_w(px(0.0))
                            .child(icon(IconKind::Download, 15.0, pal.muted))
                            .child(div().text_size(pal.fs(12.0)).text_color(pal.text).child(t(
                                lang,
                                "Tự động tải ảnh/tệp (≤ 20 MB)",
                                "Auto-download media & files (≤ 20 MB)",
                            ))),
                    )
                    .child(render_toggle_switch(auto_dl_on, true, pal)),
            );
        }
        sec_security.into_any_element()
    }

    pub(super) fn render_danger_section(&self, props: DangerSectionProps<'_>) -> AnyElement {
        let DangerSectionProps {
            tid,
            thread_name,
            is_group,
            is_oa,
            is_cloud,
            is_leader,
            lang,
            pal,
        } = props;

        let mut danger = div().flex().flex_col().gap(px(6.0));
        let danger_row = |id: &'static str,
                          kind: IconKind,
                          lbl: &'static str,
                          on_click: ClickHandler|
         -> AnyElement {
            div()
                .id(id)
                .w_full()
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(Radius::SM))
                .bg(pal.danger_alpha(if pal.is_dark { 0.10 } else { 0.07 }))
                .border_1()
                .border_color(pal.danger_alpha(0.24))
                .flex()
                .items_center()
                .gap(px(8.0))
                .cursor_pointer()
                .hover(|s| s.bg(pal.danger_alpha(0.20)))
                .on_click(move |_, window, cx| {
                    cx.stop_propagation();
                    on_click(window, cx);
                })
                .child(icon(kind, 14.0, pal.danger_fg))
                .child(
                    div()
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.danger_fg)
                        .child(lbl),
                )
                .into_any_element()
        };

        if !is_cloud {
            let tid_d = tid.to_string();
            let nm_d = thread_name.to_string();
            danger = danger.child(danger_row(
                "info-danger-del",
                IconKind::Trash,
                t(lang, "Xoá lịch sử trò chuyện", "Delete chat history"),
                Box::new(move |_, cx| {
                    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                        o.open_modal(ActiveModal::ConfirmThreadAction {
                            tid: tid_d.clone(),
                            kind: "delete".to_string(),
                            label: nm_d.clone(),
                        });
                        cx.notify();
                    });
                }),
            ));
        }

        if is_group {
            let tid_lv = tid.to_string();
            let nm_lv = thread_name.to_string();
            if is_leader {
                let tid_dis = tid.to_string();
                let nm_dis = thread_name.to_string();
                danger = danger.child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(card_icon_btn(
                            "info-danger-leave",
                            IconKind::Logout,
                            t(lang, "Rời nhóm", "Leave"),
                            CardBtnStyle::Danger,
                            pal,
                            move |_, cx| {
                                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                    o.open_modal(ActiveModal::ConfirmThreadAction {
                                        tid: tid_lv.clone(),
                                        kind: "leave".to_string(),
                                        label: nm_lv.clone(),
                                    });
                                    cx.notify();
                                });
                            },
                        ))
                        .child(card_icon_btn(
                            "info-danger-disperse",
                            IconKind::Trash,
                            t(lang, "Giải tán", "Disband"),
                            CardBtnStyle::Danger,
                            pal,
                            move |_, cx| {
                                AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                    o.open_modal(ActiveModal::ConfirmThreadAction {
                                        tid: tid_dis.clone(),
                                        kind: "disperse".to_string(),
                                        label: nm_dis.clone(),
                                    });
                                    cx.notify();
                                });
                            },
                        )),
                );
            } else {
                danger = danger.child(danger_row(
                    "info-danger-leave",
                    IconKind::Logout,
                    t(lang, "Rời nhóm", "Leave Group"),
                    Box::new(move |_, cx| {
                        AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                            o.open_modal(ActiveModal::ConfirmThreadAction {
                                tid: tid_lv.clone(),
                                kind: "leave".to_string(),
                                label: nm_lv.clone(),
                            });
                            cx.notify();
                        });
                    }),
                ));
            }
        } else if !is_oa && !is_cloud {
            let tid_uf = tid.to_string();
            let nm_uf = thread_name.to_string();
            let tid_bl = tid.to_string();
            danger = danger.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(card_icon_btn(
                        "info-danger-unfriend",
                        IconKind::Trash,
                        t(lang, "Huỷ kết bạn", "Unfriend"),
                        CardBtnStyle::Danger,
                        pal,
                        move |_, cx| {
                            actions::social::remove_friend_now(tid_uf.clone(), nm_uf.clone(), cx);
                        },
                    ))
                    .child(card_icon_btn(
                        "info-danger-block",
                        IconKind::Shield,
                        t(lang, "Chặn", "Block"),
                        CardBtnStyle::Danger,
                        pal,
                        move |_, cx| {
                            actions::social::block_friend_now(tid_bl.clone(), true, cx);
                        },
                    )),
            );
        }

        danger.into_any_element()
    }
}
