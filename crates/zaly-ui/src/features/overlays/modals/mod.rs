//! Global modal overlay controller (`GlobalModalsView`) spanning forward, polls,
//! hidden chats, thread confirmations, reminders, sticker previews, message previews,
//! label manager, and logout confirmation.

mod add_friend_greeting;
mod forward;
mod group_invite;
mod label_manager;
mod logout;
mod poll;
mod poll_detail;
mod poll_detail_voters;
mod preview;
mod reminder;
mod thread_ops;

pub use add_friend_greeting::open_add_friend_greeting_modal;

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Entity, Subscription, Window, div};
use gpui_component::input::{InputEvent, InputState, TextareaState};
use zalo_domain::i18n::t;
use zaly_state::actions::social::MAX_FRIEND_GREETING_CHARS;
use zaly_state::{ActiveModal, AppEvent, AppRegistry, media_cache::MediaCache};

use crate::design::primitives::modal_frame::modal_backdrop;
use crate::design::primitives::otp_input::{OtpCodeEvent, OtpCodeState};
use crate::design::theme::palette_of;
use crate::features::overlays::doc_preview::DocumentPreviewModalView;

pub(super) const LABEL_COLOR_SWATCHES: &[(&str, u32)] = &[
    ("#d91b1b", 0xd91b1b),
    ("#ff6905", 0xff6905),
    ("#fac000", 0xfac000),
    ("#15a85f", 0x15a85f),
    ("#0071e3", 0x0071e3),
    ("#6f3fcf", 0x6f3fcf),
    ("#f31bc8", 0xf31bc8),
    ("#64748b", 0x64748b),
];

pub(super) fn close_active_modal(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let (drops, was_logout) = reg.overlay.update(cx, |o, cx| {
        let was_logout = matches!(o.active_modal, Some(ActiveModal::LogoutConfirm));
        o.close_modal();
        let drops = o.doc_preview.take_pending_drops();
        cx.notify();
        (drops, was_logout)
    });
    if was_logout {
        reg.session.update(cx, |s, cx| {
            if s.logout_wipe {
                s.logout_wipe = false;
                cx.notify();
            }
        });
    }
    MediaCache::enqueue_external_drops_on_app(cx, drops);
}

/// Convert days since 1970-01-01 to `(year, month, day)`.
pub(super) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m as u32, d as u32)
}

pub(super) use crate::design::primitives::checkbox::render_radio_box;

pub struct GlobalModalsView {
    pub(super) forward_search_input: Entity<InputState>,
    pub(super) forward_note_input: Entity<InputState>,
    pub(super) forward_picked: Vec<String>,
    pub(super) forward_last_key: String,
    pub(super) poll_question_input: Entity<InputState>,
    pub(super) poll_option_inputs: Vec<Entity<InputState>>,
    pub(super) poll_option_subs: Vec<Subscription>,
    pub(super) poll_allow_multi: bool,
    pub(super) poll_allow_add: bool,
    pub(super) poll_hide_voters: bool,
    pub(super) poll_anonymous: bool,
    pub(super) poll_was_open: bool,
    pub(super) poll_add_opt_input: Entity<InputState>,
    pub(super) pd_poll_id: i64,
    pub(super) pd_selected: HashSet<i64>,
    pub(super) pd_vote_changed: bool,
    pub(super) pd_adding: bool,
    pub(super) pd_voter_view: Option<i64>,
    pub(super) pin_input: Entity<OtpCodeState>,
    pub(super) hide_use_pin: bool,
    pub(super) hide_pin_err: String,
    pub(super) hide_last_tid: String,
    pub(super) leave_silent: bool,
    pub(super) leave_delete_chat: bool,
    pub(super) leave_last_tid: String,
    pub(super) rem_edit_input: Entity<InputState>,
    pub(super) rem_editing: bool,
    pub(super) rem_delay_mins: i64,
    pub(super) rem_last_id: String,
    pub(super) label_name_input: Entity<InputState>,
    pub(super) label_color_idx: usize,
    pub(super) label_edit_id: Option<i64>,
    pub(super) label_saving: bool,
    pub(super) add_friend_input: Entity<TextareaState>,
    pub(super) add_friend_last_key: String,
    pub(super) doc_preview_modal: Entity<DocumentPreviewModalView>,
    was_forward: bool,
    was_poll_detail: bool,
    was_rem_detail: bool,
    was_label_mgr: bool,
    was_logout_confirm: bool,
    was_add_friend: bool,
    pending_clear_forward: bool,
    pending_clear_poll_create: bool,
    pending_clear_poll_add: bool,
    pending_clear_rem_edit: bool,
    pending_clear_label_name: bool,
    pending_clear_add_friend: bool,
    last_session_gen: u64,
    _subs: Vec<Subscription>,
}

