//! Pure-Rust OpenType `sbix` color emoji font builder (`family = "Zalo Emoji"`) from
//! `zaly_assets::emoji` (`emoji-sprite.png` + `emoji-map.json`).
//!
//! Ensures GPUI text inputs (`composer` typing `:D`, `:)`, `:))`, `/-heart`…, search boxes,
//! selectable text) render authentic Zalo emojis rather than falling back to system emoji fonts.
//! The generated font is cached at `<data_dir>/thumbs/zalo-emoji-v3.ttf` (~2–3 MB).

use std::collections::HashMap;
use std::io::{Cursor, Read as _};
use std::path::Path;

use image::imageops::FilterType;
use serde_json::Value;
use zalo_domain::model::sticker::{EmojiEntry, EmojiFontSource};

use crate::paths::emoji_font_path;
use crate::process::write_atomic_private;

/// Maximum permitted sprite image file size (32 MiB).
pub const MAX_EMOJI_SPRITE_BYTES: u64 = 32 * 1024 * 1024;
/// Maximum permitted emoji map JSON file size (4 MiB).
pub const MAX_EMOJI_MAP_BYTES: u64 = 4 * 1024 * 1024;
/// Maximum permitted sprite sheet width/height in pixels.
pub const MAX_EMOJI_SPRITE_DIM: u32 = 8_192;
/// Maximum permitted cached TTF font file size (32 MiB).
pub const MAX_EMOJI_FONT_CACHE_BYTES: u64 = 32 * 1024 * 1024;

const FAMILY_NAME: &str = "Zalo Emoji";
const SUBFAMILY_NAME: &str = "Regular";
const POSTSCRIPT_NAME: &str = "ZaloEmoji";
const UNITS_PER_EM: u16 = 1024;
const ASCENDER: i16 = 896;
const DESCENDER: i16 = -128;
const STRIKE_PPEM: u16 = 48;
/// Slightly lower baseline so the 48x48 emoji cell sits vertically centered in `Input`.
const SBIX_ORIGIN_Y: i16 = -6;

/// Prefer Zalo's native emoticon sprite set (rows 82%–84%) for familiar expressions
/// so they render consistently using Zalo's emoticon set instead of system Unicode glyphs.
#[rustfmt::skip]
const ZALO_NATIVE_SPRITES: &[(&str, &str)] = &[
    ("😂", ":))"), ("😄", ":D"), ("🙂", ":)"), ("😆", ":>"), ("😉", ";-)"), ("😎", "B-)"),
    ("🤑", "$-)"), ("😭", ":-(("), ("😢", ":')"), ("🙁", ":("), ("😣", ":~"), ("😮", ":o"),
    ("😲", ";o"), ("😛", ":P"), ("😜", ";p"), ("😗", ":3"), ("😘", ":*"), ("😳", ":$"),
    ("😐", ":|"), ("😏", ":v"), ("😶", ":x"), ("😴", ":z"), ("😪", "|-)"), ("😋", ":b"),
    ("😬", ":!"), ("😤", ":q"), ("😖", ":t"), ("😓", ":l"), ("🤪", ":-r"), ("😒", ":-<"),
    ("😵", ":-f"), ("😡", ":-h"), ("😫", "&-("), ("😠", "p-("), ("😑", ":--|"), ("🤔", ";?"),
    ("😱", ";!"), ("😰", ";s"), ("🤐", ";x"), ("😕", ";-/"), ("🙄", "--b"), ("😅", ":wipe"),
    ("🤭", ":-dig"), ("❤", "/-heart"), ("❤️", "/-heart"), ("💔", "/-break"),
    ("😍", "/-showlove"), ("🥰", "/-loveu"), ("👍", "/-strong"), ("👎", "/-weak"),
    ("👌", "/-ok"), ("✌", "/-v"), ("✌️", "/-v"), ("🙏", "/-thanks"), ("👊", "/-punch"),
    ("🙅", "/-no"), ("🌹", "/-rose"), ("🥀", "/-fade"), ("🍺", "/-beer"), ("☕", "/-coffee"),
    ("🎂", "/-cake"), ("🎁", "/-bd"), ("💣", "/-bome"), ("💩", "/-shit"), ("🚩", "/-flag"),
    ("⚡", "/-li"), ("🤝", "/-share"), ("🙇", "_()_"), ("👋", ":-bye"), ("👏", ":handclap"),
];

