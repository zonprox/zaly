//! Markdown-rendered in-app Changelog viewer modal for **Settings -> System**.

use gpui::Role;
use gpui::prelude::*;
use gpui::{
    AnyElement, ClickEvent, Context, FontWeight, HighlightStyle, MouseButton, Overflow, Pixels,
    StyleRefinement, div, point, px, relative, rems,
};
use gpui_component::scroll::Scrollbar;
use gpui_component::text::{MarkdownExtensions, TextView, TextViewState, TextViewStyle};
use gpui_component::tooltip::Tooltip;
use zalo_domain::i18n::{Lang, t};
use zaly_assets::changelog::CHANGELOG_MD;
use zaly_state::runtime::open_external;

use crate::design::icons::{IconKind, icon};
use crate::design::primitives::badge::pill_badge;
use crate::design::theme::Palette;
use crate::design::tokens::{Elevation, Radius, TypeScale};

use super::super::modal::SettingsModalView;

const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const REPO_BLOB_BASE_URL: &str = "https://github.com/zonprox/zaly/blob/main/";

/// Validate and normalize a Markdown link destination from `CHANGELOG.md`.
///
/// Permits `https://` URLs with a non-empty host (without embedded credentials) and resolves safe
/// repository-relative paths (such as `docs/adr/0001-workspace-architecture.md`) to GitHub blob
/// URLs while rejecting `http://`, traversal segments, backslashes, control characters, and
/// non-HTTPS schemes (`javascript:`, `file:`, `data:`, etc.).
pub(super) fn resolve_changelog_link(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() || trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }

    if let Some(rest) = trimmed.strip_prefix("https://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        if authority.is_empty()
            || authority.contains('@')
            || authority.starts_with('.')
            || authority.ends_with('.')
        {
            return None;
        }
        return Some(trimmed.to_string());
    }

    // Reject any other URI scheme (`javascript:`, `file:`, `data:`, `mailto:`, etc.),
    // protocol-relative URLs (`//...`), absolute paths (`/...`), or Windows separators.
    if trimmed.contains(':')
        || trimmed.starts_with('/')
        || trimmed.starts_with('#')
        || trimmed.contains('\\')
    {
        return None;
    }

    let (path_part, fragment_part) = match trimmed.split_once('#') {
        Some((p, frag)) => (p, Some(frag)),
        None => (trimmed, None),
    };
    let normalized = path_part.strip_prefix("./").unwrap_or(path_part);
    if normalized.is_empty() || normalized.starts_with('/') || normalized.ends_with('/') {
        return None;
    }

    let mut clean_segments = Vec::new();
    for seg in normalized.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return None;
        }
        clean_segments.push(seg);
    }

    let mut resolved = format!("{REPO_BLOB_BASE_URL}{}", clean_segments.join("/"));
    if let Some(frag) = fragment_part
        && !frag.is_empty()
    {
        resolved.push('#');
        resolved.push_str(frag);
    }
    Some(resolved)
}

fn should_open_link_click(event: &ClickEvent) -> bool {
    match event {
        ClickEvent::Mouse(click) => {
            matches!(click.up.button, MouseButton::Left | MouseButton::Middle)
        }
        ClickEvent::Keyboard(_) => true,
        ClickEvent::Touch(click) => !click.long_press,
    }
}

fn changelog_markdown_style(pal: Palette) -> TextViewStyle {
    let mut table = StyleRefinement::default();
    table.overflow.x = Some(Overflow::Scroll);

    let code_block = StyleRefinement::default()
        .bg(pal.surface)
        .border_1()
        .border_color(pal.line_soft)
        .rounded(px(Radius::SM))
        .p(px(10.0));

    let inline_code = HighlightStyle {
        color: Some(pal.text),
        background_color: Some(pal.surface2),
        ..Default::default()
    };

    let h1 = pal.fs(18.0);
    let h2 = pal.fs(15.0);
    let h3 = pal.fs(14.0);
    let h4 = pal.fs(13.0);

    let mut style = TextViewStyle::default()
        .paragraph_gap(rems(0.65))
        .heading_font_size(move |level: u8, _base: Pixels| match level {
            1 => h1,
            2 => h2,
            3 => h3,
            _ => h4,
        })
        .code_block(code_block)
        .table(table)
        .inline_code(inline_code);
    style.heading_base_font_size = pal.fs(13.0);
    style.is_dark = pal.is_dark;
    style
}

