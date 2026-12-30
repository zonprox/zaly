//! Business card / contact picker modal launched from the Composer attach menu.

use std::collections::{HashMap, HashSet};

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Focusable as _, FontWeight, MouseButton, SharedString, Window, div, point,
    px,
};
use gpui_component::input::Input;
use zalo_content::text::fold_vi_ascii;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar;
use crate::design::primitives::checkbox::render_radio_box;
use crate::design::primitives::modal_frame::{
    action_btn, modal_backdrop, modal_header, sheet_frame,
};
use crate::design::primitives::privacy::{AntiPeekFlags, mask_text_dots};
use crate::design::primitives::switch::render_toggle_switch;
use crate::design::theme::{Palette, color_from_rgb};
use crate::design::tokens::{Radius, parse_hex_rgb};

use super::is_contact_card_blocked;
use super::view::ComposerView;

/// Pure filter + alphabetical sort for the business card contact picker.
pub fn filter_and_sort_contacts(
    friends: &[domain::FriendItem],
    aliases: &HashMap<String, String>,
    threads: &[domain::Thread],
    labels: &[domain::ConvLabel],
    selected_label_id: Option<i64>,
    query: &str,
) -> Vec<domain::FriendItem> {
    let mut allowed_uids: Option<HashSet<&str>> = None;
    if let Some(lid) = selected_label_id {
        let mut set = HashSet::new();
        if let Some(lbl) = labels.iter().find(|l| l.id == lid) {
            for id in &lbl.conversations {
                set.insert(id.as_str());
            }
        }
        for th in threads {
            if !th.group && !th.cloud && th.label_ids.contains(&lid) {
                set.insert(th.id.as_str());
            }
        }
        allowed_uids = Some(set);
    }

    let q_low = query.trim().to_lowercase();
    let q_fold = fold_vi_ascii(&q_low);

    let mut out: Vec<domain::FriendItem> = friends
        .iter()
        .filter(|f| {
            if f.uid.trim().is_empty() {
                return false;
            }
            if let Some(ref allow) = allowed_uids
                && !allow.contains(f.uid.as_str())
            {
                return false;
            }
            if q_low.is_empty() {
                return true;
            }
            let alias = aliases
                .get(f.uid.as_str())
                .map(String::as_str)
                .unwrap_or("");
            let disp = if !alias.trim().is_empty() {
                alias
            } else {
                f.name.as_str()
            };
            disp.to_lowercase().contains(&q_low)
                || fold_vi_ascii(disp).contains(&q_fold)
                || f.name.to_lowercase().contains(&q_low)
                || fold_vi_ascii(&f.name).contains(&q_fold)
                || f.zalo_name.to_lowercase().contains(&q_low)
        })
        .cloned()
        .map(|mut f| {
            if let Some(alias) = aliases
                .get(f.uid.as_str())
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
            {
                f.name = alias.to_string();
            }
            f
        })
        .collect();

    out.sort_by(|a, b| {
        let ka = fold_vi_ascii(&a.name);
        let kb = fold_vi_ascii(&b.name);
        ka.cmp(&kb)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.uid.cmp(&b.uid))
    });
    out
}

