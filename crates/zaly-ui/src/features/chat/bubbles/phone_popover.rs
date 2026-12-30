//! Inline Vietnamese phone span highlighter and click-triggered action popover.

use gpui::prelude::*;
use gpui::{AnyElement, App, ElementId, FontWeight, Global, MouseButton, Window, div, px};
use zalo_content::text::phone::{PhoneMatch, extract_vn_phones};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::format::clamp_popover_pos;
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::theme::{Palette, palette_of};
use crate::design::tokens::{Elevation, Radius, TypeScale};
use crate::features::overlays::open_add_friend_greeting_modal;

#[derive(Clone, Debug)]
struct PhonePopoverState {
    normalized: String,
    pos: (f64, f64),
    session_gen: u64,
    seq: u64,
    loading: bool,
    found: Option<domain::UserProfileDetail>,
    error: Option<String>,
}

#[derive(Default)]
struct PhonePopoverGlobal {
    state: Option<PhonePopoverState>,
    next_seq: u64,
}

impl Global for PhonePopoverGlobal {}

/// Split a collapsed inline segment into `(has_leading_space, core_without_edge_spaces, has_trailing_space)`
/// so HTML rendering (`TextView::html`) never strips boundary spaces adjacent to phone/URL spans.
pub(super) fn split_inline_edge_spaces(collapsed: &str) -> (bool, &str, bool) {
    let lead = collapsed.starts_with(' ');
    let after_lead = collapsed.strip_prefix(' ').unwrap_or(collapsed);
    let trail = after_lead.ends_with(' ');
    let core = after_lead.strip_suffix(' ').unwrap_or(after_lead);
    (lead, core, trail)
}

/// Split a plain text slice into `(substring, Option<PhoneMatch>)` chunks in byte order.
pub(super) fn split_plain_phone_spans(plain: &str) -> Vec<(&str, Option<PhoneMatch>)> {
    let matches = extract_vn_phones(plain);
    if matches.is_empty() {
        return vec![(plain, None)];
    }
    let mut out = Vec::with_capacity(matches.len() * 2 + 1);
    let mut cursor = 0usize;
    for m in matches {
        if m.byte_start > cursor {
            out.push((&plain[cursor..m.byte_start], None));
        }
        let end = m.byte_end;
        out.push((&plain[m.byte_start..end], Some(m)));
        cursor = end;
    }
    if cursor < plain.len() {
        out.push((&plain[cursor..], None));
    }
    out
}

/// Render an interactive highlighted phone span inside a chat bubble.
pub(super) fn render_phone_span(
    id: ElementId,
    m: &PhoneMatch,
    font_px: f32,
    line_h: gpui::Pixels,
    pal: Palette,
) -> AnyElement {
    let norm = m.normalized.clone();
    let text_display = m.raw.clone();
    let hover_bg = pal.accent_soft;
    div()
        .id(id)
        .max_w_full()
        .min_w(px(0.0))
        .rounded(px(Radius::XS))
        .hover(move |s| s.bg(hover_bg))
        .text_color(pal.accent_fg)
        .text_size(pal.fs(font_px))
        .line_height(line_h)
        .font_weight(FontWeight::MEDIUM)
        .underline()
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_click(move |ev, _, cx| {
            cx.stop_propagation();
            let pos = ev.position();
            open_phone_popover(
                norm.clone(),
                (f32::from(pos.x) as f64, f32::from(pos.y) as f64),
                cx,
            );
        })
        .child(text_display)
        .into_any_element()
}

pub fn open_phone_popover(normalized: String, pos: (f64, f64), cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let session_gen = reg.session.read(cx).session_gen;
    reg.overlay.update(cx, |o, cx| {
        o.close_popovers();
        cx.notify();
    });
    let g = cx.default_global::<PhonePopoverGlobal>();
    g.next_seq = g.next_seq.wrapping_add(1);
    let seq = g.next_seq;
    g.state = Some(PhonePopoverState {
        normalized,
        pos,
        session_gen,
        seq,
        loading: false,
        found: None,
        error: None,
    });
}

