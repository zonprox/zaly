//! Settings and Members subviews for `GroupCard`.

use std::collections::HashMap;
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, FontWeight, Global, MouseButton, SharedString, UniformListScrollHandle,
    Window, div, px, uniform_list,
};
use gpui_component::scroll::Scrollbar;
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zaly_state::{ActiveModal, AppRegistry, actions};

use crate::design::format::looks_unresolved_uid_name;
use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar_in_group;
use crate::design::primitives::badge::pill_badge;
use crate::design::primitives::checkbox::render_checkbox;
use crate::design::primitives::modal_frame::action_btn;
use crate::design::primitives::privacy::{AntiPeekFlags, mask_flex_text_dots};
use crate::design::primitives::switch::render_toggle_switch;
use crate::design::tokens::Radius;

use super::group_card::{GroupCardCtx, close_group_popup, set_group_popup_view};
use super::sorted_members;

const MEMBER_PAGE_SIZE: usize = 50;

#[derive(Default)]
struct MemberListPagerGlobal {
    session_gen: u64,
    gid: String,
    visible_limit: usize,
    scroll_handle: UniformListScrollHandle,
    hydrated_gid: String,
}

impl Global for MemberListPagerGlobal {}

/// Pure pagination step helper: advances `visible_limit` by `page_size` when
/// scrolling within 8 rows of the current hydrated window end.
pub fn next_member_page_limit(
    cur_limit: usize,
    total: usize,
    range_end: usize,
    page_size: usize,
) -> usize {
    if total == 0 || page_size == 0 {
        return 0;
    }
    let base = cur_limit.max(page_size).min(total);
    if base < total && range_end.saturating_add(8) >= base {
        base.saturating_add(page_size).min(total)
    } else {
        base
    }
}