/// Extract the bundled Zalo emoji asset bundle (`emoji-map.json` + `emoji-sprite.png`) into
/// `dir` (`<data_dir>`) if not already present on disk.
pub fn ensure_bundled_emoji_assets_in(dir: &Path) {
    let map_path = dir.join("emoji-map.json");
    let sprite_path = dir.join("emoji-sprite.png");
    let map_ok = std::fs::symlink_metadata(&map_path)
        .is_ok_and(|md| !md.file_type().is_symlink() && md.is_file());
    let sprite_ok = std::fs::symlink_metadata(&sprite_path)
        .is_ok_and(|md| !md.file_type().is_symlink() && md.is_file());
    if map_ok && sprite_ok {
        return;
    }
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    if !map_ok {
        let _ = write_atomic_private(&map_path, zaly_assets::emoji::MAP_JSON);
    }
    if !sprite_ok {
        let _ = write_atomic_private(&sprite_path, zaly_assets::emoji::SPRITE_PNG);
    }
}

/// Get `sbix` TTF font bytes for `"Zalo Emoji"` (read disk cache or synthesize from embedded
/// bundled assets).
pub fn ensure_zalo_emoji_font_bytes(data_dir: Option<&Path>) -> Option<Vec<u8>> {
    let cache_path = data_dir.map(emoji_font_path);
    if let Some(ref p) = cache_path
        && let Ok(md) = std::fs::symlink_metadata(p)
        && !md.file_type().is_symlink()
        && md.is_file()
        && md.len() <= MAX_EMOJI_FONT_CACHE_BYTES
        && let Ok(bytes) = std::fs::read(p)
        && bytes.len() > 16_384
        && bytes.starts_with(&[0x00, 0x01, 0x00, 0x00])
    {
        return Some(bytes);
    }

    // Prefer embedded bundled assets directly instead of reading untrusted disk sprites.
    let bytes = if let Some((cols, rows, mappings)) =
        parse_emoji_mappings(zaly_assets::emoji::MAP_JSON_STR)
        && let Some(built) =
            build_sbix_ttf_from_bytes(zaly_assets::emoji::SPRITE_PNG, cols, rows, &mappings)
    {
        built
    } else if let Some((sprite_path, cols, rows, mappings)) = zalo_emoji_font_source(data_dir) {
        build_sbix_ttf(&sprite_path, cols, rows, &mappings)?
    } else {
        return None;
    };
    if let Some(ref p) = cache_path {
        write_atomic(p, &bytes);
    }
    Some(bytes)
}

fn write_atomic(path: &Path, bytes: &[u8]) {
    let _ = write_atomic_private(path, bytes);
}

fn image_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    let png_sig: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() >= 24 && bytes[..8] == png_sig {
        let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
        let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
        return (w > 0 && h > 0).then_some((w, h));
    }
    if bytes.len() >= 25 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let tag = &bytes[12..16];
        if tag == b"VP8X" && bytes.len() >= 30 {
            let u24 = |b: &[u8]| b[0] as u32 | (b[1] as u32) << 8 | (b[2] as u32) << 16;
            let w = u24(&bytes[24..27]) + 1;
            let h = u24(&bytes[27..30]) + 1;
            return (w > 0 && h > 0).then_some((w, h));
        }
        if tag == b"VP8 " && bytes.len() >= 30 && bytes[23..26] == [0x9D, 0x01, 0x2A] {
            let w = u16::from_le_bytes(bytes[26..28].try_into().ok()?) & 0x3FFF;
            let h = u16::from_le_bytes(bytes[28..30].try_into().ok()?) & 0x3FFF;
            return (w > 0 && h > 0).then_some((w as u32, h as u32));
        }
        if tag == b"VP8L" && bytes.len() >= 25 && bytes[20] == 0x2F {
            let b = [bytes[21], bytes[22], bytes[23], bytes[24]];
            let w = 1 + (b[0] as u32 | ((b[1] as u32 & 0x3F) << 8));
            let h = 1 + ((b[1] as u32 >> 6) | (b[2] as u32) << 2 | ((b[3] as u32 & 0x0F) << 10));
            return (w > 0 && h > 0).then_some((w, h));
        }
    }
    None
}

