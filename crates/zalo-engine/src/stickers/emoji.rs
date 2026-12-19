//! Zalo emoji sprite sheet, coordinate lookup, cell cropping, tokenization, and `sbix` font source.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{Value, json};
use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::sticker::{EmojiEntry, EmojiFontSource, EmojiPack, EmojiPart};

use super::cache::{EmojiSpriteMeta, StickerCaches};
use crate::context::EngineContext;
use crate::media::image_dims;

const EMOJI_SHEET_IDLE_SECS: u64 = 15;
pub const EMOJI_HIDDEN: &[&str] = &[":-|", ":+", ";8", "/-jj", "/-JJ"];
pub const EMOJI_SKIP_RANGE: (usize, usize) = (87, 145);
pub const EMOJI_MAX_INDEX: usize = 1440;

const ZALO_NATIVE_SPRITES: &[(&str, &str)] = &[
    ("😂", ":))"),
    ("😄", ":D"),
    ("🙂", ":)"),
    ("😆", ":>"),
    ("😉", ";-)"),
    ("😎", "B-)"),
    ("🤑", "$-)"),
    ("😭", ":-(("),
    ("😢", ":')"),
    ("🙁", ":("),
    ("😣", ":~"),
    ("😮", ":o"),
    ("😲", ";o"),
    ("😛", ":P"),
    ("😜", ";p"),
    ("😗", ":3"),
    ("😘", ":*"),
    ("😳", ":$"),
    ("😐", ":|"),
    ("😏", ":v"),
    ("😶", ":x"),
    ("😴", ":z"),
    ("😪", "|-)"),
    ("😋", ":b"),
    ("😬", ":!"),
    ("😤", ":q"),
    ("😖", ":t"),
    ("😓", ":l"),
    ("🤪", ":-r"),
    ("😒", ":-<"),
    ("😵", ":-f"),
    ("😡", ":-h"),
    ("😫", "&-("),
    ("😠", "p-("),
    ("😑", ":--|"),
    ("🤔", ";?"),
    ("😱", ";!"),
    ("😰", ";s"),
    ("🤐", ";x"),
    ("😕", ";-/"),
    ("🙄", "--b"),
    ("😅", ":wipe"),
    ("🤭", ":-dig"),
    ("❤", "/-heart"),
    ("❤️", "/-heart"),
    ("💔", "/-break"),
    ("😍", "/-showlove"),
    ("🥰", "/-loveu"),
    ("👍", "/-strong"),
    ("👎", "/-weak"),
    ("👌", "/-ok"),
    ("✌", "/-v"),
    ("✌️", "/-v"),
    ("🙏", "/-thanks"),
    ("👊", "/-punch"),
    ("🙅", "/-no"),
    ("🌹", "/-rose"),
    ("🥀", "/-fade"),
    ("🍺", "/-beer"),
    ("☕", "/-coffee"),
    ("🎂", "/-cake"),
    ("🎁", "/-bd"),
    ("💣", "/-bome"),
    ("💩", "/-shit"),
    ("🚩", "/-flag"),
    ("⚡", "/-li"),
    ("🤝", "/-share"),
    ("🙇", "_()_"),
    ("👋", ":-bye"),
    ("👏", ":handclap"),
];

pub fn pick_sprite_asset(candidates: &[(String, Vec<u8>)]) -> Option<(usize, String, (u32, u32))> {
    let mut best: Option<(usize, String, (u32, u32), u64)> = None;
    let mut first_readable: Option<(usize, String)> = None;
    for (i, (mime, bytes)) in candidates.iter().enumerate() {
        if first_readable.is_none() && !bytes.is_empty() {
            first_readable = Some((i, mime.clone()));
        }
        if let Some(dims) = image_dims(bytes) {
            let area = dims.0 as u64 * dims.1 as u64;
            if best.as_ref().map(|(_, _, _, a)| area > *a).unwrap_or(true) {
                best = Some((i, mime.clone(), dims, area));
            }
        }
    }
    match best {
        Some((i, mime, dims, _)) => Some((i, mime, dims)),
        None => first_readable.map(|(i, mime)| (i, mime, (0, 0))),
    }
}

