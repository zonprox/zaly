//! Pure-Rust message reaction state aggregator.
//!
//! Zalo behavior invariants:
//! - Empty icon (or `removed = true`) removes all reactions for that UID on the message.
//! - Multi-tap and multiple distinct reaction icons per user are accumulated cleanly.
//! - Mutates only the in-memory message slice without reloading history.
//! - Events match both `msgId` and `cliMsgId` (optimistic messages without server ID).

#[cfg(test)]
mod tests;

use std::borrow::Cow;
use std::collections::HashMap;

use zalo_domain::i18n::{Lang, t};
use zalo_domain::model::message::{Message, Reaction};

/// Heart icon code used for the quick-like toggle button.
pub const HEART: &str = "/-heart";
/// Maximum accepted byte length for a single reaction icon code or Unicode emoji.
pub const MAX_REACTION_ICON_BYTES: usize = 64;
/// Maximum distinct reaction groups tracked on a single message.
pub const MAX_REACTION_GROUPS_PER_MSG: usize = 32;
/// Maximum accumulated taps per `(uid, icon)` pair on a single message.
pub const MAX_REACTION_TAPS_PER_USER_ICON: usize = 99;

/// Complete 82 official Zalo `(rType, rIcon, fallback_unicode)` reaction mappings.
#[rustfmt::skip]
pub const OFFICIAL_REACTIONS: &[(i64, &str, &str)] = &[
    (0, ":>", "😆"), (1, "--b", "🙄"), (2, ":-((", "😢"), (3, "/-strong", "👍"),
    (4, "/-weak", "👎"), (5, "/-heart", "❤️"), (6, ":d", "😄"), (7, ":')", "😂"),
    (8, ":-*", "😘"), (9, ":3", "😗"), (10, ":b", "😋"), (11, ";d", "😜"),
    (12, ":~", "😣"), (13, ";p", "😜"), (14, ":*", "😘"), (15, ";o", "😲"),
    (16, ":((", "😭"), (17, ":)", "🙂"), (18, ":p", "😛"), (19, ":$", "😳"),
    (20, ":-h", "😡"), (21, "x-)", "😆"), (22, "8-)", "😎"), (23, ";-d", "😜"),
    (24, ":q", "😤"), (25, ":(", "🙁"), (26, "b-)", "😎"), (27, ";?", "🤔"),
    (28, ":|", "😐"), (29, ";xx", "😵"), (30, ":--|", "😑"), (31, ";g", "🤭"),
    (32, ":o", "😮"), (33, ":z", "😴"), (34, ":l", "😓"), (35, "p-(", "😠"),
    (36, ":-bye", "👋"), (37, ":x", "😶"), (38, "|-)", "😪"), (39, ":wipe", "😅"),
    (40, ":!", "😬"), (41, "8*", "😵"), (42, ":-dig", "🤭"), (43, ":t", "😖"),
    (44, "&-(", "😫"), (45, ";-)", "😉"), (46, ":handclap", "👏"), (47, ">-|", "😠"),
    (48, ":-f", "😵"), (49, ":-l", "😓"), (50, ":-r", "🤪"), (51, ";-/", "😕"),
    (52, ";-x", "🤐"), (53, ":-o", "😮"), (54, ";-s", "😰"), (56, ";!", "😱"),
    (57, ";f", "😰"), (58, ":;", "🤨"), (59, ":v", "😏"), (60, ";-a", "😚"),
    (61, ":-<", "😒"), (62, ":))", "😂"), (63, "$-)", "🤑"), (65, "/-break", "💔"),
    (66, "/-shit", "💩"), (67, "/-li", "⚡"), (68, "/-ok", "👌"), (69, "/-v", "✌️"),
    (70, "/-thanks", "🙏"), (71, "/-punch", "👊"), (72, "/-share", "🤝"), (73, "_()_", "🙇"),
    (84, ":christmas_tree:", "🎄"), (86, ":snowman:", "☃️"), (95, ":gift:", "🎁"),
    (120, "/-rose", "🌹"), (121, "/-fade", "🥀"), (126, "/-bd", "🎂"), (127, "/-bome", "💣"),
    (131, "/-no", "🙅"), (132, "/-bad", "👎"), (133, "/-loveu", "🥰"),
];

