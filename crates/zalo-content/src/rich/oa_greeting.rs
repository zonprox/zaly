//! OA structured element extractors (`elements[]`, `table`, `rows`, `fields`)
//! and greeting e-card / reminder template extractors.

use serde_json::Value;
use zalo_domain::model::message::{RichBlock, RichGreeting, RichInline, RichMessage};

use super::model::{
    BlockDeduper, MAX_RICH_BLOCKS, as_str, collapse_ws, field, field_val, localized_text,
    parse_jsonish, sanitize_url, text_looks_birthday, text_looks_new_friend,
};
use super::parser::push_action_button;
use super::zns_sections::{parse_kv_rows, push_oa_card_or_button};

/// Parse OA Transaction / Promotion / ZNS card structures (`elements[]`, `table`, `rows`, `fields`).
pub(crate) fn collect_oa_structured_elements(val: &Value, rich: &mut RichMessage) {
    let mut deduper = BlockDeduper::from_existing(&rich.blocks);
    collect_oa_structured_at(val, rich, &mut deduper, 0);
}

fn collect_oa_structured_at(
    val: &Value,
    rich: &mut RichMessage,
    deduper: &mut BlockDeduper,
    depth: usize,
) {
    if depth > 4 || rich.blocks.len() >= MAX_RICH_BLOCKS {
        return;
    }
    let Some(obj) = val.as_object() else {
        return;
    };
    for wrap in [
        "attachment",
        "payload",
        "template",
        "zns",
        "data",
        "message",
        "body",
        "content",
        "detail",
        "info",
    ] {
        if let Some(sub) = obj.get(wrap)
            && sub.is_object()
        {
            collect_oa_structured_at(sub, rich, deduper, depth + 1);
        }
    }
    for img_key in ["logo", "banner", "header_image", "headerImage", "cover"] {
        match obj.get(img_key) {
            Some(Value::String(s)) => {
                if let Some(u) = sanitize_url(s)
                    && rich.banner.is_empty()
                {
                    rich.banner = u;
                }
            }
            Some(Value::Object(lo)) => {
                if let Some(u) = [
                    "light",
                    "image_url",
                    "imageUrl",
                    "url",
                    "src",
                    "light_url",
                    "lightUrl",
                ]
                .iter()
                .find_map(|k| as_str(lo.get(*k)).and_then(sanitize_url))
                    && rich.banner.is_empty()
                {
                    rich.banner = u;
                }
                if let Some(du) = [
                    "dark",
                    "dark_image_url",
                    "darkImageUrl",
                    "dark_url",
                    "darkUrl",
                ]
                .iter()
                .find_map(|k| as_str(lo.get(*k)).and_then(sanitize_url))
                    && rich.banner_dark.is_none()
                {
                    rich.banner_dark = Some(du);
                }
            }
            _ => {}
        }
    }
    for list_key in ["elements", "components", "sections", "blocks", "contents"] {
        if let Some(elems) = obj.get(list_key).and_then(Value::as_array) {
            for el in elems {
                let Some(eo) = el.as_object() else { continue };
                let etype = as_str(eo.get("type")).unwrap_or("").to_ascii_lowercase();
                match etype.as_str() {
                    "banner" | "image" | "photo" | "logo" => {
                        if let Some(u) = ["image_url", "imageUrl", "light", "url", "thumb", "src"]
                            .iter()
                            .find_map(|k| as_str(eo.get(*k)).and_then(sanitize_url))
                        {
                            if rich.banner.is_empty() {
                                rich.banner = u;
                            } else {
                                deduper.push(
                                    &mut rich.blocks,
                                    RichBlock::Image {
                                        url: u,
                                        alt: String::new(),
                                    },
                                );
                            }
                        }
                        if let Some(dark_u) =
                            ["dark_image_url", "darkImageUrl", "dark", "bannerDarkUrl"]
                                .iter()
                                .find_map(|k| as_str(eo.get(*k)).and_then(sanitize_url))
                            && rich.banner_dark.is_none()
                        {
                            rich.banner_dark = Some(dark_u);
                        }
                    }
                    "header" | "title" | "heading" => {
                        if let Some(txt) = ["content", "title", "text", "value"]
                            .iter()
                            .find_map(|k| eo.get(*k).and_then(localized_text))
                        {
                            let clean = collapse_ws(&txt);
                            if !clean.is_empty() {
                                if rich.title.is_empty() {
                                    rich.title = clean;
                                } else {
                                    deduper.push(
                                        &mut rich.blocks,
                                        RichBlock::Heading(RichInline::from_text(clean)),
                                    );
                                }
                            }
                        }
                    }
                    "text" | "paragraph" | "note" | "footer" | "subtitle" | "sub_title" => {
                        if let Some(txt) = ["content", "text", "title", "value"]
                            .iter()
                            .find_map(|k| eo.get(*k).and_then(localized_text))
                        {
                            for line in txt.split('\n') {
                                let inl = RichInline::from_text(line);
                                if !inl.is_empty() {
                                    deduper.push(&mut rich.blocks, RichBlock::Paragraph(inl));
                                }
                            }
                        }
                    }
                    "table" | "kv" | "key_value" => {
                        let rows_arr = eo
                            .get("content")
                            .or_else(|| eo.get("rows"))
                            .or_else(|| eo.get("items"))
                            .or_else(|| eo.get("fields"))
                            .and_then(Value::as_array);
                        if let Some(arr) = rows_arr {
                            let rows = parse_kv_rows(arr);
                            if !rows.is_empty() {
                                deduper.push(&mut rich.blocks, RichBlock::Table(rows));
                            }
                        }
                    }
                    "button" | "buttons" | "cta" | "ctas" => {
                        if let Some(arr) = eo
                            .get("buttons")
                            .or_else(|| eo.get("ctas"))
                            .or_else(|| eo.get("items"))
                            .and_then(Value::as_array)
                        {
                            for b in arr {
                                push_action_button(b, &mut rich.blocks);
                            }
                        } else {
                            push_action_button(el, &mut rich.blocks);
                        }
                    }
                    _ => {
                        if eo.contains_key("key") && eo.contains_key("value") {
                            let rows = parse_kv_rows(std::slice::from_ref(el));
                            if !rows.is_empty() {
                                deduper.push(&mut rich.blocks, RichBlock::Table(rows));
                            }
                        } else if eo.contains_key("title")
                            || eo.contains_key("image_url")
                            || eo.contains_key("default_action")
                        {
                            push_oa_card_or_button(el, rich);
                        }
                    }
                }
            }
        }
    }
    for tkey in [
        "table",
        "tables",
        "rows",
        "fields",
        "kvList",
        "attributes",
        "details",
    ] {
        if let Some(arr) = obj.get(tkey).and_then(Value::as_array) {
            let rows = parse_kv_rows(arr);
            if !rows.is_empty() {
                deduper.push(&mut rich.blocks, RichBlock::Table(rows));
            } else {
                for sub in arr {
                    if let Some(sub_rows) = sub
                        .as_object()
                        .and_then(|so| {
                            so.get("rows")
                                .or_else(|| so.get("items"))
                                .or_else(|| so.get("content"))
                        })
                        .and_then(Value::as_array)
                    {
                        let r = parse_kv_rows(sub_rows);
                        if !r.is_empty() {
                            deduper.push(&mut rich.blocks, RichBlock::Table(r));
                        }
                    }
                }
            }
        }
    }
    for pkey in ["paragraphs", "notes"] {
        if let Some(arr) = obj.get(pkey).and_then(Value::as_array) {
            for item in arr {
                if let Some(txt) = localized_text(item).or_else(|| {
                    item.as_object()
                        .and_then(|o| o.get("content").or_else(|| o.get("text")))
                        .and_then(localized_text)
                }) {
                    for line in txt.split('\n') {
                        let inl = RichInline::from_text(line);
                        if !inl.is_empty() {
                            deduper.push(&mut rich.blocks, RichBlock::Paragraph(inl));
                        }
                    }
                }
            }
        }
    }
    for fkey in [
        "footer",
        "note",
        "bottomText",
        "bottom_text",
        "subText",
        "sub_text",
    ] {
        if let Some(txt) = obj.get(fkey).and_then(localized_text) {
            for line in txt.split('\n') {
                let inl = RichInline::from_text(line);
                if !inl.is_empty() {
                    deduper.push(&mut rich.blocks, RichBlock::Paragraph(inl));
                }
            }
        }
    }
    for bkey in ["buttons", "ctas"] {
        if let Some(btns) = obj.get(bkey).and_then(Value::as_array) {
            for b in btns {
                push_action_button(b, &mut rich.blocks);
            }
        }
    }
}

