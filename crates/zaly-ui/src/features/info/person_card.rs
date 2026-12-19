//! Person profile card modal (`render_person_card`), backed by `InfoStore::person_cache`.

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, Window, div, px};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zaly_state::{ActiveModal, AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{render_async_cover_img, request_image};
use crate::design::primitives::avatar::render_avatar_in_group;
use crate::design::primitives::badge::pill_badge;
use crate::design::primitives::modal_frame::{CardBtnStyle, card_icon_btn, modal_backdrop};
use crate::design::primitives::privacy::{AntiPeekFlags, mask_content_area, mask_text_dots};
use crate::design::theme::palette_of;

use super::person_card_sections::{
    PersonActionsProps, render_mutual_groups_section, render_person_actions_section,
    render_self_account_section, render_shared_photos_section,
};
use super::{current_uid, person_sub, render_clean_header_gradient, render_cover_scrim};

pub(super) fn close_person_card(cx: &mut App) {
    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
        o.close_modal();
        cx.notify();
    });
}

/// Render the Person Card modal for `person`.
pub fn render_person_card(
    person: &domain::GroupMember,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let reg = AppRegistry::cloned(cx);
    let (
        lang,
        pal,
        me_uid,
        me,
        thread_match,
        thread_locked,
        is_friend_list,
        all_threads,
        unlocked_hidden,
    ) = {
        let me_uid = current_uid(cx);
        let sess = reg.session.read(cx);
        let conv = reg.conversation.read(cx);
        let soc = reg.social.read(cx);
        let settings = reg.settings.read(cx);
        let tm = conv.threads.iter().find(|t| t.id == person.uid).cloned();
        let locked = tm
            .as_ref()
            .is_some_and(|t| t.hidden && !conv.unlocked_hidden.contains(&t.id));
        let in_friends = soc.friends.iter().any(|f| f.uid == person.uid);
        (
            settings.lang(),
            palette_of(settings),
            me_uid,
            sess.me.clone(),
            tm,
            locked,
            in_friends,
            conv.threads.clone(),
            conv.unlocked_hidden.clone(),
        )
    };

    let flags = AntiPeekFlags::from_app(cx);
    let is_self = !me_uid.is_empty() && person.uid == me_uid;
    let extra = if is_self || thread_locked || person.uid.trim().is_empty() {
        zaly_state::stores::info::CachedPersonExtra::default()
    } else {
        actions::social::ensure_person_extra(person.uid.clone(), cx)
    };
    let detail = extra.detail.as_ref();

    let display = if is_self {
        if !me.name.is_empty() {
            me.name.clone()
        } else {
            person.name.clone()
        }
    } else if let Some(d) = detail.filter(|x| !x.name.is_empty()) {
        d.name.clone()
    } else if let Some(th) = thread_match.as_ref().filter(|x| !x.name.is_empty()) {
        th.name.clone()
    } else if !person.name.is_empty() {
        person.name.clone()
    } else {
        t(lang, "Người dùng Zalo", "Zalo User").to_string()
    };

    let avatar = if is_self && !me.avatar.is_empty() {
        me.avatar.clone()
    } else if let Some(d) = detail.filter(|x| !x.avatar.is_empty()) {
        d.avatar.clone()
    } else if !person.avatar.is_empty() {
        person.avatar.clone()
    } else {
        thread_match
            .as_ref()
            .map(|t| t.avatar.clone())
            .unwrap_or_default()
    };

    let cover = if is_self {
        me.cover.clone()
    } else {
        detail.map(|d| d.cover.clone()).unwrap_or_default()
    };
    let bio = if is_self {
        me.status.trim().to_string()
    } else {
        detail
            .map(|d| d.status.trim().to_string())
            .unwrap_or_default()
    };
    let gender_val = if is_self {
        me.gender
    } else {
        detail.map(|d| d.gender).unwrap_or(-1)
    };
    let sdob = if is_self {
        me.sdob.trim().to_string()
    } else {
        detail
            .map(|d| d.sdob.trim().to_string())
            .unwrap_or_default()
    };
    let phone = if is_self {
        me.phone.trim().to_string()
    } else {
        detail
            .map(|d| d.phone.trim().to_string())
            .unwrap_or_default()
    };
    let zalo_name = if is_self {
        String::new()
    } else {
        detail
            .map(|d| d.zalo_name.trim().to_string())
            .unwrap_or_default()
    };

    let is_oa = detail.is_some_and(|d| d.oa) || thread_match.as_ref().is_some_and(|t| t.oa);
    let is_friend = detail.is_some_and(|d| d.is_friend) || is_friend_list;
    let is_online = !is_self
        && !is_oa
        && (thread_match
            .as_ref()
            .is_some_and(|t| t.presence.eq_ignore_ascii_case("online") || t.presence == "1")
            || detail.is_some_and(|d| d.online));
    let is_pinned = thread_match.as_ref().is_some_and(|t| t.pinned);
    let is_muted = thread_match.as_ref().is_some_and(|t| t.muted);

    let mutual_groups: Vec<domain::Thread> = extra
        .related_gids
        .iter()
        .filter_map(|gid| {
            all_threads
                .iter()
                .find(|t| t.group && &t.id == gid && (!t.hidden || unlocked_hidden.contains(&t.id)))
                .cloned()
        })
        .take(6)
        .collect();

    let cover_box = if !cover.is_empty() {
        let cov_u = cover.clone();
        let cover_h = if let Some(hit) = request_image(&cover, 960, 0, cx) {
            let sz = hit.size(0);
            let nw = (sz.width.0 as f32).max(1.0);
            let nh = (sz.height.0 as f32).max(1.0);
            ((380.0 * nh) / nw).clamp(192.0, 240.0)
        } else {
            192.0
        };
        let cover_img = mask_content_area(
            render_async_cover_img(&cover, 960, cover_h, 13.0, pal, cx),
            flags.hide_info,
            "prv-person-card",
            0.0,
            None,
        );
        div()
            .id("pc-cover-box")
            .relative()
            .w_full()
            .h(px(cover_h))
            .flex_shrink_0()
            .rounded_t(px(13.0))
            .overflow_hidden()
            .bg(pal.card_banner_bg())
            .cursor_pointer()
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                actions::media::open_media_lightbox(
                    cov_u.clone(),
                    cov_u.clone(),
                    false,
                    String::new(),
                    String::new(),
                    String::new(),
                    cx,
                );
            })
            .child(cover_img)
            .child(render_cover_scrim(pal))
    } else {
        render_clean_header_gradient(pal, 128.0).id("pc-cover-box")
    };

    let close_btn = div()
        .id("pc-close-btn")
        .absolute()
        .top(px(10.0))
        .right(px(10.0))
        .size(px(28.0))
        .rounded_full()
        .bg(pal.black_alpha(0.50))
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(move |s| s.bg(pal.black_alpha(0.72)))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            close_person_card(cx);
        })
        .child(icon(IconKind::Close, 15.0, pal.white()));

    let av_click_u = avatar.clone();
    let mut badges = div().flex().flex_wrap().justify_center().gap(px(5.0));
    if is_online {
        badges = badges.child(pill_badge(
            t(lang, "Đang hoạt động", "Online"),
            pal.green_alpha(0.16),
            pal.green,
        ));
    }
    if person.admin || is_self {
        badges = badges.child(pill_badge(
            person_sub(&person.uid, person.admin, &me_uid, lang),
            if is_self {
                pal.surface3
            } else {
                pal.accent_soft
            },
            if is_self { pal.text2 } else { pal.accent_fg },
        ));
    }
    if is_oa {
        badges = badges.child(pill_badge(
            t(lang, "Tài khoản chính thức", "Official Account"),
            pal.accent_soft,
            pal.accent_fg,
        ));
    }

    let mut av_stage = div().relative().child(
        div()
            .id("pc-avatar-btn")
            .p(px(3.0))
            .rounded_full()
            .bg(pal.sheet_bg())
            .border_1()
            .border_color(pal.border_strong)
            .when(!av_click_u.is_empty(), |el| {
                el.cursor_pointer().on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    actions::media::open_media_lightbox(
                        av_click_u.clone(),
                        av_click_u.clone(),
                        false,
                        String::new(),
                        String::new(),
                        String::new(),
                        cx,
                    );
                })
            })
            .child(render_avatar_in_group(
                &avatar,
                &display,
                84.0,
                is_online,
                "prv-person-card",
                pal,
                cx,
            )),
    );
    if is_self {
        av_stage = av_stage.child(
            div()
                .id("pc-self-cam-btn")
                .absolute()
                .right(px(0.0))
                .bottom(px(0.0))
                .size(px(28.0))
                .rounded_full()
                .bg(pal.accent)
                .border_2()
                .border_color(pal.sheet_bg())
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(pal.accent2))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                        o.open_modal(ActiveModal::Profile);
                        cx.notify();
                    });
                })
                .child(icon(IconKind::Camera, 13.0, pal.accent_ink)),
        );
    }

    let vp = window.viewport_size();
    let max_card_w = (f32::from(vp.width) - 32.0).max(280.0);
    let max_card_h = (f32::from(vp.height) - 48.0).max(280.0);

    let mut scroll = div()
        .px(px(18.0))
        .pb(px(18.0))
        .pt(px(0.0))
        .flex()
        .flex_col()
        .gap(px(14.0))
        .child(
            div()
                .mt(px(-44.0))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(8.0))
                .child(av_stage)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .child(mask_text_dots(
                            div()
                                .text_size(pal.fs(17.0))
                                .font_weight(FontWeight::BOLD)
                                .text_color(pal.text)
                                .child(display.clone())
                                .into_any_element(),
                            "••••••",
                            flags.hide_names,
                            "prv-person-card",
                            17.0,
                            pal.text,
                        ))
                        .when(is_self, |el| {
                            el.child(
                                div()
                                    .id("pc-self-name-edit")
                                    .size(px(26.0))
                                    .rounded(px(8.0))
                                    .bg(pal.surface2)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.surface3))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                            o.open_modal(ActiveModal::Profile);
                                            cx.notify();
                                        });
                                    })
                                    .child(icon(IconKind::Edit, 13.0, pal.muted)),
                            )
                        }),
                )
                .child(badges)
                .when(!bio.is_empty(), |el| {
                    el.child(mask_text_dots(
                        div()
                            .text_size(pal.fs(12.0))
                            .text_color(pal.text2)
                            .text_center()
                            .child(bio)
                            .into_any_element(),
                        "••••••",
                        flags.hide_info,
                        "prv-person-card",
                        12.5,
                        pal.text2,
                    ))
                }),
        );

    if is_self {
        scroll = scroll.child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .child(
                    div()
                        .id("pc-self-edit")
                        .flex_1()
                        .h(px(36.0))
                        .rounded(px(8.0))
                        .bg(pal.accent)
                        .text_color(pal.accent_ink)
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .text_size(pal.fs(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.accent2))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                o.open_modal(ActiveModal::Profile);
                                cx.notify();
                            });
                        })
                        .child(icon(IconKind::Edit, 14.0, pal.accent_ink))
                        .child(t(lang, "Cập nhật thông tin", "Edit profile")),
                )
                .child(
                    div()
                        .id("pc-self-avatar-open")
                        .flex_1()
                        .h(px(36.0))
                        .rounded(px(8.0))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .text_color(pal.text)
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.0))
                        .text_size(pal.fs(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                                o.open_modal(ActiveModal::Profile);
                                cx.notify();
                            });
                        })
                        .child(icon(IconKind::Camera, 14.0, pal.text2))
                        .child(t(lang, "Đổi ảnh đại diện", "Change avatar")),
                ),
        );
    } else if !person.uid.is_empty() {
        let uid_msg = person.uid.clone();
        let msg_btn = card_icon_btn(
            "pc-act-msg",
            IconKind::Chat,
            t(lang, "Nhắn tin", "Message"),
            CardBtnStyle::Primary,
            pal,
            move |_, cx| {
                close_person_card(cx);
                if thread_locked {
                    AppRegistry::cloned(cx).show_toast(
                        t(
                            lang,
                            "Hội thoại đang ẩn. Hãy nhập PIN trong ô Tìm kiếm để mở.",
                            "Conversation is hidden. Enter your PIN in Search to open.",
                        ),
                        false,
                        cx,
                    );
                } else {
                    actions::chat::open_direct_chat(uid_msg.clone(), cx);
                }
            },
        );
        if is_oa {
            scroll = scroll.child(div().w_full().flex().items_center().child(msg_btn));
        } else {
            let uid_vc = person.uid.clone();
            let nm_vc = display.clone();
            let av_vc = avatar.clone();
            let uid_vid = person.uid.clone();
            let nm_vid = display.clone();
            let av_vid = avatar.clone();
            let voice_btn = card_icon_btn(
                "pc-act-voice",
                IconKind::Phone,
                t(lang, "Gọi thoại", "Voice call"),
                CardBtnStyle::Ghost,
                pal,
                move |_, cx| {
                    close_person_card(cx);
                    if thread_locked {
                        AppRegistry::cloned(cx).show_toast(
                            t(
                                lang,
                                "Hội thoại đang ẩn. Hãy nhập PIN trong ô Tìm kiếm để mở.",
                                "Conversation is hidden. Enter your PIN in Search to open.",
                            ),
                            false,
                            cx,
                        );
                    } else {
                        actions::call::start_call_with_peer(
                            uid_vc.clone(),
                            nm_vc.clone(),
                            av_vc.clone(),
                            false,
                            cx,
                        );
                    }
                },
            );
            let video_btn = card_icon_btn(
                "pc-act-video",
                IconKind::Video,
                t(lang, "Gọi video", "Video call"),
                CardBtnStyle::Ghost,
                pal,
                move |_, cx| {
                    close_person_card(cx);
                    if thread_locked {
                        AppRegistry::cloned(cx).show_toast(
                            t(
                                lang,
                                "Hội thoại đang ẩn. Hãy nhập PIN trong ô Tìm kiếm để mở.",
                                "Conversation is hidden. Enter your PIN in Search to open.",
                            ),
                            false,
                            cx,
                        );
                    } else {
                        actions::call::start_call_with_peer(
                            uid_vid.clone(),
                            nm_vid.clone(),
                            av_vid.clone(),
                            true,
                            cx,
                        );
                    }
                },
            );
            if !is_friend {
                let uid_fr = person.uid.clone();
                let nm_fr = display.clone();
                let add_btn = card_icon_btn(
                    "pc-act-addfr",
                    IconKind::UserPlus,
                    t(lang, "Kết bạn", "Add friend"),
                    CardBtnStyle::AccentSoft,
                    pal,
                    move |_, cx| {
                        actions::social::send_friend_req_now(
                            uid_fr.clone(),
                            nm_fr.clone(),
                            t(
                                lang,
                                "Xin chào, mình muốn kết bạn!",
                                "Hi, I'd like to connect!",
                            )
                            .to_string(),
                            cx,
                        );
                    },
                );
                scroll = scroll.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(8.0))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(msg_btn)
                                .child(add_btn),
                        )
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(voice_btn)
                                .child(video_btn),
                        ),
                );
            } else {
                scroll = scroll.child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(msg_btn)
                        .child(voice_btn)
                        .child(video_btn),
                );
            }
        }
    }

    let has_info = gender_val == 0
        || gender_val == 1
        || !sdob.is_empty()
        || !phone.is_empty()
        || (!zalo_name.is_empty() && zalo_name != display);
    if has_info {
        let mut info_box = div()
            .p(px(10.0))
            .rounded(px(12.0))
            .bg(pal.surface2)
            .border_1()
            .border_color(pal.border)
            .flex()
            .flex_col()
            .gap(px(6.0))
            .child(
                div()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.text2)
                    .child(t(lang, "Thông tin cá nhân", "Personal info")),
            );
        let info_row = |k: &str, v: String| -> AnyElement {
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_size(pal.fs(12.0))
                .child(div().text_color(pal.muted).child(k.to_string()))
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text)
                        .child(v),
                )
                .into_any_element()
        };
        if gender_val == 0 || gender_val == 1 {
            info_box = info_box.child(info_row(
                t(lang, "Giới tính", "Gender"),
                if gender_val == 1 {
                    t(lang, "Nữ", "Female").to_string()
                } else {
                    t(lang, "Nam", "Male").to_string()
                },
            ));
        }
        if !sdob.is_empty() {
            info_box = info_box.child(info_row(t(lang, "Ngày sinh", "Birthday"), sdob));
        }
        if !phone.is_empty() {
            info_box = info_box.child(info_row(t(lang, "Điện thoại", "Phone"), phone));
        }
        if !zalo_name.is_empty() && zalo_name != display {
            info_box = info_box.child(info_row(t(lang, "Tên Zalo", "Zalo name"), zalo_name));
        }
        scroll = scroll.child(mask_content_area(
            info_box.into_any_element(),
            flags.hide_info,
            "prv-person-card",
            0.06,
            None,
        ));
    }

    if is_self {
        scroll = scroll.child(render_self_account_section(lang, pal));
    }
    if !is_self && !thread_locked && !extra.shared_photos.is_empty() {
        scroll = scroll.child(render_shared_photos_section(
            &person.uid,
            &extra.shared_photos,
            lang,
            pal,
            cx,
        ));
    }
    if !is_self && !mutual_groups.is_empty() {
        scroll = scroll.child(render_mutual_groups_section(&mutual_groups, lang, pal, cx));
    }
    if !is_self && !person.uid.is_empty() {
        scroll = scroll.child(render_person_actions_section(PersonActionsProps {
            uid: &person.uid,
            display: &display,
            has_thread: thread_match.is_some() && !thread_locked,
            is_pinned,
            is_muted,
            is_oa,
            is_friend,
            lang,
            pal,
        }));
    }

    let card = div()
        .group("prv-person-card")
        .hover(|s| s)
        .relative()
        .w(px(440.0_f32.min(max_card_w)))
        .max_w(px(max_card_w))
        .max_h(px(max_card_h))
        .rounded(px(14.0))
        .bg(pal.sheet_bg())
        .border_1()
        .border_color(pal.border_strong)
        .shadow_lg()
        .overflow_hidden()
        .flex()
        .flex_col()
        .child(
            div()
                .id("pc-scroll-body")
                .flex_1()
                .min_h(px(0.0))
                .max_h(px(max_card_h))
                .rounded_t(px(13.0))
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .child(cover_box)
                .child(scroll),
        )
        .child(close_btn);

    modal_backdrop(
        "person-card-backdrop",
        pal,
        move |_, cx| {
            close_person_card(cx);
        },
        card,
    )
}
