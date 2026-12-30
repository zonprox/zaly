//! Minimal, panic-free HTML DOM parser, entity decoder, and inline span extractor.

use zalo_domain::model::message::{RichInline, RichSpan};

use super::model::{collapse_ws, sanitize_url, squash_ws};

const RAW_TAGS: [&str; 2] = ["script", "style"];
const OPAQUE_CUSTOM_TAGS: [&str; 1] = ["zinstant-attr-theme"];
const VOID_TAGS: [&str; 13] = [
    "img", "br", "hr", "input", "meta", "link", "area", "base", "col", "embed", "param", "source",
    "track",
];
pub(crate) const SKIP_TAGS: [&str; 7] = [
    "noscript", "template", "textarea", "head", "title", "iframe", "i18n",
];
const BLOCK_TAGS: [&str; 21] = [
    "div",
    "section",
    "article",
    "header",
    "footer",
    "main",
    "ul",
    "ol",
    "p",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "table",
    "form",
    "figure",
    "blockquote",
    "li",
    "body",
];
pub(crate) const INLINE_TAGS: [&str; 13] = [
    "span", "b", "strong", "i", "em", "u", "small", "label", "code", "sup", "sub", "font", "br",
];

#[derive(Clone, Debug)]
pub(crate) enum HN {
    El(HEl),
    Text(String),
}

#[derive(Clone, Debug, Default)]
pub(crate) struct HEl {
    pub tag: String,
    pub attrs: Vec<(String, String)>,
    pub kids: Vec<HN>,
    pub raw: String,
}

impl HEl {
    pub fn attr(&self, key: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn has_class_any(&self, needles: &[&str]) -> bool {
        let class = self.attr("class").unwrap_or("").to_ascii_lowercase();
        needles.iter().any(|n| class.contains(n))
    }
}

pub(crate) fn collapse_ws_ref(s: &str) -> String {
    collapse_ws(s)
}

pub(crate) fn is_buttonish(el: &HEl) -> bool {
    el.tag == "button"
        || el.attrs.iter().any(|(k, _)| {
            matches!(
                k.as_str(),
                "data-click-action" | "data-click-data" | "data-clickable"
            )
        })
        || (matches!(el.tag.as_str(), "a" | "div" | "span") && el.has_class_any(&["btn", "button"]))
}

const MAX_HTML_DEPTH: usize = 128;

/// Parse HTML into a minimal node tree without panicking on malformed or deeply nested markup.
pub(crate) fn parse_html(src: &str) -> Vec<HN> {
    let bytes = src.as_bytes();
    let mut stack: Vec<HEl> = Vec::new();
    let mut out: Vec<HN> = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        let lt = match find_byte(bytes, i, b'<') {
            Some(p) => p,
            None => {
                push_text(&mut stack, &mut out, &src[i..]);
                break;
            }
        };
        if lt > i {
            push_text(&mut stack, &mut out, &src[i..lt]);
        }
        let j = lt + 1;
        if j >= bytes.len() {
            break;
        }
        match bytes[j] {
            b'!' => {
                if bytes.get(j..j + 3) == Some(b"!--") {
                    i = src[j + 3..]
                        .find("-->")
                        .map(|rel| j + 3 + rel + 3)
                        .unwrap_or(bytes.len());
                } else {
                    i = find_byte(bytes, j, b'>')
                        .map(|p| p + 1)
                        .unwrap_or(bytes.len());
                }
            }
            b'/' => {
                let mut k = j + 1;
                let name = read_name(bytes, &mut k);
                i = find_byte(bytes, k, b'>')
                    .map(|p| p + 1)
                    .unwrap_or(bytes.len());
                if let Some(pos) = stack.iter().rposition(|e| e.tag == name) {
                    while stack.len() > pos + 1 {
                        let el = stack.pop().expect("stack pos checked");
                        attach(&mut stack, &mut out, el);
                    }
                    let el = stack.pop().expect("stack pos checked");
                    attach(&mut stack, &mut out, el);
                }
            }
            c if c.is_ascii_alphabetic() => {
                let mut k = j;
                let name = read_name(bytes, &mut k);
                let (attrs, self_closed, next) = parse_attrs(bytes, k);
                let mut el = HEl {
                    tag: name.clone(),
                    attrs,
                    kids: Vec::new(),
                    raw: String::new(),
                };
                if RAW_TAGS.contains(&name.as_str()) || OPAQUE_CUSTOM_TAGS.contains(&name.as_str())
                {
                    let (end_close, end_after) = find_close_tag(bytes, next, &name);
                    el.raw = if name == "zinstant-attr-theme" {
                        src[next..end_close].to_string()
                    } else {
                        decode_entities(&src[next..end_close])
                    };
                    i = end_after;
                    attach(&mut stack, &mut out, el);
                } else if VOID_TAGS.contains(&name.as_str()) || self_closed {
                    i = next;
                    attach(&mut stack, &mut out, el);
                } else if stack.len() >= MAX_HTML_DEPTH {
                    // Cap nesting depth so adversarial HTML cannot trigger deep recursive walks.
                    i = next;
                    attach(&mut stack, &mut out, el);
                } else {
                    i = next;
                    stack.push(el);
                }
            }
            _ => {
                push_text(&mut stack, &mut out, "<");
                i = j;
            }
        }
    }
    while let Some(el) = stack.pop() {
        attach(&mut stack, &mut out, el);
    }
    out
}

