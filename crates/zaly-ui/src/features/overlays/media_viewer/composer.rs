//! Footer metadata bar (alias-preferred sender, timestamp, caption) and inline quoted
//! Comment composer (with Emoji/Sticker picker trigger) for [`MediaViewerWindowView`].

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, MouseButton, div, px};
use gpui_component::Sizable as _;
use gpui_component::input::Textarea;
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zaly_state::{AppRegistry, LightboxItem, PickerTarget, actions};

use crate::design::format::{fmt_rel_time, local_offset_for};
use crate::design::icons::{IconKind, icon};
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

use super::replies_panel::resolve_display_sender;
use super::window::MediaViewerWindowView;

impl MediaViewerWindowView {
    pub(super) fn render_footer_and_composer(
        &self,
        item: &LightboxItem,
        replies_count: usize,
        lang: Lang,
        pal: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let sender = resolve_display_sender(&item.sender_uid, &item.sender, item.mine, lang, cx);
        let offset = local_offset_for(Some(cx));
        let ts_lbl = if item.ts > 0 {
            fmt_rel_time(item.ts, lang, offset)
        } else {
            String::new()
        };
        let caption = item.caption.trim();
        let can_comment = !item.thread_id.trim().is_empty();

        let view_comment = cx.entity().clone();
        let view_replies = cx.entity().clone();
        let comment_open = self.comment_open;
        let replies_open = self.replies_open;

        let mut meta_left = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(pal.fs(TypeScale::CALLOUT))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.stage_text)
                            .truncate()
                            .child(sender),
                    )
                    .when(!ts_lbl.is_empty(), |d| {
                        d.child(
                            div()
                                .text_size(pal.fs(11.0))
                                .text_color(pal.stage_muted)
                                .whitespace_nowrap()
                                .child(ts_lbl),
                        )
                    }),
            );
        if !caption.is_empty() {
            meta_left = meta_left.child(
                div()
                    .text_size(pal.fs(TypeScale::CAPTION))
                    .text_color(pal.stage_muted)
                    .truncate()
                    .child(caption.to_string()),
            );
        }

        let mut actions_right = div().flex().items_center().gap(px(8.0)).flex_shrink_0();
        if can_comment {
            actions_right = actions_right
                .child(
                    div()
                        .id("mv-toggle-comment")
                        .h(px(30.0))
                        .px(px(11.0))
                        .rounded(px(Radius::SM))
                        .bg(if comment_open {
                            pal.accent
                        } else {
                            pal.stage_surface
                        })
                        .border_1()
                        .border_color(if comment_open {
                            pal.accent
                        } else {
                            pal.stage_border
                        })
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(pal.fs(TypeScale::CAPTION))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if comment_open {
                            pal.accent_ink
                        } else {
                            pal.stage_text
                        })
                        .cursor_pointer()
                        .hover(move |s| {
                            if comment_open {
                                s.bg(pal.accent2)
                            } else {
                                s.bg(pal.stage_surface_hover)
                            }
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            view_comment.update(cx, |this, cx| {
                                this.toggle_comment_composer(window, cx);
                            });
                        })
                        .child(icon(
                            IconKind::Chat,
                            13.0,
                            if comment_open {
                                pal.accent_ink
                            } else {
                                pal.stage_text
                            },
                        ))
                        .child(t(lang, "Bình luận", "Comment")),
                )
                .child(
                    div()
                        .id("mv-toggle-replies")
                        .h(px(30.0))
                        .px(px(11.0))
                        .rounded(px(Radius::SM))
                        .bg(if replies_open {
                            pal.stage_accent_alpha(0.24)
                        } else {
                            pal.stage_surface
                        })
                        .border_1()
                        .border_color(if replies_open {
                            pal.accent
                        } else {
                            pal.stage_border
                        })
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(pal.fs(TypeScale::CAPTION))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.stage_text)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.stage_surface_hover))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            view_replies.update(cx, |this, cx| {
                                this.replies_open = !this.replies_open;
                                cx.notify();
                            });
                        })
                        .child(icon(IconKind::Reply, 13.0, pal.stage_text))
                        .child(if replies_count > 0 {
                            format!("{} ({replies_count})", t(lang, "Phản hồi", "Replies"))
                        } else {
                            t(lang, "Phản hồi", "Replies").to_string()
                        }),
                );
        }

        let meta_row = div()
            .w_full()
            .min_h(px(48.0))
            .px(px(16.0))
            .py(px(8.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.0))
            .child(meta_left)
            .child(actions_right);

        let mut footer = div()
            .id("mv-footer")
            .w_full()
            .flex_shrink_0()
            .bg(pal.stage_glass)
            .border_t_1()
            .border_color(pal.stage_border)
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(meta_row);

        if comment_open && can_comment {
            let picker_state = AppRegistry::get(cx).picker.read(cx);
            let mv_picker_open =
                picker_state.sticker_open && picker_state.target == PickerTarget::MediaViewer;
            let mv_picker_tab = picker_state.pick_tab;

            let view_send = cx.entity().clone();
            let view_clear_target = cx.entity().clone();

            let mut composer_col = div()
                .w_full()
                .px(px(16.0))
                .pb(px(10.0))
                .pt(px(4.0))
                .border_t_1()
                .border_color(pal.stage_border)
                .flex()
                .flex_col()
                .gap(px(6.0));

            if let Some(target_msg) = self.reply_target_override.as_ref() {
                let target_sender = resolve_display_sender(
                    &target_msg.sender_uid,
                    &target_msg.sender,
                    target_msg.mine,
                    lang,
                    cx,
                );
                let target_txt = target_msg.text.trim().to_string();
                composer_col = composer_col.child(
                    div()
                        .w_full()
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.stage_surface)
                        .border_1()
                        .border_color(pal.stage_border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(pal.fs(11.0))
                                .text_color(pal.stage_muted)
                                .truncate()
                                .child(format!(
                                    "{} {}: {}",
                                    t(lang, "Đang trả lời", "Replying to"),
                                    target_sender,
                                    if target_txt.is_empty() {
                                        t(lang, "[Tin nhắn]", "[Message]")
                                    } else {
                                        target_txt.as_str()
                                    }
                                )),
                        )
                        .child(
                            div()
                                .id("mv-clear-reply-override")
                                .size(px(20.0))
                                .rounded(px(Radius::XS))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.stage_surface_hover))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    view_clear_target.update(cx, |this, cx| {
                                        this.reply_target_override = None;
                                        cx.notify();
                                    });
                                })
                                .child(icon(IconKind::Close, 11.0, pal.stage_muted)),
                        ),
                );
            }

            let can_send = !self.comment_input.read(cx).value().trim().is_empty();
            composer_col = composer_col.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .id("mv-emoji-btn")
                            .size(px(32.0))
                            .rounded(px(Radius::SM))
                            .bg(if mv_picker_open && mv_picker_tab == 1 {
                                pal.stage_accent_alpha(0.28)
                            } else {
                                pal.stage_surface
                            })
                            .border_1()
                            .border_color(pal.stage_border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.stage_surface_hover))
                            .tooltip(move |window, cx| {
                                Tooltip::new(t(lang, "Biểu tượng cảm xúc", "Emoji"))
                                    .build(window, cx)
                            })
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                actions::picker::open_picker_for(PickerTarget::MediaViewer, 1, cx);
                            })
                            .child(icon(IconKind::Smile, 16.0, pal.stage_text)),
                    )
                    .child(
                        div()
                            .id("mv-sticker-btn")
                            .size(px(32.0))
                            .rounded(px(Radius::SM))
                            .bg(if mv_picker_open && mv_picker_tab == 0 {
                                pal.stage_accent_alpha(0.28)
                            } else {
                                pal.stage_surface
                            })
                            .border_1()
                            .border_color(pal.stage_border)
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.stage_surface_hover))
                            .tooltip(move |window, cx| {
                                Tooltip::new(t(lang, "Nhãn dán", "Stickers")).build(window, cx)
                            })
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                actions::picker::open_picker_for(PickerTarget::MediaViewer, 0, cx);
                            })
                            .child(icon(IconKind::Sticker, 16.0, pal.stage_text)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .capture_key_down(cx.listener(|this, ev, window, cx| {
                                let _ = this.handle_comment_capture_key_down(ev, window, cx);
                            }))
                            .child(Textarea::new(&self.comment_input).small()),
                    )
                    .child(
                        div()
                            .id("mv-comment-send")
                            .size(px(32.0))
                            .rounded_full()
                            .bg(if can_send {
                                pal.accent
                            } else {
                                pal.stage_surface
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .flex_shrink_0()
                            .when(can_send, |d| {
                                d.cursor_pointer()
                                    .hover(move |s| s.bg(pal.accent2))
                                    .on_click(move |_, window, cx| {
                                        cx.stop_propagation();
                                        view_send.update(cx, |this, cx| {
                                            this.submit_comment(window, cx);
                                        });
                                    })
                            })
                            .child(icon(
                                IconKind::Send,
                                14.0,
                                if can_send {
                                    pal.accent_ink
                                } else {
                                    pal.stage_muted
                                },
                            )),
                    ),
            );

            footer = footer.child(composer_col);
        }

        footer.into_any_element()
    }
}
