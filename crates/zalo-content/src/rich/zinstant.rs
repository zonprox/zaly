//! ZInstant HTML/JSON payload parser, theme-aware banner selection, and local/HTML merge.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};
use zalo_domain::model::message::{
    RichBlock, RichGreeting, RichInline, RichLink, RichMessage, RichSource,
};

use super::css::{collect_css_all, pick_banners};
use super::html_dom::{
    HEl, HN, INLINE_TAGS, SKIP_TAGS, collect_html_table_rows, decode_entities, inline_pieces,
    is_buttonish, parse_html,
};
use super::model::{
    BlockDeduper, MAX_RICH_BLOCKS, MAX_RICH_LINKS, as_str, click_data_url, collapse_ws,
    decode_json_entities, deep_decode, extract_url_candidate, find_key_string, is_static_asset_url,
    looks_like_json, parse_jsonish, sanitize_url, starts_like_json, text_looks_birthday,
};
use super::oa_greeting::{
    looks_broken_new_friend_placeholder, looks_caps_button, looks_datetime, looks_en_leftover,
    looks_month_header,
};

/// Maximum allowed byte length for an embedded `<zinstant-attr-theme>` JSON block.
pub const MAX_THEME_JSON_BYTES: usize = 256 * 1024;

/// Returns `true` when a [`RichBlock::Button`] represents an interactive OA query
/// (`push_act` -> `POST /api/action/query`) rather than a URL navigation or calendar/reminder action.
pub fn is_interactive_oa_query(url: &str, action: &str, payload: &str) -> bool {
    if !url.trim().is_empty() {
        return false;
    }
    if is_non_oa_button_action(action) {
        return false;
    }
    let clean_action = sanitize_click_action(action);
    if !action.trim().is_empty() && clean_action.is_empty() {
        return false;
    }
    let payload_trimmed = payload.trim();
    let clean_payload = if payload_trimmed.is_empty() {
        None
    } else {
        sanitize_click_payload(payload_trimmed)
    };
    if !payload_trimmed.is_empty() && clean_payload.is_none() {
        return false;
    }
    !clean_action.is_empty() || clean_payload.is_some()
}

fn is_non_oa_button_action(action: &str) -> bool {
    let low = action.to_ascii_lowercase();
    low.contains("calendar") || low.contains("reminder") || low.contains("grouptopic")
}

fn has_forbidden_scheme(raw: &str) -> bool {
    let compact: String = raw
        .chars()
        .filter(|c| !c.is_whitespace() && !c.is_control())
        .collect();
    let low = compact.to_ascii_lowercase();
    ["javascript:", "vbscript:", "data:", "file:", "ftp:"]
        .iter()
        .any(|scheme| low.starts_with(scheme))
}

fn json_value_has_forbidden_scheme(val: &Value, depth: usize) -> bool {
    if depth > 8 {
        return true;
    }
    match val {
        Value::String(s) => {
            if has_forbidden_scheme(s) {
                return true;
            }
            if starts_like_json(s)
                && let Some(inner) = parse_jsonish(s)
            {
                return json_value_has_forbidden_scheme(&inner, depth + 1);
            }
            false
        }
        Value::Array(arr) => arr
            .iter()
            .any(|item| json_value_has_forbidden_scheme(item, depth + 1)),
        Value::Object(map) => map
            .values()
            .any(|v| json_value_has_forbidden_scheme(v, depth + 1)),
        _ => false,
    }
}

fn sanitize_click_action(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) || has_forbidden_scheme(trimmed)
    {
        return String::new();
    }
    trimmed.to_string()
}

fn sanitize_click_payload(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) || has_forbidden_scheme(trimmed)
    {
        return None;
    }
    if starts_like_json(trimmed)
        && let Some(val) = parse_jsonish(trimmed)
        && json_value_has_forbidden_scheme(&val, 0)
    {
        return None;
    }
    Some(trimmed.to_string())
}

fn extract_json_click_payload(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => sanitize_click_payload(s),
        Value::Object(_) | Value::Array(_) => {
            if json_value_has_forbidden_scheme(v?, 0) {
                return None;
            }
            serde_json::to_string(v?)
                .ok()
                .and_then(|s| sanitize_click_payload(&s))
        }
        _ => None,
    }
}