fn find_byte(hay: &[u8], from: usize, needle: u8) -> Option<usize> {
    (from..hay.len()).find(|&p| hay[p] == needle)
}

fn is_ws(c: u8) -> bool {
    c == b' ' || c == b'\t' || c == b'\n' || c == b'\r' || c == b'\x0c'
}

fn read_name(bytes: &[u8], pos: &mut usize) -> String {
    let mut s = String::new();
    while *pos < bytes.len() {
        let c = bytes[*pos];
        if c.is_ascii_alphanumeric() || c == b'-' || c == b':' || c == b'_' {
            s.push(c as char);
            *pos += 1;
        } else {
            break;
        }
    }
    s.to_ascii_lowercase()
}

fn attach(stack: &mut [HEl], out: &mut Vec<HN>, el: HEl) {
    match stack.last_mut() {
        Some(parent) => parent.kids.push(HN::El(el)),
        None => out.push(HN::El(el)),
    }
}

fn push_text(stack: &mut [HEl], out: &mut Vec<HN>, text: &str) {
    let decoded = decode_entities(text);
    if decoded.is_empty() {
        return;
    }
    match stack.last_mut() {
        Some(parent) => parent.kids.push(HN::Text(decoded)),
        None => out.push(HN::Text(decoded)),
    }
}

fn find_close_tag(bytes: &[u8], from: usize, tag: &str) -> (usize, usize) {
    let mut k = from;
    while let Some(p) = find_byte(bytes, k, b'<') {
        if p + 1 < bytes.len() && bytes[p + 1] == b'/' {
            let mut q = p + 2;
            let name = read_name(bytes, &mut q);
            if name == tag {
                let gt = find_byte(bytes, q, b'>')
                    .map(|g| g + 1)
                    .unwrap_or(bytes.len());
                return (p, gt);
            }
        }
        k = p + 1;
    }
    (bytes.len(), bytes.len())
}

fn parse_attrs(bytes: &[u8], mut pos: usize) -> (Vec<(String, String)>, bool, usize) {
    let mut attrs: Vec<(String, String)> = Vec::new();
    let mut self_closed = false;
    while pos < bytes.len() {
        while pos < bytes.len() && is_ws(bytes[pos]) {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        match bytes[pos] {
            b'>' => return (attrs, self_closed, pos + 1),
            b'/' => {
                self_closed = true;
                pos += 1;
                continue;
            }
            _ => {}
        }
        let start = pos;
        while pos < bytes.len() && !is_ws(bytes[pos]) && !matches!(bytes[pos], b'=' | b'>' | b'/') {
            pos += 1;
        }
        if pos == start {
            pos = find_byte(bytes, start, b'>')
                .map(|p| p + 1)
                .unwrap_or(bytes.len());
            continue;
        }
        let name = String::from_utf8_lossy(&bytes[start..pos])
            .to_ascii_lowercase()
            .to_string();
        let mut value = String::new();
        while pos < bytes.len() && is_ws(bytes[pos]) {
            pos += 1;
        }
        if pos < bytes.len() && bytes[pos] == b'=' {
            pos += 1;
            while pos < bytes.len() && is_ws(bytes[pos]) {
                pos += 1;
            }
            if pos < bytes.len() && (bytes[pos] == b'"' || bytes[pos] == b'\'') {
                let quote = bytes[pos];
                pos += 1;
                let vstart = pos;
                match find_byte(bytes, pos, quote) {
                    Some(end) => {
                        value = String::from_utf8_lossy(&bytes[vstart..end]).to_string();
                        pos = end + 1;
                    }
                    None => {
                        value = String::from_utf8_lossy(&bytes[vstart..]).to_string();
                        pos = bytes.len();
                    }
                }
            } else {
                let vstart = pos;
                while pos < bytes.len() && !is_ws(bytes[pos]) && bytes[pos] != b'>' {
                    pos += 1;
                }
                value = String::from_utf8_lossy(&bytes[vstart..pos]).to_string();
            }
        }
        attrs.push((name, decode_entities(&value)));
    }
    (attrs, self_closed, pos)
}

/// Decode common HTML named entities and numeric character references.
pub(crate) fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'&'
            && i + 1 < b.len()
            && let Some(rel) = (i + 1..(i + 12).min(b.len())).find(|&p| b[p] == b';')
        {
            let ent = &s[i + 1..rel];
            if let Some(rep) = named_entity(ent) {
                out.push_str(rep);
                i = rel + 1;
                continue;
            }
            if let Some(rest) = ent.strip_prefix('#') {
                let cp = match rest.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => rest.parse::<u32>().ok(),
                };
                if let Some(c) = cp.and_then(char::from_u32) {
                    out.push(c);
                    i = rel + 1;
                    continue;
                }
            }
        }
        let ch = s[i..].chars().next().expect("valid utf-8 boundary");
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn named_entity(ent: &str) -> Option<&'static str> {
    Some(match ent {
        "amp" => "&",
        "lt" => "<",
        "gt" => ">",
        "quot" => "\"",
        "apos" => "'",
        "nbsp" => " ",
        "shy" => "",
        "mdash" => "—",
        "ndash" => "–",
        _ => return None,
    })
}

