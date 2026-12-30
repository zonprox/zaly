//! Apple-HIG avatar account switcher popover menu opened from `rail-me`.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ElementId, FontWeight, Global, MouseButton, SharedString, Window, div, px,
};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zalo_domain::model::auth::{AccountProfileSummary, MAX_MULTI_ACCOUNTS};
use zaly_state::{AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::avatar::render_avatar_in_group;
use crate::design::primitives::popover::{MenuItemOpts, menu_divider, menu_item, popover_surface};
use crate::design::theme::palette_from_app;
use crate::design::tokens::{Radius, TypeScale};

#[derive(Default)]
pub(super) struct RailAccountMenuState {
    pub open: bool,
}

impl Global for RailAccountMenuState {}

pub(super) fn is_account_menu_open(cx: &App) -> bool {
    cx.try_global::<RailAccountMenuState>()
        .is_some_and(|s| s.open)
}

pub(super) fn set_account_menu_open(open: bool, cx: &mut App) {
    if cx.try_global::<RailAccountMenuState>().is_none() {
        cx.set_global(RailAccountMenuState::default());
    }
    cx.global_mut::<RailAccountMenuState>().open = open;
}

pub(super) fn toggle_account_menu(cx: &mut App) {
    let next = !is_account_menu_open(cx);
    set_account_menu_open(next, cx);
    AppRegistry::cloned(cx).overlay.update(cx, |o, cx| {
        o.close_popovers();
        cx.notify();
    });
}

pub(super) fn close_account_menu(cx: &mut App) -> bool {
    if is_account_menu_open(cx) {
        set_account_menu_open(false, cx);
        AppRegistry::cloned(cx).overlay.update(cx, |_, cx| {
            cx.notify();
        });
        true
    } else {
        false
    }
}

pub(super) fn reset_account_menu_global(cx: &mut App) {
    if cx.try_global::<RailAccountMenuState>().is_some() {
        *cx.global_mut::<RailAccountMenuState>() = RailAccountMenuState::default();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct AccountMenuRowData {
    pub uid: String,
    pub label: String,
    pub avatar: String,
    pub is_current: bool,
}

pub(super) fn build_account_menu_rows(
    accounts: &[AccountProfileSummary],
    current_uid: &str,
    fallback_name: &str,
    fallback_avatar: &str,
) -> Vec<AccountMenuRowData> {
    let cur = current_uid.trim();
    let mut rows: Vec<AccountMenuRowData> = accounts
        .iter()
        .take(MAX_MULTI_ACCOUNTS)
        .map(|a| {
            let is_current = !cur.is_empty() && a.uid.trim() == cur;
            let raw_name = a.display_name.trim();
            let label = if !raw_name.is_empty() {
                raw_name.to_string()
            } else if is_current && !fallback_name.trim().is_empty() {
                fallback_name.trim().to_string()
            } else {
                a.uid.clone()
            };
            let avatar = if !a.avatar.trim().is_empty() {
                a.avatar.clone()
            } else if is_current {
                fallback_avatar.to_string()
            } else {
                String::new()
            };
            AccountMenuRowData {
                uid: a.uid.clone(),
                label,
                avatar,
                is_current,
            }
        })
        .collect();
    if rows.is_empty() && !cur.is_empty() {
        let label = if !fallback_name.trim().is_empty() {
            fallback_name.trim().to_string()
        } else {
            cur.to_string()
        };
        rows.push(AccountMenuRowData {
            uid: cur.to_string(),
            label,
            avatar: fallback_avatar.to_string(),
            is_current: true,
        });
    }
    rows
}

pub(super) fn add_account_label(count: usize, lang: Lang) -> String {
    let capped = count.min(MAX_MULTI_ACCOUNTS);
    if lang.is_en() {
        format!("Add account ({capped}/{MAX_MULTI_ACCOUNTS})")
    } else {
        format!("Thêm tài khoản ({capped}/{MAX_MULTI_ACCOUNTS})")
    }
}

pub(super) fn render_account_menu_overlay(
    _window: &mut Window,
    cx: &mut App,
) -> Option<AnyElement> {
    if !is_account_menu_open(cx) {
        return None;
    }
    let reg = AppRegistry::cloned(cx);
    let (lang, pal, my_uid, me_name, me_avatar, app_lock_configured, compact_layout) = {
        let sess = reg.session.read(cx);
        if !sess.logged_in || sess.app_locked {
            return None;
        }
        let s = reg.settings.read(cx);
        let av = if sess.me.avatar.is_empty() {
            sess.qr_avatar.clone()
        } else {
            sess.me.avatar.clone()
        };
        (
            s.lang(),
            palette_from_app(cx),
            sess.effective_uid().trim().to_string(),
            sess.me.name.trim().to_string(),
            av,
            sess.app_lock_configured,
            reg.overlay.read(cx).compact_layout,
        )
    };

    let registered = reg.cached_registered_accounts(cx);
    let rows = build_account_menu_rows(&registered, &my_uid, &me_name, &me_avatar);
    let acct_count = rows.len().max(registered.len()).min(MAX_MULTI_ACCOUNTS);
    let can_add = acct_count < MAX_MULTI_ACCOUNTS && reg.cached_can_add_account(cx);

    let display_name = if me_name.is_empty() {
        "Zaly".to_string()
    } else {
        me_name.clone()
    };

    let header = div()
        .group("prv-rail-acct-head")
        .w_full()
        .px(px(8.0))
        .py(px(6.0))
        .flex()
        .items_center()
        .gap(px(10.0))
        .child(render_avatar_in_group(
            &me_avatar,
            &display_name,
            34.0,
            false,
            "prv-rail-acct-head",
            pal,
            cx,
        ))
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(1.0))
                .child(
                    div()
                        .text_size(pal.fs(TypeScale::HEADLINE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .truncate()
                        .child(display_name),
                )
                .when(!my_uid.is_empty(), |d| {
                    d.child(
                        div()
                            .text_size(pal.fs(TypeScale::MICRO))
                            .text_color(pal.muted)
                            .truncate()
                            .child(format!("ID: {my_uid}")),
                    )
                }),
        );

    let uid_prof = my_uid.clone();
    let name_prof = me_name;
    let av_prof = me_avatar;
    let mut pop = popover_surface(256.0, pal)
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(header)
        .child(menu_item(
            "rail-acct-view-profile",
            t(lang, "Xem hồ sơ", "View Profile"),
            MenuItemOpts {
                icon: Some(IconKind::ContactCard),
                ..Default::default()
            },
            pal,
            move |_, cx| {
                close_account_menu(cx);
                actions::social::open_person_card(
                    domain::GroupMember {
                        uid: uid_prof.clone(),
                        name: name_prof.clone(),
                        avatar: av_prof.clone(),
                        ..Default::default()
                    },
                    cx,
                );
            },
        ));

    if app_lock_configured {
        pop = pop.child(menu_item(
            "rail-acct-lock-app",
            t(lang, "Khoá ứng dụng", "Lock App"),
            MenuItemOpts {
                icon: Some(IconKind::Lock),
                shortcut: Some(if cfg!(target_os = "macos") {
                    "⌘L"
                } else {
                    "Ctrl+L"
                }),
                ..Default::default()
            },
            pal,
            move |_, cx| {
                close_account_menu(cx);
                actions::privacy::lock_app_now(cx);
            },
        ));
    }

    if !rows.is_empty() {
        pop = pop.child(menu_divider(pal)).child(
            div()
                .px(px(8.0))
                .py(px(2.0))
                .text_size(pal.fs(TypeScale::MICRO))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.muted)
                .child(t(lang, "Tài khoản", "Accounts")),
        );
        for (idx, row) in rows.into_iter().enumerate() {
            let switch_uid = row.uid.clone();
            let grp = SharedString::from(format!("prv-rail-acct-row-{idx}"));
            let is_cur = row.is_current;
            pop =
                pop.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "rail-acct-switch-{idx}"
                        ))))
                        .group(grp.clone())
                        .w_full()
                        .min_h(px(32.0))
                        .py(px(4.0))
                        .px(px(8.0))
                        .rounded(px(Radius::MENU_ITEM))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .text_size(pal.fs(TypeScale::BODY))
                        .text_color(pal.text)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.accent).text_color(pal.accent_ink))
                        .active(move |s| s.bg(pal.accent).text_color(pal.accent_ink).opacity(0.86))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            close_account_menu(cx);
                            AppRegistry::cloned(cx).switch_to_account(&switch_uid, cx);
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(div().relative().flex_shrink_0().child(
                                    render_avatar_in_group(
                                        &row.avatar,
                                        &row.label,
                                        22.0,
                                        false,
                                        grp.as_ref(),
                                        pal,
                                        cx,
                                    ),
                                ))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.0))
                                        .font_weight(if is_cur {
                                            FontWeight::SEMIBOLD
                                        } else {
                                            FontWeight::NORMAL
                                        })
                                        .truncate()
                                        .child(row.label),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .flex_shrink_0()
                                .when(is_cur, |d| {
                                    d.child(div().size(px(6.0)).rounded_full().bg(pal.green))
                                        .child(icon(IconKind::Check, 13.0, pal.accent_fg))
                                }),
                        ),
                );
        }
    }

    let add_lbl = add_account_label(acct_count, lang);
    if can_add {
        pop = pop.child(menu_item(
            "rail-acct-add",
            add_lbl,
            MenuItemOpts {
                icon: Some(IconKind::Plus),
                ..Default::default()
            },
            pal,
            move |_, cx| {
                close_account_menu(cx);
                AppRegistry::cloned(cx).add_account(cx);
            },
        ));
    } else {
        pop = pop.child(
            div()
                .id("rail-acct-add-disabled")
                .w_full()
                .min_h(px(28.0))
                .py(px(4.0))
                .px(px(8.0))
                .rounded(px(Radius::MENU_ITEM))
                .flex()
                .items_center()
                .gap(px(8.0))
                .text_size(pal.fs(TypeScale::BODY))
                .text_color(pal.muted)
                .opacity(0.5)
                .cursor_default()
                .child(icon(IconKind::Plus, 14.0, pal.muted))
                .child(div().truncate().child(add_lbl)),
        );
    }

    pop = pop.child(menu_divider(pal)).child(menu_item(
        "rail-acct-sign-out",
        t(lang, "Đăng xuất tài khoản này", "Sign out this account"),
        MenuItemOpts {
            icon: Some(IconKind::Logout),
            danger: true,
            ..Default::default()
        },
        pal,
        move |_, cx| {
            close_account_menu(cx);
            AppRegistry::cloned(cx).sign_out_current_account(cx);
        },
    ));

    let left_x = if compact_layout { 66.0 } else { 70.0 };
    let top_y = 40.0;

    Some(
        div()
            .id("rail-acct-menu-backdrop")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .occlude()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
                close_account_menu(cx);
            })
            .on_mouse_down(MouseButton::Right, |_, _, cx| {
                cx.stop_propagation();
                close_account_menu(cx);
            })
            .child(div().absolute().left(px(left_x)).top(px(top_y)).child(pop))
            .into_any_element(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_menu_rows_cap_at_three_and_mark_current_account() {
        let accounts = vec![
            AccountProfileSummary {
                uid: "100".into(),
                display_name: "Alice".into(),
                avatar: "https://cdn/a.jpg".into(),
                ..Default::default()
            },
            AccountProfileSummary {
                uid: "200".into(),
                display_name: String::new(),
                avatar: String::new(),
                ..Default::default()
            },
            AccountProfileSummary {
                uid: "300".into(),
                display_name: "Charlie".into(),
                ..Default::default()
            },
            AccountProfileSummary {
                uid: "400".into(),
                display_name: "Extra".into(),
                ..Default::default()
            },
        ];

        let rows = build_account_menu_rows(&accounts, "200", "Bob", "https://cdn/b.jpg");
        assert_eq!(rows.len(), MAX_MULTI_ACCOUNTS);
        assert_eq!(rows[0].label, "Alice");
        assert!(!rows[0].is_current);
        assert_eq!(rows[1].label, "Bob");
        assert_eq!(rows[1].avatar, "https://cdn/b.jpg");
        assert!(rows[1].is_current);
        assert_eq!(rows[2].label, "Charlie");
        assert!(!rows[2].is_current);
    }

    #[test]
    fn account_menu_rows_falls_back_to_current_session_when_registry_empty() {
        let rows = build_account_menu_rows(&[], "999", "Solo", "https://cdn/s.jpg");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].uid, "999");
        assert_eq!(rows[0].label, "Solo");
        assert!(rows[0].is_current);
    }

    #[test]
    fn add_account_label_formats_count_in_vi_and_en() {
        assert_eq!(add_account_label(1, Lang::En), "Add account (1/3)");
        assert_eq!(add_account_label(3, Lang::En), "Add account (3/3)");
        assert_eq!(add_account_label(5, Lang::Vi), "Thêm tài khoản (3/3)");
    }
}
