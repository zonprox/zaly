//! Sticker Store catalog view with Downloaded / Free / Paid grouping and pagination.

use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, FontWeight, SharedString, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::icons::{IconKind, icon};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::helpers::{STORE_PAGE_STEP, pack_thumb_src, render_contain_thumb, stub_text};
use super::pack_manager::ManageTabProps;
use super::view::PickerView;

pub(super) struct StoreBodyProps<'a> {
    pub store_tab: usize,
    pub query: &'a str,
    pub mine: &'a [domain::StickerPack],
    pub saved: &'a [domain::StickerPack],
    pub owned: &'a [i64],
    pub store_packs: &'a [domain::StickerPack],
    pub pack_hits: &'a HashMap<i64, Vec<domain::StickerHit>>,
    pub store_loading: bool,
    pub lang: Lang,
    pub pal: Palette,
}

impl PickerView {
    pub(super) fn render_store_header(
        &self,
        store_tab: usize,
        lang: Lang,
        pal: Palette,
    ) -> AnyElement {
        let sub_tab = |id: &'static str,
                       label: String,
                       active: bool,
                       on_click: Box<dyn Fn(&mut App)>|
         -> AnyElement {
            let fg = if active { pal.accent_fg } else { pal.muted };
            let bg = if active {
                pal.accent_soft
            } else {
                gpui::transparent_black()
            };
            div()
                .id(id)
                .px(px(10.0))
                .py(px(5.0))
                .rounded(px(Radius::SM))
                .bg(bg)
                .text_color(fg)
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .hover(move |s| {
                    s.bg(if active {
                        pal.accent_soft
                    } else {
                        pal.surface3
                    })
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    on_click(cx);
                })
                .child(label)
                .into_any_element()
        };

        div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(10.0))
            .py(px(6.0))
            .border_b_1()
            .border_color(pal.border)
            .bg(pal.panel2)
            .flex_shrink_0()
            .child(
                div()
                    .id("pick-store-back")
                    .size(px(26.0))
                    .rounded(px(Radius::SM))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::picker::picker_back_to_main(cx);
                    })
                    .child(icon(IconKind::ChevronLeft, 16.0, pal.text2)),
            )
            .child(sub_tab(
                "pick-st-0",
                "STICKER STORE".to_string(),
                store_tab == 0,
                Box::new(move |cx| {
                    AppRegistry::cloned(cx).picker.update(cx, |p, cx| {
                        p.pick_store_tab = 0;
                        cx.notify();
                    });
                }),
            ))
            .child(sub_tab(
                "pick-st-1",
                t(lang, "QUẢN LÝ STICKER", "MANAGE STICKERS").to_string(),
                store_tab == 1,
                Box::new(move |cx| {
                    AppRegistry::cloned(cx).picker.update(cx, |p, cx| {
                        p.pick_store_tab = 1;
                        cx.notify();
                    });
                    actions::picker::open_stickers(cx);
                }),
            ))
            .into_any_element()
    }

    pub(super) fn render_store_body(
        &self,
        props: StoreBodyProps<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let pal = props.pal;
        let lang = props.lang;
        if props.store_tab == 1 {
            return self.render_manage_tab(
                ManageTabProps {
                    packs: props.mine,
                    saved: props.saved,
                    store_packs: props.store_packs,
                    pack_hits: props.pack_hits,
                    lang,
                    pal,
                },
                cx,
            );
        }

        let q_low = props.query.to_lowercase();
        let store_list: Vec<domain::StickerPack> = props
            .store_packs
            .iter()
            .filter(|p| q_low.is_empty() || p.name.to_lowercase().contains(&q_low))
            .cloned()
            .collect();

        if props.store_loading && store_list.is_empty() {
            return stub_text(t(lang, "Đang tải kho…", "Loading store…"), pal);
        }
        if props.store_packs.is_empty() {
            return stub_text(
                t(
                    lang,
                    "Không tải được kho sticker.",
                    "Failed to load sticker store.",
                ),
                pal,
            );
        }
        if store_list.is_empty() {
            return stub_text(t(lang, "Không có bộ nào khớp.", "No matching packs."), pal);
        }

        let is_dl = |id: i64| -> bool {
            props.saved.iter().any(|p| p.id == id) || props.owned.contains(&id)
        };

        let mut sections: Vec<(&'static str, Vec<domain::StickerPack>)> = Vec::new();
        let dl_list: Vec<_> = store_list.iter().filter(|p| is_dl(p.id)).cloned().collect();
        if !dl_list.is_empty() {
            sections.push((t(lang, "Đã tải", "Downloaded"), dl_list));
        }
        let free_list: Vec<_> = store_list
            .iter()
            .filter(|p| !is_dl(p.id) && p.price <= 0)
            .cloned()
            .collect();
        if !free_list.is_empty() {
            sections.push((t(lang, "Miễn phí", "Free"), free_list));
        }
        let paid_list: Vec<_> = store_list
            .iter()
            .filter(|p| !is_dl(p.id) && p.price > 0)
            .cloned()
            .collect();
        if !paid_list.is_empty() {
            sections.push((t(lang, "Trả phí", "Paid"), paid_list));
        }

        let mut sections_col = div().flex().flex_col().gap(px(12.0)).w_full();
        let total_packs: usize = sections.iter().map(|(_, list)| list.len()).sum();
        let mut remaining_budget = self.store_limit.max(STORE_PAGE_STEP);
        for (title, items) in sections {
            if remaining_budget == 0 {
                break;
            }
            let count = items.len();
            let take_n = count.min(remaining_budget);
            remaining_budget = remaining_budget.saturating_sub(take_n);
            let mut grid = div().flex().flex_wrap().gap(px(8.0)).w_full();
            for p in items.into_iter().take(take_n) {
                let pid = p.id;
                let downloaded = is_dl(pid);
                let src = {
                    let preview = p.preview_img();
                    if !preview.is_empty() {
                        preview.to_string()
                    } else {
                        pack_thumb_src(&p, props.pack_hits)
                    }
                };
                let letter: String = p.name.chars().next().unwrap_or('?').to_string();
                let pack_toggle = p.clone();

                let mut card = div()
                    .id(SharedString::from(format!("sc-{pid}")))
                    .relative()
                    .w(px(108.0))
                    .p(px(7.0))
                    .rounded(px(Radius::MD))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(5.0))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::picker::picker_open_pack(pid, true, cx);
                    })
                    .child(render_contain_thumb(&src, 68.0, Some(&letter), pal, cx))
                    .child(
                        div()
                            .w_full()
                            .text_center()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text)
                            .truncate()
                            .child(p.name),
                    );

                if p.price > 0 {
                    card = card.child(
                        div()
                            .absolute()
                            .top(px(5.0))
                            .left(px(5.0))
                            .px(px(4.0))
                            .py(px(1.0))
                            .rounded(px(Radius::MENU_ITEM))
                            .bg(pal.glass)
                            .text_size(pal.fs(10.0))
                            .child("💰"),
                    );
                }

                card = card.child(
                    div()
                        .id(SharedString::from(format!("sc-dl-{pid}")))
                        .absolute()
                        .top(px(5.0))
                        .right(px(5.0))
                        .size(px(22.0))
                        .rounded(px(Radius::MENU_ITEM))
                        .bg(if downloaded {
                            pal.green_alpha(0.18)
                        } else {
                            pal.accent_soft
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            actions::picker::toggle_saved_pack(pack_toggle.clone(), cx);
                        })
                        .child(icon(
                            if downloaded {
                                IconKind::Check
                            } else {
                                IconKind::Download
                            },
                            12.0,
                            if downloaded { pal.green } else { pal.accent_fg },
                        )),
                );
                grid = grid.child(card);
            }

            sections_col = sections_col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.muted)
                            .child(format!("{title} ({count})")),
                    )
                    .child(grid),
            );
        }

        if total_packs > self.store_limit {
            let left = total_packs.saturating_sub(self.store_limit);
            let label = if lang.is_en() {
                format!("Load more ({left} remaining)")
            } else {
                format!("Xem thêm bộ sticker (còn {left} bộ)")
            };
            sections_col = sections_col.child(
                div()
                    .id("store-load-more")
                    .w_full()
                    .py(px(7.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .border_1()
                    .border_color(pal.border)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.accent_fg)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.store_limit = this.store_limit.saturating_add(STORE_PAGE_STEP);
                        cx.notify();
                    }))
                    .child(label),
            );
        }

        sections_col.into_any_element()
    }
}
