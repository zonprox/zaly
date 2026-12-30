//! Sticker main grid, search results, pack detail header, and bottom pack bar.

use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, SharedString, div, point, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::actions;

use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{PickerStickerProps, render_picker_sticker_img_with_hint};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::helpers::{
    THUMB_W, group_hits_by_pack, pack_display_name, pack_thumb_src, render_contain_thumb, stub_text,
};
use super::view::PickerView;

pub(super) struct BottomBarState {
    pub pack_view: Option<i64>,
    pub store_view: bool,
    pub store_tab: usize,
}

pub(super) struct PackDetailHeaderProps<'a> {
    pub pv: i64,
    pub mine: &'a [domain::StickerPack],
    pub saved: &'a [domain::StickerPack],
    pub owned: &'a [i64],
    pub store_packs: &'a [domain::StickerPack],
    pub pack_hits: &'a HashMap<i64, Vec<domain::StickerHit>>,
    pub lang: Lang,
    pub pal: Palette,
}

pub(super) struct StickerMainProps<'a> {
    pub packs: &'a [domain::StickerPack],
    pub recent: &'a [domain::RecentSticker],
    pub pack_hits: &'a HashMap<i64, Vec<domain::StickerHit>>,
    pub pack_loading: &'a [i64],
    pub catalog_loading: bool,
    pub big: bool,
    pub lang: Lang,
    pub pal: Palette,
}

pub(super) struct StickerSearchProps<'a> {
    pub query: &'a str,
    pub hits: &'a [domain::StickerHit],
    pub mine: &'a [domain::StickerPack],
    pub store_packs: &'a [domain::StickerPack],
    pub searching: bool,
    pub err: &'a str,
    pub big: bool,
    pub lang: Lang,
    pub pal: Palette,
}

