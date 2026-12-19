//! Local persistence for saved sticker packs, recent stickers, and legacy Zalo Desktop imports.

use std::path::{Path, PathBuf};

use serde_json::Value;
use zalo_domain::model::sticker::{PacksFile, RecentSticker, StickerHit, StickerPack};

use crate::context::EngineContext;
use crate::wire_mappers::sticker::packs_file_from_json;
use crate::wire_mappers::{num_of, str_of};

const RECENT_MAX: usize = 24;

fn try_packs_file(ctx: &EngineContext) -> Result<PathBuf, String> {
    Ok(ctx.try_account_data_dir()?.join("zaly-packs.json"))
}

fn read_packs_file(ctx: &EngineContext) -> Result<PacksFile, String> {
    let path = try_packs_file(ctx)?;
    match std::fs::read_to_string(path) {
        Ok(txt) => Ok(packs_file_from_json(&txt).unwrap_or_default()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(PacksFile::default()),
        Err(e) => Err(e.to_string()),
    }
}

fn write_packs_file(ctx: &EngineContext, f: &PacksFile) -> Result<(), String> {
    let path = try_packs_file(ctx)?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let txt = serde_json::to_string_pretty(f).map_err(|e| e.to_string())?;
    std::fs::write(path, txt).map_err(|e| e.to_string())
}

pub(crate) fn saved_packs(ctx: &EngineContext) -> Vec<StickerPack> {
    read_packs_file(ctx).unwrap_or_default().packs
}

pub(crate) fn recent_stickers(ctx: &EngineContext) -> Vec<RecentSticker> {
    read_packs_file(ctx).unwrap_or_default().recent
}

pub fn toggle_pack_in_list(list: Vec<StickerPack>, pack: &StickerPack) -> (Vec<StickerPack>, bool) {
    let existed = list.iter().any(|p| p.id == pack.id);
    let mut out = list;
    if existed {
        out.retain(|p| p.id != pack.id);
    } else {
        out.insert(0, pack.clone());
    }
    (out, !existed)
}

pub fn note_recent_in_list(
    list: Vec<RecentSticker>,
    id: i64,
    cat_id: i64,
    kind: i64,
) -> Vec<RecentSticker> {
    if id <= 0 {
        return list;
    }
    let mut out: Vec<RecentSticker> = list
        .into_iter()
        .filter(|r| r.id != id)
        .take(RECENT_MAX - 1)
        .collect();
    out.insert(0, RecentSticker { id, cat_id, kind });
    out
}

pub(crate) fn save_pack(ctx: &EngineContext, pack: &StickerPack) -> Result<(), String> {
    let mut f = read_packs_file(ctx)?;
    let (packs, _) = toggle_pack_in_list(f.packs, pack);
    f.packs = packs;
    write_packs_file(ctx, &f)
}

pub(crate) fn unsave_pack(ctx: &EngineContext, id: i64) -> Result<(), String> {
    let mut f = read_packs_file(ctx)?;
    f.packs.retain(|p| p.id != id);
    write_packs_file(ctx, &f)
}

pub(crate) fn reorder_saved_packs(
    ctx: &EngineContext,
    ordered: &[StickerPack],
) -> Result<(), String> {
    let mut f = read_packs_file(ctx)?;
    f.packs = ordered.to_vec();
    write_packs_file(ctx, &f)
}

pub(crate) fn note_recent(
    ctx: &EngineContext,
    id: i64,
    cat_id: i64,
    kind: i64,
) -> Vec<RecentSticker> {
    let Ok(mut f) = read_packs_file(ctx) else {
        return Vec::new();
    };
    f.recent = note_recent_in_list(f.recent, id, cat_id, kind);
    let _ = write_packs_file(ctx, &f);
    f.recent
}

pub fn pack_display_name(id: i64, mine: &[StickerPack], store: &[StickerPack]) -> String {
    if let Some(p) = mine.iter().find(|p| p.id == id)
        && !p.name.trim().is_empty()
    {
        return p.name.clone();
    }
    if let Some(p) = store.iter().find(|p| p.id == id)
        && !p.name.trim().is_empty()
    {
        return p.name.clone();
    }
    format!("Bộ {id}")
}

pub fn group_hits_by_pack(hits: &[StickerHit]) -> Vec<(i64, Vec<StickerHit>)> {
    let mut out: Vec<(i64, Vec<StickerHit>)> = Vec::new();
    for h in hits {
        if h.id <= 0 {
            continue;
        }
        let Some(group) = out.iter_mut().find(|(cat, _)| *cat == h.cat_id) else {
            out.push((h.cat_id, vec![h.clone()]));
            continue;
        };
        if !group.1.iter().any(|x| x.id == h.id) {
            group.1.push(h.clone());
        }
    }
    out
}

pub(crate) async fn import_local_packs(ctx: &EngineContext) -> Result<PacksFile, String> {
    let dir = ctx.data_dir.join("localstorage");
    let mut packs_map = serde_json::Map::new();
    let mut recent: Vec<Value> = Vec::new();
    let entries = std::fs::read_dir(&dir).map_err(|e| e.to_string())?;
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|x| x.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "localstorage"))
        .collect();
    files.sort();
    for f in files {
        let (p, r) = read_legacy_storage(&f);
        for (k, v) in p {
            packs_map.entry(k).or_insert(v);
        }
        for item in r {
            if recent.len() >= RECENT_MAX {
                break;
            }
            if !recent.contains(&item) {
                recent.push(item);
            }
        }
    }
    let packs = packs_map
        .into_iter()
        .filter_map(|(k, v)| {
            let id = k.parse::<i64>().ok()?;
            Some(StickerPack {
                id,
                name: str_of(&v, "name"),
                icon: crate::wire_mappers::sticker::sanitize_pack_url(&str_of(&v, "iconUrl")),
                cover: crate::wire_mappers::sticker::sanitize_pack_url(&str_of(&v, "thumbImg")),
                price: num_of(&v, "price"),
                total: num_of(&v, "totalImage"),
            })
        })
        .collect();
    let recent_typed = recent
        .into_iter()
        .filter_map(|v| serde_json::from_value::<RecentSticker>(v).ok())
        .collect();
    Ok(PacksFile {
        packs,
        recent: recent_typed,
    })
}

