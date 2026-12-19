//! Sticker store, pack management, greeting/keyword suggestions, recent persistence, and sprite metadata.

use base64::Engine as _;
use serde_json::{Value, json};
use zalo_domain::model::sticker::{StickerHit, StickerPack, StickerSpriteMeta};
use zalo_protocol::context::Context;
use zalo_storage::{CacheMessage, ConversationLastUpdate};

use super::{STICKER_HOST, now_millis, now_secs, sticker_session};
use crate::context::EngineContext;
use crate::wire_mappers::sticker::{
    is_internal_test_pack, sanitize_pack_url, sticker_hits_from_val, sticker_search_hits_from_val,
};
use crate::wire_mappers::{num_of, str_of};

const STORE_CACHE_FILE: &str = "sticker-store.json";
const STORE_TTL_SECS: i64 = 86_400;

pub(crate) async fn search_stickers(
    ctx: &EngineContext,
    keyword: &str,
) -> Result<Vec<StickerHit>, String> {
    let (proto_ctx, secret, cookies, imei) = sticker_session(ctx)?;
    let v = zalo_protocol::api::pc_get_with_cookies(
        &proto_ctx,
        &secret,
        STICKER_HOST,
        "/api/message/sticker/search",
        &json!({"keyword": keyword, "imei": imei}),
        Some(&cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    let wrapped = json!({ "stickers": map_search_stickers(&v) });
    Ok(sticker_search_hits_from_val(&wrapped))
}

pub(crate) async fn suggest_stickers(ctx: &EngineContext, keyword: &str) -> Vec<StickerHit> {
    let guard = ctx.session_guard();
    let key = keyword.trim().to_lowercase();
    if key.is_empty() {
        return Vec::new();
    }
    if let Ok(g) = ctx.sticker_caches.suggest_cache.lock()
        && let Some(hit) = g.get(&key)
    {
        return hit.clone();
    }
    match search_stickers(ctx, &key).await {
        Ok(mut found) => {
            if !ctx.check_session_guard(&guard) {
                return Vec::new();
            }
            found.truncate(16);
            if let Ok(mut g) = ctx.sticker_caches.suggest_cache.lock() {
                if g.len() >= 120 {
                    g.clear();
                }
                g.insert(key, found.clone());
            }
            found
        }
        Err(_) => Vec::new(),
    }
}

pub(crate) async fn pack_stickers(
    ctx: &EngineContext,
    cate_id: i64,
) -> Result<Vec<StickerHit>, String> {
    let (proto_ctx, secret, cookies, _imei) = sticker_session(ctx)?;
    let v = zalo_protocol::api::pc_get_with_cookies(
        &proto_ctx,
        &secret,
        STICKER_HOST,
        "/api/message/sticker/category/sticker_detail",
        &json!({"cid": cate_id.to_string()}),
        Some(&cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    let wrapped = json!({ "stickers": map_pack_stickers(&v) });
    Ok(sticker_hits_from_val(&wrapped, 60))
}

pub(crate) async fn greeting_stickers(ctx: &EngineContext) -> Vec<StickerHit> {
    let guard = ctx.session_guard();
    if let Ok(g) = ctx.sticker_caches.hello_cache.lock()
        && let Some(list) = g.as_ref()
        && !list.is_empty()
    {
        return list.clone();
    }
    let list = match get_sticker_hello_raw(ctx).await {
        Ok(v) => sticker_hits_from_val(&v, 24),
        Err(_) => Vec::new(),
    };
    if !list.is_empty()
        && ctx.check_session_guard(&guard)
        && let Ok(mut g) = ctx.sticker_caches.hello_cache.lock()
    {
        *g = Some(list.clone());
    }
    list
}

async fn get_sticker_hello_raw(ctx: &EngineContext) -> Result<Value, String> {
    let (proto_ctx, secret, cookies, imei) = sticker_session(ctx)?;
    let mut out: Vec<Value> = Vec::new();
    if let Ok(v) = zalo_protocol::api::pc_get_with_cookies(
        &proto_ctx,
        &secret,
        STICKER_HOST,
        "/api/message/sticker/suggestion",
        &json!({"imei": imei}),
        Some(&cookies),
    )
    .await
    {
        out = map_pack_stickers(&v);
        if out.is_empty()
            && let Some(arr) = v
                .pointer("/data/stickers")
                .or_else(|| v.pointer("/data/sugg_sticker"))
                .or_else(|| v.get("data"))
                .and_then(Value::as_array)
        {
            out = map_pack_stickers(&json!({ "data": arr }));
        }
    }
    if out.len() < 6 {
        for kw in ["xin chào", "hello"] {
            if let Ok(hits) = search_stickers(ctx, kw).await {
                for s in hits {
                    if s.id > 0
                        && !out
                            .iter()
                            .any(|x| x.get("id").and_then(Value::as_i64) == Some(s.id))
                    {
                        out.push(json!({
                            "id": s.id,
                            "catId": s.cat_id,
                            "type": s.kind,
                            "url": s.url,
                        }));
                    }
                }
            }
            if out.len() >= 12 {
                break;
            }
        }
    }
    Ok(json!({ "stickers": out }))
}

pub(crate) async fn sticker_store(ctx: &EngineContext) -> Vec<StickerPack> {
    let Ok(v) = sticker_store_raw(ctx).await else {
        return Vec::new();
    };
    v.get("packs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|p| {
                    let id = num_of(p, "id");
                    if id <= 0 {
                        return None;
                    }
                    let name = str_of(p, "name").trim().to_string();
                    if is_internal_test_pack(&name) {
                        return None;
                    }
                    let cover = sanitize_pack_url(&str_of(p, "cover"));
                    let icon = sanitize_pack_url(&str_of(p, "icon"));
                    Some(StickerPack {
                        id,
                        name: if name.is_empty() {
                            format!("Bộ {id}")
                        } else {
                            name
                        },
                        icon: if icon.is_empty() { cover.clone() } else { icon },
                        cover,
                        price: num_of(p, "price"),
                        total: num_of(p, "total"),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

async fn sticker_store_raw(ctx: &EngineContext) -> Result<Value, String> {
    let cache = ctx.data_dir.join(STORE_CACHE_FILE);
    if let Ok(txt) = std::fs::read_to_string(&cache)
        && let Ok(v) = serde_json::from_str::<Value>(&txt)
        && store_cache_fresh(&v)
    {
        return Ok(v);
    }

    let (proto_ctx, secret, cookies, _imei) = sticker_session(ctx)?;
    let catalog = zalo_protocol::api::fetch_sticker_catalog(&proto_ctx, &secret, &cookies)
        .await
        .map_err(|e| e.to_string())?;
    let out = json!({
        "ts": now_secs(),
        "packs": map_store_packs(&catalog),
    });
    let _ = std::fs::create_dir_all(&ctx.data_dir);
    let _ = std::fs::write(&cache, serde_json::to_string(&out).unwrap_or_default());
    Ok(out)
}

pub(crate) async fn my_sticker_packs(ctx: &EngineContext) -> Vec<i64> {
    let Ok((proto_ctx, secret, cookies, _imei)) = sticker_session(ctx) else {
        return Vec::new();
    };
    let Ok(v) = zalo_protocol::api::pc_get_raw(
        &proto_ctx,
        &secret,
        STICKER_HOST,
        "/api/message/sticker/personalized/list",
        "",
        Some(&cookies),
    )
    .await
    else {
        return Vec::new();
    };
    if let Some(d) = v.get("data").and_then(|x| x.as_str())
        && let Ok(pt) = zalo_protocol::crypto::decrypt_resp(&secret, d)
    {
        return extract_cat_ids(&pt);
    }
    Vec::new()
}

pub(crate) async fn sticker_pack_detail(ctx: &EngineContext, cat_id: i64) -> Option<StickerPack> {
    let (proto_ctx, secret, cookies, _imei) = sticker_session(ctx).ok()?;
    let resp = zalo_protocol::api::pc_get_with_cookies(
        &proto_ctx,
        &secret,
        STICKER_HOST,
        "/api/message/sticker/category/detail",
        &json!({ "cid": cat_id }),
        Some(&cookies),
    )
    .await
    .ok()?;
    let v = resp.get("data").cloned().unwrap_or(resp);
    let obj = v.get("cate").or_else(|| v.get("category")).unwrap_or(&v);
    let name = str_of(obj, "name").trim().to_string();
    let cover = sanitize_pack_url(&str_of(obj, "thumbImg"));
    let icon = sanitize_pack_url(&str_of(obj, "iconUrl"));
    if name.is_empty() && cover.is_empty() && icon.is_empty() {
        return None;
    }
    Some(StickerPack {
        id: cat_id,
        name: if name.is_empty() {
            format!("Bộ {cat_id}")
        } else {
            name
        },
        icon,
        cover,
        price: num_of(obj, "price"),
        total: num_of(obj, "totalImage"),
    })
}

pub(crate) async fn update_personalized_stickers(
    ctx: &EngineContext,
    cat_id: i64,
    add: bool,
) -> Result<(), String> {
    let (proto_ctx, secret, cookies, imei) = sticker_session(ctx)?;
    let (version, mut cates) = fetch_personalized_state(&proto_ctx, &secret, &cookies, &imei).await;
    if add {
        if !cates.contains(&cat_id) {
            cates.push(cat_id);
        }
    } else {
        cates.retain(|&x| x != cat_id);
    }
    push_personalized_cates(&proto_ctx, &secret, &cookies, &imei, version, &cates).await
}

pub(crate) async fn set_personalized_stickers_order(
    ctx: &EngineContext,
    ordered_cates: &[i64],
) -> Result<(), String> {
    let (proto_ctx, secret, cookies, imei) = sticker_session(ctx)?;
    let (version, _cur) = fetch_personalized_state(&proto_ctx, &secret, &cookies, &imei).await;
    let mut clean: Vec<i64> = Vec::with_capacity(ordered_cates.len());
    for &id in ordered_cates {
        if id > 0 && !clean.contains(&id) {
            clean.push(id);
        }
    }
    push_personalized_cates(&proto_ctx, &secret, &cookies, &imei, version, &clean).await
}

async fn fetch_personalized_state(
    ctx: &Context,
    secret: &str,
    cookies: &str,
    imei: &str,
) -> (i64, Vec<i64>) {
    let cur = zalo_protocol::api::pc_get_with_cookies(
        ctx,
        secret,
        STICKER_HOST,
        "/api/message/sticker/personalized/list",
        &json!({ "imei": imei }),
        Some(cookies),
    )
    .await
    .ok();
    let data = cur.as_ref().and_then(|v| v.get("data"));
    let version = data
        .and_then(|d| d.get("version"))
        .and_then(|v| v.as_i64())
        .unwrap_or_else(now_secs);
    let cates = data
        .and_then(|d| d.get("sticker_cates").or_else(|| d.get("cates")))
        .and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|c| {
                    c.as_i64()
                        .or_else(|| c.get("cate_id").and_then(|x| x.as_i64()))
                        .or_else(|| c.get("cateId").and_then(|x| x.as_i64()))
                        .or_else(|| c.get("id").and_then(|x| x.as_i64()))
                })
                .filter(|&id| id > 0)
                .collect()
        })
        .unwrap_or_else(|| cur.as_ref().map(extract_cat_ids).unwrap_or_default());
    (version, cates)
}

async fn push_personalized_cates(
    ctx: &Context,
    secret: &str,
    cookies: &str,
    imei: &str,
    version: i64,
    cates: &[i64],
) -> Result<(), String> {
    let payload = json!({
        "version": version,
        "sticker_cates": cates,
        "imei": imei,
    });
    let resp = zalo_protocol::api::pc_get_with_cookies(
        ctx,
        secret,
        STICKER_HOST,
        "/api/message/sticker/personalized/update",
        &payload,
        Some(cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    let code = resp.get("error_code").and_then(|v| v.as_i64()).unwrap_or(0);
    if code != 0 {
        let msg = resp
            .get("error_message")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        return Err(if msg.is_empty() {
            format!("update sticker pack failed (error {code})")
        } else {
            format!("update sticker pack failed (error {code}): {msg}")
        });
    }
    Ok(())
}

pub(crate) async fn send_sticker(
    ctx: &EngineContext,
    thread_id: &str,
    sticker_id: i64,
    cat_id: i64,
    sticker_type: Option<i64>,
) -> Result<(), String> {
    let guard = ctx.session_guard();
    let (proto_ctx, secret, cookies, imei) = sticker_session(ctx)?;
    let client_id = now_millis();
    let is_group = ctx.is_group(thread_id);
    let ttl_ms = ctx.thread_ttl_ms(thread_id);
    let sticker_type = sticker_type.unwrap_or(7);
    let payload = send_sticker_payload(
        is_group,
        thread_id,
        sticker_id,
        cat_id,
        sticker_type,
        client_id,
        &imei,
        ttl_ms,
    );
    let smap = ctx.service_map_value();
    let (host, path) = if is_group {
        let h = zalo_protocol::api::resolve_host(&smap, &["group"])
            .unwrap_or_else(|| "https://tt-group-wpa.chat.zalo.me".to_string());
        (h, "/api/group/sticker")
    } else {
        let h = zalo_protocol::api::resolve_host(&smap, &["chat", "chat3", "chat4"])
            .unwrap_or_else(|| "https://tt-chat3-wpa.chat.zalo.me".to_string());
        (h, "/api/message/sticker")
    };

    let resp =
        zalo_protocol::api::pc_post(&proto_ctx, &secret, &host, path, &payload, Some(&cookies))
            .await
            .map_err(|e| e.to_string())?;
    let code = resp
        .get("error_code")
        .and_then(|v| v.as_i64())
        .unwrap_or(-1);
    if code != 0 {
        let emsg = resp
            .get("error_message")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if emsg.is_empty() {
            return Err(format!("send sticker failed (error {code})"));
        }
        return Err(format!("send sticker failed (error {code}): {emsg}"));
    }

    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let msg_id = resp
        .pointer("/data/msgId")
        .or_else(|| resp.get("msgId"))
        .map(|v| match v {
            Value::String(s) => s.trim().to_string(),
            Value::Number(n) => n.to_string(),
            _ => String::new(),
        })
        .filter(|s| !s.is_empty() && s != "0");
    let server_ts = resp
        .pointer("/data/ts")
        .or_else(|| resp.get("ts"))
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
        })
        .filter(|&t| t > 1_600_000_000_000)
        .inspect(|&t| ctx.calibrate_server_clock(t))
        .unwrap_or_else(|| ctx.server_now_millis());
    let cli_id = client_id.to_string();
    record_sent_sticker_if_same_session(
        ctx,
        &guard,
        SentStickerRecord {
            thread_id,
            is_group,
            sticker_id,
            cat_id,
            sticker_type,
            client_id: server_ts,
            msg_id: msg_id.as_deref(),
            cli_id: &cli_id,
        },
    )
}

pub(crate) struct SentStickerRecord<'a> {
    pub thread_id: &'a str,
    pub is_group: bool,
    pub sticker_id: i64,
    pub cat_id: i64,
    pub sticker_type: i64,
    pub client_id: i64,
    pub msg_id: Option<&'a str>,
    pub cli_id: &'a str,
}

pub(crate) fn record_sent_sticker_if_same_session(
    ctx: &EngineContext,
    guard: &crate::context::SessionGuard,
    rec: SentStickerRecord<'_>,
) -> Result<(), String> {
    if !ctx.check_session_guard(guard) {
        return Err("session changed".into());
    }
    let content = json!({"id": rec.sticker_id, "catId": rec.cat_id, "type": rec.sticker_type});
    let content_str = content.to_string();
    ctx.db.cache_message(&CacheMessage {
        thread_id: rec.thread_id,
        direction: "me",
        sender: "",
        sender_uid: "",
        text: "[Sticker]",
        ts: rec.client_id,
        msg_id: rec.msg_id,
        cli_msg_id: Some(rec.cli_id),
        msg_type: "chat.sticker",
        content: &content_str,
    });
    ctx.db.update_conversation_last(ConversationLastUpdate {
        id: rec.thread_id,
        conv_type: if rec.is_group { "group" } else { "" },
        text: "[Sticker]",
        msg_type: "chat.sticker",
        ts: rec.client_id,
        msg_id: rec.msg_id.unwrap_or(""),
        cli_msg_id: rec.cli_id,
    });
    if !rec.is_group && ctx.send2me_id().as_deref() != Some(rec.thread_id) {
        let _ = ctx.db.mark_stranger_replied(rec.thread_id);
    }
    ctx.msg_caches.invalidate_thread_msg_cache(rec.thread_id);
    Ok(())
}

pub(crate) async fn sticker_sprite_raw_bytes(
    ctx: &EngineContext,
    id: i64,
) -> Option<(Vec<u8>, u32)> {
    if id <= 0 {
        return None;
    }
    let lease = ctx
        .image_fetch_cache
        .acquire_lock(&format!("stk-sprite:{id}"));
    let _guard = lease.lock.lock().await;
    let (path, w, h) = crate::media::download::sticker_sprite_raw(ctx, id)
        .await
        .ok()?;
    let frames = if h > 0 {
        ((w as f64) / (h as f64)).round().max(1.0) as u32
    } else {
        1
    };
    if frames < 2 {
        return None;
    }
    let bytes = tokio::fs::read(&path).await.ok()?;
    Some((bytes, frames))
}

pub(crate) async fn sticker_sprite_meta(ctx: &EngineContext, id: i64) -> Option<StickerSpriteMeta> {
    if id <= 0 {
        return None;
    }
    if let Ok(g) = ctx.sticker_caches.sprite_cache.lock()
        && let Some(hit) = g.get(&id)
    {
        return hit.clone();
    }
    let lease = ctx
        .image_fetch_cache
        .acquire_lock(&format!("stk-sprite:{id}"));
    let _guard = lease.lock.lock().await;
    if let Ok(g) = ctx.sticker_caches.sprite_cache.lock()
        && let Some(hit) = g.get(&id)
    {
        return hit.clone();
    }
    let res = match crate::media::download::sticker_sprite_raw(ctx, id).await {
        Ok((path, w, h)) => {
            let frames = if h > 0 {
                ((w as f64) / (h as f64)).round().max(1.0) as u32
            } else {
                1
            };
            if frames >= 2 {
                let uri = if ctx.is_zasset_enabled() {
                    path.file_name()
                        .and_then(|n| n.to_str())
                        .map(|name| format!("zasset://localhost/thumb/{name}"))
                } else {
                    tokio::fs::read(&path).await.ok().map(|bytes| {
                        let mime = if path.extension().and_then(|e| e.to_str()) == Some("webp") {
                            "image/webp"
                        } else {
                            "image/png"
                        };
                        let mut out = format!("data:{mime};base64,");
                        base64::engine::general_purpose::STANDARD.encode_string(bytes, &mut out);
                        out
                    })
                };
                uri.map(|u| StickerSpriteMeta { uri: u, frames })
            } else {
                None
            }
        }
        Err(_) => None,
    };
    if let Ok(mut g) = ctx.sticker_caches.sprite_cache.lock() {
        g.insert(id, res.clone());
    }
    res
}

pub(crate) fn map_search_stickers(v: &Value) -> Vec<Value> {
    v.get("data")
        .and_then(|d| d.as_array())
        .map(|arr| {
            let mut out: Vec<Value> = Vec::new();
            for m in arr {
                let Some(id) = m.get("sticker_id") else {
                    continue;
                };
                let Some(cat) = m.get("cate_id") else {
                    continue;
                };
                if out.iter().any(|x| x["id"] == *id && x["catId"] == *cat) {
                    continue;
                }
                out.push(json!({
                    "id": id,
                    "catId": cat,
                    "type": m.get("type").cloned().unwrap_or(json!(7)),
                }));
            }
            out
        })
        .unwrap_or_default()
}

fn sticker_num(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

pub(crate) fn map_pack_stickers(v: &Value) -> Vec<Value> {
    let arr = v
        .get("data")
        .and_then(|d| {
            d.as_array()
                .or_else(|| d.get("stickers").and_then(Value::as_array))
                .or_else(|| d.get("list").and_then(Value::as_array))
        })
        .or_else(|| v.as_array());
    arr.map(|arr| {
        arr.iter()
            .filter_map(|m| {
                let id = sticker_num(m.get("id").or_else(|| m.get("stickerId")))?;
                if id <= 0 {
                    return None;
                }
                let cat = sticker_num(
                    m.get("cateId")
                        .or_else(|| m.get("catId"))
                        .or_else(|| m.get("cate_id")),
                )
                .unwrap_or(0);
                let url = m
                    .get("stickerWebpUrl")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        m.get("stickerUrl")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                    })
                    .or_else(|| {
                        m.get("url")
                            .and_then(Value::as_str)
                            .filter(|s| !s.trim().is_empty())
                    })
                    .map(|s| Value::String(s.to_string()))
                    .unwrap_or(Value::Null);
                Some(json!({
                    "id": id,
                    "catId": cat,
                    "type": sticker_num(m.get("type")).unwrap_or(7),
                    "frames": sticker_num(m.get("totalFrames")).unwrap_or(0),
                    "duration": sticker_num(m.get("duration")).unwrap_or(0),
                    "url": url,
                    "sprite": m.get("stickerSpriteUrl").cloned().unwrap_or(Value::Null),
                }))
            })
            .collect()
    })
    .unwrap_or_default()
}

pub(crate) fn map_store_packs(catalog: &Value) -> Vec<Value> {
    let mut out: Vec<Value> = Vec::new();
    let Some(arr) = catalog.as_array() else {
        return out;
    };
    for x in arr {
        let id = x
            .get("id")
            .and_then(|v| v.as_i64())
            .or_else(|| {
                x.get("id")
                    .and_then(|v| v.as_str())
                    .and_then(|s| s.parse::<i64>().ok())
            })
            .unwrap_or(0);
        if id <= 0 || out.iter().any(|p| p["id"] == json!(id)) {
            continue;
        }
        out.push(json!({
            "id": id,
            "name": x.get("name"),
            "icon": x.get("iconUrl"),
            "cover": x.get("thumbImg"),
            "price": x.get("price"),
            "total": x.get("totalImage"),
            "version": x.get("version"),
        }));
    }
    out
}

pub(crate) fn extract_cat_ids(pt: &Value) -> Vec<i64> {
    let mut ids: Vec<i64> = Vec::new();
    if let Some(arr) = pt.pointer("/data/sticker_cates").and_then(|x| x.as_array()) {
        for c in arr {
            if let Some(id) = c
                .as_i64()
                .or_else(|| c.get("cate_id").and_then(|x| x.as_i64()))
                .or_else(|| c.get("cateId").and_then(|x| x.as_i64()))
                && id > 0
                && !ids.contains(&id)
            {
                ids.push(id);
            }
        }
    }
    ids
}

pub(crate) fn send_sticker_payload(
    is_group: bool,
    thread_id: &str,
    sticker_id: i64,
    cat_id: i64,
    sticker_type: i64,
    client_id: i64,
    imei: &str,
    ttl_ms: i64,
) -> Value {
    let mut payload = json!({
        "stickerId": sticker_id,
        "cateId": cat_id,
        "type": sticker_type,
        "clientId": client_id,
        "imei": imei,
        "zsource": -1,
        "ttl": ttl_ms.max(0),
    });
    if is_group {
        let grid = thread_id.trim().trim_start_matches('g');
        payload["grid"] = json!(grid);
    } else {
        payload["toid"] = json!(thread_id.trim());
    }
    payload
}

fn store_cache_fresh(v: &Value) -> bool {
    let ts = v.get("ts").and_then(|x| x.as_i64()).unwrap_or(0);
    super::now_secs() - ts < STORE_TTL_SECS
}