#[derive(Default)]
struct HtmlAcc {
    blocks: Vec<RichBlock>,
    links: Vec<RichLink>,
    banner: String,
    banner_dark: Option<String>,
    theme_attrs: HashMap<String, HashMap<String, String>>,
}

impl HtmlAcc {
    fn theme_attr(&self, el: &HEl, key: &str) -> Option<&str> {
        let cls = el.attr("class")?;
        for tok in cls.split_whitespace() {
            if let Some(map) = self.theme_attrs.get(tok)
                && let Some(val) = map.get(key)
                && !val.trim().is_empty()
            {
                return Some(val.as_str());
            }
        }
        None
    }

    fn has_theme_click(&self, el: &HEl) -> bool {
        self.theme_attr(el, "data-click-data").is_some()
            || self.theme_attr(el, "data-click-action").is_some()
            || self.theme_attr(el, "data-clickable").is_some()
    }
}

fn ingest_theme_object(map: &Map<String, Value>, acc: &mut HtmlAcc) {
    for (cls, attrs_val) in map {
        if let Value::Object(amap) = attrs_val {
            let entry = acc.theme_attrs.entry(cls.clone()).or_default();
            for (k, val) in amap {
                let norm_key = match k.to_ascii_lowercase().as_str() {
                    "dataclickdata" => "data-click-data".to_string(),
                    "dataclickaction" => "data-click-action".to_string(),
                    other => other.to_string(),
                };
                if let Some(s) = val.as_str() {
                    entry.insert(norm_key, decode_entities(s));
                } else if val.is_object()
                    && matches!(
                        norm_key.as_str(),
                        "data-click-data" | "data-payload" | "payload"
                    )
                    && let Ok(serialized) = serde_json::to_string(val)
                {
                    entry.insert(norm_key, serialized);
                }
            }
        }
    }
}

fn ingest_theme_json_str(raw: &str, acc: &mut HtmlAcc) {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_THEME_JSON_BYTES {
        return;
    }
    if let Some(v) = parse_jsonish(trimmed) {
        match &v {
            Value::Object(map) => ingest_theme_object(map, acc),
            Value::Array(arr) => {
                for item in arr {
                    if let Value::Object(map) = item {
                        ingest_theme_object(map, acc);
                    }
                }
            }
            _ => {}
        }
        let decoded = deep_decode(&decode_json_entities(&v));
        collect_json(&decoded, acc, 0, false);
    }
}

fn collect_theme_from_raw_html(src: &str, acc: &mut HtmlAcc) {
    let lower = src.to_ascii_lowercase();
    let open_pat = "<zinstant-attr-theme";
    let close_pat = "</zinstant-attr-theme>";
    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find(open_pat) {
        let start = pos + rel;
        let Some(gt_rel) = src[start..].find('>') else {
            break;
        };
        let body_start = start + gt_rel + 1;
        let Some(end_rel) = lower[body_start..].find(close_pat) else {
            break;
        };
        let body = &src[body_start..body_start + end_rel];
        ingest_theme_json_str(body, acc);
        pos = body_start + end_rel + close_pat.len();
    }
}

fn collect_theme_all(nodes: &[HN], acc: &mut HtmlAcc) {
    for n in nodes {
        if let HN::El(el) = n {
            if el.tag == "zinstant-attr-theme" {
                ingest_theme_json_str(&el.raw, acc);
            } else {
                collect_theme_all(&el.kids, acc);
            }
        }
    }
}

/// Parsed result of a ZInstant HTML/JSON template.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ZinstantHtml {
    pub title: String,
    pub description: String,
    pub banner: String,
    pub banner_dark: Option<String>,
    pub blocks: Vec<RichBlock>,
    pub links: Vec<RichLink>,
    pub greeting: Option<RichGreeting>,
}