fn read_bounded_regular_file(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    let md = std::fs::symlink_metadata(path).ok()?;
    if md.file_type().is_symlink() || !md.is_file() || md.len() == 0 || md.len() > max_bytes {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity((md.len() as usize).min(64 * 1024));
    file.take(max_bytes + 1).read_to_end(&mut buf).ok()?;
    if buf.is_empty() || (buf.len() as u64) > max_bytes {
        return None;
    }
    Some(buf)
}

fn pick_highest_res_sprite(paths: Vec<std::path::PathBuf>) -> Option<std::path::PathBuf> {
    let mut best: Option<(std::path::PathBuf, u64)> = None;
    let mut first_readable: Option<std::path::PathBuf> = None;
    for path in paths {
        let Ok(md) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if md.file_type().is_symlink()
            || !md.is_file()
            || md.len() == 0
            || md.len() > MAX_EMOJI_SPRITE_BYTES
        {
            continue;
        }
        let Ok(file) = std::fs::File::open(&path) else {
            continue;
        };
        let mut header = [0u8; 64];
        let Ok(n) = file.take(64).read(&mut header) else {
            continue;
        };
        if n == 0 {
            continue;
        }
        if first_readable.is_none() {
            first_readable = Some(path.clone());
        }
        if let Some((w, h)) = image_dims(&header[..n])
            && w <= MAX_EMOJI_SPRITE_DIM
            && h <= MAX_EMOJI_SPRITE_DIM
        {
            let area = w as u64 * h as u64;
            if best.as_ref().map(|(_, a)| area > *a).unwrap_or(true) {
                best = Some((path, area));
            }
        }
    }
    best.map(|(p, _)| p).or(first_readable)
}

fn parse_pos_pct(raw: &str) -> Option<(f64, f64)> {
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

fn sprite_grid(entries: &[EmojiEntry]) -> (u32, u32) {
    let mut xs: Vec<f64> = Vec::new();
    let mut ys: Vec<f64> = Vec::new();
    for e in entries {
        if let Some((x, y)) = parse_pos_pct(&e.pos) {
            xs.push(x);
            ys.push(y);
        }
    }
    let axis = |mut vals: Vec<f64>, fallback: u32| -> u32 {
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
        (100.0 / step).round().clamp(1.0, 512.0) as u32 + 1
    };
    (axis(xs, 51), axis(ys, 41))
}

fn emoji_lookup(map: &HashMap<String, String>, code: &str) -> Option<String> {
    if code.is_empty() {
        return None;
    }
    let trimmed = code.trim();
    let stripped = trimmed.replace('\u{fe0f}', "");
    let low = trimmed.to_ascii_lowercase();
    map.get(code)
        .or_else(|| map.get(trimmed))
        .or_else(|| map.get(&format!("{trimmed} ")))
        .or_else(|| map.get(&stripped))
        .or_else(|| map.get(&low))
        .cloned()
        .filter(|p| !p.trim().is_empty())
}

type SpriteGridMapping = (u32, u32, Vec<(u32, u32, u32)>);

fn parse_emoji_mappings(raw_map: &str) -> Option<SpriteGridMapping> {
    let Value::Object(obj) = serde_json::from_str::<Value>(raw_map).ok()? else {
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
    let (cols, rows) = sprite_grid(&entries);
    if cols == 0 || rows == 0 {
        return None;
    }
    let mut by_cp: HashMap<u32, (u32, u32)> = HashMap::with_capacity(map.len());
    for (key, pos) in &map {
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
    Some((cols, rows, list))
}

/// Synchronous source data for the `sbix` color font generator `"Zalo Emoji"`:
/// returns `(sprite_path, cols, rows, vec<(codepoint_u32, col, row)>)` with all
/// `ZALO_NATIVE_SPRITES` pre-prioritized (`:D`->😄, `:)`->🙂, `:))`->😂, `/-heart`->❤…).
pub fn zalo_emoji_font_source(data_dir: Option<&Path>) -> Option<EmojiFontSource> {
    let raw_map = zaly_assets::emoji::map_candidates(data_dir)
        .into_iter()
        .find_map(|p| {
            read_bounded_regular_file(&p, MAX_EMOJI_MAP_BYTES)
                .and_then(|b| String::from_utf8(b).ok())
        })
        .unwrap_or_else(|| zaly_assets::emoji::MAP_JSON_STR.to_string());
    let (cols, rows, list) = parse_emoji_mappings(&raw_map)?;
    let sprite_path = pick_highest_res_sprite(zaly_assets::emoji::sprite_candidates(data_dir))?;
    Some((sprite_path, cols, rows, list))
}

/// Pack a TrueType/OpenType font with an `sbix` color table from the sprite image path + list of
/// `(codepoint_u32, col, row)` sorted ascending by codepoint.
pub fn build_sbix_ttf(
    sprite_path: &Path,
    cols: u32,
    rows: u32,
    mappings: &[(u32, u32, u32)],
) -> Option<Vec<u8>> {
    let raw = read_bounded_regular_file(sprite_path, MAX_EMOJI_SPRITE_BYTES)?;
    build_sbix_ttf_from_bytes(&raw, cols, rows, mappings)
}

/// Pack a TrueType/OpenType font with an `sbix` color table from encoded sprite bytes.
pub fn build_sbix_ttf_from_bytes(
    sprite_bytes: &[u8],
    cols: u32,
    rows: u32,
    mappings: &[(u32, u32, u32)],
) -> Option<Vec<u8>> {
    if cols == 0
        || rows == 0
        || mappings.is_empty()
        || sprite_bytes.is_empty()
        || (sprite_bytes.len() as u64) > MAX_EMOJI_SPRITE_BYTES
    {
        return None;
    }
    if let Some((w, h)) = image_dims(sprite_bytes)
        && (w > MAX_EMOJI_SPRITE_DIM || h > MAX_EMOJI_SPRITE_DIM)
    {
        return None;
    }
    let mut reader = image::ImageReader::new(Cursor::new(sprite_bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_EMOJI_SPRITE_DIM);
    limits.max_image_height = Some(MAX_EMOJI_SPRITE_DIM);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let sheet = reader.decode().ok()?;
    let cw = sheet.width() / cols;
    let ch = sheet.height() / rows;
    if cw == 0 || ch == 0 {
        return None;
    }

    // Glyph 0 = `.notdef` (empty).
    // Glyph 1 = empty placeholder slot mapped to `'m'` (`U+006D`) so CosmicTextSystem admits
    // the font into the user fallback chain without overriding Latin glyphs.
    let mut cell_to_gid: HashMap<(u32, u32), u16> = HashMap::new();
    let mut glyph_pngs: Vec<Vec<u8>> = Vec::new();
    let mut cp_to_gid: Vec<(u32, u16)> = Vec::with_capacity(mappings.len() + 1);
    cp_to_gid.push(('m' as u32, 1));

    for &(cp, col, row) in mappings {
        if col >= cols || row >= rows || cp == 0 || cp > 0x10_FFFF || cp == ('m' as u32) {
            continue;
        }
        let gid = if let Some(&existing) = cell_to_gid.get(&(col, row)) {
            existing
        } else {
            if glyph_pngs.len() >= 65_000 {
                break;
            }
            let sub = sheet.crop_imm(col * cw, row * ch, cw, ch);
            let scaled = if cw != STRIKE_PPEM as u32 || ch != STRIKE_PPEM as u32 {
                sub.resize_exact(STRIKE_PPEM as u32, STRIKE_PPEM as u32, FilterType::Triangle)
            } else {
                sub
            };
            let mut buf = Cursor::new(Vec::new());
            scaled.write_to(&mut buf, image::ImageFormat::Png).ok()?;
            let next_gid = (glyph_pngs.len() + 2) as u16;
            glyph_pngs.push(buf.into_inner());
            cell_to_gid.insert((col, row), next_gid);
            next_gid
        };
        cp_to_gid.push((cp, gid));
    }

    if glyph_pngs.is_empty() || cp_to_gid.len() <= 1 {
        return None;
    }
    cp_to_gid.sort_unstable_by_key(|&(cp, _)| cp);
    cp_to_gid.dedup_by_key(|x| x.0);

    let num_glyphs = (glyph_pngs.len() + 2) as u16;

    let head = build_head();
    let hhea = build_hhea(num_glyphs);
    let maxp = build_maxp(num_glyphs);
    let os2 = build_os2();
    let hmtx = build_hmtx(num_glyphs);
    let name = build_name();
    let post = build_post();
    let cmap = build_cmap(&cp_to_gid);
    let loca = vec![0u8; (num_glyphs as usize + 1) * 4];
    let glyf = vec![0u8; 4];
    let sbix = build_sbix(num_glyphs, &glyph_pngs);

    let mut tables: Vec<([u8; 4], Vec<u8>)> = vec![
        (*b"OS/2", os2),
        (*b"cmap", cmap),
        (*b"glyf", glyf),
        (*b"head", head),
        (*b"hhea", hhea),
        (*b"hmtx", hmtx),
        (*b"loca", loca),
        (*b"maxp", maxp),
        (*b"name", name),
        (*b"post", post),
        (*b"sbix", sbix),
    ];
    tables.sort_by_key(|(tag, _)| *tag);

    Some(assemble_sfnt(&tables))
}

fn push_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn push_i16(out: &mut Vec<u8>, v: i16) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn push_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn build_head() -> Vec<u8> {
    let mut b = Vec::with_capacity(54);
    push_u32(&mut b, 0x0001_0000);
    push_u32(&mut b, 0x0001_0000);
    push_u32(&mut b, 0);
    push_u32(&mut b, 0x5F0F_3CF5);
    push_u16(&mut b, 0x000B);
    push_u16(&mut b, UNITS_PER_EM);
    b.extend_from_slice(&0i64.to_be_bytes());
    b.extend_from_slice(&0i64.to_be_bytes());
    push_i16(&mut b, 0);
    push_i16(&mut b, DESCENDER);
    push_i16(&mut b, UNITS_PER_EM as i16);
    push_i16(&mut b, ASCENDER);
    push_u16(&mut b, 0);
    push_u16(&mut b, 8);
    push_i16(&mut b, 2);
    push_i16(&mut b, 1);
    push_i16(&mut b, 0);
    b
}

fn build_hhea(num_glyphs: u16) -> Vec<u8> {
    let mut b = Vec::with_capacity(36);
    push_u32(&mut b, 0x0001_0000);
    push_i16(&mut b, ASCENDER);
    push_i16(&mut b, DESCENDER);
    push_i16(&mut b, 0);
    push_u16(&mut b, UNITS_PER_EM);
    push_i16(&mut b, 0);
    push_i16(&mut b, 0);
    push_i16(&mut b, UNITS_PER_EM as i16);
    push_i16(&mut b, 1);
    push_i16(&mut b, 0);
    push_i16(&mut b, 0);
    for _ in 0..4 {
        push_i16(&mut b, 0);
    }
    push_i16(&mut b, 0);
    push_u16(&mut b, num_glyphs);
    b
}

fn build_maxp(num_glyphs: u16) -> Vec<u8> {
    let mut b = Vec::with_capacity(32);
    push_u32(&mut b, 0x0001_0000);
    push_u16(&mut b, num_glyphs);
    for _ in 0..13 {
        push_u16(&mut b, 0);
    }
    b
}

fn build_os2() -> Vec<u8> {
    let mut b = Vec::with_capacity(96);
    push_u16(&mut b, 4);
    push_i16(&mut b, UNITS_PER_EM as i16);
    push_u16(&mut b, 400);
    push_u16(&mut b, 5);
    push_u16(&mut b, 0);
    push_i16(&mut b, 512);
    push_i16(&mut b, 512);
    push_i16(&mut b, 0);
    push_i16(&mut b, 128);
    push_i16(&mut b, 512);
    push_i16(&mut b, 512);
    push_i16(&mut b, 0);
    push_i16(&mut b, 384);
    push_i16(&mut b, 50);
    push_i16(&mut b, 300);
    push_i16(&mut b, 0);
    b.extend_from_slice(&[0u8; 10]);
    push_u32(&mut b, 0);
    push_u32(&mut b, 0x0200_0000);
    push_u32(&mut b, 0);
    push_u32(&mut b, 0);
    b.extend_from_slice(b"ZALX");
    push_u16(&mut b, 0x0040);
    push_u16(&mut b, 0x0020);
    push_u16(&mut b, 0xFFFF);
    push_i16(&mut b, ASCENDER);
    push_i16(&mut b, DESCENDER);
    push_i16(&mut b, 0);
    push_u16(&mut b, ASCENDER as u16);
    push_u16(&mut b, (-DESCENDER) as u16);
    push_u32(&mut b, 1);
    push_u32(&mut b, 0);
    push_i16(&mut b, 512);
    push_i16(&mut b, 768);
    push_u16(&mut b, 0);
    push_u16(&mut b, 0x0020);
    push_u16(&mut b, 1);
    b
}

fn build_hmtx(num_glyphs: u16) -> Vec<u8> {
    let mut b = Vec::with_capacity(num_glyphs as usize * 4);
    for gid in 0..num_glyphs {
        let adv = if gid <= 1 { 512 } else { 1120 };
        let lsb = if gid <= 1 { 0 } else { 48 };
        push_u16(&mut b, adv);
        push_i16(&mut b, lsb);
    }
    b
}

fn build_name() -> Vec<u8> {
    let entries: &[(u16, &str)] = &[
        (1, FAMILY_NAME),
        (2, SUBFAMILY_NAME),
        (3, "Zaly:ZaloEmoji:2.0"),
        (4, FAMILY_NAME),
        (5, "Version 2.0"),
        (6, POSTSCRIPT_NAME),
        (16, FAMILY_NAME),
        (17, SUBFAMILY_NAME),
    ];

    let mut records: Vec<(u16, u16, u16, u16, Vec<u8>)> = Vec::new();
    for &(name_id, text) in entries {
        let utf16: Vec<u8> = text.encode_utf16().flat_map(|u| u.to_be_bytes()).collect();
        records.push((0, 3, 0, name_id, utf16.clone()));
        records.push((3, 1, 0x0409, name_id, utf16));
    }
    records.sort_by_key(|r| (r.0, r.1, r.2, r.3));

    let count = records.len() as u16;
    let string_offset = 6u16 + count * 12;
    let mut b = Vec::new();
    push_u16(&mut b, 0);
    push_u16(&mut b, count);
    push_u16(&mut b, string_offset);

    let mut storage = Vec::new();
    for (plat, enc, lang, nid, data) in records {
        let off = storage.len() as u16;
        let len = data.len() as u16;
        storage.extend_from_slice(&data);
        push_u16(&mut b, plat);
        push_u16(&mut b, enc);
        push_u16(&mut b, lang);
        push_u16(&mut b, nid);
        push_u16(&mut b, len);
        push_u16(&mut b, off);
    }
    b.extend_from_slice(&storage);
    b
}

fn build_post() -> Vec<u8> {
    let mut b = Vec::with_capacity(32);
    push_u32(&mut b, 0x0003_0000);
    push_u32(&mut b, 0);
    push_i16(&mut b, -100);
    push_i16(&mut b, 50);
    push_u32(&mut b, 0);
    push_u32(&mut b, 0);
    push_u32(&mut b, 0);
    push_u32(&mut b, 0);
    push_u32(&mut b, 0);
    b
}

fn build_cmap(cp_to_gid: &[(u32, u16)]) -> Vec<u8> {
    let mut groups: Vec<(u32, u32, u32)> = Vec::new();
    for &(cp, gid) in cp_to_gid {
        let gid32 = gid as u32;
        if let Some(last) = groups.last_mut()
            && cp == last.1 + 1
            && gid32 == last.2 + (last.1 - last.0) + 1
        {
            last.1 = cp;
            continue;
        }
        groups.push((cp, cp, gid32));
    }

    let mut fmt12 = Vec::with_capacity(16 + groups.len() * 12);
    push_u16(&mut fmt12, 12);
    push_u16(&mut fmt12, 0);
    push_u32(&mut fmt12, (16 + groups.len() * 12) as u32);
    push_u32(&mut fmt12, 0);
    push_u32(&mut fmt12, groups.len() as u32);
    for (s, e, g) in groups {
        push_u32(&mut fmt12, s);
        push_u32(&mut fmt12, e);
        push_u32(&mut fmt12, g);
    }

    let mut uvs_ranges: Vec<(u32, u8)> = Vec::new();
    for &(cp, _) in cp_to_gid {
        if let Some(last) = uvs_ranges.last_mut() {
            let end = last.0 + last.1 as u32;
            if cp == end + 1 && last.1 < 255 {
                last.1 += 1;
                continue;
            }
        }
        uvs_ranges.push((cp, 0));
    }
    let default_uvs_off = 10u32 + 11u32;
    let default_uvs_len = 4 + uvs_ranges.len() * 4;
    let mut fmt14 = Vec::with_capacity(default_uvs_off as usize + default_uvs_len);
    push_u16(&mut fmt14, 14);
    push_u32(&mut fmt14, default_uvs_off + default_uvs_len as u32);
    push_u32(&mut fmt14, 1);
    fmt14.extend_from_slice(&[0x00, 0xFE, 0x0F]);
    push_u32(&mut fmt14, default_uvs_off);
    push_u32(&mut fmt14, 0);
    push_u32(&mut fmt14, uvs_ranges.len() as u32);
    for (start_cp, add_cnt) in uvs_ranges {
        fmt14.push(((start_cp >> 16) & 0xFF) as u8);
        fmt14.push(((start_cp >> 8) & 0xFF) as u8);
        fmt14.push((start_cp & 0xFF) as u8);
        fmt14.push(add_cnt);
    }

    let fmt12_off = 4u32 + 3 * 8;
    let fmt14_off = fmt12_off + fmt12.len() as u32;
    let mut b = Vec::with_capacity(fmt14_off as usize + fmt14.len());
    push_u16(&mut b, 0);
    push_u16(&mut b, 3);
    push_u16(&mut b, 0);
    push_u16(&mut b, 4);
    push_u32(&mut b, fmt12_off);
    push_u16(&mut b, 0);
    push_u16(&mut b, 5);
    push_u32(&mut b, fmt14_off);
    push_u16(&mut b, 3);
    push_u16(&mut b, 10);
    push_u32(&mut b, fmt12_off);

    b.extend_from_slice(&fmt12);
    b.extend_from_slice(&fmt14);
    b
}

fn build_sbix(num_glyphs: u16, glyph_pngs: &[Vec<u8>]) -> Vec<u8> {
    let mut strike = Vec::new();
    push_u16(&mut strike, STRIKE_PPEM);
    push_u16(&mut strike, 72);

    let offsets_len = (num_glyphs as usize + 1) * 4;
    let mut data_off = (4 + offsets_len) as u32;
    let mut offsets: Vec<u32> = Vec::with_capacity(num_glyphs as usize + 1);
    let mut payload = Vec::new();

    offsets.push(data_off);
    offsets.push(data_off);
    for png in glyph_pngs {
        offsets.push(data_off);
        push_i16(&mut payload, 0);
        push_i16(&mut payload, SBIX_ORIGIN_Y);
        payload.extend_from_slice(b"png ");
        payload.extend_from_slice(png);
        data_off += (8 + png.len()) as u32;
    }
    offsets.push(data_off);

    for off in offsets {
        push_u32(&mut strike, off);
    }
    strike.extend_from_slice(&payload);

    let mut b = Vec::with_capacity(12 + strike.len());
    push_u16(&mut b, 1);
    push_u16(&mut b, 1);
    push_u32(&mut b, 1);
    push_u32(&mut b, 12);
    b.extend_from_slice(&strike);
    b
}

fn table_checksum(data: &[u8]) -> u32 {
    let mut sum = 0u32;
    let (chunks, rem) = data.as_chunks::<4>();
    for &c in chunks {
        sum = sum.wrapping_add(u32::from_be_bytes(c));
    }
    if !rem.is_empty() {
        let mut tail = [0u8; 4];
        tail[..rem.len()].copy_from_slice(rem);
        sum = sum.wrapping_add(u32::from_be_bytes(tail));
    }
    sum
}

fn assemble_sfnt(tables: &[([u8; 4], Vec<u8>)]) -> Vec<u8> {
    let num_tables = tables.len() as u16;
    let mut entry_selector = 0u16;
    let mut search_range = 16u16;
    while search_range * 2 <= num_tables * 16 {
        search_range *= 2;
        entry_selector += 1;
    }
    let range_shift = num_tables * 16 - search_range;

    let mut out = Vec::new();
    push_u32(&mut out, 0x0001_0000);
    push_u16(&mut out, num_tables);
    push_u16(&mut out, search_range);
    push_u16(&mut out, entry_selector);
    push_u16(&mut out, range_shift);

    let mut offset = 12u32 + (num_tables as u32) * 16;
    let mut head_offset: Option<usize> = None;
    for (tag, data) in tables {
        let csum = table_checksum(data);
        let len = data.len() as u32;
        if tag == b"head" {
            head_offset = Some(offset as usize);
        }
        out.extend_from_slice(tag);
        push_u32(&mut out, csum);
        push_u32(&mut out, offset);
        push_u32(&mut out, len);
        offset += (len + 3) & !3;
    }

    for (_, data) in tables {
        out.extend_from_slice(data);
        while out.len() % 4 != 0 {
            out.push(0);
        }
    }

    if let Some(hoff) = head_offset {
        let full_sum = table_checksum(&out);
        let adj = 0xB1B0_AFBAu32.wrapping_sub(full_sum);
        out[hoff + 8..hoff + 12].copy_from_slice(&adj.to_be_bytes());
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::process::random_hex_128;

    #[test]
    fn builds_valid_sbix_ttf_with_zalo_smileys() {
        let dir = std::env::temp_dir().join(format!(
            "zaly-emoji-build-test-{}",
            random_hex_128().unwrap()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        ensure_bundled_emoji_assets_in(&dir);

        let (sprite_path, cols, rows, mappings) =
            zalo_emoji_font_source(Some(&dir)).expect("emoji sprite + map must load from data_dir");
        assert!(mappings.len() > 200, "must map hundreds of Zalo emojis");
        for cp in ['😄' as u32, '🙂' as u32, '😂' as u32, '❤' as u32] {
            assert!(
                mappings.iter().any(|&(c, _, _)| c == cp),
                "missing codepoint U+{cp:04X} in Zalo Emoji font"
            );
        }
        let sample: Vec<(u32, u32, u32)> = mappings.into_iter().take(16).collect();
        let bytes = build_sbix_ttf(&sprite_path, cols, rows, &sample).expect("build sbix ttf");
        assert!(bytes.starts_with(&[0x00, 0x01, 0x00, 0x00]));
        assert!(bytes.windows(4).any(|w| w == b"sbix"));
        assert!(bytes.windows(4).any(|w| w == b"png "));
        assert!(bytes.windows(4).any(|w| w == b"cmap"));
        assert_eq!(table_checksum(&bytes), 0xB1B0_AFBA);

        // Also verify direct embedded byte synthesis succeeds with no disk path.
        let (emb_cols, emb_rows, emb_map) =
            parse_emoji_mappings(zaly_assets::emoji::MAP_JSON_STR).unwrap();
        let emb_sample: Vec<(u32, u32, u32)> = emb_map.into_iter().take(8).collect();
        let emb_bytes = build_sbix_ttf_from_bytes(
            zaly_assets::emoji::SPRITE_PNG,
            emb_cols,
            emb_rows,
            &emb_sample,
        )
        .expect("embedded sbix build");
        assert_eq!(table_checksum(&emb_bytes), 0xB1B0_AFBA);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_oversized_sprite_dimensions() {
        // Minimal PNG header claiming 20000 x 20000 pixels (decompression bomb defense).
        let mut fake_png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        fake_png.extend_from_slice(&13u32.to_be_bytes());
        fake_png.extend_from_slice(b"IHDR");
        fake_png.extend_from_slice(&20_000u32.to_be_bytes());
        fake_png.extend_from_slice(&20_000u32.to_be_bytes());
        fake_png.extend_from_slice(&[8, 6, 0, 0, 0]);
        assert!(build_sbix_ttf_from_bytes(&fake_png, 51, 41, &[(0x1F600, 0, 0)]).is_none());
    }

    #[test]
    fn bundled_emoji_assets_extract_cleanly_to_fresh_dir() {
        let dir = std::env::temp_dir().join(format!(
            "zaly-emoji-extract-test-{}",
            random_hex_128().unwrap()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        ensure_bundled_emoji_assets_in(&dir);
        let map = std::fs::read(dir.join("emoji-map.json")).expect("emoji-map.json");
        let sprite = std::fs::read(dir.join("emoji-sprite.png")).expect("emoji-sprite.png");
        assert!(map.len() > 10_000);
        assert!(sprite.starts_with(&[0x89, b'P', b'N', b'G']));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
