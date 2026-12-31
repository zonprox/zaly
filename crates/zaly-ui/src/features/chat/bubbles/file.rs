//! File attachment bubble (`share.file` / `chat.file`) with local disk detection and actions.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ElementId, FontWeight, ImageSource, MouseButton, ObjectFit, SharedString, div,
    img, px, relative,
};
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions, runtime};

use crate::design::format::{fmt_size, format_middle_truncated_filename};
use crate::design::icons::{IconKind, icon};
use crate::design::json_light::JsonVal;
use crate::design::media_bridge::{
    AsyncImgProps, render_async_img, request_image, request_mp4_poster,
};
use crate::design::theme::Palette;
use crate::design::tokens::{Radius, TypeScale, file_ext_badge_color};

fn fdata_val_is_nontrivial(val: &JsonVal) -> bool {
    match val {
        JsonVal::Obj(entries) => {
            !(entries.is_empty()
                || (entries.len() == 1
                    && entries[0].0 == "fileCount"
                    && entries[0].1.as_i64() == Some(0)))
        }
        JsonVal::Arr(arr) => !arr.is_empty(),
        JsonVal::Str(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() || trimmed == "{}" || trimmed == "null" || trimmed == "[]" {
                return false;
            }
            match JsonVal::parse(trimmed) {
                Some(JsonVal::Str(inner)) => {
                    let t = inner.trim();
                    !t.is_empty() && t != "{}" && t != "null" && t != "[]"
                }
                Some(parsed) => fdata_val_is_nontrivial(&parsed),
                None => trimmed.starts_with("https://") || trimmed.starts_with("http://"),
            }
        }
        _ => false,
    }
}

fn detect_folder_file_count(msg: &domain::Message) -> Option<usize> {
    if let Some(ref fm) = msg.folder_meta {
        return Some(fm.file_count);
    }
    let raw = msg.raw.trim_start();
    if !raw.starts_with('{') {
        return None;
    }
    let v = JsonVal::parse(raw)?;
    let params = v.nested_json("params");
    let ftype = params
        .as_ref()
        .map(|p| p.num_field("fType"))
        .filter(|&n| n != 0)
        .unwrap_or_else(|| v.num_field("fType"));
    if ftype != 1 {
        return None;
    }
    let count = params
        .as_ref()
        .map(|p| p.num_field("fileCount").max(p.num_field("file_count")))
        .unwrap_or(0)
        .max(v.num_field("fileCount").max(v.num_field("file_count")))
        .max(0) as usize;
    let has_fdata = params
        .as_ref()
        .and_then(|p| p.get("fdata"))
        .or_else(|| v.get("fdata"))
        .is_some_and(fdata_val_is_nontrivial);
    if count == 0 && !has_fdata {
        return None;
    }
    Some(count)
}

fn sanitize_title_for_ext(title: &str) -> String {
    title
        .chars()
        .filter(|&c| {
            !matches!(
                c,
                '\u{061C}'
                    | '\u{200E}'
                    | '\u{200F}'
                    | '\u{202A}'..='\u{202E}'
                    | '\u{2066}'..='\u{2069}'
                    | '\u{FEFF}'
            )
        })
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if (c as u32) < 0x20 || c == '\u{007F}' => '_',
            c => c,
        })
        .collect::<String>()
        .trim()
        .trim_matches('.')
        .replace("..", "__")
}

fn file_ext_label(title: &str, url: &str) -> String {
    let is_valid_ext = |e: &str| {
        !e.is_empty()
            && e.len() <= 8
            && e.chars().all(|c| c.is_ascii_alphanumeric())
            && !e.chars().all(|c| c.is_ascii_digit())
    };
    let pick_title = |s: &str| {
        let clean = sanitize_title_for_ext(s);
        clean
            .rsplit_once('.')
            .map(|(_, e)| e.trim().to_ascii_uppercase())
            .filter(|e| is_valid_ext(e))
    };
    let pick_url = |s: &str| {
        let base = s.split(['?', '#']).next().unwrap_or(s);
        let seg = base.rsplit('/').next().unwrap_or(base);
        seg.rsplit_once('.')
            .map(|(_, e)| e.trim().to_ascii_uppercase())
            .filter(|e| is_valid_ext(e))
    };
    pick_title(title)
        .or_else(|| pick_url(url))
        .unwrap_or_else(|| "FILE".to_string())
}

