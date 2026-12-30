//! Friend requests & friend suggestions tab inside `ContactsPaneView`.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, ElementId, FontWeight, MouseButton, SharedString, Window, div, px,
};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::format::{fmt_rel_time, local_offset_for};
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_content_area_full, mask_text_dots};
use crate::design::primitives::section_title::section_title;
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::workspace::ContactsPaneView;

const MAX_REQUEST_MSG_CHARS: usize = 280;

fn clip_request_msg(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= MAX_REQUEST_MSG_CHARS {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(MAX_REQUEST_MSG_CHARS).collect();
        s.push('…');
        s
    }
}

type ReqCardClick = Box<dyn Fn(&mut Window, &mut App) + 'static>;

fn req_card_btn(
    id: ElementId,
    ico: IconKind,
    label: &'static str,
    primary: bool,
    pal: Palette,
    on_click: ReqCardClick,
) -> AnyElement {
    let (bg, hover_bg, fg, border) = if primary {
        (pal.accent, pal.accent2, pal.accent_ink, pal.accent)
    } else {
        (pal.surface2, pal.surface3, pal.text, pal.border)
    };
    div()
        .id(id)
        .flex_1()
        .h(px(32.0))
        .px(px(10.0))
        .rounded(px(Radius::SM))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .text_size(pal.fs(12.0))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(fg)
        .whitespace_nowrap()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
        .child(icon(ico, 13.0, fg))
        .child(label)
        .into_any_element()
}

impl ContactsPaneView {
    pub(super) fn render_requests_tab(
        &self,
        pal: Palette,
        lang: Lang,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let offset = local_offset_for(Some(cx));
        let peek = AntiPeekFlags::from_app(cx);
        let soc = AppRegistry::get(cx).social.read(cx);
        let loading = soc.reqs_loading;
        let incoming: Vec<domain::FriendRequest> = soc
            .incoming_reqs
            .iter()
            .filter(|r| r.incoming)
            .cloned()
            .collect();
        let suggestions: Vec<domain::FriendRequest> = soc
            .incoming_reqs
            .iter()
            .filter(|r| !r.incoming)
            .cloned()
            .collect();
        let sent = soc.sent_reqs.clone();

        let vw = f32::from(window.viewport_size().width);
        let side_w = if vw > 100.0 && vw < 900.0 {
            0.0
        } else if vw > 100.0 && vw < 1060.0 {
            286.0
        } else {
            320.0
        };
        let pane_w = if vw > 100.0 {
            (vw - 64.0 - side_w).max(280.0)
        } else {
            780.0
        };
        let compact_cards = pane_w < 620.0;
        let card_w = if compact_cards {
            (pane_w - 32.0).clamp(240.0, 560.0)
        } else {
            286.0
        };

        let summary_pill = |label: String, highlight: bool| {
            div()
                .px(px(10.0))
                .py(px(4.5))
                .rounded_full()
                .bg(if highlight {
                    pal.accent_soft
                } else {
                    pal.surface2
                })
                .border_1()
                .border_color(if highlight { pal.accent } else { pal.border })
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if highlight { pal.accent_fg } else { pal.text2 })
                .whitespace_nowrap()
                .child(label)
        };

