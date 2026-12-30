//! Sticker pack management sub-tab (reorder saved packs and remove packs).

use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, SharedString, div, px};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::actions;

use crate::design::icons::{IconKind, icon};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::helpers::{pack_thumb_src, render_contain_thumb, stub_text};
use super::view::PickerView;

pub(super) struct ManageTabProps<'a> {
    pub packs: &'a [domain::StickerPack],
    pub saved: &'a [domain::StickerPack],
    pub store_packs: &'a [domain::StickerPack],
    pub pack_hits: &'a HashMap<i64, Vec<domain::StickerHit>>,
    pub lang: Lang,
    pub pal: Palette,
}

impl PickerView {
    pub(super) fn render_manage_tab(&self, props: ManageTabProps<'_>, cx: &mut App) -> AnyElement {
        let pal = props.pal;
        let lang = props.lang;
        if props.packs.is_empty() {
            return stub_text(
                t(
                    lang,
                    "Chưa có bộ sticker. Tải thêm tại Cửa hàng.",
                    "No sticker packs yet. Browse Store to add.",
                ),
                pal,
            );
        }

        let mut col = div().flex().flex_col().gap(px(6.0)).w_full().child(
            div()
                .text_size(pal.fs(12.0))
                .text_color(pal.muted)
                .pb(px(4.0))
                .child(t(
                    lang,
                    "Sắp xếp thứ tự hoặc xoá bộ sticker đã tải",
                    "Reorder or remove downloaded sticker packs",
                )),
        );

        for p in props.packs {
            let pid = p.id;
            let saved_idx = props.saved.iter().position(|x| x.id == pid);
            let local = saved_idx.is_some();
            let count = props
                .pack_hits
                .get(&pid)
                .map(|v| v.len())
                .filter(|n| *n > 0)
                .map(|n| n.to_string())
                .unwrap_or_else(|| {
                    let tot = props
                        .store_packs
                        .iter()
                        .find(|x| x.id == pid)
                        .map(|x| x.total)
                        .unwrap_or(0);
                    if tot > 0 {
                        tot.to_string()
                    } else {
                        "?".to_string()
                    }
                });
            let sub_label = if local {
                format!(
                    "{count} {}",
                    t(lang, "sticker (đã tải)", "stickers (downloaded)")
                )
            } else {
                format!(
                    "{count} {}",
                    t(lang, "sticker (đồng bộ Zalo)", "stickers (synced)")
                )
            };
            let letter: String = p.name.chars().next().unwrap_or('?').to_string();
            let preview = pack_thumb_src(p, props.pack_hits);

            let mut row = div()
                .id(SharedString::from(format!("mg-{pid}")))
                .flex()
                .items_center()
                .gap(px(8.0))
                .px(px(8.0))
                .py(px(6.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.border)
                .hover(move |s| s.bg(pal.surface3))
                .child(
                    div()
                        .id(SharedString::from(format!("mg-open-{pid}")))
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            actions::picker::picker_open_pack(pid, true, cx);
                        })
                        .child(render_contain_thumb(&preview, 36.0, Some(&letter), pal, cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(pal.fs(12.0))
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(pal.text)
                                        .truncate()
                                        .child(p.name.clone()),
                                )
                                .child(
                                    div()
                                        .text_size(pal.fs(11.0))
                                        .text_color(pal.muted)
                                        .child(sub_label),
                                ),
                        ),
                );

            if let Some(s_idx) = saved_idx {
                if s_idx > 0 {
                    row = row.child(
                        div()
                            .id(SharedString::from(format!("mg-up-{pid}")))
                            .size(px(24.0))
                            .rounded(px(Radius::MENU_ITEM))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.panel2))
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
                            .id(SharedString::from(format!("mg-dn-{pid}")))
                            .size(px(24.0))
                            .rounded(px(Radius::MENU_ITEM))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.panel2))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                actions::picker::reorder_sticker_packs(s_idx, s_idx + 1, cx);
                            })
                            .child(icon(IconKind::ChevronDown, 14.0, pal.text2)),
                    );
                }
            }

            row = row.child(
                div()
                    .id(SharedString::from(format!("mg-del-{pid}")))
                    .size(px(26.0))
                    .rounded(px(Radius::MENU_ITEM))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.danger_alpha(0.16)))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::picker::remove_sticker_pack(pid, cx);
                    })
                    .child(icon(IconKind::Trash, 14.0, pal.danger_fg)),
            );

            col = col.child(row);
        }

        col.into_any_element()
    }
}