pub(crate) fn inline_pieces(nodes: &[HN]) -> Vec<RichInline> {
    let mut pieces: Vec<RichInline> = Vec::new();
    let mut cur: Vec<RichSpan> = Vec::new();
    collect_inline(nodes, false, false, None, &mut cur, &mut pieces);
    flush_inline(&mut cur, &mut pieces);
    pieces
}

fn flush_inline(cur: &mut Vec<RichSpan>, pieces: &mut Vec<RichInline>) {
    let merged = merge_adjacent(std::mem::take(cur));
    if !merged.is_empty() {
        pieces.push(RichInline(merged));
    }
}

pub(crate) fn merge_adjacent(spans: Vec<RichSpan>) -> Vec<RichSpan> {
    let mut out: Vec<RichSpan> = Vec::with_capacity(spans.len());
    for s in spans {
        if let Some(last) = out.last_mut()
            && last.bold == s.bold
            && last.italic == s.italic
            && last.href == s.href
        {
            last.text.push_str(&s.text);
            continue;
        }
        out.push(s);
    }
    for s in out.iter_mut() {
        s.text = squash_ws(&s.text);
    }
    out.retain(|s| !s.text.trim().is_empty());
    out
}

fn collect_inline(
    nodes: &[HN],
    bold: bool,
    italic: bool,
    href: Option<&str>,
    cur: &mut Vec<RichSpan>,
    pieces: &mut Vec<RichInline>,
) {
    for n in nodes {
        match n {
            HN::Text(t) => {
                if !t.is_empty() {
                    cur.push(RichSpan {
                        text: t.clone(),
                        bold,
                        italic,
                        href: href.map(str::to_string),
                    });
                }
            }
            HN::El(el) => match el.tag.as_str() {
                "br" => flush_inline(cur, pieces),
                "b" | "strong" => collect_inline(&el.kids, true, italic, href, cur, pieces),
                "i" | "em" => collect_inline(&el.kids, bold, true, href, cur, pieces),
                "a" => {
                    let new_href = el.attr("href").and_then(sanitize_url);
                    let href_ref = new_href.as_deref().or(href);
                    collect_inline(&el.kids, bold, italic, href_ref, cur, pieces);
                }
                "img" | "script" | "style" | "zinstant-attr-theme" => {}
                tag if BLOCK_TAGS.contains(&tag) || is_buttonish(el) => {
                    flush_inline(cur, pieces);
                }
                _ => collect_inline(&el.kids, bold, italic, href, cur, pieces),
            },
        }
    }
}

pub(crate) fn collect_html_table_rows(nodes: &[HN], out: &mut Vec<(String, String)>) {
    for n in nodes {
        let HN::El(el) = n else { continue };
        if el.tag == "tr" {
            let mut cells: Vec<String> = Vec::new();
            for kid in &el.kids {
                if let HN::El(cell) = kid
                    && matches!(cell.tag.as_str(), "td" | "th")
                {
                    let txt = inline_pieces(&cell.kids)
                        .into_iter()
                        .map(|p| p.plain())
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" ");
                    if !txt.is_empty() {
                        cells.push(txt);
                    }
                }
            }
            if cells.len() >= 2 {
                let key = cells[0].clone();
                let val = cells[1..].join(" · ");
                out.push((key, val));
            }
        } else {
            collect_html_table_rows(&el.kids, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn max_depth(nodes: &[HN]) -> usize {
        nodes
            .iter()
            .map(|n| match n {
                HN::Text(_) => 1,
                HN::El(el) => 1 + max_depth(&el.kids),
            })
            .max()
            .unwrap_or(0)
    }

    #[test]
    fn parse_html_caps_nesting_depth_for_adversarial_markup() {
        let mut src = String::new();
        for _ in 0..300 {
            src.push_str("<div>");
        }
        src.push_str("leaf");
        for _ in 0..300 {
            src.push_str("</div>");
        }
        let tree = parse_html(&src);
        assert!(max_depth(&tree) <= MAX_HTML_DEPTH + 2);
    }

    #[test]
    fn parse_html_handles_comment_gt_and_multibyte_bang_without_panic() {
        // Non-ASCII immediately after "<!" must not panic on UTF-8 boundary slicing.
        let non_ascii = parse_html("<!é");
        assert!(non_ascii.is_empty());

        // Comments containing '>' inside "<!-- ... -->" must be skipped completely.
        let comment = parse_html("<!-- a > b --><b>hi</b>");
        let pieces = inline_pieces(&comment);
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].plain(), "hi");
    }
}
