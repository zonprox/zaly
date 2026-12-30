//! Complete 82-item official Zalo reaction catalog and searchable all-emoji filter helpers.

use std::collections::{HashMap, HashSet};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ImageSource, MouseButton, ObjectFit, ScrollHandle, SharedString, div, img, px,
};
use gpui_component::tooltip::Tooltip;
use zalo_content::reaction::{canonical_reaction_icon, official_reaction_code, reaction_emoji};
use zalo_content::shortcode::resolve_picker_insert_with;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::actions;

use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::request_emoji;
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, p};
use crate::features::composer::autocomplete::zalo_emoji_rows_filtered;

use super::{MessageTargetKey, close_active_popovers};

pub(super) const EXPANDED_GRID_MAX_H: f64 = 260.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum QuickReactTab {
    Official,
    AllEmojis,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct CatalogGridItem {
    pub code: String,
    pub tip: String,
    pub sprite_pos: String,
}

/// Complete 82 official Zalo reactions: `(wire_r_icon, label_vi, label_en)`.
pub const OFFICIAL_REACTION_CATALOG: &[(&str, &str, &str)] = &[
    ("/-heart", "Tim", "Heart"),
    ("/-strong", "Thích", "Like"),
    (":>", "Haha", "Haha"),
    (":o", "Ngạc nhiên", "Wow"),
    (":-((", "Buồn", "Sad"),
    (":-h", "Phẫn nộ", "Angry"),
    (":')", "Cười ra nước mắt", "Laugh tears"),
    (":))", "Cười lăn", "ROFL"),
    (":d", "Cười tươi", "Grin"),
    (":)", "Mỉm cười", "Smile"),
    (";-)", "Nháy mắt", "Wink"),
    (":p", "Lè lưỡi", "Tongue"),
    (";p", "Tinh nghịch", "Wink tongue"),
    (";d", "Nháy mắt cười", "Wink grin"),
    (";-d", "Cười tinh nghịch", "Playful"),
    ("b-)", "Ngầu", "Cool"),
    ("8-)", "Kính mát", "Sunglasses"),
    ("x-)", "Mê mẩn", "In love"),
    ("$-)", "Mê tiền", "Money face"),
    (":3", "Chu môi", "Cat smile"),
    (":b", "Thèm thuồng", "Yum"),
    (":$", "Ngại ngùng", "Blush"),
    (":*", "Hôn gió", "Kiss"),
    (":-*", "Nụ hôn", "Blow kiss"),
    (":((", "Khóc lớn", "Sob"),
    (":(", "Hơi buồn", "Frown"),
    (":~", "Nhăn mặt", "Grimace"),
    (";o", "Sửng sốt", "Astonished"),
    (":-o", "Há hốc", "Surprised"),
    (":q", "Hậm hực", "Huff"),
    (";?", "Suy nghĩ", "Thinking"),
    (":|", "Bình thường", "Neutral"),
    (":--|", "Chán nản", "Expressionless"),
    (";xx", "Choáng váng", "Dizzy"),
    ("8*", "Chóng mặt", "Woozy"),
    (":-f", "Hoa mắt", "Faint"),
    (";g", "Cười khúc khích", "Giggle"),
    (":-dig", "Che miệng cười", "Chuckle"),
    (":z", "Buồn ngủ", "Sleepy"),
    ("|-)", "Ngái ngủ", "Drowsy"),
    (":l", "Đổ mồ hôi", "Sweat"),
    (":-l", "Lo lắng", "Downcast"),
    ("p-(", "Cau có", "Pouting"),
    (">-|", "Khó chịu", "Grumpy"),
    (":-bye", "Tạm biệt", "Wave"),
    (":x", "Im lặng", "Silent"),
    (":wipe", "Toát mồ hôi", "Relief"),
    (":!", "Cắn răng", "Grimacing"),
    (":t", "Khổ sở", "Confounded"),
    ("&-(", "Mệt mỏi", "Tired"),
    (":handclap", "Vỗ tay", "Clap"),
    (":-r", "Hài hước", "Zany"),
    (";-/", "Bối rối", "Confused"),
    (";-x", "Kín miệng", "Zipper mouth"),
    (";-s", "Hoảng sợ", "Anxious"),
    (";f", "Lo âu", "Fearful"),
    (";!", "Kinh ngạc", "Scream"),
    (":;", "Nghi ngờ", "Raised eyebrow"),
    (":v", "Cười khẩy", "Smirk"),
    (";-a", "Thơm má", "Kissing"),
    (":-<", "Chán ghét", "Unamused"),
    ("--b", "Đảo mắt", "Eye roll"),
    ("/-break", "Tan vỡ", "Broken heart"),
    ("/-shit", "Hài hước", "Poop"),
    ("/-li", "Sét", "Lightning"),
    ("/-ok", "OK", "OK"),
    ("/-v", "Chiến thắng", "Victory"),
    ("/-thanks", "Cảm ơn", "Thanks"),
    ("/-punch", "Cố lên", "Fist bump"),
    ("/-share", "Chia sẻ", "Handshake"),
    ("_()_", "Cúi đầu", "Bow"),
    ("/-weak", "Không thích", "Dislike"),
    ("/-bad", "Tệ", "Bad"),
    ("/-no", "Từ chối", "No"),
    ("/-rose", "Hoa hồng", "Rose"),
    ("/-fade", "Hoa héo", "Wilted rose"),
    ("/-bd", "Bánh sinh nhật", "Birthday"),
    ("/-bome", "Bom", "Bomb"),
    ("/-loveu", "Yêu thương", "Love you"),
    (":christmas_tree:", "Cây thông", "Christmas tree"),
    (":snowman:", "Người tuyết", "Snowman"),
    (":gift:", "Hộp quà", "Gift"),
];

pub(super) fn filter_official_catalog(
    query: &str,
) -> Vec<(&'static str, &'static str, &'static str)> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return OFFICIAL_REACTION_CATALOG.to_vec();
    }
    OFFICIAL_REACTION_CATALOG
        .iter()
        .copied()
        .filter(|(code, vi, en)| {
            code.to_ascii_lowercase().contains(&q)
                || vi.to_lowercase().contains(&q)
                || en.to_lowercase().contains(&q)
                || reaction_emoji(code).to_lowercase().contains(&q)
        })
        .collect()
}

