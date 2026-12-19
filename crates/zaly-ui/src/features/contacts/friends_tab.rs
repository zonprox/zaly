//! Friends list tab and context menu popover inside `ContactsPaneView`.

use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, BoxShadow, Context, ElementId, FontWeight,
    MouseButton, SharedString, Window, div, ease_out_quint, list, point, px,
};
use gpui_component::Sizable as _;
use gpui_component::input::Input;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{ActiveModal, AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_text_dots};
use crate::design::theme::Palette;

use super::workspace::ContactsPaneView;
use super::{
    contact_tip_icon_btn, empty_notice, hash_strings_sig, is_locked_hidden_thread,
    locked_hidden_thread_ids,
};

pub(super) enum FriendListItem {
    Letter(String),
    Friend(domain::FriendItem),
}

impl ContactsPaneView {
    pub(super) fn render_friends_tab(
        &mut self,
        pal: Palette,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reg = AppRegistry::get(cx);
        let session_gen = reg.session_gen(cx);
        let hide_names = AntiPeekFlags::from_app(cx).hide_names;
        let hidden_ids = locked_hidden_thread_ids(cx);
        let hidden_sig = hash_strings_sig(hidden_ids.iter().map(String::as_str));
        let (loading, total_friends, online_cnt, friends_sig) = {
            let s = reg.social.read(cx);
            let f_sig = hash_strings_sig(s.friends.iter().map(|f| f.uid.as_str()));
            (
                s.friends_loading,
                s.friends.len(),
                s.friends
                    .iter()
                    .filter(|f| !hidden_ids.contains(&f.uid) && f.online)
                    .count(),
                f_sig,
            )
        };
        let query = self.search_input.read(cx).value().trim().to_lowercase();
        let only_online = self.only_online;
        let sort_az = self.sort_az;

        let key = (
            session_gen,
            total_friends,
            online_cnt,
            friends_sig ^ hidden_sig,
            query.clone(),
            only_online,
            sort_az,
        );
        if self.cached_friends_key != key {
            let all = reg.social.read(cx).friends.clone();
            let mut rows: Vec<domain::FriendItem> = all
                .into_iter()
                .filter(|f| !hidden_ids.contains(&f.uid))
                .filter(|f| !only_online || f.online)
                .filter(|f| {
                    query.is_empty()
                        || f.name.to_lowercase().contains(&query)
                        || f.zalo_name.to_lowercase().contains(&query)
                })
                .collect();
            rows.sort_by(|a, b| {
                if sort_az {
                    a.name.to_lowercase().cmp(&b.name.to_lowercase())
                } else {
                    b.online
                        .cmp(&a.online)
                        .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                }
            });
            self.cached_friends_count = rows.len();
            let mut flat = Vec::with_capacity(rows.len() + 28);
            let mut last_letter = String::new();
            for f in rows {
                if sort_az {
                    let letter = f
                        .name
                        .trim()
                        .chars()
                        .next()
                        .map(|c| c.to_uppercase().to_string())
                        .unwrap_or_else(|| "#".to_string());
                    if letter != last_letter {
                        last_letter = letter.clone();
                        flat.push(FriendListItem::Letter(letter));
                    }
                }
                flat.push(FriendListItem::Friend(f));
            }
            let flat_len = flat.len();
            self.cached_friends = Rc::new(flat);
            self.cached_friends_key = key;
            self.friends_list_state.reset(flat_len);
        }

        let shown_count = self.cached_friends_count;

        let chip = |id: &'static str, label: String, active: bool, pal: Palette| {
            div()
                .id(id)
                .px(px(11.0))
                .py(px(6.0))
                .rounded_full()
                .bg(if active {
                    pal.accent_soft
                } else {
                    pal.surface2
                })
                .border_1()
                .border_color(if active { pal.accent } else { pal.border })
                .text_color(if active { pal.accent_fg } else { pal.text2 })
                .text_size(pal.fs(12.0))
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .cursor_pointer()
                .hover(move |s| {
                    s.bg(if active {
                        pal.accent_soft
                    } else {
                        pal.surface3
                    })
                })
                .child(label)
        };