pub fn close_phone_popover(cx: &mut App) {
    if cx.has_global::<PhonePopoverGlobal>() {
        cx.global_mut::<PhonePopoverGlobal>().state = None;
    }
    AppRegistry::cloned(cx).overlay.update(cx, |_, cx| {
        cx.notify();
    });
}

fn trigger_phone_lookup_in_popover(normalized: String, seq: u64, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    if cx.has_global::<PhonePopoverGlobal>()
        && let Some(ref mut st) = cx.global_mut::<PhonePopoverGlobal>().state
    {
        if st.seq != seq || st.loading {
            return;
        }
        st.loading = true;
        st.error = None;
    }
    reg.overlay.update(cx, |_, cx| cx.notify());

    actions::social::find_user_by_phone(
        normalized,
        move |res_opt, cx| {
            let Some(res) = res_opt else {
                return;
            };
            if cx.has_global::<PhonePopoverGlobal>()
                && let Some(ref mut st) = cx.global_mut::<PhonePopoverGlobal>().state
                && st.seq == seq
            {
                st.loading = false;
                match res {
                    Ok(user) => {
                        st.found = Some(user);
                        st.error = None;
                    }
                    Err(err) => {
                        st.found = None;
                        st.error = Some(err);
                    }
                }
            }
            AppRegistry::cloned(cx).overlay.update(cx, |_, cx| {
                cx.notify();
            });
        },
        cx,
    );
}

fn handle_found_user_add_friend(
    user: &domain::UserProfileDetail,
    my_uid: &str,
    lang: Lang,
    cx: &mut App,
) {
    let reg = AppRegistry::cloned(cx);
    let uid = user.uid.trim().to_string();
    if !my_uid.is_empty() && uid == my_uid {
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
    let already_friend = user.is_friend || reg.social.read(cx).friends.iter().any(|f| f.uid == uid);
    if already_friend {
        reg.show_toast(t(lang, "Đã là bạn bè", "Already friends"), false, cx);
        return;
    }
    open_add_friend_greeting_modal(uid, user.name.clone(), user.avatar.clone(), None, cx);
}

fn popover_action_row(
    id: &'static str,
    kind: IconKind,
    label: &'static str,
    pal: Palette,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .w_full()
        .min_h(px(28.0))
        .py(px(4.0))
        .px(px(8.0))
        .rounded(px(Radius::MENU_ITEM))
        .flex()
        .items_center()
        .gap(px(8.0))
        .text_color(pal.text)
        .cursor_pointer()
        .hover(move |s| s.bg(pal.accent).text_color(pal.accent_ink))
        .active(move |s| s.bg(pal.accent).text_color(pal.accent_ink).opacity(0.86))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            on_click(window, cx);
        })
        .child(icon(kind, 14.0, pal.muted))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .text_size(pal.fs(TypeScale::BODY))
                .truncate()
                .child(label),
        )
        .into_any_element()
}

