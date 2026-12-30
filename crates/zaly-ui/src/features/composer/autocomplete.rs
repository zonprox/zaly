//! @mention detection, :shortcode: emoji autocomplete, and trailing-phrase sticker suggestions.

use std::collections::HashSet;

use zalo_domain::model as domain;
use zaly_state::AppRegistry;

const EMOJI_HIDDEN: &[&str] = &[":-|", ":+", ";8", "/-jj", "/-JJ"];
const EMOJI_SKIP_RANGE: (usize, usize) = (87, 145);
const EMOJI_MAX_INDEX: usize = 1440;

const BUILTIN_SHORTCODE_SUGGESTIONS: &[(&str, &str)] = &[
    (":grinning:", "😀"),
    (":joy:", "😂"),
    (":smile:", "😄"),
    (":wink:", "😉"),
    (":heart_eyes:", "😍"),
    (":kissing_heart:", "😘"),
    (":sob:", "😭"),
    (":cry:", "😢"),
    (":sunglasses:", "😎"),
    (":thinking:", "🤔"),
    (":angry:", "😡"),
    (":heart:", "❤️"),
    (":fire:", "🔥"),
    (":thumbsup:", "👍"),
    (":ok_hand:", "👌"),
    (":pray:", "🙏"),
    (":clap:", "👏"),
    (":wave:", "👋"),
    (":coffee:", "☕"),
    (":beer:", "🍺"),
    (":cake:", "🎂"),
    (":gift:", "🎁"),
    (":sparkles:", "✨"),
    (":100:", "💯"),
    (":tada:", "🎉"),
    (":check:", "✅"),
    (":rocket:", "🚀"),
    (":star:", "⭐"),
    (":))", "😂"),
    (":)", "🙂"),
    (":(", "🙁"),
    (":((", "😭"),
    (":D", "😄"),
    (":o", "😮"),
    (":P", "😛"),
    (":*", "😘"),
    (":$", "😳"),
    (":-h", "😡"),
    (":handclap", "👏"),
    (":-bye", "👋"),
];

