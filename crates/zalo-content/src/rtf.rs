//! Parser for Zalo RTF-formatted messages (`action: "rtf"` + `params.styles[]` / `textProperties`)
//! and ZStyle attributes (text color, background color / gradient, bold/italic/underline/strikethrough,
//! font size `f_<px>`, lists `lst_1`/`lst_2`, indentation `ind_<px>`, urgency level).

use serde_json::Value;

pub use zalo_domain::model::message::{
    MentionSpan, RtfDocument, RtfLine, RtfListKind, RtfRun, RtfStyleSpan,
};

pub use crate::color::{sanitize_bg_css, sanitize_hex_color};

pub const MAX_LIST_LEVEL: u8 = 4;
pub const DEFAULT_MAX_UTF16_CHUNK: usize = 2000;

/// Single outbound message chunk produced by [`split_utf16_preserving_styles_and_mentions`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextChunk {
    pub text: String,
    pub styles: Vec<RtfStyleSpan>,
    pub mentions: Vec<MentionSpan>,
}

const MAX_RTF_TEXT_BYTES: usize = 64 * 1024;
const MAX_RTF_STYLES: usize = 512;
const MAX_RTF_STYLE_TOKENS: usize = 32;

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Parse message `content` JSON into `RtfDocument` if `action: "rtf"`,
/// `styles[]` is present, or lightweight ZStyle `background`/`bgColor` is set.
pub fn parse_rtf(content: &str) -> Option<RtfDocument> {
    parse_rtf_with_fallback(content, "")
}

