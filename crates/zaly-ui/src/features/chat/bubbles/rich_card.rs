//! OA / ZInstant rich card hydration and primary layout renderer.

use std::collections::HashSet;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ElementId, FontWeight, ImageSource, MouseButton, ObjectFit, SharedString,
    Window, div, img, px,
};
use zalo_content::rich::{
    RichBlock, RichMessage, RichSource, banner_for_theme, fallback_image, is_interactive_oa_query,
    is_static_asset_url,
};
use zalo_domain::i18n::t;
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::format::hash_text_seed;
use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{AsyncImgProps, render_async_img, request_image};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::code_voucher::text_has_code_or_voucher;
use super::greeting_ecard::{GreetingEcardProps, render_greeting_ecard};
use super::rich_block::{
    RichBlockStyle, RichTextCodesProps, render_rich_block, render_rich_text_with_codes,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum RichLoad {
    Pending,
    Done,
    Failed,
}

fn resolve_hydrated_rich(
    rich: &RichMessage,
    cache_salt: u64,
    cx: &mut App,
) -> (RichMessage, RichLoad) {
    let url = rich.data_url.trim();
    if url.is_empty() || rich.source == RichSource::ZinstantHtml {
        return (rich.clone(), RichLoad::Done);
    }
    let cache_key = format!("{url}#{cache_salt:x}");

    let reg = AppRegistry::get(cx);
    if let Some(res) = reg.chat.read(cx).hydrated_rich.get(&cache_key) {
        return match res {
            Ok(hydrated) => (hydrated.clone(), RichLoad::Done),
            Err(()) => (rich.clone(), RichLoad::Failed),
        };
    }

    if !reg
        .chat
        .read(cx)
        .hydrated_rich_inflight
        .contains(&cache_key)
    {
        actions::media::resolve_hydrated_rich(cache_key, rich.clone(), cx);
    }

    (rich.clone(), RichLoad::Pending)
}

fn is_nav_url(u: &str) -> bool {
    let t = u.trim();
    if t.is_empty() {
        return false;
    }
    if t.to_ascii_lowercase().starts_with("tel:") {
        return true;
    }
    !is_static_asset_url(t)
}

fn norm_rich_label(s: &str) -> String {
    s.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// Open link from OA / ZNS card: copy `tel:` hotlines or open external URLs.
pub(super) fn open_rich_link(url: &str, _title_hint: &str, cx: &mut App) {
    let u = url.trim();
    if u.is_empty() {
        return;
    }
    if let Some(tel) = u
        .strip_prefix("tel:")
        .or_else(|| u.strip_prefix("TEL:"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(tel.to_string()));
        let reg = AppRegistry::cloned(cx);
        let msg = if reg.lang(cx).is_en() {
            format!("Copied phone number: {tel}")
        } else {
            format!("Đã sao chép số tổng đài: {tel}")
        };
        reg.show_toast(msg, false, cx);
        return;
    }
    crate::features::open_url_or_group_invite(u, cx);
}

/// Render OA / ZInstant / Greeting Ecard purely in GPUI from `zalo_content::rich::RichMessage`.
pub(super) fn render_rich_card(
    msg: &domain::Message,
    rich: &RichMessage,
    pal: Palette,
    _window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let lang = AppRegistry::get(cx).lang(cx);
    let active_tid = AppRegistry::get(cx)
        .conversation
        .read(cx)
        .active
        .clone()
        .unwrap_or_default();
    let msg_seed = hash_text_seed(&format!("{}-{}-{}", msg.id, msg.ts, rich.title));
    let (view, load) = resolve_hydrated_rich(rich, msg_seed, cx);

    if let Some(greeting) = view.greeting.as_ref() {
        return render_greeting_ecard(
            GreetingEcardProps {
                title: &view.title,
                subtitle: &view.subtitle,
                sender_uid: &msg.sender_uid,
                greeting,
                pal,
                lang,
                seed: msg_seed,
            },
            cx,
        );
    }

    if view.is_empty() {
        return div().into_any_element();
    }

    let chosen_logo = banner_for_theme(&view.logo, view.logo_dark.clone(), pal.is_dark);
    let base_banner = banner_for_theme(&view.banner, view.banner_dark.clone(), pal.is_dark);
    let block_img = fallback_image(
        &view
            .blocks
            .iter()
            .filter(|b| matches!(b, RichBlock::Image { url, .. } if *url != base_banner))
            .cloned()
            .collect::<Vec<_>>(),
    );
    let chosen_banner = if !base_banner.is_empty() {
        Some(base_banner.clone())
    } else {
        block_img
    };
    let skip_in_body = if base_banner.is_empty() {
        chosen_banner.clone()
    } else {
        None
    };

    let body_blocks: Vec<&RichBlock> = view
        .blocks
        .iter()
        .filter(|b| !matches!(b, RichBlock::Button { .. }))
        .filter(|b| match (skip_in_body.as_deref(), b) {
            (Some(skip), RichBlock::Image { url, .. }) => url != skip,
            _ => true,
        })
        .collect();

    let buttons: Vec<&RichBlock> = view
        .blocks
        .iter()
        .filter(|b| match b {
            RichBlock::Button {
                url,
                action,
                payload,
                ..
            } => {
                let u = url.trim();
                if u.is_empty() {
                    !action.is_empty() || !payload.is_empty()
                } else {
                    is_nav_url(u)
                }
            }
            _ => false,
        })
        .collect();

    let first_block_plain = body_blocks
        .iter()
        .find_map(|b| match b {
            RichBlock::Paragraph(i) | RichBlock::Heading(i) => {
                Some(i.plain().trim().to_lowercase())
            }
            _ => None,
        })
        .unwrap_or_default();
    let title_norm = view.title.trim().to_lowercase();
    let hide_dup_title = view.title.is_empty()
        || (!first_block_plain.is_empty()
            && (first_block_plain == title_norm
                || first_block_plain.contains(&title_norm)
                || title_norm.contains(&first_block_plain)));

    let single_url_btn = if buttons.len() == 1 {
        match buttons[0] {
            RichBlock::Button { url, .. } if is_nav_url(url) => Some(url.trim().to_string()),
            _ => None,
        }
    } else {
        None
    };

    let primary_url: Option<String> = view
        .cards
        .first()
        .filter(|c| is_nav_url(&c.url) && (view.cards.len() == 1 || c.title == view.title))
        .map(|c| c.url.trim().to_string())
        .or_else(|| {
            view.links
                .iter()
                .find(|l| is_nav_url(&l.url))
                .map(|l| l.url.trim().to_string())
        })
        .or(single_url_btn);

    let has_table = body_blocks.iter().any(|b| matches!(b, RichBlock::Table(_)));
    let has_zns_cta = buttons.iter().any(|b| {
        matches!(
            b,
            RichBlock::Button { action, .. } if action.starts_with("zns.")
        )
    });
    let is_zns_card = has_table || has_zns_cta || !chosen_logo.is_empty();

    let visible_buttons: Vec<&RichBlock> = buttons
        .into_iter()
        .filter(|b| match b {
            RichBlock::Button {
                label,
                url,
                action,
                payload,
            } => {
                let u = url.trim();
                let act_low = action.to_ascii_lowercase();
                if u.is_empty() {
                    act_low.contains("calendar")
                        || act_low.contains("reminder")
                        || act_low.contains("grouptopic")
                        || act_low.contains("oa.open.phone")
                        || act_low.contains("oa.query")
                        || act_low.starts_with("zns.")
                        || is_interactive_oa_query(url, action, payload)
                        || (!label.trim().is_empty() && act_low.starts_with("oa."))
                } else if u.to_ascii_lowercase().starts_with("tel:") || is_zns_card {
                    true
                } else {
                    primary_url.as_deref() != Some(u)
                }
            }
            _ => true,
        })
        .collect();

    let mut rendered_card_or_btn_texts: HashSet<String> = HashSet::new();
    for (cidx, c) in view.cards.iter().enumerate() {
        let is_dup_header = cidx == 0
            && !c.title.is_empty()
            && c.title.eq_ignore_ascii_case(&view.title)
            && (c.description.is_empty() || c.description.eq_ignore_ascii_case(&view.subtitle));
        if !is_dup_header && !c.title.trim().is_empty() {
            rendered_card_or_btn_texts.insert(norm_rich_label(&c.title));
        }
    }
    for b in &visible_buttons {
        if let RichBlock::Button { label, .. } = b
            && !label.trim().is_empty()
        {
            rendered_card_or_btn_texts.insert(norm_rich_label(label));
        }
    }
    let body_blocks: Vec<&RichBlock> = body_blocks
        .into_iter()
        .filter(|b| match b {
            RichBlock::Paragraph(inl) | RichBlock::Heading(inl) => {
                let norm = norm_rich_label(&inl.plain());
                norm.is_empty() || !rendered_card_or_btn_texts.contains(&norm)
            }
            _ => true,
        })
        .collect();

    let has_rendered_body = !hide_dup_title
        || !view.subtitle.is_empty()
        || !body_blocks.is_empty()
        || !view.cards.is_empty()
        || !visible_buttons.is_empty()
        || !chosen_logo.is_empty()
        || chosen_banner.is_some();

    let mut card = div()
        .w(px(330.0))
        .max_w_full()
        .min_w(px(0.0))
        .overflow_hidden()
        .flex()
        .flex_col()
        .gap(px(8.0));

    if !chosen_logo.is_empty() {
        let logo_hit = request_image(&chosen_logo, 360, 0, cx);
        let (logo_w, logo_h) = logo_hit
            .as_ref()
            .map(|im| {
                let sz = im.size(0);
                let nw = (sz.width.0 as f32).max(1.0);
                let nh = (sz.height.0 as f32).max(1.0);
                let h = 36.0f32;
                let w = ((h * nw) / nh).clamp(72.0, 220.0).round();
                (w, h)
            })
            .unwrap_or((168.0, 36.0));
        let logo_el: AnyElement = if let Some(arc_img) = logo_hit {
            img(ImageSource::Render(arc_img))
                .w(px(logo_w))
                .h(px(logo_h))
                .object_fit(ObjectFit::Contain)
                .into_any_element()
        } else {
            render_async_img(
                AsyncImgProps {
                    src: &chosen_logo,
                    width_hint: 360,
                    rot: 0,
                    w: logo_w,
                    h: logo_h,
                    radius: 4.0,
                    pal,
                },
                cx,
            )
        };
        card = card.child(
            div()
                .w_full()
                .flex()
                .items_center()
                .pb(px(2.0))
                .child(logo_el),
        );
    }

    if chosen_logo.is_empty()
        && let Some(oa_icon) = view.oa.as_ref().and_then(|o| o.icons.first())
    {
        card = card.child(
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(render_async_img(
                    AsyncImgProps {
                        src: oa_icon,
                        width_hint: 64,
                        rot: 0,
                        w: 26.0,
                        h: 26.0,
                        radius: 6.0,
                        pal,
                    },
                    cx,
                )),
        );
    }

    if let Some(banner_src) = chosen_banner {
        let banner_h = request_image(&banner_src, 640, 0, cx)
            .map(|im| {
                let sz = im.size(0);
                let nw = (sz.width.0 as f32).max(1.0);
                let nh = (sz.height.0 as f32).max(1.0);
                ((330.0 * nh) / nw).clamp(120.0, 460.0).round()
            })
            .unwrap_or(168.0);
        let banner_img = render_async_img(
            AsyncImgProps {
                src: &banner_src,
                width_hint: 640,
                rot: 0,
                w: 330.0,
                h: banner_h,
                radius: 10.0,
                pal,
            },
            cx,
        );
        if let Some(u) = primary_url.clone() {
            let title_hint = view.title.clone();
            card = card.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "rich-banner-{msg_seed:x}"
                    ))))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        open_rich_link(&u, &title_hint, cx);
                    })
                    .child(banner_img),
            );
        } else {
            card = card.child(banner_img);
        }
    }

    if !hide_dup_title {
        let title_el = if text_has_code_or_voucher(&view.title) {
            render_rich_text_with_codes(
                &view.title,
                RichTextCodesProps {
                    font_px: 14.0,
                    fg: pal.text,
                    bold: true,
                    italic: false,
                    pal,
                    lang,
                    seed: msg_seed ^ 0x11,
                },
                cx,
            )
        } else {
            div()
                .text_size(pal.fs(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.text)
                .line_height(px(20.0))
                .child(view.title.clone())
                .into_any_element()
        };

        if let Some(u) = primary_url.clone() {
            let title_hint = view.title.clone();
            card = card.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "rich-title-{msg_seed:x}"
                    ))))
                    .cursor_pointer()
                    .hover(move |s| s.text_color(pal.accent_fg))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        open_rich_link(&u, &title_hint, cx);
                    })
                    .child(title_el),
            );
        } else {
            card = card.child(title_el);
        }
    }

    let sub_clean = view.subtitle.trim();
    if !sub_clean.is_empty()
        && !sub_clean.eq_ignore_ascii_case("null")
        && !sub_clean.eq_ignore_ascii_case("undefined")
        && sub_clean.to_lowercase() != title_norm
        && sub_clean.to_lowercase() != first_block_plain
    {
        let sub_el = if text_has_code_or_voucher(&view.subtitle) {
            render_rich_text_with_codes(
                &view.subtitle,
                RichTextCodesProps {
                    font_px: 12.0,
                    fg: pal.text2,
                    bold: false,
                    italic: false,
                    pal,
                    lang,
                    seed: msg_seed ^ 0x22,
                },
                cx,
            )
        } else {
            div()
                .text_size(pal.fs(12.0))
                .text_color(pal.text2)
                .line_height(px(18.0))
                .child(view.subtitle.clone())
                .into_any_element()
        };

        if let Some(u) = primary_url.clone() {
            let title_hint = view.title.clone();
            card = card.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "rich-sub-{msg_seed:x}"
                    ))))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        open_rich_link(&u, &title_hint, cx);
                    })
                    .child(sub_el),
            );
        } else {
            card = card.child(sub_el);
        }
    }

    for (bidx, block) in body_blocks.iter().enumerate() {
        let rendered = render_rich_block(
            block,
            pal,
            lang,
            RichBlockStyle {
                seed: msg_seed ^ (bidx as u64 * 31),
                full_primary: false,
                full_width_cta: is_zns_card,
                thread_id: &active_tid,
                msg_id: &msg.id,
            },
            cx,
        );
        let clickable_block = !is_zns_card && !matches!(block, RichBlock::Table(_));
        if clickable_block && let Some(u) = primary_url.clone() {
            let title_hint = view.title.clone();
            card = card.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "rich-blk-{msg_seed:x}-{bidx}"
                    ))))
                    .cursor_pointer()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        open_rich_link(&u, &title_hint, cx);
                    })
                    .child(rendered),
            );
            continue;
        }
        card = card.child(rendered);
    }

    for (cidx, c) in view.cards.iter().enumerate() {
        let is_dup_header = cidx == 0
            && !c.title.is_empty()
            && c.title.eq_ignore_ascii_case(&view.title)
            && (c.description.is_empty() || c.description.eq_ignore_ascii_case(&view.subtitle));
        if is_dup_header {
            continue;
        }
        let mut mini = div()
            .w_full()
            .p(px(8.0))
            .rounded(px(Radius::MD))
            .bg(pal.surface2)
            .border_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .gap(px(10.0));

        if !c.image.is_empty() {
            mini = mini.child(render_async_img(
                AsyncImgProps {
                    src: &c.image,
                    width_hint: 120,
                    rot: 0,
                    w: 44.0,
                    h: 44.0,
                    radius: 7.0,
                    pal,
                },
                cx,
            ));
        }
        let mut meta = div().flex_1().min_w(px(0.0)).flex().flex_col().gap(px(2.0));
        if !c.title.is_empty() {
            meta = meta.child(if text_has_code_or_voucher(&c.title) {
                render_rich_text_with_codes(
                    &c.title,
                    RichTextCodesProps {
                        font_px: 13.0,
                        fg: pal.text,
                        bold: true,
                        italic: false,
                        pal,
                        lang,
                        seed: msg_seed ^ ((cidx as u64 + 1) * 71),
                    },
                    cx,
                )
            } else {
                div()
                    .text_size(pal.fs(13.0))
                    .line_height(px(18.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.text)
                    .child(c.title.clone())
                    .into_any_element()
            });
        }
        let card_desc = c.description.trim();
        if !card_desc.is_empty()
            && !card_desc.eq_ignore_ascii_case("null")
            && !card_desc.eq_ignore_ascii_case("undefined")
        {
            meta = meta.child(if text_has_code_or_voucher(card_desc) {
                render_rich_text_with_codes(
                    card_desc,
                    RichTextCodesProps {
                        font_px: 12.0,
                        fg: pal.muted,
                        bold: false,
                        italic: false,
                        pal,
                        lang,
                        seed: msg_seed ^ ((cidx as u64 + 1) * 97),
                    },
                    cx,
                )
            } else {
                div()
                    .text_size(pal.fs(12.0))
                    .line_height(px(16.0))
                    .text_color(pal.muted)
                    .child(card_desc.to_string())
                    .into_any_element()
            });
        }
        mini = mini.child(meta);

        if is_nav_url(&c.url) {
            let cu = c.url.trim().to_string();
            let ctitle = c.title.clone();
            card = card.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "rich-card-{msg_seed:x}-{cidx}"
                    ))))
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .rounded(px(Radius::MD))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        open_rich_link(&cu, &ctitle, cx);
                    })
                    .child(mini),
            );
        } else {
            card = card.child(mini);
        }
    }

    if !visible_buttons.is_empty() {
        let mut btn_row = if is_zns_card {
            div().w_full().flex().flex_col().gap(px(7.0)).pt(px(4.0))
        } else {
            div().flex().flex_wrap().gap(px(6.0)).pt(px(2.0))
        };
        for (bi, b) in visible_buttons.iter().enumerate() {
            let full_primary = match b {
                RichBlock::Button { action, .. } if action.starts_with("zns.primary") => true,
                RichBlock::Button { action, .. } if action.starts_with("zns.secondary") => false,
                _ => is_zns_card && bi == 0,
            };
            btn_row = btn_row.child(render_rich_block(
                b,
                pal,
                lang,
                RichBlockStyle {
                    seed: msg_seed ^ ((bi as u64 + 100) * 17),
                    full_primary,
                    full_width_cta: is_zns_card,
                    thread_id: &active_tid,
                    msg_id: &msg.id,
                },
                cx,
            ));
        }
        card = card.child(btn_row);
    }

    let mut rendered_urls: HashSet<String> = HashSet::new();
    if let Some(pu) = primary_url.as_deref()
        && has_rendered_body
    {
        rendered_urls.insert(pu.trim().to_string());
    }
    for c in &view.cards {
        if is_nav_url(&c.url) {
            rendered_urls.insert(c.url.trim().to_string());
        }
    }
    for b in &visible_buttons {
        if let RichBlock::Button { url, .. } = b
            && is_nav_url(url)
        {
            rendered_urls.insert(url.trim().to_string());
        }
    }
    for blk in &body_blocks {
        match blk {
            RichBlock::Heading(inl) | RichBlock::Paragraph(inl) => {
                for sp in &inl.0 {
                    if let Some(h) = sp.href.as_deref().filter(|h| is_nav_url(h)) {
                        rendered_urls.insert(h.trim().to_string());
                    }
                }
            }
            RichBlock::List(items) => {
                for inl in items {
                    for sp in &inl.0 {
                        if let Some(h) = sp.href.as_deref().filter(|h| is_nav_url(h)) {
                            rendered_urls.insert(h.trim().to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }

    for (li, link) in view.links.iter().enumerate() {
        if !is_nav_url(&link.url) {
            continue;
        }
        let lu = link.url.trim().to_string();
        if !rendered_urls.insert(lu.clone()) {
            continue;
        }
        let lbl = if link.label.trim().is_empty() {
            lu.clone()
        } else {
            link.label.clone()
        };
        let lbl_hint = lbl.clone();
        card = card.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "rich-lnk-{msg_seed:x}-{li}"
                ))))
                .w_full()
                .min_w(px(0.0))
                .flex()
                .items_center()
                .gap(px(6.0))
                .px(px(8.0))
                .py(px(5.0))
                .rounded(px(Radius::SM))
                .bg(pal.accent_soft)
                .cursor_pointer()
                .hover(move |s| s.bg(pal.surface3))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    open_rich_link(&lu, &lbl_hint, cx);
                })
                .child(icon(IconKind::Link, 13.0, pal.accent_fg))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.0))
                        .truncate()
                        .text_size(pal.fs(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(pal.accent_fg)
                        .child(lbl),
                ),
        );
    }

    if !view.data_url.is_empty() && !has_rendered_body {
        let hint = match load {
            RichLoad::Pending => Some(t(lang, "Đang tải nội dung…", "Loading content…")),
            RichLoad::Failed => Some(t(
                lang,
                "Không tải được nội dung đầy đủ",
                "Unable to load full content",
            )),
            RichLoad::Done => None,
        };
        if let Some(txt) = hint {
            card = card.child(
                div()
                    .text_size(pal.fs(12.0))
                    .text_color(pal.muted)
                    .child(txt),
            );
        }
    }

    card.into_any_element()
}
