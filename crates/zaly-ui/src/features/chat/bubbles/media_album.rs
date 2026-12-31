//! Multi-image / video album grid bubble rendering.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ElementId, FontWeight, ImageSource, MouseButton, ObjectFit, SharedString, div,
    img, px,
};
use gpui_component::tooltip::Tooltip;
use zalo_content::preview::{file_name_hint, media_dims, media_src};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zalo_domain::model::media::MediaFailureKind;
use zaly_state::{AppRegistry, actions};

use crate::design::format::{hash_text_seed, is_placeholder_text, local_offset_for};
use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{
    failure_kind_of_cropped, request_cropped_image, retry_failed_src,
};
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale};
use crate::features::chat::rows::media_run_for_idx;

use super::meta::photo_caption_of_msg;
use super::text::{MentionRichTextProps, render_mention_rich_text};

/// Partition album image indices into rows filling 100% of frame width.
fn album_row_plan(count: usize, first_is_wide: bool) -> Vec<(usize, f32)> {
    match count {
        0 => Vec::new(),
        1 => vec![(1, 240.0)],
        2 => vec![(2, if first_is_wide { 186.0 } else { 236.0 })],
        3 => {
            if first_is_wide {
                vec![(1, 196.0), (2, 162.0)]
            } else {
                vec![(3, 174.0)]
            }
        }
        4 => vec![(2, 162.0), (2, 162.0)],
        5 => vec![(2, 164.0), (3, 128.0)],
        n => {
            let mut rows = Vec::new();
            let mut rem = n;
            if rem % 3 == 1 && rem >= 4 {
                rows.push((2, 156.0));
                rows.push((2, 156.0));
                rem -= 4;
            } else if rem % 3 == 2 {
                rows.push((2, 156.0));
                rem -= 2;
            }
            while rem >= 3 {
                rows.push((3, 124.0));
                rem -= 3;
            }
            if rem > 0 {
                rows.push((rem, 156.0));
            }
            rows
        }
    }
}

pub(super) struct PhotoAlbumProps<'a> {
    pub photos: &'a [domain::Message],
    pub run: &'a [usize],
    pub member_index: &'a domain::GroupMemberIndex,
    pub msg_idx: usize,
    pub bubble_max_w: f32,
    pub pal: Palette,
    pub font_px: f32,
}

