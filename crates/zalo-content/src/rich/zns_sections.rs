//! ZNS v2 `sections[]` and OA card/button item parsers.

use std::collections::HashSet;

use serde_json::{Map, Value};
use zalo_domain::model::message::{
    RichBlock, RichCard, RichInline, RichLink, RichMessage, RichSpan,
};

use super::html_dom::{decode_entities, merge_adjacent};
use super::model::{
    BlockDeduper, MAX_RICH_BLOCKS, MAX_RICH_CARDS, MAX_RICH_LINKS, as_scalar, as_str, collapse_ws,
    extract_url_candidate, field, find_key_string, is_static_asset_url, localized_text,
    sanitize_tel_url, sanitize_url,
};
use super::parser::push_action_button;

const MAX_ZNS_KV_ROWS: usize = 128;
const MAX_ZNS_TAG_BYTES: usize = 64;

pub(crate) fn parse_kv_rows(arr: &[Value]) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    for entry in arr.iter().take(MAX_ZNS_KV_ROWS) {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let k = ["key", "label", "name", "title", "k", "field"]
            .iter()
            .find_map(|f| as_scalar(obj.get(*f)))
            .map(|s| collapse_ws(&s))
            .unwrap_or_default();
        let v = [
            "value",
            "val",
            "text",
            "content",
            "v",
            "desc",
            "description",
        ]
        .iter()
        .find_map(|f| as_scalar(obj.get(*f)))
        .map(|s| collapse_ws(&s))
        .unwrap_or_default();
        if k.is_empty() && v.is_empty() {
            continue;
        }
        rows.push((k, v));
    }
    rows
}

fn tag_eq_ci(tag: &str, name: &str) -> bool {
    tag.eq_ignore_ascii_case(name)
}

fn tag_eq_or_starts_with_space_ci(tag: &str, name: &str) -> bool {
    tag.as_bytes()
        .get(..name.len())
        .is_some_and(|b| b.eq_ignore_ascii_case(name.as_bytes()))
        && (tag.len() == name.len() || tag.as_bytes()[name.len()].is_ascii_whitespace())
}

fn contains_ascii_ci(haystack: &str, needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

fn find_bounded_zns_tag_end(raw: &str, open_idx: usize) -> Option<usize> {
    let bytes = raw.as_bytes();
    let start = open_idx + 1;
    let limit = (start + MAX_ZNS_TAG_BYTES).min(bytes.len());
    for (offset, &byte) in bytes[start..limit].iter().enumerate() {
        match byte {
            b'>' => return Some(start + offset),
            b'<' => return None,
            _ => {}
        }
    }
    None
}

fn parse_zns_inline_markup(raw: &str) -> Vec<RichInline> {
    let mut lines: Vec<RichInline> = Vec::new();
    let mut cur: Vec<RichSpan> = Vec::new();
    let mut bold = false;
    let mut buf = String::new();

    let flush_buf = |buf: &mut String, bold: bool, cur: &mut Vec<RichSpan>| {
        if buf.is_empty() {
            return;
        }
        let decoded = decode_entities(buf);
        buf.clear();
        if decoded.is_empty() {
            return;
        }
        cur.push(RichSpan {
            text: decoded,
            bold,
            italic: false,
            href: None,
        });
    };
    let flush_line = |cur: &mut Vec<RichSpan>, lines: &mut Vec<RichInline>| {
        let merged = merge_adjacent(std::mem::take(cur));
        if !merged.is_empty() {
            lines.push(RichInline(merged));
        }
    };

    let mut i = 0usize;
    let bytes = raw.as_bytes();
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            flush_buf(&mut buf, bold, &mut cur);
            flush_line(&mut cur, &mut lines);
            i += 1;
            continue;
        }
        if bytes[i] == b'\r' {
            i += 1;
            continue;
        }
        if bytes[i] == b'<'
            && let Some(end_idx) = find_bounded_zns_tag_end(raw, i)
        {
            let tag = raw[i + 1..end_idx].trim();
            if tag_eq_or_starts_with_space_ci(tag, "b")
                || tag_eq_or_starts_with_space_ci(tag, "strong")
                || (tag_eq_or_starts_with_space_ci(tag, "span") && contains_ascii_ci(tag, b"param"))
            {
                flush_buf(&mut buf, bold, &mut cur);
                bold = true;
                i = end_idx + 1;
                continue;
            } else if tag_eq_ci(tag, "/b") || tag_eq_ci(tag, "/strong") || tag_eq_ci(tag, "/span") {
                flush_buf(&mut buf, bold, &mut cur);
                bold = false;
                i = end_idx + 1;
                continue;
            } else if tag_eq_ci(tag, "br/") || tag_eq_or_starts_with_space_ci(tag, "br") {
                flush_buf(&mut buf, bold, &mut cur);
                flush_line(&mut cur, &mut lines);
                i = end_idx + 1;
                continue;
            }
        }
        let ch = raw[i..].chars().next().expect("valid utf-8 boundary");
        buf.push(ch);
        i += ch.len_utf8();
    }
    flush_buf(&mut buf, bold, &mut cur);
    flush_line(&mut cur, &mut lines);
    lines
}

