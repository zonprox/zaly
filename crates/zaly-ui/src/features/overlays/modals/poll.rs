//! Create group poll modal (`CreatePollModal`).

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, SharedString, Window, div, px};
use gpui_component::input::{Input, InputEvent, InputState};
use zalo_domain::i18n::{Lang, t};
use zaly_state::{ActiveModal, AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::checkbox::render_checkbox;
use crate::design::primitives::modal_frame::{action_btn, modal_backdrop, modal_header};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::{GlobalModalsView, close_active_modal};

impl GlobalModalsView {
    fn sync_create_poll_state(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reg = AppRegistry::cloned(cx);
        let (prefill, lang) = {
            let lang = reg.lang(cx);
            let prefill = reg.overlay.update(cx, |o, _| {
                if let Some(ActiveModal::PollCreate { prefill }) = &mut o.active_modal {
                    prefill.take()
                } else {
                    None
                }
            });
            (prefill, lang)
        };

        if !self.poll_was_open {
            self.poll_was_open = true;
            self.poll_allow_multi = true;
            self.poll_allow_add = true;
            self.poll_hide_voters = false;
            self.poll_anonymous = false;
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

        if let Some(p) = prefill {
            if !p.question.trim().is_empty() {
                let q = p.question.clone();
                self.poll_question_input
                    .update(cx, |inp, cx| inp.set_value(q, window, cx));
            }
            let opts: Vec<String> = p.options.iter().map(|o| o.content.clone()).collect();
            if opts.len() >= 2 {
                self.poll_option_inputs.clear();
                self.poll_option_subs.clear();
                for (i, text) in opts.into_iter().take(10).enumerate() {
                    let placeholder = format!("{} {}", t(lang, "Phương án", "Option"), i + 1);
                    let ent = cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(placeholder)
                            .default_value(text)
                    });
                    let sub = cx.subscribe_in(&ent, window, |_this, _, ev: &InputEvent, _, cx| {
                        if matches!(ev, InputEvent::Change) {
                            cx.notify();
                        }
                    });
                    self.poll_option_inputs.push(ent);
                    self.poll_option_subs.push(sub);
                }
            }
            self.poll_allow_multi = p.allow_multi;
            self.poll_allow_add = p.allow_add;
            self.poll_anonymous = p.is_anonymous;
            self.poll_hide_voters = p.is_anonymous;
        }
    }

    pub(super) fn render_create_poll_modal(
        &mut self,
        lang: Lang,
        pal: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let gid = AppRegistry::get(cx).conversation.read(cx).active.clone()?;
        self.sync_create_poll_state(window, cx);

        let q_val = self.poll_question_input.read(cx).value().to_string();
        let opt_vals: Vec<String> = self
            .poll_option_inputs
            .iter()
            .map(|e| e.read(cx).value().to_string())
            .collect();
        let valid_opts = opt_vals.iter().filter(|s| !s.trim().is_empty()).count();
        let can_submit = !q_val.trim().is_empty() && valid_opts >= 2;
        let opt_count = self.poll_option_inputs.len();

        let mut opts_col = div().flex().flex_col().gap(px(6.0));
        for (idx, inp_ent) in self.poll_option_inputs.iter().enumerate() {
            let view_rm = cx.entity().clone();
            opts_col = opts_col.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().flex_1().min_w(px(0.0)).child(Input::new(inp_ent)))
                    .when(opt_count > 2, |el| {
                        el.child(
                            div()
                                .id(SharedString::from(format!("cpoll-rm-{idx}")))
                                .size(px(28.0))
                                .rounded(px(Radius::SM))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(pal.danger_alpha(0.18)))
                                .on_click(move |_, _, cx| {
                                    view_rm.update(cx, |this, cx| {
                                        if idx < this.poll_option_inputs.len()
                                            && this.poll_option_inputs.len() > 2
                                        {
                                            this.poll_option_inputs.remove(idx);
                                            if idx < this.poll_option_subs.len() {
                                                let _ = this.poll_option_subs.remove(idx);
                                            }
                                            cx.notify();
                                        }
                                    });
                                })
                                .child(icon(IconKind::Close, 13.0, pal.danger_fg)),
                        )
                    }),
            );
        }

        if opt_count < 10 {
            let view_add = cx.entity().clone();
            opts_col = opts_col.child(action_btn(
                "cpoll-add-opt",
                t(lang, "+ Thêm phương án", "+ Add option"),
                false,
                false,
                pal,
                move |window, cx| {
                    view_add.update(cx, |this, cx| {
                        if this.poll_option_inputs.len() < 10 {
                            let n = this.poll_option_inputs.len() + 1;
                            let ph = format!("{} {n}", t(lang, "Phương án", "Option"));
                            let ent = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
                            let sub = cx.subscribe_in(
                                &ent,
                                window,
                                |_this, _, ev: &InputEvent, _, cx| {
                                    if matches!(ev, InputEvent::Change) {
                                        cx.notify();
                                    }
                                },
                            );
                            this.poll_option_inputs.push(ent);
                            this.poll_option_subs.push(sub);
                            cx.notify();
                        }
                    });
                },
            ));
        }

        let toggle_row = |id: &'static str,
                          label: &'static str,
                          checked: bool,
                          on_toggle: Box<dyn Fn(&mut GlobalModalsView) + 'static>|
         -> AnyElement {
            let view_t = cx.entity().clone();
            div()
                .id(id)
                .px(px(8.0))
                .py(px(6.0))
                .rounded(px(Radius::SM))
                .flex()
                .items_center()
                .gap(px(9.0))
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface2))
                .on_click(move |_, _, cx| {
                    view_t.update(cx, |this, cx| {
                        on_toggle(this);
                        cx.notify();
                    });
                })
                .child(render_checkbox(checked, true, pal))
                .child(
                    div()
                        .text_size(pal.fs(12.0))
                        .text_color(pal.text)
                        .child(label),
                )
                .into_any_element()
        };

        let allow_multi = self.poll_allow_multi;
        let allow_add = self.poll_allow_add;
        let is_anon = self.poll_anonymous || self.poll_hide_voters;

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
                t(lang, "Tạo bình chọn nhóm", "Create group poll"),
                pal,
                move |_, cx| close_active_modal(cx),
            ))
            .child(
                div()
                    .id("cpoll-body-scroll")
                    .max_h(px(500.0))
                    .overflow_y_scroll()
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text2)
                            .child(t(lang, "Chủ đề bình chọn", "Poll question")),
                    )
                    .child(Input::new(&self.poll_question_input))
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text2)
                            .child(t(lang, "Các phương án", "Options")),
                    )
                    .child(opts_col)
                    .child(div().w_full().h(px(1.0)).my(px(2.0)).bg(pal.border))
                    .child(toggle_row(
                        "cpoll-multi",
                        t(
                            lang,
                            "Cho phép chọn nhiều phương án",
                            "Allow multiple choices",
                        ),
                        self.poll_allow_multi,
                        Box::new(|this| this.poll_allow_multi = !this.poll_allow_multi),
                    ))
                    .child(toggle_row(
                        "cpoll-allow-add",
                        t(
                            lang,
                            "Cho phép thành viên thêm phương án mới",
                            "Allow members to add options",
                        ),
                        self.poll_allow_add,
                        Box::new(|this| this.poll_allow_add = !this.poll_allow_add),
                    ))
                    .child(toggle_row(
                        "cpoll-hide-voters",
                        t(lang, "Ẩn người bình chọn", "Hide voters"),
                        self.poll_hide_voters,
                        Box::new(|this| this.poll_hide_voters = !this.poll_hide_voters),
                    ))
                    .child(toggle_row(
                        "cpoll-anon",
                        t(lang, "Bình chọn ẩn danh", "Anonymous voting"),
                        self.poll_anonymous,
                        Box::new(|this| this.poll_anonymous = !this.poll_anonymous),
                    ))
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
                                "cpoll-cancel",
                                t(lang, "Huỷ", "Cancel"),
                                false,
                                false,
                                pal,
                                move |_, cx| close_active_modal(cx),
                            ))
                            .child(if can_submit {
                                action_btn(
                                    "cpoll-submit",
                                    t(lang, "Tạo bình chọn", "Create Poll"),
                                    true,
                                    false,
                                    pal,
                                    move |_, cx| {
                                        close_active_modal(cx);
                                        actions::productivity::poll_create_now(
                                            actions::productivity::PollCreateInput {
                                                group_id: gid.clone(),
                                                question: q_val.clone(),
                                                options: opt_vals.clone(),
                                                allow_multi,
                                                allow_add,
                                                is_anonymous: is_anon,
                                            },
                                            cx,
                                        );
                                    },
                                )
                            } else {
                                div()
                                    .px(px(13.0))
                                    .py(px(7.0))
                                    .rounded(px(Radius::SM))
                                    .bg(pal.surface2)
                                    .text_size(pal.fs(13.0))
                                    .text_color(pal.faint)
                                    .opacity(0.6)
                                    .child(t(lang, "Tạo bình chọn", "Create Poll"))
                                    .into_any_element()
                            }),
                    ),
            );

        Some(modal_backdrop(
            "create-poll-backdrop",
            pal,
            move |_, cx| close_active_modal(cx),
            card,
        ))
    }
}
