//! OpenGraph / parselink / Google Meet preview card rendering for chat bubbles.

use gpui::prelude::*;
use gpui::{AnyElement, App, ElementId, FontWeight, MouseButton, SharedString, div, px};
use zalo_content::text::links::{host_of, is_meet_url};
use zalo_domain::i18n::t;
use zalo_domain::model::media::LinkMeta;
use zaly_state::{AppRegistry, actions, runtime};

use crate::design::format::hash_text_seed;
use crate::design::icons::{IconKind, icon};
use crate::design::media_bridge::{AsyncImgProps, render_async_img, request_image};
use crate::design::theme::Palette;

fn lookup_or_fetch_link_meta(url: &str, cx: &mut App) -> Option<LinkMeta> {
    let reg = AppRegistry::get(cx);
    if let Some(cached) = reg.chat.read(cx).link_previews.get(url) {
        return cached.clone();
    }
    if !reg.chat.read(cx).link_previews_inflight.contains(url) {
        actions::media::resolve_link_preview(url.to_string(), cx);
    }
    None
}

pub(super) struct LinkPreviewProps<'a> {
    pub url: &'a str,
    pub fallback_title: Option<&'a str>,
    pub fallback_desc: Option<&'a str>,
    pub fallback_thumb: Option<&'a str>,
    pub pal: Palette,
}

