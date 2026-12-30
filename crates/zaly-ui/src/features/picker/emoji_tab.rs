//! Zalo sprite emoji grid and category filter bar.

use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, ImageSource, ObjectFit, SharedString, div, img, point, px,
};
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppEvent, AppRegistry};

use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::request_emoji;
use crate::design::theme::Palette;
use crate::design::tokens::Radius;
use crate::features::composer::autocomplete::zalo_emoji_rows_filtered;

use super::helpers::stub_text;
use super::view::PickerView;

type EmojiRow = (usize, String, String);
type EmojiSection = (String, Vec<EmojiRow>);

const EMOJI_GROUP_STARTS: &[(usize, IconKind)] = &[
    (0, IconKind::Smile),
    (86, IconKind::Users),
    (290, IconKind::Sun),
    (437, IconKind::Star),
    (504, IconKind::Play),
    (561, IconKind::Globe),
    (676, IconKind::Settings),
    (854, IconKind::Bell),
    (1124, IconKind::Pin),
];

impl PickerView {
    pub(super) fn render_emoji_tab(
        &self,
        entries: &[domain::EmojiEntry],
        query: &str,
        big: bool,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let q = query.to_lowercase();
        let filtering = !q.is_empty();
        let all_rows = zalo_emoji_rows_filtered(entries);
        let cols: usize = if big { 11 } else { 8 };

        if all_rows.is_empty() && !filtering {
            return stub_text(
                t(lang, "Đang tải bộ emoji Zalo…", "Loading Zalo emojis…"),
                pal,
            );
        }

        let mut cat_sprite_pos: HashMap<&'static str, String> = HashMap::new();
        for (idx, _, pos) in &all_rows {
            let grp = AppRegistry::emoji_group_label(*idx, lang);
            cat_sprite_pos.entry(grp).or_insert_with(|| pos.clone());
        }

        let active_group_label = self
            .emoji_group_filter
            .map(|start_idx| AppRegistry::emoji_group_label(start_idx, lang));

        let filtered_rows: Vec<(usize, String, String)> = all_rows
            .into_iter()
            .filter(|(idx, code, _)| {
                if filtering {
                    code.to_lowercase().contains(&q)
                } else if let Some(grp) = active_group_label {
                    AppRegistry::emoji_group_label(*idx, lang) == grp
                } else {
                    true
                }
            })
            .collect();

        let mut col = div().flex().flex_col().gap(px(8.0)).w_full();

        if !filtering {
            let all_active = self.emoji_group_filter.is_none();
            let mut cat_bar = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(3.0))
                .pb(px(5.0))
                .border_b_1()
                .border_color(pal.border)
                .child(
                    div()
                        .id("emo-cat-all")
                        .h(px(26.0))
                        .px(px(8.0))
                        .rounded(px(Radius::MENU_ITEM))
                        .bg(if all_active {
                            pal.accent_soft
                        } else {
                            gpui::transparent_black()
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(if all_active { pal.accent_fg } else { pal.muted })
                        .text_size(pal.fs(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .tooltip(move |window, cx| {
                            Tooltip::new(t(lang, "Tất cả emoji", "All Emojis")).build(window, cx)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.emoji_group_filter = None;
                            this.body_scroll.set_offset(point(px(0.0), px(0.0)));
                            cx.notify();
                        }))
                        .child(t(lang, "Tất cả", "All")),
                );

            for &(start_idx, fallback_ico) in EMOJI_GROUP_STARTS {
                let grp_lbl = AppRegistry::emoji_group_label(start_idx, lang);
                let active = self.emoji_group_filter == Some(start_idx);
                let tip_label = SharedString::from(grp_lbl);
                let badge_el: AnyElement = if let Some(cell) = cat_sprite_pos
                    .get(grp_lbl)
                    .and_then(|pos| request_emoji(pos, cx))
                {
                    img(ImageSource::Render(cell))
                        .size(px(17.0))
                        .object_fit(ObjectFit::Contain)
                        .into_any_element()
                } else {
                    icon(
                        fallback_ico,
                        14.0,
                        if active { pal.accent_fg } else { pal.muted },
                    )
                };
                cat_bar = cat_bar.child(
                    div()
                        .id(SharedString::from(format!("emo-cat-{start_idx}")))
                        .size(px(26.0))
                        .rounded(px(Radius::MENU_ITEM))
                        .bg(if active {
                            pal.accent_soft
                        } else {
                            gpui::transparent_black()
                        })
                        .when(active, |el| el.border_1().border_color(pal.accent_border()))
                        .flex()
                        .items_center()
                        .justify_center()
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .tooltip(move |window, cx| {
                            Tooltip::new(tip_label.clone()).build(window, cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.emoji_group_filter = Some(start_idx);
                            this.body_scroll.set_offset(point(px(0.0), px(0.0)));
                            cx.notify();
                        }))
                        .child(badge_el),
                );
            }
            col = col.child(cat_bar);
        }

        if filtered_rows.is_empty() {
            col = col.child(stub_text(
                t(lang, "Không có emoji nào khớp.", "No matching emoji."),
                pal,
            ));
            return col.into_any_element();
        }

        let mut sections: Vec<EmojiSection> = Vec::new();
        for row in filtered_rows {
            if filtering {
                match sections.last_mut() {
                    Some((_, items)) => items.push(row),
                    None => sections.push((String::new(), vec![row])),
                }
            } else {
                let label = AppRegistry::emoji_group_label(row.0, lang).to_string();
                match sections.last_mut() {
                    Some((lbl, items)) if *lbl == label => items.push(row),
                    _ => sections.push((label, vec![row])),
                }
            }
        }

        let reg = AppRegistry::cloned(cx);
        for (sec_idx, (label, items)) in sections.into_iter().enumerate() {
            let mut sec_wrap = div().flex().flex_col().gap(px(5.0)).w_full();
            if !filtering && !label.is_empty() {
                sec_wrap = sec_wrap.child(
                    div()
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.muted)
                        .child(label),
                );
            }
            let mut grid = div().flex().flex_col().gap(px(2.0)).w_full();
            for (row_idx, chunk) in items.chunks(cols).enumerate() {
                let mut row = div().flex().items_center().gap(px(2.0)).w_full();
                for (c_idx, (_orig_idx, code, pos)) in chunk.iter().enumerate() {
                    let cell_img = request_emoji(pos, cx);
                    let resolved = reg.resolve_picker_insert(code, pos);
                    let ins = resolved.clone();

                    let inner: AnyElement = if let Some(arc_img) = cell_img {
                        img(ImageSource::Render(arc_img))
                            .size(px(24.0))
                            .object_fit(ObjectFit::Contain)
                            .into_any_element()
                    } else {
                        div()
                            .size(px(20.0))
                            .rounded_full()
                            .bg(pal.neutral_tint(0.10, 0.12))
                            .into_any_element()
                    };

                    row = row.child(
                        div()
                            .id(SharedString::from(format!(
                                "em-{sec_idx}-{row_idx}-{c_idx}"
                            )))
                            .flex_1()
                            .h(px(34.0))
                            .rounded(px(Radius::SM))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.surface3))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                let reg = AppRegistry::cloned(cx);
                                if reg.picker.read(cx).target
                                    == zaly_state::PickerTarget::MediaViewer
                                {
                                    reg.overlay.update(cx, |_, cx| {
                                        cx.emit(AppEvent::MediaViewerInsertText(ins.clone()));
                                    });
                                } else {
                                    reg.composer.update(cx, |_, cx| {
                                        cx.emit(AppEvent::ComposerInsertText(ins.clone()));
                                    });
                                }
                            })
                            .child(inner),
                    );
                }
                for _ in chunk.len()..cols {
                    row = row.child(div().flex_1().h(px(34.0)));
                }
                grid = grid.child(row);
            }
            sec_wrap = sec_wrap.child(grid);
            col = col.child(sec_wrap);
        }

        col.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emoji_group_starts_map_via_engine_bilingual_labels() {
        assert_eq!(EMOJI_GROUP_STARTS.len(), 9);
        assert_eq!(AppRegistry::emoji_group_label(0, Lang::Vi), "Cảm xúc");
        assert_eq!(AppRegistry::emoji_group_label(0, Lang::En), "Smileys");
        assert_eq!(
            AppRegistry::emoji_group_label(437, Lang::En),
            "Food & Drink"
        );
        assert_eq!(AppRegistry::emoji_group_label(1124, Lang::En), "Flags");
    }
}
