//! Location, contact/namecard, and recalled message bubble renderers.

use gpui::prelude::*;
use gpui::{AnyElement, App, ElementId, FontWeight, MouseButton, SharedString, div, px};
use gpui_component::tooltip::Tooltip;
use zalo_content::text::bank_card::urlencoding;
use zalo_content::text::location::{lat_lon_to_tile, parse_lat_lon};
use zalo_content::text::looks_like_raw_json;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::format::{hash_text_seed, is_placeholder_text};
use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{AsyncImgProps, render_async_img};
use crate::design::primitives::avatar::render_avatar;
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

pub(super) fn render_e2ee_bubble(
    is_sticker: bool,
    pal: Palette,
    lang: Lang,
    font_px: f32,
) -> AnyElement {
    let title = if is_sticker {
        t(
            lang,
            "Nhãn dán mã hoá đầu cuối",
            "End-to-end encrypted sticker",
        )
    } else {
        t(
            lang,
            "Tin nhắn mã hoá đầu cuối",
            "End-to-end encrypted message",
        )
    };
    let subtitle = t(
        lang,
        "Không thể giải mã trên thiết bị này",
        "Cannot be decrypted on this device",
    );
    div()
        .flex()
        .items_center()
        .gap(px(9.0))
        .py(px(2.0))
        .child(
            div()
                .size(px(28.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(icon(IconKind::Lock, 13.5, pal.text)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(1.5))
                .min_w(px(0.0))
                .child(
                    div()
                        .text_size(pal.fs((font_px - 1.0).round().max(TypeScale::BODY)))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text)
                        .child(title),
                )
                .child(
                    div()
                        .text_size(pal.fs(12.0))
                        .text_color(pal.muted)
                        .child(subtitle),
                ),
        )
        .into_any_element()
}

pub(super) fn render_unavailable_sticker_bubble(
    pal: Palette,
    lang: Lang,
    font_px: f32,
) -> AnyElement {
    div()
        .flex()
        .items_center()
        .gap(px(9.0))
        .py(px(2.0))
        .child(
            div()
                .size(px(30.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(icon(IconKind::Sticker, 15.5, pal.muted)),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(1.5))
                .min_w(px(0.0))
                .child(
                    div()
                        .text_size(pal.fs((font_px - 1.0).round().max(TypeScale::BODY)))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text2)
                        .child(t(lang, "Nhãn dán", "Sticker")),
                )
                .child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                    lang,
                    "Không thể hiển thị nhãn dán này",
                    "Unable to display this sticker",
                ))),
        )
        .into_any_element()
}

