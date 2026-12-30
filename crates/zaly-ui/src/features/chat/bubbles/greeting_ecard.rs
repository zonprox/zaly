//! Greeting / birthday / new-friend interactive ecard bubble rendering.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ElementId, FontWeight, ImageSource, MouseButton, ObjectFit, SharedString, div,
    img, linear_color_stop, linear_gradient, px,
};
use zalo_content::rich::{RichGreeting, text_looks_birthday, text_looks_new_friend};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{render_picker_sticker_img, request_image};
use crate::design::primitives::avatar::render_avatar;
use crate::design::theme::Palette;
use crate::design::tokens::{EcardColors, Radius};

fn infer_friend_name_from_title(title: &str) -> String {
    let t = title.trim();
    for prefix in ["Bạn vừa kết bạn với ", "Bạn đã kết bạn với "] {
        if let Some(rest) = t.strip_prefix(prefix) {
            let n = rest.trim().trim_end_matches('.').trim();
            if !n.is_empty() {
                return n.to_string();
            }
        }
    }
    for suffix in [
        " đã đồng ý kết bạn",
        " đang sử dụng Zalo",
        " is now your friend",
    ] {
        if let Some(rest) = t.strip_suffix(suffix) {
            let n = rest.trim();
            if !n.is_empty() {
                return n.to_string();
            }
        }
    }
    String::new()
}

fn is_broken_friend_subtitle(s: &str) -> bool {
    let t = s.trim();
    t.is_empty()
        || t == "Bạn và ."
        || t == "Bạn và"
        || t.contains("Bạn và .")
        || t.ends_with("và .")
}

pub(super) struct GreetingEcardProps<'a> {
    pub title: &'a str,
    pub subtitle: &'a str,
    pub sender_uid: &'a str,
    pub greeting: &'a RichGreeting,
    pub pal: Palette,
    pub lang: Lang,
    pub seed: u64,
}