impl GlobalModalsView {
    fn reset_all_drafts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.forward_picked.clear();
        self.forward_last_key.clear();
        self.forward_search_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        self.forward_note_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        self.poll_allow_multi = true;
        self.poll_allow_add = true;
        self.poll_hide_voters = false;
        self.poll_anonymous = false;
        self.poll_was_open = false;
        self.poll_question_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        while self.poll_option_inputs.len() > 2 {
            self.poll_option_inputs.pop();
            self.poll_option_subs.pop();
        }
        for inp in &self.poll_option_inputs {
            inp.update(cx, |i, cx| i.set_value("", window, cx));
        }
        self.poll_add_opt_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        self.pd_poll_id = 0;
        self.pd_selected.clear();
        self.pd_vote_changed = false;
        self.pd_adding = false;
        self.pd_voter_view = None;
        self.pin_input.update(cx, |inp, cx| inp.clear(cx));
        self.hide_use_pin = true;
        self.hide_pin_err.clear();
        self.hide_last_tid.clear();
        self.leave_silent = false;
        self.leave_delete_chat = true;
        self.leave_last_tid.clear();
        self.rem_editing = false;
        self.rem_delay_mins = 60;
        self.rem_last_id.clear();
        self.rem_edit_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        self.label_edit_id = None;
        self.label_saving = false;
        self.label_color_idx = 4;
        self.label_name_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        self.add_friend_last_key.clear();
        self.add_friend_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        self.was_forward = false;
        self.was_poll_detail = false;
        self.was_rem_detail = false;
        self.was_label_mgr = false;
        self.was_logout_confirm = false;
        self.was_add_friend = false;
        self.pending_clear_forward = false;
        self.pending_clear_poll_create = false;
        self.pending_clear_poll_add = false;
        self.pending_clear_rem_edit = false;
        self.pending_clear_label_name = false;
        self.pending_clear_add_friend = false;
    }

    fn flush_pending_input_resets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_clear_forward {
            self.pending_clear_forward = false;
            self.forward_search_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
            self.forward_note_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
        }
        if self.pending_clear_poll_create {
            self.pending_clear_poll_create = false;
            self.poll_question_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
            while self.poll_option_inputs.len() > 2 {
                self.poll_option_inputs.pop();
                self.poll_option_subs.pop();
            }
            for inp in &self.poll_option_inputs {
                inp.update(cx, |i, cx| i.set_value("", window, cx));
            }
        }
        if self.pending_clear_poll_add {
            self.pending_clear_poll_add = false;
            self.poll_add_opt_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
        }
        if self.pending_clear_rem_edit {
            self.pending_clear_rem_edit = false;
            self.rem_edit_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
        }
        if self.pending_clear_label_name {
            self.pending_clear_label_name = false;
            self.label_name_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
        }
        if self.pending_clear_add_friend {
            self.pending_clear_add_friend = false;
            self.add_friend_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
        }
    }

    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let reg = AppRegistry::cloned(cx);
        let lang = reg.lang(cx);
        let initial_session_gen = reg.session.read(cx).session_gen;

        let forward_search_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Tìm người nhận, nhóm hoặc Cloud…",
                "Search contacts, groups, or Cloud…",
            ))
        });
        let forward_note_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Nhập tin nhắn kèm theo (tuỳ chọn)…",
                "Add a companion message (optional)…",
            ))
        });
        let poll_question_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Đặt câu hỏi bình chọn…",
                "Ask a question…",
            ))
        });
        let opt1 = cx.new(|cx| {
            InputState::new(window, cx).placeholder(format!("{} 1", t(lang, "Phương án", "Option")))
        });
        let opt2 = cx.new(|cx| {
            InputState::new(window, cx).placeholder(format!("{} 2", t(lang, "Phương án", "Option")))
        });
        let poll_option_subs = vec![
            cx.subscribe_in(&opt1, window, |_this, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }),
            cx.subscribe_in(&opt2, window, |_this, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            }),
        ];
        let poll_add_opt_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Tên lựa chọn mới… (Enter để thêm)",
                "New option… (Press Enter to add)",
            ))
        });
        let pin_input = cx.new(|cx| OtpCodeState::new(4, window, cx).masked(true));
        let rem_edit_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Nội dung nhắc hẹn…",
                "Reminder content…",
            ))
        });
        let label_name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t(
                lang,
                "Nhập tên thẻ phân loại…",
                "Enter label name…",
            ))
        });
        let add_friend_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 5)
                .soft_wrap(true)
                .submit_on_enter(true)
                .placeholder(t(lang, "Nhập lời chào kết bạn…", "Enter greeting message…"))
        });
        let doc_preview_modal = cx.new(DocumentPreviewModalView::new);

        let mut subs = Vec::new();
        subs.push(cx.observe(&reg.overlay, |this, overlay, cx| {
            let (has_drops, clear_hide_pin, reset_logout_wipe) = {
                let ov = overlay.read(cx);
                let modal = ov.active_modal.as_ref();
                let is_forward = matches!(modal, Some(ActiveModal::Forward { .. }));
                if !is_forward {
                    if this.was_forward {
                        this.pending_clear_forward = true;
                    }
                    this.forward_picked.clear();
                    this.forward_last_key.clear();
                } else if let Some((_, _, next_key)) =
                    forward::forward_snapshot_key(ov.forward_snapshot.as_ref())
                    && this.forward_last_key != next_key
                {
                    this.forward_last_key = next_key;
                    this.forward_picked.clear();
                    this.pending_clear_forward = true;
                }
                this.was_forward = is_forward;

                let is_poll_create = matches!(modal, Some(ActiveModal::PollCreate { .. }));
                if !is_poll_create {
                    if this.poll_was_open {
                        this.pending_clear_poll_create = true;
                    }
                    this.poll_was_open = false;
                }

                let is_poll_detail = matches!(modal, Some(ActiveModal::PollDetail { .. }));
                if !is_poll_detail {
                    if this.was_poll_detail {
                        this.pending_clear_poll_add = true;
                    }
                    this.pd_poll_id = 0;
                    this.pd_selected.clear();
                    this.pd_vote_changed = false;
                    this.pd_adding = false;
                    this.pd_voter_view = None;
                }
                this.was_poll_detail = is_poll_detail;

                let clear_hide_pin = !matches!(modal, Some(ActiveModal::HideConversation { .. }));
                if clear_hide_pin {
                    this.hide_last_tid.clear();
                    this.hide_pin_err.clear();
                }

                let is_leave_confirm = matches!(
                    modal,
                    Some(ActiveModal::ConfirmThreadAction { kind, .. }) if kind == "leave"
                );
                if !is_leave_confirm {
                    this.leave_silent = false;
                    this.leave_delete_chat = true;
                    this.leave_last_tid.clear();
                }

                let is_rem_detail = matches!(modal, Some(ActiveModal::ReminderDetail(_)));
                if !is_rem_detail {
                    if this.was_rem_detail {
                        this.pending_clear_rem_edit = true;
                    }
                    this.rem_editing = false;
                    this.rem_last_id.clear();
                }
                this.was_rem_detail = is_rem_detail;

                let is_label_mgr = matches!(modal, Some(ActiveModal::LabelManager));
                if !is_label_mgr {
                    if this.was_label_mgr {
                        this.pending_clear_label_name = true;
                    }
                    this.label_edit_id = None;
                    this.label_saving = false;
                }
                this.was_label_mgr = is_label_mgr;

                let is_logout_confirm = matches!(modal, Some(ActiveModal::LogoutConfirm));
                let reset_logout_wipe = this.was_logout_confirm && !is_logout_confirm;
                this.was_logout_confirm = is_logout_confirm;

                let is_add_friend = matches!(modal, Some(ActiveModal::AddFriendGreeting { .. }));
                if !is_add_friend {
                    if this.was_add_friend {
                        this.pending_clear_add_friend = true;
                    }
                    this.add_friend_last_key.clear();
                }
                this.was_add_friend = is_add_friend;

                (
                    ov.doc_preview.has_pending_drops(),
                    clear_hide_pin,
                    reset_logout_wipe,
                )
            };
            if reset_logout_wipe {
                AppRegistry::cloned(cx).session.update(cx, |s, cx| {
                    if s.logout_wipe {
                        s.logout_wipe = false;
                        cx.notify();
                    }
                });
            }
            if clear_hide_pin {
                this.pin_input.update(cx, |inp, cx| inp.clear(cx));
            }
            if has_drops {
                let drops = overlay.update(cx, |o, _| o.doc_preview.take_pending_drops());
                MediaCache::enqueue_external_drops_on_app(cx, drops);
            }
            cx.notify();
        }));
        subs.push(cx.observe(&reg.chat, |_, _, cx| {
            if AppRegistry::get(cx).overlay.read(cx).active_modal.is_some() {
                cx.notify();
            }
        }));
        subs.push(cx.observe(&reg.conversation, |_, _, cx| {
            if AppRegistry::get(cx).overlay.read(cx).active_modal.is_some() {
                cx.notify();
            }
        }));
        subs.push(cx.observe(&reg.picker, |_, _, cx| {
            if AppRegistry::get(cx).overlay.read(cx).active_modal.is_some() {
                cx.notify();
            }
        }));
        subs.push(cx.observe(&reg.session, |_, _, cx| {
            if AppRegistry::get(cx).overlay.read(cx).active_modal.is_some() {
                cx.notify();
            }
        }));
        subs.push(cx.subscribe_in(
            &reg.session,
            window,
            |this, sess, ev: &AppEvent, window, cx| {
                let s = sess.read(cx);
                let session_changed = s.session_gen != this.last_session_gen;
                if matches!(ev, AppEvent::LoggedInChanged(false)) || !s.logged_in || session_changed
                {
                    this.last_session_gen = s.session_gen;
                    this.reset_all_drafts(window, cx);
                }
            },
        ));

        subs.push(cx.subscribe_in(
            &forward_search_input,
            window,
            |_this, state, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    let q = state.read(cx).value().to_string();
                    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                        if let Some(ActiveModal::Forward { search, .. }) = &mut o.active_modal {
                            *search = q;
                            cx.notify();
                        }
                    });
                }
            },
        ));

        subs.push(cx.subscribe_in(
            &forward_note_input,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.submit_forward(window, cx);
                }
            },
        ));

        subs.push(cx.subscribe_in(
            &poll_question_input,
            window,
            |_this, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            },
        ));

        subs.push(cx.subscribe_in(
            &poll_add_opt_input,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.submit_poll_add_option(window, cx);
                }
            },
        ));

        subs.push(cx.observe(&pin_input, |_, _, cx| cx.notify()));
        subs.push(cx.subscribe_in(
            &pin_input,
            window,
            |this, state, ev: &OtpCodeEvent, window, cx| match ev {
                OtpCodeEvent::Change => {
                    this.hide_pin_err.clear();
                    cx.notify();
                }
                OtpCodeEvent::InvalidInput => {
                    let lang = AppRegistry::get(cx).lang(cx);
                    this.hide_pin_err = t(
                        lang,
                        "Mã PIN chỉ gồm các chữ số 0–9",
                        "PIN must contain digits 0–9 only",
                    )
                    .to_string();
                    cx.notify();
                }
                OtpCodeEvent::Submit if state.read(cx).is_complete() => {
                    this.submit_hide_conv(true, window, cx);
                }
                _ => {}
            },
        ));

        subs.push(cx.subscribe_in(
            &label_name_input,
            window,
            |this, _, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::PressEnter { .. }) {
                    this.submit_label_form(window, cx);
                }
            },
        ));
        subs.push(cx.subscribe_in(
            &add_friend_input,
            window,
            |this, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    let is_composing = state.read(cx).is_composing();
                    if !is_composing {
                        let val = state.read(cx).value().to_string();
                        if val.chars().count() > MAX_FRIEND_GREETING_CHARS {
                            let clamped = add_friend_greeting::clamp_greeting_chars(&val);
                            state.update(cx, |inp, cx| inp.set_value(clamped, window, cx));
                        }
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.submit_add_friend_greeting(cx);
                }
                _ => {}
            },
        ));

        Self {
            forward_search_input,
            forward_note_input,
            forward_picked: Vec::new(),
            forward_last_key: String::new(),
            poll_question_input,
            poll_option_inputs: vec![opt1, opt2],
            poll_option_subs,
            poll_allow_multi: true,
            poll_allow_add: true,
            poll_hide_voters: false,
            poll_anonymous: false,
            poll_was_open: false,
            poll_add_opt_input,
            pd_poll_id: 0,
            pd_selected: HashSet::new(),
            pd_vote_changed: false,
            pd_adding: false,
            pd_voter_view: None,
            pin_input,
            hide_use_pin: true,
            hide_pin_err: String::new(),
            hide_last_tid: String::new(),
            leave_silent: false,
            leave_delete_chat: true,
            leave_last_tid: String::new(),
            rem_edit_input,
            rem_editing: false,
            rem_delay_mins: 60,
            rem_last_id: String::new(),
            label_name_input,
            label_color_idx: 4,
            label_edit_id: None,
            label_saving: false,
            add_friend_input,
            add_friend_last_key: String::new(),
            doc_preview_modal,
            was_forward: false,
            was_poll_detail: false,
            was_rem_detail: false,
            was_label_mgr: false,
            was_logout_confirm: false,
            was_add_friend: false,
            pending_clear_forward: false,
            pending_clear_poll_create: false,
            pending_clear_poll_add: false,
            pending_clear_rem_edit: false,
            pending_clear_label_name: false,
            pending_clear_add_friend: false,
            last_session_gen: initial_session_gen,
            _subs: subs,
        }
    }
}