pub(super) fn render_photo_album(
    props: PhotoAlbumProps<'_>,
    window: &mut gpui::Window,
    cx: &mut App,
) -> AnyElement {
    let photos = props.photos;
    let pal = props.pal;
    let scale = window.scale_factor();
    let total_w: f32 = 368.0f32.min(props.bubble_max_w).max(200.0);
    const GAP: f32 = 2.0;

    let count = photos.len();
    let first_is_wide = photos
        .first()
        .and_then(|pm| media_dims(&pm.raw))
        .is_some_and(|(dw, dh)| dw > 0 && dh > 0 && (dw as f32) > (dh as f32) * 1.12);

    let (active_tid, lang) = {
        let reg = AppRegistry::get(cx);
        (
            reg.conversation.read(cx).active.clone().unwrap_or_default(),
            reg.lang(cx),
        )
    };

    let row_plan = album_row_plan(count, first_is_wide);
    let mut grid = div().w(px(total_w)).flex().flex_col().gap(px(GAP));

    let mut album_caption = String::new();
    let mut album_mentions: Vec<domain::MentionSpan> = Vec::new();
    let mut album_items: Vec<(String, String)> = Vec::with_capacity(count);
    let mut album_urls: Vec<String> = Vec::with_capacity(count);
    let mut cursor = 0usize;
    for (row_idx, (row_cols, row_h)) in row_plan.into_iter().enumerate() {
        if cursor >= count || row_cols == 0 {
            break;
        }
        let end = (cursor + row_cols).min(count);
        let actual_cols = end - cursor;
        let total_gap = GAP * (actual_cols.saturating_sub(1) as f32);
        let base_w = ((total_w - total_gap) / (actual_cols as f32)).floor();
        let mut used_w = 0.0f32;
        let mut row_el = div().w(px(total_w)).flex().items_center().gap(px(GAP));

        for (ci, pm) in photos[cursor..end].iter().enumerate() {
            let pi = cursor + ci;
            let tile_w = if ci + 1 == actual_cols {
                (total_w - total_gap - used_w).max(base_w)
            } else {
                used_w += base_w;
                base_w
            };
            let cap = photo_caption_of_msg(pm);
            if !cap.trim().is_empty() && !is_placeholder_text(&cap) {
                album_caption = cap;
                album_mentions = pm.mentions.clone();
            }
            let Some(att) = pm.attachment.as_ref() else {
                continue;
            };
            let ms = media_src(&att.kind, &att.thumb, &att.url, &att.href);
            let is_video = att.kind == "video" || ms.video;
            let thumb = if is_video && !ms.poster.is_empty() {
                ms.poster.clone()
            } else if !ms.preview.is_empty() {
                ms.preview.clone()
            } else if !ms.full.is_empty() {
                ms.full.clone()
            } else if !att.thumb.trim().is_empty() {
                att.thumb.trim().to_string()
            } else {
                att.url.trim().to_string()
            };
            let full = if !ms.full.is_empty() {
                ms.full.clone()
            } else {
                thumb.clone()
            };
            let rot = {
                let ov = AppRegistry::get(cx).overlay.read(cx);
                let d = ov.media_rot_of(&full);
                if d == 0 { ov.media_rot_of(&thumb) } else { d }
            };
            let click_full = full.clone();
            let click_thumb = thumb.clone();
            let click_tid = active_tid.clone();
            let click_msg_id = pm.id.clone();
            let click_cli_id = pm.cli_id.clone();
            let save_name =
                file_name_hint(if is_video { "video" } else { "image" }, &att.title, &full);
            if !full.trim().is_empty() {
                album_urls.push(full.clone());
                album_items.push((full.clone(), save_name));
            }
            let tile_msg_idx = props.run.get(pi).copied().unwrap_or(props.msg_idx);
            let seed = hash_text_seed(&format!("{}-{}-{}", pm.id, pi, full));

            let r_tl = if row_idx == 0 && ci == 0 {
                px(13.0)
            } else {
                px(0.0)
            };
            let r_tr = if row_idx == 0 && ci + 1 == actual_cols {
                px(13.0)
            } else {
                px(0.0)
            };
            let allow_img = thumb.starts_with("https://") || (pm.mine && pm.pending);
            let phys_w = (tile_w * scale).round().max(64.0) as u32;
            let phys_h = (row_h * scale).round().max(64.0) as u32;
            let cropped_img = if allow_img {
                request_cropped_image(&thumb, phys_w, phys_h, rot, cx)
            } else {
                None
            };
            let tile_failure = if allow_img && cropped_img.is_none() {
                failure_kind_of_cropped(&thumb, phys_w, phys_h, rot, cx)
            } else {
                None
            };
            let tile_img: AnyElement = if let Some(arc_img) = cropped_img {
                img(ImageSource::Render(arc_img))
                    .w(px(tile_w))
                    .h(px(row_h))
                    .rounded_tl(r_tl)
                    .rounded_tr(r_tr)
                    .object_fit(ObjectFit::Cover)
                    .into_any_element()
            } else if tile_failure == Some(MediaFailureKind::Expired) {
                div()
                    .w(px(tile_w))
                    .h(px(row_h))
                    .rounded_tl(r_tl)
                    .rounded_tr(r_tr)
                    .bg(pal.surface2)
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(4.0))
                    .child(icon(
                        if is_video {
                            IconKind::Video
                        } else {
                            IconKind::Image
                        },
                        18.0,
                        pal.muted,
                    ))
                    .child(
                        div()
                            .px(px(6.0))
                            .py(px(2.0))
                            .rounded(px(Radius::XS))
                            .bg(pal.amber_alpha(0.16))
                            .text_size(pal.fs(TypeScale::MICRO))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.amber_fg)
                            .child(t(lang, "Đã hết hạn", "Expired")),
                    )
                    .into_any_element()
            } else if tile_failure == Some(MediaFailureKind::Transient) {
                let retry_thumb = thumb.clone();
                div()
                    .w(px(tile_w))
                    .h(px(row_h))
                    .rounded_tl(r_tl)
                    .rounded_tr(r_tr)
                    .bg(pal.surface2)
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(4.0))
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "alb-retry-{seed:x}"
                            ))))
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(Radius::SM))
                            .bg(pal.surface3)
                            .border_1()
                            .border_color(pal.border_strong)
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(pal.fs(TypeScale::CAPTION))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text)
                            .cursor_pointer()
                            .hover(move |s| s.bg(pal.accent_soft))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                retry_failed_src(&retry_thumb, cx);
                                window.refresh();
                            })
                            .child(icon(IconKind::RotateCw, 11.0, pal.accent_fg))
                            .child(t(lang, "Tải lại", "Retry")),
                    )
                    .into_any_element()
            } else {
                div()
                    .w(px(tile_w))
                    .h(px(row_h))
                    .rounded_tl(r_tl)
                    .rounded_tr(r_tr)
                    .bg(pal.surface2)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(icon(IconKind::Image, 20.0, pal.faint))
                    .into_any_element()
            };

            let mut tile = div()
                .id(ElementId::Name(SharedString::from(format!("alb-{seed:x}"))))
                .relative()
                .w(px(tile_w))
                .h(px(row_h))
                .rounded_tl(r_tl)
                .rounded_tr(r_tr)
                .flex_shrink_0()
                .overflow_hidden()
                .cursor_pointer()
                .tooltip(move |window, cx| {
                    Tooltip::new(t(
                        lang,
                        "Bấm để xem · Chuột phải để mở tuỳ chọn",
                        "Click to view · Right-click for options",
                    ))
                    .build(window, cx)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, move |ev, _, cx| {
                    cx.stop_propagation();
                    let x = f32::from(ev.position.x) as f64;
                    let y = f32::from(ev.position.y) as f64;
                    crate::features::overlays::menus::open_message_menu_single_tile(
                        tile_msg_idx,
                        x,
                        y,
                        cx,
                    );
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    actions::media::open_media_lightbox(
                        click_full.clone(),
                        click_thumb.clone(),
                        is_video,
                        click_tid.clone(),
                        click_msg_id.clone(),
                        click_cli_id.clone(),
                        cx,
                    );
                })
                .child(tile_img);

            if is_video {
                if tile_failure.is_none() {
                    tile = tile.child(
                        div()
                            .absolute()
                            .top_0()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .rounded_tl(r_tl)
                            .rounded_tr(r_tr)
                            .bg(pal.black_alpha(0.25))
                            .hover(move |s| s.bg(pal.black_alpha(0.38)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .size(px(34.0))
                                    .rounded_full()
                                    .bg(pal.media_badge_bg())
                                    .border_1()
                                    .border_color(pal.white_alpha(0.35))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon(IconKind::Play, 15.0, pal.white())),
                            ),
                    );
                }
            } else if tile_failure.is_none() {
                tile = tile.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .rounded_tl(r_tl)
                        .rounded_tr(r_tr)
                        .bg(gpui::transparent_black())
                        .hover(move |s| s.bg(pal.black_alpha(0.12))),
                );
            }

            row_el = row_el.child(tile);
        }
        grid = grid.child(row_el);
        cursor = end;
    }

    let mut wrap = div().w(px(total_w)).flex().flex_col().child(grid);
    if !album_items.is_empty() {
        let album_key = actions::media::album_save_key(&active_tid, &album_urls);
        let is_saved = !album_key.is_empty()
            && AppRegistry::get(cx)
                .chat
                .read(cx)
                .saved_albums
                .contains_key(&album_key);
        let album_seed = hash_text_seed(&album_key);
        let save_all_lbl = if is_saved {
            t(lang, "Đã lưu · Mở thư mục", "Saved · Open folder").to_string()
        } else if lang.is_en() {
            format!("Save all ({})", album_items.len())
        } else {
            format!("Lưu tất cả ({})", album_items.len())
        };
        let tid_dl = active_tid.clone();
        let key_dl = album_key.clone();
        let title_dl = album_caption.clone();
        let items_dl = album_items.clone();
        let key_open = album_key.clone();

        let tid_pick = active_tid;
        let key_pick = album_key;
        let items_pick = album_items;

        wrap = wrap.child(
            div()
                .w(px(total_w))
                .px(px(10.0))
                .pt(px(7.0))
                .pb(px(if album_caption.is_empty() { 4.0 } else { 0.0 }))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "alb-save-all-{album_seed:x}"
                        ))))
                        .px(px(9.0))
                        .py(px(4.5))
                        .rounded(px(Radius::SM))
                        .bg(if is_saved {
                            pal.green_alpha(0.16)
                        } else {
                            pal.surface2
                        })
                        .border_1()
                        .border_color(if is_saved {
                            pal.green_alpha(0.45)
                        } else {
                            pal.border_strong
                        })
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(if is_saved { pal.green } else { pal.text })
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            if is_saved {
                                actions::media::open_saved_album_folder(key_open.clone(), cx);
                            } else {
                                actions::media::save_album_to_downloads(
                                    tid_dl.clone(),
                                    key_dl.clone(),
                                    title_dl.clone(),
                                    items_dl.clone(),
                                    cx,
                                );
                            }
                        })
                        .child(icon(
                            if is_saved {
                                IconKind::Folder
                            } else {
                                IconKind::Download
                            },
                            12.5,
                            if is_saved { pal.green } else { pal.accent_fg },
                        ))
                        .child(save_all_lbl),
                )
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "alb-save-pick-{album_seed:x}"
                        ))))
                        .px(px(9.0))
                        .py(px(4.5))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .flex()
                        .items_center()
                        .gap(px(5.0))
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text2)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            actions::media::save_album_to_picked_folder(
                                tid_pick.clone(),
                                key_pick.clone(),
                                items_pick.clone(),
                                cx,
                            );
                        })
                        .child(icon(IconKind::FolderPlus, 12.5, pal.muted))
                        .child(t(lang, "Lưu vào thư mục…", "Save album to folder…")),
                ),
        );
    }
    if !album_caption.is_empty() {
        wrap = wrap.child(
            div()
                .w(px(total_w))
                .px(px(12.0))
                .pt(px(9.0))
                .pb(px(2.0))
                .child(render_mention_rich_text(
                    MentionRichTextProps {
                        text: &album_caption,
                        mentions: &album_mentions,
                        member_index: props.member_index,
                        font_px: props.font_px,
                        max_inner_w: (total_w - 24.0).max(140.0),
                        color: pal.text,
                        pal,
                        msg_idx: props.msg_idx,
                    },
                    window,
                    cx,
                )),
        );
    }
    wrap.into_any_element()
}

