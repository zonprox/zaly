//! Trending/search GIF masonry grid (static frame 0 thumbnails unless hovered).

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, ImageSource, ObjectFit, RenderImage, SharedString, div, img,
    px,
};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::actions;
use zaly_state::media_cache::MediaCache;

use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{
    clear_gif_hover_frames, request_gif_hover_frames, request_image,
};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::helpers::stub_text;
use super::view::PickerView;

pub(super) struct GifTabState<'a> {
    pub items: &'a [domain::GifItem],
    pub loading: bool,
    pub err: &'a str,
    pub kw: &'a str,
}

impl PickerView {
    pub(super) fn render_gif_tab(
        &self,
        gif: GifTabState<'_>,
        big: bool,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let GifTabState {
            items,
            loading,
            err,
            kw,
        } = gif;
        if loading && items.is_empty() {
            return stub_text(t(lang, "Đang tải kho GIF…", "Loading GIFs…"), pal);
        }
        if !err.is_empty() && items.is_empty() {
            let retry_kw = kw.to_string();
            return div()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(8.0))
                .py(px(28.0))
                .px(px(12.0))
                .child(
                    div()
                        .text_size(pal.fs(12.0))
                        .text_color(pal.muted)
                        .text_center()
                        .child(format!(
                            "{}: {err}",
                            t(lang, "Không tải được kho GIF", "Failed to load GIFs")
                        )),
                )
                .child(
                    div()
                        .id("gif-retry")
                        .px(px(12.0))
                        .py(px(5.0))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(pal.border)
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.text)
                        .cursor_pointer()
                        .hover(move |s| s.bg(pal.surface3))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            actions::picker::load_gifs(retry_kw.clone(), cx);
                        })
                        .child(t(lang, "Thử lại", "Retry")),
                )
                .into_any_element();
        }
        if items.is_empty() {
            return stub_text(
                t(lang, "Không có GIF khớp từ khoá.", "No matching GIFs."),
                pal,
            );
        }

        // Masonry layout keeping thumbnails as static frame 0 unless hovered.
        let cols: usize = if big { 3 } else { 2 };
        let col_w: f32 = if big { 166.0 } else { 174.0 };
        let mut columns: Vec<Vec<(usize, &domain::GifItem, f32)>> = vec![Vec::new(); cols];
        let mut col_heights: Vec<f32> = vec![0.0; cols];

        for (idx, g) in items.iter().enumerate() {
            let src = if !g.preview.is_empty() {
                g.preview.as_str()
            } else {
                g.url.as_str()
            };
            let (nw, nh) = if let Some(cached) = cx
                .try_global::<MediaCache>()
                .and_then(|mc| mc.get_cached(src, 240, 0))
            {
                let sz = cached.size(0);
                ((sz.width.0 as f32).max(1.0), (sz.height.0 as f32).max(1.0))
            } else if g.width > 0 && g.height > 0 {
                (g.width as f32, g.height as f32)
            } else {
                (174.0, 128.0)
            };
            let tile_h = ((col_w * nh) / nw).clamp(72.0, 260.0).round();
            let best_col = col_heights
                .iter()
                .enumerate()
                .min_by(|a, b| a.1.partial_cmp(b.1).unwrap_or(std::cmp::Ordering::Equal))
                .map(|(i, _)| i)
                .unwrap_or(0);
            columns[best_col].push((idx, g, tile_h));
            col_heights[best_col] += tile_h + 6.0;
        }

        let mut masonry = div().flex().items_start().gap(px(6.0)).w_full();

        for (col_idx, col_items) in columns.into_iter().enumerate() {
            let mut col_div = div()
                .id(SharedString::from(format!("gif-col-{col_idx}")))
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(6.0));

            for (idx, g, tile_h) in col_items {
                let gif = g.clone();
                let src = if !g.preview.is_empty() {
                    g.preview.clone()
                } else {
                    g.url.clone()
                };
                let tile_key = format!("gif-{idx}-{}", g.id);
                let is_hovered = self
                    .hovered_gif
                    .as_ref()
                    .is_some_and(|(k, _, _)| k == &tile_key);

                let display_img: Option<Arc<RenderImage>> = if is_hovered {
                    if let Some(sf) = request_gif_hover_frames(&src, 240, cx) {
                        let elapsed = self
                            .hovered_gif
                            .as_ref()
                            .map(|(_, t0, _)| t0.elapsed().as_millis() as u64)
                            .unwrap_or(0);
                        let step = (sf.delay_ms as u64).max(50);
                        let fi = ((elapsed / step) as usize) % sf.frames.len().max(1);
                        sf.frames.get(fi).cloned()
                    } else {
                        request_image(&src, 240, 0, cx)
                    }
                } else {
                    request_image(&src, 240, 0, cx)
                };

                let inner: AnyElement = if let Some(arc_img) = display_img {
                    img(ImageSource::Render(arc_img))
                        .w_full()
                        .h(px(tile_h))
                        .rounded(px(Radius::SM))
                        .object_fit(ObjectFit::Cover)
                        .into_any_element()
                } else {
                    div()
                        .w_full()
                        .h(px(tile_h))
                        .rounded(px(Radius::SM))
                        .bg(pal.surface2)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(IconKind::Image, 20.0, pal.faint))
                        .into_any_element()
                };

                let hover_key = tile_key.clone();
                col_div = col_div.child(
                    div()
                        .id(SharedString::from(tile_key))
                        .w_full()
                        .h(px(tile_h))
                        .rounded(px(Radius::SM))
                        .overflow_hidden()
                        .bg(pal.surface2)
                        .border_1()
                        .border_color(if is_hovered { pal.accent } else { pal.border })
                        .cursor_pointer()
                        .on_hover(cx.listener(move |this, hovering: &bool, _window, cx| {
                            if *hovering {
                                let generation = this
                                    .hovered_gif
                                    .as_ref()
                                    .map(|(_, _, g)| g.wrapping_add(1))
                                    .unwrap_or(1);
                                this.hovered_gif =
                                    Some((hover_key.clone(), Instant::now(), generation));
                                cx.notify();
                                cx.spawn(async move |weak, cx| {
                                    for _ in 0..80 {
                                        cx.background_executor()
                                            .timer(Duration::from_millis(85))
                                            .await;
                                        let keep = weak
                                            .update(cx, |v, cx| {
                                                let active = v
                                                    .hovered_gif
                                                    .as_ref()
                                                    .is_some_and(|(_, _, g)| *g == generation);
                                                if active {
                                                    cx.notify();
                                                }
                                                active
                                            })
                                            .unwrap_or(false);
                                        if !keep {
                                            break;
                                        }
                                    }
                                })
                                .detach();
                            } else if this
                                .hovered_gif
                                .as_ref()
                                .is_some_and(|(k, _, _)| k == &hover_key)
                            {
                                this.hovered_gif = None;
                                clear_gif_hover_frames(cx);
                                cx.notify();
                            }
                        }))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            clear_gif_hover_frames(cx);
                            actions::picker::send_gif_now(gif.clone(), cx);
                        })
                        .child(inner),
                );
            }

            masonry = masonry.child(col_div);
        }

        masonry.into_any_element()
    }
}