pub(crate) fn parse_pos_pct(raw: &str) -> Option<(f64, f64)> {
    let norm = raw.trim();
    if norm.is_empty() {
        return None;
    }
    if let Some(v) = norm.split_once('%') {
        let x: f64 = v.0.trim().parse().ok()?;
        let rest = v.1.trim_start();
        let y: f64 = rest.trim_end_matches('%').trim().parse().ok()?;
        return Some((x, y));
    }
    let (x, y) = norm.split_once([' ', '\t'])?;
    Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
}

pub fn sprite_grid(entries: &[EmojiEntry]) -> (usize, usize) {
    let mut xs: Vec<f64> = Vec::new();
    let mut ys: Vec<f64> = Vec::new();
    for e in entries {
        if let Some((x, y)) = parse_pos_pct(&e.pos) {
            xs.push(x);
            ys.push(y);
        }
    }
    let axis = |mut vals: Vec<f64>, fallback: usize| -> usize {
        vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        vals.dedup_by(|a, b| (*a - *b).abs() < 0.01);
        let step = vals
            .windows(2)
            .map(|w| w[1] - w[0])
            .filter(|d| *d > 0.01)
            .fold(f64::INFINITY, f64::min);
        if !step.is_finite() {
            return fallback;
        }
        (100.0 / step).round().clamp(1.0, 512.0) as usize + 1
    };
    (axis(xs, 51), axis(ys, 41))
}

pub fn sprite_bg_size(cols: usize) -> String {
    if cols <= 1 {
        return "5100% auto".to_string();
    }
    format!("{}% auto", 100 * cols)
}

pub fn emoji_group_label_with_lang(index: usize, lang: Lang) -> &'static str {
    let cats: [(usize, &str); 9] = [
        (0, t(lang, "Cảm xúc", "Smileys")),
        (86, t(lang, "Con người", "People")),
        (290, t(lang, "Tự nhiên", "Nature")),
        (437, t(lang, "Đồ ăn", "Food & Drink")),
        (504, t(lang, "Hoạt động", "Activities")),
        (561, t(lang, "Du lịch", "Travel")),
        (676, t(lang, "Đồ vật", "Objects")),
        (854, t(lang, "Biểu tượng", "Symbols")),
        (1124, t(lang, "Quốc gia", "Flags")),
    ];
    let mut label = cats[0].1;
    for (start, name) in cats {
        if index >= start {
            label = name;
        }
    }
    label
}

pub fn zalo_emoji_rows(entries: &[EmojiEntry]) -> Vec<(usize, String, String)> {
    let (skip_lo, skip_hi) = EMOJI_SKIP_RANGE;
    let mut out = Vec::new();
    for e in entries {
        if e.index == 0 || e.index > EMOJI_MAX_INDEX {
            continue;
        }
        if e.index >= skip_lo && e.index <= skip_hi {
            continue;
        }
        if EMOJI_HIDDEN.contains(&e.code.as_str()) {
            continue;
        }
        if e.pos.trim().is_empty() {
            continue;
        }
        out.push((e.index, e.code.clone(), e.pos.clone()));
        if out.len() >= EMOJI_MAX_INDEX {
            break;
        }
    }
    out
}

pub fn emoji_css(sprite: &str, bg_size: &str) -> String {
    let bg = if bg_size.trim().is_empty() {
        sprite_bg_size(51)
    } else {
        bg_size.to_string()
    };
    format!(":root{{--emoji-sprite:url(\"{sprite}\");--emoji-bg-size:{bg}}}")
}

pub fn emoji_lookup(map: &HashMap<String, String>, code: &str) -> Option<String> {
    if code.is_empty() {
        return None;
    }
    let trimmed = code.trim();
    let stripped = trimmed.replace('\u{fe0f}', "");
    let low = trimmed.to_ascii_lowercase();
    let hit = map
        .get(code)
        .or_else(|| map.get(trimmed))
        .or_else(|| map.get(&format!("{trimmed} ")))
        .or_else(|| map.get(&stripped))
        .or_else(|| map.get(&low));
    hit.map(|p| p.to_string()).filter(|p| !p.trim().is_empty())
}