fn push_zns_cta_button(entry: &Value, blocks: &mut Vec<RichBlock>, deduper: &mut BlockDeduper) {
    if blocks.len() >= MAX_RICH_BLOCKS {
        return;
    }
    let Some(obj) = entry.as_object() else {
        return;
    };
    let label = ["text", "title", "label", "name"]
        .iter()
        .find_map(|k| as_str(obj.get(*k)))
        .map(collapse_ws)
        .unwrap_or_default();
    let action = ["action", "actionType", "cmd"]
        .iter()
        .find_map(|k| as_str(obj.get(*k)))
        .unwrap_or("")
        .to_string();
    let act_low = action.to_ascii_lowercase();
    let mut url = ["data", "data_detail", "url", "href", "link", "payload"]
        .iter()
        .find_map(|k| extract_url_candidate(obj.get(*k)).filter(|u| !is_static_asset_url(u)))
        .unwrap_or_default();
    if url.is_empty() {
        let phone_candidate = obj
            .get("data")
            .and_then(|v| match v {
                Value::String(s) => sanitize_tel_url(s),
                Value::Object(_) => find_key_string(
                    v,
                    &[
                        "phone",
                        "phone_code",
                        "phone_number",
                        "phoneNumber",
                        "tel",
                        "hotline",
                    ],
                    0,
                )
                .and_then(|s| sanitize_tel_url(&s)),
                _ => None,
            })
            .or_else(|| {
                obj.get("data_detail").and_then(|v| {
                    find_key_string(
                        v,
                        &[
                            "phone",
                            "phone_code",
                            "phone_number",
                            "phoneNumber",
                            "tel",
                            "hotline",
                        ],
                        0,
                    )
                    .and_then(|s| sanitize_tel_url(&s))
                })
            });
        if let Some(tel) = phone_candidate
            && (act_low.contains("phone")
                || act_low.contains("call")
                || act_low.is_empty()
                || label.to_lowercase().contains("tổng đài")
                || label.to_lowercase().contains("gọi"))
        {
            url = tel;
        }
    }
    if label.is_empty() && url.is_empty() && action.is_empty() {
        return;
    }
    let btn_type = obj
        .get("type")
        .and_then(|v| match v {
            Value::String(s) => Some(s.trim().to_ascii_lowercase()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .unwrap_or_default();
    let tagged_action = if btn_type.contains("primary") || btn_type == "1" {
        if action.is_empty() {
            "zns.primary".to_string()
        } else {
            format!("zns.primary|{action}")
        }
    } else if btn_type.contains("secondary")
        || btn_type.contains("neutral")
        || btn_type == "2"
        || btn_type == "3"
    {
        if action.is_empty() {
            "zns.secondary".to_string()
        } else {
            format!("zns.secondary|{action}")
        }
    } else {
        action
    };
    deduper.push(
        blocks,
        RichBlock::Button {
            label: if label.is_empty() { url.clone() } else { label },
            url,
            action: tagged_action,
            payload: String::new(),
        },
    );
}

/// Decode ZNS v2 `bundle_data.sections[]` array (`logo`, `slider`, `title`, `p`, `table`, `cta`, `otp`, `rating`).
pub(crate) fn collect_zns_sections(sections: &[Value], rich: &mut RichMessage) {
    let mut deduper = BlockDeduper::from_existing(&rich.blocks);
    let mut seen_links: HashSet<String> = rich.links.iter().map(|l| l.url.clone()).collect();
    for sec in sections {
        let Some(obj) = sec.as_object() else {
            continue;
        };
        for (kind, val) in obj {
            match kind.as_str() {
                "logo" => {
                    if let Some(lo) = val.as_object() {
                        if let Some(l) = as_str(
                            lo.get("l")
                                .or_else(|| lo.get("light"))
                                .or_else(|| lo.get("url")),
                        )
                        .and_then(sanitize_url)
                            && rich.logo.is_empty()
                        {
                            rich.logo = l;
                        }
                        if let Some(d) =
                            as_str(lo.get("d").or_else(|| lo.get("dark"))).and_then(sanitize_url)
                            && rich.logo_dark.is_none()
                        {
                            rich.logo_dark = Some(d);
                        }
                    } else if let Some(u) = as_str(Some(val)).and_then(sanitize_url)
                        && rich.logo.is_empty()
                    {
                        rich.logo = u;
                    }
                }
                "slider" => {
                    if let Some(items) = val
                        .as_object()
                        .and_then(|so| so.get("items"))
                        .and_then(Value::as_array)
                    {
                        for item in items {
                            let Some(io) = item.as_object() else { continue };
                            if let Some(u) = ["image", "image_url", "imageUrl", "url", "thumb"]
                                .iter()
                                .find_map(|k| as_str(io.get(*k)).and_then(sanitize_url))
                                && rich.banner.is_empty()
                            {
                                rich.banner = u;
                                if let Some(click_u) = io
                                    .get("click")
                                    .and_then(|c| {
                                        extract_url_candidate(c.get("data"))
                                            .or_else(|| extract_url_candidate(c.get("data_detail")))
                                    })
                                    .filter(|u| !is_static_asset_url(u))
                                    && rich.links.len() < MAX_RICH_LINKS
                                    && seen_links.insert(click_u.clone())
                                {
                                    rich.links.push(RichLink {
                                        label: String::new(),
                                        url: click_u,
                                    });
                                }
                                break;
                            }
                        }
                    }
                }
                "banner" => {
                    if let Some(bo) = val.as_object() {
                        if let Some(u) = ["image", "image_url", "imageUrl", "url", "light", "l"]
                            .iter()
                            .find_map(|k| as_str(bo.get(*k)).and_then(sanitize_url))
                            && rich.banner.is_empty()
                        {
                            rich.banner = u;
                        }
                        if let Some(d) = ["dark", "d"]
                            .iter()
                            .find_map(|k| as_str(bo.get(*k)).and_then(sanitize_url))
                            && rich.banner_dark.is_none()
                        {
                            rich.banner_dark = Some(d);
                        }
                    } else if let Some(u) = as_str(Some(val)).and_then(sanitize_url)
                        && rich.banner.is_empty()
                    {
                        rich.banner = u;
                    }
                }
                "title" | "header" => {
                    let raw = val
                        .as_object()
                        .and_then(|o| {
                            o.get("content")
                                .or_else(|| o.get("text"))
                                .or_else(|| o.get("title"))
                        })
                        .and_then(localized_text)
                        .or_else(|| localized_text(val));
                    if let Some(txt) = raw {
                        let parsed = parse_zns_inline_markup(&txt);
                        let joined = parsed
                            .iter()
                            .map(RichInline::plain)
                            .filter(|s| !s.is_empty())
                            .collect::<Vec<_>>()
                            .join(" ");
                        if !joined.is_empty() {
                            if rich.title.is_empty() {
                                rich.title = joined;
                            } else {
                                deduper.push(
                                    &mut rich.blocks,
                                    RichBlock::Heading(RichInline::from_text(joined)),
                                );
                            }
                        }
                    }
                }
                "p" | "body" | "footer" => {
                    let raw = val
                        .as_object()
                        .and_then(|o| {
                            o.get("content")
                                .or_else(|| o.get("text"))
                                .or_else(|| o.get("desc"))
                        })
                        .and_then(localized_text)
                        .or_else(|| localized_text(val));
                    if let Some(txt) = raw {
                        for line in parse_zns_inline_markup(&txt) {
                            if rich.blocks.len() >= MAX_RICH_BLOCKS {
                                break;
                            }
                            if !line.is_empty() {
                                deduper.push(&mut rich.blocks, RichBlock::Paragraph(line));
                            }
                        }
                    }
                }
                "p_effect" => {
                    let raw = val
                        .as_object()
                        .and_then(|o| o.get("text").or_else(|| o.get("content")))
                        .and_then(localized_text)
                        .or_else(|| localized_text(val));
                    if let Some(txt) = raw {
                        for line in parse_zns_inline_markup(&txt) {
                            if rich.blocks.len() >= MAX_RICH_BLOCKS {
                                break;
                            }
                            if !line.is_empty() {
                                deduper.push(&mut rich.blocks, RichBlock::Paragraph(line));
                            }
                        }
                    }
                }
                "table" => {
                    if let Some(arr) = val.as_array() {
                        let rows = parse_kv_rows(arr);
                        if !rows.is_empty() {
                            deduper.push(&mut rich.blocks, RichBlock::Table(rows));
                        }
                    }
                }
                "cta" | "buttons" => {
                    if let Some(arr) = val.as_array() {
                        for btn in arr {
                            push_zns_cta_button(btn, &mut rich.blocks, &mut deduper);
                        }
                    } else if val.is_object() {
                        push_zns_cta_button(val, &mut rich.blocks, &mut deduper);
                    }
                }
                "otp" => {
                    let code = as_scalar(Some(val)).or_else(|| {
                        val.as_object().and_then(|o| {
                            ["code", "otp", "value", "text"]
                                .iter()
                                .find_map(|k| as_scalar(o.get(*k)))
                        })
                    });
                    if let Some(c) = code.filter(|s| !s.trim().is_empty()) {
                        deduper.push(
                            &mut rich.blocks,
                            RichBlock::Table(vec![("Mã xác thực:".to_string(), c)]),
                        );
                    }
                }
                "rating" => {
                    if let Some(txt) = val
                        .as_object()
                        .and_then(|o| {
                            o.get("title")
                                .or_else(|| o.get("text"))
                                .or_else(|| o.get("label"))
                        })
                        .and_then(localized_text)
                    {
                        for line in parse_zns_inline_markup(&txt) {
                            if rich.blocks.len() >= MAX_RICH_BLOCKS {
                                break;
                            }
                            if !line.is_empty() {
                                deduper.push(&mut rich.blocks, RichBlock::Paragraph(line));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

/// Parse a sub-item in `items[]` / `attaches[1..]` into `RichCard` or `RichBlock::Button`.
pub(crate) fn push_oa_card_or_button(it: &Value, rich: &mut RichMessage) {
    let t = collapse_ws(
        &field(&[it], &["title", "name", "label", "text", "content"]).unwrap_or_default(),
    );
    let d = collapse_ws(&field(&[it], &["description", "desc", "subtitle"]).unwrap_or_default());
    let u = [
        "href",
        "url",
        "link",
        "targetUrl",
        "default_action",
        "clickData",
        "payload",
        "params",
    ]
    .iter()
    .find_map(|k| extract_url_candidate(it.get(*k)).filter(|u| !is_static_asset_url(u)))
    .unwrap_or_default();
    let img = ["thumb", "image", "image_url", "imageUrl", "iconUrl", "icon"]
        .iter()
        .find_map(|k| field(&[it], &[*k]).and_then(|v| sanitize_url(&v)))
        .unwrap_or_default();
    let act = field(&[it], &["action", "type", "actionType"]).unwrap_or_default();
    let act_low = act.to_ascii_lowercase();
    let looks_btn = img.is_empty()
        && d.is_empty()
        && (u.starts_with("tel:")
            || act_low.contains("open.phone")
            || act_low.contains("query.")
            || act_low.contains("open.sms")
            || act_low == "button");
    if looks_btn {
        if !t.is_empty() || !u.is_empty() {
            push_action_button(
                &Value::Object({
                    let mut m = Map::new();
                    m.insert("label".into(), Value::String(t));
                    if !u.is_empty() {
                        m.insert("url".into(), Value::String(u));
                    }
                    if !act.is_empty() {
                        m.insert("action".into(), Value::String(act));
                    }
                    m
                }),
                &mut rich.blocks,
            );
        }
        return;
    }
    if t.is_empty() && d.is_empty() && u.is_empty() && img.is_empty() {
        return;
    }
    if rich.cards.len() >= MAX_RICH_CARDS {
        return;
    }
    if rich
        .cards
        .iter()
        .any(|c| c.title == t && c.url == u && c.image == img && c.description == d)
    {
        return;
    }
    rich.cards.push(RichCard {
        title: t,
        description: d,
        url: u,
        image: img,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zns_inline_markup_handles_repeated_lt_and_long_tags_in_linear_time() {
        let evil = format!("{}<b>ok</b>", "<".repeat(20_000));
        let lines = parse_zns_inline_markup(&evil);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].0.len(), 2);
        assert!(lines[0].0[1].bold);
        assert_eq!(lines[0].0[1].text, "ok");

        let unclosed = format!("<{}<b>hi</b>", "a".repeat(200));
        let lines2 = parse_zns_inline_markup(&unclosed);
        assert_eq!(lines2.len(), 1);
        assert!(lines2[0].0.iter().any(|s| s.bold && s.text == "hi"));
    }

    #[test]
    fn zns_sections_caps_and_deduplicates_blocks_and_cards() {
        let sections: Vec<Value> = (0..300)
            .map(|i| serde_json::json!({ "p": format!("line {}", i % 10) }))
            .collect();
        let mut rich = RichMessage::default();
        collect_zns_sections(&sections, &mut rich);
        assert_eq!(rich.blocks.len(), 10);

        let many: Vec<Value> = (0..300)
            .map(|i| serde_json::json!({ "p": format!("unique-{i}") }))
            .collect();
        let mut rich2 = RichMessage::default();
        collect_zns_sections(&many, &mut rich2);
        assert_eq!(rich2.blocks.len(), MAX_RICH_BLOCKS);

        let mut rich3 = RichMessage::default();
        for i in 0..100 {
            let item = serde_json::json!({
                "title": format!("Card {i}"),
                "href": format!("https://oa.zalo.me/{i}")
            });
            push_oa_card_or_button(&item, &mut rich3);
        }
        assert_eq!(rich3.cards.len(), MAX_RICH_CARDS);
    }
}
