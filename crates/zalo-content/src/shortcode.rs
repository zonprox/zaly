//! Fast Zalo emoticon shortcode converter (`:o`, `:D`, `:))`, `:)`, `:(`,
//! `:-h`, `/-heart`, `<3`, `:grinning:`...) to Unicode emoji and back to wire emoticons.
//!
//! Word-boundary detection rules:
//! - Only convert at start of string, after whitespace (`' '`, `'\n'`, `'\t'`), or immediately after another emoji;
//! - Only convert when terminated by space/newline (while typing) or end of string (on send),
//!   ensuring `"12:30"`, `"http://..."`, `"foo:bar"` are never misconverted.

/// Mapping table from Zalo emoticon codes (case-insensitive) to corresponding Unicode characters.
const EMOTICONS: &[(&str, &str)] = &[
    // Smile / happy
    (":))", "😂"),
    (":)))", "😂"),
    (":-))", "😂"),
    (":d", "😄"),
    (":-d", "😄"),
    (";d", "😜"),
    (";-d", "😜"),
    (":)", "🙂"),
    (":-)", "🙂"),
    (":>", "😆"),
    (":->", "😆"),
    (";-)", "😉"),
    (";)", "😉"),
    ("x-)", "😆"),
    ("8-)", "😎"),
    ("b-)", "😎"),
    ("$-)", "🤑"),
    // Sad / cry / shy / surprised
    (":((", "😭"),
    (":(((", "😭"),
    (":-((", "😭"),
    (":')", "😢"),
    (":(", "🙁"),
    (":-(", "🙁"),
    (":~", "😣"),
    (":o", "😮"),
    (":-o", "😮"),
    (";o", "😲"),
    (":p", "😛"),
    (":-p", "😛"),
    (";p", "😜"),
    (":3", "😗"),
    (":*", "😘"),
    (":-*", "😘"),
    (":$", "😳"),
    (":|", "😐"),
    (":-|", "😐"),
    (":v", "😏"),
    (":x", "😶"),
    (":z", "😴"),
    ("|-)", "😪"),
    (":b", "😋"),
    (":!", "😬"),
    (":q", "😤"),
    (":t", "😖"),
    (":l", "😓"),
    (":-l", "😓"),
    (":-r", "🤪"),
    (":-<", "😒"),
    (":-f", "😵"),
    (":-h", "😡"),
    ("&-(", "😫"),
    ("p-(", "😠"),
    (":--|", "😑"),
    (">-|", "😠"),
    (";?", "🤔"),
    (";!", "😱"),
    (";-!", "😱"),
    (";s", "😰"),
    (";-s", "😰"),
    (";x", "🤐"),
    (";-x", "🤐"),
    (";xx", "😵"),
    (";-/", "😕"),
    ("--b", "🙄"),
    (":wipe", "😅"),
    (":-dig", "🤭"),
    (";g", "🤭"),
    ("8*", "😵"),
    (";f", "😰"),
    (":;", "🤨"),
    (";-a", "😚"),
    (":handclap", "👏"),
    (":-bye", "👋"),
    (":christmas_tree:", "🎄"),
    (":snowman:", "☃️"),
    (":gift:", "🎁"),
    // Zalo symbols `/-...` and `<3`
    ("<3", "❤️"),
    ("</3", "💔"),
    ("/-heart", "❤️"),
    ("/-break", "💔"),
    ("/-showlove", "😍"),
    ("/-loveu", "🥰"),
    ("/-strong", "👍"),
    ("/-weak", "👎"),
    ("/-ok", "👌"),
    ("/-v", "✌️"),
    ("/-thanks", "🙏"),
    ("/-punch", "👊"),
    ("/-no", "🙅"),
    ("/-bad", "👎"),
    ("/-rose", "🌹"),
    ("/-fade", "🥀"),
    ("/-beer", "🍺"),
    ("/-coffee", "☕"),
    ("/-cake", "🎂"),
    ("/-bd", "🎁"),
    ("/-bome", "💣"),
    ("/-shit", "💩"),
    ("/-flag", "🚩"),
    ("/-li", "⚡"),
    ("/-share", "🤝"),
    ("_()_", "🙇"),
];