pub(super) fn filter_all_emoji_entries(
    entries: &[domain::EmojiEntry],
    query: &str,
) -> Vec<(String, String, String)> {
    let mut pos_to_unicode: HashMap<&str, &str> = HashMap::with_capacity(entries.len());
    for e in entries {
        let p = e.pos.trim();
        if !p.is_empty() && !e.code.is_ascii() {
            pos_to_unicode.entry(p).or_insert_with(|| e.code.trim());
        }
    }

    let q = query.trim().to_ascii_lowercase();
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (_idx, raw_code, pos) in zalo_emoji_rows_filtered(entries) {
        let pos_trim = pos.trim();
        let send_code = if let Some((official, _)) = official_reaction_code(raw_code.trim()) {
            official.to_string()
        } else {
            let resolved = resolve_picker_insert_with(
                &raw_code,
                pos_trim,
                |p| pos_to_unicode.get(p).map(|s| (*s).to_string()),
                |_| None,
            );
            let candidate = resolved.trim();
            if candidate.is_empty() {
                continue;
            }
            let is_colon_token =
                candidate.is_ascii() && candidate.starts_with(':') && candidate.ends_with(':');
            if is_colon_token && official_reaction_code(candidate).is_none() {
                continue;
            }
            canonical_reaction_icon(candidate).into_owned()
        };
        if send_code.is_empty() || !seen.insert(send_code.clone()) {
            continue;
        }
        if !q.is_empty() {
            let matches_raw = raw_code.to_ascii_lowercase().contains(&q);
            let matches_send = send_code.to_lowercase().contains(&q);
            let matches_uni = reaction_emoji(&send_code).to_lowercase().contains(&q);
            if !matches_raw && !matches_send && !matches_uni {
                continue;
            }
        }
        out.push((send_code, raw_code, pos_trim.to_string()));
    }
    out
}