        let mut scroller = div()
            .id("friend-reqs-scroll")
            .flex_1()
            .overflow_y_scroll()
            .p(px(if compact_cards { 14.0 } else { 20.0 }))
            .flex()
            .flex_col()
            .gap(px(18.0))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .child(summary_pill(
                        format!("{} ({})", t(lang, "Đã nhận", "Received"), incoming.len()),
                        !incoming.is_empty(),
                    ))
                    .child(summary_pill(
                        format!("{} ({})", t(lang, "Đã gửi", "Sent"), sent.len()),
                        false,
                    ))
                    .child(summary_pill(
                        format!(
                            "{} ({})",
                            t(lang, "Có thể bạn quen", "Suggestions"),
                            suggestions.len()
                        ),
                        false,
                    )),
            );

        let mut inc_sec = div().flex().flex_col().gap(px(10.0)).child(section_title(
            format!(
                "{} ({})",
                t(lang, "Lời mời đã nhận", "Received requests"),
                incoming.len()
            ),
            pal,
        ));
        if incoming.is_empty() {
            inc_sec = inc_sec.child(
                div()
                    .p(px(14.0))
                    .rounded(px(Radius::LG))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.line_soft)
                    .text_size(pal.fs(12.0))
                    .text_color(pal.muted)
                    .child(if loading {
                        t(lang, "Đang kiểm tra lời mời…", "Checking friend requests…")
                    } else {
                        t(
                            lang,
                            "Không có lời mời kết bạn nào đang chờ",
                            "No pending friend requests",
                        )
                    }),
            );
        } else {
            let total_inc = incoming.len();
            let shown_inc = self.incoming_limit.min(total_inc);
            let remaining_inc = total_inc.saturating_sub(shown_inc);
            let mut grid = div().flex().flex_wrap().gap(px(10.0));
            for r in incoming.into_iter().take(shown_inc) {
                let av = render_avatar(&r.avatar, &r.name, 46.0, false, pal, cx);
                let when = fmt_rel_time(r.ts, lang, offset);
                let uid_key = r.uid.clone();
                let uid_acc = r.uid.clone();
                let name_acc = r.name.clone();
                let uid_rej = r.uid.clone();
                let hover_grp = format!("req-in-hover-{uid_key}");
                let prof_member = domain::GroupMember {
                    uid: r.uid.clone(),
                    name: r.name.clone(),
                    avatar: r.avatar.clone(),
                    ..Default::default()
                };

                let mut card = div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "req-in-card-{uid_key}"
                    ))))
                    .group(SharedString::from(hover_grp.clone()))
                    .w(px(card_w))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .p(px(13.0))
                    .rounded(px(Radius::PANEL))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.border)
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "req-in-head-{uid_key}"
                            ))))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                actions::social::open_person_card(prof_member.clone(), cx);
                            })
                            .child(av)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(mask_text_dots(
                                        div()
                                            .text_size(pal.fs(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.text)
                                            .truncate()
                                            .child(r.name.clone())
                                            .into_any_element(),
                                        "••••••",
                                        peek.hide_names,
                                        &hover_grp,
                                        13.5,
                                        pal.text,
                                    ))
                                    .when(!when.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .text_size(pal.fs(12.0))
                                                .text_color(pal.muted)
                                                .child(when),
                                        )
                                    }),
                            ),
                    );
                let clipped_msg = clip_request_msg(&r.msg);
                if !clipped_msg.is_empty() {
                    let msg_box = div()
                        .w_full()
                        .max_h(px(96.0))
                        .overflow_hidden()
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.line_soft)
                        .text_size(pal.fs(12.0))
                        .text_color(pal.text2)
                        .child(clipped_msg)
                        .into_any_element();
                    card = card.child(mask_content_area_full(
                        msg_box,
                        peek.hide_preview,
                        &hover_grp,
                        0.0,
                        Some(
                            div()
                                .w_full()
                                .px(px(10.0))
                                .py(px(8.0))
                                .rounded(px(Radius::SM))
                                .bg(pal.surface2)
                                .border_1()
                                .border_color(pal.line_soft)
                                .text_size(pal.fs(12.0))
                                .text_color(pal.muted)
                                .child("••••••")
                                .into_any_element(),
                        ),
                    ));
                }
                card = card.child(
                    div()
                        .mt_auto()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(req_card_btn(
                            ElementId::Name(SharedString::from(format!("req-rej-{uid_key}"))),
                            IconKind::Close,
                            t(lang, "Từ chối", "Decline"),
                            false,
                            pal,
                            Box::new(move |_, cx| {
                                actions::social::reject_friend_now(uid_rej.clone(), cx);
                            }),
                        ))
                        .child(req_card_btn(
                            ElementId::Name(SharedString::from(format!("req-acc-{uid_key}"))),
                            IconKind::Check,
                            t(lang, "Đồng ý", "Accept"),
                            true,
                            pal,
                            Box::new(move |_, cx| {
                                actions::social::accept_friend_now(
                                    uid_acc.clone(),
                                    name_acc.clone(),
                                    cx,
                                );
                            }),
                        )),
                );
                grid = grid.child(card);
            }
            inc_sec = inc_sec.child(grid);
            if remaining_inc > 0 {
                let next_step = remaining_inc.min(24);
                inc_sec = inc_sec.child(
                    div()
                        .id("req-in-load-more")
                        .self_center()
                        .px(px(14.0))
                        .py(px(8.0))
                        .rounded_full()
                        .bg(pal.accent_soft)
                        .border_1()
                        .border_color(pal.accent)
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.accent_fg)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.incoming_limit = this.incoming_limit.saturating_add(24);
                            cx.notify();
                        }))
                        .child(icon(IconKind::ChevronDown, 14.0, pal.accent_fg))
                        .child(format!(
                            "{} +{next_step} ({} {remaining_inc})",
                            t(lang, "Xem thêm", "Load more"),
                            t(lang, "còn", "left"),
                        )),
                );
            }
        }
        scroller = scroller.child(inc_sec);

        let mut sent_sec = div().flex().flex_col().gap(px(10.0)).child(section_title(
            format!(
                "{} ({})",
                t(lang, "Lời mời đã gửi", "Sent requests"),
                sent.len()
            ),
            pal,
        ));
        if sent.is_empty() {
            sent_sec = sent_sec.child(
                div()
                    .p(px(14.0))
                    .rounded(px(Radius::LG))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.line_soft)
                    .text_size(pal.fs(12.0))
                    .text_color(pal.muted)
                    .child(t(
                        lang,
                        "Bạn chưa có lời mời kết bạn nào đang chờ phản hồi",
                        "You have no pending sent requests",
                    )),
            );
        } else {
            let total_sent = sent.len();
            let shown_sent = self.sent_limit.min(total_sent);
            let remaining_sent = total_sent.saturating_sub(shown_sent);
            let mut grid = div().flex().flex_wrap().gap(px(10.0));
            for r in sent.into_iter().take(shown_sent) {
                let av = render_avatar(&r.avatar, &r.name, 46.0, false, pal, cx);
                let when = fmt_rel_time(r.ts, lang, offset);
                let sub = if when.is_empty() {
                    t(lang, "Đã gửi lời mời", "Request sent").to_string()
                } else {
                    format!("{} · {when}", t(lang, "Đã gửi", "Sent"))
                };
                let uid_key = r.uid.clone();
                let uid_undo = r.uid.clone();
                let hover_grp = format!("req-sent-hover-{uid_key}");
                let prof_member = domain::GroupMember {
                    uid: r.uid.clone(),
                    name: r.name.clone(),
                    avatar: r.avatar.clone(),
                    ..Default::default()
                };

                let mut card = div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "req-sent-card-{uid_key}"
                    ))))
                    .group(SharedString::from(hover_grp.clone()))
                    .w(px(card_w))
                    .max_w_full()
                    .flex()
                    .flex_col()
                    .gap(px(10.0))
                    .p(px(13.0))
                    .rounded(px(Radius::PANEL))
                    .bg(pal.surface)
                    .border_1()
                    .border_color(pal.border)
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "req-sent-head-{uid_key}"
                            ))))
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .cursor_pointer()
                            .on_click(move |_, _, cx| {
                                actions::social::open_person_card(prof_member.clone(), cx);
                            })
                            .child(av)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(mask_text_dots(
                                        div()
                                            .text_size(pal.fs(13.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.text)
                                            .truncate()
                                            .child(r.name.clone())
                                            .into_any_element(),
                                        "••••••",
                                        peek.hide_names,
                                        &hover_grp,
                                        13.5,
                                        pal.text,
                                    ))
                                    .child(
                                        div()
                                            .text_size(pal.fs(12.0))
                                            .text_color(pal.muted)
                                            .child(sub),
                                    ),
                            ),
                    );
                let clipped_msg = clip_request_msg(&r.msg);
                if !clipped_msg.is_empty() {
                    let msg_box = div()
                        .w_full()
                        .max_h(px(96.0))
                        .overflow_hidden()
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.line_soft)
                        .text_size(pal.fs(12.0))
                        .text_color(pal.text2)
                        .child(clipped_msg)
                        .into_any_element();
                    card = card.child(mask_content_area_full(
                        msg_box,
                        peek.hide_preview,
                        &hover_grp,
                        0.0,
                        Some(
                            div()
                                .w_full()
                                .px(px(10.0))
                                .py(px(8.0))
                                .rounded(px(Radius::SM))
                                .bg(pal.surface2)
                                .border_1()
                                .border_color(pal.line_soft)
                                .text_size(pal.fs(12.0))
                                .text_color(pal.muted)
                                .child("••••••")
                                .into_any_element(),
                        ),
                    ));
                }
                card = card.child(div().mt_auto().flex().items_center().child(req_card_btn(
                    ElementId::Name(SharedString::from(format!("req-undo-{uid_key}"))),
                    IconKind::Close,
                    t(lang, "Thu hồi lời mời", "Withdraw request"),
                    false,
                    pal,
                    Box::new(move |_, cx| {
                        actions::social::undo_friend_req_now(uid_undo.clone(), cx);
                    }),
                )));
                grid = grid.child(card);
            }
            sent_sec = sent_sec.child(grid);
            if remaining_sent > 0 {
                let next_step = remaining_sent.min(24);
                sent_sec = sent_sec.child(
                    div()
                        .id("req-sent-load-more")
                        .self_center()
                        .px(px(14.0))
                        .py(px(8.0))
                        .rounded_full()
                        .bg(pal.accent_soft)
                        .border_1()
                        .border_color(pal.accent)
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.accent_fg)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.sent_limit = this.sent_limit.saturating_add(24);
                            cx.notify();
                        }))
                        .child(icon(IconKind::ChevronDown, 14.0, pal.accent_fg))
                        .child(format!(
                            "{} +{next_step} ({} {remaining_sent})",
                            t(lang, "Xem thêm", "Load more"),
                            t(lang, "còn", "left"),
                        )),
                );
            }
        }
        scroller = scroller.child(sent_sec);

        if !suggestions.is_empty() {
            let total_sg = suggestions.len();
            let shown_sg = self.suggestions_limit.min(total_sg);
            let remaining_sg = total_sg.saturating_sub(shown_sg);

            let mut sg_sec = div().flex().flex_col().gap(px(10.0)).child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(section_title(
                        format!(
                            "{} ({total_sg})",
                            t(lang, "Có thể bạn quen", "People you may know"),
                        ),
                        pal,
                    ))
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .text_color(pal.muted)
                            .child(format!(
                                "{} {shown_sg}/{total_sg}",
                                t(lang, "Đang hiển thị", "Showing")
                            )),
                    ),
            );
            let mut grid = div().flex().flex_wrap().gap(px(10.0));
            for r in suggestions.into_iter().take(shown_sg) {
                let av = render_avatar(&r.avatar, &r.name, 46.0, false, pal, cx);
                let uid_key = r.uid.clone();
                let uid_add = r.uid.clone();
                let name_add = r.name.clone();
                let av_add = r.avatar.clone();
                let prof_member = domain::GroupMember {
                    uid: r.uid.clone(),
                    name: r.name.clone(),
                    avatar: r.avatar.clone(),
                    ..Default::default()
                };

                let hover_grp = format!("req-sg-hover-{uid_key}");
                grid = grid.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "req-sg-card-{uid_key}"
                        ))))
                        .group(SharedString::from(hover_grp.clone()))
                        .w(px(card_w))
                        .max_w_full()
                        .flex()
                        .flex_col()
                        .gap(px(10.0))
                        .p(px(13.0))
                        .rounded(px(Radius::PANEL))
                        .bg(pal.surface)
                        .border_1()
                        .border_color(pal.border)
                        .child(
                            div()
                                .id(ElementId::Name(SharedString::from(format!(
                                    "req-sg-head-{uid_key}"
                                ))))
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .cursor_pointer()
                                .on_click(move |_, _, cx| {
                                    actions::social::open_person_card(prof_member.clone(), cx);
                                })
                                .child(av)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.0))
                                        .child(mask_text_dots(
                                            div()
                                                .text_size(pal.fs(13.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.text)
                                                .truncate()
                                                .child(r.name.clone())
                                                .into_any_element(),
                                            "••••••",
                                            peek.hide_names,
                                            &hover_grp,
                                            13.5,
                                            pal.text,
                                        ))
                                        .child(
                                            div()
                                                .text_size(pal.fs(12.0))
                                                .text_color(pal.muted)
                                                .child(t(
                                                    lang,
                                                    "Gợi ý kết bạn",
                                                    "Friend suggestion",
                                                )),
                                        ),
                                ),
                        )
                        .child(div().mt_auto().flex().items_center().child(req_card_btn(
                            ElementId::Name(SharedString::from(format!("req-sg-{uid_key}"))),
                            IconKind::UserPlus,
                            t(lang, "Kết bạn", "Add Friend"),
                            true,
                            pal,
                            Box::new(move |_, cx| {
                                crate::features::overlays::open_add_friend_greeting_modal(
                                    uid_add.clone(),
                                    name_add.clone(),
                                    av_add.clone(),
                                    None,
                                    cx,
                                );
                            }),
                        ))),
                );
            }
            sg_sec = sg_sec.child(grid);
            if remaining_sg > 0 {
                let next_step = remaining_sg.min(18);
                sg_sec = sg_sec.child(
                    div()
                        .w_full()
                        .pt(px(4.0))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id("req-sg-load-more")
                                .px(px(14.0))
                                .py(px(8.0))
                                .rounded_full()
                                .bg(pal.accent_soft)
                                .border_1()
                                .border_color(pal.accent)
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_size(pal.fs(12.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.accent_fg)
                                .cursor_pointer()
                                .hover(move |s| s.bg(pal.surface3))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.suggestions_limit =
                                        this.suggestions_limit.saturating_add(18);
                                    cx.notify();
                                }))
                                .child(icon(IconKind::ChevronDown, 14.0, pal.accent_fg))
                                .child(format!(
                                    "{} +{next_step} ({} {remaining_sg})",
                                    t(lang, "Xem thêm", "Load more"),
                                    t(lang, "còn", "left"),
                                )),
                        )
                        .when(remaining_sg > 18, |el| {
                            el.child(
                                div()
                                    .id("req-sg-load-all")
                                    .px(px(12.0))
                                    .py(px(8.0))
                                    .rounded_full()
                                    .bg(pal.surface2)
                                    .border_1()
                                    .border_color(pal.border)
                                    .text_size(pal.fs(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text2)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.suggestions_limit = total_sg;
                                        cx.notify();
                                    }))
                                    .child(format!(
                                        "{} ({total_sg})",
                                        t(lang, "Xem tất cả", "Show all")
                                    )),
                            )
                        }),
                );
            }
            scroller = scroller.child(sg_sec);
        }

        scroller.into_any_element()
    }
}