/// Parse `data_url` response body (plain HTML or JSON wrapping HTML + meta/attrs).
pub fn parse_zinstant_payload(body: &str) -> ZinstantHtml {
    let trimmed = body.trim();
    if !looks_like_json(trimmed) {
        return parse_zinstant_html(trimmed);
    }
    let value = deep_decode(&Value::String(trimmed.to_string()));
    let mut acc = HtmlAcc::default();
    let html_src = [
        "html",
        "template",
        "zinstantHtml",
        "content",
        "data",
        "body",
    ]
    .iter()
    .find_map(|k| find_key_string(&value, &[*k], 0).filter(|s| s.trim_start().starts_with('<')))
    .unwrap_or_default();
    collect_json(&value, &mut acc, 0, false);
    let mut out = if html_src.is_empty() {
        ZinstantHtml::default()
    } else {
        parse_zinstant_html(&html_src)
    };
    merge_json_acc(
        &mut out.blocks,
        &mut out.links,
        &mut out.banner,
        &mut out.banner_dark,
        acc,
    );
    out
}

fn merge_json_acc(
    blocks: &mut Vec<RichBlock>,
    links: &mut Vec<RichLink>,
    banner: &mut String,
    banner_dark: &mut Option<String>,
    acc: HtmlAcc,
) {
    let mut deduper = BlockDeduper::from_existing(blocks);
    for b in acc.blocks {
        deduper.push(blocks, b);
    }
    let mut seen_links: HashSet<String> = links.iter().map(|e| e.url.clone()).collect();
    for l in acc.links {
        if links.len() >= MAX_RICH_LINKS {
            break;
        }
        if seen_links.insert(l.url.clone()) {
            links.push(l);
        }
    }
    if banner.is_empty() && !acc.banner.is_empty() {
        *banner = acc.banner;
    }
    if banner_dark.is_none() && acc.banner_dark.is_some() {
        *banner_dark = acc.banner_dark;
    }
}

fn collect_json(value: &Value, acc: &mut HtmlAcc, depth: usize, dark_hint: bool) {
    if depth > 6 {
        return;
    }
    match value {
        Value::Object(m) => {
            let label = ["label", "text", "title", "name", "caption"]
                .iter()
                .find_map(|k| as_str(m.get(*k)))
                .unwrap_or("")
                .to_string();
            let raw_url = [
                "url",
                "href",
                "link",
                "data-click-data",
                "dataClickData",
                "dataUrl",
                "targetUrl",
            ]
            .iter()
            .find_map(|k| extract_url_candidate(m.get(*k)));
            let raw_action = ["action", "data-click-action", "actionType", "cmd"]
                .iter()
                .find_map(|k| as_str(m.get(*k)))
                .map(sanitize_click_action)
                .filter(|s| !s.is_empty());
            let action_str = raw_action.as_deref().unwrap_or("");
            let payload = if raw_url.is_none() && !is_non_oa_button_action(action_str) {
                ["data-click-data", "dataClickData", "payload"]
                    .iter()
                    .find_map(|k| extract_json_click_payload(m.get(*k)))
                    .unwrap_or_default()
            } else {
                String::new()
            };
            if !label.is_empty()
                && (raw_url.is_some() || raw_action.is_some() || !payload.is_empty())
                && acc.blocks.len() < MAX_RICH_BLOCKS
            {
                acc.blocks.push(RichBlock::Button {
                    label: collapse_ws(&label),
                    url: raw_url.unwrap_or_default(),
                    action: raw_action.unwrap_or_default(),
                    payload,
                });
            }
            for (k, v) in m {
                let kl = k.to_ascii_lowercase();
                let dark = dark_hint || kl.contains("dark");
                if let Some(s) = v.as_str() {
                    if let Some(u) = sanitize_url(s) {
                        if dark && acc.banner_dark.is_none() {
                            acc.banner_dark = Some(u);
                        } else if !dark
                            && matches!(
                                kl.as_str(),
                                "banner" | "bannerurl" | "cover" | "coverurl" | "bg" | "background"
                            )
                            && acc.banner.is_empty()
                        {
                            acc.banner = u;
                        }
                    }
                    continue;
                }
                collect_json(v, acc, depth + 1, dark);
            }
        }
        Value::Array(a) => {
            for v in a {
                collect_json(v, acc, depth + 1, dark_hint);
            }
        }
        _ => {}
    }
}

