//! Entry-point parser converting raw message JSON content into [`RichMessage`].

use std::collections::HashSet;

use serde_json::Value;
use zalo_domain::model::message::{
    RichBlock, RichCard, RichGreeting, RichInline, RichLink, RichMessage, RichOaInfo, RichSource,
    RichSpan,
};

use super::model::{
    MAX_RICH_BLOCKS, MAX_RICH_CARDS, MAX_RICH_LINKS, action_args, as_scalar, as_str, collapse_ws,
    decode_content, decode_zinstant_data_blob, extract_url_candidate, field, field_val, fill_spans,
    find_key_string, is_static_asset_url, localized_text, sanitize_tel_url, sanitize_url,
    sanitize_zinstant_url, text_looks_birthday, text_looks_new_friend,
};
use super::oa_greeting::{collect_oa_structured_elements, extract_greeting_ecard};
use super::zns_sections::{collect_zns_sections, push_oa_card_or_button};

/// Build [`RichMessage`] from raw `content` of `chat.webcontent(.v2)`,
/// `webchat` action-list, or OA link cards. Returns `None` when nothing meaningful
/// can be decoded.
pub fn rich_from_content(msg_type: &str, content: &str) -> Option<RichMessage> {
    let root = decode_content(content)?;
    let msg_type = msg_type.trim().to_lowercase();

    let params = field_val(&[&root], "params")
        .cloned()
        .unwrap_or(Value::Null);
    let zin_msg = field_val(&[&root, &params], "zinstantMsg")
        .cloned()
        .unwrap_or(Value::Null);
    let zin_data = field_val(&[&root, &params], "zinstantData")
        .cloned()
        .unwrap_or(Value::Null);
    let zin_unpacked = decode_zinstant_data_blob(&zin_data);
    let custom = field_val(&[&root, &params, &zin_msg, &zin_unpacked], "customMsg")
        .cloned()
        .unwrap_or(Value::Null);
    let item = field_val(&[&root, &params, &custom, &zin_unpacked], "item")
        .cloned()
        .unwrap_or(Value::Null);
    let bundle = field_val(
        &[&root, &params, &item, &zin_unpacked, &zin_data],
        "bundle_data",
    )
    .or_else(|| field_val(&[&root, &params, &zin_unpacked, &zin_data], "bundleData"))
    .cloned()
    .unwrap_or(Value::Null);
    let ext_info = field_val(&[&root, &params], "extInfo")
        .cloned()
        .unwrap_or(Value::Null);
    let remains = field_val(&[&root, &params], "remains")
        .cloned()
        .unwrap_or(Value::Null);
    let extra_val = field_val(&[&root, &params], "extra")
        .cloned()
        .unwrap_or(Value::Null);

    let action = field(&[&root], &["action"]).unwrap_or_default();
    let action_low = action.to_ascii_lowercase();
    let root_title_low = field(&[&root], &["title"])
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if action_low == "rtf"
        || action_low.contains("call")
        || root_title_low == "sendbubblemessage"
        || root_title_low == "sendgroupcallmessage"
    {
        return None;
    }
    let att_type = field(&[&root], &["attType"]).unwrap_or_default();
    let is_action_list =
        action.eq_ignore_ascii_case("msginfo.actionlist") || msg_type == "msginfo.actionlist";
    let is_webcontent = matches!(
        msg_type.as_str(),
        "chat.webcontent"
            | "chat.webcontent.v2"
            | "webchat"
            | "chat.list.action"
            | "chat.list"
            | "chat.ecard"
            | "chat.zinstant"
            | "chat.zns"
            | "chat.template"
            | "chat.transaction"
            | "15"
            | "24"
            | "52"
            | "53"
            | "61"
    ) || msg_type.starts_with("chat.list.")
        || msg_type.starts_with("chat.oa")
        || msg_type.starts_with("oa.");

    let mut rich = RichMessage::default();

    if let Some(greeting) = extract_greeting_ecard(&root, &params, &msg_type, &action, &att_type) {
        rich.title = collapse_ws(
            &field(&[&root, &params], &["title", "heading", "notifyTxt"]).unwrap_or_default(),
        );
        rich.subtitle = collapse_ws(
            &field(&[&root, &params], &["description", "desc", "previewTxt"]).unwrap_or_default(),
        );
        rich.greeting = Some(greeting);
        rich.source = RichSource::OAWebcontent;
        return Some(rich);
    }

    let text_layers: [&Value; 4] = [&custom, &params, &zin_msg, &bundle];
    let mut filled: Option<Vec<RichSpan>> = None;
    for layer in text_layers {
        let Some(msg) = field_val(&[layer], "msg") else {
            continue;
        };
        let template = localized_text(msg);
        let Some(template) = template.filter(|t| !t.trim().is_empty()) else {
            continue;
        };
        let mut args = action_args(layer);
        if args.is_empty() {
            for l2 in [&params, &bundle, &zin_msg, &root] {
                args = action_args(l2);
                if !args.is_empty() {
                    break;
                }
            }
        }
        let spans = fill_spans(&template, &args);
        if !spans.is_empty() {
            filled = Some(spans);
            break;
        }
    }
    if let Some(spans) = filled {
        rich.blocks.push(RichBlock::Paragraph(RichInline(spans)));
    }
    if rich.blocks.is_empty()
        && let Some(t) = field(&[&custom], &["content", "text"]).filter(|_| !is_action_list)
    {
        let inline = RichInline::from_text(t);
        if !inline.is_empty() {
            rich.blocks.push(RichBlock::Paragraph(inline));
        }
    }

    if !is_action_list {
        let title_layers: [&Value; 6] = [&root, &bundle, &item, &zin_msg, &custom, &params];
        rich.title = collapse_ws(&field(&title_layers, &["title", "heading"]).unwrap_or_default());
        rich.subtitle =
            collapse_ws(&field(&title_layers, &["description", "desc"]).unwrap_or_default());
    }

    let banner_layers: [&Value; 5] = [&bundle, &item, &root, &params, &zin_data];
    rich.banner = [
        "bannerUrl",
        "banner",
        "coverUrl",
        "cover",
        "background",
        "bg",
        "imageUrl",
        "image",
        "thumb",
    ]
    .iter()
    .find_map(|k| {
        field(&banner_layers, &[*k])
            .and_then(|v| sanitize_url(&v))
            .filter(|u| !u.to_ascii_lowercase().contains("reminder_"))
    })
    .unwrap_or_default();
    rich.banner_dark = find_key_string(
        &bundle,
        &["bannerDarkUrl", "darkBannerUrl", "bannerUrlDark"],
        0,
    )
    .and_then(|v| sanitize_url(&v));

    let pc_item = field_val(&[&root, &params, &custom, &zin_unpacked], "pcItem")
        .cloned()
        .unwrap_or(Value::Null);
    rich.data_url = find_key_string(
        &pc_item,
        &["data_url", "dataUrl", "zinstantUrl", "htmlUrl"],
        0,
    )
    .or_else(|| {
        find_key_string(
            &zin_unpacked,
            &["data_url", "dataUrl", "zinstantUrl", "htmlUrl"],
            0,
        )
    })
    .or_else(|| find_key_string(&root, &["data_url", "dataUrl", "zinstantUrl", "htmlUrl"], 0))
    .and_then(|u| sanitize_zinstant_url(&u))
    .unwrap_or_default();
    let zinstant_id = field(
        &[&pc_item, &item, &zin_unpacked, &root, &params],
        &["zinstantdata_id", "zinstantDataId"],
    )
    .unwrap_or_default();
    let template_id = find_key_string(&root, &["templateId", "template_id"], 0)
        .or_else(|| find_key_string(&zin_unpacked, &["templateId", "template_id"], 0))
        .or_else(|| field(&[&zin_data, &bundle], &["templateId", "template_id"]))
        .or_else(|| {
            zinstant_id
                .strip_prefix("templateId=")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_default();
    let bundle_friend_uid = field(&[&bundle], &["friend_uid", "friendUid"]).unwrap_or_default();

    let is_greeting_zinstant =
        !bundle_friend_uid.is_empty() || zinstant_id.contains("16321") || template_id == "16321";
    if is_greeting_zinstant {
        if rich.title.is_empty()
            && let Some(first_txt) = rich.blocks.iter().find_map(|b| match b {
                RichBlock::Paragraph(i) | RichBlock::Heading(i) => {
                    let s = i.plain().trim().to_string();
                    (!s.is_empty()).then_some(s)
                }
                _ => None,
            })
        {
            rich.title = first_txt;
        }
        let probe = format!(
            "{} {} {} {}",
            rich.title, rich.subtitle, zinstant_id, template_id
        );
        let bday = text_looks_birthday(&probe);
        let new_fr = !bday
            && (zinstant_id.contains("16321")
                || template_id == "16321"
                || text_looks_new_friend(&probe)
                || rich.title.is_empty());
        rich.blocks.clear();
        rich.greeting = Some(RichGreeting {
            bg_url: String::new(),
            avatar_url: String::new(),
            friend_uid: bundle_friend_uid,
            action_label: if bday {
                "Chọn một sticker dưới đây để gửi lời chúc".to_string()
            } else {
                "Chọn một sticker dưới đây để gửi lời chào".to_string()
            },
            cat_id: 0,
            sticker_id: 0,
            sticker_type: 7,
            stickers: Vec::new(),
            is_new_friend: new_fr,
            is_birthday: bday,
        });
        rich.source = if !rich.data_url.is_empty() {
            RichSource::ZinstantLocal
        } else {
            RichSource::OAWebcontent
        };
        return Some(rich);
    }

    let mut oa = RichOaInfo {
        broadcast_id: field(&[&bundle, &root, &params], &["broadcastId", "broadcast_id"])
            .unwrap_or_default(),
        icons: Vec::new(),
        show_reaction: false,
        template_kind: field(&[&bundle], &["type"]).unwrap_or_default(),
        template_id: template_id.clone(),
    };
    if let Some(v) = field_val(&[&bundle, &root], "showReaction")
        .or_else(|| field_val(&[&bundle, &root], "show_reaction"))
    {
        oa.show_reaction = match v {
            Value::Bool(b) => *b,
            Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
            Value::String(s) => matches!(s.trim(), "1" | "true"),
            _ => false,
        };
    }
    if let Some(icons) = field_val(&[&bundle], "icons").and_then(Value::as_array) {
        for icon in icons {
            let url = match icon {
                Value::String(s) => sanitize_url(s),
                Value::Object(o) => ["icon", "url", "href", "value"]
                    .iter()
                    .find_map(|k| as_str(o.get(*k)).and_then(sanitize_url)),
                _ => None,
            };
            if let Some(url) = url
                && !oa.icons.contains(&url)
            {
                oa.icons.push(url);
            }
        }
    }
    if let Some(icon) = field(&[&custom], &["iconUrl", "icon"]).and_then(|v| sanitize_url(&v))
        && !oa.icons.contains(&icon)
    {
        oa.icons.push(icon);
    }
    if let Some(icon) = field(
        &[&bundle, &root, &params],
        &["icon", "iconUrl", "oaAvatar", "oa_avatar", "senderAvatar"],
    )
    .and_then(|v| sanitize_url(&v))
        && !oa.icons.contains(&icon)
    {
        oa.icons.push(icon);
    }
    if !oa.broadcast_id.is_empty()
        || !oa.icons.is_empty()
        || oa.show_reaction
        || !oa.template_kind.is_empty()
        || !oa.template_id.is_empty()
    {
        rich.oa = Some(oa);
    }

    let mut parsed_zns_sections = false;
    if !is_action_list {
        let zns_sections = field_val(&[&bundle, &zin_unpacked, &params, &root], "sections")
            .and_then(Value::as_array)
            .filter(|arr| {
                arr.iter().any(|item| {
                    item.as_object().is_some_and(|m| {
                        m.contains_key("logo")
                            || m.contains_key("slider")
                            || m.contains_key("banner")
                            || m.contains_key("header")
                            || m.contains_key("body")
                            || m.contains_key("footer")
                            || m.contains_key("buttons")
                            || m.contains_key("p")
                            || m.contains_key("p_effect")
                            || m.contains_key("table")
                            || m.contains_key("cta")
                            || m.contains_key("otp")
                            || m.contains_key("rating")
                    })
                })
            });
        if let Some(secs) = zns_sections {
            let mut zns_rich = RichMessage::default();
            collect_zns_sections(secs, &mut zns_rich);
            if !zns_rich.title.is_empty()
                || !zns_rich.logo.is_empty()
                || !zns_rich.banner.is_empty()
                || !zns_rich.blocks.is_empty()
            {
                parsed_zns_sections = true;
                rich.blocks = zns_rich.blocks;
                if !zns_rich.title.is_empty() {
                    rich.title = zns_rich.title;
                }
                if !zns_rich.logo.is_empty() {
                    rich.logo = zns_rich.logo;
                }
                if zns_rich.logo_dark.is_some() {
                    rich.logo_dark = zns_rich.logo_dark;
                }
                if !zns_rich.banner.is_empty() {
                    rich.banner = zns_rich.banner;
                }
                if zns_rich.banner_dark.is_some() {
                    rich.banner_dark = zns_rich.banner_dark;
                }
                let mut seen_links: HashSet<String> =
                    rich.links.iter().map(|x| x.url.clone()).collect();
                for l in zns_rich.links {
                    if rich.links.len() >= MAX_RICH_LINKS {
                        break;
                    }
                    if seen_links.insert(l.url.clone()) {
                        rich.links.push(l);
                    }
                }
                rich.data_url.clear();
            }
        }
    }

    if !is_action_list && !parsed_zns_sections {
        for layer in [
            &params,
            &bundle,
            &zin_unpacked,
            &item,
            &custom,
            &zin_msg,
            &zin_data,
            &ext_info,
            &remains,
            &extra_val,
            &root,
        ] {
            collect_oa_structured_elements(layer, &mut rich);
        }
    }

    for key in [
        "actions",
        "actionList",
        "actionlist",
        "buttons",
        "ctas",
        "suggestedActions",
        "cta",
    ] {
        for layer in [
            &params,
            &bundle,
            &zin_unpacked,
            &item,
            &custom,
            &zin_msg,
            &zin_data,
            &ext_info,
            &remains,
            &extra_val,
            &root,
        ] {
            match field_val(&[layer], key) {
                Some(Value::Array(arr)) => {
                    for entry in arr {
                        push_action_button(entry, &mut rich.blocks);
                    }
                }
                Some(v @ (Value::Object(_) | Value::String(_))) => {
                    push_action_button(v, &mut rich.blocks);
                }
                _ => {}
            }
        }
    }

    let href = ["href", "url", "link", "targetUrl", "clickData"]
        .iter()
        .find_map(|k| {
            field_val(&[&root, &item, &bundle, &params, &zin_msg], k)
                .and_then(|v| extract_url_candidate(Some(v)))
        });
    let thumb = ["thumb", "image", "imageUrl"].iter().find_map(|k| {
        field(&[&root, &item, &bundle, &params], &[*k]).and_then(|v| sanitize_url(&v))
    });
    if !is_action_list && let Some(url) = href {
        if !rich.title.is_empty() || !rich.subtitle.is_empty() || thumb.is_some() {
            if rich.cards.len() < MAX_RICH_CARDS {
                rich.cards.push(RichCard {
                    title: rich.title.clone(),
                    description: rich.subtitle.clone(),
                    url,
                    image: thumb.unwrap_or_default(),
                });
            }
        } else if rich.links.len() < MAX_RICH_LINKS {
            rich.links.push(RichLink {
                label: url.clone(),
                url,
            });
        }
    }
    if let Some(arr) = field_val(&[&params, &bundle, &root], "items").and_then(Value::as_array) {
        for it in arr {
            push_oa_card_or_button(it, &mut rich);
        }
    }

    if !is_action_list
        && let Some(arr) = field_val(&[&root, &params], "attaches").and_then(Value::as_array)
    {
        for (idx, att) in arr.iter().enumerate() {
            if let Some(att_params) = att.get("params") {
                collect_oa_structured_elements(att_params, &mut rich);
            }
            for sub_key in ["extInfo", "remains", "extra", "zinstantData", "zinstantMsg"] {
                if let Some(sub_v) = att.get(sub_key) {
                    collect_oa_structured_elements(sub_v, &mut rich);
                }
            }
            if idx == 0 {
                if let Some(btns) = att.get("buttons").and_then(Value::as_array) {
                    for b in btns {
                        push_action_button(b, &mut rich.blocks);
                    }
                }
                continue;
            }
            push_oa_card_or_button(att, &mut rich);
        }
    }

    let has_text = !rich.blocks.is_empty() || !rich.title.is_empty() || !rich.subtitle.is_empty();
    let has_structured_bundle = !zin_unpacked.is_null()
        && rich
            .blocks
            .iter()
            .any(|b| matches!(b, RichBlock::Table(_) | RichBlock::Button { .. }));
    if has_structured_bundle {
        rich.data_url.clear();
    }

    if !has_text
        && rich.cards.is_empty()
        && rich.links.is_empty()
        && rich.banner.is_empty()
        && rich.oa.is_none()
        && rich.data_url.is_empty()
    {
        return None;
    }
    if !is_action_list && !rich.data_url.is_empty() && rich.title.is_empty() && !has_text {
        rich.title = "Thẻ Zalo".to_string();
    }
    if is_action_list {
        rich.source = RichSource::ActionText;
    } else if !rich.data_url.is_empty() || !template_id.is_empty() {
        rich.source = RichSource::ZinstantLocal;
    } else if is_webcontent {
        rich.source = RichSource::OAWebcontent;
    } else if !rich.links.is_empty() || !rich.cards.is_empty() {
        rich.source = RichSource::WebLink;
    } else {
        rich.source = RichSource::OAWebcontent;
    }
    Some(rich)
}

pub(crate) fn push_action_button(entry: &Value, blocks: &mut Vec<RichBlock>) {
    if blocks.len() >= MAX_RICH_BLOCKS {
        return;
    }
    let obj = match entry {
        Value::Object(o) => o,
        Value::String(s) => {
            if let Some(url) = sanitize_url(s).filter(|u| !is_static_asset_url(u)) {
                blocks.push(RichBlock::Button {
                    label: url.clone(),
                    url,
                    action: String::new(),
                    payload: String::new(),
                });
            }
            return;
        }
        _ => return,
    };
    let label = ["actionLabel", "label", "text", "name", "title", "caption"]
        .iter()
        .find_map(|k| as_str(obj.get(*k)))
        .map(str::to_string)
        .or_else(|| {
            ["actionLabelv2", "actionLabelV2", "labelV2"]
                .iter()
                .find_map(|k| obj.get(*k).and_then(localized_text))
        })
        .unwrap_or_default();
    let url = [
        "url",
        "href",
        "link",
        "targetUrl",
        "dataUrl",
        "data-click-data",
        "dataClickData",
        "clickData",
        "payload",
        "default_action",
        "data",
        "content",
    ]
    .iter()
    .find_map(|k| extract_url_candidate(obj.get(*k)).filter(|u| !is_static_asset_url(u)))
    .or_else(|| {
        [
            "phone_code",
            "phone_number",
            "phoneNumber",
            "phone",
            "tel",
            "hotline",
        ]
        .iter()
        .find_map(|k| as_scalar(obj.get(*k)).and_then(|s| sanitize_tel_url(&s)))
    })
    .unwrap_or_default();
    let action = [
        "action",
        "actionId",
        "actionType",
        "type",
        "cmd",
        "data-click-action",
        "dataClickAction",
    ]
    .iter()
    .find_map(|k| as_str(obj.get(*k)))
    .unwrap_or("")
    .to_string();
    if label.is_empty() && url.is_empty() && action.is_empty() {
        return;
    }
    let label = if label.is_empty() {
        if url.is_empty() {
            let low = action.to_ascii_lowercase();
            if low.contains("reminder") || low.contains("calendar") {
                "Xem nhắc hẹn".to_string()
            } else if low.contains("grouptopic") {
                "Xem".to_string()
            } else {
                action.clone()
            }
        } else {
            url.clone()
        }
    } else {
        collapse_ws(&label)
    };
    if blocks.iter().any(|b| {
        matches!(
            b,
            RichBlock::Button {
                label: l,
                url: u,
                action: a,
                payload: p,
            } if *l == label && *u == url && *a == action && p.is_empty()
        )
    }) {
        return;
    }
    blocks.push(RichBlock::Button {
        label,
        url,
        action,
        payload: String::new(),
    });
}
