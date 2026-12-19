//! Pure send-permission checks (`lock_send_msg`), shortcode-preserving RTF compilation,
//! outbound UTF-16 chunk planning, and optimistic/retry message identity helpers.

use gpui::App;
use zalo_content::rtf::{DEFAULT_MAX_UTF16_CHUNK, split_utf16_preserving_styles_and_mentions};
use zalo_content::shortcode::lookup_shortcode_with;
use zalo_domain::i18n::t;
use zalo_domain::model as domain;

use crate::AppRegistry;
use crate::actions::chat_helpers::msg_key as compute_msg_key;
use crate::stores::composer_fmt::ComposerFmt;
use crate::stores::{ConversationStore, InfoStore};

fn is_shortcode_emoji_boundary(ch: char) -> bool {
    let cp = ch as u32;
    ch.is_whitespace()
        || (0x1F300..=0x1FAFF).contains(&cp)
        || (0x2600..=0x27BF).contains(&cp)
        || cp == 0xFE0F
        || cp == 0x200D
}

/// Pure check returning `true` when `thread_id` is a group whose loaded `GroupInfo` enforces
/// `lock_send_msg` and `my_uid` is neither the group creator nor an admin.
pub fn is_thread_send_locked(
    conv: &ConversationStore,
    info: &InfoStore,
    my_uid: &str,
    thread_id: &str,
) -> bool {
    let tid = thread_id.trim();
    if tid.is_empty() {
        return false;
    }
    let group_opt = if info.group_info.id == tid {
        Some(&info.group_info)
    } else {
        info.group_info_cache.get(tid)
    };
    let Some(g) = group_opt else {
        return false;
    };
    let is_group = conv.threads.iter().any(|t| t.id == tid && t.group) || !g.id.is_empty();
    if !is_group || !g.settings.lock_send_msg {
        return false;
    }
    let uid = my_uid.trim();
    if uid.is_empty() {
        return true;
    }
    let is_creator = !g.creator_id.is_empty() && g.creator_id == uid;
    let is_admin_id = g.admin_ids.iter().any(|id| id == uid);
    let is_admin_member = g
        .members
        .iter()
        .any(|m| m.admin && (m.uid == uid || (!m.global.is_empty() && m.global == uid)));
    !(is_creator || is_admin_id || is_admin_member)
}

/// Pure helper returning `true` when there is an active conversation and sending is permitted.
pub fn can_send_in_thread(
    conv_store: &ConversationStore,
    info_store: &InfoStore,
    my_uid: &str,
) -> bool {
    let Some(tid) = conv_store.active.as_deref() else {
        return false;
    };
    !is_thread_send_locked(conv_store, info_store, my_uid, tid)
}

pub(crate) fn ensure_can_send_in_thread(reg: &AppRegistry, thread_id: &str, cx: &mut App) -> bool {
    let my_uid = reg.session.read(cx).effective_uid().to_string();
    let locked = is_thread_send_locked(
        reg.conversation.read(cx),
        reg.info.read(cx),
        &my_uid,
        thread_id,
    );
    if locked {
        let lang = reg.lang(cx);
        reg.show_toast(
            t(
                lang,
                "Chỉ trưởng hoặc phó nhóm mới có quyền gửi tin nhắn",
                "Only group owners or admins can send messages",
            ),
            true,
            cx,
        );
        return false;
    }
    true
}

