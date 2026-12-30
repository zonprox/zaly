//! Deep JSON unwrapping, URL sanitization, template span filling, and greeting keyword probes.

use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value};
use zalo_domain::model::message::{RichBlock, RichSpan};

use super::html_dom::decode_entities;

/// Returns `true` if text matches birthday greeting card indicators.
pub fn text_looks_birthday(s: &str) -> bool {
    let low = s.to_lowercase();
    low.contains("sinh nhật")
        || low.contains("sinh nhat")
        || low.contains("birthday")
        || low.contains("hpbd")
        || low.contains("snvv")
        || low.contains("tuổi mới")
        || low.contains("tuoi moi")
        || low.contains("ecard_bd")
        || low.contains("ecard_sn")
        || low.contains("target=birthday")
}

/// Returns `true` if text matches new-friend greeting card indicators.
pub fn text_looks_new_friend(s: &str) -> bool {
    let low = s.to_lowercase();
    low.contains("kết bạn")
        || low.contains("ket ban")
        || low.contains("trở thành bạn")
        || low.contains("tro thanh ban")
        || low.contains("là bạn bè")
        || low.contains("la ban be")
        || low.contains(" là bạn của nhau")
        || low.contains("become friends")
        || low.contains("now friends")
        || low.contains("is now your friend")
        || low.contains("đang sử dụng zalo")
        || low.contains("target=new_friend")
        || low.contains("16321")
}

pub(crate) fn looks_like_json(s: &str) -> bool {
    let t = s.trim();
    ((t.starts_with('{') && t.ends_with('}')) || (t.starts_with('[') && t.ends_with(']')))
        && t.len() > 1
}

pub(crate) fn starts_like_json(s: &str) -> bool {
    let t = s.trim();
    looks_like_json(t) || (t.starts_with('"') && t.len() > 1)
}

/// Unwrap nested JSON strings at root (up to 4 layers) for double-escaped OA payloads.
pub(crate) fn parse_jsonish(raw: &str) -> Option<Value> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut value: Value = serde_json::from_str(trimmed).ok()?;
    for _ in 0..4 {
        let next = match &value {
            Value::String(s) if starts_like_json(s) => serde_json::from_str::<Value>(s.trim()).ok(),
            _ => None,
        };
        match next {
            Some(v) => value = v,
            None => break,
        }
    }
    Some(value)
}

/// Recursively unwrap nested JSON string values across the tree (bounded depth).
pub(crate) fn deep_decode(value: &Value) -> Value {
    deep_decode_at(value, 0)
}

