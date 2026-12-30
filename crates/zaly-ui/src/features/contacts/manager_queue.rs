//! Batch action queue execution and footer controls for [`ContactManagerModalView`].

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, div, px};
use zalo_domain::i18n::{Lang, t};
use zaly_state::{
    AppRegistry,
    actions::conv::{ContactsBatchAction, execute_contacts_batch_step},
};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::checkbox::render_checkbox;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_flex_text_dots, mask_text_dots};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::manager_modal::ContactManagerModalView;

const SEQUENTIAL_API_DELAY_MS: u64 = 700;

pub(super) type ToggleHandler =
    Box<dyn Fn(&mut ContactManagerModalView, &mut Context<ContactManagerModalView>)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BatchAction {
    DeleteChats,
    Unfriend,
    LeaveGroups,
}

#[derive(Clone, Debug)]
pub(super) struct QueueProgress {
    pub action: BatchAction,
    pub done: usize,
    pub total: usize,
    pub ok: usize,
    pub failed: usize,
    pub current_name: String,
    pub last_error: String,
    pub finished: bool,
    pub cancelled: bool,
}

#[derive(Clone, Debug)]
pub(super) struct ManagedRow {
    pub id: String,
    pub name: String,
    pub avatar: String,
    pub is_group: bool,
    pub online: bool,
    pub member_count: i64,
    pub member_avatars: Vec<String>,
    pub total_msgs: i64,
    pub my_msgs: i64,
    pub other_msgs: i64,
    pub last_ts: i64,
    pub label_ids: Vec<i64>,
    pub label_names: Vec<(String, String)>,
}

impl ContactManagerModalView {
    pub(super) fn start_sequential_queue(
        &mut self,
        action: BatchAction,
        targets: Vec<(String, String)>,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty() {
            return;
        }
        let also_delete = self.also_delete_chat;
        let silent = self.silent_leave;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_flag = Some(cancel.clone());
        self.pending_confirm = None;
        let total = targets.len();
        self.progress = Some(QueueProgress {
            action,
            done: 0,
            total,
            ok: 0,
            failed: 0,
            current_name: targets[0].1.clone(),
            last_error: String::new(),
            finished: false,
            cancelled: false,
        });
        cx.notify();

        let reg = AppRegistry::cloned(cx);
        let guard = reg.session_guard(cx);
        cx.spawn(async move |this, cx| {
            let mut ok_cnt = 0usize;
            let mut fail_cnt = 0usize;
            let mut last_err = String::new();
            let mut cancelled = false;

            for (idx, (id, name)) in targets.into_iter().enumerate() {
                if cancel.load(Ordering::SeqCst) {
                    cancelled = true;
                    break;
                }
                let still_valid = cx.update(|cx| guard.is_valid(reg.session.read(cx)));
                if !still_valid {
                    cancelled = true;
                    break;
                }
                let nm_now = name.clone();
                let _ = this.update(cx, |this, cx| {
                    if let Some(p) = this.progress.as_mut() {
                        p.done = idx;
                        p.current_name = nm_now;
                    }
                    cx.notify();
                });

                let batch_action = match action {
                    BatchAction::DeleteChats => ContactsBatchAction::DeleteChats,
                    BatchAction::Unfriend => ContactsBatchAction::Unfriend,
                    BatchAction::LeaveGroups => ContactsBatchAction::LeaveGroups,
                };
                let step_res: Result<(), String> = execute_contacts_batch_step(
                    &reg,
                    batch_action,
                    id.clone(),
                    also_delete,
                    silent,
                )
                .await;

                let post_valid = cx.update(|cx| guard.is_valid(reg.session.read(cx)));
                if !post_valid {
                    cancelled = true;
                    break;
                }

                match step_res {
                    Ok(()) => {
                        ok_cnt += 1;
                        let id_rm = id.clone();
                        let clear_active = cx.update(|cx| {
                            if !guard.is_valid(reg.session.read(cx)) {
                                return false;
                            }
                            if matches!(action, BatchAction::Unfriend) {
                                reg.social.update(cx, |s, cx| {
                                    s.friends.retain(|f| f.uid != id_rm);
                                    cx.notify();
                                });
                            }
                            let drop_thread = matches!(
                                action,
                                BatchAction::DeleteChats | BatchAction::LeaveGroups
                            ) || also_delete;
                            let mut cleared_active = false;
                            if drop_thread {
                                reg.conversation.update(cx, |c, cx| {
                                    c.threads.retain(|t| t.id != id_rm);
                                    if c.active.as_deref() == Some(id_rm.as_str()) {
                                        c.active = None;
                                        cleared_active = true;
                                    }
                                    cx.notify();
                                });
                            }
                            cleared_active
                        });
                        if clear_active {
                            cx.update(|cx| {
                                reg.chat.update(cx, |c, cx| {
                                    c.messages.clear();
                                    cx.notify();
                                });
                            });
                        }
                        let _ = this.update(cx, |this, cx| {
                            if !guard.is_valid(reg.session.read(cx)) {
                                return;
                            }
                            this.selected.remove(&id);
                            if matches!(action, BatchAction::DeleteChats) || also_delete {
                                this.stats.remove(&id);
                            }
                        });
                    }
                    Err(e) => {
                        fail_cnt += 1;
                        last_err = format!("{name}: {e}");
                    }
                }

                let _ = this.update(cx, |this, cx| {
                    if !guard.is_valid(reg.session.read(cx)) {
                        return;
                    }
                    if let Some(p) = this.progress.as_mut() {
                        p.done = idx + 1;
                        p.ok = ok_cnt;
                        p.failed = fail_cnt;
                        p.last_error = last_err.clone();
                    }
                    cx.notify();
                });

                if idx + 1 < total && !cancel.load(Ordering::SeqCst) {
                    cx.background_executor()
                        .timer(Duration::from_millis(SEQUENTIAL_API_DELAY_MS))
                        .await;
                }
            }

            let _ = this.update(cx, |this, cx| {
                if !guard.is_valid(reg.session.read(cx)) {
                    return;
                }
                this.cancel_flag = None;
                if let Some(p) = this.progress.as_mut() {
                    p.finished = true;
                    p.cancelled = cancelled;
                    p.ok = ok_cnt;
                    p.failed = fail_cnt;
                    p.last_error = last_err.clone();
                }
                cx.notify();
            });
            cx.update(|cx| {
                if !guard.is_valid(reg.session.read(cx)) {
                    return;
                }
                let lang = reg.lang(cx);
                let msg = if cancelled {
                    if lang.is_en() {
                        format!("Stopped: {ok_cnt} succeeded, {fail_cnt} failed")
                    } else {
                        format!("Đã dừng: thành công {ok_cnt} · lỗi {fail_cnt}")
                    }
                } else if fail_cnt > 0 {
                    if lang.is_en() {
                        format!("Done: {ok_cnt} succeeded, {fail_cnt} failed")
                    } else {
                        format!("Hoàn tất: thành công {ok_cnt} · lỗi {fail_cnt}")
                    }
                } else if lang.is_en() {
                    format!("Completed successfully ({ok_cnt} items)")
                } else {
                    format!("Đã xử lý thành công {ok_cnt} mục")
                };
                reg.show_toast(msg, fail_cnt > 0, cx);
            });
        })
        .detach();
    }

