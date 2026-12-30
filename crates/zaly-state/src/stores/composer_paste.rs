//! Clipboard HTML and Markdown rich-paste parsers for the Rich Text (`Aa`) composer.

use std::collections::BTreeMap;

use super::composer_fmt::{
    ComposerFmt, ParsedRichPaste, RichSpan, RichTextStyle, clamp_char_boundary,
};

const MAX_PASTE_HTML_BYTES: usize = 512 * 1024;
const MAX_PASTE_OUT_BYTES: usize = 128 * 1024;
const MAX_PASTE_SPANS: usize = 4096;
const MAX_STYLE_STACK_DEPTH: usize = 64;
const MAX_LIST_STACK_DEPTH: usize = 16;

fn decode_html_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_string();
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'&'
            && let Some(rel_end) =
                input[i..clamp_char_boundary(input, (i + 14).min(bytes.len()))].find(';')
            && rel_end > 1
            && rel_end <= 12
        {
            let ent = &input[i + 1..i + rel_end];
            let decoded = match ent {
                "amp" => Some("&".to_string()),
                "lt" => Some("<".to_string()),
                "gt" => Some(">".to_string()),
                "quot" => Some("\"".to_string()),
                "apos" | "#39" | "#x27" => Some("'".to_string()),
                "nbsp" => Some(" ".to_string()),
                "ndash" => Some("–".to_string()),
                "mdash" => Some("—".to_string()),
                "hellip" => Some("…".to_string()),
                "bull" => Some("•".to_string()),
                _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                    u32::from_str_radix(&ent[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                        .map(|c| c.to_string())
                }
                _ if ent.starts_with('#') => ent[1..]
                    .parse::<u32>()
                    .ok()
                    .and_then(char::from_u32)
                    .map(|c| c.to_string()),
                _ => None,
            };
            if let Some(rep) = decoded {
                out.push_str(&rep);
                i += rel_end + 1;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Map CSS colors (`#rrggbb`, `#rgb`, `rgb(r,g,b)`, named colors) to the 4 text colors supported by Zalo RTF
/// (`db342e` red, `f27806` orange, `f7b503` yellow, `15a85f` green). Ignores neutral black/white/gray.
fn map_css_color_to_zalo(raw: &str) -> Option<String> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty()
        || matches!(
            s.as_str(),
            "inherit" | "initial" | "unset" | "currentcolor" | "transparent"
        )
    {
        return None;
    }
    let rgb: Option<(u8, u8, u8)> = if let Some(hex) = s.strip_prefix('#') {
        if hex.len() == 3 && hex.as_bytes().iter().all(u8::is_ascii_hexdigit) {
            let b = hex.as_bytes();
            let h = |c: u8| -> Option<u8> {
                let d = (c as char).to_digit(16)? as u8;
                Some(d * 17)
            };
            Some((h(b[0])?, h(b[1])?, h(b[2])?))
        } else if hex.len() >= 6 && hex.as_bytes()[..6].iter().all(u8::is_ascii_hexdigit) {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some((r, g, b))
        } else {
            None
        }
    } else if s.starts_with("rgb(") || s.starts_with("rgba(") {
        let inner = s
            .split_once('(')
            .and_then(|(_, rest)| rest.split_once(')'))
            .map(|(a, _)| a)?;
        let nums: Vec<u8> = inner
            .split([',', '/', ' '])
            .filter(|t| !t.is_empty())
            .take(3)
            .filter_map(|t| {
                t.trim()
                    .parse::<f32>()
                    .ok()
                    .map(|v| v.clamp(0.0, 255.0) as u8)
            })
            .collect();
        if nums.len() == 3 {
            Some((nums[0], nums[1], nums[2]))
        } else {
            None
        }
    } else {
        match s.as_str() {
            "red" | "crimson" | "firebrick" | "darkred" | "tomato" | "indianred" => {
                return Some("db342e".to_string());
            }
            "orange" | "darkorange" | "orangered" | "coral" | "chocolate" => {
                return Some("f27806".to_string());
            }
            "yellow" | "gold" | "goldenrod" | "amber" | "darkgoldenrod" => {
                return Some("f7b503".to_string());
            }
            "green" | "darkgreen" | "forestgreen" | "seagreen" | "mediumseagreen" | "limegreen"
            | "emerald" | "teal" | "olive" => {
                return Some("15a85f".to_string());
            }
            _ => None,
        }
    };
    let (r, g, b) = rgb?;
    let max_c = r.max(g).max(b);
    let min_c = r.min(g).min(b);
    let chroma = max_c.saturating_sub(min_c);
    if chroma < 48 || max_c < 70 {
        return None;
    }
    if b > r.saturating_add(45) && b > g.saturating_add(30) {
        return None;
    }
    const PALETTE: &[(&str, (i32, i32, i32))] = &[
        ("db342e", (0xdb, 0x34, 0x2e)),
        ("f27806", (0xf2, 0x78, 0x06)),
        ("f7b503", (0xf7, 0xb5, 0x03)),
        ("15a85f", (0x15, 0xa8, 0x5f)),
    ];
    let mut best = ("db342e", i32::MAX);
    for &(code, (pr, pg, pb)) in PALETTE {
        let dr = r as i32 - pr;
        let dg = g as i32 - pg;
        let db = b as i32 - pb;
        let d2 = dr * dr + dg * dg + db * db;
        if d2 < best.1 {
            best = (code, d2);
        }
    }
    Some(best.0.to_string())
}

fn extract_html_attr(attrs: &str, name: &str) -> Option<String> {
    let low = attrs.to_ascii_lowercase();
    let needle = format!("{name}=");
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find(&needle) {
        let idx = pos + rel;
        let ok_boundary = idx == 0
            || attrs.as_bytes()[idx - 1].is_ascii_whitespace()
            || attrs.as_bytes()[idx - 1] == b'/';
        if !ok_boundary {
            pos = idx + needle.len();
            continue;
        }
        let val_start = idx + needle.len();
        let rest = attrs[val_start..].trim_start();
        if let Some(q) = rest
            .as_bytes()
            .first()
            .copied()
            .filter(|&b| b == b'"' || b == b'\'')
        {
            let after_q = &rest[1..];
            if let Some(end) = after_q.find(q as char) {
                return Some(decode_html_entities(&after_q[..end]));
            }
        } else {
            let end = rest
                .find(|c: char| c.is_ascii_whitespace() || c == '>')
                .unwrap_or(rest.len());
            return Some(decode_html_entities(&rest[..end]));
        }
        break;
    }
    None
}

fn apply_inline_css_to_style(css: &str, style: &mut RichTextStyle) {
    for decl in css.split(';') {
        let Some((k_raw, v_raw)) = decl.split_once(':') else {
            continue;
        };
        let k = k_raw.trim().to_ascii_lowercase();
        let v = v_raw
            .trim()
            .trim_end_matches("!important")
            .trim()
            .to_ascii_lowercase();
        match k.as_str() {
            "font-weight" => {
                if v == "bold" || v == "bolder" {
                    style.bold = true;
                } else if v == "normal" || v == "lighter" {
                    style.bold = false;
                } else if let Ok(n) = v.parse::<u16>() {
                    style.bold = n >= 600;
                }
            }
            "font-style" => {
                if v.contains("italic") || v.contains("oblique") {
                    style.italic = true;
                } else if v == "normal" {
                    style.italic = false;
                }
            }
            "text-decoration" | "text-decoration-line" => {
                if v.contains("underline") {
                    style.underline = true;
                }
                if v.contains("line-through") {
                    style.strike = true;
                }
                if v == "none" {
                    style.underline = false;
                    style.strike = false;
                }
            }
            "font-size" => {
                let px_val = if let Some(n) = v.strip_suffix("px") {
                    n.trim().parse::<f32>().ok()
                } else if let Some(n) = v.strip_suffix("pt") {
                    n.trim().parse::<f32>().ok().map(|pt| pt * 1.3333)
                } else if let Some(n) = v.strip_suffix("rem").or_else(|| v.strip_suffix("em")) {
                    n.trim().parse::<f32>().ok().map(|em| em * 14.0)
                } else {
                    None
                };
                if let Some(px_v) = px_val {
                    if px_v >= 17.5 {
                        style.font_size = Some(18);
                    } else if px_v <= 12.0 {
                        style.font_size = Some(13);
                    }
                }
            }
            "color" => {
                if let Some(c) = map_css_color_to_zalo(&v) {
                    style.color = Some(c);
                }
            }
            _ => {}
        }
    }
}

/// Parse clipboard HTML (`text/html`) into plain text + `RichSpan` + `line_lists`
/// compatible with Zalo RTF (`b/i/u/s`, `f_18/f_13`, `c_*`, `lst_1/lst_2`).
pub fn parse_html_to_rich_paste(raw_html: &str) -> Option<ParsedRichPaste> {
    let bounded_raw = if raw_html.len() > MAX_PASTE_HTML_BYTES {
        &raw_html[..clamp_char_boundary(raw_html, MAX_PASTE_HTML_BYTES)]
    } else {
        raw_html
    };
    let mut frag = bounded_raw;
    if let Some(s) = frag.find("<!--StartFragment-->") {
        let after = &frag[s + "<!--StartFragment-->".len()..];
        frag = if let Some(e) = after.find("<!--EndFragment-->") {
            &after[..e]
        } else {
            after
        };
    }

    let mut out_text = String::new();
    let mut newline_count = 0usize;
    let mut spans: Vec<RichSpan> = Vec::new();
    let mut line_lists: BTreeMap<usize, u8> = BTreeMap::new();
    let mut style_stack: Vec<(String, RichTextStyle)> =
        vec![(String::new(), RichTextStyle::default())];
    let mut list_stack: Vec<(u8, usize)> = Vec::new();
    let mut skip_depth: usize = 0;
    let mut pre_depth: usize = 0;

    let push_newline = |text: &mut String, nl_count: &mut usize| {
        if !text.is_empty() && !text.ends_with('\n') && text.len() < MAX_PASTE_OUT_BYTES {
            text.push('\n');
            *nl_count += 1;
        }
    };

    let bytes = frag.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && out_text.len() < MAX_PASTE_OUT_BYTES {
        if bytes[i] == b'<' {
            if frag[i..].starts_with("<!--") {
                if let Some(end) = frag[i + 4..].find("-->") {
                    i += 4 + end + 3;
                    continue;
                } else {
                    break;
                }
            }
            let Some(rel_gt) = frag[i..].find('>') else {
                break;
            };
            let tag_inner = frag[i + 1..i + rel_gt].trim();
            i += rel_gt + 1;
            if tag_inner.is_empty() || tag_inner.starts_with('!') || tag_inner.starts_with('?') {
                continue;
            }

            let is_close = tag_inner.starts_with('/');
            let is_self_close = tag_inner.ends_with('/');
            let body = tag_inner
                .trim_start_matches('/')
                .trim_end_matches('/')
                .trim();
            let (raw_name, attrs) = match body.find(|c: char| c.is_ascii_whitespace()) {
                Some(sp) => (&body[..sp], body[sp..].trim()),
                None => (body, ""),
            };
            let tag = raw_name.to_ascii_lowercase();

            if matches!(
                tag.as_str(),
                "head" | "style" | "script" | "title" | "noscript" | "svg"
            ) {
                if is_close {
                    skip_depth = skip_depth.saturating_sub(1);
                } else if !is_self_close {
                    skip_depth += 1;
                }
                continue;
            }
            if skip_depth > 0 || matches!(tag.as_str(), "meta" | "link" | "base") {
                continue;
            }

            if tag == "br" {
                out_text.push('\n');
                newline_count += 1;
                continue;
            }

            let is_block = matches!(
                tag.as_str(),
                "p" | "div"
                    | "h1"
                    | "h2"
                    | "h3"
                    | "h4"
                    | "h5"
                    | "h6"
                    | "blockquote"
                    | "pre"
                    | "tr"
                    | "section"
                    | "article"
                    | "header"
                    | "footer"
            );

            if is_close {
                if tag == "pre" {
                    pre_depth = pre_depth.saturating_sub(1);
                }
                if matches!(tag.as_str(), "ul" | "ol") {
                    list_stack.pop();
                    push_newline(&mut out_text, &mut newline_count);
                } else if tag == "li" || is_block {
                    push_newline(&mut out_text, &mut newline_count);
                }
                if let Some(pos) = style_stack.iter().rposition(|(t, _)| t == &tag)
                    && pos > 0
                {
                    style_stack.truncate(pos);
                }
                continue;
            }

            if tag == "pre" {
                pre_depth += 1;
            }
            if tag == "ul" {
                push_newline(&mut out_text, &mut newline_count);
                if list_stack.len() < MAX_LIST_STACK_DEPTH {
                    list_stack.push((1, 0));
                }
            } else if tag == "ol" {
                push_newline(&mut out_text, &mut newline_count);
                if list_stack.len() < MAX_LIST_STACK_DEPTH {
                    list_stack.push((2, 0));
                }
            } else if tag == "li" {
                push_newline(&mut out_text, &mut newline_count);
                let line_idx = newline_count;
                let (mode, prefix) = if let Some(top) = list_stack.last_mut() {
                    top.1 += 1;
                    if top.0 == 2 {
                        (2u8, format!("{}. ", top.1))
                    } else {
                        (1u8, "• ".to_string())
                    }
                } else {
                    (1u8, "• ".to_string())
                };
                line_lists.insert(line_idx, mode);
                out_text.push_str(&prefix);
            } else if is_block && !out_text.is_empty() && !out_text.ends_with('\n') {
                out_text.push('\n');
                newline_count += 1;
            } else if (tag == "td" || tag == "th")
                && !out_text.is_empty()
                && !out_text.ends_with('\n')
                && !out_text.ends_with('\t')
                && !out_text.ends_with(' ')
            {
                out_text.push_str("  ");
            }

            let mut next_style = style_stack
                .last()
                .map(|(_, s)| s.clone())
                .unwrap_or_default();
            match tag.as_str() {
                "b" | "strong" => next_style.bold = true,
                "i" | "em" | "cite" => next_style.italic = true,
                "u" | "ins" => next_style.underline = true,
                "s" | "del" | "strike" => next_style.strike = true,
                "h1" | "h2" | "h3" => {
                    next_style.bold = true;
                    next_style.font_size = Some(18);
                }
                "h4" | "h5" | "h6" => {
                    next_style.bold = true;
                }
                "small" | "sub" | "sup" => {
                    next_style.font_size = Some(13);
                }
                "font" => {
                    if let Some(col) = extract_html_attr(attrs, "color")
                        && let Some(mapped) = map_css_color_to_zalo(&col)
                    {
                        next_style.color = Some(mapped);
                    }
                }
                _ => {}
            }
            if let Some(css) = extract_html_attr(attrs, "style") {
                apply_inline_css_to_style(&css, &mut next_style);
            }
            if !is_self_close
                && !matches!(tag.as_str(), "img" | "hr" | "input" | "col")
                && style_stack.len() < MAX_STYLE_STACK_DEPTH
            {
                style_stack.push((tag, next_style));
            }
        } else {
            let next_lt = frag[i..].find('<').map(|d| i + d).unwrap_or(bytes.len());
            let raw_chunk = &frag[i..next_lt];
            i = next_lt;
            if skip_depth > 0 {
                continue;
            }
            let decoded = decode_html_entities(raw_chunk);
            let normalized = if pre_depth > 0 {
                decoded.replace("\r\n", "\n").replace('\r', "\n")
            } else {
                let mut buf = String::with_capacity(decoded.len());
                let mut prev_ws =
                    out_text.is_empty() || out_text.ends_with('\n') || out_text.ends_with(' ');
                for ch in decoded.chars() {
                    if ch.is_whitespace() {
                        if !prev_ws {
                            buf.push(' ');
                            prev_ws = true;
                        }
                    } else {
                        buf.push(ch);
                        prev_ws = false;
                    }
                }
                buf
            };
            if normalized.is_empty() {
                continue;
            }
            let remaining = MAX_PASTE_OUT_BYTES.saturating_sub(out_text.len());
            let chunk = if normalized.len() > remaining {
                &normalized[..clamp_char_boundary(&normalized, remaining)]
            } else {
                normalized.as_str()
            };
            if chunk.is_empty() {
                break;
            }
            newline_count += chunk.bytes().filter(|&b| b == b'\n').count();
            let start = out_text.len();
            out_text.push_str(chunk);
            let end = out_text.len();
            let cur_style = style_stack
                .last()
                .map(|(_, s)| s.clone())
                .unwrap_or_default();
            if !cur_style.is_empty() && start < end {
                if let Some(last) = spans.last_mut() {
                    if last.end == start && last.style == cur_style {
                        last.end = end;
                    } else if spans.len() < MAX_PASTE_SPANS {
                        spans.push(RichSpan {
                            start,
                            end,
                            style: cur_style,
                        });
                    }
                } else if spans.len() < MAX_PASTE_SPANS {
                    spans.push(RichSpan {
                        start,
                        end,
                        style: cur_style,
                    });
                }
            }
        }
    }

    let trimmed_len = out_text.trim_end_matches(['\n', ' ', '\t']).len();
    out_text.truncate(trimmed_len);
    if out_text.is_empty() {
        return None;
    }
    let mut fmt_tmp = ComposerFmt {
        spans,
        line_lists,
        ..Default::default()
    };
    fmt_tmp.normalize_spans(out_text.len());
    let total_lines = out_text.split('\n').count();
    fmt_tmp.line_lists.retain(|&l, _| l < total_lines);

    if fmt_tmp.spans.is_empty() && fmt_tmp.line_lists.is_empty() {
        return None;
    }
    Some(ParsedRichPaste {
        text: out_text,
        spans: fmt_tmp.spans,
        line_lists: fmt_tmp.line_lists,
    })
}

/// Fallback parser for common Markdown formatting (`# Heading`, `**bold**`, `*italic*`,
/// `~~strike~~`, `- item`, `1. item`) when pasting plain text in Rich Text (`Aa`) mode.
pub fn parse_markdown_to_rich_paste(raw: &str) -> Option<ParsedRichPaste> {
    let clean = raw.replace("\r\n", "\n").replace('\r', "\n");
    if clean.trim().is_empty() {
        return None;
    }
    let mut out_text = String::with_capacity(clean.len());
    let mut spans: Vec<RichSpan> = Vec::new();
    let mut line_lists: BTreeMap<usize, u8> = BTreeMap::new();
    let mut num_counter = 0usize;

    for (line_idx, raw_line) in clean.split('\n').enumerate() {
        if line_idx > 0 {
            out_text.push('\n');
        }
        let trimmed_start = raw_line.trim_start();
        let mut line_base_style = RichTextStyle::default();
        let body = if let Some(rest) = trimmed_start
            .strip_prefix("### ")
            .or_else(|| trimmed_start.strip_prefix("## "))
            .or_else(|| trimmed_start.strip_prefix("# "))
        {
            num_counter = 0;
            line_base_style.bold = true;
            line_base_style.font_size = Some(18);
            rest
        } else if let Some(rest) = trimmed_start
            .strip_prefix("- ")
            .or_else(|| trimmed_start.strip_prefix("* "))
            .or_else(|| trimmed_start.strip_prefix("• "))
        {
            num_counter = 0;
            line_lists.insert(line_idx, 1);
            out_text.push_str("• ");
            rest
        } else {
            let b = trimmed_start.as_bytes();
            let mut d = 0usize;
            while d < b.len() && b[d].is_ascii_digit() {
                d += 1;
            }
            if d > 0 && d + 1 < b.len() && b[d] == b'.' && b[d + 1] == b' ' {
                num_counter += 1;
                line_lists.insert(line_idx, 2);
                out_text.push_str(&format!("{num_counter}. "));
                &trimmed_start[d + 2..]
            } else {
                num_counter = 0;
                raw_line
            }
        };

        let mut i = 0usize;
        let bytes = body.as_bytes();
        while i < bytes.len() {
            let rest = &body[i..];
            let matched = if let Some(after) = rest.strip_prefix("**") {
                after.find("**").filter(|&e| e > 0).map(|e| (2, e, 1u8))
            } else if let Some(after) = rest.strip_prefix("__") {
                after.find("__").filter(|&e| e > 0).map(|e| (2, e, 1u8))
            } else if let Some(after) = rest.strip_prefix("~~") {
                after.find("~~").filter(|&e| e > 0).map(|e| (2, e, 2u8))
            } else if rest.starts_with('*') && !rest.starts_with("* ") {
                let prev_ok =
                    i == 0 || !body[..i].chars().last().is_some_and(char::is_alphanumeric);
                if prev_ok {
                    rest[1..]
                        .find('*')
                        .filter(|&e| e > 0 && !rest[1..1 + e].starts_with(' '))
                        .map(|e| (1, e, 3u8))
                } else {
                    None
                }
            } else {
                None
            };
            if let Some((delim_len, inner_len, kind)) = matched {
                let inner = &rest[delim_len..delim_len + inner_len];
                let start = out_text.len();
                out_text.push_str(inner);
                let end = out_text.len();
                let mut st = line_base_style.clone();
                match kind {
                    1 => st.bold = true,
                    2 => st.strike = true,
                    3 => st.italic = true,
                    _ => {}
                }
                if !st.is_empty() && start < end {
                    spans.push(RichSpan {
                        start,
                        end,
                        style: st,
                    });
                }
                i += delim_len * 2 + inner_len;
            } else {
                let ch = rest.chars().next().unwrap();
                let start = out_text.len();
                out_text.push(ch);
                let end = out_text.len();
                if !line_base_style.is_empty() {
                    if let Some(last) = spans.last_mut() {
                        if last.end == start && last.style == line_base_style {
                            last.end = end;
                        } else {
                            spans.push(RichSpan {
                                start,
                                end,
                                style: line_base_style.clone(),
                            });
                        }
                    } else {
                        spans.push(RichSpan {
                            start,
                            end,
                            style: line_base_style.clone(),
                        });
                    }
                }
                i += ch.len_utf8();
            }
        }
    }

    let mut fmt_tmp = ComposerFmt {
        spans,
        line_lists,
        ..Default::default()
    };
    fmt_tmp.normalize_spans(out_text.len());
    let total_lines = out_text.split('\n').count();
    fmt_tmp.line_lists.retain(|&l, _| l < total_lines);

    if fmt_tmp.spans.is_empty() && fmt_tmp.line_lists.is_empty() {
        return None;
    }
    Some(ParsedRichPaste {
        text: out_text,
        spans: fmt_tmp.spans,
        line_lists: fmt_tmp.line_lists,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_paste_preserves_bold_italic_underline_strike_color_heading_and_lists() {
        let html = r#"<!--StartFragment--><h2>Report</h2><p>Text <b>bold</b>, <i>italic</i>, <u>underline</u>, <s>strike</s> and <span style="color:#ff1122;font-weight:700">red bold</span>.</p><ul><li>Item A</li><li>Item B</li></ul><ol><li>Step 1</li><li>Step 2</li></ol><!--EndFragment-->"#;
        let parsed = parse_html_to_rich_paste(html).expect("should parse rich paste from HTML");
        assert!(parsed.text.contains("Report\n"));
        assert!(
            parsed
                .text
                .contains("• Item A\n• Item B\n1. Step 1\n2. Step 2")
        );
        assert!(
            parsed
                .spans
                .iter()
                .any(|s| &parsed.text[s.start..s.end] == "Report"
                    && s.style.bold
                    && s.style.font_size == Some(18))
        );
        assert!(
            parsed
                .spans
                .iter()
                .any(|s| &parsed.text[s.start..s.end] == "bold" && s.style.bold)
        );
        assert!(
            parsed
                .spans
                .iter()
                .any(|s| &parsed.text[s.start..s.end] == "italic" && s.style.italic)
        );
        assert!(
            parsed
                .spans
                .iter()
                .any(|s| &parsed.text[s.start..s.end] == "underline" && s.style.underline)
        );
        assert!(
            parsed
                .spans
                .iter()
                .any(|s| &parsed.text[s.start..s.end] == "strike" && s.style.strike)
        );
        assert!(
            parsed
                .spans
                .iter()
                .any(|s| &parsed.text[s.start..s.end] == "red bold"
                    && s.style.bold
                    && s.style.color.as_deref() == Some("db342e"))
        );
        assert_eq!(parsed.line_lists.get(&2), Some(&1));
        assert_eq!(parsed.line_lists.get(&3), Some(&1));
        assert_eq!(parsed.line_lists.get(&4), Some(&2));
        assert_eq!(parsed.line_lists.get(&5), Some(&2));

        let mut fmt = ComposerFmt::default();
        let prefix = "Intro: ";
        let (merged, cur) = fmt.insert_rich_paste(prefix, prefix.len()..prefix.len(), &parsed);
        assert!(merged.starts_with("Intro: Report"));
        assert_eq!(cur, merged.len());
        let spans = fmt.to_rtf_style_spans(&merged);
        assert!(
            spans
                .iter()
                .any(|s| s.st == "b" || s.st.starts_with("b,") || s.st.contains(",b"))
        );
        assert!(spans.iter().any(|s| s.st.contains("c_db342e")));
        assert!(spans.iter().any(|s| s.st == "lst_1"));
        assert!(spans.iter().any(|s| s.st == "lst_2"));
    }

    #[test]
    fn markdown_paste_fallback_preserves_formatting_and_ignores_plain_text() {
        assert!(parse_markdown_to_rich_paste("Plain hello world").is_none());
        let md = "# Plan\n- Task **important**\n- Quick *check* and ~~old~~";
        let parsed = parse_markdown_to_rich_paste(md).expect("should parse Markdown");
        assert!(
            parsed
                .text
                .contains("Plan\n• Task important\n• Quick check and old")
        );
        assert!(
            parsed
                .spans
                .iter()
                .any(|s| s.style.bold && s.style.font_size == Some(18))
        );
        assert!(
            parsed
                .spans
                .iter()
                .any(|s| &parsed.text[s.start..s.end] == "important" && s.style.bold)
        );
        assert!(
            parsed
                .spans
                .iter()
                .any(|s| &parsed.text[s.start..s.end] == "check" && s.style.italic)
        );
        assert!(
            parsed
                .spans
                .iter()
                .any(|s| &parsed.text[s.start..s.end] == "old" && s.style.strike)
        );
        assert_eq!(parsed.line_lists.get(&1), Some(&1));
        assert_eq!(parsed.line_lists.get(&2), Some(&1));
    }

    #[test]
    fn html_paste_handles_multibyte_css_hex_without_panic_and_bounds_depth_and_cpu() {
        // UTF-8 multi-byte emoji inside CSS hex color must not panic.
        let evil_color = r#"<span style="color:#🔥🔥"><b>ok</b></span>"#;
        let parsed = parse_html_to_rich_paste(evil_color).expect("must not panic");
        assert_eq!(parsed.text, "ok");

        // Deeply nested unclosed tags + unmatched closing tags + many ampersands + many <li>.
        let mut big = String::new();
        for _ in 0..500 {
            big.push_str("<span>");
        }
        big.push_str("<ul>");
        for _ in 0..300 {
            big.push_str("<li>a &amp; &notanentity ");
        }
        for _ in 0..500 {
            big.push_str("</bogus>");
        }
        big.push_str("</ul>");
        let parsed_big = parse_html_to_rich_paste(&big).expect("bounded parse succeeds");
        assert!(parsed_big.text.len() <= MAX_PASTE_OUT_BYTES);
    }
}