/// Look up an ASCII emoticon code (case-insensitive), falling back to an optional `:colon:`
/// sprite-map resolver (`colon_lookup(lowercase_code) -> Option<String>`).
pub fn lookup_shortcode_with<F>(token: &str, colon_lookup: F) -> Option<String>
where
    F: FnOnce(&str) -> Option<String>,
{
    if token.is_empty() {
        return None;
    }
    let low = token.to_ascii_lowercase();
    for (code, uni) in EMOTICONS {
        if *code == low {
            return Some((*uni).to_string());
        }
    }
    if low.len() >= 3 && low.starts_with(':') && low.ends_with(':') {
        return colon_lookup(&low);
    }
    None
}

/// Look up an ASCII emoticon code (case-insensitive) without a sprite map.
pub fn lookup_shortcode(token: &str) -> Option<String> {
    lookup_shortcode_with(token, |_| None)
}

/// Resolve an Emoji Picker cell click into Unicode using optional sprite-map lookups.
pub fn resolve_picker_insert_with<P, C>(
    code: &str,
    pos: &str,
    unicode_for_pos: P,
    colon_lookup: C,
) -> String
where
    P: Fn(&str) -> Option<String>,
    C: FnOnce(&str) -> Option<String>,
{
    let trimmed = code.trim();
    if !trimmed.is_ascii() {
        return trimmed.to_string();
    }
    if trimmed.starts_with(':')
        && trimmed.ends_with(':')
        && trimmed.len() >= 3
        && let Some(uni) = unicode_for_pos(pos)
    {
        return uni;
    }
    if let Some(uni) = lookup_shortcode_with(trimmed, colon_lookup) {
        return uni;
    }
    if let Some(uni) = unicode_for_pos(pos) {
        return uni;
    }
    trimmed.to_string()
}

fn is_emoji_char(ch: char) -> bool {
    let cp = ch as u32;
    (0x1F300..=0x1FAFF).contains(&cp)
        || (0x2600..=0x27BF).contains(&cp)
        || cp == 0xFE0F
        || cp == 0x200D
}

fn valid_left_boundary(prefix: &str) -> bool {
    match prefix.chars().next_back() {
        None => true,
        Some(c) => c.is_whitespace() || is_emoji_char(c),
    }
}

/// Auto-convert shortcodes immediately on typing the final character (without waiting for Space),
/// using `colon_lookup` for `:colon:` codes.
pub fn convert_instant_shortcode_with<F>(draft: &str, mut colon_lookup: F) -> Option<String>
where
    F: FnMut(&str) -> Option<String>,
{
    if draft.is_empty() {
        return None;
    }
    if let Some(conv) = convert_trailing_shortcode_with(draft, |tok| colon_lookup(tok)) {
        return Some(conv);
    }
    if let Some(prefix) = draft.strip_suffix("🙂)") {
        let opens = prefix.chars().filter(|&c| c == '(').count();
        let closes = prefix.chars().filter(|&c| c == ')').count();
        if opens <= closes {
            return Some(format!("{prefix}😂"));
        }
    }
    if let Some(prefix) = draft.strip_suffix("🙁(") {
        return Some(format!("{prefix}😭"));
    }
    let mut tok_start = draft.len();
    for (idx, ch) in draft.char_indices().rev() {
        if ch.is_whitespace() || is_emoji_char(ch) {
            break;
        }
        tok_start = idx;
    }
    let token = &draft[tok_start..];
    if token.is_empty() || token.len() > 24 {
        return None;
    }
    let prefix = &draft[..tok_start];
    if !valid_left_boundary(prefix) {
        return None;
    }
    let uni = lookup_shortcode_with(token, colon_lookup)?;
    let mut out = String::with_capacity(prefix.len() + uni.len());
    out.push_str(prefix);
    out.push_str(&uni);
    Some(out)
}