pub(crate) fn zalo_emoji_rows_filtered(
    entries: &[domain::EmojiEntry],
) -> Vec<(usize, String, String)> {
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

/// Extract trailing `@query` at the end of `draft` if the user is typing a group mention.
pub fn trailing_mention_query(draft: &str) -> Option<(usize, &str)> {
    let at = draft.rfind('@')?;
    if at > 0 {
        let prev = draft[..at].chars().last()?;
        if !prev.is_whitespace() {
            return None;
        }
    }
    let q = &draft[at + 1..];
    if q.contains('\n') || q.chars().count() > 32 {
        return None;
    }
    Some((at, q))
}

/// Extract trailing `:query` at the end of `draft` when typing an emoji shortcode.
pub fn trailing_shortcode_query(draft: &str) -> Option<(usize, &str)> {
    let colon = draft.rfind(':')?;
    if colon > 0 {
        let prev = draft[..colon].chars().last()?;
        if !prev.is_whitespace() {
            return None;
        }
    }
    let after = &draft[colon + 1..];
    if after.is_empty()
        || after.len() > 24
        || after.contains(char::is_whitespace)
        || after.ends_with(':')
    {
        return None;
    }
    if after.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some((colon, after))
}

fn fold_vi_ascii(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars().flat_map(|c| c.to_lowercase()) {
        let mapped = match ch {
            'à' | 'á' | 'ạ' | 'ả' | 'ã' | 'â' | 'ầ' | 'ấ' | 'ậ' | 'ẩ' | 'ẫ' | 'ă' | 'ằ' | 'ắ'
            | 'ặ' | 'ẳ' | 'ẵ' => 'a',
            'è' | 'é' | 'ẹ' | 'ẻ' | 'ẽ' | 'ê' | 'ề' | 'ế' | 'ệ' | 'ể' | 'ễ' => {
                'e'
            }
            'ì' | 'í' | 'ị' | 'ỉ' | 'ĩ' => 'i',
            'ò' | 'ó' | 'ọ' | 'ỏ' | 'õ' | 'ô' | 'ồ' | 'ố' | 'ộ' | 'ổ' | 'ỗ' | 'ơ' | 'ờ' | 'ớ'
            | 'ợ' | 'ở' | 'ỡ' => 'o',
            'ù' | 'ú' | 'ụ' | 'ủ' | 'ũ' | 'ư' | 'ừ' | 'ứ' | 'ự' | 'ử' | 'ữ' => {
                'u'
            }
            'ỳ' | 'ý' | 'ỵ' | 'ỷ' | 'ỹ' => 'y',
            'đ' => 'd',
            other => other,
        };
        out.push(mapped);
    }
    out
}

/// Detect keywords or emojis at the end of input to suggest dynamic stickers.
pub fn sticker_suggest_keyword(draft: &str) -> Option<String> {
    let raw = draft.trim();
    if raw.is_empty()
        || raw.starts_with('/')
        || raw.contains("http://")
        || raw.contains("https://")
        || trailing_mention_query(raw).is_some()
        || trailing_shortcode_query(raw).is_some()
    {
        return None;
    }

    const EMOJI_RULES: &[(&[char], &str)] = &[
        (
            &[
                '😂', '🤣', '😄', '😆', '😁', '😀', '🙂', '😊', '😜', '🤪', '😝', '😛', '😹',
            ],
            "cười",
        ),
        (
            &[
                '😭', '😢', '🙁', '😞', '😔', '😥', '😓', '😣', '😖', '😫', '😩', '😿', '🥺',
            ],
            "buồn",
        ),
        (
            &[
                '❤', '😍', '🥰', '💖', '💕', '💗', '💘', '💝', '💓', '💞', '🫶', '♥', '😻',
            ],
            "yêu",
        ),
        (&['😘', '😗', '😙', '😚', '💋'], "hôn"),
        (&['🤗', '🫂'], "ôm"),
        (&['💔'], "thất tình"),
        (&['😡', '😠', '🤬', '😤', '👿', '💢'], "giận"),
        (&['😴', '😪', '🥱', '💤'], "ngủ"),
        (
            &[
                '👍', '👌', '👏', '🔥', '💯', '⭐', '🌟', '✨', '🏆', '🥇', '🙌',
            ],
            "tuyệt vời",
        ),
        (&['🙏', '🙇', '🫡'], "cảm ơn"),
        (&['👋'], "tạm biệt"),
        (&['🎂', '🎉', '🎊', '🎁', '🥳', '🎈', '🥂'], "chúc mừng"),
        (&['🍺', '🍻', '🍷', '🥃', '🍹'], "nhậu"),
        (&['☕', '🧋', '🍵'], "cà phê"),
        (
            &[
                '🍜', '🍕', '🍔', '🍗', '😋', '🤤', '🍰', '🍱', '🍣', '🍲', '🍛',
            ],
            "ăn",
        ),
        (&['🤔', '🧐', '❓', '❔', '🤷'], "hỏi"),
        (&['😱', '😨', '😰', '😳', '😮', '😲', '🤯'], "bất ngờ"),
        (
            &[
                '😅', '😬', '🤭', '🙄', '😒', '😕', '🤐', '😶', '😐', '😑', '🫠',
            ],
            "ngại",
        ),
        (&['💪', '✊', '👊', '🤝', '✌', '⚡'], "cố lên"),
        (&['🤑', '💰', '💸', '💵', '💳', '🧧'], "tiền"),
        (&['🌹', '🥀', '💐', '🌸', '🌺', '🌻', '🌷'], "hoa"),
        (&['😎', '😏', '😉', '🤠', '🕶'], "ngầu"),
        (&['💩', '🤡', '💀', '🤦', '🙅'], "bó tay"),
        (&['🤒', '🤕', '🤢', '🤮', '🤧', '😷'], "ốm"),
        (&['🐱', '🐈', '😺', '😸', '🙀'], "mèo"),
        (&['🐶', '🐕', '🐩'], "chó"),
        (&['🌧', '⛈', '☀', '❄', '🌈', '☔'], "thời tiết"),
        (&['💻', '📊', '📝', '⏰', '📅'], "làm việc"),
        (&['🚗', '✈', '🏖', '🏝', '🧳'], "đi chơi"),
        (&['🤫', '🤐'], "bí mật"),
        (&['👻', '😈'], "ma"),
        (&['📞', '📱', '☎'], "gọi điện"),
    ];
    for ch in raw.chars().rev() {
        if ch == '\u{fe0f}' || ch == '\u{200d}' || ch.is_whitespace() {
            continue;
        }
        for &(chars, kw) in EMOJI_RULES {
            if chars.contains(&ch) {
                return Some(kw.to_string());
            }
        }
        break;
    }

    if raw.starts_with(':') {
        return None;
    }

    let last_clause = raw
        .rsplit(['\n', '.', ',', ';', '!', '?'])
        .find(|seg| !seg.trim().is_empty())
        .unwrap_or(raw);
    let raw_words: Vec<&str> = last_clause
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|c: char| matches!(c, '"' | '\'' | '(' | ')' | '[' | ']' | '-' | '~'))
        })
        .filter(|w| !w.is_empty())
        .collect();
    if raw_words.is_empty() {
        return None;
    }
    let ascii_words: Vec<String> = raw_words.iter().map(|w| fold_vi_ascii(w)).collect();
    let n = ascii_words.len();

    const PHRASE_RULES: &[(&[&str], &str)] = &[
        (
            &[
                "xin chao",
                "chao",
                "chao anh",
                "chao chi",
                "chao em",
                "chao ban",
                "chao moi nguoi",
                "chao buoi sang",
                "hello",
                "helo",
                "hi",
                "hii",
                "alo",
                "alo alo",
                "good morning",
                "morning",
            ],
            "xin chào",
        ),
        (
            &[
                "ok", "oke", "okie", "okay", "oki", "okela", "ok nha", "ok anh", "ok em", "ok ban",
                "duoc roi", "dc roi", "nhat tri", "dong y", "chot", "chot don", "duyet", "chuan",
                "ro roi", "hieu roi", "da ro", "done", "xong roi",
            ],
            "ok",
        ),
        (
            &[
                "haha",
                "hihi",
                "hehe",
                "kaka",
                "hoho",
                "ha ha",
                "cuoi",
                "buon cuoi",
                "mac cuoi",
                "cuoi xiu",
                "lol",
                "lmao",
                "hai qua",
                "hai huoc",
                "cuoi chet",
            ],
            "cười",
        ),
        (
            &[
                "cam on",
                "cam on anh",
                "cam on chi",
                "cam on em",
                "cam on ban",
                "cam on nhieu",
                "thanks",
                "thank",
                "thank you",
                "tks",
                "ty",
                "da ta",
                "doi on",
                "biet on",
            ],
            "cảm ơn",
        ),
        (
            &[
                "xin loi",
                "sorry",
                "sr",
                "sory",
                "loi minh",
                "thong cam",
                "bo qua",
                "tha loi",
                "ngai qua",
                "ngai ghe",
            ],
            "xin lỗi",
        ),
        (
            &[
                "ngu ngon",
                "di ngu",
                "ngu thoi",
                "buon ngu",
                "buon ngu qua",
                "good night",
                "g9",
                "ngu day",
                "kho",
                "chuc ngu ngon",
                "ngu trua",
            ],
            "ngủ",
        ),
        (
            &[
                "yeu",
                "yeu qua",
                "yeu anh",
                "yeu em",
                "thuong",
                "thuong qua",
                "love",
                "love you",
                "tha tim",
                "mai yeu",
                "nho qua",
                "nho anh",
                "nho em",
                "miss you",
                "iu",
            ],
            "yêu",
        ),
        (&["hon", "chut", "kiss", "hun"], "hôn"),
        (&["om", "om cai", "hug"], "ôm"),
        (
            &[
                "buon",
                "buon qua",
                "khoc",
                "huhu",
                "hu hu",
                "chan",
                "chan qua",
                "tui than",
                "toi nghiep",
                "sad",
                "khoc rong",
                "tram cam",
            ],
            "buồn",
        ),
        (
            &[
                "met",
                "met qua",
                "met moi",
                "duoi",
                "duoi qua",
                "oai",
                "ap luc",
                "kiet suc",
                "tired",
                "xiu ngang",
                "sap xiu",
                "het pin",
            ],
            "mệt",
        ),
        (
            &[
                "gian", "gian qua", "cau", "buc", "buc minh", "quao", "tuc", "tuc qua", "doi",
                "angry", "cay", "cay cu", "nong mat",
            ],
            "giận",
        ),
        (
            &[
                "tuyet",
                "tuyet voi",
                "dinh",
                "qua dinh",
                "mai dinh",
                "xin",
                "xin so",
                "ngon",
                "ngon qua",
                "xuat sac",
                "hay qua",
                "dep qua",
                "xinh",
                "xinh qua",
                "amazing",
                "good job",
                "tot lam",
                "vip",
                "10 diem",
            ],
            "tuyệt vời",
        ),
        (
            &[
                "cho", "cho chut", "cho xiu", "cho ti", "doi", "doi chut", "doi xiu", "doi ti",
                "ban", "dang ban", "dang hop", "chut nua", "lat nua",
            ],
            "chờ",
        ),
        (
            &[
                "an", "di an", "an trua", "an toi", "an sang", "an gi", "doi qua", "doi bung",
                "com trua", "bun dau", "lau", "nuong",
            ],
            "ăn",
        ),
        (
            &[
                "tra sua",
                "ca phe",
                "cafe",
                "cf",
                "tra da",
                "uong nuoc",
                "lam ly",
            ],
            "cà phê",
        ),
        (
            &[
                "nhau",
                "di nhau",
                "bia",
                "ruou",
                "dzo",
                "123 zo",
                "lam vai ly",
                "say",
            ],
            "nhậu",
        ),
        (
            &[
                "bye",
                "bye bye",
                "tam biet",
                "pp",
                "bai bai",
                "ve day",
                "di ve",
                "see you",
                "hen gap lai",
                "tan lam",
                "ve thoi",
            ],
            "tạm biệt",
        ),
        (
            &[
                "chuc mung",
                "sinh nhat",
                "hpbd",
                "happy birthday",
                "snvv",
                "nam moi",
                "chuc mung nam moi",
                "cuoi tuan vui ve",
                "congrats",
                "chuc may man",
            ],
            "chúc mừng",
        ),
        (
            &[
                "co len",
                "fighting",
                "chien",
                "chien thoi",
                "quyet tam",
                "co gang",
                "lam thoi",
                "het minh",
                "trien thoi",
                "trien",
            ],
            "cố lên",
        ),
        (
            &[
                "troi oi",
                "ua",
                "ha",
                "wtf",
                "that ha",
                "ao that",
                "bat ngo",
                "soc",
                "wow",
                "oi troi",
                "vai",
                "xiu",
                "khong the tin",
            ],
            "bất ngờ",
        ),
        (
            &[
                "so",
                "so qua",
                "hoang",
                "toang",
                "toang roi",
                "chet roi",
                "het cuu",
                "run qua",
                "nguy hiem",
                "cuu",
                "cuu voi",
            ],
            "sợ",
        ),
        (
            &[
                "tien",
                "luong",
                "luong ve",
                "giau",
                "chuyen khoan",
                "ting ting",
                "nhan tien",
                "dai gia",
                "het tien",
                "ngheo",
                "li xi",
                "no",
                "pay",
            ],
            "tiền",
        ),
        (
            &[
                "di choi",
                "du lich",
                "quay",
                "cuoi tuan",
                "chill",
                "xa hoi",
                "di bien",
                "picnic",
            ],
            "đi chơi",
        ),
        (
            &[
                "nghe may", "goi lai", "call nhe", "goi di", "goi dien", "nhac may",
            ],
            "gọi điện",
        ),
        (
            &[
                "mua", "mua to", "nang", "nang qua", "lanh qua", "nong qua", "bao",
            ],
            "thời tiết",
        ),
        (
            &[
                "gi vay",
                "sao the",
                "tai sao",
                "khong hieu",
                "cham hoi",
                "la sao",
                "cai gi",
                "dau roi",
                "o dau",
                "ai vay",
            ],
            "hỏi",
        ),
        (
            &[
                "deadline", "ot", "tang ca", "lam viec", "hop", "sep", "bao cao", "kpi",
            ],
            "làm việc",
        ),
        (
            &[
                "bo tay",
                "chiu",
                "chiu thua",
                "po tay",
                "het noi",
                "cang qua",
            ],
            "bó tay",
        ),
        (
            &["ngau", "chat", "chat qua", "cool", "vip pro", "ba dao"],
            "ngầu",
        ),
        (&["om", "benh", "sot", "dau dau", "cam cum", "ho qua"], "ốm"),
        (
            &[
                "khong sao",
                "ko sao",
                "k sao",
                "khong co gi",
                "ko co gi",
                "khong co chi",
            ],
            "không sao",
        ),
        (
            &["nhanh len", "gap", "gap qua", "tre roi", "muon roi"],
            "nhanh lên",
        ),
        (&["bi mat", "suyt", "im lang", "dung noi"], "bí mật"),
    ];

    let max_span = n.min(3);
    for span in (1..=max_span).rev() {
        let tail_ascii = ascii_words[n - span..n].join(" ");
        for &(triggers, kw) in PHRASE_RULES {
            if triggers.iter().any(|&pat| pat == tail_ascii) {
                return Some(kw.to_string());
            }
        }
    }

    None
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ShortcodeSuggestItem {
    pub code: String,
    pub insert: String,
    pub sprite_pos: String,
}

