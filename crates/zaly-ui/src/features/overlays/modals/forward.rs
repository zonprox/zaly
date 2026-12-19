//! Forward message / batch-forward modal (`ForwardDialog`).

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, FontWeight, SharedString, Window, div, px};
use gpui_component::input::Input;
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::checkbox::render_checkbox;
use crate::design::primitives::modal_frame::{action_btn, modal_backdrop, modal_header};
use crate::design::theme::Palette;
use crate::features::overlays::menus::msg_preview_summary;

use super::{GlobalModalsView, close_active_modal};

fn forward_preview_from_snapshot(
    snapshot: Option<&(String, Vec<domain::Message>)>,
) -> Option<(usize, domain::Message, String)> {
    let (tid, list) = snapshot?;
    let first = list.first()?.clone();
    let mut key = format!("{tid}:{}:", list.len());
    for m in list {
        key.push_str(&m.id);
        key.push(':');
        key.push_str(&m.cli_id);
        key.push(':');
        key.push_str(&m.ts.to_string());
        key.push(';');
    }
    Some((list.len(), first, key))
}

impl GlobalModalsView {
    pub(super) fn has_forward_snapshot(&self, cx: &App) -> bool {
        AppRegistry::get(cx)
            .overlay
            .read(cx)
            .forward_snapshot
            .as_ref()
            .is_some_and(|(_, list)| !list.is_empty())
    }

    pub(super) fn submit_forward(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.has_forward_snapshot(cx) || self.forward_picked.is_empty() {
            return;
        }
        let targets: Vec<String> = {
            let conv = AppRegistry::get(cx).conversation.read(cx);
            self.forward_picked
                .iter()
                .filter(|id| {
                    conv.threads.iter().any(|t| {
                        &t.id == *id && (!t.hidden || conv.unlocked_hidden.contains(&t.id))
                    })
                })
                .cloned()
                .collect()
        };
        if targets.is_empty() {
            return;
        }
        actions::message::forward_snapshot_now(targets, cx);
        self.forward_picked.clear();
        self.forward_search_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        self.forward_note_input
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        close_active_modal(cx);
    }

    pub(super) fn render_forward_dialog(
        &mut self,
        search_q: &str,
        lang: zalo_domain::i18n::Lang,
        pal: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let reg = AppRegistry::cloned(cx);
        let (snap_count, first_msg, key) =
            forward_preview_from_snapshot(reg.overlay.read(cx).forward_snapshot.as_ref())?;
        if self.forward_last_key != key {
            self.forward_last_key = key;
            self.forward_picked.clear();
            self.forward_search_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
            self.forward_note_input
                .update(cx, |inp, cx| inp.set_value("", window, cx));
        }

        let targets = {
            let conv = reg.conversation.read(cx);
            let tid = conv.active.as_deref()?;
            let q = search_q.trim().to_lowercase();
            conv.threads
                .iter()
                .filter(|t| {
                    t.id != tid && !t.oa && (!t.hidden || conv.unlocked_hidden.contains(&t.id))
                })
                .filter(|t| q.is_empty() || t.name.to_lowercase().contains(&q))
                .cloned()
                .collect::<Vec<domain::Thread>>()
        };

        let is_multi = snap_count > 1;
        let title = if is_multi {
            if lang.is_en() {
                format!("Share {snap_count} messages")
            } else {
                format!("Chia sẻ {snap_count} tin nhắn")
            }
        } else {
            t(lang, "Chia sẻ tin nhắn", "Share message").to_string()
        };
        let snippet = if is_multi {
            if lang.is_en() {
                format!("{snap_count} selected messages")
            } else {
                format!("{snap_count} tin nhắn đã chọn")
            }
        } else {
            msg_preview_summary(&first_msg)
        };

        let selected_count = self.forward_picked.len();

        let mut list = div()
            .id("fwd-list-scroll")
            .h(px(250.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(4.0));

        if targets.is_empty() {
            list = list.child(
                div()
                    .py(px(28.0))
                    .text_center()
                    .text_size(pal.fs(12.0))
                    .text_color(pal.muted)
                    .child(t(
                        lang,
                        "Không có hội thoại phù hợp",
                        "No matching conversations",
                    )),
            );
        } else {
            for (i, th) in targets.iter().enumerate() {
                let is_picked = self.forward_picked.iter().any(|x| x == &th.id);
                let target_id = th.id.clone();
                let view_pick = cx.entity().clone();
                let display_name = if th.cloud {
                    zalo_domain::model::resolve_cloud_display_name(&th.name, &th.id)
                } else {
                    th.name.clone()
                };
                let subtitle = if th.cloud {
                    Some(t(lang, "Lưu trữ cá nhân", "Personal Storage"))
                } else if th.group {
                    Some(t(lang, "Nhóm", "Group"))
                } else {
                    None
                };

                list = list.child(
                    div()
                        .id(SharedString::from(format!("fwd-row-{i}")))
                        .w_full()
                        .px(px(9.0))
                        .py(px(7.0))
                        .rounded(px(8.0))
                        .bg(if is_picked {
                            pal.accent_soft
                        } else {
                            pal.surface2
                        })
                        .border_1()
                        .border_color(if is_picked { pal.accent } else { pal.border })
                        .flex()
                        .items_center()
                        .gap(px(9.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            view_pick.update(cx, |this, cx| {
                                if let Some(pos) =
                                    this.forward_picked.iter().position(|x| x == &target_id)
                                {
                                    this.forward_picked.remove(pos);
                                } else {
                                    this.forward_picked.push(target_id.clone());
                                }
                                cx.notify();
                            });
                        })
                        .child(render_checkbox(is_picked, true, pal))
                        .child(render_avatar(
                            &th.avatar,
                            &display_name,
                            34.0,
                            false,
                            pal,
                            cx,
                        ))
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
                                        .child(display_name),
                                )
                                .when_some(subtitle, |el, sub| {
                                    el.child(
                                        div()
                                            .text_size(pal.fs(11.0))
                                            .text_color(pal.muted)
                                            .child(sub),
                                    )
                                }),
                        ),
                );
            }
        }