/// Parse ZInstant HTML template into [`ZinstantHtml`].
pub fn parse_zinstant_html(src: &str) -> ZinstantHtml {
    let doc = parse_html(src);
    let mut acc = HtmlAcc::default();

    let mut css_urls = Vec::new();
    collect_css_all(&doc, &mut css_urls);
    let (banner, banner_dark) = pick_banners(&css_urls);
    acc.banner = banner;
    acc.banner_dark = banner_dark;

    collect_theme_from_raw_html(src, &mut acc);
    collect_theme_all(&doc, &mut acc);

    walk_root(&doc, &mut acc);

    let mut title = String::new();
    let mut description = String::new();
    for block in &acc.blocks {
        match block {
            RichBlock::Heading(h) if title.is_empty() => title = h.plain(),
            RichBlock::Paragraph(p) if description.is_empty() => description = p.plain(),
            _ => {}
        }
    }

    if src.contains("reminder|") {
        let old = std::mem::take(&mut acc.blocks);
        let mut kept: Vec<String> = Vec::new();
        for block in old {
            match &block {
                RichBlock::Paragraph(p) | RichBlock::Heading(p) => {
                    let t = p.plain();
                    let low_t = t.trim().to_lowercase();
                    let junky = t == "Bạn"
                        || low_t == "zalo user"
                        || low_t == "xoá nhắc hẹn"
                        || low_t == "xóa nhắc hẹn"
                        || low_t == "xóa nhắc hẹn."
                        || low_t == "xoá nhắc hẹn."
                        || looks_month_header(&t)
                        || looks_caps_button(&t)
                        || looks_en_leftover(&t);
                    if !junky {
                        kept.push(t);
                    }
                }
                RichBlock::Button { .. } | RichBlock::Image { .. } => acc.blocks.push(block),
                _ => {}
            }
        }
        if !kept.is_empty() {
            title = kept.remove(0);
            if let Some(next) = kept.first() {
                let joined_ok = title.chars().count() + next.chars().count() <= 48
                    && next.chars().next().is_some_and(|c| c.is_lowercase());
                if joined_ok {
                    let n = kept.remove(0);
                    title = format!("{title} {n}");
                }
            }
        }
        if let Some(pos) = kept.iter().position(|t| looks_datetime(t)) {
            description = kept.remove(pos);
        }
        for line in kept {
            acc.blocks
                .push(RichBlock::Paragraph(RichInline::from_text(line)));
        }
    }

    let mut greeting: Option<RichGreeting> = None;
    let html_is_new_friend = src.contains("target=new_friend");
    let html_is_birthday = !html_is_new_friend && text_looks_birthday(src);
    if html_is_new_friend || html_is_birthday {
        let stickers = collect_slider_stickers(&doc, &acc);
        if !stickers.is_empty() {
            let bg = if acc.banner_dark.as_deref().is_some_and(|u| !u.is_empty()) {
                acc.banner_dark.clone().unwrap_or_default()
            } else {
                acc.banner.clone()
            };
            let (first_id, first_cat, first_type) = stickers[0];
            greeting = Some(RichGreeting {
                bg_url: bg,
                avatar_url: String::new(),
                friend_uid: String::new(),
                action_label: if html_is_birthday {
                    "Chọn một sticker dưới đây để gửi lời chúc".to_string()
                } else {
                    "Chọn một sticker dưới đây để gửi lời chào".to_string()
                },
                cat_id: first_cat,
                sticker_id: first_id,
                sticker_type: first_type,
                stickers,
                is_new_friend: html_is_new_friend,
                is_birthday: html_is_birthday,
            });
            if looks_broken_new_friend_placeholder(&title) {
                title.clear();
            }
            if looks_broken_new_friend_placeholder(&description) {
                description.clear();
            }
            acc.blocks.clear();
        }
    }

    ZinstantHtml {
        title,
        description,
        banner: acc.banner,
        banner_dark: acc.banner_dark,
        blocks: acc.blocks,
        links: acc.links,
        greeting,
    }
}

fn parse_i64_jsonish(v: Option<&Value>) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(s)) => s.trim().parse::<i64>().unwrap_or(0),
        _ => 0,
    }
}

const MAX_SLIDER_STICKERS: usize = 32;

fn collect_slider_stickers(doc: &[HN], acc: &HtmlAcc) -> Vec<(i64, i64, i64)> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    collect_slider_stickers_rec(doc, acc, &mut out, &mut seen);
    out
}