pub(super) fn render_link_preview_card(props: LinkPreviewProps<'_>, cx: &mut App) -> AnyElement {
    let url = props.url;
    let pal = props.pal;
    let lang = AppRegistry::get(cx).lang(cx);
    let is_meet = is_meet_url(url);
    let fb_title = props
        .fallback_title
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let fb_desc = props.fallback_desc.map(str::trim).filter(|s| !s.is_empty());
    let fb_thumb = props
        .fallback_thumb
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let meta = if fb_title.is_some() && (fb_thumb.is_some() || fb_desc.is_some()) {
        None
    } else {
        lookup_or_fetch_link_meta(url, cx)
    };

    let (title, desc, image, host) = match meta {
        Some(m) => (
            if m.title.is_empty() {
                fb_title.map(str::to_string).unwrap_or_else(|| host_of(url))
            } else {
                m.title
            },
            if m.desc.is_empty() {
                fb_desc.unwrap_or("").to_string()
            } else {
                m.desc
            },
            if m.image.is_empty() {
                fb_thumb.unwrap_or("").to_string()
            } else {
                m.image
            },
            if m.host.is_empty() {
                host_of(url)
            } else {
                m.host
            },
        ),
        None => (
            fb_title.map(str::to_string).unwrap_or_else(|| {
                if is_meet {
                    "Google Meet".to_string()
                } else {
                    host_of(url)
                }
            }),
            fb_desc.map(str::to_string).unwrap_or_else(|| {
                if is_meet {
                    t(
                        lang,
                        "Nhấn để mở liên kết họp ngoài trình duyệt",
                        "Click to open meeting link in browser",
                    )
                    .to_string()
                } else {
                    String::new()
                }
            }),
            fb_thumb.unwrap_or("").to_string(),
            host_of(url),
        ),
    };

    let open_label = if is_meet {
        t(lang, "Tham gia họp", "Join meeting")
    } else {
        t(lang, "Mở liên kết", "Open link")
    };
    let open_url = url.to_string();
    let seed = hash_text_seed(url);

    let card_w = 340.0_f32;
    let mut card = div()
        .id(ElementId::Name(SharedString::from(format!(
            "link-prev-{seed:x}"
        ))))
        .w(px(card_w))
        .max_w_full()
        .min_w(px(0.0))
        .overflow_hidden()
        .mt(px(6.0))
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            if let Some(invite) =
                zalo_content::text::links::extract_zalo_group_invite_link(&open_url)
            {
                actions::group::open_group_invite_link(invite, cx);
            } else {
                runtime::open_external(&open_url);
            }
        })
        .flex()
        .flex_col()
        .gap(px(6.0));

    if image.starts_with("https://") {
        let banner_h = if let Some(hit) = request_image(&image, 640, 0, cx) {
            let sz = hit.size(0);
            let nw = (sz.width.0 as f32).max(1.0);
            let nh = (sz.height.0 as f32).max(1.0);
            ((card_w * nh) / nw).clamp(146.0, 200.0)
        } else {
            180.0
        };
        card = card.child(
            div()
                .w_full()
                .h(px(banner_h))
                .rounded(px(10.0))
                .overflow_hidden()
                .bg(pal.surface2)
                .border_1()
                .border_color(pal.line_soft)
                .child(render_async_img(
                    AsyncImgProps {
                        src: &image,
                        width_hint: 640,
                        rot: 0,
                        w: card_w,
                        h: banner_h,
                        radius: 10.0,
                        pal,
                    },
                    cx,
                )),
        );
    }

    let mut body = div().w_full().min_w(px(0.0)).flex().flex_col().gap(px(3.0));
    body = body.child(
        div()
            .w_full()
            .min_w(px(0.0))
            .text_size(pal.fs(14.0))
            .font_weight(FontWeight::BOLD)
            .line_height(px(19.0))
            .text_color(pal.text)
            .child(title),
    );
    if !desc.is_empty() {
        let short_desc = if desc.chars().count() > 118 {
            let cut: String = desc.chars().take(117).collect();
            format!("{}…", cut.trim_end())
        } else {
            desc
        };
        body = body.child(
            div()
                .w_full()
                .min_w(px(0.0))
                .text_size(pal.fs(12.0))
                .text_color(pal.muted)
                .line_height(px(17.5))
                .child(short_desc),
        );
    }
    if !host.is_empty() {
        body = body.child(
            div()
                .pt(px(1.0))
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(if is_meet { pal.green } else { pal.accent_fg })
                .truncate()
                .child(host),
        );
    }
    if is_meet {
        body = body.child(
            div()
                .mt(px(4.0))
                .px(px(10.0))
                .py(px(5.0))
                .rounded(px(8.0))
                .bg(pal.green_alpha(0.14))
                .border_1()
                .border_color(pal.green_alpha(0.34))
                .flex()
                .items_center()
                .justify_center()
                .gap(px(6.0))
                .text_size(pal.fs(12.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(pal.green)
                .child(icon(IconKind::ExternalLink, 12.0, pal.green))
                .child(open_label),
        );
    }

    card.child(body).into_any_element()
}

#[cfg(test)]
mod tests {
    use zalo_content::text::links::{extract_first_url, is_meet_url};
    use zaly_state::stores::chat::{ChatStore, LINK_PREVIEW_CACHE_MAX};

    #[test]
    fn extracts_first_url_from_text() {
        assert_eq!(
            extract_first_url("họp nhé https://meet.google.com/abc-defg-hij lúc 3h"),
            Some("https://meet.google.com/abc-defg-hij".into())
        );
        assert_eq!(
            extract_first_url("xem https://example.com/a."),
            Some("https://example.com/a".into())
        );
        assert_eq!(extract_first_url("không có link"), None);
        assert_eq!(extract_first_url("http://"), None);
    }

    #[test]
    fn recognizes_google_meet_links() {
        assert!(is_meet_url("https://meet.google.com/abc-defg-hij"));
        assert!(!is_meet_url("https://example.com/hop-ngay-mai"));
    }

    #[test]
    fn link_preview_cache_is_bounded_and_clearable() {
        let mut store = ChatStore::new();
        for i in 0..(LINK_PREVIEW_CACHE_MAX + 20) {
            store.cache_link_preview(format!("https://example.com/{i}"), None);
        }
        assert_eq!(store.link_previews.len(), LINK_PREVIEW_CACHE_MAX);
        assert!(!store.link_previews.contains_key("https://example.com/0"));
        assert!(store.link_previews.contains_key(&format!(
            "https://example.com/{}",
            LINK_PREVIEW_CACHE_MAX + 19
        )));
        store.clear_transient_caches();
        assert!(store.link_previews.is_empty());
    }
}