impl PickerView {
    pub(super) fn render_pack_detail_header(&self, props: PackDetailHeaderProps<'_>) -> AnyElement {
        let pv = props.pv;
        let pal = props.pal;
        let lang = props.lang;
        let items = props.pack_hits.get(&pv);
        let name = pack_display_name(pv, props.mine, props.store_packs);
        let count = match items {
            Some(list) if !list.is_empty() => list.len() as i64,
            _ => props
                .store_packs
                .iter()
                .find(|p| p.id == pv)
                .map(|p| p.total)
                .unwrap_or(0),
        };
        let is_saved = props.saved.iter().any(|p| p.id == pv);
        let is_owned = props.owned.contains(&pv);
        let downloaded = is_saved || is_owned;
        let saved_idx = props.saved.iter().position(|p| p.id == pv);
        let pack_obj = props
            .mine
            .iter()
            .chain(props.store_packs.iter())
            .find(|p| p.id == pv)
            .cloned()
            .unwrap_or(domain::StickerPack {
                id: pv,
                name: name.clone(),
                ..Default::default()
            });

        let mut title_row = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .id("pick-pack-back")
                    .size(px(24.0))
                    .rounded(px(Radius::MENU_ITEM))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::picker::picker_back_from_pack(cx);
                    })
                    .child(icon(IconKind::ChevronLeft, 15.0, pal.text2)),
            )
            .child(
                div()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.text)
                    .truncate()
                    .child(name),
            );
        if count > 0 {
            title_row = title_row.child(
                div()
                    .px(px(6.0))
                    .py(px(1.0))
                    .rounded_full()
                    .bg(pal.surface3)
                    .text_size(pal.fs(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.muted)
                    .flex_shrink_0()
                    .child(count.to_string()),
            );
        }

        let mut row = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(10.0))
            .py(px(5.0))
            .border_b_1()
            .border_color(pal.border)
            .bg(pal.panel2)
            .flex_shrink_0()
            .child(title_row);

        if let Some(s_idx) = saved_idx {
            if s_idx > 0 {
                row = row.child(
                    div()
                        .id("pick-pack-up")
                        .size(px(24.0))
                        .rounded(px(Radius::MENU_ITEM))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            actions::picker::reorder_sticker_packs(s_idx, s_idx - 1, cx);
                        })
                        .child(icon(IconKind::ChevronUp, 14.0, pal.text2)),
                );
            }
            if s_idx + 1 < props.saved.len() {
                row = row.child(
                    div()
                        .id("pick-pack-down")
                        .size(px(24.0))
                        .rounded(px(Radius::MENU_ITEM))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            actions::picker::reorder_sticker_packs(s_idx, s_idx + 1, cx);
                        })
                        .child(icon(IconKind::ChevronDown, 14.0, pal.text2)),
                );
            }
        }

        if downloaded {
            let danger_bg = pal.danger_alpha(if pal.is_dark { 0.14 } else { 0.10 });
            let danger_hover = pal.danger_alpha(if pal.is_dark { 0.24 } else { 0.18 });
            let pack_rm = pack_obj.clone();
            row = row.child(
                div()
                    .id("pick-pack-rm")
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(Radius::SM))
                    .bg(danger_bg)
                    .text_color(pal.danger_fg)
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .hover(move |s| s.bg(danger_hover))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::picker::toggle_saved_pack(pack_rm.clone(), cx);
                    })
                    .child(icon(IconKind::Trash, 13.0, pal.danger_fg))
                    .child(t(lang, "Xoá", "Remove")),
            );
        } else {
            let pack_dl = pack_obj;
            row = row.child(
                div()
                    .id("pick-pack-dl")
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .px(px(8.0))
                    .py(px(4.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.accent_soft)
                    .text_color(pal.accent_fg)
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::picker::toggle_saved_pack(pack_dl.clone(), cx);
                    })
                    .child(icon(IconKind::Download, 13.0, pal.accent_fg))
                    .child(t(lang, "Tải về", "Download")),
            );
        }

        row.into_any_element()
    }

    pub(super) fn render_sticker_grid(
        &self,
        key_prefix: &'static str,
        items: &[domain::StickerHit],
        big: bool,
        pal: Palette,
        cx: &mut App,
    ) -> AnyElement {
        let cols: usize = if big { 6 } else { 4 };
        let cell_h = if big { 78.0 } else { 82.0 };
        let img_sz = if big { 68.0 } else { 72.0 };
        let mut grid = div().flex().flex_col().gap(px(4.0)).w_full();
        for (row_idx, chunk) in items.chunks(cols).enumerate() {
            let mut row = div().flex().items_center().gap(px(4.0)).w_full();
            for (c_idx, h) in chunk.iter().enumerate() {
                let sid = h.id;
                let cid = h.cat_id;
                let hit = h.clone();
                let src = h.thumb_src(THUMB_W);
                let hint = h.fetch_hint();
                let inst_key = format!("{key_prefix}-{cid}-{sid}-{row_idx}-{c_idx}");
                let id = SharedString::from(inst_key.clone());
                row = row.child(
                    div()
                        .id(id)
                        .flex_1()
                        .h(px(cell_h))
                        .rounded(px(Radius::SM))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let reg = zaly_state::AppRegistry::get(cx);
                            if reg.picker.read(cx).target == zaly_state::PickerTarget::MediaViewer {
                                let tid = reg
                                    .overlay
                                    .read(cx)
                                    .lightbox
                                    .as_ref()
                                    .and_then(|lb| lb.current())
                                    .map(|it| it.thread_id.clone())
                                    .unwrap_or_default();
                                if !tid.is_empty() {
                                    actions::picker::send_sticker_to_thread(tid, hit.clone(), cx);
                                    return;
                                }
                            }
                            actions::picker::send_sticker_now(hit.clone(), cx);
                        })
                        .child(render_picker_sticker_img_with_hint(
                            PickerStickerProps {
                                instance_key: &inst_key,
                                sticker_id: sid,
                                static_src: &src,
                                hint,
                                size_px: img_sz,
                                pal,
                            },
                            cx,
                        )),
                );
            }
            for _ in chunk.len()..cols {
                row = row.child(div().flex_1().h(px(cell_h)));
            }
            grid = grid.child(row);
        }
        grid.into_any_element()
    }

    pub(super) fn render_sticker_main(
        &self,
        props: StickerMainProps<'_>,
        cx: &mut App,
    ) -> AnyElement {
        let pal = props.pal;
        let lang = props.lang;
        let mut col = div().flex().flex_col().gap(px(12.0)).w_full();

        let recent_items: Vec<domain::StickerHit> = props
            .recent
            .iter()
            .filter(|r| r.id > 0)
            .take(24)
            .map(|r| domain::StickerHit {
                id: r.id,
                cat_id: r.cat_id,
                kind: if r.kind > 0 { r.kind } else { 7 },
                url: domain::sticker_url(r.id, THUMB_W),
                ..Default::default()
            })
            .collect();

        if !recent_items.is_empty() {
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.muted)
                            .child(t(lang, "Gần đây", "Recent")),
                    )
                    .child(self.render_sticker_grid("rec", &recent_items, props.big, pal, cx)),
            );
        }

        for p in props.packs {
            let pid = p.id;
            let loading = props.pack_loading.contains(&pid);
            let mut sec = div().flex().flex_col().gap(px(6.0)).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text2)
                            .truncate()
                            .child(p.name.clone()),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("pk-open-{pid}")))
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(Radius::MENU_ITEM))
                            .text_size(pal.fs(12.0))
                            .text_color(pal.accent_fg)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.accent_soft))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                actions::picker::picker_open_pack(pid, false, cx);
                            })
                            .child(t(lang, "Xem ›", "View ›")),
                    ),
            );

            if let Some(list) = props.pack_hits.get(&pid) {
                if list.is_empty() {
                    sec = sec.child(stub_text(
                        t(lang, "Không tải được bộ này.", "Failed to load this pack."),
                        pal,
                    ));
                } else {
                    sec = sec.child(self.render_sticker_grid("pk", list, props.big, pal, cx));
                }
            } else if loading {
                sec = sec.child(stub_text(t(lang, "Đang tải…", "Loading…"), pal));
            }

            col = col.child(sec);
        }

        if props.packs.is_empty() {
            if props.catalog_loading {
                col = col.child(stub_text(
                    t(lang, "Đang tải bộ sticker…", "Loading sticker packs…"),
                    pal,
                ));
            } else {
                col = col.child(stub_text(
                    t(
                        lang,
                        "Chưa có bộ nào. Bấm + bên dưới để mở kho sticker.",
                        "No packs yet. Click + below to open the sticker store.",
                    ),
                    pal,
                ));
            }
        }

        col.into_any_element()
    }

    pub(super) fn render_sticker_search(
        &self,
        props: StickerSearchProps<'_>,
        cx: &mut App,
    ) -> AnyElement {
        let pal = props.pal;
        let lang = props.lang;
        let groups = group_hits_by_pack(props.hits);
        let q_low = props.query.trim().to_lowercase();
        let matching_packs: Vec<&domain::StickerPack> = if q_low.chars().count() >= 2 {
            let mut out = Vec::new();
            for p in props.mine.iter().chain(props.store_packs.iter()) {
                if p.id > 0
                    && p.name.to_lowercase().contains(&q_low)
                    && !out.iter().any(|x: &&domain::StickerPack| x.id == p.id)
                {
                    out.push(p);
                    if out.len() >= 4 {
                        break;
                    }
                }
            }
            out
        } else {
            Vec::new()
        };
        let heading = format!(
            "{} \"{}\"",
            t(lang, "Kết quả cho", "Results for"),
            props.query
        );
        let mut col = div().flex().flex_col().gap(px(10.0)).w_full().child(
            div()
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.muted)
                .child(heading),
        );

        if !matching_packs.is_empty() {
            let mut pack_chips = div().flex().items_center().flex_wrap().gap(px(5.0));
            for p in matching_packs {
                let pid = p.id;
                let is_mine = props.mine.iter().any(|m| m.id == pid);
                pack_chips = pack_chips.child(
                    div()
                        .id(SharedString::from(format!("sr-pack-{pid}")))
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(Radius::MENU_ITEM))
                        .bg(if is_mine {
                            pal.accent_soft
                        } else {
                            pal.surface2
                        })
                        .border_1()
                        .border_color(if is_mine { pal.accent2 } else { pal.border })
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(if is_mine { pal.accent_fg } else { pal.text2 })
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            actions::picker::picker_open_pack(pid, false, cx);
                        })
                        .child(p.name.clone()),
                );
            }
            col = col.child(pack_chips);
        }

        if props.searching && groups.is_empty() {
            col = col.child(stub_text(t(lang, "Đang tìm…", "Searching…"), pal));
        } else if !props.err.is_empty() && groups.is_empty() {
            col = col.child(stub_text(
                format!("{}: {}", t(lang, "Tìm lỗi", "Search error"), props.err),
                pal,
            ));
        } else if groups.is_empty() {
            col = col.child(stub_text(
                t(lang, "Không có sticker nào.", "No stickers found."),
                pal,
            ));
        } else {
            for (cat, items) in groups {
                let name = pack_display_name(cat, props.mine, props.store_packs);
                let is_mine = props.mine.iter().any(|p| p.id == cat);
                let tag = if is_mine {
                    t(lang, "Đã tải", "Downloaded")
                } else {
                    t(lang, "Kho", "Store")
                };
                let (tag_bg, tag_fg) = if is_mine {
                    (pal.accent_soft, pal.accent_fg)
                } else {
                    (pal.surface3, pal.muted)
                };
                col = col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .child(
                                    div()
                                        .text_size(pal.fs(12.0))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(pal.text2)
                                        .truncate()
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .px(px(6.0))
                                        .py(px(1.0))
                                        .rounded_full()
                                        .bg(tag_bg)
                                        .text_color(tag_fg)
                                        .text_size(pal.fs(11.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(tag),
                                ),
                        )
                        .child(self.render_sticker_grid("sr", &items, props.big, pal, cx)),
                );
            }
        }
        col.into_any_element()
    }

    pub(super) fn render_bottom_bar(
        &self,
        mine: &[domain::StickerPack],
        pack_hits: &HashMap<i64, Vec<domain::StickerHit>>,
        state: BottomBarState,
        pal: Palette,
        cx: &mut App,
    ) -> AnyElement {
        let BottomBarState {
            pack_view,
            store_view,
            store_tab,
        } = state;
        let recent_active = pack_view.is_none() && !store_view;
        let store_active = store_view && store_tab == 0;

        let mut bar = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .px(px(8.0))
            .py(px(6.0))
            .rounded_b(px(Radius::PANEL - 1.0))
            .border_t_1()
            .border_color(pal.border)
            .bg(pal.panel2)
            .flex_shrink_0()
            .child(
                div()
                    .id("pick-bar-recent")
                    .size(px(32.0))
                    .rounded(px(Radius::SM))
                    .bg(if recent_active {
                        pal.accent_soft
                    } else {
                        gpui::transparent_black()
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::picker::picker_back_to_main(cx);
                    })
                    .child(icon(
                        IconKind::Clock,
                        15.0,
                        if recent_active {
                            pal.accent_fg
                        } else {
                            pal.muted
                        },
                    )),
            );

        if mine.len() > 5 {
            let handle_l = self.bar_scroll.clone();
            bar = bar.child(
                div()
                    .id("pick-bar-left")
                    .size(px(22.0))
                    .rounded(px(Radius::MENU_ITEM))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let cur = handle_l.offset();
                        let next_x = (cur.x + px(140.0)).min(px(0.0));
                        handle_l.set_offset(point(next_x, cur.y));
                    })
                    .child(icon(IconKind::ChevronLeft, 13.0, pal.muted)),
            );
        }

        let mut strip = div()
            .id("pick-bar-scroll")
            .flex_1()
            .min_w_0()
            .overflow_x_scroll()
            .track_scroll(&self.bar_scroll)
            .flex()
            .items_center()
            .gap(px(4.0));

        for p in mine {
            let pid = p.id;
            let active = pack_view == Some(pid);
            let src = pack_thumb_src(p, pack_hits);
            let letter: String = p.name.chars().next().unwrap_or('?').to_string();
            strip = strip.child(
                div()
                    .id(SharedString::from(format!("pb-{pid}")))
                    .size(px(32.0))
                    .rounded(px(Radius::SM))
                    .bg(if active {
                        pal.accent_soft
                    } else {
                        gpui::transparent_black()
                    })
                    .border_1()
                    .border_color(if active {
                        pal.accent
                    } else {
                        gpui::transparent_black()
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::picker::picker_open_pack(pid, false, cx);
                    })
                    .child(render_contain_thumb(&src, 24.0, Some(&letter), pal, cx)),
            );
        }
        bar = bar.child(strip);

        if mine.len() > 5 {
            let handle_r = self.bar_scroll.clone();
            bar = bar.child(
                div()
                    .id("pick-bar-right")
                    .size(px(22.0))
                    .rounded(px(Radius::MENU_ITEM))
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        let cur = handle_r.offset();
                        handle_r.set_offset(point(cur.x - px(140.0), cur.y));
                    })
                    .child(icon(IconKind::ChevronRight, 13.0, pal.muted)),
            );
        }

        bar = bar.child(
            div()
                .id("pick-bar-store")
                .size(px(32.0))
                .rounded(px(Radius::SM))
                .bg(if store_active {
                    pal.accent_soft
                } else {
                    gpui::transparent_black()
                })
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    actions::picker::picker_open_store(cx);
                })
                .child(icon(
                    IconKind::Plus,
                    15.0,
                    if store_active {
                        pal.accent_fg
                    } else {
                        pal.muted
                    },
                )),
        );

        bar.into_any_element()
    }
}
