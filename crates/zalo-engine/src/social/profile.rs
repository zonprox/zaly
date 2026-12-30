//! User & own profile retrieval, avatar cropping/uploading, and batch mini-profile/presence resolution.

use std::collections::HashMap;
use std::path::Path;

use base64::Engine as _;
use serde_json::{Value, json};
use zalo_domain::model::auth::MeProfile;
use zalo_domain::model::social::{UserMini, UserProfileDetail};
use zalo_protocol::context::{Context, PC_API_TYPE, PC_API_VERSION};

use super::presence::{clean_avatar_url, format_last_online};
use super::resolve::{
    clean_media_url, clean_sdob, group_member_profiles_bulk, id_text, is_my_documents_profile,
    user_profiles_bulk,
};
use crate::context::EngineContext;
use crate::messaging::helpers::friend_is_oa;
use crate::wire_mappers::group::looks_unresolved_uid_name;
use crate::wire_mappers::social::me_profile_from;

pub(crate) async fn own_profile(ctx: &EngineContext) -> Result<MeProfile, String> {
    let raw = own_profile_raw(ctx).await?;
    let profile = me_profile_from(&raw);
    if !profile.uid.trim().is_empty() {
        let data_dir = ctx.data_dir.clone();
        let uid = profile.uid.clone();
        let name = profile.name.clone();
        let avatar = profile.avatar.clone();
        let _ = tokio::task::spawn_blocking(move || {
            crate::session::accounts::update_account_profile_metadata(
                &data_dir, &uid, &name, &avatar,
            );
        })
        .await;
    }
    Ok(profile)
}

pub(crate) async fn own_profile_global_id(ctx: &EngineContext) -> Result<String, String> {
    let raw = own_profile_raw(ctx).await?;
    Ok(raw
        .get("global")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string())
}

async fn own_profile_raw(ctx: &EngineContext) -> Result<Value, String> {
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["profile"])
        .unwrap_or_else(|| "https://tt-profile-wpa.chat.zalo.me".to_string());
    let raw = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/social/profile/me-v2",
        &json!({"avatar_size": 240, "imei": parts.imei}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    let uid = proto_ctx.uid.clone().unwrap_or_default();
    let mut out = normalize_own_profile(&raw, &uid);
    if !uid.is_empty()
        && let Ok(full_av) = full_avatar_url(ctx, &uid).await
        && !full_av.is_empty()
        && let Some(obj) = out.as_object_mut()
    {
        obj.insert("avatar".into(), Value::String(full_av));
    }
    Ok(out)
}

pub(crate) async fn full_avatar_url(ctx: &EngineContext, uid: &str) -> Result<String, String> {
    let uid = uid.trim();
    if uid.is_empty() {
        return Err("missing uid".into());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["profile"])
        .unwrap_or_else(|| "https://tt-profile-wpa.chat.zalo.me".to_string());
    let raw = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/social/profile/avatar",
        &json!({"fid": uid, "imei": parts.imei}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    let url = raw
        .pointer("/data/full_avatar")
        .or_else(|| raw.get("full_avatar"))
        .or_else(|| raw.pointer("/data/avatar"))
        .and_then(|v| v.as_str())
        .map(clean_media_url)
        .unwrap_or_default();
    Ok(url)
}

pub(crate) async fn profile_extra(ctx: &EngineContext, uid: &str) -> Result<Value, String> {
    let uid = uid.trim();
    if uid.is_empty() {
        return Err("missing uid".into());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["profile"])
        .unwrap_or_else(|| "https://tt-profile-wpa.chat.zalo.me".to_string());
    zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/social/profile/extra",
        &json!({"profile_id": uid, "imei": parts.imei}),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())
}

pub(crate) async fn user_profile(
    ctx: &EngineContext,
    uid: &str,
) -> Result<UserProfileDetail, String> {
    let uid = uid.trim();
    if uid.is_empty() {
        return Err("missing user uid".into());
    }
    let map = user_profiles_bulk(ctx, &[uid.to_string()]).await;
    let mut prof = map
        .get(uid)
        .cloned()
        .ok_or_else(|| "unable to load user profile".to_string())?;
    if let Ok(extra) = profile_extra(ctx, uid).await {
        merge_profile_extra_typed(&mut prof, &extra);
    }
    if let Ok(full_av) = full_avatar_url(ctx, uid).await
        && !full_av.is_empty()
    {
        prof.avatar = full_av;
    }
    if let Some(alias) = ctx
        .alias_for_uid(uid)
        .or_else(|| ctx.alias_for_uid(&prof.uid))
    {
        prof.name = alias;
    }
    Ok(prof)
}