/// Compute deterministic positive `rType` hash over UTF-16 code units matching Zalo Web's JS hash.
pub fn djb2_like_i32_hash(s: &str) -> i64 {
    let mut hash: i32 = 0;
    for unit in s.encode_utf16() {
        hash = hash
            .wrapping_shl(5)
            .wrapping_sub(hash)
            .wrapping_add(unit as i32);
    }
    (hash as i64).abs()
}

/// Resolve an official numeric `rType` to its canonical `rIcon` code.
pub fn official_reaction_icon(r_type: i64) -> Option<&'static str> {
    OFFICIAL_REACTIONS
        .iter()
        .find(|(rt, _, _)| *rt == r_type)
        .map(|(_, icon, _)| *icon)
}

/// Look up an official `rIcon` (case-insensitive ASCII) and return `(canonical_r_icon, rType)`.
pub fn official_reaction_code(icon: &str) -> Option<(&'static str, i64)> {
    let trimmed = icon.trim();
    if trimmed.is_empty() {
        return None;
    }
    OFFICIAL_REACTIONS
        .iter()
        .find(|(_, code, _)| code.eq_ignore_ascii_case(trimmed))
        .map(|(rt, code, _)| (*code, *rt))
}

/// Canonicalize UI aliases, Sad variants, legacy shortcodes, and official `rIcon`s while
/// preserving arbitrary Unicode emojis verbatim (never falling back to `"/-heart"`).
pub fn canonical_reaction_icon(icon: &str) -> Cow<'_, str> {
    let trimmed = icon.trim();
    if trimmed.is_empty() {
        return Cow::Borrowed("");
    }
    match trimmed {
        "❤" | "️❤" | "❤️" => return Cow::Borrowed("/-heart"),
        "👍" => return Cow::Borrowed("/-strong"),
        "👎" => return Cow::Borrowed("/-weak"),
        "😂" => return Cow::Borrowed(":')"),
        "😮" => return Cow::Borrowed(":o"),
        "😢" | ":-(" | ":- ((" | ":-(((" => return Cow::Borrowed(":-(("),
        "😡" => return Cow::Borrowed(":-h"),
        "😆" => return Cow::Borrowed(":>"),
        "😘" => return Cow::Borrowed(":-*"),
        _ => {}
    }
    if trimmed.eq_ignore_ascii_case("/-cake") {
        return Cow::Borrowed("/-bd");
    }
    if trimmed.eq_ignore_ascii_case("/-clap") {
        return Cow::Borrowed(":handclap");
    }
    if trimmed.eq_ignore_ascii_case("/-dig") {
        return Cow::Borrowed(":-dig");
    }
    if trimmed.eq_ignore_ascii_case("/-beer") {
        return Cow::Borrowed("/-beer");
    }
    if trimmed.eq_ignore_ascii_case("/-coffee") {
        return Cow::Borrowed("/-coffee");
    }
    if let Some((code, _)) = official_reaction_code(trimmed) {
        return Cow::Borrowed(code);
    }
    Cow::Borrowed(trimmed)
}

/// Map a Zalo reaction code or Unicode glyph to a display emoji string (preserving custom Unicode).
pub fn reaction_emoji(code: &str) -> Cow<'_, str> {
    let trimmed = code.trim();
    if trimmed.is_empty() {
        return Cow::Borrowed("");
    }
    match trimmed {
        "❤" | "️❤" | "❤️" | "<3" => return Cow::Borrowed("❤️"),
        "</3" => return Cow::Borrowed("💔"),
        ":-(" | ":- ((" | ":-(((" => return Cow::Borrowed("😢"),
        _ => {}
    }
    if trimmed.eq_ignore_ascii_case("/-beer") {
        return Cow::Borrowed("🍺");
    }
    if trimmed.eq_ignore_ascii_case("/-coffee") {
        return Cow::Borrowed("☕");
    }
    if trimmed.eq_ignore_ascii_case("/-cake") {
        return Cow::Borrowed("🎂");
    }
    if trimmed.eq_ignore_ascii_case("/-clap") {
        return Cow::Borrowed("👏");
    }
    if trimmed.eq_ignore_ascii_case("/-dig") {
        return Cow::Borrowed("🤭");
    }
    if trimmed.eq_ignore_ascii_case("/-showlove") {
        return Cow::Borrowed("😍");
    }
    if trimmed.eq_ignore_ascii_case("/-flag") {
        return Cow::Borrowed("🚩");
    }
    if let Some((_, _, uni)) = OFFICIAL_REACTIONS
        .iter()
        .find(|(_, c, _)| c.eq_ignore_ascii_case(trimmed))
    {
        return Cow::Borrowed(*uni);
    }
    Cow::Borrowed(trimmed)
}

