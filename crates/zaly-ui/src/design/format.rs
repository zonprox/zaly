//! Pure formatting, time, file size, duration, initials, popover clamping,
//! and person identity helpers for `zaly-ui`.

use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{App, Hsla};
use time::format_description::FormatItem;
use time::macros::format_description;
use time::{OffsetDateTime, UtcOffset};
use zalo_domain::i18n::{self, Lang};
use zalo_domain::model as domain;
use zaly_state::AppRegistry;

use crate::design::theme::{Palette, color_from_rgb};

const HM: &[FormatItem<'static>] = format_description!("[hour]:[minute]");
const DM: &[FormatItem<'static>] = format_description!("[day]/[month]");
const DMY: &[FormatItem<'static>] = format_description!("[day]/[month]/[year]");

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn local_offset_for(cx: Option<&App>) -> UtcOffset {
    cx.and_then(AppRegistry::try_get)
        .map(|r| r.local_utc_offset)
        .unwrap_or(UtcOffset::UTC)
}

fn at_with_offset(ts_ms: i64, offset: UtcOffset) -> Option<OffsetDateTime> {
    let ts_ms = if ts_ms > 0 && ts_ms < 100_000_000_000 {
        ts_ms.saturating_mul(1000)
    } else {
        ts_ms
    };
    OffsetDateTime::from_unix_timestamp(ts_ms / 1000)
        .ok()
        .and_then(|d| d.checked_to_offset(offset))
}

/// Short `HH:MM` time for message bubbles.
pub fn fmt_time(ts_ms: i64, offset: UtcOffset) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    at_with_offset(ts_ms, offset)
        .and_then(|d| d.format(HM).ok())
        .unwrap_or_default()
}

/// Full date-time `HH:MM:SS · dd/mm/yyyy` for the Message Info modal.
pub fn full_datetime(ts_ms: i64, offset: UtcOffset) -> String {
    if ts_ms <= 0 {
        return "—".into();
    }
    let Some(d) = at_with_offset(ts_ms, offset) else {
        return "—".into();
    };
    format!(
        "{:02}:{:02}:{:02} · {:02}/{:02}/{:04}",
        d.hour(),
        d.minute(),
        d.second(),
        d.day(),
        u8::from(d.month()),
        d.year()
    )
}

/// Relative time for conversation list:
/// today → `HH:MM`, yesterday → localized `Yesterday`, same year → `dd/mm`, other year → `dd/mm/yyyy`.
pub fn fmt_rel_time(ts_ms: i64, lang: Lang, offset: UtcOffset) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    let Some(d) = at_with_offset(ts_ms, offset) else {
        return String::new();
    };
    let now = OffsetDateTime::now_utc().to_offset(offset);
    let today = now.date();
    if d.date() == today {
        d.format(HM).unwrap_or_default()
    } else if d.date() == today.previous_day().unwrap_or(today) {
        i18n::t(lang, "Hôm qua", "Yesterday").to_string()
    } else if d.year() == now.year() {
        d.format(DM).unwrap_or_default()
    } else {
        d.format(DMY).unwrap_or_default()
    }
}

/// Date divider label in chat pane: localized `Today` / `Yesterday` / `dd/mm` / `dd/mm/yyyy`.
pub fn fmt_day_sep(ts_ms: i64, lang: Lang, offset: UtcOffset) -> String {
    if ts_ms <= 0 {
        return String::new();
    }
    let Some(d) = at_with_offset(ts_ms, offset) else {
        return String::new();
    };
    let now = OffsetDateTime::now_utc().to_offset(offset);
    let today = now.date();
    if d.date() == today {
        i18n::t(lang, "Hôm nay", "Today").to_string()
    } else if d.date() == today.previous_day().unwrap_or(today) {
        i18n::t(lang, "Hôm qua", "Yesterday").to_string()
    } else if d.year() == now.year() {
        d.format(DM).unwrap_or_default()
    } else {
        d.format(DMY).unwrap_or_default()
    }
}

/// Calendar date `(year, month, day)` under `offset` — used for same-day divider comparisons.
pub fn day_of(ts_ms: i64, offset: UtcOffset) -> (i32, u32, u32) {
    match at_with_offset(ts_ms, offset) {
        Some(d) => (d.year(), d.month() as u32, d.day() as u32),
        None => (0, 0, 0),
    }
}

/// Format file size (`B`, `KB`, `MB`, `GB`).
pub fn fmt_size(bytes: i64) -> String {
    if bytes <= 0 {
        return String::new();
    }
    let b = bytes as f64;
    if b < 1024.0 {
        format!("{bytes} B")
    } else if b < 1024.0 * 1024.0 {
        format!("{:.0} KB", b / 1024.0)
    } else if b < 1024.0 * 1024.0 * 1024.0 {
        format!("{:.1} MB", b / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", b / (1024.0 * 1024.0 * 1024.0))
    }
}

/// Format duration (calls, voice notes, video): `MM:SS` or `H:MM:SS`.
pub fn fmt_dur(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

/// Localized online status label.
pub fn presence_text(presence: &str, lang: Lang) -> &'static str {
    match presence {
        "online" | "1" => i18n::t(lang, "Đang hoạt động", "Online"),
        "Vừa mới truy cập" => i18n::t(lang, "Vừa mới truy cập", "Just seen"),
        _ => "",
    }
}

/// Check whether the string is a placeholder label replacing a non-plaintext message.
pub fn is_placeholder_text(text: &str) -> bool {
    matches!(
        text.trim(),
        "" | "[Ảnh]"
            | "[Hình ảnh]"
            | "[GIF]"
            | "[Sticker]"
            | "[Video]"
            | "[Tệp]"
            | "[Tin nhắn thoại]"
            | "[Vị trí]"
            | "[Tin nhắn]"
            | "[Danh thiếp]"
    )
}

/// Initials for Zalo-style avatar fallback: uppercase first character of given name (last word);
/// empty name → `?`.
pub fn initials(name: &str) -> String {
    let t = name.trim();
    if t.is_empty() {
        return "?".to_string();
    }
    let parts: Vec<&str> = t.split_whitespace().collect();
    let last = parts.last().copied().unwrap_or("?");
    let ch = last
        .chars()
        .find(|c| c.is_alphanumeric())
        .or_else(|| t.chars().find(|c| c.is_alphanumeric()))
        .unwrap_or('?');
    ch.to_uppercase().collect()
}

/// Avatar fallback by thread type: OA without photo → `"OA"`, otherwise `initials(name)`.
pub fn avatar_fallback_text(name: &str, oa: bool) -> String {
    if oa { "OA".to_string() } else { initials(name) }
}

/// Deterministic avatar background color from `seed` (name / uid).
pub fn avatar_bg(seed: &str) -> Hsla {
    const PALETTE: &[u32] = &[
        0x2563eb, 0x0891b2, 0x059669, 0x16a34a, 0xd97706, 0xea580c, 0xdc2626, 0xdb2777, 0x7c3aed,
        0x4f46e5,
    ];
    let mut h: u64 = 0xcbf29ce484222325;
    for b in seed.trim().as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    color_from_rgb(PALETTE[(h as usize) % PALETTE.len()])
}

/// Member count label rendered in the 4th cell of stacked group avatars (`stack-4`).
pub fn group_stack_count_label(member_count: i64, avatar_len: usize) -> String {
    let n = if member_count > 0 {
        member_count
    } else {
        avatar_len as i64
    };
    if n > 99 {
        "99+".to_string()
    } else {
        n.to_string()
    }
}

pub fn hash_text_seed(text: &str) -> u64 {
    let mut h = DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// Returns `true` when `name` is empty, equals `uid`, or is a raw/truncated numeric or `UID ...` placeholder.
pub fn looks_unresolved_uid_name(name: &str, uid: &str) -> bool {
    let t = name.trim();
    let u = uid.trim();
    if t.is_empty() || t == "?" || (!u.is_empty() && t == u) {
        return true;
    }
    if !u.is_empty() && t == truncate_uid_fallback(u) {
        return true;
    }
    let digits_only = t.len() >= 6 && t.bytes().all(|b| b.is_ascii_digit());
    let truncated_digits = t
        .strip_suffix('…')
        .or_else(|| t.strip_suffix("..."))
        .is_some_and(|stem| stem.len() >= 4 && stem.bytes().all(|b| b.is_ascii_digit()));
    let uid_prefix = t.starts_with("UID ")
        && !t[4..].trim().is_empty()
        && t[4..].trim().bytes().all(|b| b.is_ascii_digit());
    digits_only || truncated_digits || uid_prefix
}

pub(crate) fn truncate_uid_fallback(key: &str) -> String {
    if key.chars().count() > 8 {
        let prefix: String = key.chars().take(6).collect();
        format!("{prefix}…")
    } else {
        key.to_string()
    }
}

/// Shared lookup for display name & avatar across all available sources on [`AppRegistry`].
pub fn resolve_person_identity(
    reg: &AppRegistry,
    uid: &str,
    hint_name: &str,
    extra: &HashMap<String, domain::UserMini>,
    cx: &App,
) -> (String, String) {
    let key = uid.trim();
    let mut name = String::new();
    let mut avatar = String::new();

    let take_name = |dst: &mut String, cand: &str| {
        if dst.is_empty() && !looks_unresolved_uid_name(cand, key) {
            *dst = cand.trim().to_string();
        }
    };
    let take_av = |dst: &mut String, cand: &str| {
        let a = cand.trim();
        if dst.is_empty() && !a.is_empty() && !a.ends_with("/default") {
            *dst = a.to_string();
        }
    };

    let sess = reg.session.read(cx);
    let effective_me = sess.effective_uid();
    let is_self = !key.is_empty() && key == effective_me;
    if is_self {
        take_name(&mut name, &sess.me.name);
        take_av(&mut avatar, &sess.me.avatar);
    }
    if !is_self
        && !key.is_empty()
        && let Some(alias) = reg.social.read(cx).aliases.get(key)
    {
        take_name(&mut name, alias);
    }
    if let Some(ex) = extra.get(key) {
        take_name(&mut name, &ex.name);
        take_av(&mut avatar, &ex.avatar);
    }
    if (name.is_empty() || avatar.is_empty())
        && let Some(c) = reg.cached_user_mini(key)
    {
        take_name(&mut name, &c.name);
        take_av(&mut avatar, &c.avatar);
    }
    if name.is_empty() || avatar.is_empty() {
        let info = reg.info.read(cx);
        if let Some(gm) = info
            .group_info
            .members
            .iter()
            .find(|m| m.uid == key || m.global == key)
        {
            take_name(&mut name, &gm.name);
            take_av(&mut avatar, &gm.avatar);
        }
        if name.is_empty() || avatar.is_empty() {
            let active_tid = reg.conversation.read(cx).active.clone();
            if let Some(tid) = active_tid.as_deref()
                && let Some(g) = info.group_info_cache.get(tid)
                && let Some(gm) = g.members.iter().find(|m| m.uid == key || m.global == key)
            {
                take_name(&mut name, &gm.name);
                take_av(&mut avatar, &gm.avatar);
            }
        }
        if name.is_empty() || avatar.is_empty() {
            for g in info.group_info_cache.values() {
                if let Some(gm) = g.members.iter().find(|m| m.uid == key || m.global == key) {
                    take_name(&mut name, &gm.name);
                    take_av(&mut avatar, &gm.avatar);
                    if !name.is_empty() && !avatar.is_empty() {
                        break;
                    }
                }
            }
        }
    }
    if (name.is_empty() || avatar.is_empty())
        && let Some(t) = reg
            .conversation
            .read(cx)
            .threads
            .iter()
            .find(|t| t.id == key && !t.group)
    {
        take_name(&mut name, &t.name);
        take_av(&mut avatar, &t.avatar);
    }
    if (name.is_empty() || avatar.is_empty())
        && let Some(f) = reg.social.read(cx).friends.iter().find(|f| f.uid == key)
    {
        take_name(&mut name, &f.name);
        take_av(&mut avatar, &f.avatar);
    }
    if name.is_empty() {
        take_name(&mut name, hint_name);
    }
    if name.is_empty() {
        let fallback = hint_name.trim();
        name = if !fallback.is_empty() {
            fallback.to_string()
        } else {
            truncate_uid_fallback(key)
        };
    }
    (name, avatar)
}

pub fn person_needs_profile_fetch(uid: &str, name: &str, avatar: &str) -> bool {
    let key = uid.trim();
    if key.is_empty() || key == "0" {
        return false;
    }
    looks_unresolved_uid_name(name, key) || avatar.trim().is_empty()
}

/// Clamp popover / context menu coordinates within viewport `vp = (vw, vh)` with safe margins,
/// automatically flipping upward / leftward if overflowing the bottom or right edge.
pub fn clamp_popover_pos(x: f64, y: f64, pop_w: f64, pop_h: f64, vp: (f64, f64)) -> (f32, f32) {
    const MARGIN: f64 = 8.0;
    let vw = if vp.0.is_finite() && vp.0 > 0.0 {
        vp.0
    } else {
        1180.0
    };
    let vh = if vp.1.is_finite() && vp.1 > 0.0 {
        vp.1
    } else {
        780.0
    };
    let pw = pop_w.max(0.0);
    let ph = pop_h.max(0.0);

    let mut cx = if x.is_finite() { x } else { MARGIN };
    let mut cy = if y.is_finite() { y } else { MARGIN };

    if cx + pw + MARGIN > vw && cx - pw >= MARGIN {
        cx -= pw;
    }
    if cy + ph + MARGIN > vh && cy - ph >= MARGIN {
        cy -= ph;
    }

    let max_x = (vw - pw - MARGIN).max(MARGIN);
    let max_y = (vh - ph - MARGIN).max(MARGIN);
    let clamped_x = cx.clamp(MARGIN, max_x);
    let clamped_y = cy.clamp(MARGIN, max_y);
    (clamped_x as f32, clamped_y as f32)
}

/// Extract a GPUI `Hsla` from a CSS hex string using [`zalo_content::color::parse_hex_rgb`].
pub fn parse_hex_hsla(raw: &str, pal: Palette) -> Hsla {
    zalo_content::color::parse_hex_rgb(raw)
        .map(color_from_rgb)
        .unwrap_or(pal.accent)
}

/// Truncate a filename in the middle while preserving the trailing extension (e.g. `.pdf`, `.xlsx`).
pub fn format_middle_truncated_filename(name: &str, max_chars: usize) -> String {
    let trimmed = name.trim();
    let total = trimmed.chars().count();
    if total <= max_chars || max_chars < 6 {
        return trimmed.to_string();
    }
    let ext_split = trimmed.rsplit_once('.').and_then(|(stem, ext)| {
        let ext_chars = ext.chars().count();
        if !stem.is_empty()
            && !ext.is_empty()
            && ext_chars <= 10
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
        {
            Some((stem, ext, ext_chars))
        } else {
            None
        }
    });

    if let Some((stem, ext, ext_chars)) = ext_split {
        let suffix_with_dot_chars = ext_chars + 1;
        if max_chars > suffix_with_dot_chars + 4 {
            let budget = max_chars - suffix_with_dot_chars - 1; // 1 for '…'
            let stem_chars: Vec<char> = stem.chars().collect();
            let tail_keep = (budget / 3).clamp(2, 6).min(stem_chars.len());
            let head_keep = budget.saturating_sub(tail_keep).max(2);
            if head_keep + tail_keep < stem_chars.len() {
                let head: String = stem_chars[..head_keep].iter().collect();
                let tail: String = stem_chars[stem_chars.len() - tail_keep..].iter().collect();
                return format!("{head}…{tail}.{ext}");
            }
        }
    }

    let chars: Vec<char> = trimmed.chars().collect();
    let budget = max_chars - 1;
    let head_keep = (budget * 2) / 3;
    let tail_keep = budget.saturating_sub(head_keep);
    let head: String = chars[..head_keep].iter().collect();
    let tail: String = chars[chars.len() - tail_keep..].iter().collect();
    format!("{head}…{tail}")
}

#[cfg(test)]
mod tests {
    use zalo_content::text::links::{TextLinkPart, split_urls};

    use super::*;

    #[test]
    fn initials_vietnamese_and_fallback() {
        assert_eq!(initials("Nguyễn Văn An"), "A");
        assert_eq!(initials("Trần Minh Đức"), "Đ");
        assert_eq!(initials("  "), "?");
        assert_eq!(avatar_fallback_text("Zalo OA", true), "OA");
        assert_eq!(avatar_fallback_text("Nhóm ABC", false), "A");
    }

    #[test]
    fn fmt_size_and_dur_clean() {
        assert_eq!(fmt_size(0), "");
        assert_eq!(fmt_size(512), "512 B");
        assert_eq!(fmt_size(2048), "2 KB");
        assert_eq!(fmt_size(3 * 1024 * 1024), "3.0 MB");
        assert_eq!(fmt_dur(5), "00:05");
        assert_eq!(fmt_dur(125), "02:05");
        assert_eq!(fmt_dur(3661), "1:01:01");
    }

    #[test]
    fn split_urls_detects_meet_and_trims_punctuation() {
        let parts = split_urls("Join https://meet.google.com/abc-defg-hij, quickly!");
        assert_eq!(
            parts,
            vec![
                TextLinkPart::Plain("Join "),
                TextLinkPart::Url("https://meet.google.com/abc-defg-hij"),
                TextLinkPart::Plain(", quickly!"),
            ]
        );

        let wiki = split_urls("See (https://en.wikipedia.org/wiki/Rust_(programming_language)).");
        assert_eq!(
            wiki,
            vec![
                TextLinkPart::Plain("See ("),
                TextLinkPart::Url("https://en.wikipedia.org/wiki/Rust_(programming_language)"),
                TextLinkPart::Plain(")."),
            ]
        );
    }

    #[test]
    fn clamp_popover_keeps_inside_viewport() {
        let (x, y) = clamp_popover_pos(1150.0, 760.0, 240.0, 300.0, (1180.0, 780.0));
        assert!(x >= 8.0 && x + 240.0 <= 1180.0 - 8.0 + 0.01);
        assert!(y >= 8.0 && y + 300.0 <= 780.0 - 8.0 + 0.01);

        let (x2, y2) = clamp_popover_pos(-50.0, -20.0, 200.0, 150.0, (1000.0, 700.0));
        assert_eq!(x2, 8.0);
        assert_eq!(y2, 8.0);
    }

    #[test]
    fn avatar_bg_is_deterministic() {
        assert_eq!(avatar_bg("Nguyễn Văn A"), avatar_bg("Nguyễn Văn A"));
    }

    #[test]
    fn truncate_uid_fallback_handles_multibyte_utf8_safely() {
        // 3 emojis = 12 bytes (> 8 bytes) but only 3 chars -> must not panic or truncate mid-char.
        assert_eq!(truncate_uid_fallback("😀😀😀"), "😀😀😀");
        // > 8 chars -> keeps exactly 6 chars + ellipsis.
        assert_eq!(truncate_uid_fallback("😀😀😀😀😀😀😀😀😀"), "😀😀😀😀😀😀…");
        assert_eq!(truncate_uid_fallback("1234567890"), "123456…");
        assert_eq!(truncate_uid_fallback("12345678"), "12345678");
    }

    #[test]
    fn format_timestamps_clamp_out_of_range_non_utc_offsets() {
        let plus7 = UtcOffset::from_hms(7, 0, 0).unwrap();
        let minus8 = UtcOffset::from_hms(-8, 0, 0).unwrap();

        // Near Date::MAX / Date::MIN and extreme i64 values must never panic.
        let max_date_ms =
            OffsetDateTime::new_utc(time::Date::MAX, time::Time::from_hms(23, 0, 0).unwrap())
                .unix_timestamp()
                * 1000;
        let min_date_ms =
            OffsetDateTime::new_utc(time::Date::MIN, time::Time::from_hms(1, 0, 0).unwrap())
                .unix_timestamp()
                * 1000;

        for &ts in &[i64::MAX, i64::MIN, max_date_ms, min_date_ms] {
            let _ = fmt_time(ts, plus7);
            let _ = fmt_time(ts, minus8);
            let _ = full_datetime(ts, plus7);
            let _ = full_datetime(ts, minus8);
            let _ = fmt_day_sep(ts, Lang::En, plus7);
            let _ = day_of(ts, minus8);
        }
        assert_eq!(fmt_time(max_date_ms, plus7), "");
        assert_eq!(day_of(max_date_ms, plus7), (0, 0, 0));
    }

    #[test]
    fn looks_unresolved_uid_name_flags_raw_and_truncated_numeric_placeholders() {
        let uid = "123456789012345678";
        assert!(looks_unresolved_uid_name("", uid));
        assert!(looks_unresolved_uid_name("?", uid));
        assert!(looks_unresolved_uid_name(uid, uid));
        assert!(looks_unresolved_uid_name(&truncate_uid_fallback(uid), uid));
        assert!(looks_unresolved_uid_name("123456…", uid));
        assert!(looks_unresolved_uid_name("123456...", uid));
        assert!(looks_unresolved_uid_name("987654321", "other"));
        assert!(looks_unresolved_uid_name("UID 987654321", uid));

        assert!(!looks_unresolved_uid_name("Nguyễn An", uid));
        assert!(!looks_unresolved_uid_name("A", uid));
        assert!(!looks_unresolved_uid_name("Bình 99", uid));
    }

    #[test]
    fn format_middle_truncated_filename_preserves_extension_and_utf8() {
        assert_eq!(
            format_middle_truncated_filename("short.pdf", 32),
            "short.pdf"
        );
        let long = "[Báo cáo] Tài_liệu_quyết_toán_thuế_năm_2026_bản_chính_thức.v2.pdf";
        let out = format_middle_truncated_filename(long, 32);
        assert!(out.ends_with(".pdf"), "expected .pdf suffix, got {out}");
        assert!(out.contains('…'), "expected ellipsis, got {out}");
        assert!(out.chars().count() <= 32, "len={}", out.chars().count());

        let no_ext = "very_long_filename_without_any_extension_segment_here";
        let out2 = format_middle_truncated_filename(no_ext, 24);
        assert!(out2.contains('…'));
        assert!(out2.chars().count() <= 24);
    }
}
