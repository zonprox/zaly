//! Find & add friend by phone number tab inside `ContactsPaneView`.

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, div, px};
use gpui_component::Sizable as _;
use gpui_component::input::Input;
use zalo_domain::i18n::{Lang, t};
use zaly_state::actions;

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::modal_frame::action_btn;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_text_dots};
use crate::design::theme::Palette;

use super::workspace::ContactsPaneView;

impl ContactsPaneView {
    fn render_find_by_phone_card(
        &self,
        pal: Palette,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hide_names = AntiPeekFlags::from_app(cx).hide_names;
        let searching = self.phone_searching;
        let err = self.phone_error.clone();
        let found = self.phone_found.clone();

        let mut card = div()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .p(px(16.0))
            .rounded(px(14.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(icon(IconKind::Search, 16.0, pal.accent_fg))
                    .child(
                        div()
                            .text_size(pal.fs(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text)
                            .child(t(
                                lang,
                                "Tìm & Thêm bạn bằng số điện thoại",
                                "Find & Add friend by phone number",
                            )),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex_1()
                            .child(Input::new(&self.phone_input).small().cleanable(true)),
                    )
                    .child(
                        div()
                            .id("contacts-phone-search-btn")
                            .px(px(14.0))
                            .py(px(7.0))
                            .rounded(px(8.0))
                            .bg(pal.accent)
                            .text_color(pal.accent_ink)
                            .text_size(pal.fs(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.accent2))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.trigger_phone_search(cx);
                            }))
                            .child(if searching {
                                t(lang, "Đang tìm…", "Searching…")
                            } else {
                                t(lang, "Tìm kiếm", "Search")
                            }),
                    ),
            );

        if !err.is_empty() {
            card = card.child(
                div()
                    .px(px(12.0))
                    .py(px(8.0))
                    .rounded(px(8.0))
                    .bg(pal.danger_alpha(0.14))
                    .border_1()
                    .border_color(pal.danger_alpha(0.35))
                    .text_size(pal.fs(12.0))
                    .text_color(pal.danger_fg)
                    .child(err),
            );
        }

        if let Some(u) = found {
            let av = render_avatar(&u.avatar, &u.name, 58.0, u.online, pal, cx);
            let mut meta_parts = Vec::new();
            if u.gender == 1 {
                meta_parts.push(t(lang, "Nữ", "Female").to_string());
            } else if u.gender == 0 {
                meta_parts.push(t(lang, "Nam", "Male").to_string());
            }
            if !u.sdob.is_empty() {
                meta_parts.push(u.sdob.clone());
            }
            if !u.phone.is_empty() {
                meta_parts.push(u.phone.clone());
            }
            let meta_line = meta_parts.join(" · ");
            let uid_msg = u.uid.clone();

            let mut user_box = div()
                .id("phone-found-card")
                .group("phone-found-card")
                .flex()
                .flex_col()
                .gap(px(10.0))
                .p(px(14.0))
                .rounded(px(12.0))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .child(
                    div().flex().items_center().gap(px(12.0)).child(av).child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.0))
                            .child(mask_text_dots(
                                div()
                                    .text_size(pal.fs(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.text)
                                    .truncate()
                                    .child(u.name.clone())
                                    .into_any_element(),
                                "••••••",
                                hide_names,
                                "phone-found-card",
                                15.0,
                                pal.text,
                            ))
                            .child(mask_text_dots(
                                div()
                                    .text_size(pal.fs(12.0))
                                    .text_color(pal.muted)
                                    .truncate()
                                    .child(meta_line)
                                    .into_any_element(),
                                "••••••",
                                hide_names,
                                "phone-found-card",
                                12.0,
                                pal.muted,
                            )),
                    ),
                );

            if u.is_friend {
                user_box = user_box.child(div().flex().justify_end().child(action_btn(
                    "phone-found-chat-now",
                    t(lang, "Nhắn tin ngay", "Message now"),
                    true,
                    false,
                    pal,
                    move |_, cx| {
                        actions::chat::open_direct_chat(uid_msg.clone(), cx);
                    },
                )));
            } else {
                let uid_req = u.uid.clone();
                let name_req = u.name.clone();
                let greeting_val = self.greeting_input.read(cx).value().to_string();

                user_box = user_box
                    .child(Input::new(&self.greeting_input).small())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(8.0))
                            .child(action_btn(
                                "phone-found-msg",
                                t(lang, "Nhắn tin", "Message"),
                                false,
                                false,
                                pal,
                                move |_, cx| {
                                    actions::chat::open_direct_chat(uid_msg.clone(), cx);
                                },
                            ))
                            .child(action_btn(
                                "phone-found-send-req",
                                t(lang, "Gửi lời mời kết bạn", "Send friend request"),
                                true,
                                false,
                                pal,
                                move |_, cx| {
                                    actions::social::send_friend_req_now(
                                        uid_req.clone(),
                                        name_req.clone(),
                                        greeting_val.clone(),
                                        cx,
                                    );
                                },
                            )),
                    );
            }

            card = card.child(user_box);
        }

        card.into_any_element()
    }

    pub(super) fn render_phone_tab(
        &self,
        pal: Palette,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id("phone-find-scroll")
            .flex_1()
            .overflow_y_scroll()
            .p(px(20.0))
            .child(
                div()
                    .w_full()
                    .max_w(px(480.0))
                    .child(self.render_find_by_phone_card(pal, lang, cx)),
            )
            .into_any_element()
    }
}