fn changelog_inline_code_style(pal: Palette) -> StyleRefinement {
    StyleRefinement::default()
        .bg(pal.surface2)
        .text_color(pal.text)
        .border_1()
        .border_color(pal.line_soft)
        .rounded(px(Radius::XS))
        .px(px(4.0))
        .text_size(pal.fs(12.0))
}

fn changelog_blockquote_style(pal: Palette) -> StyleRefinement {
    StyleRefinement::default()
        .border_l_2()
        .border_color(pal.accent_border())
        .bg(pal.surface)
        .rounded(px(Radius::SM))
        .px(px(12.0))
        .py(px(8.0))
        .text_color(pal.muted)
}

fn changelog_list_style(pal: Palette) -> StyleRefinement {
    StyleRefinement::default().text_color(pal.accent_fg)
}

impl SettingsModalView {
    /// Open the in-app Changelog viewer and lazily parse `CHANGELOG.md` once.
    pub(in crate::features::settings) fn open_changelog(&mut self, cx: &mut Context<Self>) {
        self.changelog_open = true;
        self.changelog_scroll.set_offset(point(px(0.0), px(0.0)));
        if self.changelog_state.is_none() {
            self.changelog_state = Some(cx.new(|cx| TextViewState::markdown(CHANGELOG_MD, cx)));
        }
        cx.notify();
    }

    /// Close the in-app Changelog viewer and drop the parsed Markdown view state to keep RAM lean.
    pub(in crate::features::settings) fn close_changelog(&mut self, cx: &mut Context<Self>) {
        self.changelog_open = false;
        self.changelog_state = None;
        cx.notify();
    }