pub(super) fn build_catalog_items(
    tab: QuickReactTab,
    query: &str,
    lang: Lang,
    entries: &[domain::EmojiEntry],
    reaction_sprite_positions: &HashMap<String, String>,
) -> Vec<CatalogGridItem> {
    match tab {
        QuickReactTab::Official => {
            let mut entries_pos: HashMap<&str, &str> = HashMap::new();
            for e in entries {
                let c = e.code.trim();
                let p = e.pos.trim();
                if !c.is_empty() && !p.is_empty() {
                    entries_pos.entry(c).or_insert(p);
                }
            }
            filter_official_catalog(query)
                .into_iter()
                .map(|(code, vi, en)| {
                    let sprite_pos = reaction_sprite_positions
                        .get(code)
                        .cloned()
                        .or_else(|| entries_pos.get(code).map(|p| (*p).to_string()))
                        .unwrap_or_default();
                    CatalogGridItem {
                        code: code.to_string(),
                        tip: t(lang, vi, en).to_string(),
                        sprite_pos,
                    }
                })
                .collect()
        }
        QuickReactTab::AllEmojis => filter_all_emoji_entries(entries, query)
            .into_iter()
            .map(|(send_code, raw_code, sprite_pos)| {
                let uni = reaction_emoji(&send_code);
                let tip = if raw_code == uni.as_ref() {
                    uni.into_owned()
                } else {
                    format!("{uni} {raw_code}")
                };
                CatalogGridItem {
                    code: send_code,
                    tip,
                    sprite_pos,
                }
            })
            .collect(),
    }
}

pub(super) struct EmojiGridProps<'a> {
    pub target: &'a MessageTargetKey,
    pub lang: Lang,
    pub pal: Palette,
    pub customize_bar: bool,
    pub personal_bar: &'a [String],
    pub items: &'a [CatalogGridItem],
    pub scroll_handle: Option<&'a ScrollHandle>,
}