/// Auto-convert ASCII shortcodes immediately on typing the final character.
pub fn convert_instant_shortcode(draft: &str) -> Option<String> {
    convert_instant_shortcode_with(draft, |_| None)
}

/// Reverse-map core Zalo emojis (on send) back to native Zalo emoticon codes (`:o`, `:D`, `:))`,
/// `/-heart`, `/-strong`, `:-h`, `:>`...) so both Zaly and Zalo Mobile/PC recipients render
/// native Zalo emoticons.
pub fn to_zalo_wire_emoticons(text: &str) -> String {
    const WIRE_MAP: &[(&str, &str)] = &[
        ("😂", ":))"),
        ("😄", ":D"),
        ("🙂", ":)"),
        ("😆", ":>"),
        ("😉", ";-)"),
        ("😎", "B-)"),
        ("😭", ":-(( "),
        ("😢", ":')"),
        ("🙁", ":("),
        ("😮", ":o"),
        ("😛", ":P"),
        ("😘", ":*"),
        ("😳", ":$"),
        ("😡", ":-h"),
        ("❤️", "/-heart"),
        ("❤", "/-heart"),
        ("💔", "/-break"),
        ("😍", "/-showlove"),
        ("👍", "/-strong"),
        ("👎", "/-weak"),
        ("👌", "/-ok"),
        ("✌️", "/-v"),
        ("✌", "/-v"),
        ("🙏", "/-thanks"),
        ("👊", "/-punch"),
        ("🌹", "/-rose"),
        ("🥀", "/-fade"),
        ("🍺", "/-beer"),
        ("☕", "/-coffee"),
        ("🎂", "/-cake"),
        ("🎁", "/-bd"),
        ("💣", "/-bome"),
        ("💩", "/-shit"),
        ("⚡", "/-li"),
        ("🤝", "/-share"),
        ("👋", ":-bye"),
        ("👏", ":handclap"),
    ];
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        let mut matched = None;
        for &(uni, code) in WIRE_MAP {
            if rest.starts_with(uni) {
                matched = Some((uni.len(), code.trim()));
                break;
            }
        }
        if let Some((len, code)) = matched {
            if let Some(prev) = out.chars().next_back()
                && prev.is_ascii_alphanumeric()
            {
                out.push(' ');
            }
            out.push_str(code);
            i += len;
        } else {
            let ch = rest.chars().next().unwrap_or(' ');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

/// Auto-convert shortcode immediately before a newly typed space or newline using `colon_lookup`.
pub fn convert_trailing_shortcode_with<F>(draft: &str, colon_lookup: F) -> Option<String>
where
    F: FnOnce(&str) -> Option<String>,
{
    let last = draft.chars().next_back()?;
    if last != ' ' && last != '\n' {
        return None;
    }
    let body = &draft[..draft.len() - last.len_utf8()];
    if body.is_empty() {
        return None;
    }
    let mut tok_start = body.len();
    for (idx, ch) in body.char_indices().rev() {
        if ch.is_whitespace() || is_emoji_char(ch) {
            break;
        }
        tok_start = idx;
    }
    let token = &body[tok_start..];
    if token.is_empty() || token.len() > 24 {
        return None;
    }
    let prefix = &body[..tok_start];
    if !valid_left_boundary(prefix) {
        return None;
    }
    let uni = lookup_shortcode_with(token, colon_lookup)?;
    let mut out = String::with_capacity(prefix.len() + uni.len() + last.len_utf8());
    out.push_str(prefix);
    out.push_str(&uni);
    out.push(last);
    Some(out)
}

/// Auto-convert ASCII shortcode immediately before a newly typed space or newline.
pub fn convert_trailing_shortcode(draft: &str) -> Option<String> {
    convert_trailing_shortcode_with(draft, |_| None)
}

/// Convert all valid shortcodes with word boundaries before sending, using `colon_lookup` for `:colon:` codes.
pub fn convert_all_shortcodes_with<F>(text: &str, mut colon_lookup: F) -> String
where
    F: FnMut(&str) -> Option<String>,
{
    let mut out = String::with_capacity(text.len());
    let mut tok_start: Option<usize> = None;
    for (idx, ch) in text.char_indices() {
        if ch.is_whitespace() || is_emoji_char(ch) {
            if let Some(s) = tok_start.take() {
                let tok = &text[s..idx];
                if let Some(uni) = lookup_shortcode_with(tok, |c| colon_lookup(c)) {
                    out.push_str(&uni);
                } else {
                    out.push_str(tok);
                }
            }
            out.push(ch);
        } else if tok_start.is_none() {
            tok_start = Some(idx);
        }
    }
    if let Some(s) = tok_start {
        let tok = &text[s..];
        if let Some(uni) = lookup_shortcode_with(tok, colon_lookup) {
            out.push_str(&uni);
        } else {
            out.push_str(tok);
        }
    }
    out
}

/// Convert all valid ASCII shortcodes with word boundaries before sending.
pub fn convert_all_shortcodes(text: &str) -> String {
    convert_all_shortcodes_with(text, |_| None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_zalo_emoticons_on_space_and_preserves_timestamps_and_urls() {
        assert_eq!(
            convert_trailing_shortcode("Chào bạn :D "),
            Some("Chào bạn 😄 ".to_string())
        );
        assert_eq!(
            convert_trailing_shortcode("Ôi :o "),
            Some("Ôi 😮 ".to_string())
        );
        assert_eq!(
            convert_trailing_shortcode("Haha :)) "),
            Some("Haha 😂 ".to_string())
        );
        assert_eq!(
            convert_trailing_shortcode("Yêu /-heart "),
            Some("Yêu ❤️ ".to_string())
        );
        assert_eq!(convert_trailing_shortcode("Hẹn 12:30 "), None);
        assert_eq!(convert_trailing_shortcode("https://zalo.me/abc:d "), None);
        assert_eq!(convert_trailing_shortcode("foo:bar "), None);
        assert_eq!(convert_trailing_shortcode("Haha :)"), None);
    }

    #[test]
    fn converts_trailing_emoticon_on_send() {
        assert_eq!(convert_all_shortcodes("ok :D"), "ok 😄");
        assert_eq!(
            convert_all_shortcodes("Hẹn 12:30 nha :))"),
            "Hẹn 12:30 nha 😂"
        );
        assert_eq!(
            convert_all_shortcodes("https://example.com:8080/a"),
            "https://example.com:8080/a"
        );
    }

    #[test]
    fn converts_instant_shortcodes_without_space_and_upgrades_prefix_chain() {
        assert_eq!(convert_instant_shortcode("Ê :o"), Some("Ê 😮".to_string()));
        assert_eq!(
            convert_instant_shortcode("Hay :D"),
            Some("Hay 😄".to_string())
        );
        assert_eq!(
            convert_instant_shortcode("Chào :)"),
            Some("Chào 🙂".to_string())
        );
        assert_eq!(
            convert_instant_shortcode("Chào 🙂)"),
            Some("Chào 😂".to_string())
        );
        assert_eq!(
            convert_instant_shortcode("Buồn 🙁("),
            Some("Buồn 😭".to_string())
        );
        assert_eq!(convert_instant_shortcode("12:30"), None);
        assert_eq!(convert_instant_shortcode("https://zalo.me:8080"), None);
        assert_eq!(
            to_zalo_wire_emoticons("Ê 😮 😄 😂 ❤️ 👍"),
            "Ê :o :D :)) /-heart /-strong"
        );
    }

    #[test]
    fn colon_shortcode_delegates_to_lookup_callback() {
        let res = convert_all_shortcodes_with("hi :fire:", |code| {
            (code == ":fire:").then(|| "🔥".to_string())
        });
        assert_eq!(res, "hi 🔥");
    }
}