fn read_legacy_storage(path: &Path) -> (Vec<(String, Value)>, Vec<Value>) {
    let mut packs = Vec::new();
    let mut recent = Vec::new();
    let bytes = if let Ok(direct) = std::fs::read(path) {
        direct
    } else {
        let dir = std::env::temp_dir().join(format!(
            "zalo-import-{}-{}",
            std::process::id(),
            crate::media::nonce()
        ));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            if std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)
                .is_err()
            {
                return (packs, recent);
            }
        }
        #[cfg(not(unix))]
        {
            if std::fs::create_dir_all(&dir).is_err() {
                return (packs, recent);
            }
        }
        let tmp = dir.join("store.sqlite");
        let copied = {
            use std::io::Write as _;
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt as _;
                opts.mode(0o600);
            }
            if let Ok(src) = std::fs::read(path)
                && let Ok(mut dst) = opts.open(&tmp)
                && dst.write_all(&src).is_ok()
            {
                std::fs::read(&tmp).ok()
            } else {
                None
            }
        };
        let _ = std::fs::remove_dir_all(&dir);
        match copied {
            Some(b) => b,
            None => return (packs, recent),
        }
    };
    if let Some(txt) = read_item_text_bytes(&bytes, "zalo_my_packs")
        && let Ok(Value::Object(map)) = serde_json::from_str::<Value>(&txt)
    {
        for (k, v) in map {
            if k.parse::<i64>().is_ok_and(|id| id > 0) {
                packs.push((k, v));
            }
        }
    }
    if let Some(txt) = read_item_text_bytes(&bytes, "zalo_stickers")
        && let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(&txt)
    {
        recent.extend(arr);
    }
    (packs, recent)
}

fn read_item_text_bytes(bytes: &[u8], key: &str) -> Option<String> {
    let key_b = key.as_bytes();
    let pos = bytes.windows(key_b.len()).position(|w| w == key_b)?;
    let hay = &bytes[pos + key_b.len()..];
    let mut starts = Vec::new();
    for (i, &b) in hay.iter().enumerate() {
        if b == b'{' || b == b'[' {
            starts.push(i);
            if starts.len() >= 4 {
                break;
            }
        }
    }
    for start in starts {
        if let Some(s) = decode_at(&hay[start..]) {
            return Some(s);
        }
    }
    None
}

fn decode_at(slice: &[u8]) -> Option<String> {
    if slice.len() > 4 && slice[1] == 0 && slice[3] == 0 {
        let u16s: Vec<u16> = slice
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take_while(|&c| c != 0)
            .collect();
        let s = String::from_utf16_lossy(&u16s);
        if let Some(out) = longest_json_prefix(&s) {
            return Some(out);
        }
    }
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    longest_json_prefix(std::str::from_utf8(&slice[..end]).ok()?)
}

fn longest_json_prefix(s: &str) -> Option<String> {
    let mut best: Option<String> = None;
    let closers: Vec<usize> = s
        .char_indices()
        .filter(|(_, c)| *c == '}' || *c == ']')
        .map(|(i, c)| i + c.len_utf8())
        .collect();
    for end in closers.iter().rev().take(400) {
        let cand = &s[..*end];
        if serde_json::from_str::<Value>(cand).is_ok() {
            best = Some(cand.to_string());
            break;
        }
    }
    best
}

#[cfg(test)]
pub(crate) fn scan_local_packs(base: &Path) -> Vec<Value> {
    let mut packs: std::collections::BTreeMap<i64, Vec<i64>> = std::collections::BTreeMap::new();
    let Ok(accounts) = std::fs::read_dir(base) else {
        return Vec::new();
    };
    for acc in accounts.flatten() {
        let stickers = acc.path().join("sticker");
        let Ok(cats) = std::fs::read_dir(&stickers) else {
            continue;
        };
        for cat in cats.flatten() {
            let Ok(cat_id) = cat.file_name().to_string_lossy().parse::<i64>() else {
                continue;
            };
            if cat_id <= 0 {
                continue;
            }
            let Ok(ids) = std::fs::read_dir(cat.path()) else {
                continue;
            };
            let entry = packs.entry(cat_id).or_default();
            for id in ids.flatten() {
                if let Ok(sid) = id.file_name().to_string_lossy().parse::<i64>()
                    && sid > 0
                    && entry.len() < 60
                    && !entry.contains(&sid)
                {
                    entry.push(sid);
                }
            }
        }
    }
    packs
        .into_iter()
        .filter(|(_, ids)| !ids.is_empty())
        .map(|(cat, mut ids)| {
            ids.sort_unstable();
            serde_json::json!({ "catId": cat, "stickers": ids })
        })
        .collect()
}