/// Like [`parse_rtf`], falling back to `fallback_text` when `content` JSON has been
/// storage-compacted (redundant `title`/`text` stripped, keeping `action: "rtf"` and `params.styles[]`).
pub fn parse_rtf_with_fallback(content: &str, fallback_text: &str) -> Option<RtfDocument> {
    let t = content.trim();
    if !t.starts_with('{') {
        return None;
    }
    let root: Value = serde_json::from_str(t).ok()?;
    let action = root
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();

    let params: Value = match root.get("params") {
        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
        Some(v @ Value::Object(_)) => v.clone(),
        _ => Value::Null,
    };
    let text_props: Value = match root
        .get("textProperties")
        .or_else(|| params.get("textProperties"))
    {
        Some(Value::String(s)) => serde_json::from_str(s).unwrap_or(Value::Null),
        Some(v @ Value::Object(_)) => v.clone(),
        _ => Value::Null,
    };

    let styles = params
        .get("styles")
        .or_else(|| text_props.get("styles"))
        .or_else(|| root.get("styles"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let card_bg = [
        params.get("bgColor"),
        params.get("backgroundColor"),
        params.get("background"),
        params.get("bg"),
        root.get("bgColor"),
        root.get("background"),
    ]
    .into_iter()
    .flatten()
    .find_map(|v| v.as_str().and_then(sanitize_bg_css));

    let card_fg = [
        params.get("textColor"),
        params.get("color"),
        root.get("textColor"),
    ]
    .into_iter()
    .flatten()
    .find_map(|v| v.as_str().and_then(sanitize_hex_color));

    let urgency = root
        .get("specialMsgType")
        .or_else(|| params.get("urgency"))
        .and_then(Value::as_i64)
        .unwrap_or(0);

    let is_rtf = action.eq_ignore_ascii_case("rtf") || !styles.is_empty() || card_bg.is_some();
    if !is_rtf {
        return None;
    }

    let raw_text = root
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            root.get("text")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            root.get("description")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| (!fallback_text.trim().is_empty()).then_some(fallback_text))
        .unwrap_or("");

    if raw_text.is_empty() {
        return None;
    }

    let bounded_text = truncate_utf8_bytes(raw_text, MAX_RTF_TEXT_BYTES);
    let doc = build_rtf_doc(bounded_text, &styles, card_bg, card_fg, urgency);
    doc.is_renderable().then_some(doc)
}

#[derive(Clone, Default)]
struct CharStyle {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    color: Option<String>,
    bg_color: Option<String>,
    font_size: Option<u8>,
    list: RtfListKind,
    indent: u16,
}

#[derive(Clone, Default)]
struct StyleDelta {
    bold: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    color: Option<String>,
    bg_color: Option<String>,
    font_size: Option<u8>,
    list: RtfListKind,
    indent: Option<u16>,
}

impl StyleDelta {
    fn apply_to(&self, cs: &mut CharStyle) {
        if self.bold {
            cs.bold = true;
        }
        if self.italic {
            cs.italic = true;
        }
        if self.underline {
            cs.underline = true;
        }
        if self.strike {
            cs.strike = true;
        }
        if let Some(ref c) = self.color {
            cs.color = Some(c.clone());
        }
        if let Some(ref bg) = self.bg_color {
            cs.bg_color = Some(bg.clone());
        }
        if let Some(fs) = self.font_size {
            cs.font_size = Some(fs);
        }
        if self.list != RtfListKind::None {
            cs.list = self.list;
        }
        if let Some(ind) = self.indent {
            cs.indent = ind;
        }
    }
}

fn build_rtf_doc(
    text: &str,
    styles: &[Value],
    card_bg: Option<String>,
    card_fg: Option<String>,
    urgency: i64,
) -> RtfDocument {
    let text = truncate_utf8_bytes(text, MAX_RTF_TEXT_BYTES);
    let chars: Vec<(usize, char)> = {
        let mut v = Vec::with_capacity(text.chars().count());
        let mut u16_pos = 0usize;
        for ch in text.chars() {
            v.push((u16_pos, ch));
            u16_pos += ch.len_utf16();
        }
        v
    };
    let mut per_char: Vec<CharStyle> = vec![CharStyle::default(); chars.len()];

    for item in styles.iter().take(MAX_RTF_STYLES) {
        let start = item.get("start").and_then(Value::as_u64).unwrap_or(0) as usize;
        let len = item.get("len").and_then(Value::as_u64).unwrap_or(0) as usize;
        let st_str = item.get("st").and_then(Value::as_str).unwrap_or("");
        if len == 0 || st_str.is_empty() {
            continue;
        }
        let end = start.saturating_add(len);
        let first = chars.partition_point(|&(u16_off, ch)| u16_off + ch.len_utf16() <= start);
        if first >= chars.len() {
            continue;
        }
        let last = first + chars[first..].partition_point(|&(u16_off, _)| u16_off < end);
        if first >= last {
            continue;
        }
        let delta = parse_style_delta(st_str);
        for cs in &mut per_char[first..last] {
            delta.apply_to(cs);
        }
    }

    let mut lines: Vec<RtfLine> = Vec::new();
    let mut cur_line = RtfLine::default();
    let mut cur_run: Option<RtfRun> = None;

    for (idx, (_, ch)) in chars.iter().enumerate() {
        let cs = &per_char[idx];
        if *ch == '\n' {
            if let Some(r) = cur_run.take() {
                cur_line.runs.push(r);
            }
            lines.push(std::mem::take(&mut cur_line));
            continue;
        }
        if cur_line.list == RtfListKind::None && cs.list != RtfListKind::None {
            cur_line.list = cs.list;
        }
        if cur_line.indent == 0 && cs.indent > 0 {
            cur_line.indent = cs.indent;
        }
        let same = cur_run.as_ref().is_some_and(|r| {
            r.bold == cs.bold
                && r.italic == cs.italic
                && r.underline == cs.underline
                && r.strike == cs.strike
                && r.color == cs.color
                && r.bg_color == cs.bg_color
                && r.font_size == cs.font_size
        });
        if same {
            if let Some(r) = cur_run.as_mut() {
                r.text.push(*ch);
            }
        } else {
            if let Some(r) = cur_run.take() {
                cur_line.runs.push(r);
            }
            cur_run = Some(RtfRun {
                text: ch.to_string(),
                bold: cs.bold,
                italic: cs.italic,
                underline: cs.underline,
                strike: cs.strike,
                color: cs.color.clone(),
                bg_color: cs.bg_color.clone(),
                font_size: cs.font_size,
            });
        }
    }
    if let Some(r) = cur_run.take() {
        cur_line.runs.push(r);
    }
    if !cur_line.runs.is_empty() || lines.is_empty() {
        lines.push(cur_line);
    }

    RtfDocument {
        lines,
        card_bg,
        card_fg,
        urgency,
    }
}

fn parse_style_delta(st: &str) -> StyleDelta {
    let mut delta = StyleDelta::default();
    for tok in st
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .take(MAX_RTF_STYLE_TOKENS)
    {
        match tok {
            "b" => delta.bold = true,
            "i" => delta.italic = true,
            "u" => delta.underline = true,
            "s" => delta.strike = true,
            "lst_1" => delta.list = RtfListKind::Unordered,
            "lst_2" => delta.list = RtfListKind::Ordered,
            _ if tok.starts_with("c_") => {
                if let Some(hex) = sanitize_hex_color(&tok[2..]) {
                    delta.color = Some(hex);
                }
            }
            _ if tok.starts_with("bg_") => {
                if let Some(hex) = sanitize_hex_color(&tok[3..]) {
                    delta.bg_color = Some(hex);
                }
            }
            _ if tok.starts_with("f_") => {
                if let Ok(px) = tok[2..].parse::<u8>() {
                    delta.font_size = Some(px.clamp(12, 24));
                }
            }
            _ if tok.starts_with("ind_") => {
                if let Ok(v) = tok[4..].parse::<u16>() {
                    let px = if v <= 5 { v * 16 } else { v };
                    delta.indent = Some(px.min(64));
                }
            }
            _ if tok.starts_with("lvl_") => {
                if let Ok(lvl) = tok[4..].parse::<u16>() {
                    delta.indent = Some(lvl.min(MAX_LIST_LEVEL as u16) * 16);
                }
            }
            _ => {}
        }
    }
    delta
}

/// Convert pixel indentation (`0..=64`) to nested list level (`0..=4`).
pub const fn list_level_from_indent(indent: u16) -> u8 {
    let lvl = indent / 16;
    if lvl > MAX_LIST_LEVEL as u16 {
        MAX_LIST_LEVEL
    } else {
        lvl as u8
    }
}

/// Convert nested list level (`0..=4`) to pixel indentation (`0..=64`).
pub const fn indent_from_list_level(level: u8) -> u16 {
    let clamped = if level > MAX_LIST_LEVEL {
        MAX_LIST_LEVEL
    } else {
        level
    };
    (clamped as u16) * 16
}

/// Distinct unordered bullet glyph for nested list `level` (`0..=4`).
pub const fn format_unordered_marker(level: u8) -> &'static str {
    match level {
        0 => "•",
        1 => "◦",
        2 => "▪",
        3 => "‣",
        _ => "–",
    }
}