pub(crate) async fn emoji_pack(ctx: &EngineContext) -> EmojiPack {
    if let Ok(rt) = ctx.sticker_caches.emoji_runtime.lock()
        && let Some(ref p) = rt.pack
    {
        return p.clone();
    }
    let _guard = ctx.sticker_caches.emoji_inflight.lock().await;
    if let Ok(rt) = ctx.sticker_caches.emoji_runtime.lock()
        && let Some(ref p) = rt.pack
    {
        return p.clone();
    }

    let mut entries: Vec<EmojiEntry> = Vec::new();
    if let Ok(v) = load_emoji_pack_raw(&ctx.data_dir) {
        let parsed = match v.get("map") {
            Some(Value::String(raw)) => serde_json::from_str::<Value>(raw).ok(),
            Some(other) => Some(other.clone()),
            None => None,
        };
        if let Some(Value::Object(obj)) = parsed {
            for (i, (code, pos)) in obj.into_iter().enumerate() {
                if let Some(pos) = pos.as_str() {
                    entries.push(EmojiEntry {
                        code,
                        pos: pos.to_string(),
                        index: i + 1,
                    });
                }
            }
        }
    }

    let mut cand_paths: Vec<PathBuf> = Vec::new();
    let mut candidates: Vec<(String, Vec<u8>)> = Vec::new();
    for path in zaly_assets::emoji::sprite_candidates(Some(&ctx.data_dir)) {
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        let mime = if path.extension().and_then(|e| e.to_str()) == Some("webp") {
            "image/webp"
        } else {
            "image/png"
        };
        cand_paths.push(path);
        candidates.push((mime.to_string(), bytes));
    }

    let mut new_meta: Option<EmojiSpriteMeta> = None;
    let (sprite, bg_size) = match pick_sprite_asset(&candidates) {
        Some((i, mime, dims)) => {
            let bytes = &candidates[i].1;
            let (cols, rows) = sprite_grid(&entries);
            if dims.0 > 0 && cols > 0 && rows > 0 {
                let cw = dims.0 as f64 / cols as f64;
                let ch = dims.1 as f64 / rows as f64;
                let drift = (cw - ch).abs() / cw.max(1.0);
                if drift > 0.15 {
                    tracing::warn!(
                        "[emoji] sprite {}x{} misaligned with map grid {cols}x{rows} ({drift:.0}%)",
                        dims.0,
                        dims.1
                    );
                }
            }
            let static_mime: &'static str = if mime == "image/webp" {
                "image/webp"
            } else {
                "image/png"
            };
            new_meta = Some(EmojiSpriteMeta {
                path: cand_paths[i].clone(),
                mime: static_mime,
                cols: cols as u32,
                rows: rows as u32,
            });
            let sprite_url = if ctx.is_zasset_enabled() {
                "zasset://localhost/emoji".to_string()
            } else {
                let mut out = format!("data:{mime};base64,");
                base64::engine::general_purpose::STANDARD.encode_string(bytes, &mut out);
                out
            };
            (sprite_url, sprite_bg_size(cols))
        }
        None => (String::new(), sprite_bg_size(51)),
    };

    let pack = if sprite.is_empty() {
        EmojiPack {
            sprite,
            entries: Vec::new(),
            bg_size,
        }
    } else {
        EmojiPack {
            sprite,
            entries,
            bg_size,
        }
    };

    if !pack.entries.is_empty() {
        let mut map: HashMap<String, String> = HashMap::with_capacity(pack.entries.len() + 96);
        for e in &pack.entries {
            map.insert(e.code.clone(), e.pos.clone());
            if e.code.contains('\u{fe0f}') {
                let stripped = e.code.replace('\u{fe0f}', "");
                map.entry(stripped).or_insert_with(|| e.pos.clone());
            } else if !e.code.is_ascii() {
                map.entry(format!("{}\u{fe0f}", e.code))
                    .or_insert_with(|| e.pos.clone());
            }
        }
        for &(uni, zalo_code) in ZALO_NATIVE_SPRITES {
            if let Some(pos) = emoji_lookup(&map, zalo_code) {
                map.insert(uni.to_string(), pos.clone());
                if !uni.contains('\u{fe0f}') {
                    map.insert(format!("{uni}\u{fe0f}"), pos);
                }
            }
        }
        if let Ok(mut rt) = ctx.sticker_caches.emoji_runtime.lock() {
            rt.pack = Some(pack.clone());
            rt.map = map;
            rt.rebuild_first_byte_index();
            rt.sprite_meta = new_meta;
        }
    }
    pack
}

