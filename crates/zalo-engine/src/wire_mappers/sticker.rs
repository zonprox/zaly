//! Internal mappers for sticker hits, packs, store packs, and Tenor/Zalo GIFs.

use serde_json::Value;
use zalo_content::text::{parse_sticker_bracket_code, sticker_id_from_url};
use zalo_domain::model::message::Attachment;
use zalo_domain::model::sticker::{GifItem, PacksFile, StickerHit, StickerPack, sticker_url};

use super::{StrNonEmpty, arr_of, num_of, parse_json_str, str_of};

/// Extract sticker `(id, cat_id)` or a direct sticker image [`Attachment`] across all known Zalo
/// wire payload shapes (top-level/nested JSON, `stickerId`/`cateId`, `params`/`extra`/`extInfo`,
/// `attaches[0]`, bracketed `[^cat,id^]`, CDN `?eid=...` URLs, or direct sticker image URLs).
pub(crate) fn extract_sticker_spec(
    c: &Value,
    content: &str,
    text: &str,
) -> (Option<(i64, i64)>, Option<Attachment>) {
    if let Some((sid, cat)) =
        parse_sticker_bracket_code(content).or_else(|| parse_sticker_bracket_code(text))
    {
        return (Some((sid, cat)), None);
    }

    let mut candidates: Vec<Value> = Vec::with_capacity(8);
    let push_obj = |list: &mut Vec<Value>, v: &Value| match v {
        Value::Object(_) => list.push(v.clone()),
        Value::Array(arr) => {
            if let Some(first) = arr.first().filter(|x| x.is_object()) {
                list.push(first.clone());
            }
        }
        Value::String(s) => {
            let parsed = parse_json_str(s);
            if parsed.is_object() {
                list.push(parsed);
            } else if let Some(first) = parsed.as_array().and_then(|a| a.first())
                && first.is_object()
            {
                list.push(first.clone());
            }
        }
        _ => {}
    };

    push_obj(&mut candidates, c);
    if let Some(obj) = c.as_object() {
        for key in [
            "sticker",
            "data",
            "attaches",
            "params",
            "extra",
            "extInfo",
            "extraData",
        ] {
            if let Some(v) = obj.get(key) {
                push_obj(&mut candidates, v);
            }
        }
    }

    let mut best_id = 0i64;
    let mut best_cat = 0i64;
    let mut best_url = String::new();

    for cand in &candidates {
        if best_id <= 0 {
            for k in ["id", "stickerId", "sticker_id", "eid"] {
                let n = num_of(cand, k);
                if n > 0 {
                    best_id = n;
                    break;
                }
            }
        }
        if best_cat <= 0 {
            for k in ["catId", "cateId", "cat_id", "cate_id", "cid"] {
                let n = num_of(cand, k);
                if n > 0 {
                    best_cat = n;
                    break;
                }
            }
        }
        if best_id <= 0
            && let Some(raw_txt) = cand
                .get("text")
                .or_else(|| cand.get("title"))
                .and_then(Value::as_str)
            && let Some((sid, cat)) = parse_sticker_bracket_code(raw_txt)
        {
            best_id = sid;
            if best_cat <= 0 {
                best_cat = cat;
            }
        }
        for uk in [
            "stickerWebpUrl",
            "stickerSpriteUrl",
            "stickerUrl",
            "href",
            "url",
            "thumb",
        ] {
            let u = sanitize_pack_url(&str_of(cand, uk));
            if u.is_empty() || !u.starts_with("http") {
                continue;
            }
            if best_id <= 0
                && let Some(eid) = sticker_id_from_url(&u)
            {
                best_id = eid;
            }
            if best_url.is_empty() {
                best_url = u;
            }
        }
    }

    if best_id <= 0 {
        let trimmed = content.trim();
        if trimmed.starts_with("http") {
            let u = sanitize_pack_url(trimmed);
            if let Some(eid) = sticker_id_from_url(&u) {
                best_id = eid;
            } else if best_url.is_empty() {
                best_url = u;
            }
        }
    }

    if best_id > 0 {
        return (Some((best_id, best_cat)), None);
    }
    if !best_url.is_empty() {
        return (
            None,
            Some(Attachment {
                kind: "sticker".into(),
                url: best_url.clone(),
                thumb: best_url.clone(),
                href: best_url,
                title: String::new(),
                size: 0,
                detail: String::new(),
            }),
        );
    }
    (None, None)
}