/// Normalize a reaction icon code (`":- (( "` -> `":-(("`) so the reducer stays idempotent.
pub fn norm_icon(icon: &str) -> &str {
    icon.trim()
}

fn is_valid_reaction_icon(icon: &str) -> bool {
    !icon.is_empty() && icon.len() <= MAX_REACTION_ICON_BYTES && !icon.chars().any(char::is_control)
}

/// Borrowed view of a realtime reaction event payload (`type = "reaction"`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReactionEvent<'a> {
    pub thread_id: &'a str,
    pub msg_id: &'a str,
    pub icon: &'a str,
    pub uid: &'a str,
    /// Missing `removed` field infers removal from an empty icon.
    pub removed: bool,
}

/// Apply a reaction event to the message slice of a single thread with localized fallback labels.
///
/// Matches `msg_id` against both `m.id` and non-empty `m.cli_id`.
/// Returns `true` if at least one message matched.
pub fn apply_reaction_event_with_lang(
    messages: &mut [Message],
    thread_id: &str,
    msg_id: &str,
    icon: &str,
    uid: &str,
    removed: bool,
    lang: Lang,
) -> bool {
    if thread_id.is_empty() || msg_id.is_empty() || uid.is_empty() {
        return false;
    }
    let icon = norm_icon(icon);
    if !removed && !icon.is_empty() && !is_valid_reaction_icon(icon) {
        return false;
    }
    let mut hit = false;
    for m in messages.iter_mut() {
        if !matches_msg_id(m, msg_id) {
            continue;
        }
        hit = true;
        if removed || icon.is_empty() {
            for r in m.reactions.iter_mut() {
                r.uids.retain(|u| u != uid);
            }
            m.reactions.retain(|r| !r.uids.is_empty());
        } else if let Some(group) = m.reactions.iter_mut().find(|r| norm_icon(&r.icon) == icon) {
            let current_taps = group.uids.iter().filter(|u| u.as_str() == uid).count();
            if current_taps < MAX_REACTION_TAPS_PER_USER_ICON {
                group.uids.push(uid.to_string());
            }
        } else if m.reactions.len() < MAX_REACTION_GROUPS_PER_MSG {
            m.reactions.push(Reaction {
                icon: icon.to_string(),
                emoji: reaction_emoji(icon).to_string(),
                count: 1,
                users: String::new(),
                uids: vec![uid.to_string()],
            });
        }
        rebuild_with_lang(m, lang);
    }
    hit
}

/// Thread-gated reducer with localized fallback labels.
pub fn apply_reaction_active_with_lang(
    active_thread: Option<&str>,
    messages: &mut [Message],
    ev: &ReactionEvent<'_>,
    lang: Lang,
) -> bool {
    if ev.thread_id.is_empty() || active_thread != Some(ev.thread_id) {
        return false;
    }
    apply_reaction_event_with_lang(
        messages,
        ev.thread_id,
        ev.msg_id,
        ev.icon,
        ev.uid,
        ev.removed,
        lang,
    )
}

fn matches_msg_id(m: &Message, msg_id: &str) -> bool {
    m.id == msg_id || (!m.cli_id.is_empty() && m.cli_id == msg_id)
}