        let view_clr = cx.entity().clone();
        let view_send = cx.entity().clone();
        let send_lbl = if selected_count > 1 {
            format!("{} ({selected_count})", t(lang, "Chia sẻ", "Share"))
        } else {
            t(lang, "Chia sẻ", "Share").to_string()
        };

        let card = div()
            .w(px(460.0))
            .rounded(px(14.0))
            .bg(pal.sheet_bg())
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(modal_header(title, pal, move |_, cx| {
                close_active_modal(cx);
            }))
            .child(
                div()
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .child(
                        div()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(8.0))
                            .bg(pal.surface2)
                            .border_l_2()
                            .border_color(pal.accent)
                            .text_size(pal.fs(12.0))
                            .text_color(pal.muted)
                            .child(snippet),
                    )
                    .child(Input::new(&self.forward_search_input).cleanable(true))
                    .child(list)
                    .child(Input::new(&self.forward_note_input))
                    .child(
                        div()
                            .pt(px(10.0))
                            .border_t_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(
                                if selected_count == 0 {
                                    t(
                                        lang,
                                        "Chọn một hoặc nhiều hội thoại",
                                        "Select one or more conversations",
                                    )
                                    .to_string()
                                } else {
                                    format!(
                                        "{} {selected_count} {}",
                                        t(lang, "Đã chọn", "Selected"),
                                        t(lang, "hội thoại", "conversations")
                                    )
                                },
                            ))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.0))
                                    .when(selected_count > 0, |el| {
                                        el.child(action_btn(
                                            "fwd-clear",
                                            t(lang, "Bỏ chọn", "Clear"),
                                            false,
                                            false,
                                            pal,
                                            move |_, cx| {
                                                view_clr.update(cx, |this, cx| {
                                                    this.forward_picked.clear();
                                                    cx.notify();
                                                });
                                            },
                                        ))
                                    })
                                    .child(if selected_count > 0 {
                                        action_btn(
                                            "fwd-submit",
                                            send_lbl,
                                            true,
                                            false,
                                            pal,
                                            move |window, cx| {
                                                view_send.update(cx, |this, cx| {
                                                    this.submit_forward(window, cx);
                                                });
                                            },
                                        )
                                    } else {
                                        div()
                                            .px(px(13.0))
                                            .py(px(7.0))
                                            .rounded(px(8.0))
                                            .bg(pal.surface2)
                                            .text_size(pal.fs(13.0))
                                            .text_color(pal.faint)
                                            .opacity(0.6)
                                            .child(send_lbl)
                                            .into_any_element()
                                    }),
                            ),
                    ),
            );

        Some(modal_backdrop(
            "forward-modal-backdrop",
            pal,
            move |_, cx| {
                close_active_modal(cx);
            },
            card,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forward_preview_reads_snapshot_without_chat_index_fallback() {
        assert!(forward_preview_from_snapshot(None).is_none());
        assert!(forward_preview_from_snapshot(Some(&("t1".into(), Vec::new()))).is_none());

        let m = domain::Message {
            id: "m-snap".into(),
            cli_id: "c-snap".into(),
            ts: 42,
            text: "frozen payload".into(),
            ..Default::default()
        };
        let snap = ("t1".to_string(), vec![m]);
        let (count, first, key) = forward_preview_from_snapshot(Some(&snap)).unwrap();
        assert_eq!(count, 1);
        assert_eq!(first.id, "m-snap");
        assert_eq!(first.text, "frozen payload");
        assert!(key.contains("m-snap"));
    }
}
