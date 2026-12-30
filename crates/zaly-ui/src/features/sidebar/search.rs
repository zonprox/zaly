//! Sidebar global search results and 4-digit PIN unlock matching.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use gpui::prelude::*;
use gpui::{AnyElement, Context, ElementId, FontWeight, SharedString, div, px};
use zalo_content::text::fold_vi_ascii;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar_in_group;
use crate::design::primitives::badge::pill_badge;
use crate::design::primitives::empty_state::centered_note;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_flex_text_dots, mask_text_dots};
use crate::design::primitives::section_title::section_title;
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};

use super::entries::{is_four_digit_pin, push_recent_search, resolve_label_colors};
use super::search_hits::{EmptySearchProps, HitRowProps};
use super::thread_row::{ThreadRowProps, render_thread_row};
use super::view::SidebarView;

const CLOUD_SEARCH_ALIASES: &[&str] = &[
    "my documents",
    "tai lieu cua toi",
    "luu tru ca nhan",
    "cloud cua toi",
    "my cloud",
    "truyen file",
];

pub(crate) fn matches_thread_query(th: &domain::Thread, q_lower: &str, q_folded: &str) -> bool {
    if q_lower.is_empty() {
        return false;
    }
    if th.name.to_lowercase().contains(q_lower)
        || th.last.to_lowercase().contains(q_lower)
        || fold_vi_ascii(&th.name).contains(q_folded)
        || fold_vi_ascii(&th.last).contains(q_folded)
    {
        return true;
    }
    th.cloud
        && CLOUD_SEARCH_ALIASES
            .iter()
            .any(|alias| alias.contains(q_folded))
}

fn search_priority_bucket(th: &domain::Thread) -> u8 {
    if !th.cloud && !th.oa {
        0
    } else if th.cloud {
        1
    } else {
        2
    }
}

pub(crate) fn sort_search_threads(threads: &mut Vec<&domain::Thread>) {
    threads.sort_by(|a, b| {
        search_priority_bucket(a)
            .cmp(&search_priority_bucket(b))
            .then_with(|| Reverse(a.last_ts).cmp(&Reverse(b.last_ts)))
            .then_with(|| a.name.cmp(&b.name))
    });
}

pub(crate) fn matches_friend_query(f: &domain::FriendItem, q_lower: &str, q_folded: &str) -> bool {
    if q_lower.is_empty() {
        return false;
    }
    f.name.to_lowercase().contains(q_lower)
        || f.zalo_name.to_lowercase().contains(q_lower)
        || fold_vi_ascii(&f.name).contains(q_folded)
        || fold_vi_ascii(&f.zalo_name).contains(q_folded)
        || f.uid.contains(q_lower)
}

/// Normalize a sidebar search string into a phone lookup candidate (`9..=13` digits,
/// starting with `0`, `+`, or `84`, containing only phone characters).
pub(crate) fn extract_lookup_phone(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '+' | ' ' | '-' | '.' | '(' | ')'))
    {
        return None;
    }
    let digits: String = trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
    if !(9..=13).contains(&digits.len()) {
        return None;
    }
    if trimmed.starts_with('+') || digits.starts_with('0') || digits.starts_with("84") {
        Some(if trimmed.starts_with('+') {
            format!("+{digits}")
        } else {
            digits
        })
    } else {
        None
    }
}

pub struct SearchRenderProps<'a> {
    pub q: String,
    pub scope: usize,
    pub all: &'a [domain::Thread],
    pub label_color_map: &'a HashMap<i64, String>,
    pub win_active: bool,
    pub pal: Palette,
    pub lang: Lang,
}