fn rebuild_with_lang(m: &mut Message, lang: Lang) {
    let raw_reactions = std::mem::take(&mut m.reactions);
    let names = &m.reaction_users;
    let mut group_idx: HashMap<String, usize> = HashMap::new();
    let mut groups: Vec<(String, Vec<String>)> = Vec::new();
    let mut tap_counts: HashMap<(usize, String), usize> = HashMap::new();

    for r in raw_reactions {
        let code = norm_icon(&r.icon);
        if !is_valid_reaction_icon(code) {
            continue;
        }
        let g_idx = if let Some(&idx) = group_idx.get(code) {
            idx
        } else {
            if groups.len() >= MAX_REACTION_GROUPS_PER_MSG {
                continue;
            }
            let idx = groups.len();
            let owned = code.to_string();
            group_idx.insert(owned.clone(), idx);
            groups.push((owned, Vec::new()));
            idx
        };
        let bucket = &mut groups[g_idx].1;
        for u in r.uids {
            if u.is_empty() {
                continue;
            }
            let cnt = tap_counts.entry((g_idx, u.clone())).or_insert(0);
            if *cnt < MAX_REACTION_TAPS_PER_USER_ICON {
                *cnt += 1;
                bucket.push(u);
            }
        }
    }

    groups.retain(|(_, u)| !u.is_empty());
    m.reactions = groups
        .into_iter()
        .map(|(icon, uids)| {
            let mut per_uid_idx: HashMap<String, usize> = HashMap::new();
            let mut per_uid: Vec<(String, usize)> = Vec::new();
            for u in &uids {
                if let Some(&idx) = per_uid_idx.get(u.as_str()) {
                    per_uid[idx].1 += 1;
                } else {
                    let idx = per_uid.len();
                    per_uid_idx.insert(u.clone(), idx);
                    per_uid.push((u.clone(), 1));
                }
            }
            let users = per_uid
                .iter()
                .map(|(u, c)| {
                    let base = names
                        .get(u)
                        .cloned()
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| t(lang, "Ai đó", "Someone").to_string());
                    if *c > 1 {
                        format!("{base} ×{c}")
                    } else {
                        base
                    }
                })
                .collect::<Vec<_>>()
                .join(", ");
            Reaction {
                users,
                count: uids.len(),
                emoji: reaction_emoji(&icon).to_string(),
                icon,
                uids,
            }
        })
        .collect();
    m.reactions
        .sort_by(|a, b| b.count.cmp(&a.count).then(a.icon.cmp(&b.icon)));
}

/// Returns `true` if `uid` has reacted with `icon` on `messages[msg_index]`.
pub fn has_icon(messages: &[Message], msg_index: usize, uid: &str, icon: &str) -> bool {
    let Some(m) = messages.get(msg_index) else {
        return false;
    };
    if uid.is_empty() {
        return false;
    }
    let icon = norm_icon(icon);
    m.reactions
        .iter()
        .any(|r| norm_icon(&r.icon) == icon && r.uids.iter().any(|u| u == uid))
}

/// Quick-like toggle query: `true` if `uid` has already reacted with [`HEART`].
pub fn toggle_heart(messages: &[Message], msg_index: usize, uid: &str) -> bool {
    has_icon(messages, msg_index, uid, HEART)
}

/// First reaction icon code that `uid` reacted with on `messages[msg_index]`.
pub fn my_reaction(messages: &[Message], msg_index: usize, uid: &str) -> Option<String> {
    let m = messages.get(msg_index)?;
    if uid.is_empty() {
        return None;
    }
    m.reactions
        .iter()
        .find(|r| !r.uids.is_empty() && r.uids.iter().any(|u| u == uid))
        .map(|r| norm_icon(&r.icon).to_string())
}

/// Guard ensuring both `msg_id` and `cli_id` are present before calling `send_reaction`.
pub fn can_send_reaction(msg: &Message) -> bool {
    !msg.id.is_empty() && !msg.cli_id.is_empty()
}

/// Aggregated reaction group for display in the reaction viewer modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReactionGroup {
    pub icon: String,
    pub count: usize,
    pub uids: Vec<String>,
}

/// Per-user breakdown of reactions on a message for the reaction viewer modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReactionPerson {
    pub uid: String,
    pub name: String,
    pub codes: Vec<String>,
    /// `(icon_code, tap_count)` breakdown of each reaction from this user.
    pub counts: Vec<(String, usize)>,
    pub total: usize,
}