pub(crate) fn emoji_loaded(ctx: &EngineContext) -> bool {
    ctx.sticker_caches
        .emoji_runtime
        .lock()
        .ok()
        .is_some_and(|rt| rt.pack.is_some())
}

pub(crate) fn emoji_sprite_bytes(ctx: &EngineContext) -> Option<(&'static str, Vec<u8>)> {
    let meta = ctx
        .sticker_caches
        .emoji_runtime
        .lock()
        .ok()
        .and_then(|rt| rt.sprite_meta.clone())?;
    let bytes = std::fs::read(&meta.path).ok()?;
    (!bytes.is_empty()).then_some((meta.mime, bytes))
}

pub(crate) fn emoji_cell_png_for_pos(ctx: &EngineContext, pos: &str) -> Option<Vec<u8>> {
    let meta = ctx
        .sticker_caches
        .emoji_runtime
        .lock()
        .ok()
        .and_then(|rt| rt.sprite_meta.clone())?;
    if meta.cols == 0 || meta.rows == 0 {
        return None;
    }
    let (xp, yp) = parse_pos_pct(pos)?;
    let col = ((xp / 100.0) * (meta.cols.saturating_sub(1) as f64))
        .round()
        .clamp(0.0, meta.cols.saturating_sub(1) as f64) as u32;
    let row = ((yp / 100.0) * (meta.rows.saturating_sub(1) as f64))
        .round()
        .clamp(0.0, meta.rows.saturating_sub(1) as f64) as u32;
    emoji_cell_png(ctx, col, row)
}

pub(crate) fn emoji_cell_url(ctx: &EngineContext, pos: &str) -> Option<String> {
    if !ctx.is_zasset_enabled() {
        return None;
    }
    let meta = ctx
        .sticker_caches
        .emoji_runtime
        .lock()
        .ok()
        .and_then(|rt| rt.sprite_meta.clone())?;
    if meta.cols == 0 || meta.rows == 0 {
        return None;
    }
    let (xp, yp) = parse_pos_pct(pos)?;
    let col = ((xp / 100.0) * (meta.cols.saturating_sub(1) as f64))
        .round()
        .clamp(0.0, meta.cols.saturating_sub(1) as f64) as u32;
    let row = ((yp / 100.0) * (meta.rows.saturating_sub(1) as f64))
        .round()
        .clamp(0.0, meta.rows.saturating_sub(1) as f64) as u32;
    Some(format!("zasset://localhost/ecell/{col}_{row}.png"))
}

pub(crate) fn emoji_cell_png(ctx: &EngineContext, col: u32, row: u32) -> Option<Vec<u8>> {
    let meta = ctx
        .sticker_caches
        .emoji_runtime
        .lock()
        .ok()
        .and_then(|rt| rt.sprite_meta.clone())?;
    if col >= meta.cols || row >= meta.rows || meta.cols == 0 || meta.rows == 0 {
        return None;
    }
    let cell_key = format!("{col}_{row}");
    if let Ok(guard) = ctx.sticker_caches.emoji_cells.lock()
        && let Some(b) = guard.get(&cell_key)
    {
        return Some(b.clone());
    }
    let disk_path = ctx
        .try_account_thumbs_dir()
        .ok()
        .map(|d| d.join("ecell").join(format!("{col}_{row}.png")));
    if let Some(ref p) = disk_path
        && let Ok(bytes) = std::fs::read(p)
        && !bytes.is_empty()
    {
        if let Ok(mut guard) = ctx.sticker_caches.emoji_cells.lock() {
            guard.insert(cell_key, bytes.clone());
        }
        return Some(bytes);
    }
    let (bytes, should_spawn_reaper) = {
        let mut rt = ctx.sticker_caches.emoji_runtime.lock().ok()?;
        if rt.sheet.is_none() {
            let raw = std::fs::read(&meta.path).ok()?;
            let img = image::load_from_memory(&raw).ok()?;
            rt.sheet = Some(img);
        }
        rt.last_used = Instant::now();
        let mut spawn_reaper = false;
        if !rt.reaper_active {
            rt.reaper_active = true;
            spawn_reaper = true;
        }
        let encoded = rt.sheet.as_ref().and_then(|sheet| {
            let cw = sheet.width() / meta.cols;
            let ch = sheet.height() / meta.rows;
            if cw == 0 || ch == 0 {
                return None;
            }
            let sub = sheet.crop_imm(col * cw, row * ch, cw, ch);
            let mut buf = std::io::Cursor::new(Vec::new());
            sub.write_to(&mut buf, image::ImageFormat::Png).ok()?;
            Some(buf.into_inner())
        });
        (encoded, spawn_reaper)
    };
    if should_spawn_reaper {
        spawn_emoji_sheet_reaper(Arc::clone(&ctx.sticker_caches));
    }
    let bytes = bytes?;
    if let Some(ref p) = disk_path {
        write_ecell_atomic(p, &bytes);
    }
    if let Ok(mut guard) = ctx.sticker_caches.emoji_cells.lock() {
        guard.insert(cell_key, bytes.clone());
    }
    Some(bytes)
}