impl SidebarView {
    pub(super) fn schedule_phone_lookup_if_valid(&mut self, raw: &str, cx: &mut Context<Self>) {
        let Some(phone) = extract_lookup_phone(raw) else {
            if !self.phone_lookup_q.is_empty()
                || self.phone_lookup_busy
                || self.phone_lookup_res.is_some()
                || self.phone_lookup_err.is_some()
            {
                self.phone_lookup_q.clear();
                self.phone_lookup_busy = false;
                self.phone_lookup_res = None;
                self.phone_lookup_err = None;
                self.phone_lookup_seq = self.phone_lookup_seq.wrapping_add(1);
                cx.notify();
            }
            return;
        };
        if self.phone_lookup_q == phone
            && (self.phone_lookup_busy || self.phone_lookup_res.is_some())
        {
            return;
        }
        self.phone_lookup_q = phone.clone();
        self.phone_lookup_busy = true;
        self.phone_lookup_res = None;
        self.phone_lookup_err = None;
        self.phone_lookup_seq = self.phone_lookup_seq.wrapping_add(1);
        let seq = self.phone_lookup_seq;
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(280))
                .await;
            let should_run = weak
                .read_with(cx, |this, _| this.phone_lookup_seq == seq)
                .unwrap_or(false);
            if !should_run {
                return;
            }
            let weak_done = weak.clone();
            cx.update(|cx| {
                actions::social::find_user_by_phone(
                    phone,
                    move |outcome, cx| {
                        let _ = weak_done.update(cx, |this, cx| {
                            if this.phone_lookup_seq != seq {
                                return;
                            }
                            this.phone_lookup_busy = false;
                            match outcome {
                                Some(Ok(profile)) => {
                                    this.phone_lookup_res = Some(profile);
                                    this.phone_lookup_err = None;
                                }
                                Some(Err(err)) => {
                                    this.phone_lookup_res = None;
                                    this.phone_lookup_err = Some(err);
                                }
                                None => {
                                    this.phone_lookup_res = None;
                                    this.phone_lookup_err = None;
                                }
                            }
                            cx.notify();
                        });
                    },
                    cx,
                );
            });
        })
        .detach();
    }

    pub(super) fn render_search_results(
        &mut self,
        props: SearchRenderProps<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let q = props.q;
        let scope = props.scope;
        let all = props.all;
        let label_color_map = props.label_color_map;
        let pal = props.pal;
        let lang = props.lang;
        let reg = AppRegistry::get(cx);

        let flags = AntiPeekFlags::from_app(cx);
        let friends = reg.social.read(cx).friends.clone();
        let (
            active_msg_filter,
            recent_ids,
            unlocked_hidden,
            active_id,
            global_hits,
            global_limit,
            pin_query_matches,
            pin_matched_tids,
            threads_loading,
        ) = {
            let conv = reg.conversation.read(cx);
            let pq_ok = is_four_digit_pin(&q) && conv.pin_check_query.trim() == q;
            (
                conv.search_msg_filter,
                conv.recent_searches.clone(),
                conv.unlocked_hidden.clone(),
                conv.active.clone(),
                conv.global_msg_search_hits.clone(),
                conv.global_msg_search_limit.max(20),
                pq_ok,
                if pq_ok {
                    conv.pin_matched_tids.clone()
                } else {
                    HashSet::new()
                },
                conv.loading_threads || all.is_empty(),
            )
        };

        let is_unlocked = |tid: &str| unlocked_hidden.contains(tid);
        let hidden_uids: HashSet<String> = all
            .iter()
            .filter(|th| th.hidden && !is_unlocked(&th.id))
            .map(|th| th.id.clone())
            .collect();

        let mut scroll = div()
            .id("sidebar-search-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .pb(px(14.0));

        if q.is_empty() {
            return self.render_empty_query_search(
                scroll,
                EmptySearchProps {
                    active_msg_filter,
                    recent_ids: &recent_ids,
                    all,
                    hidden_uids: &hidden_uids,
                    unlocked_hidden: &unlocked_hidden,
                    global_hits: &global_hits,
                    global_limit,
                    pal,
                    lang,
                },
                cx,
            );
        }

        let pin_unlock_matches: Vec<&domain::Thread> = if pin_query_matches {
            all.iter()
                .filter(|th| {
                    th.hidden
                        && th.pin_protected
                        && !is_unlocked(&th.id)
                        && pin_matched_tids.contains(&th.id)
                })
                .collect()
        } else {
            Vec::new()
        };

        let q_folded = fold_vi_ascii(&q);
        let mut matched_threads: Vec<&domain::Thread> = if scope != 3 {
            all.iter()
                .filter(|th| matches_thread_query(th, &q, &q_folded))
                .filter(|th| match scope {
                    1 => !th.group,
                    2 => th.group,
                    _ => true,
                })
                .filter(|th| !th.hidden || is_unlocked(&th.id))
                .collect()
        } else {
            Vec::new()
        };
        sort_search_threads(&mut matched_threads);

        let matched_friends: Vec<&domain::FriendItem> =
            if (scope == 0 || scope == 1) && !threads_loading {
                friends
                    .iter()
                    .filter(|f| {
                        matches_friend_query(f, &q, &q_folded)
                            && !matched_threads.iter().any(|th| th.id == f.uid)
                            && !hidden_uids.contains(&f.uid)
                    })
                    .take(10)
                    .collect()
            } else {
                Vec::new()
            };

        let matched_msgs: Vec<&(String, domain::Message)> = if scope == 0 || scope == 3 {
            global_hits
                .iter()
                .filter(|(tid, _)| is_unlocked(tid) || !hidden_uids.contains(tid))
                .collect()
        } else {
            Vec::new()
        };

        let msg_total = matched_msgs.len();
        let msg_shown = global_limit.min(msg_total);
        let has_more_msgs = msg_shown < msg_total;

        let search_loading = reg.conversation.read(cx).global_search_loading;
        let has_phone_section = (scope == 0 || scope == 1)
            && !self.phone_lookup_q.is_empty()
            && (self.phone_lookup_busy
                || self.phone_lookup_res.is_some()
                || self.phone_lookup_err.is_some());
        let nothing = matched_threads.is_empty()
            && matched_friends.is_empty()
            && matched_msgs.is_empty()
            && pin_unlock_matches.is_empty()
            && !has_phone_section
            && !search_loading;

        if has_phone_section {
            let mut phone_sec = div()
                .w_full()
                .px(px(10.0))
                .pt(px(8.0))
                .pb(px(4.0))
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(section_title(
                    t(lang, "Tra cứu số điện thoại", "Phone number lookup"),
                    pal,
                ));
            if self.phone_lookup_busy {
                phone_sec = phone_sec.child(
                    div()
                        .w_full()
                        .px(px(10.0))
                        .py(px(10.0))
                        .rounded(px(Radius::MD))
                        .bg(pal.surface2)
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .text_size(pal.fs(TypeScale::CALLOUT))
                        .text_color(pal.muted)
                        .child(icon(IconKind::Sync, 14.0, pal.accent_fg))
                        .child(t(
                            lang,
                            "Đang tìm tài khoản Zalo…",
                            "Looking up Zalo account…",
                        )),
                );
            } else if let Some(profile) = self.phone_lookup_res.clone() {
                let uid = profile.uid.clone();
                let my_uid = AppRegistry::get(cx)
                    .session
                    .read(cx)
                    .effective_uid()
                    .trim()
                    .to_string();
                let is_self = !my_uid.is_empty() && uid.trim() == my_uid;
                let name = if profile.name.trim().is_empty() {
                    profile.zalo_name.clone()
                } else {
                    profile.name.clone()
                };
                let avatar = profile.avatar.clone();
                let phone_lbl = self.phone_lookup_q.clone();
                let uid_chat = uid.clone();
                let profile_member = domain::GroupMember {
                    uid: uid.clone(),
                    name: name.clone(),
                    avatar: avatar.clone(),
                    ..Default::default()
                };
                phone_sec = phone_sec.child(
                    div()
                        .id("sidebar-phone-lookup-card")
                        .group("prv-phone-lookup")
                        .w_full()
                        .px(px(10.0))
                        .py(px(9.0))
                        .rounded(px(Radius::MD))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            actions::social::open_person_card(profile_member.clone(), cx);
                        })
                        .child(render_avatar_in_group(
                            &avatar,
                            &name,
                            38.0,
                            false,
                            "prv-phone-lookup",
                            pal,
                            cx,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(5.0))
                                        .child(
                                            div()
                                                .text_size(pal.fs(TypeScale::HEADLINE))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(pal.text)
                                                .truncate()
                                                .child(name),
                                        )
                                        .when(is_self, |d| {
                                            d.child(
                                                div()
                                                    .px(px(5.5))
                                                    .py(px(1.0))
                                                    .rounded_full()
                                                    .bg(pal.accent_soft)
                                                    .text_size(pal.fs(10.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(pal.accent_fg)
                                                    .child(t(lang, "Bạn", "You")),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .text_size(pal.fs(TypeScale::CAPTION))
                                        .text_color(pal.muted)
                                        .truncate()
                                        .child(phone_lbl),
                                ),
                        )
                        .when(!is_self, |d| {
                            d.child(
                                div()
                                    .id("sidebar-phone-lookup-chat")
                                    .h(px(28.0))
                                    .px(px(10.0))
                                    .rounded_full()
                                    .bg(pal.accent)
                                    .text_size(pal.fs(TypeScale::CAPTION))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(pal.accent_ink)
                                    .flex()
                                    .items_center()
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(pal.accent2))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        actions::chat::select_thread(uid_chat.clone(), cx);
                                    })
                                    .child(t(lang, "Nhắn tin", "Message")),
                            )
                        }),
                );
            } else if self.phone_lookup_err.is_some() {
                phone_sec = phone_sec.child(
                    div()
                        .w_full()
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(Radius::MD))
                        .bg(pal.surface2)
                        .text_size(pal.fs(TypeScale::CALLOUT))
                        .text_color(pal.muted)
                        .child(t(
                            lang,
                            "Không tìm thấy tài khoản cho số này.",
                            "No Zalo account found for this phone number.",
                        )),
                );
            }
            scroll = scroll.child(phone_sec);
        }

        if !pin_unlock_matches.is_empty() {
            scroll = scroll.child(
                div()
                    .flex_shrink_0()
                    .px(px(12.0))
                    .pt(px(10.0))
                    .pb(px(4.0))
                    .child(section_title(
                        format!(
                            "{} ({})",
                            t(lang, "Hội thoại ẩn", "Hidden conversations"),
                            pin_unlock_matches.len()
                        ),
                        pal,
                    )),
            );

            for th in pin_unlock_matches {
                let tid = th.id.clone();
                let grp = format!("prv-sr-pin-{}", th.id);
                let av = render_avatar_in_group(&th.avatar, &th.name, 40.0, false, &grp, pal, cx);
                let pin_name = mask_flex_text_dots(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(pal.fs(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .truncate()
                        .child(th.name.clone())
                        .into_any_element(),
                    "••••••",
                    flags.hide_names,
                    &grp,
                    13.5,
                    pal.text,
                );
                scroll = scroll.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "sr-pin-{}",
                            th.id
                        ))))
                        .group(SharedString::from(grp))
                        .w_full()
                        .flex_shrink_0()
                        .px(px(12.0))
                        .py(px(9.0))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .bg(pal.amber_alpha(if pal.is_dark { 0.08 } else { 0.07 }))
                        .border_b_1()
                        .border_color(pal.border)
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(pal.amber_alpha(if pal.is_dark { 0.16 } else { 0.14 }))
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            let tid_unlock = tid.clone();
                            AppRegistry::cloned(cx).conversation.update(cx, |c, cx| {
                                c.unlocked_hidden.insert(tid_unlock.clone());
                                cx.notify();
                            });
                            this.close_search(window, cx);
                            actions::chat::select_thread(tid_unlock, cx);
                        }))
                        .child(av)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(3.0))
                                .child(
                                    div()
                                        .w_full()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(6.0))
                                        .child(pin_name)
                                        .child(pill_badge(
                                            t(lang, "Đã ẩn", "Hidden"),
                                            pal.amber_alpha(0.22),
                                            pal.amber,
                                        )),
                                )
                                .child(
                                    div()
                                        .text_size(pal.fs(TypeScale::CAPTION))
                                        .text_color(pal.muted)
                                        .truncate()
                                        .child(t(
                                            lang,
                                            "Đang xem — rời hội thoại là phải nhập mã lại",
                                            "Unlocked temporarily — PIN required again after leaving",
                                        )),
                                ),
                        ),
                );
            }
        }

        if nothing {
            let msg = if lang.is_en() {
                format!("No results found for \"{q}\"")
            } else {
                format!("Không tìm thấy kết quả cho \"{q}\"")
            };
            scroll = scroll.child(centered_note(msg, pal));
            return scroll.into_any_element();
        }

        if !matched_threads.is_empty() {
            scroll = scroll.child(
                div()
                    .flex_shrink_0()
                    .px(px(12.0))
                    .pt(px(10.0))
                    .pb(px(4.0))
                    .child(section_title(
                        format!(
                            "{} ({})",
                            t(lang, "Hội thoại", "Conversations"),
                            matched_threads.len()
                        ),
                        pal,
                    )),
            );
            for th in matched_threads.iter().take(30) {
                let is_active = active_id.as_deref() == Some(th.id.as_str());
                let t_labels = resolve_label_colors(&th.label_ids, label_color_map);
                let row = render_thread_row(
                    ThreadRowProps {
                        thread: th,
                        active: is_active,
                        win_active: props.win_active,
                        label_colors: &t_labels,
                        id_prefix: "sr-th",
                        from_search: true,
                        pal,
                        lang,
                    },
                    cx,
                );
                scroll = scroll.child(row);
            }
        }

        if !matched_friends.is_empty() {
            scroll = scroll.child(
                div()
                    .flex_shrink_0()
                    .px(px(12.0))
                    .pt(px(10.0))
                    .pb(px(4.0))
                    .child(section_title(
                        format!(
                            "{} ({})",
                            t(lang, "Bạn bè", "Friends"),
                            matched_friends.len()
                        ),
                        pal,
                    )),
            );
            for f in matched_friends {
                let uid = f.uid.clone();
                let grp = format!("prv-sr-friend-{}", f.uid);
                let av = render_avatar_in_group(&f.avatar, &f.name, 38.0, f.online, &grp, pal, cx);
                let sub = if f.status.trim().is_empty() {
                    t(lang, "Bạn bè", "Friend").to_string()
                } else {
                    f.status.clone()
                };
                let fname_el = mask_text_dots(
                    div()
                        .w_full()
                        .text_size(pal.fs(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text)
                        .truncate()
                        .child(f.name.clone())
                        .into_any_element(),
                    "••••••",
                    flags.hide_names,
                    &grp,
                    13.5,
                    pal.text,
                );
                let sub_el = mask_text_dots(
                    div()
                        .w_full()
                        .text_size(pal.fs(12.0))
                        .text_color(pal.muted)
                        .truncate()
                        .child(sub)
                        .into_any_element(),
                    "••••••",
                    flags.hide_preview,
                    &grp,
                    12.0,
                    pal.muted,
                );
                scroll = scroll.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "sr-friend-{}",
                            f.uid
                        ))))
                        .group(SharedString::from(grp))
                        .w_full()
                        .flex_shrink_0()
                        .px(px(12.0))
                        .py(px(8.0))
                        .flex()
                        .items_center()
                        .gap(px(10.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface2))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            let uid_open = uid.clone();
                            let can_open = {
                                let conv = AppRegistry::get(cx).conversation.read(cx);
                                !conv.threads.is_empty()
                                    && !conv.loading_threads
                                    && conv.is_thread_unlocked(&uid_open)
                            };
                            if !can_open {
                                return;
                            }
                            AppRegistry::cloned(cx).conversation.update(cx, |c, _| {
                                push_recent_search(c, uid_open.clone());
                            });
                            this.close_search(window, cx);
                            actions::chat::open_direct_chat(uid_open, cx);
                        }))
                        .child(av)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(fname_el)
                                .child(sub_el),
                        ),
                );
            }
        }

        if scope == 0 || scope == 3 {
            if search_loading && matched_msgs.is_empty() {
                scroll = scroll.child(
                    div()
                        .flex_shrink_0()
                        .px(px(12.0))
                        .pt(px(10.0))
                        .pb(px(4.0))
                        .child(section_title(
                            t(lang, "Đang tìm tin nhắn…", "Searching messages…"),
                            pal,
                        )),
                );
            } else if !matched_msgs.is_empty() {
                scroll = scroll.child(
                    div()
                        .flex_shrink_0()
                        .px(px(12.0))
                        .pt(px(10.0))
                        .pb(px(4.0))
                        .child(section_title(
                            format!("{} ({msg_total})", t(lang, "Tin nhắn", "Messages")),
                            pal,
                        )),
                );
                for (i, (tid, msg)) in matched_msgs.iter().take(msg_shown).enumerate() {
                    scroll = scroll.child(self.render_msg_search_hit_row(
                        HitRowProps {
                            idx: i,
                            tid,
                            msg,
                            all,
                            include_reacts: false,
                            pal,
                            lang,
                        },
                        cx,
                    ));
                }
                if has_more_msgs {
                    let remain = msg_total - msg_shown;
                    scroll = scroll.child(
                        self.render_load_more_hits_btn(msg_shown, msg_total, remain, pal, lang),
                    );
                }
            }
        }

        scroll.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_thread_matches_english_and_vietnamese_aliases_accent_insensitively() {
        let cloud = domain::Thread {
            id: "cloud-1".into(),
            name: domain::DEFAULT_MY_DOCUMENTS_NAME.into(),
            cloud: true,
            ..Default::default()
        };
        for query in [
            "my documents",
            "My Documents",
            "tai lieu cua toi",
            "cloud cua toi",
            "Cloud của tôi",
            "my cloud",
            "truyen file",
            "Truyền File",
        ] {
            let ql = query.to_lowercase();
            let qf = fold_vi_ascii(&ql);
            assert!(
                matches_thread_query(&cloud, &ql, &qf),
                "cloud should match query {query:?}"
            );
        }

        let friend = domain::Thread {
            id: "u1".into(),
            name: "Nguyễn Văn Đức".into(),
            cloud: false,
            ..Default::default()
        };
        assert!(matches_thread_query(
            &friend,
            "nguyen van duc",
            &fold_vi_ascii("nguyen van duc")
        ));
        assert!(!matches_thread_query(
            &friend,
            "my documents",
            &fold_vi_ascii("my documents")
        ));
    }

    #[test]
    fn extract_lookup_phone_handles_vietnamese_and_international_inputs() {
        assert_eq!(
            extract_lookup_phone("0912 345 678"),
            Some("0912345678".to_string())
        );
        assert_eq!(
            extract_lookup_phone("+84 912-345-678"),
            Some("+84912345678".to_string())
        );
        assert_eq!(
            extract_lookup_phone("84912345678"),
            Some("84912345678".to_string())
        );
        assert_eq!(extract_lookup_phone("12345"), None);
        assert_eq!(extract_lookup_phone("0912abc678"), None);
        assert_eq!(extract_lookup_phone("Nguyen Van A"), None);
    }

    #[test]
    fn search_priority_sorts_people_and_groups_by_recency_then_cloud_then_oa() {
        let oa_recent = domain::Thread {
            id: "oa-1".into(),
            name: "Zalo Pay".into(),
            oa: true,
            last_ts: 9_000,
            ..Default::default()
        };
        let cloud = domain::Thread {
            id: "cloud-1".into(),
            name: domain::DEFAULT_MY_DOCUMENTS_NAME.into(),
            cloud: true,
            last_ts: 8_000,
            ..Default::default()
        };
        let person_old = domain::Thread {
            id: "u-old".into(),
            name: "An".into(),
            last_ts: 1_000,
            ..Default::default()
        };
        let group_new = domain::Thread {
            id: "g-new".into(),
            name: "Team Alpha".into(),
            group: true,
            last_ts: 5_000,
            ..Default::default()
        };
        let person_mid = domain::Thread {
            id: "u-mid".into(),
            name: "Binh".into(),
            last_ts: 3_000,
            ..Default::default()
        };
        let mut threads = vec![&oa_recent, &cloud, &person_old, &group_new, &person_mid];
        sort_search_threads(&mut threads);
        let ids: Vec<&str> = threads.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["g-new", "u-mid", "u-old", "cloud-1", "oa-1"]);
    }
}
