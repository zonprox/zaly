//! Conversation-operation modals: Hide Conversation (with 4-digit PIN pad),
//! Confirm Thread Action (Delete / Leave / Disband), and Add to Group.

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, FontWeight, SharedString, Window, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{ActiveModal, AppRegistry, actions};

use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::checkbox::render_checkbox;
use crate::design::primitives::modal_frame::{action_btn, modal_backdrop, modal_header};
use crate::design::primitives::otp_input::{OtpCodeInput, OtpCodeSize};
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

use super::{GlobalModalsView, close_active_modal};

/// Synchronize leave-group modal checkbox state when opening a new thread session.
pub(super) fn sync_leave_modal_options(
    last_tid: &mut String,
    leave_silent: &mut bool,
    leave_delete_chat: &mut bool,
    tid: &str,
) -> bool {
    if last_tid.as_str() != tid {
        *last_tid = tid.to_string();
        *leave_silent = false;
        *leave_delete_chat = true;
        true
    } else {
        false
    }
}

impl GlobalModalsView {
    pub(super) fn submit_hide_conv(
        &mut self,
        with_pin: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reg = AppRegistry::cloned(cx);
        let tid = match &reg.overlay.read(cx).active_modal {
            Some(ActiveModal::HideConversation { tid, .. }) => tid.clone(),
            _ => return,
        };
        let lang = reg.lang(cx);
        if with_pin {
            let pin = self.pin_input.read(cx).value().to_string();
            if pin.len() != 4 {
                self.hide_pin_err = t(
                    lang,
                    "Vui lòng nhập đủ 4 chữ số cho mã PIN",
                    "Please enter all 4 digits for the PIN",
                )
                .to_string();
                cx.notify();
                return;
            }
            close_active_modal(cx);
            self.pin_input.update(cx, |inp, cx| {
                inp.clear(cx);
                inp.focus(window, cx);
            });
            self.hide_pin_err.clear();
            actions::conv::hide_conv_now(tid, Some(pin), cx);
        } else {
            close_active_modal(cx);
            self.pin_input.update(cx, |inp, cx| {
                inp.clear(cx);
                inp.focus(window, cx);
            });
            self.hide_pin_err.clear();
            actions::conv::hide_conv_now(tid, None, cx);
        }
    }