/// Convert Zalo ASCII/`:colon:` shortcodes while preserving and remapping rich-text spans
/// before compiling final UTF-16 [`domain::RtfStyleSpan`] offsets.
pub(crate) fn compile_draft_with_shortcodes_using<F>(
    fmt: &ComposerFmt,
    draft: &str,
    mut colon_lookup: F,
) -> (String, Vec<domain::RtfStyleSpan>)
where
    F: FnMut(&str) -> Option<String>,
{
    let (clean, mut adjusted) = fmt.compile_for_send_parts(draft);
    let mut out = String::with_capacity(clean.len());
    let mut replacements: Vec<(usize, usize, usize, usize)> = Vec::new();
    let mut tok_start: Option<usize> = None;

    for (idx, ch) in clean.char_indices() {
        if is_shortcode_emoji_boundary(ch) {
            if let Some(s) = tok_start.take() {
                let tok = &clean[s..idx];
                if let Some(uni) = lookup_shortcode_with(tok, |c| colon_lookup(c)) {
                    let ns = out.len();
                    out.push_str(&uni);
                    replacements.push((s, idx, ns, out.len()));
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
        let tok = &clean[s..];
        if let Some(uni) = lookup_shortcode_with(tok, colon_lookup) {
            let ns = out.len();
            out.push_str(&uni);
            replacements.push((s, clean.len(), ns, out.len()));
        } else {
            out.push_str(tok);
        }
    }

    adjusted.apply_replacements_to_spans(&replacements, out.len());
    let styles = adjusted.to_rtf_style_spans(&out);
    (out, styles)
}

pub(crate) fn compile_draft_with_shortcodes(
    fmt: &ComposerFmt,
    draft: &str,
    engine: &zalo_engine::ZaloEngine,
) -> (String, Vec<domain::RtfStyleSpan>) {
    compile_draft_with_shortcodes_using(fmt, draft, |code| {
        let pos = engine.stickers().emoji_pos(code)?;
        engine.stickers().emoji_unicode_for_pos(&pos)
    })
}

pub(crate) fn build_optimistic_sent_message(
    sent_tuple: (String, String),
    chunk: domain::PendingSendPayload,
    my_uid: &str,
    my_name: &str,
    quote: Option<domain::QuoteMeta>,
    ts: i64,
) -> domain::Message {
    let (cli_id, msg_id) = sent_tuple;
    domain::Message {
        id: msg_id,
        cli_id,
        text: chunk.text,
        ts,
        mine: true,
        sender: my_name.to_string(),
        sender_uid: my_uid.to_string(),
        kind: "webchat".into(),
        quote,
        mentions: chunk.mentions,
        ..Default::default()
    }
}

pub(crate) fn begin_retry_on_messages(
    messages: &mut [domain::Message],
    msg_key: &str,
    my_uid: &str,
) -> Option<domain::PendingSendPayload> {
    let pos = messages.iter().position(|m| {
        m.failed && (compute_msg_key(m) == msg_key || m.cli_id == msg_key || m.id == msg_key)
    })?;
    let m = &mut messages[pos];
    let payload = m.failed_payload.clone().or_else(|| {
        if m.text.trim().is_empty() {
            return None;
        }
        Some(domain::PendingSendPayload {
            text: m.text.clone(),
            mentions: m.mentions.clone(),
            quote: m.quote.as_ref().map(|q| domain::SendQuote {
                from_uid: if q.owner_id.is_empty() {
                    my_uid.to_string()
                } else {
                    q.owner_id.clone()
                },
                owner: q.owner.clone(),
                msg_id: q.msg_id.clone(),
                cli_id: q.cli_id.clone(),
                msg_type: q.media_type.clone(),
                msg: q.msg.clone(),
                ts: q.ts,
                attach: None,
            }),
            styles: Vec::new(),
        })
    })?;
    m.failed = false;
    m.pending = true;
    Some(payload)
}

pub(crate) fn apply_retry_success_ids(
    msg: &mut domain::Message,
    sent_tuple: (String, String),
    ts: i64,
) {
    let (new_cli_id, new_id) = sent_tuple;
    msg.id = new_id;
    msg.cli_id = new_cli_id;
    msg.ts = ts;
    msg.pending = false;
    msg.failed = false;
    msg.failed_payload = None;
}

pub(crate) fn apply_retry_failure_on_messages(messages: &mut [domain::Message], msg_key: &str) {
    if let Some(m) = messages
        .iter_mut()
        .find(|m| compute_msg_key(m) == msg_key || m.cli_id == msg_key || m.id == msg_key)
    {
        m.pending = false;
        m.failed = true;
    }
}

pub(crate) fn plan_outbound_text_chunks(
    text: &str,
    styles: &[domain::RtfStyleSpan],
    mentions: &[domain::MentionSpan],
    quote: Option<&domain::SendQuote>,
) -> Vec<domain::PendingSendPayload> {
    if text.is_empty() {
        return Vec::new();
    }
    if text.encode_utf16().count() <= DEFAULT_MAX_UTF16_CHUNK {
        return vec![domain::PendingSendPayload {
            text: text.to_string(),
            mentions: mentions.to_vec(),
            quote: quote.cloned(),
            styles: styles.to_vec(),
        }];
    }
    split_utf16_preserving_styles_and_mentions(text, styles, mentions, DEFAULT_MAX_UTF16_CHUNK)
        .into_iter()
        .enumerate()
        .map(|(idx, chunk)| domain::PendingSendPayload {
            text: chunk.text,
            mentions: chunk.mentions,
            quote: if idx == 0 { quote.cloned() } else { None },
            styles: chunk.styles,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::chat_helpers::dedupe_messages;
    use crate::runtime::is_managed_paste_temp_file;
    use crate::stores::ComposerStore;
    use crate::stores::composer_fmt::FmtOp;
    use crate::stores::types::PendingAttachment;

    #[test]
    fn split_utf16_chunks_preserves_order_styles_mentions_and_single_quote() {
        let mut text = String::new();
        for i in 0..300 {
            if i > 0 {
                text.push(' ');
            }
            text.push_str("word123456");
        }
        assert!(text.encode_utf16().count() > DEFAULT_MAX_UTF16_CHUNK);
        let styles = vec![
            domain::RtfStyleSpan {
                start: 0,
                len: 10,
                st: "b".into(),
            },
            domain::RtfStyleSpan {
                start: 2100,
                len: 10,
                st: "i".into(),
            },
        ];
        let mentions = vec![domain::MentionSpan {
            uid: "u1".into(),
            pos: 2100,
            len: 4,
        }];
        let quote = domain::SendQuote {
            msg_id: "q1".into(),
            msg: "quoted".into(),
            ..Default::default()
        };

        let chunks = plan_outbound_text_chunks(&text, &styles, &mentions, Some(&quote));
        assert!(chunks.len() >= 2);
        assert!(
            chunks
                .iter()
                .all(|c| c.text.encode_utf16().count() <= DEFAULT_MAX_UTF16_CHUNK)
        );
        assert!(chunks[0].quote.is_some());
        assert!(chunks[1..].iter().all(|c| c.quote.is_none()));
        let reassembled: String = chunks.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(reassembled, text);
        assert!(!chunks[0].styles.is_empty());
        assert!(chunks.iter().any(|c| !c.mentions.is_empty()));
    }

    #[test]
    fn optimistic_message_ids_match_sent_ids_tuple_and_dedupe_with_echo() {
        let sent_tuple = ("cli-170000".to_string(), "srv-9988".to_string());
        let chunk = domain::PendingSendPayload {
            text: "Hello world".into(),
            ..Default::default()
        };
        let optimistic =
            build_optimistic_sent_message(sent_tuple, chunk, "u1", "Me", None, 1_700_000_000_000);
        assert_eq!(optimistic.id, "srv-9988");
        assert_eq!(optimistic.cli_id, "cli-170000");

        let echo = domain::Message {
            id: "srv-9988".into(),
            cli_id: "cli-170000".into(),
            text: "Hello world".into(),
            ts: 1_700_000_000_001,
            mine: true,
            delivered: true,
            ..Default::default()
        };
        let mut list = vec![optimistic, echo];
        dedupe_messages(&mut list);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "srv-9988");
        assert_eq!(list[0].cli_id, "cli-170000");
        assert!(list[0].delivered);
    }

    #[test]
    fn retry_failed_message_preserves_payload_on_chunk_failure_and_recovers_ids() {
        let mut messages = vec![domain::Message {
            id: String::new(),
            cli_id: "local-failed-1".into(),
            text: "Styled chunk".into(),
            mine: true,
            failed: true,
            failed_payload: Some(domain::PendingSendPayload {
                text: "Styled chunk".into(),
                styles: vec![domain::RtfStyleSpan {
                    start: 0,
                    len: 6,
                    st: "b".into(),
                }],
                ..Default::default()
            }),
            ..Default::default()
        }];

        let payload =
            begin_retry_on_messages(&mut messages, "local-failed-1", "u1").expect("retry payload");
        assert_eq!(payload.styles.len(), 1);
        assert!(messages[0].pending);
        assert!(!messages[0].failed);

        // Simulated network failure restores failed=true while retaining failed_payload for next retry.
        apply_retry_failure_on_messages(&mut messages, "local-failed-1");
        assert!(!messages[0].pending);
        assert!(messages[0].failed);
        assert!(messages[0].failed_payload.is_some());

        // Second attempt succeeds with `(cli_id, msg_id)`.
        let _ = begin_retry_on_messages(&mut messages, "local-failed-1", "u1").unwrap();
        apply_retry_success_ids(
            &mut messages[0],
            ("cli-retry-2".into(), "srv-retry-9".into()),
            1_700_000_005_000,
        );
        assert_eq!(messages[0].id, "srv-retry-9");
        assert_eq!(messages[0].cli_id, "cli-retry-2");
        assert!(!messages[0].failed);
        assert!(!messages[0].pending);
        assert!(messages[0].failed_payload.is_none());
    }

    #[test]
    fn can_send_in_thread_enforces_lock_send_msg_and_allows_admins() {
        let mut conv = ConversationStore::default();
        conv.threads.push(domain::Thread {
            id: "g1".into(),
            group: true,
            ..Default::default()
        });
        conv.active = Some("g1".into());

        let mut info = InfoStore::new();
        let g = domain::GroupInfo {
            id: "g1".into(),
            creator_id: "owner1".into(),
            admin_ids: vec!["admin1".into()],
            settings: domain::GroupSettings {
                lock_send_msg: true,
                ..Default::default()
            },
            members: vec![domain::GroupMember {
                uid: "admin2".into(),
                admin: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        info.cache_group_info("g1".into(), g.clone(), Some("g1"));
        info.set_group_info(g);

        assert!(!can_send_in_thread(&conv, &info, "member9"));
        assert!(!can_send_in_thread(&conv, &info, ""));
        assert!(can_send_in_thread(&conv, &info, "owner1"));
        assert!(can_send_in_thread(&conv, &info, "admin1"));
        assert!(can_send_in_thread(&conv, &info, "admin2"));

        // Switching active thread to an unhydrated group `g2` must NOT inherit `g1`'s lock_send_msg.
        conv.threads.push(domain::Thread {
            id: "g2".into(),
            group: true,
            ..Default::default()
        });
        conv.active = Some("g2".into());
        assert!(can_send_in_thread(&conv, &info, "member9"));
    }

    #[test]
    fn compile_draft_with_shortcodes_keeps_utf16_style_offsets_exact() {
        let mut fmt = ComposerFmt::default();
        let draft = "Hi :smile: bold text :D end";
        let bold_s = draft.find("bold").unwrap();
        let bold_e = bold_s + "bold".len();
        let end_s = draft.find("end").unwrap();
        fmt.apply_op_to_range(draft, bold_s..bold_e, FmtOp::ToggleBold);
        fmt.apply_op_to_range(draft, end_s..draft.len(), FmtOp::ToggleItalic);

        let (text, spans) = compile_draft_with_shortcodes_using(&fmt, draft, |code| {
            (code == ":smile:").then(|| "😄".to_string())
        });
        assert_eq!(text, "Hi 😄 bold text 😄 end");
        let u16_units: Vec<u16> = text.encode_utf16().collect();
        let bold_span = spans.iter().find(|s| s.st == "b").expect("bold span");
        let italic_span = spans.iter().find(|s| s.st == "i").expect("italic span");
        assert_eq!(
            String::from_utf16(&u16_units[bold_span.start..bold_span.start + bold_span.len])
                .unwrap(),
            "bold"
        );
        assert_eq!(
            String::from_utf16(&u16_units[italic_span.start..italic_span.start + italic_span.len])
                .unwrap(),
            "end"
        );
    }

    #[test]
    fn tracked_paste_temp_files_cleanup_on_remove_and_session_reset() {
        let (p1, f1) =
            zaly_platform::process::create_private_temp_file("zaly-paste", "png").expect("paste 1");
        drop(f1);
        let (p2, f2) =
            zaly_platform::process::create_private_temp_file("zaly-paste", "png").expect("paste 2");
        drop(f2);
        assert!(is_managed_paste_temp_file(&p1));
        assert!(is_managed_paste_temp_file(&p2));

        let mut comp = ComposerStore::new();
        comp.track_paste_temp(&p1);
        comp.track_paste_temp(&p2);
        comp.pending_attachments.push(PendingAttachment {
            path: p2.to_string_lossy().into_owned(),
            name: "p2.png".into(),
            preview_url: String::new(),
            is_image: true,
        });

        let to_del = comp.take_unreferenced_paste_temps(&[p1.clone(), p2.clone()]);
        assert_eq!(to_del, vec![p1.clone()]);
        for p in to_del {
            let _ = std::fs::remove_file(p);
        }
        assert!(!p1.exists());
        assert!(p2.exists());

        let drained = comp.drain_tracked_paste_temps();
        assert_eq!(drained, vec![p2.clone()]);
        for p in drained {
            let _ = std::fs::remove_file(p);
        }
        assert!(!p2.exists());
    }
}