fn collect_slider_stickers_rec(
    doc: &[HN],
    acc: &HtmlAcc,
    out: &mut Vec<(i64, i64, i64)>,
    seen: &mut HashSet<i64>,
) {
    for n in doc {
        if out.len() >= MAX_SLIDER_STICKERS {
            return;
        }
        if let HN::El(el) = n {
            if el.has_class_any(&["slider_item"]) {
                let mut entry: Option<(i64, i64, i64)> = None;
                if let Some(raw_cd) = acc
                    .theme_attr(el, "data-click-data")
                    .or_else(|| el.attr("data-click-data"))
                {
                    let decoded = decode_entities(raw_cd);
                    if let Ok(v) = serde_json::from_str::<Value>(&decoded) {
                        let sid = parse_i64_jsonish(v.get("id"));
                        let cid = parse_i64_jsonish(v.get("catId").or_else(|| v.get("cateId")));
                        let stype = parse_i64_jsonish(v.get("type")).max(3);
                        if sid > 0 {
                            entry = Some((sid, cid, stype));
                        }
                    }
                }
                if entry.is_none()
                    && let Some(id) = el.attr("id").and_then(|s| s.trim().parse::<i64>().ok())
                    && id > 0
                {
                    entry = Some((id, 0, 7));
                }
                if let Some((sid, cid, stype)) = entry
                    && seen.insert(sid)
                {
                    out.push((sid, cid, stype));
                    if out.len() >= MAX_SLIDER_STICKERS {
                        return;
                    }
                }
            }
            collect_slider_stickers_rec(&el.kids, acc, out, seen);
        }
    }
}

fn walk_root(nodes: &[HN], acc: &mut HtmlAcc) {
    let mut buf: Vec<HN> = Vec::new();
    for n in nodes {
        match n {
            HN::Text(_) => buf.push(n.clone()),
            HN::El(el) => {
                flush_buf(&mut buf, acc);
                walk_el(el, acc);
            }
        }
    }
    flush_buf(&mut buf, acc);
}

fn flush_buf(buf: &mut Vec<HN>, acc: &mut HtmlAcc) {
    if buf.is_empty() {
        return;
    }
    let kids = std::mem::take(buf);
    for piece in inline_pieces(&kids) {
        if acc.blocks.len() >= MAX_RICH_BLOCKS {
            break;
        }
        if !piece.is_empty() {
            acc.blocks.push(RichBlock::Paragraph(piece));
        }
    }
}

