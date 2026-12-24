//! Sync summary, rich draft compilation, per-thread draft persistence, emoji shortcode conversion, and unit tests.

use std::sync::Arc;
use std::time::Duration;

use gpui::{App, AsyncApp};
use zalo_domain::i18n::{self, Lang};
use zalo_domain::model as domain;
use zalo_domain::model::settings::ShellSettingsPatch;
use zalo_engine::ZaloEngine;

use crate::AppRegistry;
use crate::runtime::{spawn_bg, unix_ms};
use crate::stores::types::AppEvent;

pub fn sync_summary(lang: Lang, info: &domain::SyncProgress) -> String {
    if info.running {
        if lang.is_en() {
            format!(
                "Syncing ({}/{}) · {} threads · {} messages",
                info.round_done, info.round_total, info.conversations, info.messages
            )
        } else {
            format!(
                "Đang đồng bộ ({}/{}) · {} hội thoại · {} tin nhắn",
                info.round_done, info.round_total, info.conversations, info.messages
            )
        }
    } else if let Some(err) = info.error.as_deref().filter(|s| !s.is_empty()) {
        err.to_string()
    } else if info.messages > 0 {
        if lang.is_en() {
            format!("Synced {} messages", info.messages)
        } else {
            format!("Đã đồng bộ {} tin nhắn", info.messages)
        }
    } else {
        i18n::t(lang, "Đã đồng bộ xong", "Sync complete").to_string()
    }
}

fn colon_unicode(engine: &ZaloEngine, code: &str) -> Option<String> {
    let pos = engine.stickers().emoji_pos(code)?;
    engine.stickers().emoji_unicode_for_pos(&pos)
}

pub(crate) fn resolve_picker_insert(engine: &ZaloEngine, code: &str, pos: &str) -> String {
    zalo_content::shortcode::resolve_picker_insert_with(
        code,
        pos,
        |p| engine.stickers().emoji_unicode_for_pos(p),
        |c| colon_unicode(engine, c),
    )
}

/// Minimum quiet gap (ms) before live shortcode conversion runs, protecting OpenKey/EVKey
/// synthetic-Backspace IME bursts from altering repeated diacritic characters.
pub const IME_BURST_GUARD_MS: u64 = 80;

/// Returns `true` when `draft` ends with an ASCII non-alphabetic character (e.g. `)`, `3`, ` `),
/// preventing premature conversion of partial Latin/Vietnamese words.
pub fn allows_instant_shortcode_trailing(draft: &str) -> bool {
    draft
        .chars()
        .next_back()
        .is_some_and(|c| c.is_ascii() && !c.is_ascii_alphabetic())
}

pub(crate) fn convert_instant_shortcode(engine: &ZaloEngine, draft: &str) -> Option<String> {
    if !allows_instant_shortcode_trailing(draft) {
        return None;
    }
    zalo_content::shortcode::convert_instant_shortcode_with(draft, |c| colon_unicode(engine, c))
}

pub fn to_zalo_wire_emoticons(text: &str) -> String {
    zalo_content::shortcode::to_zalo_wire_emoticons(text)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DraftSnapshot {
    pub thread_id: String,
    pub draft_text: String,
    pub fmt_json: String,
    pub quote_json: String,
}

impl DraftSnapshot {
    pub fn is_empty(&self) -> bool {
        self.draft_text.trim().is_empty() && self.fmt_json.is_empty() && self.quote_json.is_empty()
    }
}

pub fn capture_composer_draft_snapshot(tid: &str, cx: &App) -> Option<DraftSnapshot> {
    let clean_tid = tid.trim();
    if clean_tid.is_empty() {
        return None;
    }
    let reg = AppRegistry::get(cx);
    let c = reg.composer.read(cx);
    if let Some(ref owner) = c.draft_thread_id
        && owner != clean_tid
    {
        return None;
    }
    Some(DraftSnapshot {
        thread_id: clean_tid.to_string(),
        draft_text: c.draft.clone(),
        fmt_json: c.serialize_fmt_json(),
        quote_json: c.serialize_quote_json(),
    })
}

fn persist_draft_snapshot_blocking(
    engine: &ZaloEngine,
    snap: &DraftSnapshot,
) -> Result<(), String> {
    let tid = snap.thread_id.trim();
    if tid.is_empty() {
        return Ok(());
    }
    if snap.is_empty() {
        engine.messaging().delete_thread_draft(tid)
    } else {
        engine.messaging().upsert_thread_draft(
            tid,
            &snap.draft_text,
            &snap.fmt_json,
            &snap.quote_json,
            unix_ms(),
        )
    }
}

/// Immediately persist (or delete when empty) a captured thread draft snapshot off the UI thread.
pub fn flush_thread_draft_snapshot(snap: DraftSnapshot, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || snap.thread_id.trim().is_empty() {
        return;
    }
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);
    spawn_bg(async move {
        let _ = tokio::task::spawn_blocking(move || {
            if engine.current_session_gen() == guard.session_gen {
                let _ = persist_draft_snapshot_blocking(&engine, &snap);
            }
        })
        .await;
    });
}