pub(crate) async fn update_own_profile(
    ctx: &EngineContext,
    name: &str,
    gender: i64,
    dob: &str,
) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("display name must not be empty".into());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["profile"])
        .unwrap_or_else(|| "https://tt-profile-wpa.chat.zalo.me".to_string());
    let dob_clean = if dob.trim().is_empty() {
        "1990-01-01"
    } else {
        dob.trim()
    };
    let payload = json!({
        "profile": json!({
            "name": name,
            "dob": dob_clean,
            "gender": gender.clamp(0, 1),
        })
        .to_string(),
        "biz": "{}",
        "language": "vi",
    });
    zalo_protocol::http::pc_post(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/social/profile/update",
        &payload,
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub(crate) fn crop_avatar_jpeg(
    path: &Path,
    zoom: f32,
    off_x: f32,
    off_y: f32,
) -> Result<(Vec<u8>, u32, u32), String> {
    let img = image::open(path).map_err(|e| format!("failed to read image: {e}"))?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Err("invalid image dimensions".into());
    }
    let z = zoom.clamp(1.0, 3.5);
    let min_dim = w.min(h) as f32;
    let side = (min_dim / z).round().clamp(32.0, min_dim) as u32;
    let cx = (w as f32 * 0.5) - off_x.clamp(-0.5, 0.5) * min_dim;
    let cy = (h as f32 * 0.5) - off_y.clamp(-0.5, 0.5) * min_dim;
    let x0 = (cx - side as f32 * 0.5)
        .round()
        .clamp(0.0, (w.saturating_sub(side)) as f32) as u32;
    let y0 = (cy - side as f32 * 0.5)
        .round()
        .clamp(0.0, (h.saturating_sub(side)) as f32) as u32;
    let cropped = img.crop_imm(x0, y0, side, side);
    let resized = cropped.resize_exact(400, 400, image::imageops::FilterType::Lanczos3);
    let rgb = resized.to_rgb8();
    let mut out = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
    enc.encode_image(&rgb)
        .map_err(|e| format!("avatar JPEG encode failed: {e}"))?;
    Ok((out, 400, 400))
}

pub(crate) fn avatar_preview_data_uri(path: &str) -> Result<String, String> {
    let p = std::path::PathBuf::from(path);
    let (jpeg, _, _) = crop_avatar_jpeg(&p, 1.0, 0.0, 0.0)?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg);
    Ok(format!("data:image/jpeg;base64,{b64}"))
}

pub(crate) async fn upload_profile_avatar(
    ctx: &EngineContext,
    path: &Path,
    zoom: f32,
    off_x: f32,
    off_y: f32,
) -> Result<(), String> {
    let path_owned = path.to_path_buf();
    let (jpeg, w, h) =
        tokio::task::spawn_blocking(move || crop_avatar_jpeg(&path_owned, zoom, off_x, off_y))
            .await
            .map_err(|e| format!("crop task: {e}"))??;

    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let imei = proto_ctx.imei.clone().unwrap_or_default();
    let client_id = super::now_millis();

    let params_json = json!({
        "avatarSize": 120,
        "clientId": format!("{imei}_{client_id}"),
        "language": "vi",
        "originWidth": w,
        "originHeight": h,
        "imei": imei,
    })
    .to_string();
    let enc = zalo_protocol::crypto::encode_aes_secret(&parts.secret, params_json.as_bytes())
        .map_err(|e| format!("failed to encrypt upavatar params: {e}"))?;
    let enc_q: String = enc
        .bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect();

    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["file", "profile"])
        .unwrap_or_else(|| "https://tt-files-wpa.chat.zalo.me".to_string());
    let url = format!(
        "{}/api/profile/upavatar?zpw_ver={}&zpw_type={}&params={}",
        host.trim_end_matches('/'),
        proto_ctx.api_version,
        proto_ctx.api_type,
        enc_q
    );

    let boundary = format!("----ZalyAvatar{}", client_id);
    let mut body = Vec::with_capacity(jpeg.len() + 256);
    body.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"fileContent\"; filename=\"avatar.jpg\"\r\nContent-Type: image/jpeg\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(&jpeg);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    if !zalo_protocol::http::endpoints::is_trusted_zalo_service_host(&url) {
        return Err("untrusted profile upavatar host".into());
    }
    let client = ctx.api_http_client()?;
    let resp = client
        .post(&url)
        .header("origin", "https://chat.zalo.me")
        .header("referer", "https://chat.zalo.me/")
        .header("cookie", &parts.cookies)
        .header(
            "content-type",
            format!("multipart/form-data; boundary={boundary}"),
        )
        .body(body)
        .send()
        .await
        .map_err(|e| format!("upavatar request failed: {e}"))?;
    let raw = resp.text().await.unwrap_or_default();
    let mut parsed: Value = serde_json::from_str(&raw).unwrap_or_else(|_| json!({"raw": raw}));
    if let Some(enc_data) = parsed.get("data").and_then(Value::as_str)
        && let Ok(dec) = zalo_protocol::crypto::decode_aes_secret(&parts.secret, enc_data)
        && let Ok(dv) = serde_json::from_str::<Value>(&dec)
    {
        parsed["data"] = dv;
    }
    let ec = parsed
        .get("error_code")
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if ec != 0 {
        let msg = parsed
            .get("error_message")
            .and_then(Value::as_str)
            .unwrap_or("unable to update profile avatar");
        return Err(format!("{msg} (code {ec})"));
    }
    Ok(())
}