fn to_alpha_label(index_1_based: usize, uppercase: bool) -> String {
    let mut n = index_1_based.max(1);
    let mut chars = Vec::new();
    while n > 0 {
        n -= 1;
        let rem = (n % 26) as u8;
        let base = if uppercase { b'A' } else { b'a' };
        chars.push((base + rem) as char);
        n /= 26;
    }
    chars.reverse();
    chars.into_iter().collect()
}

fn to_roman_label(index_1_based: usize, uppercase: bool) -> String {
    let n = index_1_based.max(1);
    if n >= 4000 {
        return n.to_string();
    }
    const TABLE: &[(usize, &str)] = &[
        (1000, "M"),
        (900, "CM"),
        (500, "D"),
        (400, "CD"),
        (100, "C"),
        (90, "XC"),
        (50, "L"),
        (40, "XL"),
        (10, "X"),
        (9, "IX"),
        (5, "V"),
        (4, "IV"),
        (1, "I"),
    ];
    let mut rem = n;
    let mut out = String::new();
    for &(val, sym) in TABLE {
        while rem >= val {
            out.push_str(sym);
            rem -= val;
        }
    }
    if uppercase {
        out
    } else {
        out.to_ascii_lowercase()
    }
}

/// Format an ordered list marker using level-aware progression (`1 -> a -> i -> A -> I`).
pub fn format_ordered_marker(level: u8, index_1_based: usize) -> String {
    let idx = index_1_based.max(1);
    match level % 5 {
        0 => format!("{idx}."),
        1 => format!("{}.", to_alpha_label(idx, false)),
        2 => format!("{}.", to_roman_label(idx, false)),
        3 => format!("{}.", to_alpha_label(idx, true)),
        _ => format!("{}.", to_roman_label(idx, true)),
    }
}

