//! Conversation label manager modal (`LabelManagerModal`: create, rename, recolor, delete).

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, MouseButton, SharedString, Window, div, px};
use gpui_component::input::Input;
use zalo_content::color::parse_hex_rgb;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::modal_frame::modal_header;
use crate::design::theme::{Palette, color_from_rgb};
use crate::design::tokens::Radius;

use super::{GlobalModalsView, LABEL_COLOR_SWATCHES, close_active_modal, modal_backdrop};

impl GlobalModalsView {
    pub(super) fn persist_labels(
        &mut self,
        next_labels: Vec<domain::ConvLabel>,
        cx: &mut Context<Self>,
    ) {
        if self.label_saving {
            return;
        }
        self.label_saving = true;
        cx.notify();
        let this = cx.weak_entity();
        actions::conv::save_conversation_labels(
            next_labels,
            move |cx| {
                let _ = this.update(cx, |view, cx| {
                    view.label_saving = false;
                    view.label_edit_id = None;
                    cx.notify();
                });
            },
            cx,
        );
    }

    pub(super) fn submit_label_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.label_name_input.read(cx).value().trim().to_string();
        if name.is_empty() {
            return;
        }
        let color_hex = LABEL_COLOR_SWATCHES
            .get(self.label_color_idx)
            .map(|(h, _)| (*h).to_string())
            .unwrap_or_else(|| "#0d9488".to_string());
        let mut labels = AppRegistry::get(cx)
            .conversation
            .read(cx)
            .conv_labels
            .clone();
        if let Some(edit_id) = self.label_edit_id {
            if let Some(existing) = labels.iter_mut().find(|l| l.id == edit_id) {
                existing.text = name;
                existing.color = color_hex;
            }
        } else {
            let next_id = labels.iter().map(|l| l.id).max().unwrap_or(0) + 1;
            labels.push(domain::ConvLabel {
                id: next_id,
                text: name,
                color: color_hex,
                conversations: Vec::new(),
            });
        }
        self.label_name_input.update(cx, |st, cx| {
            st.set_value("", window, cx);
        });
        self.persist_labels(labels, cx);
    }

    pub(super) fn render_label_manager_modal(
        &mut self,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let labels = AppRegistry::get(cx)
            .conversation
            .read(cx)
            .conv_labels
            .clone();
        let edit_id = self.label_edit_id;
        let color_idx = self.label_color_idx;
        let saving = self.label_saving;

        let mut list = div()
            .id("lbl-mgr-list")
            .w_full()
            .max_h(px(260.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(5.0));

        if labels.is_empty() {
            list = list.child(
                div()
                    .py(px(18.0))
                    .text_size(pal.fs(12.0))
                    .text_color(pal.muted)
                    .text_center()
                    .child(t(
                        lang,
                        "Chưa có thẻ phân loại nào. Tạo thẻ mới bên dưới.",
                        "No labels yet. Create one below.",
                    )),
            );
        } else {
            for lb in &labels {
                let lid = lb.id;
                let lb_name = lb.text.clone();
                let lb_color = lb.color.clone();
                let conv_cnt = lb.conversations.len();
                let is_editing = edit_id == Some(lid);
                let dot_hex = parse_hex_rgb(&lb_color)
                    .map(color_from_rgb)
                    .unwrap_or(pal.accent);

                let lb_name_for_edit = lb_name.clone();
                let lb_color_for_edit = lb_color.clone();
                let labels_for_del = labels.clone();

                list = list.child(
                    div()
                        .id(SharedString::from(format!("lbl-mgr-row-{lid}")))
                        .w_full()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(Radius::SM))
                        .bg(if is_editing {
                            pal.accent_soft
                        } else {
                            pal.surface2
                        })
                        .border_1()
                        .border_color(if is_editing { pal.accent } else { pal.border })
                        .flex()
                        .items_center()
                        .gap(px(9.0))
                        .child(
                            div()
                                .size(px(11.0))
                                .rounded_full()
                                .bg(dot_hex)
                                .flex_shrink_0(),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(pal.fs(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text)
                                .truncate()
                                .child(lb_name),
                        )
                        .child(
                            div()
                                .text_size(pal.fs(11.0))
                                .text_color(pal.muted)
                                .child(format!("{conv_cnt}")),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("lbl-mgr-edit-{lid}")))
                                .size(px(26.0))
                                .rounded(px(Radius::SM))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.surface3))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.label_edit_id = Some(lid);
                                    if let Some(ci) =
                                        LABEL_COLOR_SWATCHES.iter().position(|(h, _)| {
                                            h.eq_ignore_ascii_case(&lb_color_for_edit)
                                        })
                                    {
                                        this.label_color_idx = ci;
                                    }
                                    this.label_name_input.update(cx, |st, cx| {
                                        st.set_value(lb_name_for_edit.clone(), window, cx);
                                        st.focus(window, cx);
                                    });
                                    cx.notify();
                                }))
                                .child(icon(IconKind::Edit, 13.0, pal.text2)),
                        )
                        .child(
                            div()
                                .id(SharedString::from(format!("lbl-mgr-del-{lid}")))
                                .size(px(26.0))
                                .rounded(px(Radius::SM))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.danger_alpha(0.16)))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    let next: Vec<domain::ConvLabel> = labels_for_del
                                        .iter()
                                        .filter(|x| x.id != lid)
                                        .cloned()
                                        .collect();
                                    this.persist_labels(next, cx);
                                }))
                                .child(icon(IconKind::Trash, 13.0, pal.danger_fg)),
                        ),
                );
            }
        }

        let mut swatches = div().flex().items_center().gap(px(7.0));
        for (idx, &(_, rgb)) in LABEL_COLOR_SWATCHES.iter().enumerate() {
            let selected = idx == color_idx;
            swatches = swatches.child(
                div()
                    .id(SharedString::from(format!("lbl-swatch-{idx}")))
                    .size(px(22.0))
                    .rounded_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .border_2()
                    .border_color(if selected {
                        pal.accent
                    } else {
                        gpui::transparent_black()
                    })
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.label_color_idx = idx;
                        cx.notify();
                    }))
                    .child(div().size(px(14.0)).rounded_full().bg(color_from_rgb(rgb))),
            );
        }

        let card = div()
            .id("lbl-mgr-card")
            .w(px(430.0))
            .max_w(px(430.0))
            .rounded(px(Radius::SHEET))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border_strong)
            .shadow_xl()
            .overflow_hidden()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(modal_header(
                t(lang, "Quản lý thẻ phân loại", "Manage labels"),
                pal,
                move |_, cx| close_active_modal(cx),
            ))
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
                            .flex_col()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(pal.fs(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.text2)
                                            .child(if edit_id.is_some() {
                                                t(lang, "Chỉnh sửa thẻ", "Edit label")
                                            } else {
                                                t(lang, "Thêm thẻ mới", "Add new label")
                                            }),
                                    )
                                    .when(edit_id.is_some(), |el| {
                                        el.child(
                                            div()
                                                .id("lbl-mgr-cancel-edit")
                                                .text_size(pal.fs(12.0))
                                                .text_color(pal.muted)
                                                .cursor_pointer()
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    cx.stop_propagation();
                                                    this.label_edit_id = None;
                                                    this.label_name_input.update(cx, |st, cx| {
                                                        st.set_value("", window, cx);
                                                    });
                                                    cx.notify();
                                                }))
                                                .child(t(lang, "Huỷ sửa", "Cancel edit")),
                                        )
                                    }),
                            )
                            .child(Input::new(&self.label_name_input))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.0))
                                    .child(swatches)
                                    .child(
                                        div()
                                            .id("lbl-mgr-save")
                                            .h(px(32.0))
                                            .px(px(14.0))
                                            .rounded(px(Radius::SM))
                                            .bg(pal.accent)
                                            .text_color(pal.accent_ink)
                                            .text_size(pal.fs(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(pal.accent2))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                cx.stop_propagation();
                                                this.submit_label_form(window, cx);
                                            }))
                                            .child(if saving {
                                                t(lang, "Đang lưu…", "Saving…")
                                            } else if edit_id.is_some() {
                                                t(lang, "Cập nhật", "Update")
                                            } else {
                                                t(lang, "Thêm thẻ", "Add label")
                                            }),
                                    ),
                            ),
                    ),
            );

        modal_backdrop(
            "lbl-mgr-backdrop",
            pal,
            move |_, cx| close_active_modal(cx),
            card,
        )
    }
}