pub(crate) fn sanitize_pack_url(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    let https = if let Some(rest) = s.strip_prefix("http://") {
        format!("https://{rest}")
    } else {
        s.to_string()
    }
    .replace(' ', "%20");
    let Ok(u) = url::Url::parse(&https) else {
        return String::new();
    };
    if u.scheme() != "https" || !u.username().is_empty() || u.password().is_some() {
        return String::new();
    }
    if !u.host_str().is_some_and(crate::media::photo_host_allowed) {
        return String::new();
    }
    u.into()
}

pub(crate) fn is_internal_test_pack(name: &str) -> bool {
    let lo = name.trim().to_lowercase();
    lo.contains("kwd_test")
        || lo.contains("testupload")
        || lo.contains("test 3 fss")
        || lo == "test"
}

pub(crate) fn is_placeholder_name(id: i64, name: &str) -> bool {
    let t = name.trim();
    t.is_empty() || t == format!("Bộ {id}")
}

pub(crate) fn valid_packs(packs: Vec<StickerPack>) -> Vec<StickerPack> {
    let mut out: Vec<StickerPack> = Vec::new();
    for mut p in packs {
        if p.id <= 0 || out.iter().any(|x| x.id == p.id) {
            continue;
        }
        p.icon = sanitize_pack_url(&p.icon);
        p.cover = sanitize_pack_url(&p.cover);
        out.push(p);
    }
    out
}

pub(crate) fn packs_file_from_json(txt: &str) -> Option<PacksFile> {
    let v = serde_json::from_str::<Value>(txt).ok()?;
    match v {
        Value::Array(_) => {
            let packs = serde_json::from_value::<Vec<StickerPack>>(v).ok()?;
            Some(PacksFile {
                packs: valid_packs(packs),
                recent: Vec::new(),
            })
        }
        Value::Object(_) => {
            let f = serde_json::from_value::<PacksFile>(v).ok()?;
            Some(PacksFile {
                packs: valid_packs(f.packs),
                recent: f.recent.into_iter().filter(|r| r.id > 0).collect(),
            })
        }
        _ => None,
    }
}

pub(crate) fn sticker_search_hits_from_val(v: &Value) -> Vec<StickerHit> {
    arr_of(v, "stickers")
        .iter()
        .filter_map(|s| {
            let id = s.get("id")?.as_i64()?;
            let cat = s.get("catId")?.as_i64()?;
            let raw_u = sanitize_pack_url(&str_of(s, "url"));
            let url = if raw_u.is_empty() {
                sticker_url(id, 130)
            } else {
                raw_u
            };
            let total_frames = u32::try_from(num_of(s, "frames").max(0)).unwrap_or(0);
            let duration_ms = u32::try_from(num_of(s, "duration").max(0)).unwrap_or(0);
            Some(StickerHit {
                id,
                cat_id: cat,
                kind: s.get("type").and_then(|x| x.as_i64()).unwrap_or(7),
                url,
                sprite_url: sanitize_pack_url(&str_of(s, "sprite")),
                total_frames,
                duration_ms,
            })
        })
        .take(30)
        .collect()
}

pub(crate) fn sticker_hits_from_val(v: &Value, cap: usize) -> Vec<StickerHit> {
    arr_of(v, "stickers")
        .iter()
        .filter_map(|s| {
            let id = num_of(s, "id");
            if id <= 0 {
                return None;
            }
            let cat = num_of(s, "catId").max(num_of(s, "cateId"));
            let kind = num_of(s, "type");
            let total_frames = u32::try_from(num_of(s, "frames").max(0)).unwrap_or(0);
            let duration_ms = u32::try_from(num_of(s, "duration").max(0)).unwrap_or(0);
            Some(StickerHit {
                id,
                cat_id: cat,
                kind: if kind > 0 { kind } else { 7 },
                url: sanitize_pack_url(&str_of(s, "url")),
                sprite_url: sanitize_pack_url(&str_of(s, "sprite")),
                total_frames,
                duration_ms,
            })
        })
        .take(cap)
        .collect()
}