fn upgrade_https_url(raw: &str) -> Option<String> {
    let u = sanitize_url(raw)?;
    if let Some(rest) = u.strip_prefix("http://") {
        Some(format!("https://{rest}"))
    } else {
        Some(u)
    }
}

pub(crate) fn extract_greeting_ecard(
    root: &Value,
    params: &Value,
    msg_type: &str,
    action: &str,
    att_type: &str,
) -> Option<RichGreeting> {
    let actions = field_val(&[params, root], "actions").and_then(Value::as_array);
    let is_reminder_ecard = field(&[root], &["type"]).as_deref() == Some("8")
        || actions.is_some_and(|arr| {
            arr.iter().any(|a| {
                let aid = field(&[a], &["actionId", "actionType", "action"]).unwrap_or_default();
                let low = aid.to_ascii_lowercase();
                low.contains("reminder") || low.contains("calendar") || low.contains("todo")
            })
        });
    if is_reminder_ecard {
        return None;
    }
    let send_sticker_act = actions.and_then(|arr| {
        arr.iter().find(|a| {
            let aid = field(&[a], &["actionId", "action"]).unwrap_or_default();
            aid.eq_ignore_ascii_case("action.open.sendsticker")
        })
    });
    let href_raw =
        field(&[root, params], &["href", "background", "bg", "cover"]).unwrap_or_default();
    if href_raw.to_ascii_lowercase().contains("reminder_") {
        return None;
    }
    let looks_ecard_bg = href_raw.contains("ecard_")
        || href_raw.ends_with(".png")
        || href_raw.ends_with(".jpg")
        || href_raw.ends_with(".webp");
    let is_greeting = send_sticker_act.is_some()
        || (msg_type == "chat.ecard" && !is_reminder_ecard)
        || (action.eq_ignore_ascii_case("show.profile") && (att_type == "4" || looks_ecard_bg))
        || (att_type == "4" && (looks_ecard_bg || msg_type == "webchat"));
    if !is_greeting {
        return None;
    }
    let card_title = field(&[root, params], &["title", "heading", "notifyTxt"]).unwrap_or_default();
    let card_desc =
        field(&[root, params], &["description", "desc", "previewTxt"]).unwrap_or_default();
    let ecard_probe = format!("{card_title} {card_desc} {href_raw}");
    let is_birthday = text_looks_birthday(&ecard_probe);
    let is_new_friend = !is_birthday && text_looks_new_friend(&ecard_probe);
    let bg_url = upgrade_https_url(&href_raw).unwrap_or_default();
    let avatar_url = field(&[root, params], &["thumb", "avatar", "icon"])
        .and_then(|v| upgrade_https_url(&v))
        .unwrap_or_default();
    let mut action_label = if is_birthday {
        "Chọn một sticker dưới đây để gửi lời chúc".to_string()
    } else {
        "Gửi lời chào bằng Sticker".to_string()
    };
    let mut cat_id = 0i64;
    let mut sticker_id = 0i64;
    let mut sticker_type = 0i64;
    let mut stickers: Vec<(i64, i64, i64)> = Vec::new();
    if let Some(act) = send_sticker_act {
        if let Some(name) = field(&[act], &["name", "label", "text"]).filter(|s| !s.is_empty()) {
            action_label = collapse_ws(&name);
        }
        if let Some(data) = act.get("data") {
            let data_obj = match data {
                Value::Object(_) => Some(data.clone()),
                Value::String(s) => parse_jsonish(s),
                _ => None,
            };
            if let Some(d) = data_obj {
                cat_id = d.get("catId").and_then(|x| x.as_i64()).unwrap_or(0);
                sticker_id = d.get("id").and_then(|x| x.as_i64()).unwrap_or(0);
                sticker_type = d.get("type").and_then(|x| x.as_i64()).unwrap_or(0);
                if let Some(list) = d.get("stickerList").and_then(Value::as_array) {
                    for s in list {
                        if stickers.len() >= 32 {
                            break;
                        }
                        let sid = s.get("id").and_then(Value::as_i64).unwrap_or(0);
                        let scid = s.get("catId").and_then(Value::as_i64).unwrap_or(cat_id);
                        let stype = s.get("type").and_then(Value::as_i64).unwrap_or(7);
                        if sid > 0 && !stickers.iter().any(|(id, _, _)| *id == sid) {
                            stickers.push((sid, scid, stype));
                        }
                    }
                }
            }
        }
    }
    Some(RichGreeting {
        bg_url,
        avatar_url,
        friend_uid: String::new(),
        action_label,
        cat_id,
        sticker_id,
        sticker_type,
        stickers,
        is_new_friend,
        is_birthday,
    })
}