    pub(super) fn render_footer(
        &self,
        mode: usize,
        all_rows: &[ManagedRow],
        modal_w: f32,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hide_names = AntiPeekFlags::from_app(cx).hide_names;
        let busy = self.progress.as_ref().is_some_and(|p| !p.finished);
        let selected_count = self.selected.len();
        let mut footer = div()
            .w_full()
            .px(px(16.0))
            .py(px(12.0))
            .rounded_b(px(Radius::SHEET - 1.0))
            .bg(pal.surface)
            .border_t_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(9.0));

        if let Some(prog) = self.progress.as_ref() {
            let pct = if prog.total > 0 {
                (prog.done as f32 / prog.total as f32).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let fill_w = (modal_w - 40.0).max(200.0) * pct;
            let status_txt = if !prog.finished {
                format!(
                    "{} {}/{}: {}",
                    action_label(prog.action, lang),
                    prog.done + 1,
                    prog.total,
                    prog.current_name
                )
            } else if prog.cancelled {
                format!(
                    "{} ({} {} · {} {})",
                    t(lang, "Đã dừng giữa chừng", "Stopped"),
                    prog.ok,
                    t(lang, "thành công", "ok"),
                    prog.failed,
                    t(lang, "lỗi", "failed")
                )
            } else {
                format!(
                    "{} ({} {} · {} {})",
                    t(lang, "Hoàn tất xử lý tuần tự", "Batch completed"),
                    prog.ok,
                    t(lang, "thành công", "ok"),
                    prog.failed,
                    t(lang, "lỗi", "failed")
                )
            };

            let cancel_arc = self.cancel_flag.clone();
            let err_text = prog.last_error.clone();
            footer = footer
                .child(
                    div()
                        .id("cm-prog-row")
                        .group("cm-prog-row")
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(mask_flex_text_dots(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(pal.fs(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text)
                                .truncate()
                                .child(status_txt)
                                .into_any_element(),
                            "••••••",
                            hide_names && !prog.finished,
                            "cm-prog-row",
                            12.0,
                            pal.text,
                        ))
                        .when(!prog.finished, |el| {
                            el.child(
                                div()
                                    .id("cm-stop-queue")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.danger_alpha(0.16))
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.danger_fg)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(pal.danger_alpha(0.28)))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        if let Some(c) = &cancel_arc {
                                            c.store(true, Ordering::SeqCst);
                                        }
                                    })
                                    .child(t(lang, "Dừng", "Stop")),
                            )
                        })
                        .when(prog.finished, |el| {
                            el.child(
                                div()
                                    .id("cm-clear-prog")
                                    .px(px(10.0))
                                    .py(px(4.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.surface2)
                                    .text_size(pal.fs(12.0))
                                    .text_color(pal.text2)
                                    .cursor_pointer()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.progress = None;
                                        cx.notify();
                                    }))
                                    .child(t(lang, "Ẩn thông báo", "Dismiss")),
                            )
                        }),
                )
                .child(
                    div()
                        .w_full()
                        .h(px(6.0))
                        .rounded_full()
                        .bg(pal.surface3)
                        .overflow_hidden()
                        .child(div().h_full().w(px(fill_w)).rounded_full().bg(
                            if prog.failed > 0 && prog.finished {
                                pal.amber
                            } else {
                                pal.accent
                            },
                        )),
                )
                .when(!err_text.is_empty(), |el| {
                    el.child(
                        div().id("cm-prog-err").group("cm-prog-err").w_full().child(
                            mask_text_dots(
                                div()
                                    .text_size(pal.fs(11.0))
                                    .text_color(pal.danger_fg)
                                    .truncate()
                                    .child(err_text)
                                    .into_any_element(),
                                "••••••",
                                hide_names,
                                "cm-prog-err",
                                11.0,
                                pal.danger_fg,
                            ),
                        ),
                    )
                });
        }

        if !busy {
            let opt_check =
                |id: &'static str, checked: bool, label: &'static str, on_toggle: ToggleHandler| {
                    div()
                        .id(id)
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .cursor_pointer()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            on_toggle(this, cx);
                        }))
                        .child(render_checkbox(checked, true, pal))
                        .child(
                            div()
                                .text_size(pal.fs(12.0))
                                .text_color(pal.text2)
                                .child(label),
                        )
                };

            let mut opts_row = div().flex().items_center().flex_wrap().gap(px(14.0));
            if mode == 1 {
                opts_row = opts_row.child(opt_check(
                    "cm-opt-silent",
                    self.silent_leave,
                    t(lang, "Rời nhóm trong im lặng", "Leave silently"),
                    Box::new(|this, cx| {
                        this.silent_leave = !this.silent_leave;
                        cx.notify();
                    }),
                ));
            }
            opts_row = opts_row.child(opt_check(
                "cm-opt-delchat",
                self.also_delete_chat,
                t(
                    lang,
                    "Xoá luôn lịch sử hội thoại",
                    "Also delete chat history",
                ),
                Box::new(|this, cx| {
                    this.also_delete_chat = !this.also_delete_chat;
                    cx.notify();
                }),
            ));
            footer = footer.child(opts_row);

            if let Some(act) = self.pending_confirm {
                let targets: Vec<(String, String)> = all_rows
                    .iter()
                    .filter(|r| self.selected.contains(&r.id))
                    .map(|r| (r.id.clone(), r.name.clone()))
                    .collect();
                let cnt = targets.len();
                footer = footer.child(
                    div()
                        .w_full()
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(Radius::MD))
                        .bg(pal.danger_alpha(if pal.is_dark { 0.14 } else { 0.08 }))
                        .border_1()
                        .border_color(pal.danger_alpha(0.35))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(pal.fs(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.danger_fg)
                                .child(format!(
                                    "{} {} ({} {})",
                                    t(lang, "Xác nhận", "Confirm"),
                                    action_label(act, lang),
                                    cnt,
                                    t(
                                        lang,
                                        "mục — xử lý tuần tự an toàn?",
                                        "items — run sequentially?"
                                    )
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .id("cm-confirm-cancel")
                                        .px(px(10.0))
                                        .py(px(5.0))
                                        .rounded(px(Radius::SM))
                                        .bg(pal.surface)
                                        .border_1()
                                        .border_color(pal.border)
                                        .text_size(pal.fs(12.0))
                                        .text_color(pal.text2)
                                        .cursor_pointer()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.pending_confirm = None;
                                            cx.notify();
                                        }))
                                        .child(t(lang, "Huỷ", "Cancel")),
                                )
                                .child(
                                    div()
                                        .id("cm-confirm-go")
                                        .px(px(12.0))
                                        .py(px(5.0))
                                        .rounded(px(Radius::SM))
                                        .bg(pal.danger)
                                        .text_size(pal.fs(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.white())
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.start_sequential_queue(act, targets.clone(), cx);
                                        }))
                                        .child(t(lang, "Chắc chắn thực hiện", "Execute")),
                                ),
                        ),
                );
            } else {
                let primary_danger_act = if mode == 0 {
                    BatchAction::Unfriend
                } else {
                    BatchAction::LeaveGroups
                };
                let can_run = selected_count > 0;
                footer = footer.child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(
                            if selected_count > 0 {
                                format!(
                                    "{} {} {}",
                                    t(lang, "Đã chọn", "Selected"),
                                    selected_count,
                                    if mode == 0 {
                                        t(lang, "người", "friends")
                                    } else {
                                        t(lang, "nhóm", "groups")
                                    }
                                )
                            } else {
                                t(
                                    lang,
                                    "Tick chọn các mục cần dọn để xử lý tuần tự",
                                    "Select items to process sequentially",
                                )
                                .to_string()
                            },
                        ))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    div()
                                        .id("cm-act-del-chat")
                                        .px(px(12.0))
                                        .py(px(7.0))
                                        .rounded(px(Radius::SM))
                                        .bg(if can_run { pal.surface2 } else { pal.surface })
                                        .border_1()
                                        .border_color(if can_run {
                                            pal.border_strong
                                        } else {
                                            pal.border
                                        })
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .text_size(pal.fs(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if can_run { pal.text } else { pal.faint })
                                        .when(can_run, |el| {
                                            el.cursor_pointer()
                                                .hover(move |s| s.bg(pal.surface3))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.pending_confirm =
                                                        Some(BatchAction::DeleteChats);
                                                    cx.notify();
                                                }))
                                        })
                                        .child(icon(
                                            IconKind::Trash,
                                            13.5,
                                            if can_run { pal.text2 } else { pal.faint },
                                        ))
                                        .child(if selected_count > 0 {
                                            format!(
                                                "{} ({selected_count})",
                                                t(lang, "Xoá hội thoại", "Delete chats")
                                            )
                                        } else {
                                            t(lang, "Xoá hội thoại", "Delete chats").to_string()
                                        }),
                                )
                                .child(
                                    div()
                                        .id("cm-act-danger")
                                        .px(px(12.0))
                                        .py(px(7.0))
                                        .rounded(px(Radius::SM))
                                        .bg(if can_run {
                                            pal.danger_alpha(if pal.is_dark { 0.22 } else { 0.14 })
                                        } else {
                                            pal.surface
                                        })
                                        .border_1()
                                        .border_color(if can_run {
                                            pal.danger_alpha(0.42)
                                        } else {
                                            pal.border
                                        })
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .text_size(pal.fs(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(if can_run { pal.danger_fg } else { pal.faint })
                                        .when(can_run, |el| {
                                            el.cursor_pointer()
                                                .hover(|s| s.bg(pal.danger_alpha(0.26)))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    cx.stop_propagation();
                                                    this.pending_confirm = Some(primary_danger_act);
                                                    cx.notify();
                                                }))
                                        })
                                        .child(icon(
                                            IconKind::Logout,
                                            13.5,
                                            if can_run { pal.danger_fg } else { pal.faint },
                                        ))
                                        .child(if selected_count > 0 {
                                            format!(
                                                "{} ({selected_count})",
                                                action_label(primary_danger_act, lang)
                                            )
                                        } else {
                                            action_label(primary_danger_act, lang).to_string()
                                        }),
                                ),
                        ),
                );
            }
        }

        footer.into_any_element()
    }
}

pub(super) fn action_label(action: BatchAction, lang: Lang) -> &'static str {
    match action {
        BatchAction::DeleteChats => t(lang, "Xoá hội thoại", "Delete chats"),
        BatchAction::Unfriend => t(lang, "Huỷ kết bạn", "Unfriend"),
        BatchAction::LeaveGroups => t(lang, "Rời nhóm", "Leave groups"),
    }
}