pub(super) fn render_greeting_ecard(props: GreetingEcardProps<'_>, cx: &mut App) -> AnyElement {
    let greeting = props.greeting;
    let title = props.title;
    let subtitle = props.subtitle;
    let pal = props.pal;
    let lang = props.lang;
    let seed = props.seed;
    let cat_id = greeting.cat_id;
    let primary_sid = greeting.sticker_id;
    let primary_type = if greeting.sticker_type > 0 {
        greeting.sticker_type
    } else {
        7
    };

    let cached_hits = actions::picker::load_greeting_stickers(cat_id, cx);
    let mut pool: Vec<(i64, i64, i64)> = Vec::new();
    let mut push_unique = |sid: i64, cid: i64, stype: i64| {
        if sid > 0 && !pool.iter().any(|(id, _, _)| *id == sid) {
            pool.push((sid, cid, stype));
        }
    };
    for &(sid, scid, stype) in &greeting.stickers {
        push_unique(
            sid,
            if scid > 0 { scid } else { cat_id },
            if stype > 0 { stype } else { primary_type },
        );
    }
    for h in &cached_hits {
        push_unique(
            h.id,
            if h.cat_id > 0 { h.cat_id } else { cat_id },
            if h.kind > 0 { h.kind } else { primary_type },
        );
    }
    if primary_sid > 0 {
        push_unique(primary_sid, cat_id, primary_type);
    }
    let suggested: Vec<(i64, i64, i64)> = pool.into_iter().take(5).collect();

    let (self_av, self_name, peer_av, friend_name) = {
        let reg = AppRegistry::get(cx);
        let sess = reg.session.read(cx);
        let conv = reg.conversation.read(cx);
        let soc = reg.social.read(cx);
        let self_av = if !sess.me.avatar.is_empty() {
            sess.me.avatar.clone()
        } else {
            sess.qr_avatar.clone()
        };
        let self_name = if !sess.me.name.trim().is_empty() {
            sess.me.name.trim().to_string()
        } else {
            t(lang, "Bạn", "You").to_string()
        };

        let fuid = greeting.friend_uid.trim();
        let active_peer_id = conv
            .active_thread()
            .filter(|th| {
                !th.group && !th.oa && (!th.hidden || conv.unlocked_hidden.contains(&th.id))
            })
            .map(|th| th.id.as_str());
        let sender_uid = props.sender_uid.trim();
        let allowed_fuid = (!fuid.is_empty()
            && (Some(fuid) == active_peer_id || (!sender_uid.is_empty() && fuid == sender_uid)))
            .then_some(fuid);
        let lookup = allowed_fuid
            .and_then(|uid| {
                conv.threads
                    .iter()
                    .find(|th| {
                        th.id == uid && (!th.hidden || conv.unlocked_hidden.contains(&th.id))
                    })
                    .map(|th| (th.avatar.clone(), th.name.clone()))
                    .or_else(|| {
                        let is_locked_hidden = conv.threads.iter().any(|th| {
                            th.id == uid && th.hidden && !conv.unlocked_hidden.contains(&th.id)
                        });
                        if is_locked_hidden {
                            None
                        } else {
                            soc.friends
                                .iter()
                                .find(|f| f.uid == uid)
                                .map(|f| (f.avatar.clone(), f.name.clone()))
                        }
                    })
            })
            .or_else(|| {
                conv.active_thread()
                    .filter(|th| {
                        !th.group && !th.oa && (!th.hidden || conv.unlocked_hidden.contains(&th.id))
                    })
                    .map(|th| (th.avatar.clone(), th.name.clone()))
            })
            .unwrap_or_default();

        let peer_av = if greeting.avatar_url.starts_with("https://") {
            greeting.avatar_url.clone()
        } else {
            lookup.0
        };
        let friend_name = if !lookup.1.trim().is_empty() {
            lookup.1.trim().to_string()
        } else {
            infer_friend_name_from_title(title)
        };
        (self_av, self_name, peer_av, friend_name)
    };

    let combined_probe = format!("{title} {subtitle} {}", greeting.bg_url);
    let is_birthday_card = greeting.is_birthday || text_looks_birthday(&combined_probe);
    let is_friend_card =
        !is_birthday_card && (greeting.is_new_friend || text_looks_new_friend(&combined_probe));

    let headline = if !title.trim().is_empty() && !is_broken_friend_subtitle(title) {
        title.trim().to_string()
    } else if is_birthday_card {
        if !friend_name.is_empty() {
            if lang.is_en() {
                format!("Today is {friend_name}'s birthday")
            } else {
                format!("Hôm nay là sinh nhật của {friend_name}")
            }
        } else {
            t(lang, "Chúc mừng sinh nhật", "Happy Birthday").to_string()
        }
    } else if is_friend_card && !friend_name.is_empty() {
        if lang.is_en() {
            format!("You are now friends with {friend_name}")
        } else {
            format!("Bạn vừa kết bạn với {friend_name}")
        }
    } else if is_friend_card {
        t(lang, "Hai bạn đã trở thành bạn bè", "You are now friends").to_string()
    } else if !friend_name.is_empty() {
        friend_name.clone()
    } else {
        t(lang, "Thiệp chúc mừng", "Greeting card").to_string()
    };

    let pair_caption = if is_friend_card {
        if !friend_name.is_empty() {
            if lang.is_en() {
                format!("{self_name} and {friend_name} are now friends")
            } else {
                format!("{self_name} và {friend_name} đã trở thành bạn bè")
            }
        } else if !is_broken_friend_subtitle(subtitle) && subtitle.trim() != headline {
            subtitle.trim().to_string()
        } else {
            t(
                lang,
                "Hãy gửi lời chào để bắt đầu trò chuyện",
                "Say hello to start chatting",
            )
            .to_string()
        }
    } else if !subtitle.trim().is_empty()
        && !is_broken_friend_subtitle(subtitle)
        && subtitle.trim() != headline
        && !text_looks_new_friend(subtitle)
    {
        subtitle.trim().to_string()
    } else if is_birthday_card {
        t(
            lang,
            "Hãy gửi lời chúc mừng sinh nhật thật ý nghĩa",
            "Send a warm birthday wish",
        )
        .to_string()
    } else {
        String::new()
    };

    let raw_act_lbl = greeting.action_label.trim();
    let is_default_hello_lbl = raw_act_lbl.is_empty()
        || raw_act_lbl == "Gửi lời chào bằng Sticker"
        || raw_act_lbl == "Chọn một sticker dưới đây để gửi lời chào";
    let prompt_label = if is_birthday_card && is_default_hello_lbl {
        t(
            lang,
            "Chọn một sticker dưới đây để gửi lời chúc",
            "Pick a sticker below to send wishes",
        )
        .to_string()
    } else if raw_act_lbl.is_empty() {
        t(
            lang,
            "Chọn một sticker dưới đây để gửi lời chào",
            "Pick a sticker below to say hello",
        )
        .to_string()
    } else {
        raw_act_lbl.to_string()
    };

    let peer_fallback = if friend_name.is_empty() {
        if is_birthday_card {
            t(lang, "Sinh nhật", "Birthday").to_string()
        } else {
            t(lang, "Bạn mới", "New friend").to_string()
        }
    } else {
        friend_name.clone()
    };

    let ec = EcardColors::for_theme(pal.is_dark);
    let card_grad = linear_gradient(
        160.0,
        linear_color_stop(ec.bg_top, 0.0),
        linear_color_stop(
            if pal.is_dark {
                ec.bg_bottom
            } else {
                pal.surface
            },
            1.0,
        ),
    );
    let scrim_grad = linear_gradient(
        180.0,
        linear_color_stop(ec.veil_top, 0.0),
        linear_color_stop(ec.veil_bottom, if pal.is_dark { 0.85 } else { 0.80 }),
    );
    let ring_grad = linear_gradient(
        135.0,
        linear_color_stop(ec.ribbon_top, 0.0),
        linear_color_stop(ec.ribbon_bottom, 1.0),
    );
    let tray_bg = if pal.is_dark {
        ec.scrim_chip
    } else {
        pal.accent_alpha(0.05)
    };
    let tray_border = if pal.is_dark {
        pal.white_alpha(0.09)
    } else {
        pal.accent_alpha(0.14)
    };

    let mut card = div()
        .relative()
        .w(px(396.0))
        .max_w_full()
        .rounded(px(Radius::BUBBLE))
        .overflow_hidden()
        .bg(card_grad)
        .border_1()
        .border_color(pal.accent_alpha(if pal.is_dark { 0.24 } else { 0.18 }))
        .shadow_md();

    if !greeting.bg_url.is_empty()
        && let Some(bg_img) = request_image(&greeting.bg_url, 480, 0, cx)
    {
        card = card.child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom_0()
                .rounded(px(Radius::BUBBLE))
                .overflow_hidden()
                .child(
                    img(ImageSource::Render(bg_img))
                        .size_full()
                        .rounded(px(Radius::BUBBLE))
                        .object_fit(ObjectFit::Cover)
                        .opacity(if pal.is_dark { 0.28 } else { 0.20 }),
                ),
        );
    }
    card = card.child(
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .rounded(px(Radius::BUBBLE))
            .bg(scrim_grad),
    );

    let mut body = div()
        .relative()
        .w_full()
        .flex()
        .flex_col()
        .items_center()
        .gap(px(7.0))
        .px(px(16.0))
        .pt(px(20.0))
        .pb(px(15.0));

    if is_friend_card {
        body = body.child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .pb(px(2.0))
                .child(
                    div().p(px(2.5)).rounded_full().bg(ring_grad).child(
                        div()
                            .p(px(2.0))
                            .rounded_full()
                            .bg(if pal.is_dark {
                                ec.light_card_ink
                            } else {
                                pal.surface
                            })
                            .child(render_avatar(&self_av, &self_name, 54.0, false, pal, cx)),
                    ),
                )
                .child(
                    div()
                        .ml(px(-14.0))
                        .p(px(2.5))
                        .rounded_full()
                        .bg(ring_grad)
                        .child(
                            div()
                                .p(px(2.0))
                                .rounded_full()
                                .bg(if pal.is_dark {
                                    ec.light_card_ink
                                } else {
                                    pal.surface
                                })
                                .child(render_avatar(
                                    &peer_av,
                                    &peer_fallback,
                                    54.0,
                                    false,
                                    pal,
                                    cx,
                                )),
                        ),
                ),
        );
    } else {
        body = body.child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .pb(px(2.0))
                .child(
                    div().p(px(2.5)).rounded_full().bg(ring_grad).child(
                        div()
                            .p(px(2.0))
                            .rounded_full()
                            .bg(if pal.is_dark {
                                ec.light_card_ink
                            } else {
                                pal.surface
                            })
                            .child(render_avatar(
                                &peer_av,
                                &peer_fallback,
                                58.0,
                                false,
                                pal,
                                cx,
                            )),
                    ),
                ),
        );
    }

    if is_friend_card && !friend_name.is_empty() {
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(5.0))
                .px(px(9.0))
                .py(px(1.5))
                .rounded_full()
                .bg(pal.accent_soft)
                .border_1()
                .border_color(pal.accent_border())
                .text_size(pal.fs(11.0))
                .line_height(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if pal.is_dark {
                    ec.dark_card_ink
                } else {
                    pal.accent_fg
                })
                .child(self_name)
                .child(div().text_color(pal.muted).child("×"))
                .child(friend_name),
        );
    } else if is_birthday_card && !friend_name.is_empty() {
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(5.0))
                .px(px(9.0))
                .py(px(1.5))
                .rounded_full()
                .bg(pal.accent_soft)
                .border_1()
                .border_color(pal.accent_border())
                .text_size(pal.fs(11.0))
                .line_height(px(15.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if pal.is_dark {
                    ec.dark_card_ink
                } else {
                    pal.accent_fg
                })
                .child(t(lang, "Sinh nhật", "Birthday"))
                .child(div().text_color(pal.muted).child("·"))
                .child(friend_name),
        );
    }

    body = body.child(
        div()
            .pt(px(1.0))
            .text_size(pal.fs(14.0))
            .font_weight(FontWeight::BOLD)
            .text_color(pal.text)
            .text_center()
            .child(headline),
    );
    if !pair_caption.is_empty() {
        body = body.child(
            div()
                .text_size(pal.fs(12.0))
                .text_color(pal.text2)
                .text_center()
                .child(pair_caption),
        );
    }
    body = body.child(
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.0))
            .pt(px(3.0))
            .child(div().flex_1().h(px(1.0)).bg(pal.border))
            .child(
                div()
                    .text_size(pal.fs(11.0))
                    .text_color(pal.muted)
                    .whitespace_nowrap()
                    .child(prompt_label),
            )
            .child(div().flex_1().h(px(1.0)).bg(pal.border)),
    );

    if !suggested.is_empty() {
        let mut strip = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(4.0))
            .px(px(6.0))
            .py(px(6.0))
            .rounded(px(Radius::LG))
            .bg(tray_bg)
            .border_1()
            .border_color(tray_border);
        for (idx, (sid, cid, skind)) in suggested.into_iter().enumerate() {
            let inst_key = format!("ec-stk-{seed:x}-{idx}-{sid}");
            let thumb_src = domain::sticker_url(sid, 130);
            strip = strip.child(
                div()
                    .id(ElementId::Name(SharedString::from(inst_key.clone())))
                    .flex_1()
                    .h(px(60.0))
                    .rounded(px(Radius::MD))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::picker::send_sticker_now(
                            domain::StickerHit {
                                id: sid,
                                cat_id: cid,
                                kind: skind,
                                ..Default::default()
                            },
                            cx,
                        );
                    })
                    .child(render_picker_sticker_img(
                        &inst_key, sid, &thumb_src, 52.0, pal, cx,
                    )),
            );
        }
        body = body.child(strip);
    } else {
        body = body.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "ec-open-stk-{seed:x}"
                ))))
                .flex()
                .items_center()
                .gap(px(6.0))
                .px(px(14.0))
                .py(px(7.0))
                .rounded_full()
                .bg(pal.accent_soft)
                .border_1()
                .border_color(pal.accent2)
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.accent_fg)
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    actions::picker::open_picker(0, cx);
                })
                .child(icon(IconKind::Smile, 15.0, pal.accent_fg))
                .child(if is_birthday_card {
                    t(lang, "Mở kho sticker chúc mừng", "Open birthday stickers")
                } else {
                    t(lang, "Mở kho sticker chào", "Open greeting stickers")
                }),
        );
    }

    card.child(body).into_any_element()
}