/// Flush the active thread's draft to SQLCipher immediately (safe to call on thread switch/close).
pub fn flush_thread_draft_now(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let active_tid = reg
        .composer
        .read(cx)
        .draft_thread_id
        .clone()
        .or_else(|| reg.conversation.read(cx).active.clone());
    let Some(tid) = active_tid else {
        return;
    };
    if let Some(snap) = capture_composer_draft_snapshot(&tid, cx) {
        flush_thread_draft_snapshot(snap, cx);
    }
}

/// Synchronously persist the active draft right before process termination (`QuitApp`),
/// bounded to the current `session_gen`.
pub fn flush_thread_draft_on_quit(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) {
        return;
    }
    let active_tid = reg
        .composer
        .read(cx)
        .draft_thread_id
        .clone()
        .or_else(|| reg.conversation.read(cx).active.clone());
    let Some(tid) = active_tid else {
        return;
    };
    let guard = reg.session_guard(cx);
    if let Some(snap) = capture_composer_draft_snapshot(&tid, cx)
        && reg.engine.current_session_gen() == guard.session_gen
    {
        let _ = persist_draft_snapshot_blocking(&reg.engine, &snap);
    }
}

/// Debounce-save the active thread's composer draft (`350ms` quiet period).
pub fn schedule_save_thread_draft(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked {
        return;
    }
    let Some(tid) = reg.conversation.read(cx).active.clone() else {
        return;
    };
    let seq = reg.composer.update(cx, |c, _| {
        c.draft_thread_id = Some(tid.clone());
        c.draft_save_seq = c.draft_save_seq.wrapping_add(1);
        c.draft_save_seq
    });
    let guard = reg.session_guard(cx);

    cx.spawn(async move |cx: &mut AsyncApp| {
        cx.background_executor()
            .timer(Duration::from_millis(350))
            .await;
        let maybe_snap = cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) || reg.session.read(cx).app_locked {
                return None;
            }
            let c = reg.composer.read(cx);
            if c.draft_save_seq != seq || c.draft_thread_id.as_deref() != Some(tid.as_str()) {
                return None;
            }
            capture_composer_draft_snapshot(&tid, cx)
        });
        let Some(snap) = maybe_snap else {
            return;
        };
        let engine = Arc::clone(&reg.engine);
        let _ = spawn_bg(async move {
            tokio::task::spawn_blocking(move || {
                if engine.current_session_gen() == guard.session_gen {
                    let _ = persist_draft_snapshot_blocking(&engine, &snap);
                }
            })
            .await
        })
        .await;
    })
    .detach();
}

/// Load a previously saved draft for `tid` off the UI thread and restore it if the composer is still empty.
pub fn load_thread_draft(tid: String, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    if !reg.logged_in(cx) || reg.session.read(cx).app_locked || tid.trim().is_empty() {
        return;
    }
    let guard = reg.session_guard(cx);
    let engine = Arc::clone(&reg.engine);

    cx.spawn(async move |cx: &mut AsyncApp| {
        let tid_bg = tid.clone();
        let res = spawn_bg(async move {
            tokio::task::spawn_blocking(move || engine.messaging().get_thread_draft(&tid_bg))
                .await
                .ok()
                .and_then(|r| r.ok())
                .flatten()
        })
        .await
        .ok()
        .flatten();
        let Some(row) = res else {
            return;
        };
        cx.update(|cx| {
            if !guard.is_valid(reg.session.read(cx)) || reg.session.read(cx).app_locked {
                return;
            }
            if reg.conversation.read(cx).active.as_deref() != Some(tid.as_str()) {
                return;
            }
            let default_style = reg
                .settings
                .read(cx)
                .shell_settings
                .composer_default_style
                .clone();
            reg.composer.update(cx, |c, cx| {
                if c.has_persistable_draft() {
                    return;
                }
                c.draft_thread_id = Some(tid);
                c.draft = row.draft_text.clone();
                c.restore_fmt_json(&row.fmt_json);
                if row.fmt_json.trim().is_empty() {
                    c.composer_fmt
                        .apply_default_style_tokens(default_style.as_deref());
                }
                c.restore_quote_json(&row.quote_json);
                cx.emit(AppEvent::ComposerSetDraft(row.draft_text));
                cx.notify();
            });
        });
    })
    .detach();
}