pub(super) fn render_location_bubble(
    att: &domain::Attachment,
    sender_avatar: &str,
    sender_name: &str,
    pal: Palette,
    lang: Lang,
    cx: &mut App,
) -> AnyElement {
    let maps_url = if !att.url.trim().is_empty() {
        att.url.clone()
    } else {
        format!(
            "https://www.google.com/maps/search/?api=1&query={}",
            urlencoding(&att.title)
        )
    };
    let map_src = if !att.thumb.trim().is_empty() {
        att.thumb.clone()
    } else if let Some((lat, lon)) = parse_lat_lon(att) {
        let (tx, ty) = lat_lon_to_tile(lat, lon, 15);
        format!("https://tile.openstreetmap.org/15/{tx}/{ty}.png")
    } else {
        String::new()
    };
    let pin_label = if sender_name.trim().is_empty() {
        t(lang, "Vị trí", "Location").to_string()
    } else {
        sender_name.to_string()
    };
    let seed = hash_text_seed(&maps_url);
    let open_u = maps_url.clone();
    let copy_addr = att.title.clone();

    let mut stage = div()
        .id(ElementId::Name(SharedString::from(format!(
            "loc-map-{seed:x}"
        ))))
        .relative()
        .w(px(286.0))
        .h(px(142.0))
        .rounded(px(Radius::MD))
        .overflow_hidden()
        .bg(pal.surface2)
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            crate::features::open_url_or_group_invite(&open_u, cx);
        });

    if !map_src.is_empty() {
        stage = stage.child(render_async_img(
            AsyncImgProps {
                src: &map_src,
                width_hint: 320,
                rot: 0,
                w: 286.0,
                h: 142.0,
                radius: 10.0,
                pal,
            },
            cx,
        ));
    }

    stage = stage
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .bottom_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .p(px(2.5))
                        .rounded_full()
                        .bg(pal.accent)
                        .shadow_md()
                        .child(render_avatar(
                            sender_avatar,
                            &pin_label,
                            30.0,
                            false,
                            pal,
                            cx,
                        )),
                ),
        )
        .child(
            div()
                .absolute()
                .bottom(px(6.0))
                .right(px(6.0))
                .px(px(7.0))
                .py(px(2.5))
                .rounded_full()
                .bg(pal.media_badge_bg())
                .flex()
                .items_center()
                .gap(px(4.0))
                .text_size(pal.fs(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(pal.white())
                .child(icon(IconKind::MapPin, 11.0, pal.white()))
                .child("Google Maps"),
        );

    let open_u2 = maps_url;
    div()
        .w(px(286.0))
        .max_w_full()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .child(stage)
        .child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "loc-meta-{seed:x}"
                ))))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(6.0))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    crate::features::open_url_or_group_invite(&open_u2, cx);
                })
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .flex()
                        .flex_col()
                        .gap(px(1.0))
                        .child(
                            div()
                                .text_size(pal.fs(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .child(if att.title.trim().is_empty() {
                                    t(lang, "Vị trí đã chia sẻ", "Shared location").to_string()
                                } else {
                                    att.title.clone()
                                }),
                        )
                        .when(
                            !att.detail.is_empty()
                                && att.detail != att.title
                                && !looks_like_raw_json(&att.detail),
                            |el| {
                                el.child(
                                    div()
                                        .text_size(pal.fs(11.0))
                                        .text_color(pal.muted)
                                        .truncate()
                                        .child(att.detail.clone()),
                                )
                            },
                        ),
                )
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "loc-cp-{seed:x}"
                        ))))
                        .size(px(26.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            actions::message_archive::copy_text(&copy_addr, cx);
                        })
                        .child(icon(IconKind::Copy, 13.0, pal.muted)),
                ),
        )
        .into_any_element()
}