fn spawn_emoji_sheet_reaper(caches: Arc<StickerCaches>) {
    let weak = Arc::downgrade(&caches);
    let spawned = std::thread::Builder::new()
        .name("emoji-sheet-reaper".to_string())
        .spawn(move || {
            let idle_limit = Duration::from_secs(EMOJI_SHEET_IDLE_SECS);
            loop {
                let Some(caches) = weak.upgrade() else {
                    return;
                };
                let sleep_for = {
                    let Ok(mut rt) = caches.emoji_runtime.lock() else {
                        return;
                    };
                    if rt.sheet.is_none() {
                        rt.reaper_active = false;
                        return;
                    }
                    let elapsed = rt.last_used.elapsed();
                    if elapsed >= idle_limit {
                        rt.sheet = None;
                        rt.reaper_active = false;
                        return;
                    }
                    idle_limit - elapsed
                };
                drop(caches);
                std::thread::sleep(sleep_for);
            }
        });
    if spawned.is_err()
        && let Ok(mut rt) = caches.emoji_runtime.lock()
    {
        rt.reaper_active = false;
    }
}

fn write_ecell_atomic(path: &Path, bytes: &[u8]) {
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let tmp = parent.join(format!(
        ".ecell.{}.{}.tmp",
        std::process::id(),
        crate::media::nonce()
    ));
    if std::fs::write(&tmp, bytes).is_ok() && std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

pub(crate) fn emoji_pos(ctx: &EngineContext, code: &str) -> Option<String> {
    let rt = ctx.sticker_caches.emoji_runtime.lock().ok()?;
    emoji_lookup(&rt.map, code)
}

pub(crate) fn emoji_unicode_for_pos(ctx: &EngineContext, pos: &str) -> Option<String> {
    let key = pos.trim();
    if key.is_empty() {
        return None;
    }
    let rt = ctx.sticker_caches.emoji_runtime.lock().ok()?;
    let pack = rt.pack.as_ref()?;
    pack.entries
        .iter()
        .find(|e| e.pos.trim() == key && !e.code.is_ascii())
        .map(|e| e.code.trim().to_string())
}

pub(crate) fn emoji_only_count(ctx: &EngineContext, text: &str) -> Option<usize> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let parts = tokenize_emoji(ctx, trimmed);
    let mut count = 0usize;
    for part in parts {
        match part {
            EmojiPart::Emoji { .. } => count += 1,
            EmojiPart::Text(s) => {
                if s.chars().any(|c| !c.is_whitespace() && c != '\u{fe0f}') {
                    return None;
                }
            }
        }
    }
    (1..=3).contains(&count).then_some(count)
}

fn is_emoji_sep_left(text: &str, i: usize, prev_was_emoji: bool) -> bool {
    if i == 0 || prev_was_emoji {
        return true;
    }
    text[..i]
        .chars()
        .next_back()
        .map(|c| c.is_whitespace() || !c.is_ascii())
        .unwrap_or(true)
}