fn deep_decode_at(value: &Value, depth: usize) -> Value {
    if depth > 6 {
        return value.clone();
    }
    match value {
        Value::String(s) => {
            let mut current = s.trim().to_string();
            let mut parsed: Option<Value> = None;
            for _ in 0..4 {
                if !starts_like_json(&current) {
                    break;
                }
                match serde_json::from_str::<Value>(&current) {
                    Ok(Value::String(inner)) => current = inner.trim().to_string(),
                    Ok(next) => {
                        parsed = Some(next);
                        break;
                    }
                    Err(_) => break,
                }
            }
            match parsed {
                Some(v) => deep_decode_at(&v, depth + 1),
                None => Value::String(s.clone()),
            }
        }
        Value::Object(m) => {
            let mut out = Map::with_capacity(m.len());
            for (k, v) in m {
                out.insert(k.clone(), deep_decode_at(v, depth + 1));
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(|v| deep_decode_at(v, depth + 1)).collect()),
        other => other.clone(),
    }
}

/// Parse raw `content` (JSON/escaped string) and deep-decode it.
/// Supports both Object and Array roots (`chat.list.action` as `[header, item1, item2...]`).
pub(crate) fn decode_content(content: &str) -> Option<Value> {
    let root = parse_jsonish(content)?;
    let root = deep_decode(&root);
    match root {
        Value::Object(mut map) => {
            if map.get("attaches").is_none() && map.get("title").is_none() {
                match map.get("text").cloned() {
                    Some(Value::Array(items)) if !items.is_empty() => {
                        if let Some(first) = items.first().and_then(Value::as_object) {
                            for (k, v) in first {
                                map.entry(k.clone()).or_insert_with(|| v.clone());
                            }
                        }
                        map.insert("attaches".to_string(), Value::Array(items));
                    }
                    Some(Value::Object(inner)) if !inner.is_empty() => {
                        for (k, v) in inner {
                            map.entry(k).or_insert(v);
                        }
                    }
                    _ => {}
                }
            }
            Some(Value::Object(map))
        }
        Value::Array(items) if !items.is_empty() => {
            let mut map = items
                .first()
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            map.insert("attaches".to_string(), Value::Array(items));
            Some(Value::Object(map))
        }
        _ => None,
    }
}

const MAX_ZINSTANT_DATA_BLOB_BYTES: usize = 2 * 1024 * 1024;
const MAX_ZINSTANT_DATA_B64_LEN: usize = 4 * 1024 * 1024;

/// Decode `zinstantData.data` (`base64(gzip/zlib(JSON))`) for `chat.webcontent.v2`.
pub(crate) fn decode_zinstant_data_blob(zin_data: &Value) -> Value {
    let raw_str = match zin_data {
        Value::Object(m) => m.get("data").and_then(Value::as_str),
        Value::String(s) => Some(s.as_str()),
        _ => None,
    };
    let Some(s) = raw_str
        .map(str::trim)
        .filter(|s| s.len() >= 12 && s.len() <= MAX_ZINSTANT_DATA_B64_LEN)
    else {
        return Value::Null;
    };
    use base64::Engine as _;
    let Ok(bytes) = base64::engine::general_purpose::STANDARD
        .decode(s)
        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(s))
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(s))
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(s))
    else {
        return Value::Null;
    };
    let unpacked: Vec<u8> = if bytes.len() >= 2 && bytes[0] == 0x1f && bytes[1] == 0x8b {
        use std::io::Read as _;
        let mut out = Vec::new();
        if flate2::read::GzDecoder::new(bytes.as_slice())
            .take((MAX_ZINSTANT_DATA_BLOB_BYTES + 1) as u64)
            .read_to_end(&mut out)
            .is_ok()
            && out.len() <= MAX_ZINSTANT_DATA_BLOB_BYTES
        {
            out
        } else {
            return Value::Null;
        }
    } else if bytes.len() >= 2 && bytes[0] == 0x78 && matches!(bytes[1], 0x01 | 0x9c | 0xda) {
        use std::io::Read as _;
        let mut out = Vec::new();
        if flate2::read::ZlibDecoder::new(bytes.as_slice())
            .take((MAX_ZINSTANT_DATA_BLOB_BYTES + 1) as u64)
            .read_to_end(&mut out)
            .is_ok()
            && out.len() <= MAX_ZINSTANT_DATA_BLOB_BYTES
        {
            out
        } else {
            return Value::Null;
        }
    } else if bytes.len() <= MAX_ZINSTANT_DATA_BLOB_BYTES {
        bytes
    } else {
        return Value::Null;
    };
    serde_json::from_slice::<Value>(&unpacked)
        .ok()
        .map(|v| deep_decode(&v))
        .unwrap_or(Value::Null)
}

fn is_null_placeholder(s: &str) -> bool {
    s.eq_ignore_ascii_case("null") || s.eq_ignore_ascii_case("undefined")
}

pub(crate) fn as_str(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !is_null_placeholder(s))
}

pub(crate) fn as_scalar(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => {
            let t = s.trim();
            (!t.is_empty() && !is_null_placeholder(t)).then(|| t.to_string())
        }
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

pub(crate) fn field(layers: &[&Value], keys: &[&str]) -> Option<String> {
    for layer in layers {
        let Some(obj) = layer.as_object() else {
            continue;
        };
        for key in keys {
            if let Some(s) = as_scalar(obj.get(*key)) {
                return Some(s);
            }
        }
    }
    None
}

pub(crate) fn field_val<'a>(layers: &[&'a Value], key: &str) -> Option<&'a Value> {
    layers
        .iter()
        .filter_map(|l| l.as_object())
        .find_map(|o| o.get(key))
        .filter(|v| !v.is_null())
}