    pub(in crate::features::settings) fn render_changelog_overlay(
        &self,
        lang: Lang,
        pal: Palette,
        cx: &Context<Self>,
    ) -> AnyElement {
        let view_close_bg = cx.entity().clone();
        let view_close_btn = cx.entity().clone();

        let body_fs = pal.fs(13.0);
        let base_view = match &self.changelog_state {
            Some(state) => TextView::new(state),
            None => TextView::markdown("set-changelog-md", CHANGELOG_MD),
        };

        let markdown_view = base_view
            .w_full()
            .min_w(px(0.0))
            .text_size(body_fs)
            .line_height(px((f32::from(body_fs) * 1.55).round()))
            .text_color(pal.text)
            .selectable(true)
            .scrollable(false)
            .style(changelog_markdown_style(pal))
            .inline_code_style(changelog_inline_code_style(pal))
            .blockquote_style(changelog_blockquote_style(pal))
            .list_style(changelog_list_style(pal))
            .markdown_extensions(MarkdownExtensions::default().raw_html(false))
            .link(|link, _| {
                resolve_changelog_link(link.url.as_ref()).map(|resolved| link.clone().url(resolved))
            })
            .link_tooltip(|url, window, cx| Tooltip::new(url.clone()).build(window, cx))
            .on_link_click(|url, event, _, cx| {
                cx.stop_propagation();
                if should_open_link_click(event)
                    && let Some(resolved) = resolve_changelog_link(url.as_ref())
                {
                    open_external(&resolved);
                }
            });

        let body = div()
            .id("set-changelog-scroll")
            .w_full()
            .flex_1()
            .min_h(px(0.0))
            .overflow_y_scroll()
            .track_scroll(&self.changelog_scroll)
            .px(px(20.0))
            .py(px(16.0))
            .child(markdown_view);

        let close_label = t(lang, "Đóng nhật ký thay đổi", "Close changelog");
        let header = div()
            .w_full()
            .h(px(48.0))
            .px(px(16.0))
            .border_b_1()
            .border_color(pal.line_soft)
            .flex()
            .items_center()
            .justify_between()
            .flex_shrink_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .child(icon(IconKind::File, 15.0, pal.accent_fg))
                    .child(
                        div()
                            .text_size(pal.fs(TypeScale::BODY))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text)
                            .child(t(lang, "Nhật ký thay đổi", "Changelog")),
                    )
                    .child(pill_badge(
                        format!("v{CURRENT_VERSION}"),
                        pal.accent_soft,
                        pal.accent_fg,
                    )),
            )
            .child(
                div()
                    .id("set-changelog-close")
                    .role(Role::Button)
                    .aria_label(close_label)
                    .focusable()
                    .tab_stop(true)
                    .size(px(28.0))
                    .rounded(px(Radius::SM))
                    .bg(pal.surface2)
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .hover(move |s| s.bg(pal.surface3))
                    .active(move |s| s.bg(pal.active_subtle))
                    .focus_visible(move |s| s.shadow(Elevation::focus_halo(pal.accent_ring())))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        view_close_btn.update(cx, |this, cx| this.close_changelog(cx));
                    })
                    .child(icon(IconKind::Close, 14.0, pal.muted)),
            );

        let sb = Scrollbar::vertical(&self.changelog_scroll);

        let sheet = div()
            .id("set-changelog-sheet")
            .role(Role::Dialog)
            .aria_label(t(lang, "Nhật ký thay đổi", "Changelog"))
            .w(px(640.0))
            .max_w(relative(0.92))
            .h(px(520.0))
            .max_h(relative(0.88))
            .rounded(px(Radius::SHEET))
            .bg(pal.chat_bg)
            .border_1()
            .border_color(pal.border_strong)
            .shadow(Elevation::sheet(pal.is_dark))
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_click(|_, _, cx| cx.stop_propagation())
            .child(header)
            .child(
                div()
                    .relative()
                    .w_full()
                    .flex_1()
                    .min_h(px(0.0))
                    .flex()
                    .child(body)
                    .child(sb),
            );

        div()
            .id("set-changelog-backdrop")
            .absolute()
            .inset_0()
            .bg(pal.black_alpha(0.54))
            .flex()
            .items_center()
            .justify_center()
            .p(px(16.0))
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                view_close_bg.update(cx, |this, cx| this.close_changelog(cx));
            })
            .child(sheet)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{CHANGELOG_MD, REPO_BLOB_BASE_URL, resolve_changelog_link};

    #[test]
    fn resolve_changelog_link_accepts_https_and_repo_relative_paths() {
        assert_eq!(
            resolve_changelog_link("https://keepachangelog.com/en/1.1.0/"),
            Some("https://keepachangelog.com/en/1.1.0/".to_string())
        );
        assert_eq!(
            resolve_changelog_link("docs/adr/0001-workspace-architecture.md"),
            Some(format!(
                "{REPO_BLOB_BASE_URL}docs/adr/0001-workspace-architecture.md"
            ))
        );
        assert_eq!(
            resolve_changelog_link("./README.md#highlights"),
            Some(format!("{REPO_BLOB_BASE_URL}README.md#highlights"))
        );
    }

    #[test]
    fn resolve_changelog_link_rejects_unsafe_schemes_and_traversal() {
        for bad in [
            "",
            "   ",
            "javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,<script>",
            "mailto:test@example.com",
            "//evil.example/payload",
            "/etc/passwd",
            "../secret.md",
            "docs/../../secret.md",
            r"docs\adr\0001.md",
            "https://example.com/has space",
            "https://",
            "http://example.com/insecure",
            "https://user:pass@example.com/phish",
            "#local-only",
        ] {
            assert_eq!(
                resolve_changelog_link(bad),
                None,
                "expected link to be rejected: {bad:?}"
            );
        }
    }

    #[test]
    fn embedded_changelog_markdown_links_resolve_to_https() {
        let mut checked = 0usize;
        for line in CHANGELOG_MD.lines() {
            let trimmed = line.trim();
            if let Some((_, dest)) = trimmed.split_once("]: ") {
                let resolved = resolve_changelog_link(dest)
                    .unwrap_or_else(|| panic!("reference link failed to resolve: {dest}"));
                assert!(resolved.starts_with("https://"));
                checked += 1;
            }
            let mut rest = trimmed;
            while let Some(idx) = rest.find("](") {
                let after = &rest[idx + 2..];
                if let Some(end) = after.find(')') {
                    let dest = &after[..end];
                    let resolved = resolve_changelog_link(dest)
                        .unwrap_or_else(|| panic!("inline link failed to resolve: {dest}"));
                    assert!(resolved.starts_with("https://"));
                    checked += 1;
                    rest = &after[end + 1..];
                } else {
                    break;
                }
            }
        }
        assert!(
            checked >= 4,
            "expected at least 4 links in CHANGELOG.md, found {checked}"
        );
    }
}