/// Reaction groups merged by normalized code, preserving tap counts and sorted descending by count.
pub fn reaction_groups(msg: &Message) -> Vec<ReactionGroup> {
    let mut idx_by_icon: HashMap<String, usize> = HashMap::new();
    let mut out: Vec<ReactionGroup> = Vec::new();
    for r in &msg.reactions {
        let code = norm_icon(&r.icon);
        if code.is_empty() {
            continue;
        }
        let uids: Vec<String> = r
            .uids
            .iter()
            .filter(|uid| !uid.is_empty())
            .cloned()
            .collect();
        if uids.is_empty() {
            continue;
        }
        if let Some(&idx) = idx_by_icon.get(code) {
            out[idx].uids.extend(uids);
        } else {
            let owned = code.to_string();
            idx_by_icon.insert(owned.clone(), out.len());
            out.push(ReactionGroup {
                icon: owned,
                count: 0,
                uids,
            });
        }
    }
    for g in out.iter_mut() {
        g.count = g.uids.len();
    }
    out.sort_by(|a, b| b.count.cmp(&a.count).then(a.icon.cmp(&b.icon)));
    out
}

/// Total reaction tap count on the message.
pub fn reaction_total(msg: &Message) -> usize {
    reaction_groups(msg).iter().map(|g| g.count).sum()
}

/// Up to `limit` top reaction icon codes for the message pill preview.
pub fn reaction_preview(msg: &Message, limit: usize) -> Vec<String> {
    reaction_groups(msg)
        .into_iter()
        .take(limit)
        .map(|g| g.icon)
        .collect()
}

/// Shorten a long UID when a display name is unavailable (`<= 8` chars kept as-is, empty -> `"?"`).
pub fn short_uid(uid: &str) -> String {
    let t = uid.trim();
    if t.is_empty() {
        return "?".to_string();
    }
    if t.chars().count() <= 8 {
        return t.to_string();
    }
    let head: String = t.chars().take(6).collect();
    format!("{head}…")
}

/// Resolve a reactor's localized display name (server map -> 1:1 peer name -> short UID), tagging self.
pub fn reaction_name_with_lang(
    msg: &Message,
    uid: &str,
    self_uid: &str,
    peer_name: &str,
    group_thread: bool,
    lang: Lang,
) -> String {
    let raw = msg
        .reaction_users
        .get(uid)
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let peer = peer_name.trim();
    let is_self = !self_uid.is_empty() && uid == self_uid;
    let base = if !raw.is_empty() {
        raw
    } else if !is_self && !group_thread && !peer.is_empty() {
        peer.to_string()
    } else {
        short_uid(uid)
    };
    if is_self {
        format!("{base} {}", t(lang, "(Bạn)", "(You)"))
    } else {
        base
    }
}

/// Build the sorted list of reactors for the reaction viewer modal with localized self tag.
pub fn reaction_people_with_lang(
    msg: &Message,
    self_uid: &str,
    peer_name: &str,
    group_thread: bool,
    lang: Lang,
) -> Vec<ReactionPerson> {
    let mut order_idx: HashMap<String, usize> = HashMap::new();
    let mut order: Vec<(String, Vec<(String, usize)>)> = Vec::new();
    for g in reaction_groups(msg) {
        for uid in &g.uids {
            let idx = if let Some(&i) = order_idx.get(uid.as_str()) {
                i
            } else {
                let i = order.len();
                order_idx.insert(uid.clone(), i);
                order.push((uid.clone(), Vec::new()));
                i
            };
            let entry = &mut order[idx];
            if let Some((_, c)) = entry.1.iter_mut().find(|(ic, _)| ic == &g.icon) {
                *c += 1;
            } else {
                entry.1.push((g.icon.clone(), 1));
            }
        }
    }
    let mut people: Vec<ReactionPerson> = order
        .into_iter()
        .map(|(uid, counts)| {
            let name = reaction_name_with_lang(msg, &uid, self_uid, peer_name, group_thread, lang);
            let codes = counts.iter().map(|(c, _)| c.clone()).collect();
            let total = counts.iter().map(|(_, n)| *n).sum();
            ReactionPerson {
                uid,
                name,
                codes,
                counts,
                total,
            }
        })
        .collect();
    people.sort_by(|a, b| {
        b.total
            .cmp(&a.total)
            .then(b.codes.len().cmp(&a.codes.len()))
            .then(a.name.cmp(&b.name))
    });
    people
}
