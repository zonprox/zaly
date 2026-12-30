//! Text, emoji sprite, clickable URL wrap, and @mention rich text rendering for chat bubbles.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ElementId, FontWeight, Global, Hsla, ImageSource, MouseButton, ObjectFit,
    SharedString, TextRun, Window, div, img, px,
};
use gpui_component::text::TextView;
use zalo_content::text::links::{TextLinkPart, split_url_wrap_chunks, split_urls};
use zalo_content::text::mentions::{MentionSegment, split_mentions};
use zalo_content::text::phone::extract_vn_phones;
use zalo_content::text::{TextCodeSegment, parse_text_code_and_vouchers};
use zalo_domain::model as domain;
use zaly_state::{AppRegistry, actions};

use crate::design::format::hash_text_seed;
use crate::design::media_bridge::{
    UiHoverGlobal, is_hovered_link, request_emoji, set_hovered_link,
};
use crate::design::theme::Palette;
use crate::design::tokens::Radius;

use super::code_voucher::{
    render_code_block, render_inline_code_pill, render_voucher_pill, text_has_code_or_voucher,
};
use super::phone_popover::{render_phone_span, split_inline_edge_spaces, split_plain_phone_spans};

pub(super) fn render_async_emoji_sprite(
    pos: &str,
    size_px: f32,
    pal: Palette,
    cx: &mut App,
) -> AnyElement {
    if let Some(cell) = request_emoji(pos, cx) {
        return div()
            .flex()
            .items_center()
            .justify_center()
            .mx(px(1.0))
            .size(px(size_px))
            .flex_shrink_0()
            .child(
                img(ImageSource::Render(cell))
                    .size(px(size_px))
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element();
    }
    // Render subtle circular placeholder to avoid flashing system emoji font while sprite decodes.
    div()
        .mx(px(1.0))
        .size(px(size_px))
        .rounded_full()
        .bg(pal.hover_subtle)
        .flex_shrink_0()
        .into_any_element()
}

fn escape_html_plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

fn estimate_plain_line_px(line: &str, font_px: f32, max_inner_w: f32) -> f32 {
    let mut units = 0.0f32;
    for ch in line.chars() {
        units += match ch {
            ' ' | 'i' | 'l' | 'I' | 'j' | 't' | 'f' | 'r' | '.' | ',' | ':' | ';' | '!' | '\'' => {
                0.36
            }
            'm' | 'w' | 'M' | 'W' => 0.90,
            c if c.is_uppercase() => 0.74,
            c if !c.is_ascii() && (c as u32) > 0x2000 => 1.05,
            _ => 0.59,
        };
    }
    let cap = max_inner_w.clamp(120.0, 514.0);
    (units * font_px + 20.0).clamp(44.0, cap)
}

/// Measure exact visual line width of `line` wrapped to `max_inner_w` using GPUI's text shaper.
/// Falls back to a conservative character-class heuristic if shaping returns an error.
pub(super) fn measure_wrapped_text_width(
    line: &str,
    font_px: f32,
    max_inner_w: f32,
    window: &Window,
) -> f32 {
    let cap = max_inner_w.clamp(120.0, 514.0);
    if line.is_empty() {
        return 12.0;
    }
    let style = window.text_style();
    let run = TextRun {
        len: line.len(),
        font: style.font(),
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    if let Ok(wrapped) = window.text_system().shape_text(
        SharedString::from(line.to_string()),
        px(font_px),
        &[run],
        Some(px(cap)),
        None,
    ) {
        let mut max_visual_w = 0.0_f32;
        for wl in &wrapped {
            let total_w = f32::from(wl.unwrapped_layout.width);
            if wl.wrap_boundaries.is_empty() {
                max_visual_w = max_visual_w.max(total_w);
            } else {
                let mut start_x = 0.0_f32;
                for b in &wl.wrap_boundaries {
                    if let Some(bx) = wl
                        .unwrapped_layout
                        .runs
                        .get(b.run_ix)
                        .and_then(|r| r.glyphs.get(b.glyph_ix))
                        .map(|g| f32::from(g.position.x))
                    {
                        max_visual_w = max_visual_w.max((bx - start_x).max(0.0));
                        start_x = bx;
                    }
                }
                max_visual_w = max_visual_w.max((total_w - start_x).max(0.0));
            }
        }
        if max_visual_w > 0.0 {
            return (max_visual_w.ceil() + 2.0).clamp(12.0, cap);
        }
    }
    estimate_plain_line_px(line, font_px, max_inner_w)
}

fn render_selectable_plain_line(
    id: ElementId,
    line: &str,
    font_px: f32,
    max_inner_w: f32,
    line_h: gpui::Pixels,
    color: Hsla,
    pal: Palette,
    window: &Window,
) -> AnyElement {
    let escaped = escape_html_plain(line);
    let fit_w = measure_wrapped_text_width(line, f32::from(pal.fs(font_px)), max_inner_w, window);
    div()
        .w(px(fit_w))
        .max_w_full()
        .min_w(px(0.0))
        .child(
            TextView::html(id, escaped)
                .selectable(true)
                .text_size(pal.fs(font_px))
                .line_height(line_h)
                .text_color(color),
        )
        .into_any_element()
}

fn estimate_inline_seg_px(seg: &str, font_px: f32, max_inner_w: f32) -> f32 {
    let mut units = 0.0f32;
    for ch in seg.chars() {
        units += match ch {
            ' ' | 'i' | 'l' | 'I' | 'j' | 't' | 'f' | 'r' | '.' | ',' | ':' | ';' | '!' | '\'' => {
                0.36
            }
            'm' | 'w' | 'M' | 'W' => 0.90,
            c if c.is_uppercase() => 0.74,
            c if !c.is_ascii() && (c as u32) > 0x2000 => 1.05,
            _ => 0.59,
        };
    }
    let cap = max_inner_w.clamp(120.0, 514.0);
    (units * font_px + 8.0).clamp(12.0, cap)
}

struct InlinePartsContext {
    font_px: f32,
    max_inner_w: f32,
    line_h: gpui::Pixels,
    emoji_px: f32,
    color: Hsla,
    pal: Palette,
    seed: u64,
    line_idx: usize,
    selectable_plain: bool,
}

fn push_inline_parts_into_row(
    mut row: gpui::Div,
    text_seg: &str,
    ctx: &InlinePartsContext,
    tok_idx: &mut usize,
    cx: &mut App,
) -> gpui::Div {
    let emoji_parts = AppRegistry::get(cx).tokenize_emoji(text_seg);
    let pal = ctx.pal;
    for part in emoji_parts {
        match part {
            domain::EmojiPart::Emoji { pos } => {
                row = row.child(render_async_emoji_sprite(&pos, ctx.emoji_px, pal, cx));
                *tok_idx += 1;
            }
            domain::EmojiPart::Text(seg) => {
                for piece in split_urls(&seg) {
                    match piece {
                        TextLinkPart::Plain(plain) => {
                            if !plain.is_empty() {
                                for (pi, (sub, phone_opt)) in
                                    split_plain_phone_spans(plain).into_iter().enumerate()
                                {
                                    if let Some(pm) = phone_opt {
                                        let pid = ElementId::Name(SharedString::from(format!(
                                            "bub-phone-{:x}-{}-{}-{pi}",
                                            ctx.seed, ctx.line_idx, *tok_idx
                                        )));
                                        row = row.child(render_phone_span(
                                            pid,
                                            &pm,
                                            ctx.font_px,
                                            ctx.line_h,
                                            pal,
                                        ));
                                        continue;
                                    }
                                    if sub.is_empty() {
                                        continue;
                                    }
                                    let mut collapsed = String::with_capacity(sub.len());
                                    let mut prev_sp = false;
                                    for ch in sub.chars() {
                                        if ch == ' ' {
                                            if !prev_sp {
                                                collapsed.push(' ');
                                                prev_sp = true;
                                            }
                                        } else {
                                            collapsed.push(ch);
                                            prev_sp = false;
                                        }
                                    }
                                    if ctx.selectable_plain && !collapsed.trim().is_empty() {
                                        let (lead_sp, core, trail_sp) =
                                            split_inline_edge_spaces(&collapsed);
                                        if lead_sp {
                                            row = row.child(
                                                div()
                                                    .text_color(ctx.color)
                                                    .text_size(pal.fs(ctx.font_px))
                                                    .line_height(ctx.line_h)
                                                    .child(" "),
                                            );
                                        }
                                        if !core.is_empty() {
                                            let fit_w = estimate_inline_seg_px(
                                                core,
                                                f32::from(pal.fs(ctx.font_px)),
                                                ctx.max_inner_w,
                                            );
                                            let seg_id =
                                                ElementId::Name(SharedString::from(format!(
                                                    "bub-inlsel-{:x}-{}-{}-{pi}",
                                                    ctx.seed, ctx.line_idx, *tok_idx
                                                )));
                                            row = row.child(
                                                div()
                                                    .w(px(fit_w))
                                                    .max_w_full()
                                                    .min_w(px(0.0))
                                                    .child(
                                                        TextView::html(
                                                            seg_id,
                                                            escape_html_plain(core),
                                                        )
                                                        .selectable(true)
                                                        .text_size(pal.fs(ctx.font_px))
                                                        .line_height(ctx.line_h)
                                                        .text_color(ctx.color),
                                                    ),
                                            );
                                        }
                                        if trail_sp {
                                            row = row.child(
                                                div()
                                                    .text_color(ctx.color)
                                                    .text_size(pal.fs(ctx.font_px))
                                                    .line_height(ctx.line_h)
                                                    .child(" "),
                                            );
                                        }
                                    } else {
                                        for chunk in collapsed.split_inclusive(' ') {
                                            row = row.child(
                                                div()
                                                    .max_w_full()
                                                    .min_w(px(0.0))
                                                    .text_color(ctx.color)
                                                    .text_size(pal.fs(ctx.font_px))
                                                    .line_height(ctx.line_h)
                                                    .child(chunk.to_string()),
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        TextLinkPart::Url(url) => {
                            let link_key =
                                format!("bub-lnk-{:x}-{}-{}", ctx.seed, ctx.line_idx, *tok_idx);
                            let is_link_hovered = is_hovered_link(cx, &link_key);
                            let link_fg = if is_link_hovered {
                                pal.link_fg()
                            } else {
                                pal.accent_fg
                            };
                            let link_hover_bg = pal.accent_soft;
                            for (ci, uchunk) in split_url_wrap_chunks(url).into_iter().enumerate() {
                                let url_owned = url.to_string();
                                let lkey_hov = link_key.clone();
                                let link_id = ElementId::Name(SharedString::from(format!(
                                    "bub-link-{:x}-{}-{}-{ci}",
                                    ctx.seed, ctx.line_idx, *tok_idx
                                )));
                                row = row.child(
                                    div()
                                        .id(link_id)
                                        .max_w_full()
                                        .min_w(px(0.0))
                                        .rounded(px(Radius::XS))
                                        .when(is_link_hovered, move |s| s.bg(link_hover_bg))
                                        .text_color(link_fg)
                                        .text_size(pal.fs(ctx.font_px))
                                        .line_height(ctx.line_h)
                                        .underline()
                                        .cursor_pointer()
                                        .on_hover(move |hovered, _window, cx| {
                                            if set_hovered_link(cx, &lkey_hov, ci, *hovered) {
                                                AppRegistry::cloned(cx)
                                                    .chat
                                                    .update(cx, |_, cx| cx.notify());
                                            }
                                        })
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            crate::features::open_url_or_group_invite(
                                                &url_owned, cx,
                                            );
                                        })
                                        .child(uchunk.to_string()),
                                );
                            }
                        }
                    }
                    *tok_idx += 1;
                }
            }
        }
    }
    row
}

/// Render message text with async Zalo sprite emojis, 1..=3 emoji scaling, wrappable URLs, and copy.
pub(super) fn render_bubble_rich_text(
    text: &str,
    font_px: f32,
    max_inner_w: f32,
    color: Hsla,
    pal: Palette,
    window: &Window,
    cx: &mut App,
) -> AnyElement {
    let (is_emoji_only, only_parts) = {
        let reg = AppRegistry::get(cx);
        (
            reg.emoji_only_count(text).is_some(),
            reg.tokenize_emoji(text.trim()),
        )
    };
    if is_emoji_only {
        let mut row = div().flex().items_center().gap(px(4.0)).py(px(2.0));
        for part in only_parts {
            if let domain::EmojiPart::Emoji { pos } = part {
                row = row.child(render_async_emoji_sprite(&pos, 38.0, pal, cx));
            }
        }
        return row.into_any_element();
    }

    let seed = hash_text_seed(text);
    let scaled_px = f32::from(pal.fs(font_px));
    let emoji_px = (scaled_px * 1.24).round().clamp(16.0, 24.0);
    let line_h = px((scaled_px * 1.35).round());

    if text_has_code_or_voucher(text) {
        let lang = AppRegistry::get(cx).lang(cx);
        let mut col = div()
            .max_w(px(max_inner_w))
            .min_w(px(0.0))
            .flex()
            .flex_col()
            .gap(px(2.0))
            .text_size(pal.fs(font_px))
            .line_height(line_h)
            .text_color(color);

        let new_row = || {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .max_w_full()
                .min_w(px(0.0))
                .text_size(pal.fs(font_px))
                .line_height(line_h)
        };
        let mut cur_row = new_row();
        let mut cur_has_content = false;
        let mut line_idx = 0usize;
        let mut tok_idx = 0usize;

        for (seg_idx, seg) in parse_text_code_and_vouchers(text).into_iter().enumerate() {
            match seg {
                TextCodeSegment::CodeBlock { language, code } => {
                    if cur_has_content {
                        col = col.child(cur_row);
                        cur_row = new_row();
                        cur_has_content = false;
                    }
                    col = col.child(render_code_block(
                        seed,
                        seg_idx,
                        language.as_deref(),
                        &code,
                        max_inner_w,
                        pal,
                        lang,
                        cx,
                    ));
                }
                TextCodeSegment::InlineCode(code) => {
                    cur_row = cur_row.child(render_inline_code_pill(
                        seed, seg_idx, &code, font_px, pal, lang, cx,
                    ));
                    cur_has_content = true;
                }
                TextCodeSegment::VoucherCode(code) => {
                    cur_row = cur_row.child(render_voucher_pill(
                        seed, seg_idx, &code, font_px, pal, lang, cx,
                    ));
                    cur_has_content = true;
                }
                TextCodeSegment::Plain(plain) => {
                    let parts: Vec<&str> = plain.split('\n').collect();
                    for (pi, piece) in parts.iter().enumerate() {
                        if pi > 0 {
                            if cur_has_content {
                                col = col.child(cur_row);
                            } else {
                                col = col.child(div().h(px((font_px * 0.48).round())));
                            }
                            cur_row = new_row();
                            cur_has_content = false;
                            line_idx += 1;
                        }
                        if !piece.is_empty() {
                            let inline_ctx = InlinePartsContext {
                                font_px,
                                max_inner_w,
                                line_h,
                                emoji_px,
                                color,
                                pal,
                                seed: seed ^ (seg_idx as u64 * 29),
                                line_idx,
                                selectable_plain: true,
                            };
                            cur_row = push_inline_parts_into_row(
                                cur_row,
                                piece,
                                &inline_ctx,
                                &mut tok_idx,
                                cx,
                            );
                            cur_has_content = true;
                        }
                    }
                }
            }
        }
        if cur_has_content {
            col = col.child(cur_row);
        }
        return col.into_any_element();
    }

    let mut col = div()
        .max_w(px(max_inner_w))
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(0.0))
        .text_size(pal.fs(font_px))
        .line_height(line_h)
        .text_color(color);

    for (line_idx, line) in text.split('\n').enumerate() {
        if line.is_empty() {
            col = col.child(div().h(px((font_px * 0.48).round())));
            continue;
        }

        let emoji_parts = AppRegistry::get(cx).tokenize_emoji(line);
        let has_emoji = emoji_parts
            .iter()
            .any(|p| matches!(p, domain::EmojiPart::Emoji { .. }));
        let has_url = line.contains("http://") || line.contains("https://");
        let has_phone = !extract_vn_phones(line).is_empty();

        if !has_emoji && !has_url && !has_phone {
            let line_id =
                ElementId::Name(SharedString::from(format!("bub-sel-{seed:x}-{line_idx}")));
            col = col.child(render_selectable_plain_line(
                line_id,
                line,
                font_px,
                max_inner_w,
                line_h,
                color,
                pal,
                window,
            ));
            continue;
        }

        let row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .max_w_full()
            .min_w(px(0.0))
            .text_size(pal.fs(font_px))
            .line_height(line_h);
        let mut tok_idx = 0usize;
        let ctx = InlinePartsContext {
            font_px,
            max_inner_w,
            line_h,
            emoji_px,
            color,
            pal,
            seed,
            line_idx,
            selectable_plain: true,
        };
        let row = push_inline_parts_into_row(row, line, &ctx, &mut tok_idx, cx);
        col = col.child(row);
    }

    col.into_any_element()
}

fn is_hovered_mention(cx: &App, key: &str) -> bool {
    cx.try_global::<UiHoverGlobal>()
        .and_then(|g| g.hovered_mention.as_ref())
        .is_some_and(|(k, _)| k == key)
}

fn set_hovered_mention(cx: &mut App, key: &str, part_idx: usize, hovered: bool) -> bool {
    let g = cx.default_global::<UiHoverGlobal>();
    if hovered {
        let next = (key.to_string(), part_idx);
        if g.hovered_mention.as_ref() != Some(&next) {
            g.hovered_mention = Some(next);
            return true;
        }
    } else if g
        .hovered_mention
        .as_ref()
        .is_some_and(|(k, idx)| k == key && *idx == part_idx)
    {
        g.hovered_mention = None;
        return true;
    }
    false
}

#[derive(Default)]
struct MentionSegCacheGlobal {
    entries: HashMap<(u64, usize, usize), Vec<MentionSegment>>,
}

impl Global for MentionSegCacheGlobal {}

fn mention_cache_key(
    text: &str,
    mentions: &[domain::MentionSpan],
    members: &[domain::GroupMember],
) -> (u64, usize, usize) {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    for m in mentions {
        m.uid.hash(&mut h);
        m.pos.hash(&mut h);
        m.len.hash(&mut h);
    }
    members.len().hash(&mut h);
    if let Some(first) = members.first() {
        first.uid.hash(&mut h);
        first.name.hash(&mut h);
    }
    if let Some(last) = members.last() {
        last.uid.hash(&mut h);
        last.name.hash(&mut h);
    }
    (h.finish(), text.len(), members.len())
}

pub(super) struct MentionRichTextProps<'a> {
    pub text: &'a str,
    pub mentions: &'a [domain::MentionSpan],
    pub member_index: &'a domain::GroupMemberIndex,
    pub font_px: f32,
    pub max_inner_w: f32,
    pub color: Hsla,
    pub pal: Palette,
    pub msg_idx: usize,
}

/// Prefer contact alias from `SocialStore::aliases` for `@mention` labels even when raw `label` is non-empty.
pub fn resolve_mention_display_label(
    label: &str,
    uid: &str,
    is_all: bool,
    aliases: &HashMap<String, String>,
) -> String {
    let uid_t = uid.trim();
    if !is_all
        && !uid_t.is_empty()
        && uid_t != "-1"
        && let Some(alias) = aliases
            .get(uid_t)
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
    {
        let trailing_space = if label.ends_with(' ') { " " } else { "" };
        return format!("@{alias}{trailing_space}");
    }
    label.to_string()
}

pub(super) fn render_mention_rich_text(
    props: MentionRichTextProps<'_>,
    window: &Window,
    cx: &mut App,
) -> AnyElement {
    let segs = if !props.mentions.is_empty() || !props.text.contains('@') {
        split_mentions(props.text, props.mentions, &[])
    } else {
        let key = {
            let members = &AppRegistry::get(cx).info.read(cx).group_info.members;
            mention_cache_key(props.text, props.mentions, members)
        };
        if let Some(cached) = cx
            .try_global::<MentionSegCacheGlobal>()
            .and_then(|g| g.entries.get(&key))
            .cloned()
        {
            cached
        } else {
            let computed = {
                let members = &AppRegistry::get(cx).info.read(cx).group_info.members;
                split_mentions(props.text, props.mentions, members)
            };
            let g = cx.default_global::<MentionSegCacheGlobal>();
            if g.entries.len() >= 256 {
                g.entries.clear();
            }
            g.entries.insert(key, computed.clone());
            computed
        }
    };
    let has_mention = segs
        .iter()
        .any(|s| matches!(s, MentionSegment::Mention { .. }));

    if !has_mention {
        return render_bubble_rich_text(
            props.text,
            props.font_px,
            props.max_inner_w,
            props.color,
            props.pal,
            window,
            cx,
        );
    }

    let pal = props.pal;
    let seed = hash_text_seed(props.text) ^ (props.msg_idx as u64 * 131);
    let scaled_px = f32::from(pal.fs(props.font_px));
    let emoji_px = (scaled_px * 1.24).round().clamp(16.0, 24.0);
    let line_h = px((scaled_px * 1.35).round());

    let mut col = div()
        .max_w(px(props.max_inner_w))
        .min_w(px(0.0))
        .flex()
        .flex_col()
        .gap(px(0.0))
        .text_size(pal.fs(props.font_px))
        .line_height(line_h)
        .text_color(props.color);

    let new_row = || {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .max_w_full()
            .min_w(px(0.0))
            .text_size(pal.fs(props.font_px))
            .line_height(line_h)
    };

    let mut cur_row = new_row();
    let mut cur_has_content = false;
    let mut prev_line_emitted = false;
    let mut line_idx = 0usize;
    let mut tok_idx = 0usize;

    let segs_len = segs.len();
    for (si, seg) in segs.into_iter().enumerate() {
        match seg {
            MentionSegment::Text(t) => {
                if text_has_code_or_voucher(&t) {
                    let lang = AppRegistry::get(cx).lang(cx);
                    for (seg_idx, cseg) in parse_text_code_and_vouchers(&t).into_iter().enumerate()
                    {
                        match cseg {
                            TextCodeSegment::CodeBlock { language, code } => {
                                if cur_has_content {
                                    col = col.child(cur_row);
                                    cur_row = new_row();
                                    cur_has_content = false;
                                }
                                col = col.child(render_code_block(
                                    seed ^ (si as u64 * 17),
                                    seg_idx,
                                    language.as_deref(),
                                    &code,
                                    props.max_inner_w,
                                    pal,
                                    lang,
                                    cx,
                                ));
                                prev_line_emitted = true;
                            }
                            TextCodeSegment::InlineCode(code) => {
                                cur_row = cur_row.child(render_inline_code_pill(
                                    seed ^ (si as u64 * 17),
                                    seg_idx,
                                    &code,
                                    props.font_px,
                                    pal,
                                    lang,
                                    cx,
                                ));
                                cur_has_content = true;
                                prev_line_emitted = false;
                            }
                            TextCodeSegment::VoucherCode(code) => {
                                cur_row = cur_row.child(render_voucher_pill(
                                    seed ^ (si as u64 * 17),
                                    seg_idx,
                                    &code,
                                    props.font_px,
                                    pal,
                                    lang,
                                    cx,
                                ));
                                cur_has_content = true;
                                prev_line_emitted = false;
                            }
                            TextCodeSegment::Plain(plain) => {
                                let parts: Vec<&str> = plain.split('\n').collect();
                                for (pi, piece) in parts.iter().enumerate() {
                                    if pi > 0 {
                                        if cur_has_content {
                                            col = col.child(cur_row);
                                        } else if !prev_line_emitted {
                                            col = col
                                                .child(div().h(px((props.font_px * 0.48).round())));
                                        }
                                        cur_row = new_row();
                                        cur_has_content = false;
                                        prev_line_emitted = false;
                                        line_idx += 1;
                                    }
                                    if !piece.is_empty() {
                                        let inline_ctx = InlinePartsContext {
                                            font_px: props.font_px,
                                            max_inner_w: props.max_inner_w,
                                            line_h,
                                            emoji_px,
                                            color: props.color,
                                            pal,
                                            seed: seed ^ (si as u64 * 17) ^ (seg_idx as u64 * 31),
                                            line_idx,
                                            selectable_plain: true,
                                        };
                                        cur_row = push_inline_parts_into_row(
                                            cur_row,
                                            piece,
                                            &inline_ctx,
                                            &mut tok_idx,
                                            cx,
                                        );
                                        cur_has_content = true;
                                        prev_line_emitted = false;
                                    }
                                }
                            }
                        }
                    }
                    continue;
                }
                let parts: Vec<&str> = t.split('\n').collect();
                for (pi, piece) in parts.iter().enumerate() {
                    if pi > 0 {
                        if cur_has_content {
                            col = col.child(cur_row);
                        } else if !prev_line_emitted {
                            col = col.child(div().h(px((props.font_px * 0.48).round())));
                        }
                        cur_row = new_row();
                        cur_has_content = false;
                        prev_line_emitted = false;
                        line_idx += 1;
                    }
                    if !piece.is_empty() {
                        let has_emo = AppRegistry::get(cx)
                            .tokenize_emoji(piece)
                            .iter()
                            .any(|p| matches!(p, domain::EmojiPart::Emoji { .. }));
                        let has_url = piece.contains("http://") || piece.contains("https://");
                        let has_phone = !extract_vn_phones(piece).is_empty();
                        let standalone_line = !cur_has_content
                            && ((pi > 0 && (pi + 1 < parts.len() || si + 1 == segs_len))
                                || (pi == 0 && si == 0 && parts.len() > 1));
                        if standalone_line && !has_emo && !has_url && !has_phone {
                            let lid = ElementId::Name(SharedString::from(format!(
                                "mtn-sel-{seed:x}-{si}-{pi}"
                            )));
                            col = col.child(render_selectable_plain_line(
                                lid,
                                piece,
                                props.font_px,
                                props.max_inner_w,
                                line_h,
                                props.color,
                                pal,
                                window,
                            ));
                            cur_has_content = false;
                            prev_line_emitted = true;
                        } else {
                            let inline_ctx = InlinePartsContext {
                                font_px: props.font_px,
                                max_inner_w: props.max_inner_w,
                                line_h,
                                emoji_px,
                                color: props.color,
                                pal,
                                seed: seed ^ (si as u64 * 17),
                                line_idx,
                                selectable_plain: true,
                            };
                            cur_row = push_inline_parts_into_row(
                                cur_row,
                                piece,
                                &inline_ctx,
                                &mut tok_idx,
                                cx,
                            );
                            cur_has_content = true;
                            prev_line_emitted = false;
                        }
                    }
                }
            }
            MentionSegment::Mention {
                text: raw_label,
                uid,
                is_all,
            } => {
                let label = {
                    let soc = AppRegistry::get(cx).social.read(cx);
                    resolve_mention_display_label(&raw_label, &uid, is_all, &soc.aliases)
                };
                let mem_match = props
                    .member_index
                    .resolve(&uid, label.trim_start_matches('@'))
                    .cloned();
                let clickable_mention = !is_all && !uid.is_empty() && uid != "-1";
                let mention_key = format!("{}-{si}", props.msg_idx);
                let is_mention_hovered = clickable_mention && is_hovered_mention(cx, &mention_key);
                let chip_fg = if is_all {
                    pal.amber
                } else if is_mention_hovered {
                    pal.link_fg()
                } else {
                    pal.accent_fg
                };
                for (wi, word) in label.split_inclusive(' ').enumerate() {
                    let mkey_hov = mention_key.clone();
                    let label_click = label.clone();
                    let uid_click = uid.clone();
                    let mem_click = mem_match.clone();
                    let hover_bg = pal.accent_soft;
                    cur_row = cur_row.child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "mtn-{}-{si}-{wi}",
                                props.msg_idx
                            ))))
                            .max_w_full()
                            .min_w(px(0.0))
                            .rounded(px(Radius::XS))
                            .when(is_mention_hovered, move |el| el.bg(hover_bg))
                            .text_size(pal.fs(props.font_px))
                            .line_height(line_h)
                            .font_weight(if is_all {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(chip_fg)
                            .when(clickable_mention, |el| {
                                el.cursor_pointer()
                                    .on_hover(move |hovered, _window, cx| {
                                        if set_hovered_mention(cx, &mkey_hov, wi, *hovered) {
                                            AppRegistry::cloned(cx)
                                                .chat
                                                .update(cx, |_, cx| cx.notify());
                                        }
                                    })
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        let member = mem_click.clone().unwrap_or_else(|| {
                                            domain::GroupMember {
                                                uid: uid_click.clone(),
                                                name: label_click
                                                    .trim_start_matches('@')
                                                    .to_string(),
                                                ..Default::default()
                                            }
                                        });
                                        actions::social::open_person_card(member, cx);
                                    })
                            })
                            .child(word.to_string()),
                    );
                }
                cur_has_content = true;
                prev_line_emitted = false;
            }
        }
    }

    if cur_has_content {
        col = col.child(cur_row);
    }

    col.into_any_element()
}