fn is_emoji_sep_right(
    text: &str,
    end: usize,
    map: &HashMap<String, String>,
    first_byte_max_len: &[u8; 256],
) -> bool {
    if end >= text.len() {
        return true;
    }
    let rest = &text[end..];
    if let Some(ch) = rest.chars().next()
        && (ch.is_whitespace() || !ch.is_ascii())
    {
        return true;
    }
    let first = rest.as_bytes()[0];
    let max_len = (first_byte_max_len[first as usize] as usize).min(rest.len());
    for len in (1..=max_len).rev() {
        if rest.is_char_boundary(len) && map.contains_key(&rest[..len]) {
            return true;
        }
    }
    false
}

pub(crate) fn tokenize_emoji(ctx: &EngineContext, text: &str) -> Vec<EmojiPart> {
    let rt_guard = match ctx.sticker_caches.emoji_runtime.lock() {
        Ok(g) => g,
        Err(_) => return vec![EmojiPart::Text(text.to_string())],
    };
    if rt_guard
        .pack
        .as_ref()
        .map(|p| p.sprite.is_empty())
        .unwrap_or(true)
        || rt_guard.map.is_empty()
    {
        return vec![EmojiPart::Text(text.to_string())];
    }
    let map = &rt_guard.map;
    let first_byte_max_len = &rt_guard.first_byte_max_len;
    if !text.bytes().any(|b| first_byte_max_len[b as usize] > 0) {
        return vec![EmojiPart::Text(text.to_string())];
    }
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut text_start: Option<usize> = None;
    let mut i = 0;
    let mut prev_was_emoji = false;
    while i < text.len() {
        let mut hit: Option<(&str, usize)> = None;
        let max_len = (first_byte_max_len[bytes[i] as usize] as usize).min(text.len() - i);
        for len in (1..=max_len).rev() {
            if text.is_char_boundary(i + len)
                && let Some(end) = text.get(i..i + len)
                && map.contains_key(end)
            {
                if end.is_ascii()
                    && (!is_emoji_sep_left(text, i, prev_was_emoji)
                        || !is_emoji_sep_right(text, i + len, map, first_byte_max_len))
                {
                    continue;
                }
                hit = Some((end, len));
                break;
            }
        }
        match hit {
            Some((code, len)) => {
                if let Some(start) = text_start.take() {
                    out.push(EmojiPart::Text(text[start..i].to_string()));
                }
                out.push(EmojiPart::Emoji {
                    pos: map.get(code).cloned().unwrap_or_default(),
                });
                i += len;
                prev_was_emoji = true;
            }
            None => {
                if text_start.is_none() {
                    text_start = Some(i);
                }
                let ch = text[i..].chars().next().unwrap_or(' ');
                i += ch.len_utf8();
                prev_was_emoji = false;
            }
        }
    }
    if let Some(start) = text_start {
        out.push(EmojiPart::Text(text[start..].to_string()));
    }
    out
}