fn walk_el(el: &HEl, acc: &mut HtmlAcc) {
    if acc.blocks.len() >= MAX_RICH_BLOCKS && acc.links.len() >= MAX_RICH_LINKS {
        return;
    }
    if SKIP_TAGS.contains(&el.tag.as_str()) {
        return;
    }
    if el.has_class_any(&["hidden", "d-none"]) {
        return;
    }
    if el.tag == "zinstant-attr-theme" || matches!(el.tag.as_str(), "script" | "style") {
        return;
    }
    if matches!(el.tag.as_str(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6") {
        for piece in inline_pieces(&el.kids) {
            if acc.blocks.len() >= MAX_RICH_BLOCKS {
                break;
            }
            if !piece.is_empty() && !piece.plain().contains("reminder|") {
                acc.blocks.push(RichBlock::Heading(piece));
            }
        }
        walk_nodes(&el.kids, acc);
        return;
    }
    if el.tag == "table" {
        let mut rows: Vec<(String, String)> = Vec::new();
        collect_html_table_rows(&el.kids, &mut rows);
        if !rows.is_empty() {
            if acc.blocks.len() < MAX_RICH_BLOCKS {
                acc.blocks.push(RichBlock::Table(rows));
            }
            return;
        }
    }
    if matches!(el.tag.as_str(), "ul" | "ol") {
        let mut items = Vec::new();
        for kid in &el.kids {
            if let HN::El(li) = kid
                && li.tag == "li"
            {
                for piece in inline_pieces(&li.kids) {
                    if !piece.is_empty() {
                        items.push(piece);
                    }
                }
            }
        }
        if !items.is_empty() && acc.blocks.len() < MAX_RICH_BLOCKS {
            acc.blocks.push(RichBlock::List(items));
        }
        return;
    }
    if el.tag == "img" {
        if let Some(url) = el.attr("src").and_then(sanitize_url)
            && acc.blocks.len() < MAX_RICH_BLOCKS
        {
            acc.blocks.push(RichBlock::Image {
                url,
                alt: collapse_ws(el.attr("alt").unwrap_or("")),
            });
        }
        return;
    }
    if is_buttonish(el) || acc.has_theme_click(el) {
        let label = inline_pieces(&el.kids)
            .into_iter()
            .map(|p| p.plain())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        let url = ["data-click-data", "href", "url"]
            .iter()
            .find_map(|k| {
                el.attr(k)
                    .or_else(|| acc.theme_attr(el, k))
                    .and_then(click_data_url)
            })
            .unwrap_or_default();
        let action = ["data-click-action", "action", "data-action"]
            .iter()
            .find_map(|k| el.attr(k).or_else(|| acc.theme_attr(el, k)))
            .map(sanitize_click_action)
            .unwrap_or_default();
        let payload = if url.is_empty() && !is_non_oa_button_action(&action) {
            ["data-click-data", "data-payload", "payload"]
                .iter()
                .find_map(|k| {
                    el.attr(k)
                        .or_else(|| acc.theme_attr(el, k))
                        .and_then(sanitize_click_payload)
                })
                .unwrap_or_default()
        } else {
            String::new()
        };
        if !label.is_empty() || !url.is_empty() || !action.is_empty() || !payload.is_empty() {
            if label.is_empty() && !is_buttonish(el) {
                if !url.is_empty() && acc.links.len() < MAX_RICH_LINKS {
                    acc.links.push(RichLink {
                        label: url.clone(),
                        url,
                    });
                }
                emit_flow(el, acc);
                return;
            }
            if acc.blocks.len() < MAX_RICH_BLOCKS {
                acc.blocks.push(RichBlock::Button {
                    label: if label.is_empty() { url.clone() } else { label },
                    url,
                    action,
                    payload,
                });
            }
        }
        return;
    }
    if el.tag == "a" {
        let label = inline_pieces(&el.kids)
            .into_iter()
            .map(|p| p.plain())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        if let Some(url) = el
            .attr("href")
            .and_then(sanitize_url)
            .filter(|u| !is_static_asset_url(u))
            && acc.links.len() < MAX_RICH_LINKS
        {
            acc.links.push(RichLink {
                label: if label.is_empty() { url.clone() } else { label },
                url,
            });
        }
        walk_nodes(&el.kids, acc);
        return;
    }
    emit_flow(el, acc);
}

fn walk_nodes(nodes: &[HN], acc: &mut HtmlAcc) {
    for n in nodes {
        if let HN::El(el) = n
            && !INLINE_TAGS.contains(&el.tag.as_str())
        {
            walk_el(el, acc);
        }
    }
}

fn emit_flow(el: &HEl, acc: &mut HtmlAcc) {
    let mut buf: Vec<HN> = Vec::new();
    for kid in &el.kids {
        match kid {
            HN::Text(_) => buf.push(kid.clone()),
            HN::El(ke) if INLINE_TAGS.contains(&ke.tag.as_str()) && !is_buttonish(ke) => {
                buf.push(kid.clone())
            }
            HN::El(_) => {
                flush_buf(&mut buf, acc);
                walk_el(kid_as_el(kid), acc);
            }
        }
    }
    flush_buf(&mut buf, acc);
}

fn kid_as_el(n: &HN) -> &HEl {
    match n {
        HN::El(el) => el,
        HN::Text(_) => unreachable!("called only for HN::El"),
    }
}

/// Merge an HTML template into a locally decoded [`RichMessage`].
pub fn merge_zinstant(local: &RichMessage, html: &ZinstantHtml) -> RichMessage {
    let mut out = local.clone();
    let is_reminder_local = out
        .oa
        .as_ref()
        .is_some_and(|o| matches!(o.template_id.as_str(), "11397" | "11366" | "10709"))
        || out.data_url.contains("/11397/")
        || out.data_url.contains("/11366/")
        || out.data_url.contains("/10709/");
    if is_reminder_local && !out.blocks.is_empty() {
        if out.subtitle.trim().is_empty() && looks_datetime(&html.description) {
            out.subtitle = html.description.clone();
        }
        out.source = RichSource::ZinstantHtml;
        return out;
    }
    if (out.title.trim().is_empty() || out.title.trim() == "Thẻ Zalo")
        && !html.title.trim().is_empty()
    {
        out.title = html.title.clone();
    }
    if out.subtitle.trim().is_empty() && !looks_broken_new_friend_placeholder(&html.description) {
        out.subtitle = html.description.clone();
    }
    if let Some(g) = &html.greeting {
        match out.greeting.as_mut() {
            Some(existing) => {
                if existing.bg_url.is_empty() && !g.bg_url.is_empty() {
                    existing.bg_url = g.bg_url.clone();
                }
                if existing.avatar_url.is_empty() && !g.avatar_url.is_empty() {
                    existing.avatar_url = g.avatar_url.clone();
                }
                if existing.friend_uid.is_empty() && !g.friend_uid.is_empty() {
                    existing.friend_uid = g.friend_uid.clone();
                }
                if !g.action_label.is_empty() {
                    existing.action_label = g.action_label.clone();
                }
                if !g.stickers.is_empty() {
                    existing.stickers = g.stickers.clone();
                    existing.sticker_id = g.sticker_id;
                    existing.cat_id = g.cat_id;
                    existing.sticker_type = g.sticker_type;
                }
                if g.is_birthday {
                    existing.is_birthday = true;
                    existing.is_new_friend = false;
                } else if g.is_new_friend && !existing.is_birthday {
                    existing.is_new_friend = true;
                }
            }
            None => {
                out.greeting = Some(g.clone());
            }
        }
    } else if let Some(existing) = out.greeting.as_mut() {
        let hydrated_probe = format!(
            "{} {} {} {}",
            out.title, out.subtitle, html.title, html.description
        );
        if text_looks_birthday(&hydrated_probe) {
            existing.is_birthday = true;
            existing.is_new_friend = false;
        }
    }
    if out.greeting.is_some() {
        out.blocks = Vec::new();
        if looks_broken_new_friend_placeholder(&out.subtitle) {
            out.subtitle.clear();
        }
    }
    if !html.banner.is_empty() {
        out.banner = html.banner.clone();
    }
    if html.banner_dark.is_some() {
        out.banner_dark = html.banner_dark.clone();
    }
    let html_texts: HashSet<String> = html
        .blocks
        .iter()
        .filter_map(|b| match b {
            RichBlock::Paragraph(i) | RichBlock::Heading(i) => Some(norm_text(&i.plain())),
            _ => None,
        })
        .collect();
    let mut body: Vec<RichBlock> = Vec::new();
    let mut buttons: Vec<RichBlock> = Vec::new();
    let mut body_dedup = BlockDeduper::default();
    let mut btn_dedup = BlockDeduper::default();
    for (block, is_local) in local
        .blocks
        .iter()
        .map(|b| (b, true))
        .chain(html.blocks.iter().map(|b| (b, false)))
    {
        if body.len() + buttons.len() >= MAX_RICH_BLOCKS {
            break;
        }
        if is_local
            && let RichBlock::Paragraph(i) = block
            && html_texts.contains(&norm_text(&i.plain()))
        {
            continue;
        }
        if matches!(block, RichBlock::Button { .. }) {
            btn_dedup.push(&mut buttons, block.clone());
        } else {
            body_dedup.push(&mut body, block.clone());
        }
    }
    out.blocks = body;
    out.blocks.append(&mut buttons);
    let mut seen_links: HashSet<String> = out.links.iter().map(|l| l.url.clone()).collect();
    for link in &html.links {
        if out.links.len() >= MAX_RICH_LINKS {
            break;
        }
        if seen_links.insert(link.url.clone()) {
            out.links.push(link.clone());
        }
    }
    out.source = RichSource::ZinstantHtml;
    out
}

fn norm_text(s: &str) -> String {
    collapse_ws(s).to_lowercase()
}

/// First image block with a non-empty URL (fallback when banner fails to load).
pub fn fallback_image(blocks: &[RichBlock]) -> Option<String> {
    blocks.iter().find_map(|b| match b {
        RichBlock::Image { url, .. } if !url.trim().is_empty() => Some(url.clone()),
        _ => None,
    })
}

/// Select banner variant according to `dark_theme`.
pub fn banner_for_theme(banner: &str, dark: Option<String>, dark_theme: bool) -> String {
    if dark_theme && let Some(d) = dark.filter(|s| !s.trim().is_empty()) {
        return d;
    }
    banner.to_string()
}