impl ComposerView {
    pub(super) fn open_contact_card_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reg = AppRegistry::cloned(cx);
        let (blocked, needs_info) = {
            let conv = reg.conversation.read(cx);
            let info = reg.info.read(cx);
            let sess = reg.session.read(cx);
            let is_group = conv.active_thread().is_some_and(|t| t.group);
            let tid = conv.active.as_deref();
            let cached = tid.and_then(|t| info.group_info_cache.get(t));
            let blk = is_contact_card_blocked(
                is_group,
                tid,
                &info.group_info,
                cached,
                sess.effective_uid(),
            );
            let missing_info = is_group
                && tid.is_some_and(|t| info.group_info.id.trim() != t.trim() && cached.is_none());
            (blk, missing_info)
        };
        if needs_info {
            actions::chat_search::load_info_coalesced(cx);
        }
        if blocked {
            self.attach_menu_open = false;
            self.contact_card_open = false;
            cx.notify();
            return;
        }
        self.attach_menu_open = false;
        self.contact_card_open = true;
        self.contact_card_selected_uid = None;
        self.contact_card_label_id = None;
        self.contact_card_search
            .update(cx, |inp, cx| inp.set_value("", window, cx));
        if reg.social.read(cx).friends.is_empty() {
            actions::social::load_contacts_now(cx);
        }
        let fh = self.contact_card_search.focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    pub(super) fn close_contact_card_modal(&mut self, cx: &mut Context<Self>) {
        if self.contact_card_open {
            self.contact_card_open = false;
            self.contact_card_selected_uid = None;
            cx.notify();
        }
    }