    pub(super) fn render_hide_conv_modal(
        &mut self,
        tid: String,
        name: String,
        lang: Lang,
        pal: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.hide_last_tid != tid {
            self.hide_last_tid = tid;
            self.hide_use_pin = true;
            self.hide_pin_err.clear();
            self.pin_input.update(cx, |inp, cx| {
                inp.clear(cx);
                inp.focus(window, cx);
            });
        }

        let pin_ok = self.pin_input.read(cx).is_complete();
        let err_msg = self.hide_pin_err.clone();
        let _ = self.hide_use_pin;

        let desc = if lang.is_en() {
            format!("Hide \"{name}\" from your chat list.")
        } else {
            format!("Ẩn hội thoại \"{name}\" khỏi danh sách tin nhắn.")
        };

        let view_sub_pin = cx.entity().clone();
        let view_sub_nopin = cx.entity().clone();

        let card = div()
            .w(px(460.0))
            .rounded(px(Radius::PANEL))
            .bg(pal.sheet_bg())
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(modal_header(
                t(lang, "Ẩn hội thoại", "Hide conversation"),
                pal,
                move |_, cx| close_active_modal(cx),
            ))
            .child(
                div()
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(div().text_size(pal.fs(13.0)).text_color(pal.muted).child(desc))
                    .child(
                        div()
                            .p(px(12.0))
                            .rounded(px(Radius::LG))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .text_center()
                                    .child(t(
                                        lang,
                                        "Đặt mã ẩn trò chuyện (tuỳ chọn)",
                                        "Set hidden chat PIN (optional)",
                                    )),
                            )
                            .child(
                                div()
                                    .py(px(4.0))
                                    .child(
                                        OtpCodeInput::new(&self.pin_input, pal)
                                            .size(OtpCodeSize::Large)
                                            .error(!err_msg.is_empty()),
                                    ),
                            )
                            .when(!err_msg.is_empty(), |el2| {
                                el2.child(
                                    div()
                                        .text_size(pal.fs(12.0))
                                        .text_color(pal.danger_fg)
                                        .text_center()
                                        .child(err_msg),
                                )
                            })
                            .child(
                                div()
                                    .text_size(pal.fs(12.0))
                                    .text_color(pal.muted)
                                    .text_center()
                                    .child(t(
                                        lang,
                                        "Nhập mã 4 số vào ô Tìm kiếm để mở lại. Bỏ trống để ẩn hoàn toàn.",
                                        "Search your 4-digit PIN to unlock. Leave blank to hide without PIN.",
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .pt(px(10.0))
                            .border_t_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .child(action_btn(
                                "hide-cancel",
                                t(lang, "Huỷ", "Cancel"),
                                false,
                                false,
                                pal,
                                move |_, cx| close_active_modal(cx),
                            ))
                            .child(if pin_ok {
                                action_btn(
                                    "hide-confirm-pin",
                                    t(lang, "Ẩn với mã", "Hide with PIN"),
                                    true,
                                    false,
                                    pal,
                                    move |window, cx| {
                                        view_sub_pin.update(cx, |this, cx| {
                                            this.submit_hide_conv(true, window, cx);
                                        });
                                    },
                                )
                            } else {
                                div()
                                    .px(px(13.0))
                                    .py(px(7.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.surface2)
                                    .border_1()
                                    .border_color(pal.border)
                                    .text_size(pal.fs(13.0))
                                    .text_color(pal.faint)
                                    .opacity(0.6)
                                    .child(t(lang, "Ẩn với mã", "Hide with PIN"))
                                    .into_any_element()
                            })
                            .child(action_btn(
                                "hide-confirm-nopin",
                                t(lang, "Ẩn", "Hide"),
                                true,
                                true,
                                pal,
                                move |window, cx| {
                                    view_sub_nopin.update(cx, |this, cx| {
                                        this.submit_hide_conv(false, window, cx);
                                    });
                                },
                            )),
                    ),
            );

        modal_backdrop(
            "hide-conv-backdrop",
            pal,
            move |_, cx| close_active_modal(cx),
            card,
        )
    }

    pub(super) fn render_confirm_thread_modal(
        &mut self,
        tid: String,
        act: String,
        name: String,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_leave = act == "leave";
        let is_disperse = act == "disperse";
        if is_leave {
            sync_leave_modal_options(
                &mut self.leave_last_tid,
                &mut self.leave_silent,
                &mut self.leave_delete_chat,
                &tid,
            );
        }
        let leave_silent = self.leave_silent;
        let leave_delete_chat = self.leave_delete_chat;

        let title = if is_disperse {
            t(lang, "Giải tán nhóm", "Disband group")
        } else if is_leave {
            t(lang, "Rời khỏi nhóm", "Leave Group")
        } else {
            t(lang, "Xoá hội thoại", "Delete conversation")
        };
        let desc = if is_disperse {
            if lang.is_en() {
                format!("Are you sure you want to disband \"{name}\"? All members will be removed.")
            } else {
                format!(
                    "Bạn có chắc muốn giải tán nhóm \"{name}\"? Toàn bộ thành viên sẽ bị mời ra khỏi nhóm."
                )
            }
        } else if is_leave {
            if lang.is_en() {
                format!("Are you sure you want to leave \"{name}\"?")
            } else {
                format!("Bạn có chắc muốn rời khỏi nhóm \"{name}\"?")
            }
        } else if lang.is_en() {
            format!("All chat history with \"{name}\" on this device will be deleted.")
        } else {
            format!("Toàn bộ lịch sử trò chuyện với \"{name}\" trên thiết bị này sẽ bị xoá.")
        };
        let confirm_lbl = if is_disperse {
            t(lang, "Giải tán nhóm", "Disband group")
        } else if is_leave {
            t(lang, "Rời nhóm", "Leave Group")
        } else {
            t(lang, "Xoá hội thoại", "Delete conversation")
        };

        let card = div()
            .w(px(460.0))
            .rounded(px(Radius::PANEL))
            .bg(pal.sheet_bg())
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(modal_header(title, pal, move |_, cx| {
                close_active_modal(cx)
            }))
            .child(
                div()
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(14.0))
                    .child(
                        div()
                            .text_size(pal.fs(13.0))
                            .text_color(pal.text2)
                            .child(desc),
                    )
                    .when(is_leave, |el| {
                        el.child(
                            div()
                                .p(px(10.0))
                                .rounded(px(Radius::MD))
                                .bg(pal.surface2)
                                .border_1()
                                .border_color(pal.border)
                                .flex()
                                .flex_col()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .id("leave-opt-silent")
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.leave_silent = !this.leave_silent;
                                            cx.notify();
                                        }))
                                        .child(render_checkbox(leave_silent, true, pal))
                                        .child(
                                            div()
                                                .text_size(pal.fs(TypeScale::BODY))
                                                .text_color(pal.text)
                                                .child(t(
                                                    lang,
                                                    "Rời nhóm trong im lặng",
                                                    "Leave silently",
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("leave-opt-delete-chat")
                                        .flex()
                                        .items_center()
                                        .gap(px(8.0))
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.leave_delete_chat = !this.leave_delete_chat;
                                            cx.notify();
                                        }))
                                        .child(render_checkbox(leave_delete_chat, true, pal))
                                        .child(
                                            div()
                                                .text_size(pal.fs(TypeScale::BODY))
                                                .text_color(pal.text)
                                                .child(t(
                                                    lang,
                                                    "Xoá cuộc trò chuyện sau khi rời nhóm",
                                                    "Delete conversation after leaving",
                                                )),
                                        ),
                                ),
                        )
                    })
                    .child(
                        div()
                            .pt(px(10.0))
                            .border_t_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .child(action_btn(
                                "confirm-th-cancel",
                                t(lang, "Huỷ", "Cancel"),
                                false,
                                false,
                                pal,
                                move |_, cx| close_active_modal(cx),
                            ))
                            .child(action_btn(
                                "confirm-th-ok",
                                confirm_lbl,
                                true,
                                true,
                                pal,
                                move |_, cx| {
                                    close_active_modal(cx);
                                    if is_disperse {
                                        actions::group::group_disperse_now(
                                            tid.clone(),
                                            name.clone(),
                                            cx,
                                        );
                                    } else if is_leave {
                                        actions::group::group_leave_now(
                                            tid.clone(),
                                            name.clone(),
                                            leave_silent,
                                            leave_delete_chat,
                                            cx,
                                        );
                                    } else {
                                        actions::conv::delete_thread_now(tid.clone(), cx);
                                    }
                                },
                            )),
                    ),
            );

        modal_backdrop(
            "confirm-thread-backdrop",
            pal,
            move |_, cx| close_active_modal(cx),
            card,
        )
    }

    pub(super) fn render_add_to_group_modal(
        &self,
        uid: String,
        lang: Lang,
        pal: Palette,
        cx: &mut App,
    ) -> AnyElement {
        let reg = AppRegistry::cloned(cx);
        let (groups, user_name) = {
            let conv = reg.conversation.read(cx);
            let groups: Vec<domain::Thread> = conv
                .threads
                .iter()
                .filter(|t| t.group && (!t.hidden || conv.unlocked_hidden.contains(&t.id)))
                .cloned()
                .collect();
            let nm = conv
                .threads
                .iter()
                .find(|t| t.id == uid)
                .map(|t| t.name.clone())
                .unwrap_or_else(|| uid.clone());
            (groups, nm)
        };
        let title = if lang.is_en() {
            format!("Add {user_name} to a group")
        } else {
            format!("Thêm {user_name} vào nhóm")
        };

        let mut list = div()
            .id("atg-list-scroll")
            .max_h(px(300.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(5.0));

        if groups.is_empty() {
            list = list.child(
                div()
                    .py(px(24.0))
                    .text_center()
                    .text_size(pal.fs(12.0))
                    .text_color(pal.muted)
                    .child(t(
                        lang,
                        "Bạn chưa có nhóm chat nào. Hãy tạo nhóm mới.",
                        "You don't have any group chats yet. Create a new one.",
                    )),
            );
        } else {
            for (gi, g) in groups.iter().enumerate() {
                let uid_c = uid.clone();
                let gid_c = g.id.clone();
                let gnm_c = g.name.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("atg-row-{gi}")))
                        .w_full()
                        .px(px(9.0))
                        .py(px(7.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .gap(px(9.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            let allowed = {
                                let conv = AppRegistry::get(cx).conversation.read(cx);
                                conv.is_thread_unlocked(&gid_c)
                            };
                            close_active_modal(cx);
                            if allowed {
                                actions::group::add_user_to_group_now(
                                    uid_c.clone(),
                                    gid_c.clone(),
                                    gnm_c.clone(),
                                    cx,
                                );
                            }
                        })
                        .child(render_avatar(&g.avatar, &g.name, 34.0, false, pal, cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(pal.fs(13.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.text)
                                        .truncate()
                                        .child(g.name.clone()),
                                )
                                .when(g.member > 0, |el| {
                                    el.child(
                                        div().text_size(pal.fs(11.0)).text_color(pal.muted).child(
                                            format!(
                                                "{} {}",
                                                g.member,
                                                t(lang, "thành viên", "members")
                                            ),
                                        ),
                                    )
                                }),
                        ),
                );
            }
        }

        let card = div()
            .w(px(460.0))
            .rounded(px(Radius::PANEL))
            .bg(pal.sheet_bg())
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(modal_header(title, pal, move |_, cx| {
                close_active_modal(cx)
            }))
            .child(
                div()
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(list)
                    .child(
                        div()
                            .pt(px(10.0))
                            .border_t_1()
                            .border_color(pal.border)
                            .flex()
                            .justify_end()
                            .child(action_btn(
                                "atg-create-new",
                                t(lang, "Tạo nhóm mới", "Create New Group"),
                                false,
                                false,
                                pal,
                                move |_, cx| {
                                    let reg = AppRegistry::cloned(cx);
                                    if reg.social.read(cx).friends.is_empty() {
                                        actions::social::load_contacts_now(cx);
                                    }
                                    reg.overlay.update(cx, |o, cx| {
                                        o.open_modal(ActiveModal::CreateGroup);
                                        cx.notify();
                                    });
                                },
                            )),
                    ),
            );

        modal_backdrop(
            "add-to-group-backdrop",
            pal,
            move |_, cx| close_active_modal(cx),
            card,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn leave_modal_options_reset_deterministically_for_each_new_session() {
        let mut last_tid = String::new();
        let mut silent = true;
        let mut delete_chat = false;

        assert!(sync_leave_modal_options(
            &mut last_tid,
            &mut silent,
            &mut delete_chat,
            "g-100"
        ));
        assert_eq!(last_tid, "g-100");
        assert!(!silent);
        assert!(delete_chat);

        // Toggling checkboxes during the same modal session must be preserved on re-render.
        silent = true;
        delete_chat = false;
        assert!(!sync_leave_modal_options(
            &mut last_tid,
            &mut silent,
            &mut delete_chat,
            "g-100"
        ));
        assert!(silent);
        assert!(!delete_chat);

        // Switching to a different group or re-opening after close resets back to (false, true).
        assert!(sync_leave_modal_options(
            &mut last_tid,
            &mut silent,
            &mut delete_chat,
            "g-200"
        ));
        assert!(!silent);
        assert!(delete_chat);
    }
}
