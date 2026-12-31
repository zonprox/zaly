//! Shared media, file, and link archive views inside the Info panel.

use std::collections::{HashMap, HashSet};

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, FontWeight, Hsla, MouseButton, SharedString, div, px};
use gpui_component::input::Input;
use gpui_component::tooltip::Tooltip;
use zalo_content::preview::{file_name_hint, media_src};
use zalo_content::text::links::host_of;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions, runtime};

use crate::design::format::{fmt_rel_time, fmt_size, local_offset_for};
use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{AsyncImgProps, render_async_img};
use crate::design::primitives::privacy::{
    AntiPeekFlags, mask_content_area, mask_content_area_full, masked_media_placeholder,
};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::panel::InfoPanelView;
use super::{extract_links, is_user_shared_link, is_video_media, photo_hint};

pub(super) struct ArchiveViewData<'a> {
    pub media: &'a domain::MediaArchive,
    pub all_links: &'a [domain::MediaLink],
    pub saved_files: &'a HashMap<String, String>,
    pub downloading: &'a HashSet<String>,
    pub is_overlay: bool,
    pub live_vw: f32,
    pub sidebar_collapsed: bool,
}

pub(crate) fn adaptive_media_grid_cols(avail_w: f32) -> usize {
    if !avail_w.is_finite() || avail_w <= 320.0 {
        3
    } else if avail_w <= 430.0 {
        4
    } else if avail_w <= 530.0 {
        5
    } else {
        6
    }
}

pub(crate) fn adaptive_media_thumb_bucket(cell_size: f32) -> u32 {
    if !cell_size.is_finite() || cell_size <= 120.0 {
        240
    } else {
        320
    }
}

fn ext_badge_color(ext: &str, pal: Palette) -> Hsla {
    match ext.to_ascii_uppercase().as_str() {
        "PDF" => pal.danger,
        "DOC" | "DOCX" | "TXT" | "MD" => pal.accent,
        "XLS" | "XLSX" | "CSV" => pal.green,
        "PPT" | "PPTX" => pal.amber,
        "ZIP" | "RAR" | "7Z" | "TAR" | "GZ" => pal.purple,
        _ => pal.accent_fg,
    }
}

pub(super) fn collect_all_links(
    media: &domain::MediaArchive,
    messages: &[domain::Message],
) -> Vec<domain::MediaLink> {
    let mut out: Vec<domain::MediaLink> = media
        .links
        .iter()
        .filter(|l| is_user_shared_link(&l.url))
        .cloned()
        .collect();
    let mut seen: HashSet<String> = out.iter().map(|x| x.url.clone()).collect();
    for l in extract_links(messages, 64) {
        if seen.insert(l.url.clone()) {
            let parsed_host = host_of(&l.url);
            let clean_host = parsed_host.trim_start_matches("www.").to_ascii_lowercase();
            let host = if clean_host.is_empty() {
                l.label.clone()
            } else {
                clean_host
            };
            out.push(domain::MediaLink {
                url: l.url,
                title: l.label,
                host,
                thumb: String::new(),
                ts: 0,
            });
        }
    }
    out
}

fn open_or_download_archive_file(url: String, hint: String, local_path: String, cx: &mut App) {
    if !local_path.trim().is_empty() && runtime::is_openable_local(&local_path) {
        runtime::reveal_in_folder(&local_path);
        return;
    }
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || url.trim().is_empty() {
        return;
    }
    if let Some(existing) = reg.chat.read(cx).saved_files.get(&url).cloned()
        && runtime::is_openable_local(&existing)
    {
        runtime::reveal_in_folder(&existing);
        return;
    }
    actions::media::save_archive_file_for_thread(url, hint, cx);
}

