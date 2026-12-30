//! `@mention` segment splitter supporting UTF-16 server spans and `@name` / `@All` matching.

use std::collections::HashMap;

use zalo_domain::model::group::GroupMember;
use zalo_domain::model::message::MentionSpan;

const MAX_MENTION_AT_PROBES: usize = 64;

/// Segment produced by splitting message text across `@mention` spans.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MentionSegment {
    Text(String),
    Mention {
        text: String,
        uid: String,
        is_all: bool,
    },
}

fn utf16_to_byte_start(boundaries: &[(usize, usize)], u16_off: usize) -> Option<usize> {
    let total_u16 = boundaries.last().map(|x| x.0).unwrap_or(0);
    if u16_off >= total_u16 {
        return None;
    }
    match boundaries.binary_search_by_key(&u16_off, |&(u, _)| u) {
        Ok(i) => Some(boundaries[i].1),
        Err(i) => Some(boundaries[i.saturating_sub(1)].1),
    }
}

fn utf16_to_byte_end(boundaries: &[(usize, usize)], u16_off: usize) -> usize {
    let total_u16 = boundaries.last().map(|x| x.0).unwrap_or(0);
    let clamped = u16_off.min(total_u16);
    match boundaries.binary_search_by_key(&clamped, |&(u, _)| u) {
        Ok(i) => boundaries[i].1,
        Err(i) => boundaries
            .get(i)
            .or_else(|| boundaries.last())
            .map(|x| x.1)
            .unwrap_or(0),
    }
}

fn is_mention_boundary_before(text: &str, at_byte: usize) -> bool {
    if at_byte == 0 {
        return true;
    }
    match text[..at_byte].chars().next_back() {
        None => true,
        Some(ch) => !ch.is_alphanumeric() && ch != '_' && ch != '.',
    }
}

fn is_mention_boundary_after(text: &str, end_byte: usize) -> bool {
    if end_byte >= text.len() {
        return true;
    }
    match text[end_byte..].chars().next() {
        None => true,
        Some(ch) => !ch.is_alphanumeric() && ch != '_',
    }
}

/// Split message text into plain text segments and `@mention` tags.
pub fn split_mentions(
    text: &str,
    mentions: &[MentionSpan],
    members: &[GroupMember],
) -> Vec<MentionSegment> {
    if text.is_empty() {
        return Vec::new();
    }

    if !mentions.is_empty() {
        let mut boundaries: Vec<(usize, usize)> = Vec::with_capacity(text.chars().count() + 1);
        let mut u16_pos = 0usize;
        for (byte_idx, ch) in text.char_indices() {
            boundaries.push((u16_pos, byte_idx));
            u16_pos += ch.len_utf16();
        }
        boundaries.push((u16_pos, text.len()));

        let mut resolved: Vec<(usize, usize, String)> = Vec::with_capacity(mentions.len());
        for sp in mentions {
            if sp.len == 0 {
                continue;
            }
            let Some(start_b) = utf16_to_byte_start(&boundaries, sp.pos) else {
                continue;
            };
            let end_u16 = sp.pos.saturating_add(sp.len);
            let end_b = utf16_to_byte_end(&boundaries, end_u16);
            if start_b < end_b && end_b <= text.len() {
                resolved.push((start_b, end_b, sp.uid.clone()));
            }
        }
        resolved.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));

        if !resolved.is_empty() {
            let mut out = Vec::new();
            let mut cursor = 0usize;
            for (start_b, end_b, uid) in resolved {
                if start_b < cursor {
                    continue;
                }
                if start_b > cursor {
                    out.push(MentionSegment::Text(text[cursor..start_b].to_string()));
                }
                let slice = &text[start_b..end_b];
                let is_all = uid == "-1" || slice.eq_ignore_ascii_case("@all");
                out.push(MentionSegment::Mention {
                    text: slice.to_string(),
                    uid,
                    is_all,
                });
                cursor = end_b;
            }
            if cursor < text.len() {
                out.push(MentionSegment::Text(text[cursor..].to_string()));
            }
            return out;
        }
    }

    if !text.contains('@') {
        return vec![MentionSegment::Text(text.to_string())];
    }

    let mut by_first_char: HashMap<char, Vec<(&str, &str)>> = HashMap::new();
    for m in members {
        let name = m.name.trim();
        let uid = m.uid.trim();
        if let Some(first_ch) = name.chars().next()
            && !uid.is_empty()
        {
            by_first_char.entry(first_ch).or_default().push((name, uid));
        }
    }
    for list in by_first_char.values_mut() {
        list.sort_by_key(|m| std::cmp::Reverse(m.0.len()));
    }

    let mut out = Vec::new();
    let mut plain_start = 0usize;
    let mut scan = 0usize;
    let mut probes = 0usize;
    while let Some(rel) = text[scan..].find('@') {
        if probes >= MAX_MENTION_AT_PROBES {
            break;
        }
        probes += 1;
        let at_idx = scan + rel;
        if !is_mention_boundary_before(text, at_idx) {
            scan = at_idx + 1;
            continue;
        }
        let after_at = at_idx + 1;
        let rest = &text[after_at..];

        let mut matched: Option<(usize, String, bool)> = None;
        if let Some(first_ch) = rest.chars().next()
            && let Some(bucket) = by_first_char.get(&first_ch)
        {
            for &(name, uid) in bucket {
                if rest.starts_with(name) {
                    let end_b = after_at + name.len();
                    if is_mention_boundary_after(text, end_b) {
                        matched = Some((end_b, uid.to_string(), false));
                        break;
                    }
                }
            }
        }
        if rest.len() >= 3 && rest.is_char_boundary(3) && rest[..3].eq_ignore_ascii_case("all") {
            let end_b = after_at + 3;
            let all_better = matched.as_ref().is_none_or(|(m_end, _, _)| end_b > *m_end);
            if all_better && is_mention_boundary_after(text, end_b) {
                matched = Some((end_b, "-1".to_string(), true));
            }
        }

        if let Some((end_b, uid, is_all)) = matched {
            if at_idx > plain_start {
                out.push(MentionSegment::Text(text[plain_start..at_idx].to_string()));
            }
            out.push(MentionSegment::Mention {
                text: text[at_idx..end_b].to_string(),
                uid,
                is_all,
            });
            plain_start = end_b;
            scan = end_b;
        } else {
            scan = after_at;
        }
    }
    if plain_start < text.len() {
        out.push(MentionSegment::Text(text[plain_start..].to_string()));
    }
    if out.is_empty() {
        out.push(MentionSegment::Text(text.to_string()));
    }
    out
}