fn render_catalog_tile_glyph(code: &str, sprite_pos: &str, cx: &mut App) -> AnyElement {
    if !sprite_pos.is_empty()
        && let Some(cell) = request_emoji(sprite_pos, cx)
    {
        return div()
            .size(px(22.0))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .child(
                img(ImageSource::Render(cell))
                    .size(px(22.0))
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element();
    }
    let glyph = reaction_emoji(code).into_owned();
    div()
        .size(px(22.0))
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .text_size(p(18.0))
        .line_height(px(22.0))
        .child(glyph)
        .into_any_element()
}

pub(super) fn render_emoji_grid_scroll(props: EmojiGridProps<'_>, cx: &mut App) -> AnyElement {
    let EmojiGridProps {
        target,
        lang,
        pal,
        customize_bar,
        personal_bar,
        items,
        scroll_handle,
    } = props;

    let cols = 7usize;
    let mut grid_col = div().flex().flex_col().gap(px(4.0)).w_full();
    if items.is_empty() {
        grid_col = grid_col.child(
            div()
                .py(px(18.0))
                .flex()
                .items_center()
                .justify_center()
                .text_size(pal.fs(12.0))
                .text_color(pal.muted)
                .child(t(
                    lang,
                    "Không có emoji khớp — dán emoji bất kỳ và nhấn Gửi",
                    "No matching emoji — paste any emoji and press Send",
                )),
        );
    } else {
        for (row_i, chunk) in items.chunks(cols).enumerate() {
            let mut row = div().flex().items_center().gap(px(4.0)).w_full();
            for (col_i, item) in chunk.iter().enumerate() {
                let canon_c = canonical_reaction_icon(&item.code);
                let in_bar = personal_bar
                    .iter()
                    .any(|x| canonical_reaction_icon(x) == canon_c);
                let code_click = item.code.clone();
                let code_def = item.code.clone();
                let tip_s = SharedString::from(item.tip.clone());

                let mut tile = div()
                    .id(SharedString::from(format!("qr-ex-{row_i}-{col_i}")))
                    .relative()
                    .flex_1()
                    .h(px(36.0))
                    .rounded(px(Radius::SM))
                    .bg(if customize_bar && in_bar {
                        pal.accent_soft
                    } else {
                        pal.surface2
                    })
                    .border_1()
                    .border_color(if customize_bar && in_bar {
                        pal.accent
                    } else {
                        pal.border
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .tooltip(move |window, cx| Tooltip::new(tip_s.clone()).build(window, cx))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Right, move |_, _, cx| {
                        cx.stop_propagation();
                        actions::reaction::set_quick_react_default_only(code_def.clone(), cx);
                    })
                    .on_click({
                        let target_click = target.clone();
                        move |_, _, cx| {
                            cx.stop_propagation();
                            if customize_bar {
                                actions::reaction::toggle_personal_quick_react(
                                    code_click.clone(),
                                    cx,
                                );
                            } else {
                                let resolved = target_click.resolve_idx(cx);
                                close_active_popovers(cx);
                                if let Some(msg_idx) = resolved {
                                    actions::reaction::pick_reaction(
                                        msg_idx,
                                        code_click.clone(),
                                        cx,
                                    );
                                }
                            }
                        }
                    })
                    .child(render_catalog_tile_glyph(&item.code, &item.sprite_pos, cx));

                if customize_bar && in_bar {
                    tile = tile.child(
                        div()
                            .absolute()
                            .top(px(2.0))
                            .right(px(2.0))
                            .size(px(13.0))
                            .rounded_full()
                            .bg(pal.accent)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(IconKind::Check, 8.0, pal.accent_ink)),
                    );
                }
                row = row.child(tile);
            }
            for _ in chunk.len()..cols {
                row = row.child(div().flex_1().h(px(36.0)));
            }
            grid_col = grid_col.child(row);
        }
    }

    let mut scroll_box = div()
        .id("qr-emoji-scroll")
        .w_full()
        .max_h(px(EXPANDED_GRID_MAX_H as f32))
        .overflow_y_scroll()
        .pr(px(2.0))
        .child(grid_col);
    if let Some(handle) = scroll_handle {
        scroll_box = scroll_box.track_scroll(handle);
    }
    scroll_box.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use zalo_content::reaction::OFFICIAL_REACTIONS;

    #[test]
    fn official_catalog_matches_all_82_official_reactions() {
        assert_eq!(OFFICIAL_REACTION_CATALOG.len(), 82);
        let catalog_codes: HashSet<&str> = OFFICIAL_REACTION_CATALOG
            .iter()
            .map(|(c, _, _)| *c)
            .collect();
        let official_codes: HashSet<&str> = OFFICIAL_REACTIONS.iter().map(|(_, c, _)| *c).collect();
        assert_eq!(catalog_codes.len(), 82);
        assert_eq!(catalog_codes, official_codes);
    }

    #[test]
    fn all_emojis_filter_omits_unresolved_colon_shortcodes() {
        let entries = vec![
            domain::EmojiEntry {
                index: 146,
                code: ":fire:".into(),
                pos: "10% 10%".into(),
            },
            domain::EmojiEntry {
                index: 147,
                code: ":unresolved_party:".into(),
                pos: "20% 20%".into(),
            },
            domain::EmojiEntry {
                index: 148,
                code: ":christmas_tree:".into(),
                pos: "16% 70%".into(),
            },
            domain::EmojiEntry {
                index: 149,
                code: ":snowman:".into(),
                pos: "2% 7.5%".into(),
            },
            domain::EmojiEntry {
                index: 150,
                code: ":gift:".into(),
                pos: "16% 62.5%".into(),
            },
            domain::EmojiEntry {
                index: 2000,
                code: "🔥".into(),
                pos: "10% 10%".into(),
            },
        ];
        let items = filter_all_emoji_entries(&entries, "");
        let send_codes: Vec<&str> = items.iter().map(|(s, _, _)| s.as_str()).collect();
        assert!(send_codes.contains(&"🔥"));
        assert!(send_codes.contains(&":christmas_tree:"));
        assert!(send_codes.contains(&":snowman:"));
        assert!(send_codes.contains(&":gift:"));
        assert!(!send_codes.contains(&":unresolved_party:"));

        let filtered = filter_all_emoji_entries(&entries, "fire");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].0, "🔥");
        assert_eq!(filtered[0].2, "10% 10%");
    }
}