impl InfoPanelView {
    pub(super) fn render_adaptive_photo_grid(
        &self,
        photos: &[domain::MediaPhoto],
        limit: usize,
        avail_w: f32,
        pal: Palette,
        cx: &mut App,
    ) -> AnyElement {
        const GAP: f32 = 5.0;
        let cols = adaptive_media_grid_cols(avail_w);
        let cell_size = ((avail_w - GAP * (cols - 1) as f32) / cols as f32)
            .floor()
            .max(56.0);
        let thumb_bucket = adaptive_media_thumb_bucket(cell_size);
        let flags = AntiPeekFlags::from_app(cx);
        let active_tid = AppRegistry::get(cx)
            .conversation
            .read(cx)
            .active
            .clone()
            .unwrap_or_default();
        let slice = &photos[..photos.len().min(limit)];
        let mut col = div().flex().flex_col().gap(px(GAP));
        for (row_i, chunk) in slice.chunks(cols).enumerate() {
            let mut row = div().flex().items_center().gap(px(GAP));
            for (ci, p) in chunk.iter().enumerate() {
                let idx = row_i * cols + ci;
                let hint = photo_hint(&p.kind);
                let ms = media_src(hint, &p.thumb, &p.url, &p.href);
                let preview = if ms.preview.is_empty() {
                    ms.full.clone()
                } else {
                    ms.preview.clone()
                };
                let is_vid = is_video_media(&p.kind, &p.url, &p.href, ms.video);
                let full_u = ms.full;
                let prev_u = preview.clone();
                let tid_click = active_tid.clone();

                let mut thumb_inner = div().relative().size_full().child(render_async_img(
                    AsyncImgProps {
                        src: &preview,
                        width_hint: thumb_bucket,
                        rot: 0,
                        w: cell_size,
                        h: cell_size,
                        radius: Radius::SM,
                        pal,
                    },
                    cx,
                ));

                if is_vid {
                    thumb_inner = thumb_inner.child(
                        div()
                            .absolute()
                            .inset_0()
                            .bg(pal.black_alpha(0.16))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .size(px(32.0))
                                    .rounded_full()
                                    .bg(pal.black_alpha(0.62))
                                    .border_1()
                                    .border_color(pal.white_alpha(0.85))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .pl(px(2.0))
                                    .child(icon(IconKind::Play, 14.0, pal.white())),
                            ),
                    );
                } else if hint == "gif" {
                    thumb_inner = thumb_inner.child(
                        div()
                            .absolute()
                            .bottom(px(4.0))
                            .right(px(4.0))
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(Radius::XS))
                            .bg(pal.media_badge_bg())
                            .text_size(pal.fs(10.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(pal.white())
                            .child("GIF"),
                    );
                }
                let masked_thumb = mask_content_area(
                    thumb_inner.into_any_element(),
                    flags.hide_info,
                    "prv-info-body",
                    0.0,
                    Some(masked_media_placeholder(pal, Radius::SM, 18.0)),
                );
                let cell = div()
                    .id(SharedString::from(format!("info-ph-{idx}")))
                    .relative()
                    .w(px(cell_size))
                    .h(px(cell_size))
                    .rounded(px(Radius::SM))
                    .overflow_hidden()
                    .bg(pal.surface2)
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::media::open_media_lightbox(
                            full_u.clone(),
                            prev_u.clone(),
                            is_vid,
                            tid_click.clone(),
                            String::new(),
                            String::new(),
                            cx,
                        );
                    })
                    .child(masked_thumb);
                row = row.child(cell);
            }
            col = col.child(row);
        }
        col.into_any_element()
    }

    pub(super) fn render_file_row(
        &self,
        idx: usize,
        f: &domain::MediaFile,
        saved_files: &HashMap<String, String>,
        downloading: &HashSet<String>,
        lang: Lang,
        pal: Palette,
        cx: &App,
    ) -> AnyElement {
        let flags = AntiPeekFlags::from_app(cx);
        let offset = local_offset_for(Some(cx));
        let ext = if f.ext.is_empty() {
            "FILE"
        } else {
            f.ext.as_str()
        };
        let badge_bg = ext_badge_color(ext, pal);
        let date_lbl = fmt_rel_time(f.ts, lang, offset);
        let name_hint = file_name_hint("file", &f.title, &f.href);
        let local_p = saved_files
            .get(&f.href)
            .cloned()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| f.local_path.clone());
        let is_saved = f.synced || !local_p.is_empty();
        let is_dl = downloading.contains(&f.href);
        let can_preview = domain::DocumentKind::is_previewable(&f.title, &f.href)
            && (!local_p.is_empty() || !f.href.trim().is_empty());
        let declared_size = u64::try_from(f.size).ok().filter(|&s| s > 0);
        let title_preview = if f.title.trim().is_empty() {
            name_hint.clone()
        } else {
            f.title.clone()
        };

        let url_open = f.href.clone();
        let name_open = name_hint.clone();
        let local_open = local_p;

        let url_cloud = f.href.clone();
        let name_cloud = name_hint.clone();

        let url_dl = f.href.clone();
        let name_dl = name_hint;

        let mut meta_sub = div()
            .flex()
            .items_center()
            .gap(px(5.0))
            .text_size(pal.fs(11.0))
            .text_color(pal.muted);

        let sz = fmt_size(f.size);
        if !sz.is_empty() {
            meta_sub = meta_sub.child(sz);
        }
        if is_dl {
            meta_sub = meta_sub.child(t(lang, "Đang tải…", "Downloading…"));
        } else if is_saved {
            meta_sub = meta_sub.child(icon(IconKind::Check, 11.0, pal.green));
        }
        if !date_lbl.is_empty() {
            meta_sub = meta_sub.child(format!("· {date_lbl}"));
        }

        let mut acts = div().flex().items_center().gap(px(3.0)).flex_shrink_0();
        if !url_cloud.is_empty() {
            acts = acts.child(
                div()
                    .id(SharedString::from(format!("info-fcloud-{idx}")))
                    .size(px(24.0))
                    .rounded(px(Radius::MENU_ITEM))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::media::save_url_to_cloud_now(
                            url_cloud.clone(),
                            name_cloud.clone(),
                            false,
                            cx,
                        );
                    })
                    .child(icon(IconKind::Cloud, 12.0, pal.muted)),
            );
        }
        if !url_dl.is_empty() && !is_dl {
            acts = acts.child(
                div()
                    .id(SharedString::from(format!("info-fdl-{idx}")))
                    .size(px(24.0))
                    .rounded(px(Radius::MENU_ITEM))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .tooltip(move |window, cx| {
                        Tooltip::new(t(lang, "Lưu về máy…", "Save as…")).build(window, cx)
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        actions::media::download_file_save_as(url_dl.clone(), name_dl.clone(), cx);
                    })
                    .child(icon(IconKind::Download, 12.0, pal.muted)),
            );
        }

        let row = div()
            .id(SharedString::from(format!("info-file-{idx}")))
            .w_full()
            .px(px(8.0))
            .py(px(7.0))
            .rounded(px(Radius::SM))
            .bg(pal.surface2)
            .border_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .gap(px(9.0))
            .cursor_pointer()
            .hover(move |s| s.bg(pal.surface3))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                if can_preview {
                    actions::doc_preview::open_document_preview(
                        actions::doc_preview::OpenDocPreviewInput {
                            title: title_preview.clone(),
                            url: url_open.clone(),
                            local_path: (!local_open.trim().is_empty()).then(|| local_open.clone()),
                            declared_size,
                            cache_key: None,
                        },
                        cx,
                    );
                } else if is_saved || !url_open.is_empty() {
                    open_or_download_archive_file(
                        url_open.clone(),
                        name_open.clone(),
                        local_open.clone(),
                        cx,
                    );
                }
            })
            .child(
                div()
                    .w(px(34.0))
                    .h(px(34.0))
                    .rounded(px(Radius::SM))
                    .bg(badge_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .flex_shrink_0()
                    .text_size(pal.fs(10.0))
                    .font_weight(FontWeight::BOLD)
                    .text_color(pal.white())
                    .child(ext.chars().take(4).collect::<String>()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text)
                            .truncate()
                            .child(f.title.clone()),
                    )
                    .child(meta_sub),
            )
            .child(acts)
            .into_any_element();
        mask_content_area_full(row, flags.hide_info, "prv-info-body", 0.06, None)
    }

    pub(super) fn render_link_row(
        &self,
        idx: usize,
        l: &domain::MediaLink,
        lang: Lang,
        pal: Palette,
        cx: &mut App,
    ) -> AnyElement {
        let flags = AntiPeekFlags::from_app(cx);
        let offset = local_offset_for(Some(cx));
        let url_open = l.url.clone();
        let parsed_host = host_of(&l.url);
        let host = if !parsed_host.is_empty() {
            parsed_host.trim_start_matches("www.").to_ascii_lowercase()
        } else if !l.host.is_empty() {
            host_of(&l.host)
        } else {
            super::link_label(&l.url)
        };
        let date_lbl = fmt_rel_time(l.ts, lang, offset);

        let leading: AnyElement = if !l.thumb.is_empty() {
            render_async_img(
                AsyncImgProps {
                    src: &l.thumb,
                    width_hint: 64,
                    rot: 0,
                    w: 32.0,
                    h: 32.0,
                    radius: 7.0,
                    pal,
                },
                cx,
            )
        } else {
            div()
                .size(px(32.0))
                .rounded(px(Radius::SM))
                .bg(pal.accent_soft)
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(icon(IconKind::Link, 14.0, pal.accent_fg))
                .into_any_element()
        };

        let row = div()
            .id(SharedString::from(format!("info-link-{idx}")))
            .w_full()
            .px(px(8.0))
            .py(px(7.0))
            .rounded(px(Radius::SM))
            .bg(pal.surface2)
            .border_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .gap(px(9.0))
            .cursor_pointer()
            .hover(move |s| s.bg(pal.surface3))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                crate::features::open_url_or_group_invite(&url_open, cx);
            })
            .child(leading)
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .child(
                        div()
                            .text_size(pal.fs(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text)
                            .truncate()
                            .child(l.title.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(pal.fs(11.0))
                            .child(div().text_color(pal.accent_fg).truncate().child(host))
                            .when(!date_lbl.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_color(pal.muted)
                                        .flex_shrink_0()
                                        .child(format!("· {date_lbl}")),
                                )
                            }),
                    ),
            )
            .into_any_element();
        mask_content_area_full(row, flags.hide_info, "prv-info-body", 0.06, None)
    }

    pub(super) fn render_archive_view(
        &mut self,
        atab: usize,
        info_w: f32,
        data: ArchiveViewData<'_>,
        lang: Lang,
        pal: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let ArchiveViewData {
            media,
            all_links,
            saved_files,
            downloading,
            is_overlay,
            live_vw,
            sidebar_collapsed,
        } = data;
        let q = self
            .archive_search_input
            .read(cx)
            .value()
            .trim()
            .to_lowercase();
        let view_back = cx.entity().clone();

        let header = div()
            .w_full()
            .h(px(58.0))
            .px(px(12.0))
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .id("info-arch-back")
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .px(px(6.0))
                    .py(px(4.0))
                    .rounded(px(Radius::SM))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        view_back.update(cx, |this, cx| {
                            this.archive_tab = None;
                            cx.notify();
                        });
                    })
                    .child(icon(IconKind::ChevronLeft, 15.0, pal.text2))
                    .child(
                        div()
                            .text_size(pal.fs(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text)
                            .child(t(lang, "Kho lưu trữ", "Shared storage")),
                    ),
            )
            .child(
                div()
                    .id("info-arch-close")
                    .size(px(28.0))
                    .rounded(px(Radius::SM))
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .on_click(move |_, _, cx| {
                        AppRegistry::cloned(cx).info.update(cx, |info, cx| {
                            info.show_info = false;
                            cx.notify();
                        });
                    })
                    .child(icon(IconKind::Close, 15.0, pal.muted)),
            );

        let mut tabs_row = div()
            .w_full()
            .px(px(10.0))
            .py(px(8.0))
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .gap(px(6.0));

        for (ti, lbl, cnt) in [
            (0usize, t(lang, "Ảnh/Video", "Media"), media.photos.len()),
            (1usize, t(lang, "File", "Files"), media.files.len()),
            (2usize, t(lang, "Link", "Links"), all_links.len()),
        ] {
            let on = atab == ti;
            let view_t = cx.entity().clone();
            tabs_row = tabs_row.child(
                div()
                    .id(SharedString::from(format!("info-atab-{ti}")))
                    .flex_1()
                    .py(px(5.0))
                    .rounded(px(Radius::SM))
                    .bg(if on { pal.accent_soft } else { pal.surface2 })
                    .border_1()
                    .border_color(if on { pal.accent } else { pal.border })
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(pal.fs(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if on { pal.accent_fg } else { pal.text2 })
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        view_t.update(cx, |this, cx| {
                            this.archive_tab = Some(ti);
                            cx.notify();
                        });
                    })
                    .child(format!("{lbl} ({cnt})")),
            );
        }

        let mut body = div()
            .id("info-arch-scroll")
            .group("prv-info-body")
            .hover(|s| s)
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .p(px(12.0))
            .flex()
            .flex_col()
            .gap(px(8.0));

        if atab != 0 {
            body = body.child(Input::new(&self.archive_search_input).cleanable(true));
        }

        match atab {
            0 => {
                if media.photos.is_empty() {
                    body =
                        body.child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                            lang,
                            "Chưa có ảnh/video",
                            "No photos/videos yet",
                        )));
                } else {
                    let avail_w = (info_w - 28.0).max(200.0);
                    body = body.child(self.render_adaptive_photo_grid(
                        &media.photos,
                        120,
                        avail_w,
                        pal,
                        cx,
                    ));
                }
            }
            1 => {
                let filt: Vec<&domain::MediaFile> = media
                    .files
                    .iter()
                    .filter(|f| q.is_empty() || f.title.to_lowercase().contains(&q))
                    .collect();
                if filt.is_empty() {
                    body =
                        body.child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                            lang,
                            "Không có tệp phù hợp",
                            "No matching files",
                        )));
                } else {
                    for (i, f) in filt.iter().enumerate() {
                        body = body.child(self.render_file_row(
                            i,
                            f,
                            saved_files,
                            downloading,
                            lang,
                            pal,
                            cx,
                        ));
                    }
                }
            }
            _ => {
                let filt: Vec<&domain::MediaLink> = all_links
                    .iter()
                    .filter(|l| {
                        q.is_empty()
                            || l.title.to_lowercase().contains(&q)
                            || l.url.to_lowercase().contains(&q)
                            || l.host.to_lowercase().contains(&q)
                    })
                    .collect();
                if filt.is_empty() {
                    body =
                        body.child(div().text_size(pal.fs(12.0)).text_color(pal.muted).child(t(
                            lang,
                            "Không có liên kết phù hợp",
                            "No matching links",
                        )));
                } else {
                    for (i, l) in filt.iter().enumerate() {
                        body = body.child(self.render_link_row(i, l, lang, pal, cx));
                    }
                }
            }
        }

        let panel = div()
            .id("info-panel")
            .child(header)
            .child(tabs_row)
            .child(body);
        self.finalize_panel_container(
            panel,
            info_w,
            is_overlay,
            live_vw,
            sidebar_collapsed,
            pal,
            cx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::{adaptive_media_grid_cols, adaptive_media_thumb_bucket};

    #[test]
    fn adaptive_media_grid_cols_maps_breakpoints_three_to_six() {
        assert_eq!(adaptive_media_grid_cols(230.0), 3);
        assert_eq!(adaptive_media_grid_cols(320.0), 3);
        assert_eq!(adaptive_media_grid_cols(321.0), 4);
        assert_eq!(adaptive_media_grid_cols(430.0), 4);
        assert_eq!(adaptive_media_grid_cols(431.0), 5);
        assert_eq!(adaptive_media_grid_cols(530.0), 5);
        assert_eq!(adaptive_media_grid_cols(531.0), 6);
        assert_eq!(adaptive_media_grid_cols(612.0), 6);
    }

    #[test]
    fn adaptive_media_thumb_bucket_uses_fixed_fetch_tiers() {
        assert_eq!(adaptive_media_thumb_bucket(76.0), 240);
        assert_eq!(adaptive_media_thumb_bucket(120.0), 240);
        assert_eq!(adaptive_media_thumb_bucket(120.5), 320);
        assert_eq!(adaptive_media_thumb_bucket(150.0), 320);
    }
}