pub(crate) fn find_key_string(value: &Value, keys: &[&str], depth: usize) -> Option<String> {
    if depth > 6 {
        return None;
    }
    match value {
        Value::Object(m) => {
            for key in keys {
                if let Some(s) = as_str(m.get(*key)) {
                    return Some(s.to_string());
                }
            }
            m.values().find_map(|v| find_key_string(v, keys, depth + 1))
        }
        Value::Array(a) => a.iter().find_map(|v| find_key_string(v, keys, depth + 1)),
        _ => None,
    }
}

/// Detect static asset URLs (`.js`, `.css`, ZInstant scripts) that are not user navigation targets.
pub fn is_static_asset_url(raw: &str) -> bool {
    let low = raw.trim().to_ascii_lowercase();
    let no_q = low.split('?').next().unwrap_or(&low);
    no_q.ends_with(".js")
        || no_q.ends_with(".mjs")
        || no_q.ends_with(".css")
        || no_q.ends_with(".map")
        || no_q.contains("/static/js/")
        || no_q.contains("/static/css/")
        || no_q.contains("zinstant.zadn.vn/static/")
}

/// Keep only valid `http://` and `https://` URLs; reject all other schemes.
pub fn sanitize_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        return None;
    }
    let parsed = url::Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    if parsed.host_str().unwrap_or("").is_empty() {
        return None;
    }
    Some(String::from(parsed))
}

/// Returns `true` when `host` belongs to a trusted Zalo or ZInstant HTTPS domain.
pub fn is_trusted_zinstant_host(host: &str) -> bool {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    matches!(
        h.as_str(),
        "zalo.me" | "zdn.vn" | "zadn.vn" | "zaloapp.com" | "zalo.ai"
    ) || h.ends_with(".zalo.me")
        || h.ends_with(".zdn.vn")
        || h.ends_with(".zadn.vn")
        || h.ends_with(".zaloapp.com")
        || h.ends_with(".zalo.ai")
}

/// Keep only `https://` URLs targeting trusted Zalo/ZInstant hosts without userinfo.
pub fn sanitize_zinstant_url(raw: &str) -> Option<String> {
    let clean = sanitize_url(raw)?;
    let parsed = url::Url::parse(&clean).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    if parsed.port().is_some_and(|p| p != 443) {
        return None;
    }
    let host = parsed.host_str()?;
    if !is_trusted_zinstant_host(host) {
        return None;
    }
    Some(clean)
}

/// Normalize phone number into a safe `tel:<digits>` URI for `oa.open.phone` buttons.
pub fn sanitize_tel_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let body = trimmed
        .strip_prefix("tel:")
        .or_else(|| trimmed.strip_prefix("TEL:"))
        .unwrap_or(trimmed)
        .trim();
    let cleaned: String = body
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '+')
        .collect();
    if cleaned.chars().filter(|c| c.is_ascii_digit()).count() < 4 {
        return None;
    }
    Some(format!("tel:{cleaned}"))
}

pub(crate) fn click_data_url(raw: &str) -> Option<String> {
    if starts_like_json(raw) {
        let v = deep_decode(&Value::String(raw.to_string()));
        if let Some(u) = find_key_string(&v, &["url", "href", "link", "targetUrl", "dataUrl"], 0)
            && let Some(s) = sanitize_url(&u)
        {
            return Some(s);
        }
        if let Some(ph) = find_key_string(&v, &["phone_code", "phone", "phoneNumber", "tel"], 0)
            && let Some(tel) = sanitize_tel_url(&ph)
        {
            return Some(tel);
        }
    }
    if raw.trim().to_ascii_lowercase().starts_with("tel:") {
        return sanitize_tel_url(raw);
    }
    sanitize_url(raw)
}

pub(crate) fn extract_url_candidate(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) => click_data_url(s),
        Value::Object(_) => {
            if let Some(u) =
                find_key_string(v?, &["url", "href", "link", "targetUrl", "dataUrl"], 0)
                    .and_then(|s| sanitize_url(&s))
            {
                return Some(u);
            }
            find_key_string(v?, &["phone_code", "phone", "phoneNumber", "tel"], 0)
                .and_then(|s| sanitize_tel_url(&s))
        }
        _ => None,
    }
}