pub(crate) fn is_mp4_attachment(title: &str, url: &str) -> bool {
    file_ext_label(title, url).eq_ignore_ascii_case("MP4")
}

pub(crate) fn format_download_progress(downloaded: u64, total: Option<u64>, lang: Lang) -> String {
    let dl_mb = (downloaded as f64) / (1024.0 * 1024.0);
    if let Some(tot) = total.filter(|&t| t > 0) {
        let tot_mb = (tot as f64) / (1024.0 * 1024.0);
        let pct = ((downloaded.saturating_mul(100)) / tot).min(100);
        format!("{dl_mb:.1} / {tot_mb:.1} MB · {pct}%")
    } else if downloaded > 0 {
        format!("{dl_mb:.1} MB…")
    } else {
        t(lang, "Đang tải về máy…", "Downloading…").to_string()
    }
}

fn ensure_local_file_lookup(title: &str, url: &str, cx: &mut App) {
    if url.trim().is_empty() {
        return;
    }
    actions::media::lookup_saved_file(url.to_string(), title.to_string(), url.to_string(), cx);
}

pub(super) fn render_file_bubble(
    idx: usize,
    msg: &domain::Message,
    att: &domain::Attachment,
    inner_text_max_w: f32,
    pal: Palette,
    lang: Lang,
    cx: &mut App,
) -> AnyElement {
    if let Some(file_count) = detect_folder_file_count(msg) {
        return render_folder_bubble(
            FolderBubbleProps {
                idx,
                msg,
                att,
                file_count,
                inner_text_max_w,
                pal,
                lang,
            },
            cx,
        );
    }

    let url = if att.url.trim().is_empty() {
        att.href.trim().to_string()
    } else {
        att.url.trim().to_string()
    };
    let name = actions::chat_helpers::file_name_hint(msg);
    let ext = file_ext_label(&att.title, &url);
    let badge_bg = file_ext_badge_color(&ext);
    let size = fmt_size(att.size);
    let savable = !url.is_empty();

    let (local_path, is_downloading, download_progress, active_tid) = {
        let reg = AppRegistry::get(cx);
        let c = reg.chat.read(cx);
        let lp = c
            .saved_files
            .get(&url)
            .cloned()
            .filter(|p| !p.is_empty() && runtime::is_openable_local(p))
            .unwrap_or_default();
        let dl = !url.is_empty() && c.downloading_files.contains(&url);
        let prog = if dl {
            c.file_download_progress.get(&url).copied()
        } else {
            None
        };
        let tid = reg.conversation.read(cx).active.clone().unwrap_or_default();
        (lp, dl, prog, tid)
    };
    if local_path.is_empty() {
        ensure_local_file_lookup(&att.title, &url, cx);
    }

    let has_local = !local_path.is_empty();
    let status_text = if is_downloading {
        if let Some((downloaded, total)) = download_progress {
            format_download_progress(downloaded, total, lang)
        } else {
            t(lang, "Đang tải về máy…", "Downloading…").to_string()
        }
    } else if has_local {
        if size.is_empty() {
            t(
                lang,
                "Đã tải về máy — bấm để mở",
                "Downloaded — click to open",
            )
            .to_string()
        } else {
            format!(
                "{size} · {}",
                t(lang, "Đã tải — bấm để mở", "Downloaded — click to open")
            )
        }
    } else if !savable {
        if size.is_empty() {
            t(
                lang,
                "Tệp không còn tồn tại trên máy chủ",
                "File no longer available on server",
            )
            .to_string()
        } else {
            format!(
                "{size} · {}",
                t(lang, "không còn link tải", "download link expired")
            )
        }
    } else if size.is_empty() {
        t(
            lang,
            "Tệp đính kèm — bấm để tải & mở",
            "Attachment — click to download & open",
        )
        .to_string()
    } else {
        size
    };

    let card_w = 304.0f32.min(inner_text_max_w).max(180.0);
    let mut wrap = div()
        .w(px(card_w))
        .max_w_full()
        .flex()
        .flex_col()
        .gap(px(6.0));

    let thumb_trim = att.thumb.trim();
    let allow_remote_thumb =
        !thumb_trim.is_empty() && (thumb_trim.starts_with("https://") || (msg.mine && msg.pending));
    let is_mp4 = is_mp4_attachment(&att.title, &url);

    if is_mp4 {
        let poster_h = (card_w * 9.0 / 16.0).round();
        let poster_img = if has_local {
            request_mp4_poster(&local_path, 480, cx).or_else(|| {
                allow_remote_thumb
                    .then(|| request_image(thumb_trim, 480, 0, cx))
                    .flatten()
            })
        } else if allow_remote_thumb {
            request_image(thumb_trim, 480, 0, cx)
        } else {
            None
        };
        let url_lb = url.clone();
        let thumb_lb = thumb_trim.to_string();
        let tid_lb = active_tid.clone();
        let msg_id_lb = msg.id.clone();
        let cli_id_lb = msg.cli_id.clone();
        let lp_lb = local_path.clone();

        let poster_body: AnyElement = if let Some(arc_img) = poster_img {
            img(ImageSource::Render(arc_img))
                .w(px(card_w))
                .h(px(poster_h))
                .object_fit(ObjectFit::Cover)
                .into_any_element()
        } else {
            div()
                .w(px(card_w))
                .h(px(poster_h))
                .bg(pal.stage_bg)
                .flex()
                .items_center()
                .justify_center()
                .child(icon(IconKind::Video, 28.0, pal.stage_muted))
                .into_any_element()
        };

        wrap = wrap.child(
            div()
                .id(ElementId::Name(SharedString::from(format!("fmp4-{idx}"))))
                .relative()
                .w(px(card_w))
                .h(px(poster_h))
                .rounded(px(Radius::LG))
                .overflow_hidden()
                .border_1()
                .border_color(pal.border_strong)
                .when(url.starts_with("https://") || has_local || savable, |d| {
                    d.cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            if url_lb.starts_with("https://") {
                                actions::media::open_media_lightbox(
                                    url_lb.clone(),
                                    thumb_lb.clone(),
                                    true,
                                    tid_lb.clone(),
                                    msg_id_lb.clone(),
                                    cli_id_lb.clone(),
                                    cx,
                                );
                            } else if !lp_lb.is_empty() {
                                runtime::open_local(&lp_lb);
                            } else if !is_downloading {
                                actions::media::open_or_download_file(idx, false, cx);
                            }
                        })
                })
                .child(poster_body)
                .child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .bg(pal.black_alpha(0.24))
                        .hover(move |s| s.bg(pal.black_alpha(0.38)))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            div()
                                .size(px(42.0))
                                .rounded_full()
                                .bg(pal.media_badge_bg())
                                .border_1()
                                .border_color(pal.white_alpha(0.38))
                                .shadow_md()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon(IconKind::Play, 18.0, pal.white())),
                        ),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(8.0))
                        .left(px(8.0))
                        .px(px(6.0))
                        .py(px(2.0))
                        .rounded(px(Radius::MENU_ITEM))
                        .bg(pal.media_badge_bg())
                        .text_size(pal.fs(TypeScale::CAPTION))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.white())
                        .child("MP4"),
                ),
        );
    } else if allow_remote_thumb {
        let thumb_u = thumb_trim.to_string();
        let tid_lb = active_tid.clone();
        let msg_id_lb = msg.id.clone();
        let cli_id_lb = msg.cli_id.clone();
        wrap = wrap.child(
            div()
                .id(ElementId::Name(SharedString::from(format!("fthumb-{idx}"))))
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    actions::media::open_media_lightbox(
                        thumb_u.clone(),
                        thumb_u.clone(),
                        false,
                        tid_lb.clone(),
                        msg_id_lb.clone(),
                        cli_id_lb.clone(),
                        cx,
                    );
                })
                .child(render_async_img(
                    AsyncImgProps {
                        src: &att.thumb,
                        width_hint: 320,
                        rot: 0,
                        w: 290.0,
                        h: 124.0,
                        radius: 8.0,
                        pal,
                    },
                    cx,
                )),
        );
    }

    let full_file_title = if att.title.trim().is_empty() {
        name.clone()
    } else {
        att.title.clone()
    };
    let sanitized_title = sanitize_title_for_ext(&full_file_title);
    let full_title_tip = full_file_title.clone();
    let display_file_title = format_middle_truncated_filename(&full_file_title, 34);
    let is_previewable = domain::DocumentKind::is_previewable(&sanitized_title, &url);
    let declared_size = u64::try_from(att.size).ok().filter(|&s| s > 0);

    let mut card = div()
        .id(ElementId::Name(SharedString::from(format!(
            "file-row-{idx}"
        ))))
        .w_full()
        .p(px(9.0))
        .rounded(px(Radius::LG))
        .bg(if pal.is_dark {
            pal.stage_bg_alpha(0.55)
        } else {
            pal.surface2
        })
        .border_1()
        .border_color(if has_local {
            pal.green_alpha(0.35)
        } else {
            pal.border_strong
        })
        .flex()
        .items_center()
        .gap(px(10.0))
        .tooltip(move |window, cx| Tooltip::new(full_title_tip.clone()).build(window, cx))
        .when(has_local || savable, |el| {
            let lp_click = local_path.clone();
            let title_click = full_file_title.clone();
            let url_click = url.clone();
            el.cursor_pointer()
                .hover(move |s| s.border_color(pal.accent2))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    if is_previewable {
                        actions::doc_preview::open_document_preview(
                            actions::doc_preview::OpenDocPreviewInput {
                                title: title_click.clone(),
                                url: url_click.clone(),
                                local_path: (!lp_click.trim().is_empty()).then(|| lp_click.clone()),
                                declared_size,
                                cache_key: None,
                            },
                            cx,
                        );
                    } else if !lp_click.is_empty() {
                        runtime::open_local(&lp_click);
                    } else {
                        actions::media::open_or_download_file(idx, false, cx);
                    }
                })
        })
        .child(
            div()
                .size(px(38.0))
                .rounded(px(Radius::SM))
                .bg(badge_bg)
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .text_size(pal.fs(11.0))
                .font_weight(FontWeight::BOLD)
                .text_color(pal.white())
                .child(ext),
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
                        .text_size(pal.fs(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .truncate()
                        .child(display_file_title),
                )
                .child(
                    div()
                        .text_size(pal.fs(11.0))
                        .text_color(if is_downloading {
                            pal.accent_fg
                        } else if has_local {
                            pal.green
                        } else {
                            pal.muted
                        })
                        .truncate()
                        .child(status_text),
                )
                .when(is_downloading, |col| {
                    if let Some((downloaded, Some(total))) = download_progress
                        && total > 0
                    {
                        let frac = (downloaded as f32 / total as f32).clamp(0.0, 1.0);
                        col.child(
                            div()
                                .mt(px(3.0))
                                .w_full()
                                .h(px(3.0))
                                .rounded_full()
                                .bg(pal.surface3)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .h_full()
                                        .w(relative(frac))
                                        .rounded_full()
                                        .bg(pal.accent),
                                ),
                        )
                    } else {
                        col
                    }
                }),
        );

    let mut acts = div().flex().items_center().gap(px(4.0)).flex_shrink_0();
    if has_local {
        let lp = local_path.clone();
        let lp_dir = local_path.clone();
        acts = acts
            .child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "file-open-{idx}"
                    ))))
                    .size(px(28.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface3)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.accent_soft))
                    .tooltip(move |window, cx| {
                        Tooltip::new(t(lang, "Mở tệp", "Open File")).build(window, cx)
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        runtime::open_local(&lp);
                    })
                    .child(icon(IconKind::ExternalLink, 14.0, pal.green)),
            )
            .child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "file-folder-{idx}"
                    ))))
                    .size(px(28.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface3)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.accent_soft))
                    .tooltip(move |window, cx| {
                        Tooltip::new(t(lang, "Mở trong thư mục", "Open in Folder"))
                            .build(window, cx)
                    })
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        runtime::reveal_in_folder(&lp_dir);
                    })
                    .child(icon(IconKind::Folder, 14.0, pal.text2)),
            );
    } else if savable {
        acts = acts.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "file-dl-{idx}"
                ))))
                .size(px(28.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface3)
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(move |s| s.bg(pal.accent_soft))
                .tooltip(move |window, cx| {
                    Tooltip::new(t(lang, "Tải xuống", "Download")).build(window, cx)
                })
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    if !is_downloading {
                        actions::media::open_or_download_file(idx, true, cx);
                    }
                })
                .child(icon(
                    if is_downloading {
                        IconKind::Sync
                    } else {
                        IconKind::Download
                    },
                    14.0,
                    pal.accent_fg,
                )),
        );
    }

    card = card.child(acts);
    wrap.child(card).into_any_element()
}