/// Extract outbound Zalo UTF-16 [`MentionSpan`] entries (`@All` -> `uid: "-1"`, `@MemberName` -> `uid`)
/// from an outgoing group message draft.
pub fn extract_outbound_mentions(text: &str, members: &[GroupMember]) -> Vec<MentionSpan> {
    if !text.contains('@') {
        return Vec::new();
    }
    let segs = split_mentions(text, &[], members);
    let mut out = Vec::new();
    let mut u16_pos = 0usize;
    for seg in segs {
        match seg {
            MentionSegment::Text(t) => {
                u16_pos += t.encode_utf16().count();
            }
            MentionSegment::Mention {
                text: m_txt, uid, ..
            } => {
                let len = m_txt.encode_utf16().count();
                if len > 0 && !uid.is_empty() {
                    out.push(MentionSpan {
                        uid,
                        pos: u16_pos,
                        len,
                    });
                }
                u16_pos += len;
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_utf16_mention_spans_and_member_fallback() {
        let segs = split_mentions(
            "👋 @Minh ơi",
            &[MentionSpan {
                uid: "u1".into(),
                pos: 3,
                len: 5,
            }],
            &[],
        );
        assert_eq!(
            segs,
            vec![
                MentionSegment::Text("👋 ".into()),
                MentionSegment::Mention {
                    text: "@Minh".into(),
                    uid: "u1".into(),
                    is_all: false,
                },
                MentionSegment::Text(" ơi".into()),
            ]
        );

        let members = vec![GroupMember {
            uid: "u2".into(),
            name: "Lan Anh".into(),
            ..Default::default()
        }];
        let segs2 = split_mentions("Chào @All và @Lan Anh nhé", &[], &members);
        assert_eq!(
            segs2,
            vec![
                MentionSegment::Text("Chào ".into()),
                MentionSegment::Mention {
                    text: "@All".into(),
                    uid: "-1".into(),
                    is_all: true,
                },
                MentionSegment::Text(" và ".into()),
                MentionSegment::Mention {
                    text: "@Lan Anh".into(),
                    uid: "u2".into(),
                    is_all: false,
                },
                MentionSegment::Text(" nhé".into()),
            ]
        );
    }

    #[test]
    fn extract_outbound_mentions_computes_exact_utf16_offsets_with_emoji_and_all() {
        let members = vec![GroupMember {
            uid: "u2".into(),
            name: "Lan Anh".into(),
            ..Default::default()
        }];
        // "👋 " = 2 UTF-16 units + 1 space = 3; "@All" = 4; " & " = 3; "@Lan Anh" = 8
        let spans = extract_outbound_mentions("👋 @All & @Lan Anh nhé", &members);
        assert_eq!(
            spans,
            vec![
                MentionSpan {
                    uid: "-1".into(),
                    pos: 3,
                    len: 4,
                },
                MentionSpan {
                    uid: "u2".into(),
                    pos: 10,
                    len: 8,
                },
            ]
        );
    }

    #[test]
    fn split_mentions_caps_fallback_at_probes() {
        let members = vec![GroupMember {
            uid: "u1".into(),
            name: "Alice".into(),
            ..Default::default()
        }];
        let mut msg = "@nobody ".repeat(MAX_MENTION_AT_PROBES + 10);
        msg.push_str("@Alice");
        let segs = split_mentions(&msg, &[], &members);
        // Once the fallback probe cap is reached, trailing text remains plain text without hanging.
        assert_eq!(segs.len(), 1);
        assert!(matches!(segs[0], MentionSegment::Text(_)));
    }
}