pub(super) fn render_settings_subview(ctx: &GroupCardCtx) -> AnyElement {
    let pal = ctx.pal;
    let lang = ctx.lang;
    let gid = &ctx.gid;
    let gs = if ctx.group_matched {
        ctx.group.settings.clone()
    } else {
        domain::GroupSettings::default()
    };

    let head = div()
        .w_full()
        .px(px(14.0))
        .py(px(12.0))
        .border_b_1()
        .border_color(pal.border)
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .id("gc-set-back")
                .flex()
                .items_center()
                .gap(px(6.0))
                .px(px(6.0))
                .py(px(4.0))
                .rounded(px(Radius::SM))
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_click(move |_, _, cx| {
                    set_group_popup_view(false, false, cx);
                })
                .child(icon(IconKind::ChevronLeft, 15.0, pal.text2))
                .child(
                    div()
                        .text_size(pal.fs(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .child(t(lang, "Quản lý nhóm", "Group settings")),
                ),
        )
        .child(
            div()
                .id("gc-set-close")
                .size(px(28.0))
                .rounded(px(Radius::SM))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_click(move |_, _, cx| close_group_popup(cx))
                .child(icon(IconKind::Close, 15.0, pal.muted)),
        );

    let mut list = div()
        .id("gc-set-scroll")
        .max_h(px(460.0))
        .overflow_y_scroll()
        .p(px(16.0))
        .flex()
        .flex_col()
        .gap(px(10.0));

    if !ctx.is_admin {
        list = list.child(
            div()
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(Radius::SM))
                .bg(pal.accent_soft)
                .flex()
                .items_center()
                .gap(px(8.0))
                .child(icon(IconKind::Info, 14.0, pal.accent_fg))
                .child(
                    div()
                        .text_size(pal.fs(12.0))
                        .text_color(pal.accent_fg)
                        .child(t(
                            lang,
                            "Chỉ trưởng/phó nhóm mới có thể thay đổi cài đặt nhóm",
                            "Only group owner/admins can change group settings",
                        )),
                ),
        );
    }

    list = list.child(
        div()
            .text_size(pal.fs(12.0))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(pal.muted)
            .child(t(
                lang,
                "Cho phép các thành viên trong nhóm:",
                "Allow group members to:",
            )),
    );

    for (idx, (vi, en, checked)) in [
        (
            "Thay đổi tên & ảnh đại diện của nhóm",
            "Change group name & avatar",
            !gs.block_name,
        ),
        (
            "Ghim tin nhắn, ghi chú, bình chọn",
            "Pin messages, notes & polls",
            !gs.set_topic_only,
        ),
        (
            "Tạo mới ghi chú, nhắc hẹn",
            "Create notes & reminders",
            !gs.lock_create_post,
        ),
        ("Tạo mới bình chọn", "Create polls", !gs.lock_create_poll),
        ("Gửi tin nhắn", "Send messages", !gs.lock_send_msg),
    ]
    .iter()
    .enumerate()
    {
        let gid_u = gid.clone();
        let cur_s = gs.clone();
        list = list.child(
            div()
                .id(SharedString::from(format!("gc-chk-{idx}")))
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface2)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .when(ctx.is_admin, |el| {
                    el.cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            let mut next = cur_s.clone();
                            match idx {
                                0 => next.block_name = !cur_s.block_name,
                                1 => next.set_topic_only = !cur_s.set_topic_only,
                                2 => next.lock_create_post = !cur_s.lock_create_post,
                                3 => next.lock_create_poll = !cur_s.lock_create_poll,
                                4 => next.lock_send_msg = !cur_s.lock_send_msg,
                                _ => {}
                            }
                            actions::group::update_group_settings_now(gid_u.clone(), next, cx);
                        })
                })
                .child(
                    div()
                        .flex_1()
                        .text_size(pal.fs(12.0))
                        .text_color(pal.text)
                        .child(t(lang, vi, en)),
                )
                .child(render_checkbox(*checked, ctx.is_admin, pal)),
        );
    }

    list = list.child(div().w_full().h(px(1.0)).bg(pal.border));

    for (idx, (vi, en, on)) in [
        (
            "Chế độ phê duyệt thành viên mới",
            "Membership approval",
            gs.join_appr,
        ),
        (
            "Đánh dấu tin nhắn từ trưởng/phó nhóm",
            "Highlight messages from owner/admins",
            gs.sign_admin_msg,
        ),
        (
            "Cho phép thành viên mới đọc tin gần nhất",
            "Allow new members to read recent messages",
            gs.enable_msg_history,
        ),
        (
            "Cho phép dùng link tham gia nhóm",
            "Allow joining via invite link",
            gs.enable_link,
        ),
    ]
    .iter()
    .enumerate()
    {
        let gid_u = gid.clone();
        let cur_s = gs.clone();
        list = list.child(
            div()
                .id(SharedString::from(format!("gc-sw-{idx}")))
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface2)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.0))
                .when(ctx.is_admin, |el| {
                    el.cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            if idx == 3 {
                                actions::group::toggle_group_link_now(
                                    gid_u.clone(),
                                    !cur_s.enable_link,
                                    cx,
                                );
                            } else {
                                let mut next = cur_s.clone();
                                match idx {
                                    0 => next.join_appr = !cur_s.join_appr,
                                    1 => next.sign_admin_msg = !cur_s.sign_admin_msg,
                                    2 => next.enable_msg_history = !cur_s.enable_msg_history,
                                    _ => {}
                                }
                                actions::group::update_group_settings_now(gid_u.clone(), next, cx);
                            }
                        })
                })
                .child(
                    div()
                        .flex_1()
                        .text_size(pal.fs(12.0))
                        .text_color(pal.text)
                        .child(t(lang, vi, en)),
                )
                .child(render_toggle_switch(*on, ctx.is_admin, pal)),
        );
    }

    if ctx.is_leader {
        let gid_dis = gid.clone();
        let nm_dis = ctx.gname.clone();
        list = list
            .child(div().w_full().h(px(1.0)).bg(pal.border))
            .child(action_btn(
                "gc-set-disband",
                t(lang, "Giải tán nhóm", "Disband Group"),
                false,
                true,
                pal,
                move |_, cx| {
                    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
                        o.open_modal(ActiveModal::ConfirmThreadAction {
                            tid: gid_dis.clone(),
                            kind: "disperse".to_string(),
                            label: nm_dis.clone(),
                        });
                        cx.notify();
                    });
                },
            ));
    }

    div()
        .flex()
        .flex_col()
        .child(head)
        .child(list)
        .into_any_element()
}