/// Safely strip a leading visual list marker (`• `, `◦ `, `▪ `, `‣ `, `– `, `- `, `* `,
/// `1. `, `a. `, `iv. `, `A. `, `I. `) at valid UTF-8 character boundaries without panicking.
pub fn strip_list_prefix_safe(line: &str) -> &str {
    let trimmed = line.trim_start_matches([' ', '\t']);
    for bullet in ["• ", "◦ ", "▪ ", "‣ ", "– ", "- ", "* "] {
        if let Some(rest) = trimmed.strip_prefix(bullet) {
            return rest;
        }
    }
    if let Some((dot_idx, _)) = trimmed.char_indices().find(|&(_, ch)| ch == '.') {
        let prefix = &trimmed[..dot_idx];
        let after_dot = &trimmed[dot_idx + 1..];
        if !prefix.is_empty()
            && prefix.len() <= 8
            && after_dot.starts_with(' ')
            && (prefix.chars().all(|c| c.is_ascii_digit())
                || prefix.chars().all(|c| c.is_ascii_alphabetic()))
        {
            return &after_dot[1..];
        }
    }
    line
}

/// Detect leading indentation (`0..=4`) and list marker (`Unordered` or `Ordered`) on `line`.
pub fn detect_list_line(line: &str) -> Option<(RtfListKind, u8, &str)> {
    let mut spaces = 0usize;
    let mut byte_off = 0usize;
    for (idx, ch) in line.char_indices() {
        match ch {
            ' ' => {
                spaces += 1;
                byte_off = idx + 1;
            }
            '\t' => {
                spaces += 2;
                byte_off = idx + 1;
            }
            _ => break,
        }
    }
    let level = ((spaces / 2) as u8).min(MAX_LIST_LEVEL);
    let rest = &line[byte_off..];
    for bullet in ["• ", "◦ ", "▪ ", "‣ ", "– ", "- ", "* "] {
        if let Some(body) = rest.strip_prefix(bullet) {
            return Some((RtfListKind::Unordered, level, body));
        }
    }
    if let Some((dot_idx, _)) = rest.char_indices().find(|&(_, ch)| ch == '.') {
        let prefix = &rest[..dot_idx];
        let after_dot = &rest[dot_idx + 1..];
        if !prefix.is_empty()
            && prefix.len() <= 8
            && after_dot.starts_with(' ')
            && (prefix.chars().all(|c| c.is_ascii_digit())
                || prefix.chars().all(|c| c.is_ascii_alphabetic()))
        {
            return Some((RtfListKind::Ordered, level, &after_dot[1..]));
        }
    }
    None
}