/// Template argument with optional highlight emphasis (`highLightsV2`).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct RichArg {
    pub text: String,
    pub bold: bool,
}

pub(crate) fn localized_text(value: &Value) -> Option<String> {
    if let Value::String(s) = value {
        let t = s.trim();
        if !t.is_empty() && !starts_like_json(t) {
            return Some(t.to_string());
        }
    }
    let obj = value.as_object()?;
    for key in ["vi", "en", "my"] {
        if let Some(s) = as_str(obj.get(key)) {
            return Some(s.to_string());
        }
    }
    None
}

fn push_arg(out: &mut Vec<RichArg>, value: &Value) {
    match value {
        Value::String(s) => out.push(RichArg {
            text: s.trim().to_string(),
            bold: false,
        }),
        Value::Number(n) => out.push(RichArg {
            text: n.to_string(),
            bold: false,
        }),
        Value::Object(o) => {
            let dpn = as_str(o.get("dpn"));
            let text = dpn
                .or_else(|| as_str(o.get("value")))
                .or_else(|| as_str(o.get("text")))
                .or_else(|| as_str(o.get("name")))
                .unwrap_or("")
                .to_string();
            out.push(RichArg {
                text,
                bold: dpn.is_some(),
            });
        }
        _ => out.push(RichArg::default()),
    }
}

pub(crate) fn action_args(params: &Value) -> Vec<RichArg> {
    let mut args = Vec::new();
    if let Some(arr) = field_val(&[params], "highLightsV2").and_then(Value::as_array) {
        for item in arr {
            push_arg(&mut args, item);
        }
    }
    if args.iter().all(|a| a.text.trim().is_empty()) {
        args.clear();
        for key in ["args", "values"] {
            if let Some(arr) = field_val(&[params], key).and_then(Value::as_array) {
                for item in arr {
                    push_arg(&mut args, item);
                }
            }
            if !args.is_empty() {
                break;
            }
        }
    }
    args
}

const MAX_FILL_SPANS_BYTES: usize = 64 * 1024;
const MAX_FILL_SPANS_SUBS: usize = 256;
const MAX_FILL_SPANS_COUNT: usize = 512;

fn truncate_str_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Replace `%1$s` and `$1$s` placeholders; drop missing slots and keep highlighted args bold.
pub fn fill_spans(template: &str, args: &[RichArg]) -> Vec<RichSpan> {
    fn push_literal(spans: &mut Vec<RichSpan>, raw: &mut String, total_bytes: &mut usize) -> bool {
        let mut text = std::mem::take(raw);
        text = squash_ws(&text);
        if text.trim().is_empty() {
            return true;
        }
        if let Some(last) = spans.last()
            && !last.bold
            && last.href.is_none()
            && last.text.ends_with(' ')
        {
            let trimmed_start = text.trim_start_matches(' ');
            if trimmed_start.len() != text.len() {
                text = trimmed_start.to_string();
            }
            if text.trim().is_empty() {
                return true;
            }
        }
        let rem = MAX_FILL_SPANS_BYTES.saturating_sub(*total_bytes);
        if rem == 0 || spans.len() >= MAX_FILL_SPANS_COUNT {
            return false;
        }
        if text.len() > rem {
            text = truncate_str_bytes(&text, rem).to_string();
        }
        if text.is_empty() {
            return false;
        }
        *total_bytes += text.len();
        spans.push(RichSpan {
            text,
            bold: false,
            italic: false,
            href: None,
        });
        *total_bytes < MAX_FILL_SPANS_BYTES && spans.len() < MAX_FILL_SPANS_COUNT
    }

    let bytes = template.as_bytes();
    let mut spans: Vec<RichSpan> = Vec::new();
    let mut literal = String::new();
    let mut collapsed_cache: HashMap<usize, String> = HashMap::new();
    let mut total_bytes = 0usize;
    let mut subs = 0usize;
    let mut i = 0usize;
    while i < bytes.len()
        && total_bytes + literal.len() < MAX_FILL_SPANS_BYTES
        && spans.len() < MAX_FILL_SPANS_COUNT
    {
        if bytes[i] == b'%' || bytes[i] == b'$' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1
                && j < bytes.len()
                && bytes[j] == b'$'
                && j + 1 < bytes.len()
                && bytes[j + 1] == b's'
            {
                if subs >= MAX_FILL_SPANS_SUBS {
                    break;
                }
                subs += 1;
                let n: usize = template[i + 1..j].parse().unwrap_or(0);
                if n >= 1 {
                    if !push_literal(&mut spans, &mut literal, &mut total_bytes) {
                        break;
                    }
                    let idx = n - 1;
                    if let Some(arg) = args.get(idx)
                        && !arg.text.trim().is_empty()
                    {
                        let collapsed = collapsed_cache
                            .entry(idx)
                            .or_insert_with(|| collapse_ws(&arg.text));
                        let rem = MAX_FILL_SPANS_BYTES.saturating_sub(total_bytes);
                        if rem == 0 || spans.len() >= MAX_FILL_SPANS_COUNT {
                            break;
                        }
                        let clipped = truncate_str_bytes(collapsed, rem);
                        if !clipped.is_empty() {
                            total_bytes += clipped.len();
                            spans.push(RichSpan {
                                text: clipped.to_string(),
                                bold: arg.bold,
                                italic: false,
                                href: None,
                            });
                        }
                    }
                }
                i = j + 2;
                continue;
            }
        }
        let ch = template[i..].chars().next().expect("valid utf-8 boundary");
        literal.push(ch);
        i += ch.len_utf8();
    }
    let _ = push_literal(&mut spans, &mut literal, &mut total_bytes);
    spans
}

