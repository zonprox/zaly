//! Conversation media archive extraction (`photos`, `files`, `links`).

use std::collections::HashSet;
use std::path::Path;

use serde_json::Value;
use zalo_domain::model::{MediaArchive, MediaFile, MediaLink, MediaPhoto};

use super::{local_saved_path, media_file_key};
use crate::context::EngineContext;

pub(crate) async fn thread_media(
    ctx: &EngineContext,
    thread_id: &str,
) -> Result<MediaArchive, String> {
    let guard = ctx.session_guard();
    let db = ctx.db.clone();
    let acct_dir = ctx.try_account_data_dir().ok();
    let tid = thread_id.to_string();
    let archive = tokio::task::spawn_blocking(move || -> Result<MediaArchive, String> {
        let mut rows = db.thread_media_rows(&tid, 1000)?;
        let link_rows = db.thread_plain_link_rows(&tid, 200)?;
        rows.extend(link_rows);
        rows.sort_by_key(|a| std::cmp::Reverse(a.3));
        let mut archive = media_from_rows_with_ts(rows, acct_dir.as_deref());
        for item in &mut archive.files {
            if item.href.is_empty() {
                continue;
            }
            let fk = media_file_key(&item.href);
            if let Some(lf) = db.lookup_local_file(&fk) {
                item.synced = true;
                item.local_path = lf.local_path;
            }
        }
        Ok(archive)
    })
    .await
    .map_err(|e| e.to_string())??;
    if !ctx.check_session_guard(&guard) {
        return Err("session changed".into());
    }
    Ok(archive)
}

#[cfg(test)]
pub(crate) fn media_from_rows(rows: Vec<(String, String, String)>) -> MediaArchive {
    let with_ts = rows.into_iter().map(|(a, b, c)| (a, b, c, 0i64)).collect();
    media_from_rows_with_ts(with_ts, None)
}