/// Render the root-layer phone action popover when open.
pub fn render_phone_popover(window: &mut Window, cx: &mut App) -> Option<AnyElement> {
    let st = cx
        .try_global::<PhonePopoverGlobal>()
        .and_then(|g| g.state.clone())?;
    let reg = AppRegistry::cloned(cx);
    let sess = reg.session.read(cx);
    if !sess.logged_in
        || sess.app_locked
        || sess.session_gen != st.session_gen
        || reg.overlay.read(cx).active_menu.is_some()
    {
        if cx.has_global::<PhonePopoverGlobal>() {
            cx.global_mut::<PhonePopoverGlobal>().state = None;
        }
        return None;
    }
    let my_uid = sess.effective_uid().trim().to_string();
    let (lang, pal, vp) = {
        let s = reg.settings.read(cx);
        let ov = reg.overlay.read(cx);
        let sz = window.viewport_size();
        let vw = f32::from(sz.width) as f64;
        let vh = f32::from(sz.height) as f64;
        let vp = if vw > 100.0 && vh > 100.0 {
            (vw, vh)
        } else {
            ov.viewport
        };
        (s.lang(), palette_of(s), vp)
    };

    let pop_w = 248.0;
    let extra_h = if st.found.is_some() {
        56.0
    } else if st.loading || st.error.is_some() {
        30.0
    } else {
        0.0
    };
    let pop_h = 176.0 + extra_h;
    let (mx, my) = clamp_popover_pos(st.pos.0 + 4.0, st.pos.1 + 4.0, pop_w, pop_h, vp);

    let mut panel = div()
        .absolute()
        .left(px(mx))
        .top(px(my))
        .w(px(pop_w as f32))
        .occlude()
        .p(px(6.0))
        .rounded(px(Radius::PANEL))
        .bg(pal.popover_bg)
        .border_1()
        .border_color(pal.border_strong)
        .shadow(Elevation::popover(pal.is_dark))
        .flex()
        .flex_col()
        .gap(px(2.0))
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .w_full()
                .px(px(8.0))
                .py(px(5.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(icon(IconKind::Phone, 13.0, pal.accent_fg))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .truncate()
                        .child(st.normalized.clone()),
                ),
        )
        .child(div().w_full().h(px(1.0)).bg(pal.line_soft));

    if st.loading {
        panel = panel.child(
            div()
                .px(px(8.0))
                .py(px(6.0))
                .text_size(pal.fs(12.0))
                .text_color(pal.muted)
                .child(t(lang, "Đang tìm trên Zalo…", "Searching on Zalo…")),
        );
    } else if let Some(ref err) = st.error {
        panel = panel.child(
            div()
                .px(px(8.0))
                .py(px(6.0))
                .text_size(pal.fs(12.0))
                .text_color(pal.danger_fg)
                .child(err.clone()),
        );
    } else if let Some(ref user) = st.found {
        let u_open = user.clone();
        panel = panel.child(
            div()
                .id("phone-pop-user")
                .px(px(8.0))
                .py(px(6.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface2)
                .flex()
                .items_center()
                .gap(px(8.0))
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    close_phone_popover(cx);
                    actions::social::open_person_card(
                        domain::GroupMember {
                            uid: u_open.uid.clone(),
                            name: u_open.name.clone(),
                            avatar: u_open.avatar.clone(),
                            ..Default::default()
                        },
                        cx,
                    );
                })
                .child(render_avatar(
                    &user.avatar,
                    &user.name,
                    30.0,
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
                                .text_size(pal.fs(TypeScale::BODY))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .truncate()
                                .child(user.name.clone()),
                        )
                        .child(div().text_size(pal.fs(11.0)).text_color(pal.muted).child(
                            if user.is_friend {
                                t(lang, "Bạn bè", "Friend")
                            } else {
                                t(lang, "Người dùng Zalo", "Zalo User")
                            },
                        )),
                ),
        );
    }

    let norm_copy = st.normalized.clone();
    panel = panel.child(popover_action_row(
        "phone-pop-copy",
        IconKind::Copy,
        t(lang, "Sao chép số", "Copy number"),
        pal,
        move |_, cx| {
            close_phone_popover(cx);
            actions::message_archive::copy_text(&norm_copy, cx);
        },
    ));

    let norm_find = st.normalized.clone();
    let seq_find = st.seq;
    panel = panel.child(popover_action_row(
        "phone-pop-find",
        IconKind::Search,
        t(lang, "Tìm trên Zalo", "Find on Zalo"),
        pal,
        move |_, cx| {
            trigger_phone_lookup_in_popover(norm_find.clone(), seq_find, cx);
        },
    ));

    let found_msg = st.found.clone();
    let norm_msg = st.normalized.clone();
    panel = panel.child(popover_action_row(
        "phone-pop-msg",
        IconKind::Chat,
        t(lang, "Nhắn tin", "Message"),
        pal,
        move |_, cx| {
            close_phone_popover(cx);
            if let Some(ref user) = found_msg {
                actions::chat::open_direct_chat(user.uid.clone(), cx);
            } else {
                let reg = AppRegistry::cloned(cx);
                actions::social::find_user_by_phone(
                    norm_msg.clone(),
                    move |res_opt, cx| {
                        if let Some(res) = res_opt {
                            match res {
                                Ok(u) => actions::chat::open_direct_chat(u.uid, cx),
                                Err(e) => reg.show_toast(e, true, cx),
                            }
                        }
                    },
                    cx,
                );
            }
        },
    ));

    let found_add = st.found.clone();
    let norm_add = st.normalized.clone();
    let my_uid_add = my_uid;
    panel = panel.child(popover_action_row(
        "phone-pop-addfr",
        IconKind::UserPlus,
        t(lang, "Kết bạn", "Add Friend"),
        pal,
        move |_, cx| {
            close_phone_popover(cx);
            if let Some(ref user) = found_add {
                handle_found_user_add_friend(user, &my_uid_add, lang, cx);
            } else {
                let reg = AppRegistry::cloned(cx);
                let my_uid_bg = my_uid_add.clone();
                actions::social::find_user_by_phone(
                    norm_add.clone(),
                    move |res_opt, cx| {
                        if let Some(res) = res_opt {
                            match res {
                                Ok(u) => handle_found_user_add_friend(&u, &my_uid_bg, lang, cx),
                                Err(e) => reg.show_toast(e, true, cx),
                            }
                        }
                    },
                    cx,
                );
            }
        },
    ));

    let layer = div()
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .child(
            div()
                .id("phone-pop-backdrop")
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom_0()
                .occlude()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                    close_phone_popover(cx);
                })
                .on_mouse_down(MouseButton::Right, |_, _, cx| {
                    cx.stop_propagation();
                    close_phone_popover(cx);
                }),
        )
        .child(panel);

    Some(layer.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::{split_inline_edge_spaces, split_plain_phone_spans};
    use zalo_content::text::links::{TextLinkPart, split_urls};

    #[test]
    fn splits_plain_text_around_vn_phone_spans() {
        let parts = split_plain_phone_spans("Call 0912.345.678 now!");
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0].0, "Call ");
        assert!(parts[0].1.is_none());
        assert_eq!(parts[1].0, "0912.345.678");
        assert_eq!(
            parts[1].1.as_ref().map(|m| m.normalized.as_str()),
            Some("0912345678")
        );
        assert_eq!(parts[2].0, " now!");
        assert!(parts[2].1.is_none());
    }

    #[test]
    fn preserves_plain_text_without_phones() {
        let parts = split_plain_phone_spans("Order 123456789012 total 150.000.000");
        assert_eq!(parts.len(), 1);
        assert!(parts[0].1.is_none());
    }

    #[test]
    fn preserves_leading_and_trailing_spaces_around_phone_and_url_spans() {
        let phone_line = "Gọi 0900 000 001 để thử";
        let parts = split_plain_phone_spans(phone_line);
        assert_eq!(parts.len(), 3);
        assert_eq!(split_inline_edge_spaces(parts[0].0), (false, "Gọi", true));
        assert_eq!(
            split_inline_edge_spaces(parts[2].0),
            (true, "để thử", false)
        );

        let url_line = "Xem https://zalo.me hoặc 0912.345.678 ngay";
        let mut plain_edges = Vec::new();
        for link_part in split_urls(url_line) {
            if let TextLinkPart::Plain(plain) = link_part {
                for (sub, pm) in split_plain_phone_spans(plain) {
                    if pm.is_none() && !sub.is_empty() {
                        plain_edges.push(split_inline_edge_spaces(sub));
                    }
                }
            }
        }
        assert_eq!(
            plain_edges,
            vec![
                (false, "Xem", true),
                (true, "hoặc", true),
                (true, "ngay", false),
            ]
        );
        assert_eq!(split_inline_edge_spaces(" "), (true, "", false));
    }
}