pub(crate) fn squash_ws(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            pending = true;
            continue;
        }
        if pending {
            out.push(' ');
        }
        pending = false;
        out.push(ch);
    }
    if pending {
        out.push(' ');
    }
    out
}

pub(crate) fn collapse_ws(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut pending = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !out.is_empty() {
                pending = true;
            }
            continue;
        }
        if pending {
            out.push(' ');
        }
        pending = false;
        out.push(ch);
    }
    out
}

pub(crate) const MAX_RICH_BLOCKS: usize = 128;
pub(crate) const MAX_RICH_LINKS: usize = 64;
pub(crate) const MAX_RICH_CARDS: usize = 64;

#[derive(Hash, PartialEq, Eq)]
enum BlockKey {
    Button(String, String, String, String),
    Image(String),
    Paragraph(String),
    Heading(String),
    Table(Vec<(String, String)>),
}

fn block_key(block: &RichBlock) -> Option<BlockKey> {
    match block {
        RichBlock::Button {
            label,
            url,
            action,
            payload,
        } => Some(BlockKey::Button(
            label.clone(),
            url.clone(),
            action.clone(),
            payload.clone(),
        )),
        RichBlock::Image { url, .. } => Some(BlockKey::Image(url.clone())),
        RichBlock::Paragraph(inline) => Some(BlockKey::Paragraph(inline.plain())),
        RichBlock::Heading(inline) => Some(BlockKey::Heading(inline.plain())),
        RichBlock::Table(rows) => Some(BlockKey::Table(rows.clone())),
        _ => None,
    }
}

/// O(1) deduplicating collector for `RichBlock` lists bounded by `MAX_RICH_BLOCKS`.
#[derive(Default)]
pub(crate) struct BlockDeduper {
    seen: HashSet<BlockKey>,
}

impl BlockDeduper {
    pub(crate) fn from_existing(list: &[RichBlock]) -> Self {
        let mut seen = HashSet::with_capacity(list.len());
        for b in list {
            if let Some(k) = block_key(b) {
                seen.insert(k);
            }
        }
        Self { seen }
    }

    pub(crate) fn push(&mut self, list: &mut Vec<RichBlock>, block: RichBlock) {
        if list.len() >= MAX_RICH_BLOCKS {
            return;
        }
        if let Some(k) = block_key(&block)
            && !self.seen.insert(k)
        {
            return;
        }
        list.push(block);
    }
}

pub(crate) fn decode_json_entities(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(decode_entities(s)),
        Value::Array(a) => Value::Array(a.iter().map(decode_json_entities).collect()),
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, val)| (k.clone(), decode_json_entities(val)))
                .collect(),
        ),
        other => other.clone(),
    }
}