    pub(super) fn render_contact_card_modal(
        &self,
        lang: Lang,
        pal: Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let reg = AppRegistry::cloned(cx);
        let query = self.contact_card_search.read(cx).value().to_string();
        let (friends, aliases, threads, labels, active_tid, blocked) = {
            let soc = reg.social.read(cx);
            let conv = reg.conversation.read(cx);
            let info = reg.info.read(cx);
            let sess = reg.session.read(cx);
            let is_group = conv.active_thread().is_some_and(|t| t.group);
            let tid = conv.active.as_deref();
            let cached = tid.and_then(|t| info.group_info_cache.get(t));
            let blk = is_contact_card_blocked(
                is_group,
                tid,
                &info.group_info,
                cached,
                sess.effective_uid(),
            );
            (
                soc.friends.clone(),
                soc.aliases.clone(),
                conv.threads.clone(),
                conv.conv_labels.clone(),
                conv.active.clone().unwrap_or_default(),
                blk,
            )
        };
        if blocked {
            let view_close = cx.entity().clone();
            cx.defer(move |cx| {
                view_close.update(cx, |this, cx| this.close_contact_card_modal(cx));
            });
            return gpui::div().into_any_element();
        }
        let filtered = filter_and_sort_contacts(
            &friends,
            &aliases,
            &threads,
            &labels,
            self.contact_card_label_id,
            &query,
        );
        let flags = AntiPeekFlags::from_app(cx);
        let selected_uid = self.contact_card_selected_uid.clone();
        let include_phone = self.contact_card_include_phone;

        let view_close_hdr = cx.entity().clone();
        let mut sheet = sheet_frame(440.0, pal).child(modal_header(
            t(lang, "Gửi danh thiếp", "Send business card"),
            pal,
            move |_, cx| {
                view_close_hdr.update(cx, |this, cx| this.close_contact_card_modal(cx));
            },
        ));

        let search_row = div().w_full().px(px(16.0)).pt(px(12.0)).pb(px(8.0)).child(
            div()
                .w_full()
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(Radius::MD))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(icon(IconKind::Search, 14.0, pal.muted))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(&self.contact_card_search).appearance(false)),
                ),
        );
        sheet = sheet.child(search_row);

        if !labels.is_empty() {
            let mut chips = div()
                .w_full()
                .px(px(16.0))
                .pb(px(8.0))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(5.0));

            let all_on = self.contact_card_label_id.is_none();
            chips = chips.child(
                div()
                    .id("cc-lbl-all")
                    .px(px(9.0))
                    .py(px(3.5))
                    .rounded_full()
                    .bg(if all_on {
                        pal.accent_soft
                    } else {
                        pal.surface2
                    })
                    .border_1()
                    .border_color(if all_on { pal.accent } else { pal.border })
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if all_on { pal.accent_fg } else { pal.text2 })
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.contact_card_label_id = None;
                        cx.notify();
                    }))
                    .child(t(lang, "Tất cả", "All")),
            );

            for lbl in &labels {
                let lid = lbl.id;
                let active = self.contact_card_label_id == Some(lid);
                let dot_color = parse_hex_rgb(&lbl.color)
                    .map(color_from_rgb)
                    .unwrap_or(pal.accent);
                chips = chips.child(
                    div()
                        .id(SharedString::from(format!("cc-lbl-{lid}")))
                        .px(px(9.0))
                        .py(px(3.5))
                        .rounded_full()
                        .bg(if active {
                            pal.accent_soft
                        } else {
                            pal.surface2
                        })
                        .border_1()
                        .border_color(if active { pal.accent } else { pal.border })
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if active { pal.accent_fg } else { pal.text2 })
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.contact_card_label_id = if this.contact_card_label_id == Some(lid)
                            {
                                None
                            } else {
                                Some(lid)
                            };
                            cx.notify();
                        }))
                        .child(div().size(px(7.0)).rounded_full().bg(dot_color))
                        .child(lbl.text.clone()),
                );
            }
            sheet = sheet.child(chips);
        }

        let mut list = div()
            .id("cc-contact-list")
            .w_full()
            .h(px(300.0))
            .overflow_y_scroll()
            .px(px(16.0))
            .py(px(4.0))
            .flex()
            .flex_col()
            .gap(px(4.0));

        if filtered.is_empty() {
            list = list.child(
                div()
                    .w_full()
                    .py(px(40.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(pal.fs(13.0))
                    .text_color(pal.muted)
                    .child(if friends.is_empty() {
                        t(lang, "Đang tải danh bạ…", "Loading contacts…")
                    } else {
                        t(
                            lang,
                            "Không tìm thấy liên hệ phù hợp",
                            "No matching contacts",
                        )
                    }),
            );
        } else {
            for (idx, f) in filtered.iter().enumerate() {
                let uid = f.uid.clone();
                let is_sel = selected_uid.as_deref() == Some(uid.as_str());
                let name_el = mask_text_dots(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(pal.fs(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text)
                        .truncate()
                        .child(f.name.clone())
                        .into_any_element(),
                    "••••••",
                    flags.hide_names,
                    "prv-cc-modal",
                    13.0,
                    pal.text,
                );
                list = list.child(
                    div()
                        .id(SharedString::from(format!("cc-row-{idx}")))
                        .group("prv-cc-modal")
                        .w_full()
                        .px(px(10.0))
                        .py(px(7.0))
                        .rounded(px(Radius::SM))
                        .bg(if is_sel {
                            pal.accent_soft
                        } else {
                            pal.surface2
                        })
                        .border_1()
                        .border_color(if is_sel { pal.accent } else { pal.border })
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(if is_sel {
                                pal.accent_soft
                            } else {
                                pal.surface3
                            })
                        })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.contact_card_selected_uid = Some(uid.clone());
                            cx.notify();
                        }))
                        .child(render_avatar(&f.avatar, &f.name, 32.0, f.online, pal, cx))
                        .child(name_el)
                        .child(render_radio_box(is_sel, false, pal)),
                );
            }
        }
        sheet = sheet.child(list);

        let can_send =
            selected_uid.as_ref().is_some_and(|u| !u.is_empty()) && !active_tid.is_empty();
        let view_cancel = cx.entity().clone();
        let view_send = cx.entity().clone();
        let view_backdrop = cx.entity().clone();
        let active_tid_send = active_tid.clone();
        let footer = div()
            .w_full()
            .px(px(16.0))
            .py(px(12.0))
            .border_t_1()
            .border_color(pal.line_soft)
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .id("cc-include-phone")
                    .w_full()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.contact_card_include_phone = !this.contact_card_include_phone;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(icon(IconKind::Phone, 14.0, pal.muted))
                            .child(div().text_size(pal.fs(13.0)).text_color(pal.text).child(t(
                                lang,
                                "Kèm số điện thoại",
                                "Include phone number",
                            ))),
                    )
                    .child(render_toggle_switch(include_phone, true, pal)),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .child(action_btn(
                        "cc-cancel",
                        t(lang, "Huỷ", "Cancel"),
                        false,
                        false,
                        pal,
                        move |_, cx| {
                            view_cancel.update(cx, |this, cx| this.close_contact_card_modal(cx));
                        },
                    ))
                    .child(
                        div()
                            .when(!can_send, |el| el.opacity(0.45))
                            .child(action_btn(
                                "cc-send",
                                t(lang, "Gửi danh thiếp", "Send Card"),
                                true,
                                false,
                                pal,
                                move |_, cx| {
                                    let tid_s = active_tid_send.clone();
                                    view_send.update(cx, |this, cx| {
                                        let reg = AppRegistry::get(cx);
                                        let conv = reg.conversation.read(cx);
                                        let info = reg.info.read(cx);
                                        let sess = reg.session.read(cx);
                                        let is_group =
                                            conv.active_thread().is_some_and(|t| t.group);
                                        let cached = (!tid_s.is_empty())
                                            .then(|| info.group_info_cache.get(&tid_s))
                                            .flatten();
                                        if is_contact_card_blocked(
                                            is_group,
                                            Some(tid_s.as_str()),
                                            &info.group_info,
                                            cached,
                                            sess.effective_uid(),
                                        ) {
                                            this.close_contact_card_modal(cx);
                                            return;
                                        }
                                        if let Some(uid) = this.contact_card_selected_uid.clone()
                                            && !tid_s.is_empty()
                                        {
                                            actions::chat_send::send_contact_card(
                                                tid_s,
                                                uid,
                                                this.contact_card_include_phone,
                                                cx,
                                            );
                                            this.close_contact_card_modal(cx);
                                        }
                                    });
                                },
                            )),
                    ),
            );
        sheet = sheet.child(footer);

        let vp = window.viewport_size();
        let backdrop = modal_backdrop(
            "contact-card-modal-backdrop",
            pal,
            move |_, cx| {
                view_backdrop.update(cx, |this, cx| this.close_contact_card_modal(cx));
            },
            sheet,
        );
        gpui::deferred(
            gpui::anchored()
                .position(point(px(0.0), px(0.0)))
                .snap_to_window()
                .child(div().w(vp.width).h(vp.height).child(backdrop)),
        )
        .with_priority(60)
        .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_card_filter_sorts_alphabetically_prefers_alias_and_filters_labels() {
        let friends = vec![
            domain::FriendItem {
                uid: "u2".into(),
                name: "Zoe".into(),
                ..Default::default()
            },
            domain::FriendItem {
                uid: "u1".into(),
                name: "Minh".into(),
                ..Default::default()
            },
            domain::FriendItem {
                uid: "u3".into(),
                name: "Anh".into(),
                ..Default::default()
            },
        ];
        let mut aliases = HashMap::new();
        aliases.insert("u2".into(), "Bình".into());

        let labels = vec![domain::ConvLabel {
            id: 7,
            text: "Work".into(),
            color: "#0071e3".into(),
            conversations: vec!["u2".into()],
        }];
        let threads = vec![domain::Thread {
            id: "u1".into(),
            label_ids: vec![7],
            ..Default::default()
        }];

        let all = filter_and_sort_contacts(&friends, &aliases, &threads, &labels, None, "");
        let names: Vec<&str> = all.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["Anh", "Bình", "Minh"]);

        let labeled = filter_and_sort_contacts(&friends, &aliases, &threads, &labels, Some(7), "");
        let lnames: Vec<&str> = labeled.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(lnames, vec!["Bình", "Minh"]);

        let searched =
            filter_and_sort_contacts(&friends, &aliases, &threads, &labels, None, "binh");
        assert_eq!(searched.len(), 1);
        assert_eq!(searched[0].uid, "u2");
    }
}