pub(super) fn render_members_subview(
    ctx: &GroupCardCtx,
    reg: &AppRegistry,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let pal = ctx.pal;
    let lang = ctx.lang;
    let total = ctx.total;
    let members = if ctx.group_matched {
        sorted_members(reg, &ctx.group)
    } else {
        Vec::new()
    };

    let head = div()
        .w_full()
        .px(px(14.0))
        .py(px(12.0))
        .border_b_1()
        .border_color(pal.border)
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .id("gc-mem-back")
                .flex()
                .items_center()
                .gap(px(6.0))
                .px(px(6.0))
                .py(px(4.0))
                .rounded(px(Radius::SM))
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_click(move |_, _, cx| set_group_popup_view(false, false, cx))
                .child(icon(IconKind::ChevronLeft, 15.0, pal.text2))
                .child(
                    div()
                        .text_size(pal.fs(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .child(format!("{} ({total})", t(lang, "Thành viên", "Members"))),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .id("gc-mem-invite")
                        .size(px(28.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.accent_soft)
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            let reg = AppRegistry::cloned(cx);
                            if reg.social.read(cx).friends.is_empty() {
                                actions::social::load_contacts_now(cx);
                            }
                            reg.overlay.update(cx, |o, cx| {
                                o.open_modal(ActiveModal::InviteGroup);
                                cx.notify();
                            });
                        })
                        .child(icon(IconKind::UserPlus, 14.0, pal.accent_fg)),
                )
                .child(
                    div()
                        .id("gc-mem-close")
                        .size(px(28.0))
                        .rounded(px(Radius::SM))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| close_group_popup(cx))
                        .child(icon(IconKind::Close, 15.0, pal.muted)),
                ),
        );

    let vp_m = window.viewport_size();
    let mem_max_h = (f32::from(vp_m.height) - 130.0).max(200.0);
    let session_gen = reg.session.read(cx).session_gen;
    let aliases: Arc<HashMap<String, String>> = Arc::new(reg.social.read(cx).aliases.clone());

    let (visible_limit, scroll_handle, should_hydrate) = {
        let g = cx.default_global::<MemberListPagerGlobal>();
        if g.session_gen != session_gen || g.gid != ctx.gid {
            g.session_gen = session_gen;
            g.gid = ctx.gid.clone();
            g.visible_limit = MEMBER_PAGE_SIZE;
            g.scroll_handle = UniformListScrollHandle::new();
            g.hydrated_gid.clear();
        }
        let need_hyd = members.is_empty() && g.hydrated_gid != ctx.gid;
        if need_hyd {
            g.hydrated_gid = ctx.gid.clone();
        }
        (
            g.visible_limit.max(MEMBER_PAGE_SIZE),
            g.scroll_handle.clone(),
            need_hyd,
        )
    };
    if should_hydrate {
        cx.defer(|cx| {
            actions::chat_search::load_info_coalesced(cx);
        });
    }

    let mut mlist = div()
        .id("gc-mem-scroll")
        .p(px(14.0))
        .flex()
        .flex_col()
        .gap(px(8.0));

    if members.is_empty() {
        mlist = mlist.child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(
            if total > 0 && ctx.group_matched {
                t(
                    lang,
                    "Nhóm cộng đồng này đang ẩn danh sách thành viên.",
                    "This community hides its full member list.",
                )
            } else {
                t(lang, "Đang tải danh sách thành viên…", "Loading members…")
            },
        ));
    } else {
        if total > members.len() as i64 {
            mlist = mlist.child(
                div()
                    .px(px(10.0))
                    .py(px(7.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .text_size(pal.fs(12.0))
                    .text_color(pal.muted)
                    .child(icon(IconKind::Info, 13.0, pal.accent_fg))
                    .child(if lang.is_en() {
                        format!(
                            "Showing {} visible admins/members of {total} total",
                            members.len()
                        )
                    } else {
                        format!(
                            "Hiển thị {} quản trị viên / thành viên công khai trên tổng {total}",
                            members.len()
                        )
                    }),
            );
        }

        let total_loaded = members.len();
        let visible_count = total_loaded.min(visible_limit);
        let list_h = ((visible_count as f32) * 52.0).clamp(120.0, (mem_max_h - 68.0).max(160.0));
        let flags = AntiPeekFlags::from_app(cx);
        let members_arc = Arc::new(members);
        let creator_id = ctx.group.creator_id.clone();
        let admin_ids = ctx.group.admin_ids.clone();
        let is_admin_ctx = ctx.is_admin;
        let my_uid_ctx = ctx.my_uid.clone();
        let gid_ctx = ctx.gid.clone();
        let gid_page = ctx.gid.clone();

        let vlist = uniform_list(
            "gc-mem-uniform-list",
            visible_count,
            move |range, _window, cx| {
                let next_limit = next_member_page_limit(
                    visible_count,
                    total_loaded,
                    range.end,
                    MEMBER_PAGE_SIZE,
                );
                if next_limit > visible_count {
                    let gid_p = gid_page.clone();
                    cx.defer(move |cx| {
                        let updated = if cx.has_global::<MemberListPagerGlobal>() {
                            let g = cx.global_mut::<MemberListPagerGlobal>();
                            if g.gid == gid_p && g.visible_limit < next_limit {
                                g.visible_limit = next_limit;
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if updated {
                            AppRegistry::cloned(cx)
                                .overlay
                                .update(cx, |_, cx| cx.notify());
                        }
                    });
                }

                let mut rows = Vec::with_capacity(range.len());
                for mi in range {
                    let mem = &members_arc[mi];
                    let is_owner_m = !creator_id.is_empty() && mem.uid == creator_id;
                    let is_adm_m = mem.admin || admin_ids.iter().any(|id| id == &mem.uid);
                    let can_kick = is_admin_ctx
                        && !mem.uid.is_empty()
                        && mem.uid != my_uid_ctx
                        && !is_owner_m
                        && !is_adm_m;

                    let alias_opt = aliases
                        .get(&mem.uid)
                        .or_else(|| {
                            (!mem.global.is_empty())
                                .then(|| aliases.get(&mem.global))
                                .flatten()
                        })
                        .map(|s| s.trim())
                        .filter(|s| !s.is_empty());
                    let display_name = if let Some(al) = alias_opt {
                        al.to_string()
                    } else if !looks_unresolved_uid_name(&mem.name, &mem.uid) {
                        mem.name.clone()
                    } else {
                        t(lang, "Thành viên Zalo", "Zalo Member").to_string()
                    };
                    let mut mem_c = mem.clone();
                    if looks_unresolved_uid_name(&mem_c.name, &mem_c.uid) || alias_opt.is_some() {
                        mem_c.name = display_name.clone();
                    }
                    let gid_k = gid_ctx.clone();
                    let muid_k = mem.uid.clone();
                    let mname_k = display_name.clone();

                    let mut row = div()
                        .id(SharedString::from(format!("gc-mfull-{mi}")))
                        .w_full()
                        .h(px(46.0))
                        .px(px(9.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .flex()
                        .items_center()
                        .gap(px(9.0))
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            actions::social::open_person_card(mem_c.clone(), cx);
                        })
                        .child(render_avatar_in_group(
                            &mem.avatar,
                            &display_name,
                            32.0,
                            false,
                            "prv-group-card",
                            pal,
                            cx,
                        ))
                        .child(mask_flex_text_dots(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(pal.fs(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text)
                                .truncate()
                                .child(display_name)
                                .into_any_element(),
                            "••••••",
                            flags.hide_names,
                            "prv-group-card",
                            13.0,
                            pal.text,
                        ));

                    if is_owner_m {
                        row = row.child(pill_badge(
                            t(lang, "Trưởng nhóm", "Owner"),
                            pal.accent_soft,
                            pal.accent_fg,
                        ));
                    } else if is_adm_m {
                        row = row.child(pill_badge(
                            t(lang, "Phó nhóm", "Admin"),
                            pal.accent_soft,
                            pal.accent_fg,
                        ));
                    }
                    if can_kick {
                        row = row.child(
                            div()
                                .id(SharedString::from(format!("gc-mkick-{mi}")))
                                .size(px(24.0))
                                .rounded(px(Radius::MENU_ITEM))
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(|s| s.bg(pal.danger_alpha(0.18)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    actions::group::group_kick_member_now(
                                        gid_k.clone(),
                                        muid_k.clone(),
                                        mname_k.clone(),
                                        cx,
                                    );
                                })
                                .child(icon(IconKind::Close, 12.0, pal.danger_fg)),
                        );
                    }
                    rows.push(
                        div()
                            .w_full()
                            .h(px(52.0))
                            .pb(px(6.0))
                            .child(row)
                            .into_any_element(),
                    );
                }
                rows
            },
        )
        .track_scroll(&scroll_handle)
        .w_full()
        .h_full();

        mlist = mlist.child(
            div()
                .relative()
                .w_full()
                .h(px(list_h))
                .child(vlist)
                .child(Scrollbar::vertical(&scroll_handle)),
        );

        if visible_count < total_loaded {
            let gid_more = ctx.gid.clone();
            let next_batch = visible_count
                .saturating_add(MEMBER_PAGE_SIZE)
                .min(total_loaded);
            mlist = mlist.child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pt(px(2.0))
                    .child(
                        div()
                            .text_size(pal.fs(11.0))
                            .text_color(pal.muted)
                            .child(format!("{visible_count} / {total_loaded}")),
                    )
                    .child(
                        div()
                            .id("gc-mem-load-more")
                            .px(px(10.0))
                            .py(px(4.0))
                            .rounded(px(Radius::MENU_ITEM))
                            .bg(pal.surface2)
                            .border_1()
                            .border_color(pal.border)
                            .text_size(pal.fs(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.accent_fg)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                if cx.has_global::<MemberListPagerGlobal>() {
                                    let g = cx.global_mut::<MemberListPagerGlobal>();
                                    if g.gid == gid_more {
                                        g.visible_limit = next_batch;
                                    }
                                }
                                AppRegistry::cloned(cx)
                                    .overlay
                                    .update(cx, |_, cx| cx.notify());
                            })
                            .child(t(lang, "Tải thêm", "Load more")),
                    ),
            );
        }
    }

    div()
        .flex()
        .flex_col()
        .child(head)
        .child(mlist)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{MEMBER_PAGE_SIZE, next_member_page_limit};

    #[test]
    fn next_member_page_limit_hydrates_lazily_near_window_end() {
        assert_eq!(next_member_page_limit(50, 180, 10, MEMBER_PAGE_SIZE), 50);
        assert_eq!(next_member_page_limit(50, 180, 42, MEMBER_PAGE_SIZE), 100);
        assert_eq!(next_member_page_limit(150, 180, 145, MEMBER_PAGE_SIZE), 180);
        assert_eq!(next_member_page_limit(50, 20, 20, MEMBER_PAGE_SIZE), 20);
        assert_eq!(next_member_page_limit(0, 0, 0, MEMBER_PAGE_SIZE), 0);
    }
}