impl Render for GlobalModalsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.flush_pending_input_resets(window, cx);
        let reg = AppRegistry::cloned(cx);
        let (lang, pal, active_modal, logout_wipe) = {
            let s = reg.settings.read(cx);
            (
                s.lang(),
                palette_of(s),
                reg.overlay.read(cx).active_modal.clone(),
                reg.session.read(cx).logout_wipe,
            )
        };

        let Some(modal) = active_modal else {
            return div().into_any_element();
        };

        let layer = match modal {
            ActiveModal::Forward { search, .. } => {
                let has_snapshot = reg
                    .overlay
                    .read(cx)
                    .forward_snapshot
                    .as_ref()
                    .is_some_and(|(_, list)| !list.is_empty());
                let dlg = if has_snapshot {
                    self.render_forward_dialog(&search, lang, pal, cx)
                } else {
                    None
                };
                if dlg.is_none() {
                    cx.defer(close_active_modal);
                }
                dlg
            }
            ActiveModal::PollCreate { .. } => self.render_create_poll_modal(lang, pal, window, cx),
            ActiveModal::PollDetail { modal: pd, .. } => {
                Some(self.render_poll_detail_modal(*pd, lang, pal, cx))
            }
            ActiveModal::HideConversation { tid, name } => {
                Some(self.render_hide_conv_modal(tid, name, lang, pal, window, cx))
            }
            ActiveModal::ConfirmThreadAction { tid, kind, label } => {
                Some(self.render_confirm_thread_modal(tid, kind, label, lang, pal, cx))
            }
            ActiveModal::AddToGroup(uid) => {
                Some(self.render_add_to_group_modal(uid, lang, pal, cx))
            }
            ActiveModal::ReminderDetail(rem) => {
                Some(self.render_reminder_detail_modal(rem, lang, pal, window, cx))
            }
            ActiveModal::StickerPreview(cat) => Some(preview::render_sticker_pack_preview_modal(
                cat, lang, pal, cx,
            )),
            ActiveModal::MsgPreview(prev) => Some(preview::render_msg_preview_modal(
                *prev, lang, pal, window, cx,
            )),
            ActiveModal::DocumentPreview => Some(self.doc_preview_modal.clone().into_any_element()),
            ActiveModal::LogoutConfirm => Some(logout::render_logout_confirm_modal(
                logout_wipe,
                lang,
                pal,
                cx,
            )),
            ActiveModal::QuitConfirm => Some(logout::render_quit_confirm_modal(lang, pal)),
            ActiveModal::GroupInvitePreview => {
                let preview = reg.overlay.read(cx).group_invite_preview.clone();
                Some(group_invite::render_group_invite_modal(
                    &preview, lang, pal, cx,
                ))
            }
            ActiveModal::LabelManager => Some(self.render_label_manager_modal(lang, pal, cx)),
            ActiveModal::AddFriendGreeting {
                uid,
                name,
                avatar,
                default_msg,
            } => Some(self.render_add_friend_greeting_modal(
                add_friend_greeting::AddFriendModalProps {
                    uid,
                    name,
                    avatar,
                    default_msg,
                },
                lang,
                pal,
                window,
                cx,
            )),
            _ => None,
        };

        let Some(el) = layer else {
            return div().into_any_element();
        };

        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .child(el)
            .into_any_element()
    }
}

/// Helper to mount `GlobalModalsView` at the root layer of the desktop shell.
pub fn render_global_modals(view: &Entity<GlobalModalsView>) -> AnyElement {
    view.clone().into_any_element()
}