pub(crate) async fn resolve_user_profiles_batch(
    ctx: &EngineContext,
    uids: Vec<String>,
) -> HashMap<String, UserMini> {
    let guard = ctx.session_guard();
    let mut unique: Vec<String> = Vec::new();
    for u in uids {
        let t = u.trim();
        if !t.is_empty() && t != "0" && !unique.iter().any(|x| x == t) {
            unique.push(t.to_string());
        }
    }
    if unique.is_empty() {
        return HashMap::new();
    }
    let mut out: HashMap<String, UserMini> = HashMap::new();
    let mut missing: Vec<String> = Vec::new();

    if let Ok(cache) = ctx.presence_caches.user_mini.lock() {
        for id in &unique {
            if let Some(m) = cache.get(id) {
                out.insert(id.clone(), m.clone());
                if !looks_unresolved_uid_name(&m.name, id) && !m.avatar.is_empty() {
                    continue;
                }
            }
            missing.push(id.clone());
        }
    } else {
        missing = unique.clone();
    }

    if missing.is_empty() {
        return out;
    }

    let db_local = ctx.db.clone();
    let missing_local = missing.clone();
    let local_hits: HashMap<String, UserMini> = tokio::task::spawn_blocking(move || {
        let mut hits: HashMap<String, UserMini> = HashMap::new();
        let names = db_local.user_names();
        let convs = db_local.conversations();
        for c in convs {
            if missing_local.iter().any(|x| x == &c.id) {
                let av = clean_avatar_url(&c.avatar);
                let nm = if looks_unresolved_uid_name(&c.name, &c.id) {
                    String::new()
                } else {
                    c.name
                };
                if !nm.is_empty() || !av.is_empty() {
                    hits.insert(
                        c.id,
                        UserMini {
                            name: nm,
                            avatar: av,
                        },
                    );
                }
            }
        }
        for id in &missing_local {
            if let Some(n) = names.get(id)
                && !looks_unresolved_uid_name(n, id)
            {
                let e = hits.entry(id.clone()).or_default();
                if e.name.is_empty() {
                    e.name = n.trim().to_string();
                }
            }
        }
        hits
    })
    .await
    .unwrap_or_default();

    for (id, hit) in local_hits {
        if !ctx.check_session_guard(&guard) {
            return HashMap::new();
        }
        ctx.presence_caches
            .seed_user_mini(&id, "", &hit.name, &hit.avatar);
        let e = out.entry(id).or_default();
        if e.name.is_empty() && !hit.name.is_empty() {
            e.name = hit.name;
        }
        if e.avatar.is_empty() && !hit.avatar.is_empty() {
            e.avatar = hit.avatar;
        }
    }

    let need_remote: Vec<String> = missing
        .into_iter()
        .filter(|id| {
            out.get(id)
                .map(|m| looks_unresolved_uid_name(&m.name, id) || m.avatar.is_empty())
                .unwrap_or(true)
        })
        .collect();

    if need_remote.is_empty() {
        return out;
    }

    let bulk = user_profiles_bulk(ctx, &need_remote).await;
    if !ctx.check_session_guard(&guard) {
        return HashMap::new();
    }
    for (k, prof) in bulk {
        let nm = prof.name.trim().to_string();
        let av = clean_avatar_url(&prof.avatar);
        let uid = prof.uid.trim().to_string();
        ctx.presence_caches.seed_user_mini(&k, "", &nm, &av);
        if !uid.is_empty() && uid != k {
            ctx.presence_caches.seed_user_mini(&uid, "", &nm, &av);
        }
        let valid_nm = !looks_unresolved_uid_name(&nm, &k);
        if valid_nm || !av.is_empty() {
            let e = out.entry(k.clone()).or_default();
            if valid_nm {
                e.name = nm.clone();
            }
            if !av.is_empty() {
                e.avatar = av.clone();
            }
            if !uid.is_empty() && uid != "0" && uid != k {
                let ea = out.entry(uid).or_default();
                if valid_nm && ea.name.is_empty() {
                    ea.name = nm;
                }
                if !av.is_empty() && ea.avatar.is_empty() {
                    ea.avatar = av;
                }
            }
        }
    }

    let still_missing: Vec<String> = need_remote
        .into_iter()
        .filter(|id| {
            out.get(id)
                .map(|m| looks_unresolved_uid_name(&m.name, id) || m.avatar.is_empty())
                .unwrap_or(true)
        })
        .collect();
    if !still_missing.is_empty() {
        let group_bulk = group_member_profiles_bulk(ctx, &still_missing).await;
        if !ctx.check_session_guard(&guard) {
            return HashMap::new();
        }
        for (k, prof) in group_bulk {
            let nm = prof.name.trim().to_string();
            let av = clean_avatar_url(&prof.avatar);
            let uid = prof.uid.trim().to_string();
            ctx.presence_caches.seed_user_mini(&k, "", &nm, &av);
            if !uid.is_empty() && uid != k {
                ctx.presence_caches.seed_user_mini(&uid, "", &nm, &av);
            }
            let valid_nm = !looks_unresolved_uid_name(&nm, &k);
            if valid_nm || !av.is_empty() {
                let e = out.entry(k.clone()).or_default();
                if valid_nm {
                    e.name = nm.clone();
                }
                if !av.is_empty() {
                    e.avatar = av.clone();
                }
                if !uid.is_empty() && uid != "0" && uid != k {
                    let ea = out.entry(uid).or_default();
                    if valid_nm && ea.name.is_empty() {
                        ea.name = nm;
                    }
                    if !av.is_empty() && ea.avatar.is_empty() {
                        ea.avatar = av;
                    }
                }
            }
        }
    }

    let aliases = ctx.cached_aliases();
    if !aliases.is_empty() {
        for (k, m) in &mut out {
            if let Some(al) = aliases.get(k).map(|s| s.trim()).filter(|s| !s.is_empty()) {
                m.name = al.to_string();
                ctx.presence_caches.seed_user_mini(k, "", al, &m.avatar);
            }
        }
    }
    out.retain(|k, m| !looks_unresolved_uid_name(&m.name, k) || !m.avatar.is_empty());
    out
}