/// Persist `Aa` rich formatting bar open state in `ShellSettings`.
pub fn set_composer_fmt_open(open: bool, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    reg.composer.update(cx, |c, cx| {
        if c.composer_fmt_open != open {
            c.composer_fmt_open = open;
            cx.notify();
        }
    });
    let _ = reg.update_shell_settings(
        &ShellSettingsPatch {
            composer_fmt_open: Some(open),
            ..Default::default()
        },
        cx,
    );
}

/// Persist default `Aa` composer style token string in `ShellSettings`.
pub fn set_composer_default_style(style: Option<String>, cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let _ = reg.update_shell_settings(
        &ShellSettingsPatch {
            composer_default_style: Some(style.unwrap_or_default()),
            ..Default::default()
        },
        cx,
    );
}

/// Capture the composer's current typing style defaults and persist `composer_default_style`.
pub fn sync_composer_default_style_from_composer(cx: &mut App) {
    let reg = AppRegistry::cloned(cx);
    let tokens = reg.composer.read(cx).composer_fmt.to_default_style_tokens();
    set_composer_default_style(tokens, cx);
}

#[cfg(test)]
mod tests {
    use time::UtcOffset;

    use super::*;
    use crate::actions::chat_helpers::*;

    #[test]
    fn dedupe_messages_merges_richer_copy_and_sorts_by_ts() {
        let sparse = domain::Message {
            id: "m1".into(),
            cli_id: "c1".into(),
            ts: 100,
            text: "[Ảnh]".into(),
            ..Default::default()
        };
        let rich = domain::Message {
            id: "m1".into(),
            cli_id: "c1".into(),
            ts: 100,
            sender: "Alice".into(),
            attachment: Some(domain::Attachment {
                kind: "image".into(),
                url: "https://cdn.example.com/p.jpg".into(),
                thumb: "https://cdn.example.com/t.jpg".into(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let older = domain::Message {
            id: "m0".into(),
            ts: 50,
            text: "Hello".into(),
            ..Default::default()
        };
        let mut list = vec![sparse, older, rich];
        dedupe_messages(&mut list);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].id, "m0");
        assert_eq!(list[1].id, "m1");
        assert_eq!(msg_url(&list[1]), "https://cdn.example.com/p.jpg");
        assert_eq!(list[1].sender, "Alice");
    }

    #[test]
    fn media_run_groups_same_sender_photos_and_excludes_replies() {
        let off = UtcOffset::UTC;
        let msgs = vec![
            domain::Message {
                id: "1".into(),
                kind: "img".into(),
                sender_uid: "u1".into(),
                ts: 1_000_000,
                attachment: Some(domain::Attachment {
                    kind: "image".into(),
                    url: "https://a/1.jpg".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            domain::Message {
                id: "2".into(),
                kind: "img".into(),
                sender_uid: "u1".into(),
                ts: 1_005_000,
                attachment: Some(domain::Attachment {
                    kind: "image".into(),
                    url: "https://a/2.jpg".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            domain::Message {
                id: "3".into(),
                kind: "img".into(),
                sender_uid: "u1".into(),
                ts: 1_010_000,
                attachment: Some(domain::Attachment {
                    kind: "image".into(),
                    url: "https://a/3.jpg".into(),
                    ..Default::default()
                }),
                quote: Some(domain::QuoteMeta {
                    owner: "u2".into(),
                    msg: "hi".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        ];
        assert_eq!(media_run_for_idx(&msgs, off, 0), vec![0, 1]);
        assert_eq!(media_run_for_idx(&msgs, off, 2), vec![2]);
    }

    #[test]
    fn lightbox_gallery_dedupes_and_selects_clicked_index() {
        let msgs = vec![
            domain::Message {
                id: "1".into(),
                kind: "img".into(),
                attachment: Some(domain::Attachment {
                    kind: "image".into(),
                    url: "https://a/1.jpg".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
            domain::Message {
                id: "2".into(),
                kind: "video".into(),
                attachment: Some(domain::Attachment {
                    kind: "video".into(),
                    url: "https://a/2.mp4".into(),
                    ..Default::default()
                }),
                ..Default::default()
            },
        ];
        let lb = build_lightbox_gallery(&msgs, "https://a/2.mp4", "", true, "t1", "2", "");
        assert_eq!(lb.items.len(), 2);
        assert_eq!(lb.index, 1);
        assert!(lb.items[1].video);
    }

    #[test]
    fn owner_uid_resolution_prefers_sender_then_mine_then_thread() {
        let mut m = domain::Message {
            sender_uid: "s1".into(),
            mine: true,
            ..Default::default()
        };
        assert_eq!(resolve_msg_owner_uid_for_protocol(&m, "t2", "me1"), "s1");
        m.sender_uid.clear();
        assert_eq!(resolve_msg_owner_uid_for_protocol(&m, "t2", "me1"), "me1");
        m.mine = false;
        assert_eq!(resolve_msg_owner_uid_for_protocol(&m, "t2", "me1"), "t2");
    }

    #[test]
    fn sync_thread_preview_ignores_weak_overwrite_of_rich_preview() {
        let mut threads = vec![domain::Thread {
            id: "t1".into(),
            last: "Check out this photo".into(),
            last_ts: 100,
            ..Default::default()
        }];
        let msgs = vec![domain::Message {
            id: "m1".into(),
            text: "[Ảnh]".into(),
            ts: 200,
            ..Default::default()
        }];
        assert!(!sync_thread_preview(&mut threads, "t1", &msgs));
        assert_eq!(threads[0].last, "Check out this photo");
    }

    #[test]
    fn per_thread_draft_persistence_roundtrips_text_fmt_and_quote() {
        let dir = zaly_platform::process::create_private_temp_dir("zaly-draft-test")
            .expect("private temp dir");
        let engine = zalo_engine::ZaloEngine::new_headless(dir.clone()).expect("headless engine");

        let mut store = crate::stores::ComposerStore::new();
        store.draft = "• Bold draft".into();
        store.composer_fmt.line_lists.insert(0, 1);
        store.composer_fmt.line_list_levels.insert(0, 2);
        store.composer_fmt.apply_op_to_range(
            &store.draft,
            2..6,
            crate::stores::composer_fmt::FmtOp::ToggleBold,
        );
        store.reply_to = Some(domain::Message {
            id: "m-quote".into(),
            sender: "Alice".into(),
            text: "Original".into(),
            ..Default::default()
        });

        let snap = DraftSnapshot {
            thread_id: "t-draft-1".into(),
            draft_text: store.draft.clone(),
            fmt_json: store.serialize_fmt_json(),
            quote_json: store.serialize_quote_json(),
        };
        persist_draft_snapshot_blocking(&engine, &snap).expect("save draft");

        let loaded = engine
            .messaging()
            .get_thread_draft("t-draft-1")
            .expect("query draft")
            .expect("draft exists");
        assert_eq!(loaded.draft_text, "• Bold draft");

        let mut restored = crate::stores::ComposerStore::new();
        restored.draft = loaded.draft_text;
        restored.restore_fmt_json(&loaded.fmt_json);
        restored.restore_quote_json(&loaded.quote_json);
        assert_eq!(restored.composer_fmt.line_lists.get(&0), Some(&1));
        assert_eq!(restored.composer_fmt.line_list_levels.get(&0), Some(&2));
        assert_eq!(restored.composer_fmt.spans.len(), 1);
        assert!(restored.composer_fmt.spans[0].style.bold);
        assert_eq!(
            restored.reply_to.as_ref().map(|m| m.id.as_str()),
            Some("m-quote")
        );

        let empty_snap = DraftSnapshot {
            thread_id: "t-draft-1".into(),
            ..Default::default()
        };
        persist_draft_snapshot_blocking(&engine, &empty_snap).expect("delete empty draft");
        assert!(
            engine
                .messaging()
                .get_thread_draft("t-draft-1")
                .expect("query after delete")
                .is_none()
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