pub(super) fn compute_emoji_suggestions(
    draft: &str,
    entries: &[domain::EmojiEntry],
    reg: Option<&AppRegistry>,
) -> (Option<usize>, Vec<ShortcodeSuggestItem>) {
    let Some((colon_idx, partial)) = trailing_shortcode_query(draft) else {
        return (None, Vec::new());
    };
    let q = partial.to_ascii_lowercase();
    let full_prefix = format!(":{q}");
    let mut out: Vec<ShortcodeSuggestItem> = Vec::new();
    let mut seen_insert = HashSet::<String>::new();

    if !entries.is_empty() {
        for (_idx, code, pos) in zalo_emoji_rows_filtered(entries) {
            if out.len() >= 8 {
                break;
            }
            let low = code.to_ascii_lowercase();
            if !low.starts_with(':') {
                continue;
            }
            if low.starts_with(&full_prefix)
                || low.strip_prefix(':').is_some_and(|rest| rest.contains(&q))
            {
                let ins = reg
                    .map(|r| r.resolve_picker_insert(&code, &pos))
                    .unwrap_or_else(|| code.clone());
                if seen_insert.insert(ins.clone()) {
                    out.push(ShortcodeSuggestItem {
                        code,
                        insert: ins,
                        sprite_pos: pos,
                    });
                }
            }
        }
    }

    for &(code, uni) in BUILTIN_SHORTCODE_SUGGESTIONS {
        if out.len() >= 8 {
            break;
        }
        let low = code.to_ascii_lowercase();
        if (low.starts_with(&full_prefix)
            || low.strip_prefix(':').is_some_and(|rest| rest.contains(&q)))
            && seen_insert.insert(uni.to_string())
        {
            let sprite_pos = reg
                .and_then(|r| r.emoji_pos(code).or_else(|| r.emoji_pos(uni)))
                .unwrap_or_default();
            out.push(ShortcodeSuggestItem {
                code: code.to_string(),
                insert: uni.to_string(),
                sprite_pos,
            });
        }
    }

    if out.is_empty() {
        (None, out)
    } else {
        (Some(colon_idx), out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trailing_mention_query_parses_valid_mentions() {
        assert_eq!(trailing_mention_query("@"), Some((0, "")));
        assert_eq!(trailing_mention_query("@An"), Some((0, "An")));
        assert_eq!(trailing_mention_query("Chào @Tuấn"), Some((6, "Tuấn")));
        assert_eq!(trailing_mention_query("email@domain.com"), None);
        assert_eq!(trailing_mention_query("không có mention"), None);
        assert_eq!(trailing_mention_query("@a\nb"), None);
    }

    #[test]
    fn trailing_shortcode_query_detects_colon_prefix_only() {
        assert_eq!(trailing_shortcode_query(":gri"), Some((0, "gri")));
        assert_eq!(trailing_shortcode_query("Chào :fir"), Some((6, "fir")));
        assert_eq!(trailing_shortcode_query("12:30"), None);
        assert_eq!(trailing_shortcode_query(":30"), None);
        assert_eq!(trailing_shortcode_query("https://zalo.me"), None);
        assert_eq!(trailing_shortcode_query(":fire:"), None);
        assert_eq!(trailing_shortcode_query("hello :"), None);
    }

    #[test]
    fn sticker_suggest_keyword_matches_common_phrases() {
        assert_eq!(sticker_suggest_keyword("ok").as_deref(), Some("ok"));
        assert_eq!(
            sticker_suggest_keyword("Cảm ơn anh").as_deref(),
            Some("cảm ơn")
        );
        assert_eq!(
            sticker_suggest_keyword("cam on nhieu").as_deref(),
            Some("cảm ơn")
        );
        assert_eq!(
            sticker_suggest_keyword("haha buồn cười").as_deref(),
            Some("cười")
        );
        assert_eq!(
            sticker_suggest_keyword("Chào anh, cảm ơn anh").as_deref(),
            Some("cảm ơn")
        );
        assert_eq!(
            sticker_suggest_keyword("Chào anh hôm nay mình gửi file báo cáo cho anh xem"),
            None
        );
        assert_eq!(
            sticker_suggest_keyword("Hôm nay làm xong hết báo cáo rồi mệt quá đi ngủ thôi")
                .as_deref(),
            Some("ngủ")
        );
        assert_eq!(sticker_suggest_keyword("chào 😂").as_deref(), Some("cười"));
        assert_eq!(
            sticker_suggest_keyword("😂 cảm ơn").as_deref(),
            Some("cảm ơn")
        );
        assert_eq!(sticker_suggest_keyword("https://zalo.me/ok"), None);
        assert_eq!(sticker_suggest_keyword("Chào @An"), None);
        assert_eq!(sticker_suggest_keyword(":ok"), None);
        assert_eq!(sticker_suggest_keyword("salary secret"), None);
        assert_eq!(sticker_suggest_keyword("otp 482910"), None);
    }

    #[test]
    fn builtin_emoji_suggestions_match_partial_shortcodes() {
        let (start, items) = compute_emoji_suggestions("Chào :fir", &[], None);
        assert_eq!(start, Some(6));
        assert!(
            items
                .iter()
                .any(|it| it.code == ":fire:" && it.insert == "🔥")
        );
    }
}
