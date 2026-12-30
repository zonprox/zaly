//! Shared constants, layout dimensions, and pure sticker/emoji helpers for the picker.

use std::collections::HashMap;

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, ImageSource, ObjectFit, SharedString, div, img, px};
use zalo_domain::model as domain;

use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::request_image;
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, p};

pub const SEARCH_DEBOUNCE_MS: u64 = 180;
pub const STORE_PAGE_STEP: usize = 48;
pub const THUMB_W: u32 = 130;

pub const PICKER_W_NORMAL: f32 = 380.0;
pub const PICKER_H_NORMAL: f32 = 430.0;
pub const PICKER_W_BIG: f32 = 540.0;
pub const PICKER_H_BIG: f32 = 560.0;

pub(super) fn pack_display_name(
    id: i64,
    mine: &[domain::StickerPack],
    store: &[domain::StickerPack],
) -> String {
    if let Some(p) = mine.iter().find(|p| p.id == id)
        && !p.name.trim().is_empty()
    {
        return p.name.clone();
    }
    if let Some(p) = store.iter().find(|p| p.id == id)
        && !p.name.trim().is_empty()
    {
        return p.name.clone();
    }
    format!("Pack {id}")
}

pub(super) fn group_hits_by_pack(
    hits: &[domain::StickerHit],
) -> Vec<(i64, Vec<domain::StickerHit>)> {
    let mut out: Vec<(i64, Vec<domain::StickerHit>)> = Vec::new();
    for h in hits {
        if h.id <= 0 {
            continue;
        }
        let Some(group) = out.iter_mut().find(|(cat, _)| *cat == h.cat_id) else {
            out.push((h.cat_id, vec![h.clone()]));
            continue;
        };
        if !group.1.iter().any(|x| x.id == h.id) {
            group.1.push(h.clone());
        }
    }
    out
}

pub(super) fn pack_thumb_src(
    p: &domain::StickerPack,
    pack_hits: &HashMap<i64, Vec<domain::StickerHit>>,
) -> String {
    pack_hits
        .get(&p.id)
        .and_then(|v| v.first())
        .map(|h| h.thumb_src(THUMB_W))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| p.preview_img().to_string())
}

pub(super) fn render_contain_thumb(
    src: &str,
    size_px: f32,
    fallback_letter: Option<&str>,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    if let Some(arc_img) = request_image(src, THUMB_W, 0, cx) {
        div()
            .size(px(size_px))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .child(
                img(ImageSource::Render(arc_img))
                    .size(px(size_px))
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element()
    } else if let Some(letter) = fallback_letter.filter(|s| !s.is_empty()) {
        div()
            .size(px(size_px))
            .rounded(px(Radius::SM))
            .bg(pal.surface3)
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .text_size(p((size_px * 0.42).round().clamp(11.0, 20.0)))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(pal.text2)
            .child(letter.to_string())
            .into_any_element()
    } else {
        let ico_sz = (size_px * 0.34).clamp(14.0, 26.0);
        div()
            .size(px(size_px))
            .rounded(px(Radius::MD))
            .bg(pal.surface2)
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .child(icon(IconKind::Sticker, ico_sz, pal.faint))
            .into_any_element()
    }
}

pub(super) fn stub_text(msg: impl Into<SharedString>, pal: Palette) -> AnyElement {
    div()
        .w_full()
        .py(px(28.0))
        .px(px(12.0))
        .flex()
        .items_center()
        .justify_center()
        .text_size(pal.fs(12.0))
        .text_color(pal.muted)
        .text_center()
        .child(msg.into())
        .into_any_element()
}
