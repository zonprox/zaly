//! Add Friend greeting modal (`ActiveModal::AddFriendGreeting`) with 150-char limit.

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, FontWeight, Window, div, px};
use gpui_component::input::Textarea;
use zalo_domain::i18n::{Lang, t};
use zaly_state::actions::social::MAX_FRIEND_GREETING_CHARS;
use zaly_state::{ActiveModal, AppRegistry, actions};

use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::modal_frame::{action_btn, modal_backdrop, modal_header};
use crate::design::primitives::privacy::{AntiPeekFlags, mask_text_dots};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::{GlobalModalsView, close_active_modal};

/// Default bilingual friend-request greeting message.
pub fn default_friend_greeting(lang: Lang) -> &'static str {
    t(
        lang,
        "Xin chào, mình muốn kết bạn với bạn!",
        "Hi, I'd like to add you as a friend!",
    )
}

/// Clamp a greeting draft to [`MAX_FRIEND_GREETING_CHARS`] Unicode scalar characters without
/// trimming internal or trailing whitespace during live typing.
pub(super) fn clamp_greeting_chars(raw: &str) -> String {
    if raw.chars().count() <= MAX_FRIEND_GREETING_CHARS {
        raw.to_string()
    } else {
        raw.chars().take(MAX_FRIEND_GREETING_CHARS).collect()
    }
}

/// Open [`ActiveModal::AddFriendGreeting`] with an optional custom default greeting.
pub fn open_add_friend_greeting_modal(
    uid: String,
    name: String,
    avatar: String,
    default_msg: Option<String>,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || uid.trim().is_empty() {
        return;
    }
    let lang = reg.lang(cx);
    let my_uid = reg.session.read(cx).effective_uid().trim().to_string();
    if !my_uid.is_empty() && uid.trim() == my_uid {
        reg.show_toast(
            t(
                lang,
                "Không thể gửi lời mời kết bạn cho chính mình",
                "Cannot send a friend request to yourself",
            ),
            true,
            cx,
        );
        return;
    }
    let resolved_default = default_msg
        .map(|s| clamp_greeting_chars(s.trim()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| default_friend_greeting(lang).to_string());

    reg.overlay.update(cx, |o, cx| {
        o.close_popovers();
        o.open_modal(ActiveModal::AddFriendGreeting {
            uid,
            name,
            avatar,
            default_msg: resolved_default,
        });
        cx.notify();
    });
}

pub(super) struct AddFriendModalProps {
    pub uid: String,
    pub name: String,
    pub avatar: String,
    pub default_msg: String,
}

impl GlobalModalsView {
    pub(super) fn submit_add_friend_greeting(&mut self, cx: &mut Context<Self>) {
        let uid = match &AppRegistry::get(cx).overlay.read(cx).active_modal {
            Some(ActiveModal::AddFriendGreeting { uid, .. }) => uid.clone(),
            _ => return,
        };
        let msg = clamp_greeting_chars(&self.add_friend_input.read(cx).value());
        actions::social::send_friend_request_with_greeting(uid, msg, cx);
        close_active_modal(cx);
    }

    pub(super) fn render_add_friend_greeting_modal(
        &mut self,
        props: AddFriendModalProps,
        lang: Lang,
        pal: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let AddFriendModalProps {
            uid,
            name,
            avatar,
            default_msg,
        } = props;
        let modal_key = format!("{uid}\n{default_msg}");
        if self.add_friend_last_key != modal_key {
            self.add_friend_last_key = modal_key;
            let seed = if default_msg.trim().is_empty() {
                default_friend_greeting(lang).to_string()
            } else {
                clamp_greeting_chars(&default_msg)
            };
            self.add_friend_input.update(cx, |inp, cx| {
                inp.set_value(seed, window, cx);
                inp.focus(window, cx);
            });
        }

        let display_name = if name.trim().is_empty() {
            uid.clone()
        } else {
            name
        };
        let hide_names = AntiPeekFlags::from_app(cx).hide_names;
        let char_count = self.add_friend_input.read(cx).value().chars().count();
        let over_limit = char_count > MAX_FRIEND_GREETING_CHARS;
        let view_send = cx.entity().clone();

        let card = div()
            .w(px(440.0))
            .max_w_full()
            .rounded(px(Radius::PANEL))
            .bg(pal.sheet_bg())
            .border_1()
            .border_color(pal.border_strong)
            .shadow_lg()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(modal_header(
                t(lang, "Gửi lời mời kết bạn", "Send friend request"),
                pal,
                move |_, cx| close_active_modal(cx),
            ))
            .child(
                div()
                    .p(px(16.0))
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .id("add-friend-preview")
                            .group("add-friend-preview")
                            .p(px(10.0))
                            .rounded(px(Radius::MD))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(render_avatar(&avatar, &display_name, 46.0, false, pal, cx))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.0))
                                    .child(mask_text_dots(
                                        div()
                                            .text_size(pal.fs(14.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(pal.text)
                                            .truncate()
                                            .child(display_name)
                                            .into_any_element(),
                                        "••••••",
                                        hide_names,
                                        "add-friend-preview",
                                        14.0,
                                        pal.text,
                                    ))
                                    .child(
                                        div().text_size(pal.fs(12.0)).text_color(pal.muted).child(
                                            t(
                                                lang,
                                                "Nhập lời chào gửi kèm lời mời kết bạn",
                                                "Personalize your friend request greeting",
                                            ),
                                        ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .child(
                                        div()
                                            .text_size(pal.fs(12.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(pal.text2)
                                            .child(t(lang, "Lời chào kết bạn", "Greeting message")),
                                    )
                                    .child(
                                        div()
                                            .text_size(pal.fs(11.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if over_limit {
                                                pal.danger_fg
                                            } else {
                                                pal.muted
                                            })
                                            .child(format!(
                                                "{char_count}/{MAX_FRIEND_GREETING_CHARS}"
                                            )),
                                    ),
                            )
                            .child(Textarea::new(&self.add_friend_input).h(px(92.0))),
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
                                "add-friend-cancel",
                                t(lang, "Huỷ", "Cancel"),
                                false,
                                false,
                                pal,
                                move |_, cx| close_active_modal(cx),
                            ))
                            .child(action_btn(
                                "add-friend-send",
                                t(lang, "Gửi lời mời", "Send Request"),
                                true,
                                false,
                                pal,
                                move |_, cx| {
                                    view_send.update(cx, |this, cx| {
                                        this.submit_add_friend_greeting(cx);
                                    });
                                },
                            )),
                    ),
            );

        modal_backdrop(
            "add-friend-greeting-modal",
            pal,
            move |_, cx| close_active_modal(cx),
            card,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::clamp_greeting_chars;
    use zaly_state::actions::social::MAX_FRIEND_GREETING_CHARS;

    #[test]
    fn clamps_unicode_greeting_to_150_chars() {
        let short = "Xin chào!";
        assert_eq!(clamp_greeting_chars(short), short);

        let exact = "á".repeat(MAX_FRIEND_GREETING_CHARS);
        assert_eq!(clamp_greeting_chars(&exact).chars().count(), 150);

        let over = format!("{}😀{}", "a".repeat(149), "z".repeat(10));
        let clamped = clamp_greeting_chars(&over);
        assert_eq!(clamped.chars().count(), 150);
        assert!(clamped.ends_with('😀'));
    }
}