pub(crate) fn zalo_emoji_font_source(ctx: &EngineContext) -> Option<EmojiFontSource> {
    let cached = ctx.sticker_caches.emoji_runtime.lock().ok().and_then(|rt| {
        rt.sprite_meta
            .as_ref()
            .filter(|_| !rt.map.is_empty())
            .map(|m| (m.path.clone(), m.cols, m.rows, rt.map.clone()))
    });
    let (sprite_path, cols, rows, owned_map) = if let Some(hit) = cached {
        hit
    } else {
        let raw_map = zaly_assets::emoji::map_candidates(Some(&ctx.data_dir))
            .into_iter()
            .find_map(|p| std::fs::read_to_string(p).ok())?;
        let Value::Object(obj) = serde_json::from_str::<Value>(&raw_map).ok()? else {
            return None;
        };
        let mut entries = Vec::with_capacity(obj.len());
        let mut map: HashMap<String, String> = HashMap::with_capacity(obj.len() + 96);
        for (i, (code, pos)) in obj.into_iter().enumerate() {
            if let Some(pos_str) = pos.as_str() {
                map.insert(code.clone(), pos_str.to_string());
                if code.contains('\u{fe0f}') {
                    let stripped = code.replace('\u{fe0f}', "");
                    map.entry(stripped).or_insert_with(|| pos_str.to_string());
                }
                entries.push(EmojiEntry {
                    code,
                    pos: pos_str.to_string(),
                    index: i + 1,
                });
            }
        }
        for &(uni, zalo_code) in ZALO_NATIVE_SPRITES {
            if let Some(pos) = emoji_lookup(&map, zalo_code) {
                map.insert(uni.to_string(), pos.clone());
                if !uni.contains('\u{fe0f}') {
                    map.insert(format!("{uni}\u{fe0f}"), pos);
                }
            }
        }
        let mut cand_paths = Vec::new();
        let mut candidates = Vec::new();
        for path in zaly_assets::emoji::sprite_candidates(Some(&ctx.data_dir)) {
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            let mime = if path.extension().and_then(|e| e.to_str()) == Some("webp") {
                "image/webp"
            } else {
                "image/png"
            };
            cand_paths.push(path);
            candidates.push((mime.to_string(), bytes));
        }
        let (best_i, _, _) = pick_sprite_asset(&candidates)?;
        let (cols, rows) = sprite_grid(&entries);
        (cand_paths[best_i].clone(), cols as u32, rows as u32, map)
    };

    if cols == 0 || rows == 0 {
        return None;
    }
    let mut by_cp: HashMap<u32, (u32, u32)> = HashMap::with_capacity(owned_map.len());
    for (key, pos) in &owned_map {
        let stripped = key.replace('\u{fe0f}', "");
        let mut chars = stripped.chars();
        let Some(ch) = chars.next() else {
            continue;
        };
        if chars.next().is_some() || ch.is_ascii() {
            continue;
        }
        let Some((xp, yp)) = parse_pos_pct(pos) else {
            continue;
        };
        let col = ((xp / 100.0) * (cols.saturating_sub(1) as f64))
            .round()
            .clamp(0.0, cols.saturating_sub(1) as f64) as u32;
        let row = ((yp / 100.0) * (rows.saturating_sub(1) as f64))
            .round()
            .clamp(0.0, rows.saturating_sub(1) as f64) as u32;
        by_cp.insert(ch as u32, (col, row));
    }
    let mut list: Vec<(u32, u32, u32)> = by_cp.into_iter().map(|(cp, (c, r))| (cp, c, r)).collect();
    list.sort_unstable_by_key(|&(cp, _, _)| cp);
    Some((sprite_path, cols, rows, list))
}

fn load_emoji_pack_raw(data_dir: &Path) -> Result<Value, String> {
    let _ = std::fs::create_dir_all(data_dir);
    if let Some(v) = read_emoji_pack(data_dir) {
        return Ok(v);
    }
    if let Some(src) = zaly_assets::emoji::find_emoji_dir() {
        let dir = copy_emoji_assets(&src, data_dir).unwrap_or(src);
        if let Some(v) = read_emoji_pack(&dir) {
            return Ok(v);
        }
    }
    Err(
        "emoji bundle not found: expected emoji-sprite.png and emoji-map.json in data dir or app assets directory"
            .into(),
    )
}

pub(crate) fn read_emoji_pack(dir: &Path) -> Option<Value> {
    let sprite = dir.join("emoji-sprite.png");
    if !sprite.is_file() {
        return None;
    }
    let map = std::fs::read_to_string(dir.join("emoji-map.json")).ok()?;
    if map.trim().is_empty() {
        return None;
    }
    Some(json!({
        "sprite": sprite.to_string_lossy(),
        "map": map,
    }))
}

pub(crate) fn copy_emoji_assets(src: &Path, data_dir: &Path) -> Option<PathBuf> {
    std::fs::create_dir_all(data_dir).ok()?;
    let sprite = src.join("emoji-sprite.png");
    let map = src.join("emoji-map.json");
    if !sprite.is_file() || !map.is_file() {
        return None;
    }
    std::fs::copy(&sprite, data_dir.join("emoji-sprite.png")).ok()?;
    std::fs::copy(&map, data_dir.join("emoji-map.json")).ok()?;
    Some(data_dir.to_path_buf())
}