pub(crate) fn parse_gif_items(v: &Value) -> Vec<GifItem> {
    let list = v
        .as_array()
        .cloned()
        .or_else(|| v.get("data_list").and_then(|x| x.as_array()).cloned())
        .or_else(|| {
            v.pointer("/data/data_list")
                .and_then(|x| x.as_array())
                .cloned()
        })
        .or_else(|| v.get("items").and_then(|x| x.as_array()).cloned())
        .or_else(|| v.get("gifs").and_then(|x| x.as_array()).cloned())
        .or_else(|| v.get("data").and_then(|x| x.as_array()).cloned())
        .or_else(|| v.pointer("/data/items").and_then(|x| x.as_array()).cloned())
        .unwrap_or_default();
    let mut out = Vec::new();
    for (idx, it) in list.iter().enumerate() {
        let url = str_of(it, "gifUrl")
            .non_empty()
            .or_else(|| str_of(it, "gif_url").non_empty())
            .or_else(|| str_of(it, "url").non_empty())
            .or_else(|| str_of(it, "href").non_empty())
            .or_else(|| {
                it.pointer("/original/url")
                    .or_else(|| it.pointer("/hd/url"))
                    .or_else(|| it.pointer("/normal/url"))
                    .or_else(|| it.pointer("/images/original/url"))
                    .or_else(|| it.pointer("/images/fixed_width/url"))
                    .or_else(|| it.pointer("/images/downsized/url"))
                    .or_else(|| it.pointer("/media_formats/gif/url"))
                    .and_then(|x| x.as_str())
                    .map(String::from)
            })
            .unwrap_or_default();
        let preview = str_of(it, "thumbUrl")
            .non_empty()
            .or_else(|| str_of(it, "thumb_url").non_empty())
            .or_else(|| str_of(it, "preview_url").non_empty())
            .or_else(|| str_of(it, "thumb").non_empty())
            .or_else(|| str_of(it, "preview").non_empty())
            .or_else(|| {
                it.pointer("/normal/url")
                    .or_else(|| it.pointer("/small/url"))
                    .or_else(|| it.pointer("/preview/url"))
                    .or_else(|| it.pointer("/original/url"))
                    .or_else(|| it.pointer("/images/fixed_width_small/url"))
                    .or_else(|| it.pointer("/images/fixed_height_small/url"))
                    .or_else(|| it.pointer("/images/fixed_width/url"))
                    .or_else(|| it.pointer("/media_formats/tinygif/url"))
                    .and_then(|x| x.as_str())
                    .map(String::from)
            })
            .unwrap_or_else(|| url.clone());
        let url = sanitize_pack_url(&url);
        let preview = sanitize_pack_url(&preview);
        if url.is_empty() {
            continue;
        }
        let id = str_of(it, "id")
            .non_empty()
            .unwrap_or_else(|| format!("gif-{idx}"));
        let width = num_of(it, "width")
            .max(
                it.pointer("/original/width")
                    .and_then(|x| x.as_i64())
                    .unwrap_or(0),
            )
            .max(
                it.pointer("/normal/width")
                    .and_then(|x| x.as_i64())
                    .unwrap_or(0),
            )
            .max(
                it.pointer("/images/fixed_width/width")
                    .and_then(|x| {
                        x.as_str()
                            .and_then(|s| s.parse().ok())
                            .or_else(|| x.as_i64())
                    })
                    .unwrap_or(0),
            );
        let height = num_of(it, "height")
            .max(
                it.pointer("/original/height")
                    .and_then(|x| x.as_i64())
                    .unwrap_or(0),
            )
            .max(
                it.pointer("/normal/height")
                    .and_then(|x| x.as_i64())
                    .unwrap_or(0),
            )
            .max(
                it.pointer("/images/fixed_width/height")
                    .and_then(|x| {
                        x.as_str()
                            .and_then(|s| s.parse().ok())
                            .or_else(|| x.as_i64())
                    })
                    .unwrap_or(0),
            );
        let width = if width > 0 { width } else { 240 };
        let height = if height > 0 { height } else { 180 };
        let title = str_of(it, "title");
        out.push(GifItem {
            id,
            url,
            preview,
            width,
            height,
            title,
        });
    }
    out
}