pub(crate) fn media_from_rows_with_ts(
    rows: Vec<(String, String, String, i64)>,
    data_dir: Option<&Path>,
) -> MediaArchive {
    let mut photos: Vec<MediaPhoto> = Vec::new();
    let mut files: Vec<MediaFile> = Vec::new();
    let mut links: Vec<MediaLink> = Vec::new();
    let mut seen_photo = HashSet::new();
    let mut seen_file = HashSet::new();
    let mut seen_link = HashSet::new();

    for (mt, text, content, ts) in rows {
        let c = serde_json::from_str::<Value>(&content).unwrap_or(Value::Null);
        match mt.as_str() {
            // GIFs (`chat.gif`) belong in Stickers/GIFs rather than Photos/Videos.
            "chat.photo" | "chat.doodle" | "chat.video.msg" | "chat.video" => {
                let thumb = crate::wire_mappers::sanitize_wire_http_url(
                    c.get("thumb").and_then(|x| x.as_str()).unwrap_or(""),
                );
                let raw_href = crate::wire_mappers::sanitize_wire_http_url(
                    c.get("href").and_then(|x| x.as_str()).unwrap_or(""),
                );
                let is_photo = matches!(mt.as_str(), "chat.photo" | "chat.doodle");
                let hd_candidate = if is_photo {
                    let params_val = match c.get("params") {
                        Some(Value::String(s)) => serde_json::from_str::<Value>(s).ok(),
                        Some(v @ Value::Object(_)) => Some(v.clone()),
                        _ => None,
                    };
                    let pick_http = |v: Option<&Value>, k: &str| -> Option<String> {
                        v.and_then(|o| o.get(k))
                            .and_then(|x| x.as_str())
                            .map(crate::wire_mappers::sanitize_wire_http_url)
                            .filter(|s| !s.is_empty())
                    };
                    pick_http(Some(&c), "hdUrl")
                        .or_else(|| pick_http(params_val.as_ref(), "hd"))
                        .or_else(|| pick_http(params_val.as_ref(), "hdUrl"))
                        .or_else(|| pick_http(Some(&c), "oriUrl"))
                        .or_else(|| pick_http(params_val.as_ref(), "oriUrl"))
                        .or_else(|| pick_http(Some(&c), "rawUrl"))
                        .or_else(|| pick_http(params_val.as_ref(), "rawUrl"))
                } else {
                    None
                };
                let href: &str = hd_candidate.as_deref().unwrap_or(&raw_href);
                let url = if !thumb.is_empty() {
                    thumb.clone()
                } else {
                    href.to_string()
                };
                if !url.is_empty() && seen_photo.insert(url.clone()) {
                    let href_out = if href.is_empty() {
                        url.clone()
                    } else {
                        href.to_string()
                    };
                    let thumb_out = if thumb.is_empty() { url.clone() } else { thumb };
                    photos.push(MediaPhoto {
                        url,
                        thumb: thumb_out,
                        href: href_out,
                        kind: mt,
                        ts,
                    });
                }
            }
            "share.file" | "chat.file" => {
                let title = c
                    .get("title")
                    .and_then(|x| x.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&text)
                    .to_string();
                let href = crate::wire_mappers::sanitize_wire_http_url(
                    c.get("href").and_then(|x| x.as_str()).unwrap_or(""),
                );
                let key = format!("{title}|{href}");
                let size = c
                    .get("params")
                    .and_then(|x| x.as_str())
                    .and_then(|s| serde_json::from_str::<Value>(s).ok())
                    .and_then(|p| p.get("fileSize").and_then(|x| x.as_i64()))
                    .or_else(|| c.get("fileSize").and_then(|x| x.as_i64()))
                    .unwrap_or(0);
                if !title.is_empty() && seen_file.insert(key) {
                    let ext = file_ext_badge(&title, &href);
                    let (synced, local_path) = data_dir
                        .and_then(|base| local_saved_path(base, &title, &href))
                        .map(|p| (true, p))
                        .unwrap_or((false, String::new()));
                    files.push(MediaFile {
                        title,
                        href,
                        size,
                        description: c
                            .get("description")
                            .and_then(|x| x.as_str())
                            .unwrap_or("")
                            .to_string(),
                        ts,
                        ext,
                        synced,
                        local_path,
                    });
                }
            }
            "chat.recommended" | "chat.list.action" | "chat.webcontent" | "chat.webcontent.v2" => {
                let href = crate::wire_mappers::sanitize_wire_http_url(
                    c.get("href").and_then(|x| x.as_str()).unwrap_or(""),
                );
                let action = c.get("action").and_then(|x| x.as_str()).unwrap_or("");
                if !href.is_empty()
                    && !action.to_ascii_lowercase().contains("call")
                    && seen_link.insert(href.clone())
                {
                    let title = c
                        .get("title")
                        .and_then(|x| x.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(&href)
                        .to_string();
                    let thumb = crate::wire_mappers::sanitize_wire_http_url(
                        c.get("thumb").and_then(|x| x.as_str()).unwrap_or(""),
                    );
                    links.push(MediaLink {
                        url: href.to_string(),
                        title,
                        host: host_of_url(&href),
                        thumb,
                        ts,
                    });
                }
            }
            _ => {
                for u in extract_http_urls(&text) {
                    if seen_link.insert(u.clone()) {
                        let host = host_of_url(&u);
                        links.push(MediaLink {
                            url: u.clone(),
                            title: u,
                            host,
                            thumb: String::new(),
                            ts,
                        });
                    }
                }
            }
        }
    }

    MediaArchive {
        photos,
        files,
        links,
    }
}

fn file_ext_badge(title: &str, href: &str) -> String {
    let from_title = Path::new(title)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty() && s.len() <= 5);
    if let Some(ext) = from_title {
        return ext;
    }
    if let Ok(u) = url::Url::parse(href)
        && let Some(ext) = Path::new(u.path())
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty() && s.len() <= 5)
    {
        return ext;
    }
    "FILE".to_string()
}

fn extract_http_urls(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for tok in text.split_whitespace() {
        let trimmed = tok.trim_matches(|c: char| {
            matches!(
                c,
                '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | ',' | ';'
            )
        });
        let clean = trimmed.trim_end_matches(['.', '!', '?']);
        if clean.len() > 10
            && let Ok(parsed) = url::Url::parse(clean)
            && matches!(parsed.scheme(), "https" | "http")
            && parsed.host_str().is_some()
            && parsed.username().is_empty()
            && parsed.password().is_none()
        {
            let clean_s = clean.to_string();
            if !out.contains(&clean_s) {
                out.push(clean_s);
            }
        }
    }
    out
}

fn host_of_url(raw: &str) -> String {
    url::Url::parse(raw)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_default()
}