struct FolderBubbleProps<'a> {
    idx: usize,
    msg: &'a domain::Message,
    att: &'a domain::Attachment,
    file_count: usize,
    inner_text_max_w: f32,
    pal: Palette,
    lang: Lang,
}

fn render_folder_bubble(props: FolderBubbleProps<'_>, cx: &mut App) -> AnyElement {
    let FolderBubbleProps {
        idx,
        msg,
        att,
        file_count,
        inner_text_max_w,
        pal,
        lang,
    } = props;
    let url = if att.url.trim().is_empty() {
        att.href.trim().to_string()
    } else {
        att.url.trim().to_string()
    };
    let name_hint = actions::chat_helpers::file_name_hint(msg);
    let title = if !att.title.trim().is_empty() {
        att.title.trim().to_string()
    } else if !name_hint.trim().is_empty() {
        name_hint
    } else {
        t(lang, "Thư mục đính kèm", "Folder attachment").to_string()
    };
    let mkey = actions::chat_helpers::msg_key(msg);
    let (local_dir, is_extracting) = {
        let chat = AppRegistry::get(cx).chat.read(cx);
        let dir = msg
            .folder_meta
            .as_ref()
            .and_then(|fm| fm.local_source_dir.clone())
            .or_else(|| chat.sent_folder_dirs.get(&msg.cli_id).cloned())
            .or_else(|| chat.extracted_folders.get(&mkey).cloned())
            .filter(|p| !p.trim().is_empty());
        let busy = !url.is_empty() && chat.downloading_files.contains(&url);
        (dir, busy)
    };
    let has_local = local_dir.is_some();
    let count_badge = if file_count > 0 {
        if lang.is_en() {
            format!("{file_count} files")
        } else {
            format!("{file_count} tệp")
        }
    } else {
        t(lang, "Thư mục", "Folder").to_string()
    };
    let size = fmt_size(att.size);
    let status = if is_extracting {
        t(lang, "Đang giải nén thư mục…", "Extracting folder…").to_string()
    } else if has_local {
        if size.is_empty() {
            t(lang, "Đã lưu — bấm để mở", "Saved — click to open").to_string()
        } else {
            format!(
                "{size} · {}",
                t(lang, "Đã lưu — bấm để mở", "Saved — click to open")
            )
        }
    } else if size.is_empty() {
        t(
            lang,
            "Thư mục Zalo PC — bấm để mở",
            "Zalo PC folder — click to extract & open",
        )
        .to_string()
    } else {
        format!(
            "{size} · {}",
            t(lang, "Bấm để giải nén & mở", "Click to extract & open")
        )
    };

    let title_tip = title.clone();
    div()
        .id(ElementId::Name(SharedString::from(format!(
            "folder-row-{idx}"
        ))))
        .w(px(312.0f32.min(inner_text_max_w)))
        .max_w_full()
        .p(px(10.0))
        .rounded(px(Radius::LG))
        .bg(if pal.is_dark {
            pal.stage_bg_alpha(0.55)
        } else {
            pal.surface2
        })
        .border_1()
        .border_color(if has_local {
            pal.green_alpha(0.38)
        } else {
            pal.border_strong
        })
        .flex()
        .items_center()
        .gap(px(10.0))
        .cursor_pointer()
        .hover(move |s| s.border_color(pal.accent2))
        .tooltip(move |window, cx| Tooltip::new(title_tip.clone()).build(window, cx))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            if !is_extracting {
                actions::media::open_or_extract_received_folder(idx, cx);
            }
        })
        .child(
            div()
                .size(px(40.0))
                .rounded(px(Radius::MD))
                .bg(pal.amber_alpha(0.18))
                .border_1()
                .border_color(pal.amber_alpha(0.40))
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(icon(IconKind::Folder, 20.0, pal.amber)),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(3.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.0))
                                .text_size(pal.fs(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .truncate()
                                .child(title),
                        )
                        .child(
                            div()
                                .px(px(6.0))
                                .py(px(1.5))
                                .rounded_full()
                                .bg(pal.accent_soft)
                                .text_size(pal.fs(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.accent_fg)
                                .flex_shrink_0()
                                .child(count_badge),
                        ),
                )
                .child(
                    div()
                        .text_size(pal.fs(11.0))
                        .text_color(if is_extracting {
                            pal.accent_fg
                        } else if has_local {
                            pal.green
                        } else {
                            pal.muted
                        })
                        .truncate()
                        .child(status),
                ),
        )
        .child(
            div()
                .size(px(28.0))
                .rounded(px(Radius::SM))
                .bg(pal.surface3)
                .flex()
                .items_center()
                .justify_center()
                .flex_shrink_0()
                .child(icon(
                    if is_extracting {
                        IconKind::Sync
                    } else if has_local {
                        IconKind::ExternalLink
                    } else {
                        IconKind::Download
                    },
                    14.0,
                    if has_local { pal.green } else { pal.accent_fg },
                )),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{
        detect_folder_file_count, file_ext_label, format_download_progress, is_mp4_attachment,
    };
    use zalo_domain::i18n::Lang;
    use zalo_domain::model as domain;

    #[test]
    fn mp4_detection_and_download_progress_formatting() {
        assert!(is_mp4_attachment("clip.mp4", "https://cdn.zdn.vn/x"));
        assert!(is_mp4_attachment(
            "Video",
            "https://cdn.zdn.vn/clip.MP4?dl=1"
        ));
        assert!(!is_mp4_attachment("doc.pdf", "https://cdn.zdn.vn/doc.pdf"));

        let known = format_download_progress(5 * 1024 * 1024, Some(10 * 1024 * 1024), Lang::En);
        assert_eq!(known, "5.0 / 10.0 MB · 50%");

        let unknown = format_download_progress(2 * 1024 * 1024, None, Lang::Vi);
        assert_eq!(unknown, "2.0 MB…");
    }

    #[test]
    fn file_ext_label_ignores_numeric_date_suffix_and_falls_back_to_url_ext() {
        assert_eq!(
            file_ext_label("Report.2026.01", "https://cdn.zdn.vn/files/report.pdf?dl=1"),
            "PDF"
        );
        assert_eq!(
            file_ext_label("[Invoice] report.v2.final.pdf", "https://cdn.zdn.vn/x.bin"),
            "PDF"
        );
    }

    #[test]
    fn detect_folder_file_count_ignores_regular_share_file_and_detects_folders() {
        let regular_str = domain::Message {
            raw: r#"{"params":"{\"fType\":1,\"fileCount\":0,\"fdata\":\"{}\"}"}"#.into(),
            ..Default::default()
        };
        assert_eq!(detect_folder_file_count(&regular_str), None);

        let regular_null = domain::Message {
            raw: r#"{"params":{"fType":1,"fileCount":0,"fdata":"null"}}"#.into(),
            ..Default::default()
        };
        assert_eq!(detect_folder_file_count(&regular_null), None);

        let regular_zero_obj = domain::Message {
            raw: r#"{"params":{"fType":1,"fileCount":0,"fdata":{"fileCount":0}}}"#.into(),
            ..Default::default()
        };
        assert_eq!(detect_folder_file_count(&regular_zero_obj), None);

        let counted_folder = domain::Message {
            raw: r#"{"params":"{\"fType\":1,\"fileCount\":3,\"fdata\":\"{}\"}"}"#.into(),
            ..Default::default()
        };
        assert_eq!(detect_folder_file_count(&counted_folder), Some(3));

        let fdata_folder = domain::Message {
            raw: r#"{"params":"{\"fType\":1,\"fileCount\":0,\"fdata\":\"{\\\"fileUrl\\\":\\\"https://cdn.zadn.vn/docs.zip\\\"}\"}"}"#.into(),
            ..Default::default()
        };
        assert_eq!(detect_folder_file_count(&fdata_folder), Some(0));
    }
}