pub(crate) fn merge_packs(
    saved: &[StickerPack],
    owned: &[i64],
    store: &[StickerPack],
) -> Vec<StickerPack> {
    let mut out: Vec<StickerPack> = Vec::new();
    for p in saved {
        if p.id <= 0 || out.iter().any(|x| x.id == p.id) {
            continue;
        }
        let mut p = p.clone();
        p.icon = sanitize_pack_url(&p.icon);
        p.cover = sanitize_pack_url(&p.cover);
        if let Some(m) = store.iter().find(|s| s.id == p.id) {
            if (is_placeholder_name(p.id, &p.name) || p.name.trim().is_empty())
                && !m.name.trim().is_empty()
            {
                p.name = m.name.clone();
            }
            if p.cover.is_empty() && !m.cover.is_empty() {
                p.cover = m.cover.clone();
            }
            if p.icon.is_empty()
                || p.icon.ends_with("/ami3_icon.png")
                || p.icon.ends_with("/icon.png")
            {
                if !m.cover.is_empty() {
                    p.cover = m.cover.clone();
                }
                if !m.icon.is_empty() {
                    p.icon = m.icon.clone();
                }
            }
            if p.total <= 0 {
                p.total = m.total;
            }
        }
        out.push(p);
    }
    for id in owned {
        if *id <= 0 || out.iter().any(|x| x.id == *id) {
            continue;
        }
        let meta = store.iter().find(|p| p.id == *id);
        out.push(StickerPack {
            id: *id,
            name: meta.map(|p| p.name.clone()).unwrap_or_default(),
            icon: meta.map(|p| p.icon.clone()).unwrap_or_default(),
            cover: meta.map(|p| p.cover.clone()).unwrap_or_default(),
            price: meta.map(|p| p.price).unwrap_or(0),
            total: meta.map(|p| p.total).unwrap_or(0),
        });
    }
    out.into_iter()
        .map(|p| {
            if p.name.trim().is_empty() {
                StickerPack {
                    name: format!("Bộ {}", p.id),
                    ..p
                }
            } else {
                p
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extract_sticker_spec_handles_all_zalo_wire_shapes() {
        // 1. stickerId + cateId variant
        let c1 = json!({"stickerId": 55123, "cateId": 1002});
        assert_eq!(
            extract_sticker_spec(&c1, "", "[Sticker]"),
            (Some((55123, 1002)), None)
        );

        // 2. Nested JSON string inside `params`
        let c2 = json!({"params": "{\"id\":77889,\"catId\":1003}"});
        assert_eq!(
            extract_sticker_spec(&c2, "", "[Sticker]"),
            (Some((77889, 1003)), None)
        );

        // 3. Double-encoded JSON string
        let raw3 = "\"{\\\"id\\\":99112,\\\"catId\\\":1004}\"";
        let c3 = parse_json_str(raw3);
        assert_eq!(
            extract_sticker_spec(&c3, raw3, "[Sticker]"),
            (Some((99112, 1004)), None)
        );

        // 4. Raw bracketed Sync-v2/legacy format
        assert_eq!(
            extract_sticker_spec(&Value::Null, "[^10001,25432,7^]", "[Sticker]"),
            (Some((25432, 10001)), None)
        );

        // 5. Zalo CDN URL containing `eid=...`
        let c5 = json!({"href": "https://zalo-api.zadn.vn/api/emoticon/sticker/webpc?eid=45678&size=130"});
        assert_eq!(
            extract_sticker_spec(&c5, "", "[Sticker]"),
            (Some((45678, 0)), None)
        );

        // 6. Direct custom sticker URL without numeric ID falls back to sticker Attachment
        let c6 = json!({"stickerWebpUrl": "https://f.zdn.vn/custom/sticker.webp"});
        let (stk, att) = extract_sticker_spec(&c6, "", "[Sticker]");
        assert_eq!(stk, None);
        let att = att.expect("direct sticker attachment");
        assert_eq!(att.kind, "sticker");
        assert_eq!(att.url, "https://f.zdn.vn/custom/sticker.webp");
    }
}