pub(crate) async fn get_last_online(ctx: &EngineContext, uid: &str) -> Result<Value, String> {
    if uid.trim().is_empty() {
        return Err("missing uid".to_string());
    }
    let parts = ctx.session_parts()?;
    let mut proto_ctx: Context = parts.ctx;
    proto_ctx.api_type = PC_API_TYPE;
    proto_ctx.api_version = PC_API_VERSION;
    let host = zalo_protocol::http::resolve_host(&ctx.service_map_value(), &["profile"])
        .unwrap_or_else(|| "https://tt-profile-wpa.chat.zalo.me".to_string());
    let v = zalo_protocol::http::pc_get_with_cookies(
        &proto_ctx,
        &parts.secret,
        &host,
        "/api/social/profile/lastOnline",
        &json!({ "uid": uid.trim(), "conv_type": 1, "imei": parts.imei }),
        Some(&parts.cookies),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(v.get("data").cloned().unwrap_or(v))
}

pub(crate) async fn friend_last_online_checked(
    ctx: &EngineContext,
    uid: &str,
) -> Result<Option<String>, String> {
    let guard = ctx.session_guard();
    let v = get_last_online(ctx, uid).await?;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    let show = match v
        .pointer("/settings/show_online_status")
        .or_else(|| v.pointer("/data/settings/show_online_status"))
    {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().unwrap_or(1) != 0,
        _ => true,
    };
    let res = if !show {
        None
    } else {
        let last_raw = v
            .get("lastOnline")
            .or_else(|| v.get("lastActionTime"))
            .or_else(|| v.pointer("/data/lastOnline"))
            .or_else(|| v.pointer("/data/lastActionTime"))
            .and_then(|x| {
                x.as_i64()
                    .or_else(|| x.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
            })
            .unwrap_or(0);
        format_last_online(last_raw, ctx.lang().is_en())
    };
    ctx.presence_caches.note_friend_presence(uid, res.clone());
    Ok(res)
}

pub(crate) async fn friend_last_online(ctx: &EngineContext, uid: &str) -> Option<String> {
    friend_last_online_checked(ctx, uid).await.ok().flatten()
}

pub(crate) async fn refresh_friends_presence_batch(
    ctx: &EngineContext,
    uids: Vec<String>,
) -> Vec<(String, Option<String>)> {
    let guard = ctx.session_guard();
    let mut todo: Vec<String> = Vec::new();
    for uid in uids {
        if uid.trim().is_empty()
            || ctx.presence_caches.cached_friend_presence(&uid).is_some()
            || todo.iter().any(|x| x == &uid)
        {
            continue;
        }
        todo.push(uid);
        if todo.len() >= 15 {
            break;
        }
    }
    if todo.is_empty() {
        return Vec::new();
    }
    let mut results = Vec::with_capacity(todo.len());
    for chunk in todo.chunks(5) {
        let mut set = tokio::task::JoinSet::new();
        for uid in chunk {
            let ctx_c = ctx.clone();
            let u = uid.clone();
            set.spawn(async move {
                let res = friend_last_online_checked(&ctx_c, &u).await;
                (u, res)
            });
        }
        while let Some(joined) = set.join_next().await {
            if !ctx.check_session_guard(&guard) {
                return Vec::new();
            }
            if let Ok((u, Ok(status_opt))) = joined {
                results.push((u, status_opt));
            }
        }
    }
    results
}

pub(crate) fn normalize_own_profile(raw: &Value, fallback_uid: &str) -> Value {
    let p = raw
        .pointer("/data/profile")
        .or_else(|| raw.get("profile"))
        .or_else(|| raw.get("data"))
        .cloned()
        .unwrap_or(Value::Null);
    let uid = id_text(
        p.get("userId")
            .or_else(|| p.get("uid"))
            .filter(|x| !id_text(Some(x)).is_empty()),
    );
    let uid = if uid.is_empty() {
        fallback_uid.to_string()
    } else {
        uid
    };
    let name = p
        .get("displayName")
        .or_else(|| p.get("zaloName"))
        .or_else(|| p.get("name"))
        .and_then(|x| x.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(&uid)
        .to_string();
    let avatar = clean_media_url(
        p.get("avatar")
            .or_else(|| p.get("avt"))
            .and_then(|x| x.as_str())
            .unwrap_or(""),
    );
    let global = p
        .get("globalId")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let status = p
        .get("status")
        .or_else(|| p.get("personalSignature"))
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let cover = clean_media_url(p.get("cover").and_then(|x| x.as_str()).unwrap_or(""));
    let gender = p.get("gender").and_then(|x| x.as_i64()).unwrap_or(0);
    let sdob = clean_sdob(
        p.get("sdob").and_then(|x| x.as_str()).unwrap_or(""),
        p.get("dob").and_then(|x| x.as_i64()),
    );
    let phone = p
        .get("phoneNumber")
        .or_else(|| p.get("phone"))
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    json!({
        "uid": uid,
        "global": global,
        "name": name,
        "avatar": avatar,
        "status": status,
        "cover": cover,
        "gender": gender,
        "sdob": sdob,
        "phone": phone,
    })
}

pub(crate) fn normalize_user_profile_json(v: &Value, fallback_uid: &str) -> (Value, bool) {
    let uid = id_text(v.get("userId").or_else(|| v.get("uid")));
    let uid = if uid.is_empty() {
        fallback_uid.to_string()
    } else {
        uid
    };
    let name = v
        .get("displayName")
        .or_else(|| v.get("zaloName"))
        .or_else(|| v.get("display_name"))
        .or_else(|| v.get("zalo_name"))
        .or_else(|| v.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&uid)
        .to_string();
    let zalo_name = v
        .get("zaloName")
        .or_else(|| v.get("zalo_name"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let avatar = clean_media_url(
        v.get("avatar")
            .or_else(|| v.get("avt"))
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let cover = clean_media_url(
        v.get("cover")
            .or_else(|| v.get("bgavatar"))
            .and_then(Value::as_str)
            .unwrap_or(""),
    );
    let status = v
        .get("status")
        .or_else(|| v.get("personalSignature"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let sdob = clean_sdob(
        v.get("sdob").and_then(Value::as_str).unwrap_or(""),
        v.get("dob").and_then(Value::as_i64),
    );
    let phone = v
        .get("phoneNumber")
        .or_else(|| v.get("phone"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_string();
    let gender = v.get("gender").and_then(Value::as_i64).unwrap_or(-1);
    let ftype = v.get("type").and_then(Value::as_i64).unwrap_or(0);
    let is_cloud = is_my_documents_profile(v);
    let name = if is_cloud {
        zalo_domain::model::resolve_cloud_display_name(&name, &uid)
    } else {
        name
    };
    let is_oa = !is_cloud && friend_is_oa(v, &name, ftype);
    let is_friend = v.get("isFr").and_then(Value::as_i64).unwrap_or(0) == 1;
    let online = v
        .get("isActiveWeb")
        .or_else(|| v.get("isActive"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        > 0;
    (
        json!({
            "uid": uid,
            "name": name,
            "zalo_name": zalo_name,
            "avatar": avatar,
            "cover": cover,
            "status": status,
            "sdob": sdob,
            "phone": phone,
            "gender": gender,
            "is_friend": is_friend,
            "online": online,
            "oa": is_oa,
            "cloud": is_cloud,
        }),
        is_cloud,
    )
}

#[cfg(test)]
pub(crate) fn merge_profile_extra(prof: &mut Value, extra: &Value) {
    let Some(dst) = prof.as_object_mut() else {
        return;
    };
    let src = extra
        .pointer("/data/profile")
        .or_else(|| extra.get("data"))
        .unwrap_or(extra);
    let Some(obj) = src.as_object() else {
        return;
    };
    let is_empty_field = |m: &serde_json::Map<String, Value>, k: &str| {
        m.get(k)
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .is_empty()
    };
    if is_empty_field(dst, "cover") {
        let cov = clean_media_url(
            obj.get("cover")
                .or_else(|| obj.get("bgavatar"))
                .and_then(Value::as_str)
                .unwrap_or(""),
        );
        if !cov.is_empty() {
            dst.insert("cover".into(), Value::String(cov));
        }
    }
    if is_empty_field(dst, "status") {
        let st = obj
            .get("status")
            .or_else(|| obj.get("personalSignature"))
            .or_else(|| obj.get("bio"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if !st.is_empty() {
            dst.insert("status".into(), Value::String(st));
        }
    }
    if is_empty_field(dst, "sdob") {
        let sd = clean_sdob(
            obj.get("sdob").and_then(Value::as_str).unwrap_or(""),
            obj.get("dob").and_then(Value::as_i64),
        );
        if !sd.is_empty() {
            dst.insert("sdob".into(), Value::String(sd));
        }
    }
    if is_empty_field(dst, "phone") {
        let ph = obj
            .get("phoneNumber")
            .or_else(|| obj.get("phone"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if !ph.is_empty() {
            dst.insert("phone".into(), Value::String(ph));
        }
    }
}

fn merge_profile_extra_typed(prof: &mut UserProfileDetail, extra: &Value) {
    let src = extra
        .pointer("/data/profile")
        .or_else(|| extra.get("data"))
        .unwrap_or(extra);
    let Some(obj) = src.as_object() else {
        return;
    };
    if prof.cover.trim().is_empty() {
        let cov = clean_media_url(
            obj.get("cover")
                .or_else(|| obj.get("bgavatar"))
                .and_then(Value::as_str)
                .unwrap_or(""),
        );
        if !cov.is_empty() {
            prof.cover = cov;
        }
    }
    if prof.status.trim().is_empty() {
        let st = obj
            .get("status")
            .or_else(|| obj.get("personalSignature"))
            .or_else(|| obj.get("bio"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if !st.is_empty() {
            prof.status = st;
        }
    }
    if prof.sdob.trim().is_empty() {
        let sd = clean_sdob(
            obj.get("sdob").and_then(Value::as_str).unwrap_or(""),
            obj.get("dob").and_then(Value::as_i64),
        );
        if !sd.is_empty() {
            prof.sdob = sd;
        }
    }
    if prof.phone.trim().is_empty() {
        let ph = obj
            .get("phoneNumber")
            .or_else(|| obj.get("phone"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_string();
        if !ph.is_empty() {
            prof.phone = ph;
        }
    }
}