pub(super) fn render_contact_bubble(
    msg: &domain::Message,
    att: &domain::Attachment,
    pal: Palette,
    lang: Lang,
    cx: &mut App,
) -> AnyElement {
    let phone = att.detail.trim().to_string();
    let uid = att.href.trim().to_string();
    let qr_url = att.url.trim().to_string();
    let name = att.title.clone();
    let has_uid = !uid.is_empty() && uid != "0";
    let caption = {
        let c = msg.text.trim();
        if !c.is_empty()
            && !is_placeholder_text(c)
            && !looks_like_raw_json(c)
            && c != name.trim()
            && c != phone.as_str()
            && !c.starts_with("[Danh thiếp]")
            && c != "Danh thiếp"
        {
            c.to_string()
        } else {
            String::new()
        }
    };
    let seed = hash_text_seed(&format!("{}-{}-{}-{}", msg.id, name, uid, phone));
    let active_tid = AppRegistry::get(cx)
        .conversation
        .read(cx)
        .active
        .clone()
        .unwrap_or_default();
    let (is_self_contact, is_friend_contact) = if has_uid {
        let reg = AppRegistry::get(cx);
        let my_uid = reg.session.read(cx).effective_uid().trim().to_string();
        let is_self = !my_uid.is_empty() && uid == my_uid;
        let is_friend = reg.social.read(cx).friends.iter().any(|f| f.uid == uid);
        (is_self, is_friend)
    } else {
        (false, false)
    };
    let show_add_friend = has_uid && !is_self_contact && !is_friend_contact;
    let name_for_modal = name.clone();

    let uid_prof = uid.clone();
    let name_prof = name.clone();
    let thumb_prof = att.thumb.clone();
    let person_head = div()
        .id(ElementId::Name(SharedString::from(format!(
            "vc-hd-{seed:x}"
        ))))
        .flex_1()
        .min_w(px(0.0))
        .flex()
        .items_center()
        .gap(px(10.0))
        .when(has_uid, |el| {
            el.cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    actions::social::open_person_card(
                        domain::GroupMember {
                            uid: uid_prof.clone(),
                            name: name_prof.clone(),
                            avatar: thumb_prof.clone(),
                            ..Default::default()
                        },
                        cx,
                    );
                })
        })
        .child(render_avatar(&att.thumb, &name, 46.0, false, pal, cx))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(4.0))
                        .text_size(pal.fs(11.0))
                        .text_color(pal.accent_fg)
                        .font_weight(FontWeight::MEDIUM)
                        .child(icon(IconKind::Contacts, 11.5, pal.accent_fg))
                        .child(t(lang, "Danh thiếp Zalo", "Zalo Contact")),
                )
                .child(
                    div()
                        .text_size(pal.fs(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .truncate()
                        .child(name),
                )
                .when(!phone.is_empty(), |el| {
                    el.child(
                        div()
                            .text_size(pal.fs(12.0))
                            .text_color(pal.muted)
                            .child(phone.clone()),
                    )
                }),
        );

    let mut top = div().flex().items_center().gap(px(10.0)).child(person_head);

    if !qr_url.is_empty() {
        let q = qr_url.clone();
        let tid_lb = active_tid;
        let msg_id_lb = msg.id.clone();
        let cli_id_lb = msg.cli_id.clone();
        top = top.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "vc-qr-{seed:x}"
                ))))
                .cursor_pointer()
                .rounded(px(Radius::SM))
                .bg(pal.white())
                .p(px(3.0))
                .border_1()
                .border_color(pal.neutral_tint(0.08, 0.08))
                .flex_shrink_0()
                .tooltip(move |window, cx| {
                    Tooltip::new(t(lang, "Xem mã QR danh thiếp", "View Contact QR Code"))
                        .build(window, cx)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    actions::media::open_media_lightbox(
                        q.clone(),
                        q.clone(),
                        false,
                        tid_lb.clone(),
                        msg_id_lb.clone(),
                        cli_id_lb.clone(),
                        cx,
                    );
                })
                .child(render_async_img(
                    AsyncImgProps {
                        src: &qr_url,
                        width_hint: 128,
                        rot: 0,
                        w: 56.0,
                        h: 56.0,
                        radius: 4.0,
                        pal,
                    },
                    cx,
                )),
        );
    }

    let mut wrap = div()
        .w(px(292.0))
        .max_w_full()
        .flex()
        .flex_col()
        .gap(px(8.0))
        .child(top);

    if !caption.is_empty() {
        wrap = wrap.child(
            div()
                .text_size(pal.fs(12.0))
                .text_color(pal.text2)
                .child(caption),
        );
    }

    if !phone.is_empty() || has_uid {
        let mut acts = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .pt(px(8.0))
            .border_t_1()
            .border_color(pal.border);

        if !phone.is_empty() {
            let p = phone;
            acts = acts.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "vc-cp-{seed:x}"
                    ))))
                    .flex_1()
                    .py(px(6.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(5.0))
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.text)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::message_archive::copy_text(&p, cx);
                    })
                    .child(icon(IconKind::Copy, 12.0, pal.text2))
                    .child(t(lang, "Sao chép SĐT", "Copy phone")),
            );
        }

        if has_uid {
            if show_add_friend {
                let uid_fr = uid.clone();
                let name_fr = name_for_modal;
                let thumb_fr = att.thumb.clone();
                acts = acts.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "vc-add-{seed:x}"
                        ))))
                        .flex_1()
                        .py(px(6.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.accent_soft)
                        .border_1()
                        .border_color(pal.accent2)
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(5.0))
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.accent_fg)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            crate::features::overlays::open_add_friend_greeting_modal(
                                uid_fr.clone(),
                                name_fr.clone(),
                                thumb_fr.clone(),
                                None,
                                cx,
                            );
                        })
                        .child(icon(IconKind::UserPlus, 12.0, pal.accent_fg))
                        .child(t(lang, "Kết bạn", "Add Friend")),
                );
            }
            let target = uid;
            acts = acts.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "vc-msg-{seed:x}"
                    ))))
                    .flex_1()
                    .py(px(6.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.accent)
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(5.0))
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.accent_ink)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.accent2))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::chat::open_direct_chat(target.clone(), cx);
                    })
                    .child(icon(IconKind::Chat, 12.0, pal.accent_ink))
                    .child(t(lang, "Nhắn tin", "Message")),
            );
        }

        wrap = wrap.child(acts);
    }

    wrap.into_any_element()
}