/// Split `text` into chunks of at most `max_utf16` UTF-16 code units along paragraph or word
/// boundaries, preserving surrogate pairs and recalculating UTF-16 `styles` and `mentions`
/// offsets in strictly ascending order per chunk.
pub fn split_utf16_preserving_styles_and_mentions(
    text: &str,
    styles: &[RtfStyleSpan],
    mentions: &[MentionSpan],
    max_utf16: usize,
) -> Vec<TextChunk> {
    if text.is_empty() {
        return Vec::new();
    }
    let limit = max_utf16.max(1);
    let mut pts: Vec<(usize, usize, char)> = Vec::with_capacity(text.chars().count() + 1);
    let mut u16_total = 0usize;
    for (byte_idx, ch) in text.char_indices() {
        pts.push((u16_total, byte_idx, ch));
        u16_total += ch.len_utf16();
    }
    pts.push((u16_total, text.len(), '\0'));

    let build_chunk = |start_idx: usize, end_idx: usize| -> TextChunk {
        let start_u16 = pts[start_idx].0;
        let end_u16 = pts[end_idx].0;
        let start_b = pts[start_idx].1;
        let end_b = pts[end_idx].1;

        let mut chunk_styles: Vec<RtfStyleSpan> = styles
            .iter()
            .filter_map(|s| {
                if s.len == 0 {
                    return None;
                }
                let s_end = s.start.saturating_add(s.len);
                let ov_start = s.start.max(start_u16);
                let ov_end = s_end.min(end_u16);
                if ov_end > ov_start {
                    Some(RtfStyleSpan {
                        start: ov_start - start_u16,
                        len: ov_end - ov_start,
                        st: s.st.clone(),
                    })
                } else {
                    None
                }
            })
            .collect();
        chunk_styles.sort_by(|a, b| {
            a.start
                .cmp(&b.start)
                .then_with(|| a.len.cmp(&b.len))
                .then_with(|| a.st.cmp(&b.st))
        });

        let mut chunk_mentions: Vec<MentionSpan> = mentions
            .iter()
            .filter_map(|m| {
                if m.len == 0 {
                    return None;
                }
                let m_end = m.pos.saturating_add(m.len);
                let ov_start = m.pos.max(start_u16);
                let ov_end = m_end.min(end_u16);
                if ov_end > ov_start {
                    Some(MentionSpan {
                        uid: m.uid.clone(),
                        pos: ov_start - start_u16,
                        len: ov_end - ov_start,
                    })
                } else {
                    None
                }
            })
            .collect();
        chunk_mentions.sort_by(|a, b| {
            a.pos
                .cmp(&b.pos)
                .then_with(|| a.len.cmp(&b.len))
                .then_with(|| a.uid.cmp(&b.uid))
        });

        TextChunk {
            text: text[start_b..end_b].to_string(),
            styles: chunk_styles,
            mentions: chunk_mentions,
        }
    };

    let last_pt = pts.len() - 1;
    if u16_total <= limit {
        return vec![build_chunk(0, last_pt)];
    }

    let mut out = Vec::new();
    let mut cur_idx = 0usize;
    while cur_idx < last_pt {
        let cur_u16 = pts[cur_idx].0;
        let max_end_u16 = cur_u16.saturating_add(limit);
        let mut hard_end_idx =
            cur_idx + pts[cur_idx..].partition_point(|&(u, _, _)| u <= max_end_u16);
        // Partition point lands one past the last point <= max_end_u16.
        hard_end_idx = hard_end_idx.saturating_sub(1);
        if hard_end_idx <= cur_idx {
            hard_end_idx = (cur_idx + 1).min(last_pt);
        }

        let mut split_idx = hard_end_idx;
        if hard_end_idx < last_pt {
            // Avoid splitting inside a mention span when a clean cut before the mention exists.
            while let Some(m) = mentions.iter().find(|m| {
                let split_u16 = pts[split_idx].0;
                m.len > 0
                    && m.pos > cur_u16
                    && m.pos < split_u16
                    && m.pos.saturating_add(m.len) > split_u16
            }) {
                let mut candidate =
                    pts[cur_idx..=split_idx].partition_point(|&(u, _, _)| u < m.pos) + cur_idx;
                if candidate < split_idx && pts[candidate].0 > m.pos {
                    candidate = candidate.saturating_sub(1);
                }
                if candidate > cur_idx && candidate < split_idx {
                    split_idx = candidate;
                } else {
                    break;
                }
            }

            let is_strictly_inside_mention = |u16_pos: usize| -> bool {
                mentions
                    .iter()
                    .any(|m| m.len > 0 && m.pos < u16_pos && u16_pos < m.pos.saturating_add(m.len))
            };

            // Prefer paragraph boundary ('\n') if present before a forced split,
            // never splitting strictly inside a MentionSpan.
            let mut newline_idx = None;
            let mut space_idx = None;
            for i in (cur_idx + 1..=split_idx).rev() {
                let u16_pos = pts[i].0;
                if is_strictly_inside_mention(u16_pos) {
                    continue;
                }
                let ch = pts[i - 1].2;
                if ch == '\n' && newline_idx.is_none() {
                    newline_idx = Some(i);
                    break;
                }
                if ch.is_whitespace() && space_idx.is_none() {
                    space_idx = Some(i);
                }
            }
            if let Some(nl) = newline_idx {
                split_idx = nl;
            } else if let Some(sp) = space_idx {
                split_idx = sp;
            }
        }

        out.push(build_chunk(cur_idx, split_idx));
        cur_idx = split_idx;
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_zalo_rtf_utf16_styles_and_lists() {
        let raw = serde_json::json!({
            "action": "rtf",
            "title": "Dòng 1\nĐỏ đậm lớn",
            "description": "",
            "params": "{\"styles\":[{\"start\":7,\"len\":10,\"st\":\"b,i,u,s,f_18,c_db342e,lst_1,ind_16\"}],\"ver\":1}"
        })
        .to_string();
        let doc = parse_rtf(&raw).expect("rtf parsed");
        assert_eq!(doc.lines.len(), 2);
        assert_eq!(doc.lines[0].runs[0].text, "Dòng 1");
        assert!(!doc.lines[0].runs[0].bold);
        assert_eq!(doc.lines[1].list, RtfListKind::Unordered);
        assert_eq!(doc.lines[1].indent, 16);
        let r = &doc.lines[1].runs[0];
        assert_eq!(r.text, "Đỏ đậm lớn");
        assert!(r.bold && r.italic && r.underline && r.strike);
        assert_eq!(r.font_size, Some(18));
        assert_eq!(r.color.as_deref(), Some("#db342e"));
    }

    #[test]
    fn sanitizes_card_background_and_rejects_unsafe_css() {
        assert_eq!(
            sanitize_bg_css("linear-gradient(135deg, #0b7cff 0%, #7c3aed 100%)").as_deref(),
            Some("linear-gradient(135deg, #0b7cff 0%, #7c3aed 100%)")
        );
        assert!(sanitize_bg_css("url(javascript:alert(1))").is_none());
        assert!(sanitize_bg_css("#fff; position:fixed").is_none());
    }

    #[test]
    fn parses_compacted_rtf_using_fallback_text_column() {
        let raw = r#"{"action":"rtf","params":"{\"styles\":[{\"start\":0,\"len\":4,\"st\":\"b,c_db342e\"}],\"ver\":0}","remains":[]}"#;
        assert!(parse_rtf(raw).is_none());
        let doc = parse_rtf_with_fallback(raw, "Chú ý quan trọng").expect("fallback rtf parsed");
        assert_eq!(doc.lines.len(), 1);
        assert_eq!(doc.lines[0].runs.len(), 2);
        assert_eq!(doc.lines[0].runs[0].text, "Chú ");
        assert!(doc.lines[0].runs[0].bold);
        assert_eq!(doc.lines[0].runs[0].color.as_deref(), Some("#db342e"));
        assert_eq!(doc.lines[0].runs[1].text, "ý quan trọng");
        assert!(!doc.lines[0].runs[1].bold);
    }

    #[test]
    fn rtf_bounds_text_styles_and_tokens() {
        let huge_text = "A".repeat(MAX_RTF_TEXT_BYTES + 4096);
        let styles: Vec<Value> = (0..(MAX_RTF_STYLES + 50))
            .map(|i| serde_json::json!({"start": i, "len": 100, "st": "b,c_112233"}))
            .collect();
        let raw = serde_json::json!({
            "action": "rtf",
            "title": huge_text,
            "params": { "styles": styles }
        })
        .to_string();
        let doc = parse_rtf(&raw).expect("bounded rtf parsed");
        let total_len: usize = doc
            .lines
            .iter()
            .flat_map(|l| l.runs.iter())
            .map(|r| r.text.len())
            .sum();
        assert_eq!(total_len, MAX_RTF_TEXT_BYTES);
    }

    #[test]
    fn split_utf16_preserves_surrogates_mentions_and_ascending_styles() {
        let unit = "😀 Xin chào "; // 2 + 1 + 9 + 1 = 13 UTF-16 units? Wait: "😀" is 2, " Xin chào " is 10 => 12 UTF-16 units
        let repeated = unit.repeat(200); // 2400 UTF-16 units
        let total_u16: usize = repeated.chars().map(char::len_utf16).sum();
        assert!(total_u16 > 2000);

        let mention_start = repeated
            .match_indices("Xin")
            .nth(100)
            .map(|(b, _)| repeated[..b].chars().map(char::len_utf16).sum::<usize>())
            .unwrap();
        let styles = vec![
            RtfStyleSpan {
                start: 100,
                len: 1850,
                st: "b".into(),
            },
            RtfStyleSpan {
                start: 3,
                len: 8,
                st: "i".into(),
            },
        ];
        let mentions = vec![MentionSpan {
            uid: "u42".into(),
            pos: mention_start,
            len: 3,
        }];

        let chunks =
            split_utf16_preserving_styles_and_mentions(&repeated, &styles, &mentions, 2000);
        assert!(chunks.len() >= 2);
        let mut reassembled = String::new();
        for ch in &chunks {
            let u16_len: usize = ch.text.chars().map(char::len_utf16).sum();
            assert!(u16_len <= 2000 && u16_len > 0);
            for w in ch.styles.windows(2) {
                assert!(w[0].start <= w[1].start);
            }
            for s in &ch.styles {
                assert!(s.start + s.len <= u16_len);
            }
            for m in &ch.mentions {
                assert!(m.pos + m.len <= u16_len);
            }
            reassembled.push_str(&ch.text);
        }
        assert_eq!(reassembled, repeated);
        assert_eq!(chunks.iter().map(|c| c.mentions.len()).sum::<usize>(), 1);
    }

    #[test]
    fn nested_list_markers_and_utf8_safe_stripping() {
        assert_eq!(format_ordered_marker(0, 1), "1.");
        assert_eq!(format_ordered_marker(1, 2), "b.");
        assert_eq!(format_ordered_marker(2, 4), "iv.");
        assert_eq!(format_ordered_marker(3, 3), "C.");
        assert_eq!(format_ordered_marker(4, 9), "IX.");

        assert_eq!(format_unordered_marker(0), "•");
        assert_eq!(format_unordered_marker(1), "◦");
        assert_eq!(format_unordered_marker(2), "▪");
        assert_eq!(format_unordered_marker(3), "‣");
        assert_eq!(format_unordered_marker(4), "–");

        assert_eq!(strip_list_prefix_safe("  ◦ Tiếng Việt 🎉"), "Tiếng Việt 🎉");
        assert_eq!(strip_list_prefix_safe("12. Xin chào"), "Xin chào");
        assert_eq!(
            strip_list_prefix_safe("🎉.Không phải list"),
            "🎉.Không phải list"
        );

        assert_eq!(
            detect_list_line("    iv. Mục con"),
            Some((RtfListKind::Ordered, 2, "Mục con"))
        );
        assert_eq!(
            detect_list_line("  - Ghi chú"),
            Some((RtfListKind::Unordered, 1, "Ghi chú"))
        );

        let raw = serde_json::json!({
            "action": "rtf",
            "title": "Cha\nCon",
            "params": {"styles": [
                {"start": 0, "len": 3, "st": "lst_2,lvl_0"},
                {"start": 4, "len": 3, "st": "lst_2,lvl_2"}
            ]}
        })
        .to_string();
        let doc = parse_rtf(&raw).unwrap();
        assert_eq!(list_level_from_indent(doc.lines[0].indent), 0);
        assert_eq!(list_level_from_indent(doc.lines[1].indent), 2);
    }

    #[test]
    fn split_utf16_keeps_multiword_mention_intact() {
        let text = format!("{}{}{}", "a".repeat(1985), "@Nguyen Van A", "b".repeat(20));
        let mentions = vec![MentionSpan {
            uid: "u_nguyenvana".into(),
            pos: 1985,
            len: "@Nguyen Van A".encode_utf16().count(),
        }];

        let chunks = split_utf16_preserving_styles_and_mentions(&text, &[], &mentions, 2000);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].mentions.len(), 1);
        assert_eq!(chunks[0].mentions[0].pos, 1985);
        assert_eq!(chunks[0].mentions[0].len, 13);
        assert!(chunks[0].text.contains("@Nguyen Van A"));
        assert!(chunks[1].mentions.is_empty());
        let reassembled: String = chunks.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(reassembled, text);
    }

    #[test]
    fn split_utf16_preserves_4byte_emoji_surrogate_at_1999_to_2001_boundary() {
        let text = format!("{}{}{}", "a".repeat(1999), "😀", "b".repeat(10));
        let styles = vec![RtfStyleSpan {
            start: 1998,
            len: 4,
            st: "b".into(),
        }];
        let mentions = vec![MentionSpan {
            uid: "u_emoji".into(),
            pos: 1999,
            len: 2,
        }];

        let chunks = split_utf16_preserving_styles_and_mentions(&text, &styles, &mentions, 2000);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].text.encode_utf16().count(), 1999);
        assert!(chunks[1].text.starts_with('😀'));
        assert_eq!(chunks[0].mentions.len(), 0);
        assert_eq!(chunks[1].mentions.len(), 1);
        assert_eq!(chunks[1].mentions[0].pos, 0);
        assert_eq!(chunks[1].mentions[0].len, 2);
        let reassembled: String = chunks.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(reassembled, text);
    }
}