/// Download all items in an album run (`run.len() > 1`) via `save_album_to_downloads`,
/// or fall back to single-item `download_msg_media`.
pub fn save_album_or_msg_media(idx: usize, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let offset = local_offset_for(Some(cx));
    let (active_tid, album_caption, album_urls, album_items, single_fallback) = {
        let conv = reg.conversation.read(cx);
        let tid = conv.active.clone().unwrap_or_default();
        let is_group = conv.active_thread().is_some_and(|t| t.group);
        let ch = reg.chat.read(cx);
        let run = media_run_for_idx(&ch.messages, is_group, idx, offset);
        if run.len() > 1 {
            let mut caption = String::new();
            let mut urls = Vec::new();
            let mut items = Vec::new();
            for ri in run {
                let Some(pm) = ch.messages.get(ri) else {
                    continue;
                };
                let cap = photo_caption_of_msg(pm);
                if !cap.trim().is_empty() && !is_placeholder_text(&cap) {
                    caption = cap;
                }
                let Some(att) = pm.attachment.as_ref() else {
                    continue;
                };
                let ms = media_src(&att.kind, &att.thumb, &att.url, &att.href);
                let is_video = att.kind == "video" || ms.video;
                let full = if !ms.full.is_empty() {
                    ms.full.clone()
                } else if !ms.preview.is_empty() {
                    ms.preview.clone()
                } else if !att.url.trim().is_empty() {
                    att.url.trim().to_string()
                } else {
                    att.thumb.trim().to_string()
                };
                if !full.trim().is_empty() {
                    let save_name =
                        file_name_hint(if is_video { "video" } else { "image" }, &att.title, &full);
                    urls.push(full.clone());
                    items.push((full, save_name));
                }
            }
            (tid, caption, urls, items, None)
        } else {
            let single = ch.messages.get(idx).map(|m| {
                (
                    actions::chat_helpers::pick_media_url(m),
                    actions::chat_helpers::media_file_name(m),
                )
            });
            (tid, String::new(), Vec::new(), Vec::new(), single)
        }
    };

    if !album_items.is_empty() {
        let album_key = actions::media::album_save_key(&active_tid, &album_urls);
        actions::media::save_album_to_downloads(
            active_tid,
            album_key,
            album_caption,
            album_items,
            cx,
        );
    } else if let Some((url, fname)) = single_fallback
        && !url.trim().is_empty()
    {
        actions::media::download_msg_media(url, fname, cx);
    }
}