pub(crate) fn looks_datetime(t: &str) -> bool {
    let low = t.to_lowercase();
    (low.contains("lúc") || low.contains(" at "))
        && low.contains(':')
        && low.chars().any(|c| c.is_ascii_digit())
}

pub(crate) fn looks_month_header(t: &str) -> bool {
    let up = t.trim().to_uppercase();
    let mut words = up.split_whitespace();
    if words.next() == Some("THG") {
        return words
            .next()
            .is_some_and(|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_digit()));
    }
    false
}

pub(crate) fn looks_caps_button(t: &str) -> bool {
    let t = t.trim();
    let len = t.chars().count();
    (3..=24).contains(&len)
        && t.chars().any(|c| c.is_alphabetic())
        && t.chars().all(|c| c.is_uppercase() || !c.is_alphabetic())
}

pub(crate) fn looks_en_leftover(t: &str) -> bool {
    let low = t.trim().to_lowercase();
    for marker in [
        "created a reminder",
        "created a time reminder",
        "removed time reminder",
        "repeats daily",
        "repeats weekly",
        "repeats every",
        "open calendar",
        "reminder:",
        "you and ",
        "has become friends",
    ] {
        if low.contains(marker) {
            return true;
        }
    }
    const EN_DOW: [&str; 7] = [
        "monday",
        "tuesday",
        "wednesday",
        "thursday",
        "friday",
        "saturday",
        "sunday",
    ];
    EN_DOW.iter().any(|d| low.starts_with(d)) && low.contains(" at ")
}

pub(crate) fn looks_broken_new_friend_placeholder(s: &str) -> bool {
    let t = s.trim();
    t.is_empty()
        || t == "Bạn và ."
        || t == "Bạn và"
        || t.contains("Bạn và .")
        || t.ends_with("và .")
        || t == "đã trở thành bạn bè"
}