        let toolbar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0))
            .px(px(20.0))
            .py(px(12.0))
            .border_b_1()
            .border_color(pal.line_soft)
            .child(
                div()
                    .flex_1()
                    .min_w(px(200.0))
                    .child(Input::new(&self.search_input).small().cleanable(true)),
            )
            .child(
                chip(
                    "friends-chip-all",
                    format!("{} ({})", t(lang, "Tất cả", "All"), shown_count),
                    !only_online,
                    pal,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.only_online = false;
                    cx.notify();
                })),
            )
            .child(
                chip(
                    "friends-chip-online",
                    format!("{} ({online_cnt})", t(lang, "Đang hoạt động", "Online")),
                    only_online,
                    pal,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.only_online = true;
                    cx.notify();
                })),
            )
            .child(
                chip(
                    "friends-chip-sort",
                    if sort_az {
                        t(lang, "Tên A → Z", "Name A → Z").to_string()
                    } else {
                        t(lang, "Online trước", "Online first").to_string()
                    },
                    false,
                    pal,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sort_az = !this.sort_az;
                    cx.notify();
                })),
            );

        let view_entity = cx.entity().clone();
        let body: AnyElement = if loading && shown_count == 0 {
            empty_notice(
                t(
                    lang,
                    "Đang tải danh sách bạn bè từ Zalo…",
                    "Loading friends list from Zalo…",
                ),
                pal,
            )
        } else if shown_count == 0 {
            empty_notice(
                t(
                    lang,
                    "Không tìm thấy bạn bè phù hợp",
                    "No matching friends found",
                ),
                pal,
            )
        } else {
            let items_rc = self.cached_friends.clone();
            let vlist = list(self.friends_list_state.clone(), move |ix, _window, cx| {
                let Some(entry) = items_rc.get(ix) else {
                    return div().into_any_element();
                };
                match entry {
                    FriendListItem::Letter(letter) => div()
                        .w_full()
                        .px(px(22.0))
                        .pt(px(12.0))
                        .pb(px(4.0))
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(pal.accent_fg)
                        .child(letter.clone())
                        .into_any_element(),
                    FriendListItem::Friend(f) => {
                        let av = render_avatar(&f.avatar, &f.name, 40.0, f.online, pal, cx);
                        let sub = if f.online {
                            t(lang, "Đang hoạt động", "Online").to_string()
                        } else if !f.sdob.is_empty() {
                            format!("{}: {}", t(lang, "Sinh nhật", "Birthday"), f.sdob)
                        } else {
                            t(lang, "Bạn bè", "Friend").to_string()
                        };
                        let sub_color = if f.online { pal.green } else { pal.muted };

                        let uid_chat = f.uid.clone();
                        let uid_audio = f.uid.clone();
                        let name_audio = f.name.clone();
                        let av_audio = f.avatar.clone();
                        let uid_video = f.uid.clone();
                        let name_video = f.name.clone();
                        let av_video = f.avatar.clone();
                        let info_member = domain::GroupMember {
                            uid: f.uid.clone(),
                            name: f.name.clone(),
                            avatar: f.avatar.clone(),
                            ..Default::default()
                        };
                        let view_more = view_entity.clone();
                        let friend_more = f.clone();
                        let uid_key = f.uid.clone();

                        let uid_row_chk = f.uid.clone();
                        let row_hover_grp = format!("fr-row-hover-{uid_key}");
                        let show_bday = !f.online && !f.sdob.is_empty();

                        div()
                            .w_full()
                            .px(px(14.0))
                            .py(px(3.5))
                            .child(
                                div()
                                    .id(ElementId::Name(SharedString::from(format!(
                                        "friend-row-{uid_key}"
                                    ))))
                                    .group(SharedString::from(row_hover_grp.clone()))
                                    .min_h(px(56.0))
                                    .flex()
                                    .items_center()
                                    .gap(px(11.0))
                                    .px(px(12.0))
                                    .py(px(8.0))
                                    .rounded(px(12.0))
                                    .bg(pal.surface)
                                    .border_1()
                                    .border_color(pal.border)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface2))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        if is_locked_hidden_thread(&uid_row_chk, cx) {
                                            return;
                                        }
                                        actions::social::open_person_card(info_member.clone(), cx);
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
                                                    .child(f.name.clone())
                                                    .into_any_element(),
                                                "••••••",
                                                hide_names,
                                                &row_hover_grp,
                                                13.5,
                                                pal.text,
                                            ))
                                            .child(mask_text_dots(
                                                div()
                                                    .text_size(pal.fs(12.0))
                                                    .text_color(sub_color)
                                                    .truncate()
                                                    .child(sub)
                                                    .into_any_element(),
                                                "••••••",
                                                hide_names && show_bday,
                                                &row_hover_grp,
                                                11.5,
                                                sub_color,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id(ElementId::Name(SharedString::from(format!(
                                                "fr-acts-{uid_key}"
                                            ))))
                                            .flex()
                                            .items_center()
                                            .gap(px(4.0))
                                            .flex_shrink_0()
                                            .on_click(|_, _, cx| cx.stop_propagation())
                                            .child(contact_tip_icon_btn(
                                                ElementId::Name(SharedString::from(format!(
                                                    "fr-chat-{uid_key}"
                                                ))),
                                                IconKind::Chat,
                                                15.5,
                                                t(lang, "Nhắn tin", "Message"),
                                                true,
                                                pal,
                                                move |_, _, cx| {
                                                    if is_locked_hidden_thread(&uid_chat, cx) {
                                                        return;
                                                    }
                                                    actions::chat::open_direct_chat(
                                                        uid_chat.clone(),
                                                        cx,
                                                    );
                                                },
                                            ))
                                            .child(contact_tip_icon_btn(
                                                ElementId::Name(SharedString::from(format!(
                                                    "fr-call-{uid_key}"
                                                ))),
                                                IconKind::Phone,
                                                15.5,
                                                t(lang, "Gọi thoại", "Voice call"),
                                                false,
                                                pal,
                                                move |_, _, cx| {
                                                    if is_locked_hidden_thread(&uid_audio, cx) {
                                                        return;
                                                    }
                                                    actions::call::start_call_with_peer(
                                                        uid_audio.clone(),
                                                        name_audio.clone(),
                                                        av_audio.clone(),
                                                        false,
                                                        cx,
                                                    );
                                                },
                                            ))
                                            .child(contact_tip_icon_btn(
                                                ElementId::Name(SharedString::from(format!(
                                                    "fr-vcall-{uid_key}"
                                                ))),
                                                IconKind::Video,
                                                15.5,
                                                t(lang, "Gọi video", "Video call"),
                                                false,
                                                pal,
                                                move |_, _, cx| {
                                                    if is_locked_hidden_thread(&uid_video, cx) {
                                                        return;
                                                    }
                                                    actions::call::start_call_with_peer(
                                                        uid_video.clone(),
                                                        name_video.clone(),
                                                        av_video.clone(),
                                                        true,
                                                        cx,
                                                    );
                                                },
                                            ))
                                            .child(contact_tip_icon_btn(
                                                ElementId::Name(SharedString::from(format!(
                                                    "fr-more-{uid_key}"
                                                ))),
                                                IconKind::MoreHoriz,
                                                16.0,
                                                t(lang, "Tuỳ chọn khác", "More options"),
                                                false,
                                                pal,
                                                move |ev, _, cx| {
                                                    let x = f32::from(ev.position.x);
                                                    let y = f32::from(ev.position.y);
                                                    let f_open = friend_more.clone();
                                                    view_more.update(cx, |this, cx| {
                                                        let same = this
                                                            .friend_more_menu
                                                            .as_ref()
                                                            .is_some_and(|(cur, _, _)| {
                                                                cur.uid == f_open.uid
                                                            });
                                                        if same {
                                                            this.friend_more_menu = None;
                                                        } else {
                                                            this.friend_more_menu =
                                                                Some((f_open, x, y));
                                                            this.friend_more_gen = this
                                                                .friend_more_gen
                                                                .wrapping_add(1);
                                                        }
                                                        cx.notify();
                                                    });
                                                },
                                            )),
                                    ),
                            )
                            .into_any_element()
                    }
                }
            })
            .size_full();

            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_hidden()
                .child(vlist)
                .into_any_element()
        };

        div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(body)
            .into_any_element()
    }

    pub(super) fn render_friend_more_popup(
        &self,
        f: &domain::FriendItem,
        click_pos: (f32, f32),
        window: &Window,
        pal: Palette,
        lang: Lang,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (click_x, click_y) = click_pos;
        let vp = window.viewport_size();
        let vw = f32::from(vp.width).max(360.0);
        let vh = f32::from(vp.height).max(400.0);
        let side_w = if vw < 900.0 {
            0.0
        } else if vw < 1060.0 {
            286.0
        } else {
            320.0
        };
        let pane_x = 64.0 + side_w;
        let pane_w = (vw - pane_x).max(260.0);
        let menu_w = 196.0f32;
        let menu_h = 166.0f32;

        let rel_x =
            (click_x - pane_x - menu_w + 18.0).clamp(10.0, (pane_w - menu_w - 10.0).max(10.0));
        let rel_y = if click_y + menu_h + 14.0 > vh {
            (click_y - menu_h - 8.0).max(10.0)
        } else {
            (click_y + 8.0).min((vh - menu_h - 10.0).max(10.0))
        };

        let make_item = |id: &'static str,
                         ico: IconKind,
                         label: &'static str,
                         danger: bool,
                         on_click: Box<dyn Fn(&mut App) + 'static>| {
            let fg = if danger { pal.danger_fg } else { pal.text };
            let ico_fg = if danger { pal.danger_fg } else { pal.muted };
            let hover_bg = if danger {
                pal.danger_alpha(0.14)
            } else {
                pal.surface3
            };
            div()
                .id(id)
                .w_full()
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .flex()
                .items_center()
                .gap(px(9.0))
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.friend_more_menu = None;
                    cx.notify();
                    on_click(cx);
                }))
                .child(icon(ico, 14.5, ico_fg))
                .child(label)
        };

        let uid_grp = f.uid.clone();
        let member_prof = domain::GroupMember {
            uid: f.uid.clone(),
            global: f.uid.clone(),
            name: f.name.clone(),
            avatar: f.avatar.clone(),
            admin: false,
        };
        let uid_block = f.uid.clone();
        let uid_unfriend = f.uid.clone();
        let name_unfriend = f.name.clone();

        let menu_box = div()
            .id("friend-more-popup-card")
            .absolute()
            .left(px(rel_x))
            .top(px(rel_y))
            .w(px(menu_w))
            .p(px(5.0))
            .rounded(px(12.0))
            .bg(pal.popover_bg)
            .border_1()
            .border_color(pal.border_strong)
            .shadow(vec![BoxShadow {
                color: pal.black_alpha(if pal.is_dark { 0.48 } else { 0.16 }),
                offset: point(px(0.0), px(8.0)),
                blur_radius: px(24.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .occlude()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(make_item(
                "fmenu-add-grp",
                IconKind::UserPlus,
                t(lang, "Thêm vào nhóm", "Add to group"),
                false,
                Box::new(move |cx| {
                    if is_locked_hidden_thread(&uid_grp, cx) {
                        return;
                    }
                    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                        o.open_modal(ActiveModal::AddToGroup(uid_grp.clone()));
                        cx.notify();
                    });
                }),
            ))
            .child(make_item(
                "fmenu-profile",
                IconKind::Info,
                t(lang, "Xem hồ sơ", "View profile"),
                false,
                Box::new(move |cx| {
                    if is_locked_hidden_thread(&member_prof.uid, cx) {
                        return;
                    }
                    actions::social::open_person_card(member_prof.clone(), cx);
                }),
            ))
            .child(make_item(
                "fmenu-block",
                IconKind::Shield,
                t(lang, "Chặn người này", "Block contact"),
                false,
                Box::new(move |cx| {
                    if is_locked_hidden_thread(&uid_block, cx) {
                        return;
                    }
                    actions::social::block_friend_now(uid_block.clone(), true, cx);
                }),
            ))
            .child(div().my(px(2.0)).h(px(1.0)).w_full().bg(pal.border))
            .child(make_item(
                "fmenu-unfriend",
                IconKind::Trash,
                t(lang, "Huỷ kết bạn", "Unfriend"),
                true,
                Box::new(move |cx| {
                    if is_locked_hidden_thread(&uid_unfriend, cx) {
                        return;
                    }
                    actions::social::remove_friend_now(
                        uid_unfriend.clone(),
                        name_unfriend.clone(),
                        cx,
                    );
                }),
            ));
        let menu: AnyElement = if pal.reduce_motion {
            menu_box.into_any_element()
        } else {
            menu_box
                .with_animation(
                    ("friend-more-popup-in", self.friend_more_gen),
                    Animation::new(Duration::from_millis(160)).with_easing(ease_out_quint()),
                    |el, delta| el.opacity(0.2 + 0.8 * delta).mt(px(-(1.0 - delta) * 6.0)),
                )
                .into_any_element()
        };

        div()
            .id("friend-more-popup-scrim")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.friend_more_menu = None;
                    cx.notify();
                }),
            )
            .child(menu)
            .into_any_element()
    }
}
